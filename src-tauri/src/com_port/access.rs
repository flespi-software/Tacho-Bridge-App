//! Slot ownership across MQTT round trips. Discovery and authentication must not
//! reset or select files on the same card concurrently.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use super::transport::SharedPort;

type PortWeak = Weak<tokio::sync::Mutex<Box<dyn serialport::SerialPort>>>;
#[derive(Default)]
struct Slots {
    leases: HashMap<u16, (bool, Instant, u64)>, // true = discovery, false = authentication
}
impl Slots {
    fn acquire(&mut self, slot: u16, discovery: bool, now: Instant, token: u64) -> bool {
        if self
            .leases
            .get(&slot)
            .is_some_and(|(owner, until, _)| *until > now && *owner != discovery)
        {
            return false;
        }
        // The server abandons authentication after a 60 second gap. A small
        // margin avoids a clock-boundary race and bounds abandoned discoveries.
        self.leases
            .insert(slot, (discovery, now + Duration::from_secs(65), token));
        true
    }
    /// Returns whether a lease was actually removed.
    fn release(&mut self, slot: u16, discovery: bool, token: Option<u64>) -> bool {
        if self.leases.get(&slot).is_some_and(|(owner, _, current)| {
            *owner == discovery && token.is_none_or(|token| token == *current)
        }) {
            self.leases.remove(&slot);
            return true;
        }
        false
    }
}
type Registry = Vec<(PortWeak, Arc<Mutex<Slots>>)>;
static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
fn slots(port: &SharedPort) -> Arc<Mutex<Slots>> {
    let mut registry = super::lock(REGISTRY.get_or_init(Mutex::default));
    registry.retain(|(port, _)| port.strong_count() > 0);
    let weak = Arc::downgrade(port);
    if let Some((_, slots)) = registry.iter().find(|(p, _)| p.ptr_eq(&weak)) {
        return slots.clone();
    }
    let slots = Arc::new(Mutex::new(Slots::default()));
    registry.push((weak, slots.clone()));
    slots
}
pub(super) async fn acquire(port: &SharedPort, slot: u16, discovery: bool, token: u64) -> bool {
    let slots = slots(port);
    let started = Instant::now();
    let granted = loop {
        if super::lock(&slots).acquire(slot, discovery, Instant::now(), token) {
            break true;
        }
        // Discovery defers an active card; a new tracker waits for the short
        // discovery transaction to finish without taking the serial port lock.
        if discovery || started.elapsed() >= Duration::from_secs(65) {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // Debug log: who holds which slot is what tells a "card busy" refusal
    // from a command that went to the wrong slot.
    log::debug!(
        "SLOT {} owner={} token={} status={} waited_ms={}",
        slot,
        if discovery { "discovery" } else { "auth" },
        token,
        if granted { "acquired" } else { "refused" },
        started.elapsed().as_millis()
    );
    granted
}
pub(super) fn release(port: &SharedPort, slot: u16, discovery: bool, token: Option<u64>) {
    let released = super::lock(&slots(port)).release(slot, discovery, token);
    log::debug!(
        "SLOT {} owner={} token={} status={}",
        slot,
        if discovery { "discovery" } else { "auth" },
        token
            .map(|t| t.to_string())
            .unwrap_or_else(|| "any".to_string()),
        if released {
            "released"
        } else {
            "release_ignored"
        }
    );
}

/// Whether an authentication owns the slot right now.
pub(super) fn auth_active(port: &SharedPort, slot: u16) -> bool {
    let now = Instant::now();
    super::lock(&slots(port))
        .leases
        .get(&slot)
        .is_some_and(|(discovery, until, _)| !*discovery && *until > now)
}

/// Every live slot lease — part of the state snapshot the extended debug log
/// starts with.
pub(super) fn log_leases_snapshot() {
    let registry = super::lock(REGISTRY.get_or_init(Mutex::default));
    let now = Instant::now();
    let mut rows = Vec::new();
    for (port, slots) in registry.iter().filter(|(port, _)| port.strong_count() > 0) {
        let slots = super::lock(slots);
        for (slot, (discovery, until, token)) in slots.leases.iter() {
            rows.push(format!(
                "{:p}/{}:{}:token={}:left_ms={}",
                port.as_ptr(),
                slot,
                if *discovery { "discovery" } else { "auth" },
                token,
                until.saturating_duration_since(now).as_millis()
            ));
        }
    }
    rows.sort();
    log::info!(
        "[DEBUG] snapshot=slot_leases count={} leases={}",
        rows.len(),
        rows.join(",")
    );
}
/// Owner tokens from here up belong to the identification leases of the local
/// engines (`local::identify`); the server's request ids stay below.
pub(super) const LOCAL_TOKEN_BASE: u64 = 1 << 40;

/// Drops the leases of server discoveries: the server instance that asked for
/// them is gone with the application connection. The local engines' leases
/// stay — local identification does not run over that connection, and dropping
/// one mid-sequence would let an authentication onto a half-selected card.
pub(super) fn cancel_discovery() {
    let mut registry = super::lock(REGISTRY.get_or_init(Mutex::default));
    registry.retain(|(port, _)| port.strong_count() > 0);
    for (_, slots) in registry.iter() {
        super::lock(slots)
            .leases
            .retain(|_, (discovery, _, token)| !*discovery || *token >= LOCAL_TOKEN_BASE);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ownership_covers_round_trips_and_is_scoped_to_slot() {
        let mut slots = Slots::default();
        let now = Instant::now();
        assert!(slots.acquire(1, false, now, 1));
        assert!(!slots.acquire(1, true, now, 2));
        assert!(slots.acquire(2, true, now, 2));
        assert!(!slots.acquire(2, false, now, 1));
        slots.release(1, true, Some(2)); // an unrelated release cannot end authentication
        assert!(!slots.acquire(1, true, now, 2));
        slots.release(1, false, None);
        assert!(slots.acquire(1, true, now, 2));
        slots.release(1, true, Some(2));
        assert!(slots.acquire(1, false, now, 1));
        assert!(slots.acquire(2, false, now + Duration::from_secs(66), 3));
        slots.release(1, false, None);
        assert!(slots.acquire(1, true, now, 4));
        slots.release(1, true, Some(2));
        assert!(!slots.acquire(1, false, now, 5));
    }
    #[test]
    fn same_owner_reacquire_replaces_the_token_and_extends_the_lease() {
        let mut slots = Slots::default();
        let now = Instant::now();
        assert!(slots.acquire(1, true, now, 7));
        assert!(slots.acquire(1, true, now + Duration::from_secs(60), 8));
        // the replaced token no longer releases the lease
        assert!(!slots.release(1, true, Some(7)));
        // the lease runs from the second acquire
        assert!(!slots.acquire(1, false, now + Duration::from_secs(124), 1));
        assert!(slots.release(1, true, Some(8)));
        assert!(slots.acquire(1, false, now, 1));
    }
    #[test]
    fn release_needs_the_slot_the_owner_and_the_token_of_the_lease() {
        let mut slots = Slots::default();
        let now = Instant::now();
        // nothing is held yet
        assert!(!slots.release(5, true, None));
        assert!(slots.acquire(5, true, now, 9));
        assert!(!slots.release(6, true, Some(9)));
        assert!(!slots.release(5, false, Some(9)));
        assert!(!slots.release(5, true, Some(10)));
        assert!(slots.release(5, true, Some(9)));
        assert!(!slots.release(5, true, Some(9)));
        // an expired lease gives way to the other owner, who alone can release it then
        assert!(slots.acquire(5, false, now, 1));
        assert!(!slots.acquire(5, true, now + Duration::from_secs(64), 2));
        assert!(slots.acquire(5, true, now + Duration::from_secs(66), 2));
        assert!(!slots.release(5, false, Some(1)));
        assert!(!slots.release(5, false, None));
        assert!(slots.release(5, true, None));
    }
}
