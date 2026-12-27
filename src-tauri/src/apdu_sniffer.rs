//! Passive APDU sniffer.
//!
//! TBA is a transparent proxy between flespi (VU role) and the smart card.
//! After Gen1 mutual authentication the VU wraps every APDU in Secure Messaging
//! (CLA=0C), but for tachograph cards the SM wrapper uses DO'81 (plain value) +
//! DO'8E (MAC) — no DO'87 (encrypted value). That means the file content flows
//! through TBA in cleartext; only integrity is protected.
//!
//! This module observes (CAPDU, RAPDU) pairs and, when a READ BINARY response
//! arrives for a previously-SELECTed EF we recognise (0520 EF_Identification,
//! 0501 EF_Application_Identification), decodes and logs the parsed fields.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::Mutex;

use crate::config::CardConfig;

/// A Secure Messaging command a T=0 card answered with a bare `61 XX`: its
/// real response comes with the GET RESPONSE the server sends next.
enum Pending {
    /// SELECT of this EF (`None`: a file the sniffer does not track).
    Select(Option<u16>),
    /// READ BINARY from offset 0 of this EF.
    Read(u16),
}

#[derive(Default)]
struct SniffState {
    /// FID of the most recently SELECTed EF (plain or SM-wrapped).
    last_selected_ef: Option<u16>,
    /// The command whose response is still to be fetched with GET RESPONSE.
    pending: Option<Pending>,
    /// Response data collected for `pending` so far: a card may hand it out in several chunks.
    pending_data: Vec<u8>,
}

/// More than any response of a tracked command: a pending one that grows past it is dropped.
const PENDING_DATA_MAX: usize = 4096;

/// Per-client_id sniffer state. client_id == card number.
static STATE: LazyLock<Mutex<HashMap<String, SniffState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The state map; a poisoned lock is recovered, the map holds no invariant a panic could break.
fn states() -> std::sync::MutexGuard<'static, HashMap<String, SniffState>> {
    crate::lock(&STATE)
}

/// Drop the per-client sniffer state. Call when a card/connection is being
/// removed so the global HashMap does not grow without bound over long runs.
pub fn forget(client_id: &str) {
    states().remove(client_id);
}

/// Drop sniffer state for every client. Used when wiping the whole task pool.
pub fn forget_all() {
    states().clear();
}

/// Whether a SELECT changed the card's selection: status 9000, and under SM
/// (where the outer 9000 only covers the wrapping) no failure in DO'99.
fn select_succeeded(resp: &[u8], secure_messaging: bool) -> bool {
    let Some(body) = resp.strip_suffix(&[0x90, 0x00]) else {
        return false;
    };
    !secure_messaging || sm_status(body).is_none_or(|sw| sw == [0x90, 0x00])
}

/// Hands the decoded content of a tracked EF to its parser.
fn parse_ef(client_id: &str, fid: u16, data: &[u8]) {
    match fid {
        0x0520 => parse_ef_identification(client_id, data),
        0x0501 => parse_ef_application_identification(client_id, data),
        _ => {}
    }
}

/// GET RESPONSE: the response of the pending command, possibly one chunk of it.
fn sniff_get_response(client_id: &str, resp: &[u8]) {
    let read = {
        let mut states = states();
        let Some(entry) = states.get_mut(client_id) else {
            return;
        };
        if entry.pending.is_none() {
            return;
        }
        // `61 XX` again: this chunk is followed by another GET RESPONSE.
        if resp.len() >= 2 && resp[resp.len() - 2] == 0x61 {
            entry
                .pending_data
                .extend_from_slice(&resp[..resp.len() - 2]);
            if entry.pending_data.len() > PENDING_DATA_MAX {
                abandon_pending(entry);
            }
            return;
        }
        let mut full = std::mem::take(&mut entry.pending_data);
        full.extend_from_slice(resp);
        match entry.pending.take() {
            Some(Pending::Select(fid)) => {
                // A failed SELECT leaves the card's selection, and the tracked FID, unchanged.
                if select_succeeded(&full, true) {
                    entry.last_selected_ef = fid;
                }
                None
            }
            Some(Pending::Read(fid)) => Some((fid, full)),
            None => None,
        }
    };
    if let Some((fid, full)) = read {
        if let Some(data) = extract_plain_body(&full, true) {
            parse_ef(client_id, fid, &data);
        }
    }
}

/// Gives up on the pending command: its response was never fetched. A SELECT
/// with an unseen outcome leaves the current file unknown.
fn abandon_pending(entry: &mut SniffState) {
    if let Some(Pending::Select(_)) = entry.pending.take() {
        entry.last_selected_ef = None;
    }
    entry.pending_data.clear();
}

/// Observe a CAPDU/RAPDU exchange. client_id is the card number.
pub fn sniff(client_id: &str, command_hex: &str, response_hex: &str) {
    let cmd = match hex::decode(command_hex) {
        Ok(v) => v,
        Err(_) => return,
    };
    let resp = match hex::decode(response_hex) {
        Ok(v) => v,
        Err(_) => return,
    };
    if cmd.len() < 2 {
        return;
    }

    if cmd[0] == 0x00 && cmd[1] == 0xC0 {
        sniff_get_response(client_id, &resp);
        return;
    }
    // Any other command ends the wait for a GET RESPONSE.
    if let Some(entry) = states().get_mut(client_id) {
        abandon_pending(entry);
    }

    // CLA bits b4-b3 = 11: the command (and so its response) is SM-wrapped.
    let secure_messaging = cmd[0] & 0x0C == 0x0C;
    // A T=0 card answers a command carrying both data and Le (every SM command)
    // with a bare `61 XX`; the response itself follows in a GET RESPONSE.
    let deferred = secure_messaging && resp.len() == 2 && resp[0] == 0x61;

    // Track the card's currently selected file. Two guards keep a later
    // READ BINARY from being parsed against the wrong EF (which would persist
    // garbage identification data into the card's config):
    //  * a FAILED SELECT (SW != 9000) leaves the card's selection unchanged
    //    per ISO 7816 — the attempted FID must NOT be recorded;
    //  * a successful SELECT the sniffer does not recognize (by AID, by path,
    //    MF) DID change the selection to something unknown — the tracked FID
    //    must be cleared, not left stale.
    let is_select = (cmd[0] == 0x00 || cmd[0] == 0x0C) && cmd[1] == 0xA4;
    if is_select {
        let fid = select_ef_fid(&cmd); // None for recognized-but-untracked selects
        let mut states = states();
        let entry = states.entry(client_id.to_string()).or_default();
        if deferred {
            entry.pending = Some(Pending::Select(fid));
        } else if select_succeeded(&resp, secure_messaging) {
            entry.last_selected_ef = fid;
        }
        return;
    }

    // READ BINARY — check if we have a known EF context and plaintext data to parse
    if !is_read_binary(&cmd) {
        return;
    }

    // The field parsers below slice the EF at fixed offsets counted from the
    // start of the file, so they are only valid for a read that actually starts
    // at offset 0. A VU is free to read an EF in several chunks (and does for
    // the 143-byte EF_Identification); parsing a chunk read from offset N as if
    // it began at 0 shifts every field and silently persists garbage into
    // config.yaml.
    let Some(offset) = read_binary_offset(&cmd) else {
        // The short-EF-identifier form selects another EF implicitly: the
        // tracked FID no longer names the current file.
        if let Some(entry) = states().get_mut(client_id) {
            entry.last_selected_ef = None;
        }
        return;
    };
    if offset != 0 {
        return;
    }

    let Some(fid) = states().get(client_id).and_then(|s| s.last_selected_ef) else {
        return;
    };

    if deferred {
        if let Some(entry) = states().get_mut(client_id) {
            entry.pending = Some(Pending::Read(fid));
        }
        return;
    }

    let Some(data) = extract_plain_body(&resp, secure_messaging) else {
        return;
    };
    parse_ef(client_id, fid, &data);
}

/// Returns the FID if `cmd` is a SELECT EF under current DF.
/// Handles both plain (`00 A4 02 0C 02 HI LO`) and SM-wrapped
/// (`0C A4 02 0C Lc 81 02 HI LO ... 8E 08 <MAC> 00`) forms.
fn select_ef_fid(cmd: &[u8]) -> Option<u16> {
    if cmd.len() < 7 || cmd[1] != 0xA4 || cmd[2] != 0x02 {
        return None;
    }
    // Plain: 00 A4 02 0C 02 HI LO
    if cmd[0] == 0x00 && cmd[4] == 0x02 && cmd.len() >= 7 {
        return Some(u16::from_be_bytes([cmd[5], cmd[6]]));
    }
    // SM: 0C A4 02 0C Lc 81 02 HI LO ...
    if cmd[0] == 0x0C && cmd.len() >= 9 && cmd[5] == 0x81 && cmd[6] == 0x02 {
        return Some(u16::from_be_bytes([cmd[7], cmd[8]]));
    }
    None
}

/// The processing status a SM response body reports in its DO'99, if any.
fn sm_status(body: &[u8]) -> Option<[u8; 2]> {
    let mut rest = body;
    while let Some((&tag, after)) = rest.split_first() {
        let (len, len_bytes) = ber_length(after)?;
        let end = len_bytes.checked_add(len)?;
        let value = after.get(len_bytes..end)?;
        if tag == 0x99 {
            return value.try_into().ok();
        }
        rest = &after[end..];
    }
    None
}

fn is_read_binary(cmd: &[u8]) -> bool {
    cmd.len() >= 2 && (cmd[0] == 0x00 || cmd[0] == 0x0C) && cmd[1] == 0xB0
}

/// Offset a READ BINARY reads from, per ISO 7816-4: P1|P2 is a 15-bit offset
/// when bit 8 of P1 is clear. With bit 8 set, P1 carries a short EF identifier
/// instead and P2 alone is the offset — that form re-selects a different EF, so
/// the tracked-FID context no longer applies and we report no usable offset.
fn read_binary_offset(cmd: &[u8]) -> Option<u16> {
    if cmd.len() < 4 {
        return None;
    }
    let (p1, p2) = (cmd[2], cmd[3]);
    if p1 & 0x80 != 0 {
        return None;
    }
    Some(u16::from_be_bytes([p1, p2]))
}

/// Extracts plaintext body from a RAPDU.
/// - SM response: body is the value of DO'81 (plain value), expected as the
///   first data object before DO'99/DO'8E and the trailing SW.
/// - Plain response: body is everything except the trailing 2-byte SW.
///
/// Returns None if the response has no payload (e.g. only SW) or if the card
/// did not report full success: a warning status such as 6282 ("end of file
/// reached before reading Le bytes") returns FEWER bytes than asked for, and
/// the fixed-offset parsers would read past the data into whatever follows.
fn extract_plain_body(resp: &[u8], secure_messaging: bool) -> Option<Vec<u8>> {
    if resp.len() < 2 {
        return None;
    }
    if resp[resp.len() - 2] != 0x90 || resp[resp.len() - 1] != 0x00 {
        return None;
    }
    let body = &resp[..resp.len() - 2];
    if body.is_empty() {
        return None;
    }

    // SM-wrapped: starts with DO'81
    if body[0] == 0x81 {
        let (len, len_bytes) = ber_length(&body[1..])?;
        let start = 1 + len_bytes;
        // Checked: a BER long-form length is up to 4 bytes, so `len` can reach
        // 0xFFFFFFFF. On a 32-bit target `start + len` would wrap and pass a
        // plain `<= body.len()` test, and the slice below would then panic on
        // a malformed (or hostile) response instead of being rejected here.
        let end = start.checked_add(len)?;
        return body.get(start..end).map(<[u8]>::to_vec);
    }

    // An SM response carries its data in DO'81 only. Anything else is
    // DO'87 (encrypted, cannot be decoded without session keys) or a
    // status-only body (DO'99 + DO'8E) — read as plain data, its first bytes
    // would be persisted as file fields.
    if secure_messaging || body[0] == 0x87 {
        return None;
    }

    // Plain response: body is the data
    Some(body.to_vec())
}

/// Parses BER-TLV length: returns (length, bytes_consumed).
fn ber_length(data: &[u8]) -> Option<(usize, usize)> {
    if data.is_empty() {
        return None;
    }
    let first = data[0];
    if first < 0x80 {
        return Some((first as usize, 1));
    }
    let num = (first & 0x7F) as usize;
    if num == 0 || num > 4 || data.len() < 1 + num {
        return None;
    }
    let mut len = 0usize;
    for i in 0..num {
        len = (len << 8) | (data[1 + i] as usize);
    }
    Some((len, 1 + num))
}

// ─────────── Field parsers ───────────

/// Applies a sniffed field update to the card's stored config, off the async
/// task that produced it.
///
/// `sniff()` runs on the card's MQTT task, so the write (file I/O with fsync)
/// is offloaded to the blocking pool. `mutate_card_config` re-applies `apply`
/// against fresh file state under the global config lock, so a concurrent
/// writer cannot be reverted by a stale snapshot. `apply` returns whether it
/// actually changed anything.
fn persist_sniffed(
    client_id: &str,
    what: &'static str,
    apply: impl FnOnce(&mut CardConfig) -> bool + Send + 'static,
) {
    log::debug!("{} → config update for {}", what, client_id);
    let client_id = client_id.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        match crate::config::mutate_card_config(&client_id, apply) {
            // The sniffer runs for every proxied card, including ones with no
            // config entry yet — nothing to persist there, and it is not an error.
            crate::config::CardMutation::UnknownCard => log::debug!(
                "sniffer: no config entry for {}, skipping {} fields",
                client_id,
                what
            ),
            crate::config::CardMutation::Failed => {
                log::error!(
                    "sniffer: failed to persist {} fields for {}",
                    what,
                    client_id
                )
            }
            crate::config::CardMutation::Saved | crate::config::CardMutation::Unchanged => {}
        }
    });
}

/// Assigns `new` over `field` when it differs, reporting whether it changed.
/// The building block of every sniffed-field update: a field absent from this
/// response (`None`) is left untouched rather than cleared.
fn set_if_changed<T: PartialEq>(field: &mut T, new: Option<T>, changed: &mut bool) {
    if let Some(new) = new {
        if *field != new {
            *field = new;
            *changed = true;
        }
    }
}

/// Gen2 cards expose EF_Application_Identification under BOTH DF_Tachograph
/// (Gen1, ver 00.00) and DF_Tachograph_G2 (Gen2, ver 01.xx). Keep only the
/// highest version seen — tuple comparison is lexicographic:
/// (0,0) < (1,0) < (1,1) < (1,2) ...
fn version_is_higher(current: Option<(u8, u8)>, candidate: (u8, u8)) -> bool {
    match current {
        Some(current) => candidate > current,
        None => true,
    }
}

/// Size of EF_Identification on a company card: CardIdentification (65) +
/// companyName (36) + companyAddress (36) + preferred language (2). Driver,
/// workshop and control cards carry a different holder block at offset 65
/// (on a driver card: the holder's surname and first names).
const COMPANY_EF_IDENTIFICATION_LEN: usize = 65 + 36 + 36 + 2;

/// The `cardNumber` field as a card number, `None` when the bytes are not
/// one (blank or padded): a value that could never be typed into the
/// configuration is no evidence of a wrong entry.
fn number_on_card(field: &[u8]) -> Option<String> {
    let number = String::from_utf8_lossy(field).trim().to_ascii_uppercase();
    crate::config::is_valid_card_number(&number).then_some(number)
}

/// Parses EF_Identification (Annex 1C §2.24 CardIdentification + holder block).
/// Logs all fields and persists the subset we track (expire, company_name,
/// company_address) into the card's config if values changed.
fn parse_ef_identification(client_id: &str, data: &[u8]) {
    // Trace only: on a driver card the file holds the holder's names and
    // birth date, and the debug level can be switched on remotely.
    log::trace!(
        "EF_Identification (0520) plaintext ({} bytes): {}",
        data.len(),
        hex::encode(data)
    );

    if let Some(b) = slice(data, 0, 1) {
        log::info!("  cardIssuingMemberState: 0x{:02X} ({})", b[0], b[0]);
    }
    // The number the card itself carries: the entry is keyed by the number
    // the user typed, and nothing else ever checks the two against each other.
    let number_on_card = slice(data, 1, 16).and_then(number_on_card);
    if let Some(b) = slice(data, 1, 16) {
        log::info!("  cardNumber: \"{}\" (raw={})", ia5(b), hex::encode(b));
    }
    if let Some(on_card) = number_on_card
        .as_deref()
        .filter(|on_card| !on_card.eq_ignore_ascii_case(client_id))
    {
        log::warn!(
            "{} | card number mismatch: configured as {}, the card reports {}",
            client_id,
            client_id,
            on_card
        );
    }
    if let Some(b) = slice(data, 17, 36) {
        log::info!("  cardIssuingAuthorityName: {}", name_str(b));
    }
    if let Some(b) = slice(data, 53, 4) {
        log::info!("  cardIssueDate: {}", time_real(b));
    }
    if let Some(b) = slice(data, 57, 4) {
        log::info!("  cardValidityBegin: {}", time_real(b));
    }
    if let Some(b) = slice(data, 61, 4) {
        log::info!("  cardExpiryDate: {}", time_real(b));
    }

    // Company Card holder block
    let company_layout = data.len() == COMPANY_EF_IDENTIFICATION_LEN;
    if company_layout {
        if let Some(b) = slice(data, 65, 36) {
            log::info!("  companyName: {}", name_str(b));
        }
        if let Some(b) = slice(data, 101, 36) {
            log::info!("  companyAddress: {}", name_str(b));
        }
        if let Some(b) = slice(data, 137, 2) {
            log::info!(
                "  cardHolderPreferredLanguage: \"{}\"",
                String::from_utf8_lossy(b)
            );
        }
    }

    // Persist changes to card config.
    // Cheap pre-check against the runtime cache first: the VU re-reads these
    // EFs on every authentication, and in the common no-change case we must
    // not touch the disk at all.
    let Some(cfg) = crate::config::get_card_config_from_cache(client_id) else {
        return;
    };

    // Outer Option = field present in this response; inner value = new content.
    let new_expire = slice(data, 61, 4).map(|b| {
        let ts = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        if ts == 0 {
            None
        } else {
            Some(ts as u64)
        }
    });
    // The holder block is the company's only on a company card: the card type
    // sniffed from EF_Application_Identification decides, the file size when
    // that has not been seen yet. Anything else would store a driver's name.
    let is_company = match cfg.card_type {
        Some(card_type) => card_type == 4,
        None => company_layout,
    };
    let new_company_name = slice(data, 65, 36).filter(|_| is_company).map(extract_name);
    let new_company_address = slice(data, 101, 36)
        .filter(|_| is_company)
        .map(extract_name);

    let would_change = new_expire.as_ref().is_some_and(|v| &cfg.expire != v)
        || number_on_card
            .as_ref()
            .is_some_and(|v| cfg.number_on_card.as_ref() != Some(v))
        || new_company_name
            .as_ref()
            .is_some_and(|v| &cfg.company_name != v)
        || new_company_address
            .as_ref()
            .is_some_and(|v| &cfg.company_address != v);
    if !would_change {
        return;
    }

    persist_sniffed(client_id, "EF_Identification", move |card| {
        let mut changed = false;
        set_if_changed(&mut card.expire, new_expire, &mut changed);
        set_if_changed(
            &mut card.number_on_card,
            number_on_card.map(Some),
            &mut changed,
        );
        set_if_changed(&mut card.company_name, new_company_name, &mut changed);
        set_if_changed(&mut card.company_address, new_company_address, &mut changed);
        changed
    });
}

/// Parses EF_Application_Identification for Company Card.
/// Layout: typeOfTachographCardId (1) + cardStructureVersion (2) + noOfCompanyActivityRecords (2).
/// Persists card_type and structure_version into the card's config if changed.
fn parse_ef_application_identification(client_id: &str, data: &[u8]) {
    log::trace!(
        "EF_Application_Identification (0501) plaintext ({} bytes): {}",
        data.len(),
        hex::encode(data)
    );

    if !data.is_empty() {
        let t = data[0];
        let ts = match t {
            1 => "Driver Card",
            2 => "Workshop Card",
            3 => "Control Card",
            4 => "Company Card",
            _ => "Unknown",
        };
        log::info!("  typeOfTachographCardId: 0x{:02X} ({})", t, ts);
    }
    if data.len() >= 3 {
        log::info!("  cardStructureVersion: {:02X}.{:02X}", data[1], data[2]);
    }
    if data.len() >= 5 {
        let n = u16::from_be_bytes([data[3], data[4]]);
        log::info!("  noOfCompanyActivityRecords: {}", n);
    }

    // Persist changes to card config.
    // Cheap pre-check against the runtime cache first — no disk I/O in the
    // common no-change case (the VU reads this EF on every authentication).
    let Some(cfg) = crate::config::get_card_config_from_cache(client_id) else {
        return;
    };

    // typeOfTachographCardId is 1..=4 (driver, workshop, control, company);
    // any other value means the bytes are not this file's.
    let new_card_type = data.first().copied().filter(|t| (1..=4).contains(t));
    let new_structure_version = if data.len() >= 3 {
        Some((data[1], data[2]))
    } else {
        None
    };

    let would_change = new_card_type.is_some_and(|t| cfg.card_type != Some(t))
        || new_structure_version.is_some_and(|v| version_is_higher(cfg.structure_version, v));
    if !would_change {
        return;
    }

    persist_sniffed(client_id, "EF_Application_Identification", move |card| {
        let mut changed = false;
        set_if_changed(&mut card.card_type, new_card_type.map(Some), &mut changed);
        // Not set_if_changed: a lower version must never overwrite a higher one.
        if let Some(v) = new_structure_version {
            if version_is_higher(card.structure_version, v) {
                card.structure_version = Some(v);
                changed = true;
            }
        }
        changed
    });
}

// ─────────── Helpers ───────────

/// Fixed-offset field read, bounds-checked. `get` handles the overflow of
/// `start + len` for free, so a short or malformed EF body yields None instead
/// of panicking.
fn slice(d: &[u8], start: usize, len: usize) -> Option<&[u8]> {
    d.get(start..start.checked_add(len)?)
}

/// Trims trailing padding (0x00 / 0xFF) from tachograph fixed-length strings.
fn trim(b: &[u8]) -> &[u8] {
    let end = b
        .iter()
        .rposition(|c| *c != 0xFF && *c != 0x00 && *c != b' ')
        .map(|i| i + 1)
        .unwrap_or(0);
    &b[..end]
}

/// `Name` = codePage (1 byte) + 35 bytes string.
fn name_str(b: &[u8]) -> String {
    if b.is_empty() {
        return String::new();
    }
    let cp = b[0];
    format!("[cp={}] \"{}\"", cp, decode_name(cp, trim(&b[1..])))
}

/// Extracts just the string value from a `Name` field (codePage byte + 35-byte string).
/// Codepage itself is dropped. Returns None if content is empty after trimming padding.
fn extract_name(b: &[u8]) -> Option<String> {
    if b.is_empty() {
        return None;
    }
    let payload = trim(&b[1..]);
    if payload.is_empty() {
        return None;
    }
    Some(decode_name(b[0], payload))
}

/// Decodes the text of a `Name` field: its code page byte 1..16 is the part
/// of ISO/IEC 8859 the bytes are in (Annex 1C, Chapter 4). Anything else is
/// read as UTF-8, which covers plain ASCII. Where WHATWG has no exact ISO
/// table (parts 1, 9, 11) its Windows superset decodes the same letters.
fn decode_name(code_page: u8, text: &[u8]) -> String {
    use encoding_rs::*;
    let encoding = match code_page {
        1 => WINDOWS_1252,
        2 => ISO_8859_2,
        3 => ISO_8859_3,
        4 => ISO_8859_4,
        5 => ISO_8859_5,
        6 => ISO_8859_6,
        7 => ISO_8859_7,
        8 => ISO_8859_8,
        9 => WINDOWS_1254,
        10 => ISO_8859_10,
        11 => WINDOWS_874,
        13 => ISO_8859_13,
        14 => ISO_8859_14,
        15 => ISO_8859_15,
        16 => ISO_8859_16,
        _ => return String::from_utf8_lossy(text).into_owned(),
    };
    encoding.decode_without_bom_handling(text).0.into_owned()
}

/// IA5 fixed-length string, trims padding.
fn ia5(b: &[u8]) -> String {
    String::from_utf8_lossy(trim(b)).into_owned()
}

/// 4-byte TimeReal (unix seconds, big-endian).
fn time_real(b: &[u8]) -> String {
    if b.len() < 4 {
        return "<invalid>".into();
    }
    let ts = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    if ts == 0 {
        return "<unset>".into();
    }
    match chrono::DateTime::<chrono::Utc>::from_timestamp(ts as i64, 0) {
        Some(dt) => format!("{} (ts={})", dt.format("%Y-%m-%d %H:%M:%S UTC"), ts),
        None => format!("ts={}", ts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes the tests that use the shared state map (one of them empties it).
    static STATE_TESTS: Mutex<()> = Mutex::new(());

    fn state_test() -> std::sync::MutexGuard<'static, ()> {
        crate::lock(&STATE_TESTS)
    }

    /// A CardConfig with every sniffed field empty — the starting point for the
    /// `set_if_changed` / `version_is_higher` cases below.
    fn blank_card() -> CardConfig {
        CardConfig {
            iccid: "0123456789ABCDEF".to_string(),
            expire: None,
            name: None,
            t_protocol: None,
            card_type: None,
            structure_version: None,
            company_name: None,
            company_address: None,
            last_auth: None,
            ..Default::default()
        }
    }

    #[test]
    fn the_number_on_the_card_is_taken_only_in_the_card_number_format() {
        assert_eq!(
            number_on_card(b"AB12345678901200").as_deref(),
            Some("AB12345678901200")
        );
        // lower case is the same number
        assert_eq!(
            number_on_card(b"ab12345678901200").as_deref(),
            Some("AB12345678901200")
        );
        // blank, padded or binary: nothing to compare the entry with
        assert_eq!(number_on_card(b"                "), None);
        assert_eq!(number_on_card(b"AB1234567890    "), None);
        assert_eq!(number_on_card(&[0xFF; 16]), None);
        assert_eq!(number_on_card(&[0x00; 16]), None);
    }

    #[test]
    fn a_mismatch_is_a_number_that_differs_beyond_letter_case() {
        let mut card = blank_card();
        assert_eq!(card.mismatched_number("AB12345678901200"), None);
        card.number_on_card = Some("ab12345678901200".to_string());
        assert_eq!(card.mismatched_number("AB12345678901200"), None);
        card.number_on_card = Some("AB12345678901201".to_string());
        assert_eq!(
            card.mismatched_number("AB12345678901200"),
            Some("AB12345678901201")
        );
    }

    #[test]
    fn set_if_changed_ignores_a_field_absent_from_the_response() {
        // A short response must leave a stored value alone, never clear it.
        let mut card = blank_card();
        card.company_name = Some("ACME".to_string());
        let mut changed = false;
        set_if_changed(&mut card.company_name, None, &mut changed);
        assert!(!changed);
        assert_eq!(card.company_name.as_deref(), Some("ACME"));
    }

    #[test]
    fn set_if_changed_reports_only_a_real_change() {
        let mut card = blank_card();
        card.expire = Some(42);
        let mut changed = false;

        // Same value: no write, no change reported.
        set_if_changed(&mut card.expire, Some(Some(42)), &mut changed);
        assert!(
            !changed,
            "re-reading an unchanged EF must not dirty the config"
        );

        // Different value: written and reported.
        set_if_changed(&mut card.expire, Some(Some(99)), &mut changed);
        assert!(changed);
        assert_eq!(card.expire, Some(99));
    }

    #[test]
    fn set_if_changed_can_clear_a_field_the_card_reports_as_empty() {
        // Outer Some = the EF carried the field; inner None = it is empty.
        let mut card = blank_card();
        card.expire = Some(7);
        let mut changed = false;
        set_if_changed(&mut card.expire, Some(None), &mut changed);
        assert!(changed);
        assert_eq!(card.expire, None);
    }

    #[test]
    fn set_if_changed_accumulates_across_fields() {
        // `changed` is threaded through several fields; one real change must
        // survive later no-op assignments.
        let mut card = blank_card();
        let mut changed = false;
        set_if_changed(&mut card.company_name, Some(Some("A".into())), &mut changed);
        assert!(changed);
        set_if_changed(&mut card.company_address, None, &mut changed);
        assert!(
            changed,
            "an earlier change must not be reset by a later no-op"
        );
    }

    #[test]
    fn version_is_higher_keeps_the_highest_generation_seen() {
        // Gen2 cards expose the EF under both DF_Tachograph (00.00) and
        // DF_Tachograph_G2 (01.xx); the Gen1 read must not clobber the Gen2 one.
        assert!(version_is_higher(None, (0, 0)), "first read always stores");
        assert!(version_is_higher(Some((0, 0)), (1, 0)));
        assert!(version_is_higher(Some((1, 0)), (1, 1)));
        assert!(
            !version_is_higher(Some((1, 0)), (0, 0)),
            "Gen1 must not overwrite Gen2"
        );
        assert!(
            !version_is_higher(Some((1, 1)), (1, 1)),
            "same version is not higher"
        );
        assert!(!version_is_higher(Some((1, 2)), (1, 1)));
    }

    #[test]
    fn select_ef_fid_plain_form() {
        // Plain SELECT EF for FID 0x0520: 00 A4 02 0C 02 05 20
        let cmd = [0x00, 0xA4, 0x02, 0x0C, 0x02, 0x05, 0x20];
        assert_eq!(select_ef_fid(&cmd), Some(0x0520));
    }

    #[test]
    fn select_ef_fid_sm_form() {
        // SM-wrapped SELECT EF for FID 0x0501:
        // 0C A4 02 0C Lc 81 02 05 01 ... MAC ... 00
        let cmd = [
            0x0C, 0xA4, 0x02, 0x0C, 0x09, 0x81, 0x02, 0x05, 0x01, 0x8E, 0x04, 0xAA, 0xBB, 0xCC,
            0xDD, 0x00,
        ];
        assert_eq!(select_ef_fid(&cmd), Some(0x0501));
    }

    #[test]
    fn select_ef_fid_rejects_non_select() {
        let cmd = [0x00, 0xB0, 0x00, 0x00, 0x05];
        assert_eq!(select_ef_fid(&cmd), None);
    }

    #[test]
    fn is_read_binary_recognizes_plain_and_sm() {
        assert!(is_read_binary(&[0x00, 0xB0, 0x00, 0x00, 0x05]));
        assert!(is_read_binary(&[0x0C, 0xB0, 0x00, 0x00, 0x05]));
        assert!(!is_read_binary(&[0x00, 0xA4, 0x02, 0x0C]));
    }

    #[test]
    fn extract_plain_body_strips_sw() {
        // Plain response: 12 34 56  + SW 90 00
        let resp = [0x12, 0x34, 0x56, 0x90, 0x00];
        assert_eq!(
            extract_plain_body(&resp, false),
            Some(vec![0x12, 0x34, 0x56])
        );
    }

    #[test]
    fn extract_plain_body_handles_do81() {
        // DO'81 body of length 3, then DO'8E and SW.
        let resp = [
            0x81, 0x03, 0xAA, 0xBB, 0xCC, 0x8E, 0x02, 0xFF, 0xFF, 0x90, 0x00,
        ];
        assert_eq!(
            extract_plain_body(&resp, false),
            Some(vec![0xAA, 0xBB, 0xCC])
        );
    }

    #[test]
    fn extract_plain_body_refuses_encrypted_do87() {
        let resp = [0x87, 0x02, 0xAA, 0xBB, 0x90, 0x00];
        assert_eq!(extract_plain_body(&resp, false), None);
    }

    #[test]
    fn extract_plain_body_rejects_oversized_do81_length_without_panicking() {
        // A DO'81 whose long-form length (4 bytes, 0xFFFFFFFF) far exceeds the
        // body. On a 32-bit target `start + len` wraps and used to slip past a
        // plain `<= body.len()` bound check, panicking on the slice; the
        // checked add must reject it on every target instead.
        let resp = [0x81, 0x84, 0xFF, 0xFF, 0xFF, 0xFF, 0xAA, 0x90, 0x00];
        assert_eq!(extract_plain_body(&resp, false), None);
    }

    #[test]
    fn extract_plain_body_rejects_do81_length_past_the_body() {
        // Ordinary truncation: the declared length is larger than what is
        // actually present.
        let resp = [0x81, 0x08, 0xAA, 0xBB, 0x90, 0x00];
        assert_eq!(extract_plain_body(&resp, false), None);
    }

    #[test]
    fn slice_rejects_out_of_range_and_overflowing_reads() {
        let data = [1u8, 2, 3, 4];
        assert_eq!(slice(&data, 0, 4), Some(&data[..]));
        assert_eq!(slice(&data, 2, 2), Some(&data[2..]));
        // past the end
        assert_eq!(slice(&data, 2, 3), None);
        // start + len overflows usize
        assert_eq!(slice(&data, 1, usize::MAX), None);
    }

    #[test]
    fn extract_plain_body_refuses_sm_response_without_do81() {
        // Status-only SM body: DO'99 (SW) + DO'8E (MAC), outer 90 00.
        let resp = [0x99, 0x02, 0x6A, 0x82, 0x8E, 0x02, 0xFF, 0xFF, 0x90, 0x00];
        assert_eq!(extract_plain_body(&resp, true), None);
        // The same DO'81 body is still extracted from an SM response.
        let resp = [0x81, 0x01, 0x04, 0x8E, 0x02, 0xFF, 0xFF, 0x90, 0x00];
        assert_eq!(extract_plain_body(&resp, true), Some(vec![0x04]));
    }

    #[test]
    fn extract_plain_body_handles_too_short() {
        assert_eq!(extract_plain_body(&[], false), None);
        assert_eq!(extract_plain_body(&[0x90], false), None);
        // Only SW, no payload
        assert_eq!(extract_plain_body(&[0x90, 0x00], false), None);
    }

    #[test]
    fn extract_plain_body_refuses_partial_read_status() {
        // 6282: end of file reached before Le bytes were read. The data is
        // short, so parsing it at fixed offsets would read past the real
        // content — the whole response must be rejected.
        let resp = [0x12, 0x34, 0x56, 0x62, 0x82];
        assert_eq!(extract_plain_body(&resp, false), None);
        // A DO'81-wrapped body under a non-9000 status is rejected too.
        let sm = [0x81, 0x03, 0xAA, 0xBB, 0xCC, 0x62, 0x82];
        assert_eq!(extract_plain_body(&sm, true), None);
    }

    #[test]
    fn read_binary_offset_reads_p1p2() {
        // Offset 0 — the only form the fixed-offset parsers are valid for.
        assert_eq!(read_binary_offset(&[0x00, 0xB0, 0x00, 0x00, 0x40]), Some(0));
        // A second chunk of a split read starts at a non-zero offset.
        assert_eq!(
            read_binary_offset(&[0x00, 0xB0, 0x00, 0x46, 0x49]),
            Some(0x46)
        );
        // High byte participates in the 15-bit offset.
        assert_eq!(
            read_binary_offset(&[0x00, 0xB0, 0x01, 0x00, 0x10]),
            Some(0x0100)
        );
    }

    #[test]
    fn read_binary_offset_rejects_short_ef_identifier_form() {
        // Bit 8 of P1 set: P1 carries a short EF id, not an offset, and the
        // command re-selects a different EF — the tracked FID no longer applies.
        assert_eq!(read_binary_offset(&[0x00, 0xB0, 0x82, 0x00, 0x10]), None);
        // Too short to carry P1/P2 at all.
        assert_eq!(read_binary_offset(&[0x00, 0xB0]), None);
    }

    #[test]
    fn chunked_read_is_rejected_before_the_parsers() {
        // Regression: a VU reading EF_Identification in two chunks used to have
        // the second chunk parsed as if it started at file offset 0, shifting
        // every field (company address read as the expiry date) and persisting
        // the garbage into config.yaml.
        //
        // Asserted on the offset gate itself rather than on the global sniffer
        // map: `forget_all` in a sibling test races this one under the parallel
        // test runner.
        let first_chunk = hex::decode("00B0000046").expect("hex");
        assert_eq!(read_binary_offset(&first_chunk), Some(0));

        let second_chunk = hex::decode("00B0004649").expect("hex");
        assert_eq!(read_binary_offset(&second_chunk), Some(0x46));

        // Only the offset-0 chunk is allowed through to the fixed-offset parsers.
        assert!(read_binary_offset(&first_chunk) == Some(0));
        assert!(read_binary_offset(&second_chunk) != Some(0));
    }

    #[test]
    fn ber_length_short_form() {
        assert_eq!(ber_length(&[0x05]), Some((5, 1)));
        assert_eq!(ber_length(&[0x7F]), Some((127, 1)));
    }

    #[test]
    fn ber_length_long_form() {
        // 0x82 = 2 length bytes follow
        assert_eq!(ber_length(&[0x82, 0x01, 0x23]), Some((0x0123, 3)));
    }

    #[test]
    fn ber_length_rejects_truncated_long_form() {
        assert_eq!(ber_length(&[0x82, 0x01]), None);
        assert_eq!(ber_length(&[0x85]), None); // > 4 bytes claimed
    }

    #[test]
    fn forget_removes_only_target_client() {
        let _serial = state_test();
        forget_all();
        // Push state for two clients via SELECT
        sniff(
            "clientA",
            "00A4020C02 0520".replace(' ', "").as_str(),
            "9000",
        );
        sniff(
            "clientB",
            "00A4020C02 0501".replace(' ', "").as_str(),
            "9000",
        );
        {
            let state = states();
            assert!(state.contains_key("clientA"));
            assert!(state.contains_key("clientB"));
        }

        forget("clientA");
        {
            let state = states();
            assert!(!state.contains_key("clientA"));
            assert!(state.contains_key("clientB"));
        }

        forget_all();
        {
            let state = states();
            assert!(state.is_empty());
        }
    }

    #[test]
    fn trim_strips_padding() {
        assert_eq!(trim(b"ABC\x00\x00\x00"), b"ABC");
        assert_eq!(trim(b"ABC\xFF\xFF"), b"ABC");
        assert_eq!(trim(b"   ABC   "), b"   ABC");
        assert_eq!(trim(b"\xFF\xFF\xFF"), b"");
    }

    #[test]
    fn extract_name_drops_codepage_and_empty() {
        // codepage=1, content="HELLO" then padding
        let mut buf = vec![0x01];
        buf.extend_from_slice(b"HELLO");
        buf.extend_from_slice(&[0xFF; 30]);
        assert_eq!(extract_name(&buf), Some("HELLO".to_string()));

        // codepage only, no content
        let mut buf2 = vec![0x01];
        buf2.extend_from_slice(&[0xFF; 35]);
        assert_eq!(extract_name(&buf2), None);
    }

    #[test]
    fn t0_select_deferred_to_get_response_is_tracked() {
        let _serial = state_test();
        let client = "t0-select";
        forget(client);
        // SM SELECT 0520 answered with a bare 61 XX, then its response via GET RESPONSE.
        sniff(client, "0CA4020C0D810205208E08112233445566778800", "610E");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            None,
            "the outcome of the SELECT is not known yet"
        );
        sniff(client, "00C000000E", "990290008E0811223344556677889000");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        // A deferred SELECT the card refused in DO'99 leaves the tracked file alone.
        sniff(client, "0CA4020C0D810205018E08112233445566778800", "610E");
        sniff(client, "00C000000E", "99026A828E0811223344556677889000");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        forget(client);
    }

    #[test]
    fn t0_deferred_select_never_fetched_clears_the_tracked_file() {
        let _serial = state_test();
        let client = "t0-abandoned";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        sniff(client, "0CA4020C0D810205018E08112233445566778800", "610E");
        // Another command instead of GET RESPONSE: which file is selected is unknown.
        sniff(client, "0084000008", "11223344556677889000");
        assert_eq!(states().get(client).and_then(|s| s.last_selected_ef), None);
        forget(client);
    }

    #[test]
    fn t0_deferred_read_waits_for_get_response() {
        let _serial = state_test();
        let client = "t0-read";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        // SM READ BINARY from offset 0 answered with a bare 61 XX.
        sniff(client, "0CB000000D9701418E08112233445566778800", "6150");
        assert!(matches!(
            states().get(client).and_then(|s| s.pending.as_ref()),
            Some(Pending::Read(0x0520))
        ));
        // First chunk ends with 61 XX again: collected, still pending.
        sniff(client, "00C0000002", "81026102");
        assert_eq!(
            states().get(client).map(|s| s.pending_data.clone()),
            Some(vec![0x81, 0x02])
        );
        // A GET RESPONSE with nothing pending is ignored.
        forget(client);
        sniff(client, "00C0000002", "AABB9000");
        assert!(states().get(client).is_none());
    }

    #[test]
    fn sm_status_reads_do99_among_the_data_objects() {
        // DO'99 6A82 + DO'8E MAC: a SM SELECT that failed under an outer 9000
        let body = hex::decode("99026A828E081122334455667788").unwrap();
        assert_eq!(sm_status(&body), Some([0x6A, 0x82]));
        // DO'81 data first, then DO'99 9000
        let body = hex::decode("8102AABB990290008E081122334455667788").unwrap();
        assert_eq!(sm_status(&body), Some([0x90, 0x00]));
        assert_eq!(sm_status(&[]), None);
        assert_eq!(sm_status(&[0x99, 0x05, 0x90]), None); // truncated
    }

    #[test]
    fn extract_name_decodes_the_code_page() {
        // "Müller" in ISO 8859-1, "Łódź" in ISO 8859-2, "Иван" in ISO 8859-5
        assert_eq!(
            extract_name(&[1, b'M', 0xFC, b'l', b'l', b'e', b'r']),
            Some("Müller".to_string())
        );
        assert_eq!(
            extract_name(&[2, 0xA3, 0xF3, b'd', 0xBC]),
            Some("Łódź".to_string())
        );
        assert_eq!(
            extract_name(&[5, 0xB8, 0xD2, 0xD0, 0xDD]),
            Some("Иван".to_string())
        );
    }

    #[test]
    fn a_failed_plain_select_keeps_the_tracked_file() {
        let _serial = state_test();
        let client = "plain-select-failed";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        // 6A82, file not found: the selection of the card did not change
        sniff(client, "00A4020C020501", "6A82");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        // the same for a failed SELECT by AID
        sniff(client, "00A4040C06FF544143484F", "6A82");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        forget(client);
    }

    #[test]
    fn a_successful_select_by_aid_clears_the_tracked_file() {
        let _serial = state_test();
        let client = "plain-select-by-aid";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        // another file is current now, one the sniffer does not track
        sniff(client, "00A4040C06FF544143484F", "9000");
        assert_eq!(states().get(client).and_then(|s| s.last_selected_ef), None);
        assert!(states().contains_key(client));
        forget(client);
    }

    #[test]
    fn a_read_by_short_ef_identifier_clears_the_tracked_file() {
        let _serial = state_test();
        let client = "plain-read-short-ef";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        // a read from another offset leaves the selection alone
        sniff(client, "00B0004602", "AABB9000");
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        // P1 with bit 8 set names another EF: that one is current now
        sniff(client, "00B0820002", "AABB9000");
        assert_eq!(states().get(client).and_then(|s| s.last_selected_ef), None);
        forget(client);
    }

    #[test]
    fn a_sm_select_answered_at_once_follows_its_do99_status() {
        let _serial = state_test();
        let client = "sm-select";
        forget(client);
        // SM SELECT 0520 the card processed: DO'99 9000 under the outer 9000
        sniff(
            client,
            "0CA4020C0D810205208E08112233445566778800",
            "990290008E0811223344556677889000",
        );
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        // SM SELECT 0501 refused in DO'99: the outer 9000 covers the wrapping only
        sniff(
            client,
            "0CA4020C0D810205018E08112233445566778800",
            "99026A828E0811223344556677889000",
        );
        assert_eq!(
            states().get(client).and_then(|s| s.last_selected_ef),
            Some(0x0520)
        );
        forget(client);
    }

    #[test]
    fn commands_of_no_interest_create_no_state() {
        let _serial = state_test();
        let client = "no-state";
        forget(client);
        // GET CHALLENGE, and a read with no file selected
        sniff(client, "0084000008", "11223344556677889000");
        sniff(client, "00B0000002", "AABB9000");
        // too short, and input that is not hex on either side
        sniff(client, "00", "9000");
        sniff(client, "not hex", "9000");
        sniff(client, "00A4020C020520", "not hex");
        assert!(states().get(client).is_none());
    }

    #[test]
    fn a_pending_response_that_grows_too_big_is_dropped() {
        let _serial = state_test();
        let client = "t0-oversized";
        forget(client);
        sniff(client, "00A4020C020520", "9000");
        sniff(client, "0CB000000D9701418E08112233445566778800", "6150");
        // one chunk past the limit, with more of it announced
        let chunk = format!("{}6100", "AA".repeat(PENDING_DATA_MAX + 1));
        sniff(client, "00C0000000", &chunk);
        {
            let states = states();
            let state = states.get(client).expect("state");
            assert!(state.pending.is_none());
            assert!(state.pending_data.is_empty());
            // a read that was given up leaves the selection alone
            assert_eq!(state.last_selected_ef, Some(0x0520));
        }
        forget(client);
    }

    #[test]
    fn select_succeeded_needs_9000_and_no_failure_in_do99() {
        assert!(select_succeeded(&[0x90, 0x00], false));
        assert!(!select_succeeded(&[0x6A, 0x82], false));
        assert!(!select_succeeded(&[], false));
        // under SM a missing DO'99 is no failure, one other than 9000 is
        assert!(select_succeeded(&[0x90, 0x00], true));
        let refused = hex::decode("99026A828E0811223344556677889000").unwrap();
        assert!(!select_succeeded(&refused, true));
        // the same bytes without SM: only the trailing status counts
        assert!(select_succeeded(&refused, false));
    }

    #[test]
    fn select_ef_fid_ignores_other_select_forms() {
        // by AID (P1 = 04)
        let by_aid = hex::decode("00A4040C06FF544143484F").unwrap();
        assert_eq!(select_ef_fid(&by_aid), None);
        // too short to carry a FID
        assert_eq!(select_ef_fid(&[0x00, 0xA4, 0x02, 0x0C]), None);
        // SM form whose data is not a DO'81 of two bytes
        let not_do81 = [0x0C, 0xA4, 0x02, 0x0C, 0x05, 0x87, 0x02, 0x05, 0x20, 0x00];
        assert_eq!(select_ef_fid(&not_do81), None);
    }

    #[test]
    fn time_real_formats_unix_seconds() {
        assert_eq!(time_real(&[0, 0, 0]), "<invalid>");
        assert_eq!(time_real(&[0, 0, 0, 0]), "<unset>");
        // 0x6553F100 = 1700000000
        assert_eq!(
            time_real(&[0x65, 0x53, 0xF1, 0x00]),
            "2023-11-14 22:13:20 UTC (ts=1700000000)"
        );
    }

    #[test]
    fn name_and_ia5_fields_are_trimmed_for_the_log() {
        assert_eq!(ia5(b"AB12\xFF\xFF\x00  "), "AB12");
        assert_eq!(name_str(&[]), "");
        assert_eq!(name_str(&[1, b'A', b'B', 0xFF, 0xFF]), "[cp=1] \"AB\"");
        // a code page outside ISO 8859 is read as UTF-8, lossily
        assert_eq!(decode_name(0, b"plain"), "plain");
        assert_eq!(decode_name(12, &[b'a', 0xFF]), "a\u{FFFD}");
        assert_eq!(extract_name(&[]), None);
    }
}
