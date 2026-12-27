// ───── Std Lib ─────
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::sync::Mutex;

// ───── External Crates ─────
use serde::Serialize;
use tauri::{AppHandle, Emitter};

// ───── Local Modules ─────
use crate::config::CardConfig;

// Global application handle used for emitting events from anywhere.
// Wrapped in a Mutex to ensure safe concurrent access.
static APP_HANDLE: LazyLock<Mutex<Option<AppHandle>>> = LazyLock::new(|| Mutex::new(None));

/// Locks [`APP_HANDLE`], recovering the inner value if an earlier panic
/// poisoned the mutex — a cascading panic here would silently kill every
/// later `emit_*` call.
fn lock_handle() -> std::sync::MutexGuard<'static, Option<AppHandle>> {
    crate::lock(&APP_HANDLE)
}

/// Set in a headless run: there is no frontend, so an emit without an app
/// handle is the normal case there, not a warning.
static HEADLESS: AtomicBool = AtomicBool::new(false);

/// Marks the process as running without a frontend.
pub fn set_headless() {
    HEADLESS.store(true, Ordering::Relaxed);
}

/// Whether this is a headless run: no window, no tray, no updater.
pub fn is_headless() -> bool {
    HEADLESS.load(Ordering::Relaxed)
}

// initialize the global app handle
pub fn set_app_handle(handle: AppHandle) {
    *lock_handle() = Some(handle);
}

// getting the global app handle
pub fn get_app_handle() -> Option<AppHandle> {
    lock_handle().clone()
}

/// Emits one event to the frontend, logging the outcome uniformly. Every
/// `emit_*` in this module funnels through here so a missing app handle (the
/// window not built yet, or already torn down) is always a warning rather than
/// a silent drop.
fn emit_to_frontend<P: Serialize + Clone>(event_name: &str, payload: P) {
    // Whatever the window is told about may change the station health.
    crate::health::touch();
    let Some(app_handle) = get_app_handle() else {
        if !HEADLESS.load(Ordering::Relaxed) {
            log::warn!("emit '{}' skipped: app handle not set", event_name);
        }
        return;
    };
    match app_handle.emit(event_name, payload) {
        Ok(()) => log::debug!("'{}' has been sent", event_name),
        Err(e) => log::error!("emit '{}' failed: {:?}", event_name, e),
    }
}

/// Represents the state of a tachograph card.
///
/// This structure holds information about a tachograph card currently being
/// interacted with through a smart card reader.
///
/// # Fields
///
/// * `iccid` - The card's extended serial number read from `EF_ICC`.
/// * `reader_name` - The name of the smart card reader through which the card is being accessed.
/// * `card_state` - A string describing the current state of the card (the PC/SC state flags, e.g. "State(CHANGED | PRESENT)", or "PRESENT").
/// * `card_number` - The identification number of the tachograph card.
#[derive(Clone, serde::Serialize)]
pub struct TachoState {
    pub iccid: String,
    pub reader_name: String,
    pub card_state: String,
    pub card_number: String,
    pub online: Option<bool>,
    pub authentication: Option<bool>,
    /// Why the server does not serve this card although its session is up
    /// (`not_registered`, `wrong_device_type`); `None` when it does.
    pub problem: Option<String>,
}

/// Whether a reader state means the reader left the bus: its UI row goes for
/// good. One rule for the replay map here and the sweep's list of reported
/// readers (`smart_card::note_reported_reader`).
pub fn is_reader_gone_state(card_state: &str) -> bool {
    card_state.contains("UNKNOWN") || card_state.contains("IGNORE")
}

/// Reports the state of one reader to the frontend and keeps it for the
/// replay. The state sent is always complete: the session flags an event
/// leaves out are merged in here (`merge_session_flags`), so the frontend
/// takes every state as it is, live and after a reload alike.
pub fn card_emit_event(
    event_name: &str,
    iccid: String,
    reader_name: String,
    card_state: String,
    card_number: String,
    online: Option<bool>,
    authentication: Option<bool>,
) {
    // Emitted under the lock: a replay must not land an older state after this one.
    // The problem is read under it too, so a concurrent `set_card_problem` is never undone.
    let mut readers = crate::lock(&READER_STATES);
    let problem = crate::lock(&CARD_PROBLEMS).get(&card_number).cloned();

    // A reader that left the bus is dropped from the UI for good.
    if is_reader_gone_state(&card_state) {
        readers.remove(&reader_name);
        let payload = TachoState {
            iccid,
            reader_name,
            card_state,
            card_number,
            online,
            authentication,
            problem,
        };
        emit_to_frontend(event_name, payload);
        return;
    }

    let (online, authentication) = merge_session_flags(
        readers.get(&reader_name),
        &iccid,
        &card_number,
        online,
        authentication,
    );
    let payload = TachoState {
        iccid,
        reader_name,
        card_state,
        card_number,
        online,
        authentication,
        problem,
    };
    readers.insert(payload.reader_name.clone(), payload.clone());
    emit_to_frontend(event_name, payload);
}

/// The session flags of a new reader state. Neither emitter knows both: the
/// PC/SC monitor reports a card without them, and the card's MQTT session
/// reports `online` alone on connecting or losing the link. A flag an event
/// leaves out keeps its value from the reader's last state of the same card:
/// the same ICCID under the same card number. A card unlinked from its number
/// (or linked to another one) is a new session and inherits nothing.
/// An offline session authenticates nothing: `online: false` clears the
/// authentication flag.
fn merge_session_flags(
    previous: Option<&TachoState>,
    iccid: &str,
    card_number: &str,
    online: Option<bool>,
    authentication: Option<bool>,
) -> (Option<bool>, Option<bool>) {
    let same_card = previous.filter(|p| {
        !iccid.is_empty()
            && !card_number.is_empty()
            && p.iccid == iccid
            && p.card_number == card_number
    });
    let merged_online = online.or_else(|| same_card.and_then(|p| p.online));
    let merged_authentication = if online == Some(false) {
        Some(false)
    } else {
        authentication.or_else(|| same_card.and_then(|p| p.authentication))
    };
    (merged_online, merged_authentication)
}

// Last reported state of every reader, keyed by reader name. A rescan
// re-reports only cards that are not served yet — a card with a live session
// is left alone, so a reloaded webview would not see it until its next MQTT
// event. Replayed on `frontend-loaded` instead.
static READER_STATES: LazyLock<Mutex<std::collections::BTreeMap<String, TachoState>>> =
    LazyLock::new(|| Mutex::new(std::collections::BTreeMap::new()));

/// Reader cards the server refused to serve, by card number, with the
/// reason. Kept apart from the reader states: every state event of the
/// card carries it, whichever task emits the event. Locked only under
/// `READER_STATES`, so a state and its problem change together.
static CARD_PROBLEMS: LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Sets or clears the reason the server does not serve a reader card and
/// re-emits the state of the reader that holds it.
pub fn set_card_problem(card_number: &str, problem: Option<String>) {
    let mut readers = crate::lock(&READER_STATES);
    {
        let mut problems = crate::lock(&CARD_PROBLEMS);
        if problems.get(card_number) == problem.as_ref() {
            return;
        }
        match &problem {
            Some(reason) => problems.insert(card_number.to_string(), reason.clone()),
            None => problems.remove(card_number),
        };
    }
    for state in readers.values_mut() {
        if state.card_number == card_number {
            state.problem = problem.clone();
            emit_to_frontend("global-cards-sync", state.clone());
        }
    }
}

/// Whether any reader currently shows an authentication in progress (the
/// state its card session last reported).
pub fn any_reader_authenticating() -> bool {
    crate::lock(&READER_STATES)
        .values()
        .any(|state| state.authentication == Some(true))
}

/// The last reported state of every reader, for the station health.
pub fn reader_states_snapshot() -> Vec<TachoState> {
    crate::lock(&READER_STATES).values().cloned().collect()
}

/// Re-emits the last reported state of every reader (`global-cards-sync`).
pub fn emit_current_reader_states() {
    // Emitted under the lock, in order with `card_emit_event`.
    let readers = crate::lock(&READER_STATES);
    for state in readers.values() {
        emit_to_frontend("global-cards-sync", state.clone());
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CardConfigPayload {
    pub card_number: String,
    pub content: Option<CardConfig>,
}

pub fn emit_card_config_event(event_name: &str, card_number: String, config: Option<CardConfig>) {
    let payload = CardConfigPayload {
        card_number,
        content: config,
    };

    emit_to_frontend(event_name, payload);
}

#[derive(Clone, Serialize)]
pub struct NotificationPayload {
    pub notification_type: String,
    pub message: String,
}

// Last known app connection status. The connection task starts from setup(),
// before the webview loads, so the first OFFLINE->ONLINE emit can fire with no
// listener and be lost — the status is cached here and replayed on
// `frontend-loaded` (and pulled via the `get_app_connection_status` command).
static APP_ONLINE: AtomicBool = AtomicBool::new(false);
// Orders the status emits: a replay must not land an older status after a live one.
static APP_STATUS_ORDER: Mutex<()> = Mutex::new(());

/// Emits the app connection status to the frontend and caches it for replay.
pub fn app_emit_event(online: bool) {
    let _order = crate::lock(&APP_STATUS_ORDER);
    APP_ONLINE.store(online, Ordering::SeqCst);
    emit_to_frontend("app-connection-status", online);
    if online {
        // Connected: whatever the server refused before is settled.
        clear_app_refused();
        clear_tls_failure();
        clear_app_link_failure();
    }
}

/// The last failed attempt of the app connection: why it failed and when the
/// next one comes. The window shows it while the application is disconnected,
/// so "Disconnected" is never the whole story.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LinkFailure {
    /// Short stable kind, as in the log (`dns_lookup_failed`, `io_TimedOut`).
    pub kind: String,
    /// The same as a sentence for the user.
    pub text: String,
    /// Unix time of the failure, seconds.
    pub at: u64,
    /// Delay until the next attempt, counted from `at`.
    pub retry_in_secs: u64,
}

// Cached like the status above, for the same replay.
static APP_LINK_FAILURE: Mutex<Option<LinkFailure>> = Mutex::new(None);

/// Tells the frontend why the app connection failed and when it is retried.
pub fn app_link_failed(kind: &str, text: &str, retry_in_secs: u64) {
    let _order = crate::lock(&APP_STATUS_ORDER);
    let failure = LinkFailure {
        kind: kind.to_string(),
        text: text.to_string(),
        at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0),
        retry_in_secs,
    };
    *crate::lock(&APP_LINK_FAILURE) = Some(failure.clone());
    emit_to_frontend("app-connection-failure", Some(failure));
}

fn clear_app_link_failure() {
    if crate::lock(&APP_LINK_FAILURE).take().is_some() {
        emit_to_frontend("app-connection-failure", None::<LinkFailure>);
    }
}

/// Something on this computer that keeps the readers or a rack port from
/// working: a service that is not running, a permission the user lacks. The
/// window shows it with the way to fix it, since the hardware itself looks
/// merely absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StationProblem {
    /// Short stable kind: `pcsc_not_running`, `pcsc_denied`, `port_denied`.
    pub kind: String,
    /// What is wrong, as a sentence for the user.
    pub text: String,
    /// A command that fixes it, when there is one.
    pub fix: Option<String>,
}

/// The problems in effect, by what raised them (`readers`, `port:<name>`).
static STATION_PROBLEMS: Mutex<std::collections::BTreeMap<String, StationProblem>> =
    Mutex::new(std::collections::BTreeMap::new());

/// Raises (`Some`) or settles (`None`) the problem of one source; the window
/// gets the whole list whenever it changes.
pub fn set_station_problem(source: &str, problem: Option<StationProblem>) {
    let list = {
        let mut problems = crate::lock(&STATION_PROBLEMS);
        let changed = match problem {
            Some(problem) => problems.insert(source.to_string(), problem.clone()) != Some(problem),
            None => problems.remove(source).is_some(),
        };
        if !changed {
            return;
        }
        problems.values().cloned().collect::<Vec<_>>()
    };
    emit_to_frontend("station-problems", list);
}

/// Settles the problems of the sources under `prefix` that `keep` does not
/// name any more (a rack port that left the bus).
pub fn retain_station_problems(prefix: &str, keep: impl Fn(&str) -> bool) {
    let gone: Vec<String> = crate::lock(&STATION_PROBLEMS)
        .keys()
        .filter(|source| source.strip_prefix(prefix).is_some_and(|rest| !keep(rest)))
        .cloned()
        .collect();
    for source in gone {
        set_station_problem(&source, None);
    }
}

/// The problems in effect.
pub fn station_problems() -> Vec<StationProblem> {
    crate::lock(&STATION_PROBLEMS).values().cloned().collect()
}

/// Re-emits the problems in effect, for a freshly loaded webview.
pub fn emit_current_station_problems() {
    emit_to_frontend("station-problems", station_problems());
}

/// The last failure of the app connection, `None` while it is up or was
/// never tried.
pub fn app_link_failure() -> Option<LinkFailure> {
    crate::lock(&APP_LINK_FAILURE).clone()
}

fn clear_app_refused() {
    if lock_app_refused().take().is_some() {
        emit_to_frontend("app-connection-refused", None::<String>);
    }
}

/// The server is no longer known to refuse the app connection: it is not
/// reached at all, or the connection is being set up anew.
pub fn app_refusal_over() {
    let _order = crate::lock(&APP_STATUS_ORDER);
    clear_app_refused();
}

// Why the server refuses the app connection, as a text for the user; `None`
// while it does not. Cached like the status above, for the same replay.
static APP_REFUSED: Mutex<Option<String>> = Mutex::new(None);

fn lock_app_refused() -> std::sync::MutexGuard<'static, Option<String>> {
    crate::lock(&APP_REFUSED)
}

/// Tells the frontend that the server refuses the app connection, and why.
/// Returns false when it is told so already.
pub fn app_refused(message: String) -> bool {
    let _order = crate::lock(&APP_STATUS_ORDER);
    let mut refused = lock_app_refused();
    if refused.as_deref() == Some(message.as_str()) {
        return false;
    }
    *refused = Some(message.clone());
    emit_to_frontend("app-connection-refused", Some(message));
    true
}

/// A TLS connection the server's certificate (or handshake) refused: the
/// address it was refused on, why, and what to do about it, as sentences for
/// the user.
#[derive(Clone, PartialEq, Serialize)]
pub struct TlsFailure {
    pub host: String,
    pub reason: String,
    pub advice: String,
}

// The TLS failure the window shows; `None` while there is none. Cached like
// the refusal above, for the same replay. Every MQTT loop fails the same way
// on every retry: only a change of it reaches the window and the log.
static TLS_FAILURE: Mutex<Option<TlsFailure>> = Mutex::new(None);

/// Tells the frontend that TLS connections to the server fail, and why.
/// Returns false when it is told so already.
pub fn tls_failed(host: String, reason: String, advice: String) -> bool {
    let _order = crate::lock(&APP_STATUS_ORDER);
    let failure = TlsFailure {
        host,
        reason,
        advice,
    };
    let mut current = crate::lock(&TLS_FAILURE);
    if current.as_ref() == Some(&failure) {
        return false;
    }
    *current = Some(failure.clone());
    emit_to_frontend("tls-failure", Some(failure));
    true
}

fn clear_tls_failure() {
    if crate::lock(&TLS_FAILURE).take().is_some() {
        emit_to_frontend("tls-failure", None::<TlsFailure>);
    }
}

/// The connections are being set up anew (settings saved, a reconnect): a
/// TLS failure seen before is reported again if it repeats, so the window
/// shows it at the moment of connecting.
pub fn tls_failure_over() {
    let _order = crate::lock(&APP_STATUS_ORDER);
    clear_tls_failure();
}

/// Re-emits the cached app connection status. Called on `frontend-loaded` so a
/// freshly loaded webview shows the real status without waiting for the next
/// OFFLINE<->ONLINE transition.
pub fn emit_current_app_connection() {
    let _order = crate::lock(&APP_STATUS_ORDER);
    emit_to_frontend("app-connection-status", APP_ONLINE.load(Ordering::SeqCst));
    emit_to_frontend("app-connection-refused", lock_app_refused().clone());
    emit_to_frontend("tls-failure", crate::lock(&TLS_FAILURE).clone());
    emit_to_frontend(
        "app-connection-failure",
        crate::lock(&APP_LINK_FAILURE).clone(),
    );
}

/// The app connection for the station health: whether it is up, and whether
/// the server refuses it.
pub fn app_link_snapshot() -> (bool, bool) {
    let _order = crate::lock(&APP_STATUS_ORDER);
    (
        APP_ONLINE.load(Ordering::SeqCst),
        lock_app_refused().is_some(),
    )
}

/// Frontend pull of the cached app connection status — covers the race where
/// the webview mounts after the replay emit has already fired.
#[tauri::command]
pub fn get_app_connection_status() -> bool {
    APP_ONLINE.load(Ordering::SeqCst)
}

pub fn emit_notification_event(event_name: &str, payload: NotificationPayload) {
    emit_to_frontend(event_name, payload);
}

/// One card currently held in a rack slot, as reported by the server's rack
/// discovery. `card_number`/`name` are `None` when the card's ICCID is not in
/// the local config — the card is visible in the rack but not served.
#[derive(Clone, PartialEq, Serialize)]
pub struct RackCard {
    pub slot: u16,
    pub iccid: Option<String>,
    pub card_number: Option<String>,
    pub name: Option<String>,
    /// True once this card's rack-backed MQTT session is connected. `None` for
    /// a card the rack reports but TBA does not serve (unknown ICCID).
    pub online: Option<bool>,
    /// True while an APDU exchange is actually running on this card — drives
    /// the blinking activity icon, same as `Reader.authentication` does for a
    /// card in a plain PC/SC reader.
    pub authentication: Option<bool>,
    /// Why the server does not serve this card although its session is up:
    /// `unconfirmed` until the server answers the link report, then the reason
    /// it gave (`not_registered`, `wrong_device_type`). `None` once the server
    /// confirmed the card, and with a server that sends no confirmations.
    pub problem: Option<String>,
}

/// Slots of one rack per class, as the local rack engine classes them from
/// the status polls (`com_port::local`): every address of the reader chain
/// is in exactly one list. Slot numbers, not wire bytes.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RackSlotStates {
    /// A working reader without a card: a card can go here.
    pub free: Vec<u16>,
    /// An empty reader that does not answer the rack.
    pub faulty: Vec<u16>,
    /// A card the server has not identified (yet): discovery pending, or busy.
    pub card: Vec<u16>,
    /// A card the server identified and handed over in the card set.
    pub discovered: Vec<u16>,
    /// A card in error: the rack reports it failed, or its discovery did.
    pub error: Vec<u16>,
    /// A gap in the addressing (a DIP-set block boundary), not a slot.
    pub absent: Vec<u16>,
}

/// Why a slot of the rack is in error: `rack_error` when the rack reports the
/// card in error itself, otherwise the reason its identification failed
/// (`unexpected_reply`, `no_reply`, ...).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RackSlotError {
    pub slot: u16,
    pub reason: String,
}

/// Slot table of one rack: what every address of its reader chain holds and
/// the counters the UI shows. Informational: nothing is opened or closed
/// through it. `None` for a rack the server drives itself.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RackSlots {
    /// Highest address that answered: the end of the reader chain.
    pub hi: u16,
    /// Readers in the chain (addressing gaps excluded).
    pub total: u16,
    /// Readers holding a card, in any state.
    pub occupied: u16,
    /// `total - occupied`: working and faulty empty readers alike.
    pub free: u16,
    pub states: RackSlotStates,
    /// One entry per slot of `states.error`.
    pub errors: Vec<RackSlotError>,
}

/// State of one connected card rack, pushed to the frontend. Carries only
/// device identity + presence + the (eventual) card list — no wire protocol.
#[derive(Clone, Serialize)]
pub struct RackState {
    /// Stable identity of this rack: its rack id, derived from the device
    /// serial (the server addresses the rack by it on the application
    /// connection). Keys the rack list in the UI and every per-rack update.
    pub id: String,
    pub connected: bool,
    pub name: String,
    pub serial: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub cards: Vec<RackCard>,
    /// True once the server has finished enumerating the rack, so the UI can
    /// stop its "scanning" indicator instead of guessing from a silence
    /// timeout. Set when the server publishes the rack's card set, which
    /// closes its discovery chain (see `handle_cards_set`).
    pub scan_complete: bool,
    /// The slot table of this rack, built by its local engine; `None` until
    /// the first status poll, and for a rack the server drives itself.
    pub slots: Option<RackSlots>,
}

// Last known state of every rack reported this session, keyed by rack id.
// The rack monitor runs independently of the frontend, so an emit can fire
// before the UI has subscribed (the event would be lost) — the states are
// cached and re-emitted when the frontend (re)loads. BTreeMap: the emitted
// list is ordered by rack id (i.e. by device serial), so the UI order is
// stable across updates and restarts.
static RACK_STATES: LazyLock<Mutex<std::collections::BTreeMap<String, RackState>>> =
    LazyLock::new(|| Mutex::new(std::collections::BTreeMap::new()));

/// Emits the full rack list to the frontend (event `rack-state`). The payload
/// is always every known rack, so the frontend replaces its list wholesale and
/// never has to merge deltas.
fn emit_rack_states(states: Vec<RackState>) {
    emit_to_frontend("rack-state", states);
}

/// Applies one mutation to the rack map under its lock and emits the full list
/// when the mutation reports a change. The single lock-mutate-snapshot-emit
/// sequence every per-rack update goes through — the list is emitted inside
/// the lock, so concurrent updates cannot emit lists that reorder each other's
/// changes.
fn mutate_rack_states_and_emit(
    mutate: impl FnOnce(&mut std::collections::BTreeMap<String, RackState>) -> bool,
) {
    let mut guard = crate::lock(&RACK_STATES);
    if !mutate(&mut guard) {
        return;
    }
    emit_rack_states(guard.values().cloned().collect());
}

/// Upserts one rack's state (keyed by its rack id) and emits the full rack
/// list, caching it so a freshly-loaded frontend can be brought up to date via
/// [`emit_current_rack_state`]. A disconnected rack stays in the list marked
/// `connected: false` — "was here and vanished" is useful diagnostics.
pub fn rack_emit_event(state: RackState) {
    mutate_rack_states_and_emit(|states| {
        states.insert(state.id.clone(), state);
        true
    });
}

/// Updates the card list of one rack and re-emits the full list. Called by the
/// rack module as rack-backed card sessions are spawned and closed; a no-op
/// when that rack has never been reported, or the list did not change (every
/// card set re-lists the cards that stayed where they were).
pub fn rack_update_cards(rack_id: &str, cards: Vec<RackCard>) {
    mutate_rack_states_and_emit(|states| match states.get_mut(rack_id) {
        Some(state) if state.cards != cards => {
            state.cards = cards;
            true
        }
        _ => false,
    });
}

/// Replaces the slot table of one rack and re-emits the full list; a no-op
/// when that rack has never been reported, or the table did not change (the
/// engine hands one over after every status poll).
pub fn rack_update_slots(rack_id: &str, slots: RackSlots) {
    mutate_rack_states_and_emit(|states| match states.get_mut(rack_id) {
        Some(state) if state.slots.as_ref() != Some(&slots) => {
            state.slots = Some(slots);
            true
        }
        _ => false,
    });
}

/// Marks one rack's scan as finished and re-emits the list, so the UI can end
/// that rack's "scanning" indicator on a real signal rather than a silence
/// timeout. A no-op when the rack is unknown or already marked.
pub fn rack_mark_scan_complete(rack_id: &str) {
    mutate_rack_states_and_emit(|states| match states.get_mut(rack_id) {
        Some(state) if !state.scan_complete => {
            state.scan_complete = true;
            log::info!("RACK {} | phase=discovery status=scan_complete", rack_id);
            true
        }
        // Already complete, or unknown rack — nothing to announce.
        _ => false,
    });
}

/// Drops one rack's slot table: its local engine stopped, and a table nobody
/// updates would keep showing stale slot states.
pub fn rack_clear_slots(rack_id: &str) {
    mutate_rack_states_and_emit(|states| match states.get_mut(rack_id) {
        Some(state) if state.slots.is_some() => {
            state.slots = None;
            true
        }
        _ => false,
    });
}

/// Marks one rack's scan as running again: its cards are being re-discovered.
pub fn rack_mark_scan_started(rack_id: &str) {
    mutate_rack_states_and_emit(|states| match states.get_mut(rack_id) {
        Some(state) if state.scan_complete => {
            state.scan_complete = false;
            true
        }
        _ => false,
    });
}

/// The last known state of every rack, for the station health.
pub fn rack_states_snapshot() -> Vec<RackState> {
    crate::lock(&RACK_STATES).values().cloned().collect()
}

/// Re-emits the cached rack list to the frontend, if any. Called on
/// `frontend-loaded` so the UI shows the racks immediately on (re)load, without
/// waiting for the next connect/disconnect transition.
pub fn emit_current_rack_state() {
    // Emitted under the lock, in order with `mutate_rack_states_and_emit`.
    let guard = crate::lock(&RACK_STATES);
    if !guard.is_empty() {
        emit_rack_states(guard.values().cloned().collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICCID: &str = "0011223344556677";
    const NUMBER: &str = "AAAA000000000001";

    fn state(
        iccid: &str,
        card_number: &str,
        online: Option<bool>,
        auth: Option<bool>,
    ) -> TachoState {
        TachoState {
            iccid: iccid.into(),
            reader_name: "reader".into(),
            card_state: "PRESENT".into(),
            card_number: card_number.into(),
            online,
            authentication: auth,
            problem: None,
        }
    }

    #[test]
    fn a_flag_left_out_keeps_the_value_of_the_same_card() {
        let authenticating = state(ICCID, NUMBER, Some(true), Some(true));
        // A monitor event carries neither flag.
        assert_eq!(
            merge_session_flags(Some(&authenticating), ICCID, NUMBER, None, None),
            (Some(true), Some(true))
        );
        // The session reconnecting during an authentication reports `online` alone.
        assert_eq!(
            merge_session_flags(Some(&authenticating), ICCID, NUMBER, Some(true), None),
            (Some(true), Some(true))
        );
        // A flag the event carries wins.
        assert_eq!(
            merge_session_flags(
                Some(&authenticating),
                ICCID,
                NUMBER,
                Some(true),
                Some(false)
            ),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn an_offline_session_authenticates_nothing() {
        let authenticating = state(ICCID, NUMBER, Some(true), Some(true));
        assert_eq!(
            merge_session_flags(Some(&authenticating), ICCID, NUMBER, Some(false), None),
            (Some(false), Some(false))
        );
        assert_eq!(
            merge_session_flags(None, ICCID, NUMBER, Some(false), Some(true)),
            (Some(false), Some(false))
        );
    }

    #[test]
    fn another_card_or_number_inherits_nothing() {
        let online = state(ICCID, NUMBER, Some(true), Some(false));
        // Another card in the same reader.
        assert_eq!(
            merge_session_flags(Some(&online), "FFEEDDCCBBAA9988", NUMBER, None, None),
            (None, None)
        );
        // The same card unlinked from its number: the monitor reports it with
        // no number, and the old session's flags must not come back.
        assert_eq!(
            merge_session_flags(Some(&online), ICCID, "", None, None),
            (None, None)
        );
        // The same card linked to another number.
        assert_eq!(
            merge_session_flags(Some(&online), ICCID, "BBBB000000000002", None, None),
            (None, None)
        );
        // A card read without an ICCID (a failed probe).
        assert_eq!(
            merge_session_flags(Some(&online), "", NUMBER, None, None),
            (None, None)
        );
        // Nothing reported before.
        assert_eq!(
            merge_session_flags(None, ICCID, NUMBER, None, None),
            (None, None)
        );
    }

    #[test]
    fn the_replay_keeps_the_merged_state() {
        let reader = "TEST READER merged-replay";
        let stored = || {
            crate::lock(&READER_STATES)
                .get(reader)
                .map(|s| (s.online, s.authentication))
        };
        let emit = |online, auth| {
            card_emit_event(
                "global-cards-sync",
                ICCID.into(),
                reader.into(),
                "PRESENT".into(),
                NUMBER.into(),
                online,
                auth,
            )
        };
        emit(Some(true), Some(true));
        emit(Some(true), None);
        assert_eq!(stored(), Some((Some(true), Some(true))));
        card_emit_event(
            "global-cards-sync",
            String::new(),
            reader.into(),
            "State(CHANGED | UNKNOWN)".into(),
            String::new(),
            None,
            None,
        );
        assert_eq!(stored(), None);
    }
}
