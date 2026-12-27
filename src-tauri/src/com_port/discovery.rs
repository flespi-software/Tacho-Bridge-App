//! Device discovery: finding supported COM devices (currently the Lisle rack)
//! on the USB-serial bus and opening their ports.
//!
//! Matching is by the device's own descriptor strings where the OS exposes them
//! (macOS/Linux), by the parent USB node on Windows (where the COM node only
//! carries the driver's strings), and by chip identity + serial scheme as a last
//! resort. vid/pid are logged but never used as the primary match.
//!
//! What identifies a device type lives in a [`DeviceProfile`]; the scan itself
//! is profile-driven, so a future device type is a new profile entry plus its
//! own server-instruction handler — the scan and the transport need no changes.
//! Every matching device is returned: several racks on separate USB ports are
//! all served, each under its own `rack/<serial>/` topics of the application
//! connection.

use std::time::Duration;

use serialport::SerialPortType;

use super::transport::SERIAL_REPLY_TIMEOUT;

use crate::global_app_handle::{emit_notification_event, NotificationPayload, RackState};

/// Declarative identity of one supported COM-device type: how to recognise it
/// on the bus and how its serial link is configured. All Lisle-rack matching
/// knowledge lives in [`LISLE_RACK`]; the wire protocol itself stays on the
/// server either way (the client is a dumb pipe — see `transport`).
#[derive(Debug)]
pub(super) struct DeviceProfile {
    /// USB product string the device advertises via its own descriptors.
    /// Combined with `brand_marker`, this identifies a supported device. The
    /// USB vid/pid alone identify nothing: they belong to the USB-serial chip,
    /// shared across many unrelated adapters and liable to change between
    /// hardware revisions. They are matched only in the last resort, together
    /// with the serial scheme (see `fallback_vid`).
    product: &'static str,
    /// Substring (case-insensitive) the manufacturer string must contain for
    /// the device to be treated as supported.
    brand_marker: &'static str,
    /// Chip identity for platforms where the OS reports the *driver's* strings
    /// instead of the device's USB descriptors (Windows: manufacturer="FTDI",
    /// product="USB Serial Port (COMx)"), so the string match can never succeed
    /// there. Together with `serial_scheme` this identifies the device as a
    /// last resort.
    fallback_vid: u16,
    fallback_pid: u16,
    /// Canonical manufacturer substituted when the OS hides the device's own
    /// strings, so the UI matches the platforms where the same hardware
    /// reports them via its descriptors.
    fallback_manufacturer: &'static str,
    /// Validates a reported serial against the vendor's scheme and normalizes
    /// it to the descriptor form (e.g. "SC1799A" -> "SC1799").
    serial_scheme: fn(&str) -> Option<String>,
    /// Serial line speed (8N1 framing is common to all supported devices).
    baud: u32,
}

/// The Lisle Design "Smart Card Rack" — the only supported device type so far.
pub(super) static LISLE_RACK: DeviceProfile = DeviceProfile {
    product: "Smart Card Rack",
    brand_marker: "lisle",
    fallback_vid: 0x0403,
    fallback_pid: 0x6015,
    fallback_manufacturer: "Lisle Design Ltd",
    serial_scheme: lisle_serial,
    baud: 115_200,
};

/// Every device type the discovery scan looks for.
static PROFILES: &[&DeviceProfile] = &[&LISLE_RACK];

/// How often the monitor scans the bus for devices appearing/disappearing.
pub(super) const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Rack identity, shared with the server: the device serial kept to `[0-9A-Z]`.
///
/// The rack has no MQTT connection of its own — it is a peripheral of the
/// application connection, addressed there by the `rack/<id>/...` topic prefix
/// (see `rack.rs`). The id therefore has to be topic-safe (no `/`, `+`, `#`),
/// which the alphanumeric filter guarantees. It also keys every per-rack
/// structure in the app (open ports, card sessions, UI state).
///
/// A device without a serial gets a fixed placeholder, so two such devices
/// collapse into one identity and only one of them is served.
const RACK_ID_NO_SERIAL: &str = "NOSERIAL";

/// Builds the rack id from the device serial: uppercased, kept to `[0-9A-Z]`.
///
/// Examples (serial → id): "SC1234" → "SC1234", "sc-12/34" → "SC1234",
/// none/"" → "NOSERIAL".
fn build_rack_id(serial: Option<&str>) -> String {
    let clean: String = serial
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if clean.is_empty() {
        RACK_ID_NO_SERIAL.to_string()
    } else {
        clean
    }
}

/// Details of a discovered rack device. `vid`/`pid` are logged, and matched
/// only by the last-resort chip identity (`collect_by_chip_identity`).
#[derive(Clone, Debug)]
pub(super) struct RackInfo {
    pub(super) port_name: String,
    pub(super) serial: Option<String>,
    pub(super) manufacturer: Option<String>,
    pub(super) product: Option<String>,
    pub(super) vid: u16,
    pub(super) pid: u16,
    /// Which discovery pass matched this device — diagnostic only.
    matched_by: &'static str,
    /// The device type this hardware matched.
    profile: &'static DeviceProfile,
}

/// `matched_by` is deliberately excluded from equality: the pass that finds a
/// device can vary between poll ticks (e.g. a transient USB enumeration
/// failure downgrades the Windows match to chip identity) and must not read as
/// a device swap — that would tear down and rebuild a healthy connection.
/// `profile` is compared by address: profiles are statics.
impl PartialEq for RackInfo {
    fn eq(&self, other: &Self) -> bool {
        self.port_name == other.port_name
            && self.serial == other.serial
            && self.manufacturer == other.manufacturer
            && self.product == other.product
            && self.vid == other.vid
            && self.pid == other.pid
            && std::ptr::eq(self.profile, other.profile)
    }
}

impl Eq for RackInfo {}

impl RackInfo {
    /// True if the device manufacturer string marks it as a supported device
    /// (contains the profile's brand marker, case-insensitive).
    pub(super) fn is_supported(&self) -> bool {
        self.manufacturer
            .as_deref()
            .map(|m| m.to_ascii_lowercase().contains(self.profile.brand_marker))
            .unwrap_or(false)
    }

    /// The id the server addresses this device by on the application
    /// connection (`rack/<id>/...`), built from the device serial. Also the key
    /// of every per-rack structure in the app (open ports, card sessions, UI
    /// state).
    pub(super) fn rack_id(&self) -> String {
        build_rack_id(self.serial.as_deref())
    }

    /// Build the frontend payload for this rack. The card list is empty for now;
    /// it will be filled once the server reports the cards in the rack's slots.
    pub(super) fn to_state(&self, connected: bool) -> RackState {
        RackState {
            id: self.rack_id(),
            connected,
            name: self
                .product
                .clone()
                .unwrap_or_else(|| "Card Rack".to_string()),
            serial: self.serial.clone(),
            manufacturer: self.manufacturer.clone(),
            product: self.product.clone(),
            vid: Some(self.vid),
            pid: Some(self.pid),
            cards: Vec::new(),
            // A freshly (re)connected rack has not been enumerated yet; the
            // first card set flips this (`rack_mark_scan_complete`): the
            // server's at the end of its discovery, or the local engine's
            // after its first identification walk.
            scan_complete: false,
            // The server publishes the table at the end of the discovery
            // that follows the link report; nothing to show before that.
            slots: None,
        }
    }
}

/// "Once per state change" guard for the 2s poll loop: remembers the last
/// seen value and reports whether a new one differs. Used to keep periodic
/// discovery from logging/notifying the same fact on every tick.
struct ChangeGuard(std::sync::Mutex<String>);

impl ChangeGuard {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(String::new()))
    }

    /// Store `value` and report whether it differs from the previous one.
    fn changed(&self, value: &str) -> bool {
        // poison-recovering like every other lock of the rack stack
        let mut last = super::lock(&self.0);
        if *last == value {
            false
        } else {
            value.clone_into(&mut last);
            true
        }
    }
}

/// Last logged port-inventory snapshot.
static PORT_INVENTORY: ChangeGuard = ChangeGuard::new();

/// Last logged discovery-match outcome (the whole matched set).
static DISCOVERY_MATCH: ChangeGuard = ChangeGuard::new();

/// Last logged set of rack id duplicates dropped by `dedupe_by_rack_id`.
/// Must be change-gated like every other discovery log: on macOS every USB
/// serial device enumerates as BOTH its /dev/cu.* and /dev/tty.* node with
/// identical metadata, so duplicates are the NORMAL state there and an
/// unguarded warn would fire on every 2s poll tick.
static DISCOVERY_DUPLICATES: ChangeGuard = ChangeGuard::new();

/// Ports for which the "COM port busy" UI notification has been shown. An
/// entry is dropped when its port opens or its device leaves the bus, so a new
/// busy episode (e.g. after replug) notifies again. A plain Vec: the set is as
/// small as the number of connected devices.
static BUSY_PORT_NOTICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Last logged open failure per port. The monitor retries a failed open on
/// every poll tick, so a port held by another application would otherwise
/// write the same ERROR line every 2 s for as long as it stays held. Repeats
/// are counted and logged once per `OPEN_FAILURE_REPORT_EVERY` attempts; an
/// entry is dropped when the port opens or leaves the bus.
static OPEN_FAILURES: std::sync::Mutex<Vec<(String, String, u32)>> =
    std::sync::Mutex::new(Vec::new());

/// Every which repeated open failure of a port is logged: about once a minute
/// at the monitor's poll period, so a port that stays held is visible in the
/// log for as long as it lasts.
const OPEN_FAILURE_REPORT_EVERY: u32 = 30;

/// Last logged USB enumeration failure (Windows), same rule: "" once it works.
#[cfg(windows)]
static USB_ENUM_FAILURE: ChangeGuard = ChangeGuard::new();

/// Records the open failure of a port and returns how many times in a row it
/// has failed with this error: 1 for a new failure (a different error, or the
/// first one of this episode).
fn count_open_failure(port_name: &str, err: &str) -> u32 {
    let mut failures = super::lock(&OPEN_FAILURES);
    match failures.iter_mut().find(|(port, _, _)| port == port_name) {
        Some((_, last, attempts)) if last == err => {
            *attempts = attempts.saturating_add(1);
            *attempts
        }
        Some((_, last, attempts)) => {
            err.clone_into(last);
            *attempts = 1;
            1
        }
        None => {
            failures.push((port_name.to_string(), err.to_string(), 1));
            1
        }
    }
}

/// One-line description of an enumerated port for the inventory log. USB ports
/// carry the metadata discovery matches on; other transports just get their
/// kind, so field reports show why a device was not considered a rack.
fn describe_port(p: &serialport::SerialPortInfo) -> String {
    match &p.port_type {
        SerialPortType::UsbPort(info) => format!(
            "{{port={} type=usb vid={:#06x} pid={:#06x} manufacturer={:?} product={:?} serial={:?}}}",
            p.port_name,
            info.vid,
            info.pid,
            info.manufacturer.as_deref().unwrap_or("-"),
            info.product.as_deref().unwrap_or("-"),
            info.serial_number.as_deref().unwrap_or("-"),
        ),
        SerialPortType::PciPort => format!("{{port={} type=pci}}", p.port_name),
        SerialPortType::BluetoothPort => format!("{{port={} type=bluetooth}}", p.port_name),
        SerialPortType::Unknown => format!("{{port={} type=unknown}}", p.port_name),
    }
}

/// Find every supported device on the bus. Runs all matching passes for every
/// profile, then orders the result deterministically (serial, then port name)
/// and drops rack id duplicates — so which device is "first" never depends
/// on OS enumeration order, which can change across reboots. `None` when the
/// OS port enumeration itself failed — not the same as "no rack present".
pub(super) fn find_racks() -> Option<Vec<RackInfo>> {
    let ports = match serialport::available_ports() {
        Ok(ports) => ports,
        Err(e) => {
            let snapshot = format!("enumeration_failed: {e}");
            if PORT_INVENTORY.changed(&snapshot) {
                log::error!("RACK | phase=discovery status=enumeration_failed err={e}");
            }
            return None;
        }
    };

    // Diagnostic for "rack not found" field reports: shows whether a COM port
    // exists at all and what strings the OS reports for it (on Windows the
    // driver, not the device, supplies manufacturer/product).
    let snapshot = ports
        .iter()
        .map(describe_port)
        .collect::<Vec<_>>()
        .join(" ");
    if PORT_INVENTORY.changed(&snapshot) {
        if ports.is_empty() {
            log::info!("RACK | phase=discovery status=inventory ports=0");
        } else {
            log::info!(
                "RACK | phase=discovery status=inventory ports={} list=[{}]",
                ports.len(),
                snapshot
            );
        }
    }

    let mut racks: Vec<RackInfo> = Vec::new();
    for profile in PROFILES {
        // First pass: match by the device's own descriptor strings (macOS/Linux).
        collect_by_descriptor(profile, &ports, &mut racks);
        // Second pass (Windows): the COM node carries the driver's strings, but
        // the parent USB node still holds the device's real iProduct and clean
        // EEPROM serial — match by those.
        #[cfg(windows)]
        collect_by_usb_descriptor(profile, &ports, &mut racks);
        // Last resort: no descriptor strings anywhere — match by chip identity
        // plus the vendor's serial scheme, and substitute the canonical strings
        // so rack id/UI stay identical across platforms.
        collect_by_chip_identity(profile, &ports, &mut racks);
    }

    sort_racks(&mut racks);
    dedupe_by_rack_id(&mut racks);

    // One log line per change of the matched set, covering every pass.
    let snapshot = if racks.is_empty() {
        "none".to_string()
    } else {
        racks
            .iter()
            .map(|r| {
                format!(
                    "{{{}:{} serial={}}}",
                    r.matched_by,
                    r.port_name,
                    r.serial.as_deref().unwrap_or("-")
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    if DISCOVERY_MATCH.changed(&snapshot) && !racks.is_empty() {
        log::info!(
            "RACK | phase=discovery status=match count={} list=[{}]",
            racks.len(),
            snapshot
        );
    }

    // Busy notices only survive for ports still matched: a device that left
    // the bus notifies again on its next busy episode.
    super::lock(&BUSY_PORT_NOTICES).retain(|p| racks.iter().any(|r| r.port_name == *p));
    crate::global_app_handle::retain_station_problems(PORT_SOURCE_PREFIX, |port| {
        racks.iter().any(|r| r.port_name == port)
    });
    super::lock(&OPEN_FAILURES).retain(|(p, _, _)| racks.iter().any(|r| r.port_name == *p));

    Some(racks)
}

/// Deterministic ordering: by serial, then port name.
fn sort_racks(racks: &mut [RackInfo]) {
    racks.sort_by(|a, b| {
        (a.serial.as_deref(), a.port_name.as_str())
            .cmp(&(b.serial.as_deref(), b.port_name.as_str()))
    });
}

/// Two entries that build the same rack id are one identity on the server —
/// only one can be served, the rest are dropped. This is the NORMAL state on macOS,
/// where every USB serial device enumerates as both its /dev/cu.* and
/// /dev/tty.* node with identical metadata. Logged once per change of the
/// dropped set, at info — it is expected housekeeping, not a fault.
///
/// The winner is STICKY: a descriptor we already have open keeps winning even
/// if a lexicographically smaller alias for the same device shows up later.
/// macOS can expose one rack as both `/dev/cu.usbserial-<serial>` and
/// `/dev/cu.usbserial-<N>`, and `<N>` sorts before `<serial>`; without
/// stickiness the newcomer would displace the live descriptor and tear down a
/// working rack (its link and every card session) just to reopen the same
/// physical device under another name. Falls back to the deterministic sort
/// order when nothing is open yet.
fn dedupe_by_rack_id(racks: &mut Vec<RackInfo>) {
    let active = super::active_rack_ports();
    if !active.is_empty() {
        // Stable partition: entries whose port is already open float to the
        // front of their rack id group, so the `retain` below keeps them.
        let mut preferred: Vec<RackInfo> = Vec::with_capacity(racks.len());
        let mut rest: Vec<RackInfo> = Vec::with_capacity(racks.len());
        for rack in racks.drain(..) {
            if active.contains(&rack.port_name) {
                preferred.push(rack);
            } else {
                rest.push(rack);
            }
        }
        preferred.append(&mut rest);
        *racks = preferred;
    }

    let mut seen = std::collections::HashSet::new();
    let mut dropped: Vec<String> = Vec::new();
    racks.retain(|r| {
        let id = r.rack_id();
        if seen.insert(id.clone()) {
            true
        } else {
            dropped.push(format!("{}:{}", id, r.port_name));
            false
        }
    });
    let snapshot = if dropped.is_empty() {
        "none".to_string()
    } else {
        dropped.join(" ")
    };
    if DISCOVERY_DUPLICATES.changed(&snapshot) && !dropped.is_empty() {
        log::info!(
            "RACK | phase=discovery status=duplicate_rack_id_dropped list=[{}]",
            snapshot
        );
    }
}

/// First pass: the device's own descriptor strings (macOS/Linux).
fn collect_by_descriptor(
    profile: &'static DeviceProfile,
    ports: &[serialport::SerialPortInfo],
    out: &mut Vec<RackInfo>,
) {
    for p in ports {
        if out.iter().any(|r| r.port_name == p.port_name) {
            continue;
        }
        if let SerialPortType::UsbPort(info) = &p.port_type {
            if info.product.as_deref() != Some(profile.product) {
                continue;
            }
            let candidate = RackInfo {
                port_name: p.port_name.clone(),
                serial: info.serial_number.clone(),
                manufacturer: info.manufacturer.clone(),
                product: info.product.clone(),
                vid: info.vid,
                pid: info.pid,
                matched_by: "descriptor",
                profile,
            };
            // The brand check lives in is_supported() only — one predicate for
            // both the discovery pass and the connect-time gate.
            if candidate.is_supported() {
                out.push(candidate);
            }
        }
    }
}

/// Windows: locate devices via the parent USB node. The COM node only shows
/// the FTDI driver's strings ("FTDI" / "USB Serial Port (COMx)"), but Windows
/// caches the device's own iProduct on the USB node (`BusReportedDeviceDesc`,
/// surfaced by nusb as `product_string`) along with the clean EEPROM serial —
/// the same values macOS/Linux read from the descriptors directly, so the
/// resulting rack id matches across platforms. The device is never opened.
#[cfg(windows)]
fn collect_by_usb_descriptor(
    profile: &'static DeviceProfile,
    ports: &[serialport::SerialPortInfo],
    out: &mut Vec<RackInfo>,
) {
    use nusb::MaybeFuture;

    let devices = match nusb::list_devices().wait() {
        Ok(devices) => {
            USB_ENUM_FAILURE.changed("");
            devices
        }
        Err(e) => {
            let err = e.to_string();
            if USB_ENUM_FAILURE.changed(&err) {
                log::warn!("RACK | phase=discovery status=usb_enum_failed err={err}");
            } else {
                log::debug!("RACK | phase=discovery status=usb_enum_failed err={err}");
            }
            return;
        }
    };

    for dev in devices {
        if dev.product_string() != Some(profile.product) {
            continue;
        }
        let Some(dev_serial) = dev.serial_number() else {
            continue;
        };
        // Link the USB device to its COM port: same chip identity, and the
        // port serial is the device serial plus an optional channel letter
        // appended by the driver ("SC1799" -> "SC1799A").
        for p in ports {
            if out.iter().any(|r| r.port_name == p.port_name) {
                continue;
            }
            let SerialPortType::UsbPort(info) = &p.port_type else {
                continue;
            };
            let serial_ok = info
                .serial_number
                .as_deref()
                .map(|s| port_serial_belongs_to_device(dev_serial, s))
                .unwrap_or(false);
            if info.vid != dev.vendor_id() || info.pid != dev.product_id() || !serial_ok {
                continue;
            }
            out.push(RackInfo {
                port_name: p.port_name.clone(),
                serial: Some(dev_serial.to_string()),
                // iManufacturer is not reachable on Windows without opening
                // the device; the product string is the vendor's own EEPROM
                // value, so the canonical manufacturer is substituted.
                manufacturer: Some(profile.fallback_manufacturer.to_string()),
                product: Some(profile.product.to_string()),
                vid: info.vid,
                pid: info.pid,
                matched_by: "usb",
                profile,
            });
            break; // this USB device is linked to its port — next device
        }
    }
}

/// Last resort: no descriptor strings anywhere — match by the profile's chip
/// identity plus its serial scheme, substituting the canonical strings so the
/// rack id and UI stay identical across platforms.
fn collect_by_chip_identity(
    profile: &'static DeviceProfile,
    ports: &[serialport::SerialPortInfo],
    out: &mut Vec<RackInfo>,
) {
    for p in ports {
        if out.iter().any(|r| r.port_name == p.port_name) {
            continue;
        }
        let SerialPortType::UsbPort(info) = &p.port_type else {
            continue;
        };
        if info.vid != profile.fallback_vid || info.pid != profile.fallback_pid {
            continue;
        }
        let Some(serial) = info
            .serial_number
            .as_deref()
            .and_then(profile.serial_scheme)
        else {
            continue;
        };
        out.push(RackInfo {
            port_name: p.port_name.clone(),
            serial: Some(serial),
            manufacturer: Some(profile.fallback_manufacturer.to_string()),
            product: Some(profile.product.to_string()),
            vid: info.vid,
            pid: info.pid,
            matched_by: "chip",
            profile,
        });
    }
}

/// True if a COM port's serial belongs to the USB device with `dev_serial`:
/// either equal, or the device serial plus a single trailing channel letter
/// the FTDI driver appends per port ("SC1799" -> "SC1799A").
#[cfg_attr(not(windows), allow(dead_code))]
fn port_serial_belongs_to_device(dev_serial: &str, port_serial: &str) -> bool {
    if dev_serial.is_empty() {
        return false;
    }
    match port_serial.strip_prefix(dev_serial) {
        Some("") => true,
        Some(rest) => rest.len() == 1 && rest.as_bytes()[0].is_ascii_uppercase(),
        None => false,
    }
}

/// Checks whether `serial` follows the Lisle scheme — `SC` + digits, optionally
/// with the trailing channel letter the FTDI Windows driver appends — and
/// returns it normalized to the descriptor form the same hardware reports on
/// other platforms (channel letter stripped): "SC1799A" -> "SC1799".
fn lisle_serial(serial: &str) -> Option<String> {
    let body = serial.strip_prefix("SC")?;
    let body = body.strip_suffix('A').unwrap_or(body);
    (!body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())).then(|| format!("SC{body}"))
}

/// Try to open the device's serial port (8N1). Logs success/failure.
pub(super) fn open_rack(rack: &RackInfo) -> Option<Box<dyn serialport::SerialPort>> {
    match serialport::new(&rack.port_name, rack.profile.baud)
        .data_bits(serialport::DataBits::Eight)
        .stop_bits(serialport::StopBits::One)
        .parity(serialport::Parity::None)
        .timeout(SERIAL_REPLY_TIMEOUT)
        .open()
    {
        Ok(port) => {
            log::info!(
                "RACK | phase=open status=ok port={} baud={} format=8N1",
                rack.port_name,
                rack.profile.baud
            );
            // The busy episode of this port (if any) is over.
            crate::global_app_handle::set_station_problem(&port_source(&rack.port_name), None);
            super::lock(&BUSY_PORT_NOTICES).retain(|p| p != &rack.port_name);
            super::lock(&OPEN_FAILURES).retain(|(p, _, _)| p != &rack.port_name);
            Some(port)
        }
        Err(e) => {
            // Access denied on Windows almost always means another process
            // holds the port exclusively — e.g. other tachograph software
            // (Teltonika, BCE) that grabs the rack's COM port on startup, or a
            // previous instance of this app that has not finished exiting.
            let denied = matches!(
                e.kind,
                serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied)
            );
            // On Linux the same error is the user's own: the port belongs to
            // a group (dialout) the user is not in. A port held by another
            // process fails there in another way.
            let no_access = denied && cfg!(target_os = "linux");
            let busy = denied && !no_access;
            let hint = if busy {
                " hint=port_held_by_another_process(other_tachograph_software_or_stuck_previous_TBA_instance?)"
            } else if no_access {
                " hint=user_has_no_access_to_the_port(not_in_the_group_of_the_device?)"
            } else {
                ""
            };
            let attempts = count_open_failure(&rack.port_name, &e.to_string());
            if attempts == 1 {
                log::error!(
                    "RACK | phase=open status=failed port={} err={}{}",
                    rack.port_name,
                    e,
                    hint
                );
            } else if attempts.is_multiple_of(OPEN_FAILURE_REPORT_EVERY) {
                log::info!(
                    "RACK | phase=open status=still_failing port={} attempts={} err={}{}",
                    rack.port_name,
                    attempts,
                    e,
                    hint
                );
            } else {
                log::debug!(
                    "RACK | phase=open status=failed port={} attempts={} err={}",
                    rack.port_name,
                    attempts,
                    e
                );
            }
            if busy {
                notify_port_busy(&rack.port_name);
            }
            if no_access {
                crate::global_app_handle::set_station_problem(
                    &port_source(&rack.port_name),
                    Some(port_denied_problem(
                        &rack.port_name,
                        port_group(&rack.port_name).as_deref(),
                    )),
                );
            }
            None
        }
    }
}

/// The sources of the rack ports among the station problems.
const PORT_SOURCE_PREFIX: &str = "port:";

fn port_source(port_name: &str) -> String {
    format!("{PORT_SOURCE_PREFIX}{port_name}")
}

/// The group most Linux systems give the serial ports to.
const DEFAULT_PORT_GROUP: &str = "dialout";

/// The problem of a rack port this user may not open, with the command that
/// adds the user to the group the port belongs to.
fn port_denied_problem(
    port_name: &str,
    group: Option<&str>,
) -> crate::global_app_handle::StationProblem {
    let group = group.unwrap_or(DEFAULT_PORT_GROUP);
    crate::global_app_handle::StationProblem {
        kind: "port_denied".to_string(),
        text: format!(
            "Card rack detected on {port_name}, but this user has no access to the port: it \
             belongs to the group {group}. Add the user to the group with the command below, \
             then log out and in again."
        ),
        fix: Some(format!("sudo usermod -aG {group} $USER")),
    }
}

/// The name of the group `gid` in the text of /etc/group.
fn group_name(gid: u32, etc_group: &str) -> Option<String> {
    etc_group.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let line_gid = fields.nth(1)?.trim().parse::<u32>().ok()?;
        (line_gid == gid && !name.is_empty()).then(|| name.to_string())
    })
}

/// The group the device file of a port belongs to.
#[cfg(unix)]
fn port_group(port_name: &str) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let gid = std::fs::metadata(port_name).ok()?.gid();
    group_name(gid, &std::fs::read_to_string("/etc/group").ok()?)
}

#[cfg(not(unix))]
fn port_group(_port_name: &str) -> Option<String> {
    None
}

/// Emits the "COM port busy" UI notification once per busy episode of a port.
fn notify_port_busy(port_name: &str) {
    {
        let mut notified = super::lock(&BUSY_PORT_NOTICES);
        if notified.iter().any(|p| p == port_name) {
            return;
        }
        notified.push(port_name.to_string());
    }
    emit_port_busy(port_name);
}

/// Repeats the "COM port busy" notification of every port still busy: one
/// raised before the webview listened (the discovery starts first) was lost.
pub fn replay_port_busy() {
    let ports = super::lock(&BUSY_PORT_NOTICES).clone();
    for port_name in &ports {
        emit_port_busy(port_name);
    }
}

fn emit_port_busy(port_name: &str) {
    emit_notification_event(
        "global-notification",
        NotificationPayload {
            notification_type: "port_busy".to_string(),
            message: format!(
                "Card rack detected on {port_name}, but the port is busy — another application \
                 is using it. Close or uninstall the application that occupies the port \
                 (e.g. other tachograph software), then reconnect the rack. If no such \
                 application is running, a previous Tacho Bridge instance may still hold \
                 the port: end it in Task Manager or replug the rack."
            ),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MFR: &str = "Lisle Design Ltd"; // sample manufacturer string

    #[test]
    fn the_group_of_a_port_is_looked_up_by_its_id() {
        let etc_group = "root:x:0:\ndialout:x:20:shev,other\nuucp:x:986:\nbroken line\n:x:7:\n";
        assert_eq!(group_name(20, etc_group).as_deref(), Some("dialout"));
        assert_eq!(group_name(986, etc_group).as_deref(), Some("uucp"));
        assert_eq!(group_name(0, etc_group).as_deref(), Some("root"));
        assert_eq!(group_name(7, etc_group), None);
        assert_eq!(group_name(1000, etc_group), None);
    }

    #[test]
    fn a_denied_port_names_the_group_and_the_command() {
        let problem = port_denied_problem("/dev/ttyACM0", Some("uucp"));
        assert_eq!(problem.kind, "port_denied");
        assert!(problem.text.contains("/dev/ttyACM0"));
        assert!(problem.text.contains("the group uucp"));
        assert_eq!(problem.fix.as_deref(), Some("sudo usermod -aG uucp $USER"));
        // the usual group when the device file could not be read
        assert_eq!(
            port_denied_problem("/dev/ttyACM0", None).fix.as_deref(),
            Some("sudo usermod -aG dialout $USER")
        );
    }

    #[test]
    fn port_problems_are_keyed_by_port() {
        assert_eq!(port_source("/dev/ttyACM0"), "port:/dev/ttyACM0");
    }

    /// Test RackInfo with the fields the discovery invariants care about.
    fn info(port: &str, serial: Option<&str>) -> RackInfo {
        RackInfo {
            port_name: port.into(),
            serial: serial.map(str::to_string),
            manufacturer: Some(MFR.into()),
            product: None,
            vid: 0,
            pid: 0,
            matched_by: "descriptor",
            profile: &LISLE_RACK,
        }
    }

    #[test]
    fn lisle_profile_is_set() {
        assert!(!LISLE_RACK.product.is_empty());
        assert!(!LISLE_RACK.brand_marker.is_empty());
        assert!(!LISLE_RACK.fallback_manufacturer.is_empty());
    }

    #[test]
    fn port_serial_linking_allows_optional_channel_letter() {
        // Exact match (single-port chip without suffix) and driver-suffixed.
        assert!(port_serial_belongs_to_device("SC1799", "SC1799"));
        assert!(port_serial_belongs_to_device("SC1799", "SC1799A"));
        assert!(port_serial_belongs_to_device("SC1799", "SC1799B"));
        // Different device, longer suffixes, or empty serials do not link.
        assert!(!port_serial_belongs_to_device("SC1799", "SC1798A"));
        assert!(!port_serial_belongs_to_device("SC1799", "SC1799AB"));
        assert!(!port_serial_belongs_to_device("SC1799", "SC17991"));
        assert!(!port_serial_belongs_to_device("", "A"));
    }

    #[test]
    fn lisle_serial_accepts_scheme_and_strips_channel_letter() {
        // Windows FTDI driver appends the channel letter to the EEPROM serial.
        assert_eq!(lisle_serial("SC1799A"), Some("SC1799".to_string()));
        // Descriptor form (macOS/Linux) passes through unchanged.
        assert_eq!(lisle_serial("SC1799"), Some("SC1799".to_string()));
        // FTDI factory-default serials and other schemes are rejected.
        assert_eq!(lisle_serial("A5XK3RJT"), None);
        assert_eq!(lisle_serial("SC"), None);
        assert_eq!(lisle_serial("SCA"), None);
        assert_eq!(lisle_serial("SC17X9"), None);
        assert_eq!(lisle_serial(""), None);
    }

    #[test]
    fn fallback_identity_builds_same_rack_id_as_descriptor_match() {
        // The same physical rack: macOS reports the descriptors, Windows the
        // driver strings + suffixed serial. Both must yield one rack id.
        let windows_id = build_rack_id(lisle_serial("SC1799A").as_deref());
        let macos_id = build_rack_id(Some("SC1799"));
        assert_eq!(windows_id, macos_id);
        assert_eq!(windows_id, "SC1799");
    }

    // The rack id rides the `rack/<id>/...` topics of the application
    // connection: it must be non-empty and free of MQTT topic syntax.
    fn is_topic_safe(id: &str) -> bool {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    }

    #[test]
    fn rack_id_is_the_serial() {
        assert_eq!(build_rack_id(Some("SC1234")), "SC1234");
        assert_eq!(info("/dev/x", Some("SC1234")).rack_id(), "SC1234");
    }

    #[test]
    fn rack_id_is_always_topic_safe() {
        for serial in [
            Some("SC1234"),
            Some("sc1234"),   // lowercase gets uppercased
            Some("SC-12/34"), // punctuation stripped
            Some("SC+12#34"), // MQTT wildcards stripped
            Some(""),         // empty serial
            None,             // no serial at all
            Some("VERYLONGSERIALNUMBER123"),
        ] {
            let id = build_rack_id(serial);
            assert!(
                is_topic_safe(&id),
                "id {:?} from serial {:?} is not topic-safe",
                id,
                serial
            );
        }
        assert_eq!(build_rack_id(Some("sc-12/34")), "SC1234");
    }

    #[test]
    fn rack_id_without_serial_is_the_placeholder() {
        assert_eq!(build_rack_id(None), RACK_ID_NO_SERIAL);
        assert_eq!(build_rack_id(Some("")), RACK_ID_NO_SERIAL);
        assert_eq!(build_rack_id(Some("-/-")), RACK_ID_NO_SERIAL);
    }

    #[test]
    fn is_supported_checks_manufacturer_marker() {
        let base = info("/dev/x", Some("SC1"));
        assert!(base.is_supported());
        assert!(RackInfo {
            manufacturer: Some("LISLE DESIGN".into()),
            ..base.clone()
        }
        .is_supported());
        assert!(!RackInfo {
            manufacturer: Some("Acme Co".into()),
            ..base.clone()
        }
        .is_supported());
        assert!(!RackInfo {
            manufacturer: None,
            ..base.clone()
        }
        .is_supported());
    }

    #[test]
    fn rack_info_equality_detects_swap() {
        let a = info("/dev/x", Some("SC1"));
        let b = RackInfo {
            serial: Some("SC2".into()),
            ..a.clone()
        };
        assert_ne!(a, b); // different serial => treated as a different device
        assert_eq!(a, a.clone());
    }

    #[test]
    fn rack_info_equality_ignores_the_discovery_pass() {
        // Which pass matched can vary between ticks (transient nusb failure
        // falls back to chip identity) — must not read as a device swap.
        let a = info("/dev/x", Some("SC1"));
        let b = RackInfo {
            matched_by: "chip",
            ..a.clone()
        };
        assert_eq!(a, b);
    }

    #[test]
    fn racks_sorted_by_serial_not_enumeration_order() {
        // The client's field case: COM4/SC5465 enumerated before COM3/SC4953.
        let mut racks = vec![info("COM4", Some("SC5465")), info("COM3", Some("SC4953"))];
        sort_racks(&mut racks);
        assert_eq!(racks[0].serial.as_deref(), Some("SC4953"));
        // Same result whatever the initial order.
        let mut racks = vec![info("COM3", Some("SC4953")), info("COM4", Some("SC5465"))];
        sort_racks(&mut racks);
        assert_eq!(racks[0].serial.as_deref(), Some("SC4953"));
    }

    #[test]
    fn distinct_serials_are_all_kept() {
        let mut racks = vec![info("COM3", Some("SC4953")), info("COM4", Some("SC5465"))];
        dedupe_by_rack_id(&mut racks);
        assert_eq!(racks.len(), 2);
    }

    #[test]
    fn duplicate_rack_ids_keep_only_the_first() {
        // No serial at all → both devices build the placeholder id: one
        // identity, so only the first (deterministic order) survives.
        let mut racks = vec![info("COM4", None), info("COM3", None)];
        sort_racks(&mut racks);
        dedupe_by_rack_id(&mut racks);
        assert_eq!(racks.len(), 1);
        assert_eq!(racks[0].port_name, "COM3");
    }

    #[test]
    fn an_open_descriptor_is_not_displaced_by_a_new_alias() {
        // Regression: macOS exposes one rack as both /dev/cu.usbserial-<serial>
        // and /dev/cu.usbserial-<N>. "-3" sorts before "-SC1799", so when the
        // second alias appeared the plain sort handed discovery a "changed"
        // rack, which tore down the live MQTT task and every card session on it
        // just to reopen the same physical device — and the reopen then failed
        // as busy because the old handle had not closed yet.
        let serial = Some("SC1799");
        let live_port = "/dev/cu.usbserial-SC1799";
        let rack_id = info(live_port, serial).rack_id();

        super::super::set_active_rack_port_for_test(&rack_id, Some(live_port));

        let mut racks = vec![info("/dev/cu.usbserial-3", serial), info(live_port, serial)];
        sort_racks(&mut racks);
        dedupe_by_rack_id(&mut racks);

        assert_eq!(racks.len(), 1);
        assert_eq!(
            racks[0].port_name, live_port,
            "the descriptor already open must keep winning"
        );

        // With nothing open, the deterministic sort order decides as before.
        super::super::set_active_rack_port_for_test(&rack_id, None);
        let mut racks = vec![info("/dev/cu.usbserial-3", serial), info(live_port, serial)];
        sort_racks(&mut racks);
        dedupe_by_rack_id(&mut racks);
        assert_eq!(racks.len(), 1);
        assert_eq!(racks[0].port_name, "/dev/cu.usbserial-3");
    }

    /// A USB serial port as the OS enumerates it.
    fn usb_port(
        port: &str,
        vid: u16,
        pid: u16,
        serial: Option<&str>,
        manufacturer: Option<&str>,
        product: Option<&str>,
    ) -> serialport::SerialPortInfo {
        serialport::SerialPortInfo {
            port_name: port.into(),
            port_type: SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid,
                pid,
                serial_number: serial.map(str::to_string),
                manufacturer: manufacturer.map(str::to_string),
                product: product.map(str::to_string),
            }),
        }
    }

    #[test]
    fn every_profile_passes_its_own_brand_check() {
        for profile in PROFILES {
            // `is_supported` lowercases the manufacturer only
            assert_eq!(
                profile.brand_marker.to_ascii_lowercase(),
                profile.brand_marker
            );
            // the manufacturer the fallback passes substitute must be supported
            assert!(profile
                .fallback_manufacturer
                .to_ascii_lowercase()
                .contains(profile.brand_marker));
        }
    }

    #[test]
    fn descriptor_pass_takes_the_product_of_the_profile_under_its_brand() {
        let product = Some(LISLE_RACK.product);
        let ports = [
            usb_port("/dev/a", 1, 2, Some("SC1"), Some(MFR), product),
            // the product under a foreign brand, and the brand on another product
            usb_port("/dev/b", 1, 2, Some("SC2"), Some("Acme Co"), product),
            usb_port("/dev/c", 1, 2, Some("SC3"), Some(MFR), Some("USB Serial")),
            // no descriptor strings at all
            usb_port("/dev/d", 1, 2, Some("SC4"), None, None),
            // the brand in another letter case
            usb_port("/dev/e", 3, 4, None, Some("LISLE DESIGN"), product),
            serialport::SerialPortInfo {
                port_name: "/dev/f".into(),
                port_type: SerialPortType::PciPort,
            },
        ];
        let mut racks: Vec<RackInfo> = Vec::new();
        collect_by_descriptor(&LISLE_RACK, &ports, &mut racks);
        let names: Vec<&str> = racks.iter().map(|r| r.port_name.as_str()).collect();
        assert_eq!(names, ["/dev/a", "/dev/e"]);
        assert!(racks.iter().all(|r| r.matched_by == "descriptor"));
        // the strings and the chip identity are taken as the device reports them
        assert_eq!(racks[0].serial.as_deref(), Some("SC1"));
        assert_eq!(racks[0].manufacturer.as_deref(), Some(MFR));
        assert_eq!(racks[0].product.as_deref(), product);
        assert_eq!((racks[0].vid, racks[0].pid), (1, 2));
        assert_eq!(racks[1].serial, None);
        // a port already collected is not collected again
        collect_by_descriptor(&LISLE_RACK, &ports, &mut racks);
        assert_eq!(racks.len(), 2);
    }

    #[test]
    fn chip_pass_takes_the_chip_with_a_serial_of_the_scheme() {
        let (vid, pid) = (LISLE_RACK.fallback_vid, LISLE_RACK.fallback_pid);
        let ports = [
            // the driver's strings and the suffixed serial
            usb_port(
                "COM3",
                vid,
                pid,
                Some("SC1799A"),
                Some("FTDI"),
                Some("USB Serial Port"),
            ),
            // the chip with a serial outside the scheme, and without one
            usb_port("COM4", vid, pid, Some("A5XK3RJT"), Some("FTDI"), None),
            usb_port("COM5", vid, pid, None, None, None),
            // a serial of the scheme on another chip
            usb_port("COM6", vid, pid ^ 1, Some("SC1800"), None, None),
            usb_port("COM7", vid ^ 1, pid, Some("SC1801"), None, None),
        ];
        let mut racks: Vec<RackInfo> = Vec::new();
        collect_by_chip_identity(&LISLE_RACK, &ports, &mut racks);
        assert_eq!(racks.len(), 1);
        let rack = &racks[0];
        assert_eq!(rack.port_name, "COM3");
        assert_eq!(rack.matched_by, "chip");
        assert_eq!((rack.vid, rack.pid), (vid, pid));
        // the serial is normalised and the canonical strings are substituted
        assert_eq!(rack.serial.as_deref(), Some("SC1799"));
        assert_eq!(
            rack.manufacturer.as_deref(),
            Some(LISLE_RACK.fallback_manufacturer)
        );
        assert_eq!(rack.product.as_deref(), Some(LISLE_RACK.product));
        // which passes the connect-time gate and gives the descriptor's rack id
        assert!(rack.is_supported());
        assert_eq!(rack.rack_id(), "SC1799");
    }

    #[test]
    fn a_port_matched_by_an_earlier_pass_is_not_matched_again() {
        let (vid, pid) = (LISLE_RACK.fallback_vid, LISLE_RACK.fallback_pid);
        let product = Some(LISLE_RACK.product);
        let ports = [usb_port(
            "COM3",
            vid,
            pid,
            Some("SC1799A"),
            Some(MFR),
            product,
        )];
        let mut racks: Vec<RackInfo> = Vec::new();
        collect_by_descriptor(&LISLE_RACK, &ports, &mut racks);
        collect_by_chip_identity(&LISLE_RACK, &ports, &mut racks);
        assert_eq!(racks.len(), 1);
        assert_eq!(racks[0].matched_by, "descriptor");
        let mut racks: Vec<RackInfo> = Vec::new();
        collect_by_chip_identity(&LISLE_RACK, &ports, &mut racks);
        collect_by_descriptor(&LISLE_RACK, &ports, &mut racks);
        assert_eq!(racks.len(), 1);
        assert_eq!(racks[0].matched_by, "chip");
    }

    #[test]
    fn open_failures_are_counted_per_port_and_per_error() {
        // Port names no other test uses: the list is process-wide.
        const A: &str = "test:open_failure:a";
        const B: &str = "test:open_failure:b";
        assert_eq!(count_open_failure(A, "busy"), 1);
        assert_eq!(count_open_failure(A, "busy"), 2);
        // another port counts on its own
        assert_eq!(count_open_failure(B, "busy"), 1);
        assert_eq!(count_open_failure(A, "busy"), 3);
        // a different error starts the count of its port over
        assert_eq!(count_open_failure(A, "gone"), 1);
        assert_eq!(count_open_failure(A, "gone"), 2);
        assert_eq!(count_open_failure(B, "busy"), 2);
    }
}
