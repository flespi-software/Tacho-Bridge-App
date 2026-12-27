//! Station health: what an operator would otherwise have to open the window
//! to learn. One snapshot of the server link, the readers, the racks and the
//! card list feeds three consumers: the tray (icon badge, tooltip and status
//! lines, see `tray`), the operating system notifications (`notices`) and the
//! `health` key of the settings report sent to the server.
//!
//! The snapshot is built from the caches the window is fed from
//! (`global_app_handle`, the config cache), so the tray and the card board
//! cannot disagree. The counting rules are the card board's
//! (`src/components/cardBoard.ts`): what is online, unknown or in need of
//! attention there is the same here.

pub(crate) mod notices;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::CardConfig;
use crate::global_app_handle::{RackState, StationProblem, TachoState};

/// A card expiring within this many days, or already expired, needs
/// attention, unless the settings say otherwise. The threshold of the card
/// board (`expiryWarnDays`).
#[cfg(test)]
pub const EXPIRY_WARN_DAYS: i64 = crate::config::EXPIRY_WARN_DAYS_DEFAULT as i64;

const DAY_SECS: i64 = 86_400;

/// The application connection to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerLink {
    /// No server address is saved yet.
    NotConfigured,
    /// The server is not reached.
    Offline,
    /// The server is reached and refuses the application.
    Refused,
    Connected,
}

/// How bad the worst thing in a snapshot is: the badge of the tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Ok,
    /// Something needs a look, the cards that are served keep working.
    Warning,
    /// No server connection: nothing authenticates.
    Error,
}

/// The counters of one snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub server: ServerLink,
    /// Smart card readers PC/SC reports.
    pub readers: usize,
    pub racks: usize,
    /// Names of the racks that are disconnected.
    pub racks_down: Vec<String>,
    /// Cards in the configuration.
    pub cards_configured: usize,
    /// Configured cards that sit in a reader or a rack.
    pub cards_inserted: usize,
    /// Inserted cards whose session is up and served by the server.
    pub cards_online: usize,
    /// Inserted cards the configuration does not know.
    pub cards_unknown: usize,
    /// Inserted cards the server refuses to serve.
    pub cards_unserved: usize,
    /// Rack slots in error.
    pub slot_errors: usize,
    /// Inserted cards expiring within the warning period.
    pub cards_expiring: usize,
    pub cards_expired: usize,
    /// Inserted cards whose last authentication failed.
    pub cards_auth_failed: usize,
    /// Cards that report another card number than they are configured under.
    pub cards_wrong_number: usize,
    /// Kinds of the problems of this computer that keep readers or a rack
    /// port from working (`pcsc_not_running`, `pcsc_denied`, `port_denied`).
    pub problems: Vec<String>,
    /// Cards and slots that need a look, each counted once.
    pub attention: usize,
}

/// One configured card that sits in a reader or a rack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardHealth {
    pub number: String,
    /// The name with the number, or the number alone for an unnamed card.
    pub label: String,
    /// Whole days until the card expires, negative once expired.
    pub days_to_expiry: Option<i64>,
    pub last_auth: Option<(u64, bool)>,
}

/// One rack reported in this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RackHealth {
    pub id: String,
    pub name: String,
    pub connected: bool,
}

/// The health of the station at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub health: Health,
    pub cards: Vec<CardHealth>,
    pub racks: Vec<RackHealth>,
    /// Days before its expiry a card starts to need attention.
    pub expiry_warn_days: i64,
}

/// What a snapshot is built from.
pub struct Sources<'a> {
    pub server_configured: bool,
    pub app_online: bool,
    pub app_refused: bool,
    pub readers: &'a [TachoState],
    pub racks: &'a [RackState],
    pub cards: &'a HashMap<String, CardConfig>,
    pub problems: &'a [StationProblem],
    /// Days before its expiry a card starts to need attention.
    pub expiry_warn_days: i64,
    /// Unix time, seconds.
    pub now: u64,
}

/// The first meaningful PC/SC flag of a reader state: the monitor reports the
/// bitflags form "State(CHANGED | PRESENT)", a card session a bare "PRESENT".
/// The rule of the window (`readerStatus` in `readerEvents.ts`).
fn reader_status(card_state: &str) -> &str {
    let inner = match (card_state.find('('), card_state.rfind(')')) {
        (Some(open), Some(close)) if open < close => &card_state[open + 1..close],
        _ => card_state,
    };
    let mut flags = inner.split('|').map(str::trim).filter(|f| !f.is_empty());
    let first = flags.next().unwrap_or("");
    if first != "CHANGED" {
        return first;
    }
    flags.find(|f| *f != "CHANGED").unwrap_or(first)
}

/// Whether the server refuses a card whose session is up. `unconfirmed` is
/// the wait for its answer, not a refusal.
fn refused_by_server(online: bool, problem: Option<&str>) -> bool {
    online && problem.is_some_and(|reason| reason != "unconfirmed")
}

/// Collects the inserted configured cards, each once.
struct Tally<'a> {
    configured: &'a HashMap<String, CardConfig>,
    now: u64,
    warn_days: i64,
    health: Health,
    cards: Vec<CardHealth>,
    seen: HashSet<String>,
}

impl Tally<'_> {
    fn inserted(&mut self, number: &str, served: bool, unserved: bool, slot_error: bool) {
        if !self.seen.insert(number.to_string()) {
            return;
        }
        let config = self.configured.get(number);
        let days_to_expiry = config
            .and_then(|card| card.expire)
            .filter(|expire| *expire > 0)
            .map(|expire| (expire as i64 - self.now as i64).div_euclid(DAY_SECS));
        let last_auth = config.and_then(|card| card.last_auth);
        let expired = days_to_expiry.is_some_and(|days| days < 0);
        let expiring = days_to_expiry.is_some_and(|days| (0..=self.warn_days).contains(&days));
        let auth_failed = last_auth.is_some_and(|(_, success)| !success);
        let wrong_number = config.is_some_and(|card| card.mismatched_number(number).is_some());

        self.health.cards_inserted += 1;
        self.health.cards_online += usize::from(served);
        self.health.cards_unserved += usize::from(unserved);
        self.health.cards_expired += usize::from(expired);
        self.health.cards_expiring += usize::from(expiring);
        self.health.cards_auth_failed += usize::from(auth_failed);
        self.health.cards_wrong_number += usize::from(wrong_number);
        if unserved || slot_error || expired || expiring || auth_failed || wrong_number {
            self.health.attention += 1;
        }

        let name = config
            .and_then(|card| card.name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        self.cards.push(CardHealth {
            number: number.to_string(),
            label: match name {
                Some(name) => format!("{name} ({number})"),
                None => number.to_string(),
            },
            days_to_expiry,
            last_auth,
        });
    }
}

/// Builds the snapshot of the given state.
pub fn summarize(src: &Sources) -> Snapshot {
    let server = if !src.server_configured {
        ServerLink::NotConfigured
    } else if src.app_online {
        ServerLink::Connected
    } else if src.app_refused {
        ServerLink::Refused
    } else {
        ServerLink::Offline
    };
    let mut tally = Tally {
        configured: src.cards,
        now: src.now,
        warn_days: src.expiry_warn_days,
        health: Health {
            server,
            readers: src.readers.len(),
            racks: src.racks.len(),
            racks_down: Vec::new(),
            cards_configured: src.cards.len(),
            cards_inserted: 0,
            cards_online: 0,
            cards_unknown: 0,
            cards_unserved: 0,
            slot_errors: 0,
            cards_expiring: 0,
            cards_expired: 0,
            cards_auth_failed: 0,
            cards_wrong_number: 0,
            problems: src.problems.iter().map(|p| p.kind.clone()).collect(),
            attention: 0,
        },
        cards: Vec::new(),
        seen: HashSet::new(),
    };

    for reader in src.readers {
        let has_card = reader_status(&reader.card_state) == "PRESENT"
            || !reader.iccid.is_empty()
            || !reader.card_number.is_empty();
        if !has_card {
            continue;
        }
        if reader.card_number.is_empty() {
            tally.health.cards_unknown += 1;
            continue;
        }
        let online = reader.online == Some(true);
        let problem = reader.problem.as_deref();
        tally.inserted(
            &reader.card_number,
            online && problem.is_none(),
            refused_by_server(online, problem),
            false,
        );
    }

    let mut racks = Vec::with_capacity(src.racks.len());
    for rack in src.racks {
        racks.push(RackHealth {
            id: rack.id.clone(),
            name: rack.name.clone(),
            connected: rack.connected,
        });
        if !rack.connected {
            tally.health.racks_down.push(rack.name.clone());
        }
        // Only a connected rack has a live slot table.
        let mut error_slots: HashSet<u16> = match (&rack.slots, rack.connected) {
            (Some(slots), true) => slots.states.error.iter().copied().collect(),
            _ => HashSet::new(),
        };
        tally.health.slot_errors += error_slots.len();
        for card in &rack.cards {
            let slot_error = error_slots.remove(&card.slot);
            let Some(number) = card.card_number.as_deref().filter(|n| !n.is_empty()) else {
                tally.health.cards_unknown += 1;
                tally.health.attention += usize::from(slot_error);
                continue;
            };
            let online = rack.connected && card.online == Some(true);
            let problem = card.problem.as_deref();
            tally.inserted(
                number,
                online && problem.is_none(),
                refused_by_server(online, problem),
                slot_error,
            );
        }
        // Slots in error whose card was never identified.
        tally.health.attention += error_slots.len();
    }

    Snapshot {
        health: tally.health,
        cards: tally.cards,
        racks,
        expiry_warn_days: src.expiry_warn_days,
    }
}

/// "1 card", "3 cards".
fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

impl Health {
    pub fn severity(&self) -> Severity {
        if self.server != ServerLink::Connected {
            Severity::Error
        } else if self.attention > 0
            || self.cards_unknown > 0
            || !self.racks_down.is_empty()
            || !self.problems.is_empty()
        {
            Severity::Warning
        } else {
            Severity::Ok
        }
    }

    /// The server link in a few words, for the tray.
    pub fn link_line(&self) -> &'static str {
        match self.server {
            ServerLink::Connected => "Server: connected",
            ServerLink::Offline => "Server: no connection",
            ServerLink::Refused => "Server: application refused",
            ServerLink::NotConfigured => "Server: address not set",
        }
    }

    /// The cards in a few words, for the tray: "12 of 14 cards online · 2
    /// need attention · 1 unknown · rack disconnected".
    pub fn cards_line(&self) -> String {
        let mut parts = Vec::new();
        if self.cards_inserted == 0 {
            parts.push("No cards inserted".to_string());
        } else {
            parts.push(format!(
                "{} of {} online",
                self.cards_online,
                plural(self.cards_inserted, "card")
            ));
        }
        match self.attention {
            0 => {}
            1 => parts.push("1 needs attention".to_string()),
            n => parts.push(format!("{n} need attention")),
        }
        if self.cards_unknown > 0 {
            parts.push(format!("{} unknown", self.cards_unknown));
        }
        match self.racks_down.len() {
            0 => {}
            1 => parts.push("rack disconnected".to_string()),
            n => parts.push(format!("{n} racks disconnected")),
        }
        if self.problems.iter().any(|kind| kind.starts_with("pcsc_")) {
            parts.push("card readers unavailable".to_string());
        }
        if self.problems.iter().any(|kind| kind == "port_denied") {
            parts.push("no access to the rack port".to_string());
        }
        parts.join(" · ")
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// The snapshot of the station as it is now.
pub fn snapshot() -> Snapshot {
    let readers = crate::global_app_handle::reader_states_snapshot();
    let racks = crate::global_app_handle::rack_states_snapshot();
    let (app_online, app_refused) = crate::global_app_handle::app_link_snapshot();
    let cards = crate::config::cards_snapshot();
    let problems = crate::global_app_handle::station_problems();
    summarize(&Sources {
        server_configured: !crate::config::server_host().trim().is_empty(),
        app_online,
        app_refused,
        readers: &readers,
        racks: &racks,
        cards: &cards,
        problems: &problems,
        expiry_warn_days: i64::from(crate::config::expiry_warn_days()),
        now: unix_now(),
    })
}

/// The `health` key of the settings report: what the server cannot see from
/// its side of the connections. The contract is in `communication_protocol.md`.
pub fn report_json() -> serde_json::Value {
    let snapshot = snapshot();
    let mut report = report_of(&snapshot.health);
    // The period `cards.expiring` is counted with: a setting of the station.
    report["expiry_warn_days"] = snapshot.expiry_warn_days.into();
    report
}

fn report_of(health: &Health) -> serde_json::Value {
    serde_json::json!({
        "readers": health.readers,
        "racks": {
            "total": health.racks,
            "connected": health.racks - health.racks_down.len(),
        },
        "cards": {
            "configured": health.cards_configured,
            "inserted": health.cards_inserted,
            "online": health.cards_online,
            "unknown": health.cards_unknown,
            "unserved": health.cards_unserved,
            "expiring": health.cards_expiring,
            "expired": health.cards_expired,
            "auth_failed": health.cards_auth_failed,
            "wrong_number": health.cards_wrong_number,
        },
        "slot_errors": health.slot_errors,
        "problems": health.problems,
        "attention": health.attention,
    })
}

/// Raised by every state change the window is told about.
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Something the health is built from has changed: the tray and the
/// notifications catch up within `SETTLE`.
pub fn touch() {
    CHANGED.notify_one();
}

/// A burst of changes (a rack scan, a reconnect of every card) is taken as one.
const SETTLE: Duration = Duration::from_secs(1);

/// The refresh without any change: time alone moves an expiry date closer
/// and makes an outage long enough to tell about.
const TICK: Duration = Duration::from_secs(60);

/// Keeps the tray and the operating system notifications in step with the
/// station health. Runs for the life of the window application; a headless
/// run has neither.
pub async fn run(app: tauri::AppHandle) {
    let mut notifier = notices::Notifier::new(unix_now());
    let mut shown = crate::tray::Shown::default();
    loop {
        if !crate::shutdown::is_exiting() {
            let snapshot = snapshot();
            crate::tray::show_health(&app, &snapshot.health, &mut shown);
            // The state advances with the switch off too, so switching it on
            // does not tell about everything that happened before.
            let notices = notifier.step(&snapshot, unix_now());
            if crate::config::os_notifications() {
                for notice in &notices {
                    notices::show(&app, notice);
                }
            }
        }
        tokio::select! {
            _ = CHANGED.notified() => {}
            _ = tokio::time::sleep(TICK) => {}
        }
        tokio::time::sleep(SETTLE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_app_handle::{RackCard, RackSlotStates, RackSlots};

    const NOW: u64 = 1_800_000_000;

    fn card(name: &str, expire_in_days: Option<i64>, last_auth: Option<bool>) -> CardConfig {
        CardConfig {
            iccid: "0011223344556677".into(),
            expire: expire_in_days.map(|days| (NOW as i64 + days * DAY_SECS + 60) as u64),
            name: Some(name.into()),
            t_protocol: None,
            card_type: None,
            structure_version: None,
            company_name: None,
            company_address: None,
            last_auth: last_auth.map(|success| (NOW - 100, success)),
            ..Default::default()
        }
    }

    fn reader(name: &str, state: &str, number: &str, online: Option<bool>) -> TachoState {
        TachoState {
            iccid: if state.contains("PRESENT") {
                "AABB".into()
            } else {
                String::new()
            },
            reader_name: name.into(),
            card_state: state.into(),
            card_number: number.into(),
            online,
            authentication: None,
            problem: None,
        }
    }

    fn rack_card(slot: u16, number: Option<&str>, online: bool, problem: Option<&str>) -> RackCard {
        RackCard {
            slot,
            iccid: Some(format!("ICC{slot}")),
            card_number: number.map(str::to_string),
            name: None,
            online: number.map(|_| online),
            authentication: None,
            problem: problem.map(str::to_string),
        }
    }

    fn rack(connected: bool, cards: Vec<RackCard>, error_slots: Vec<u16>) -> RackState {
        RackState {
            id: "rack-1".into(),
            connected,
            name: "Rack A".into(),
            serial: None,
            manufacturer: None,
            product: None,
            vid: None,
            pid: None,
            cards,
            scan_complete: true,
            slots: Some(RackSlots {
                hi: 20,
                total: 20,
                occupied: 3,
                free: 17,
                states: RackSlotStates {
                    error: error_slots,
                    ..RackSlotStates::default()
                },
                errors: Vec::new(),
            }),
        }
    }

    fn sources<'a>(
        readers: &'a [TachoState],
        racks: &'a [RackState],
        cards: &'a HashMap<String, CardConfig>,
    ) -> Sources<'a> {
        Sources {
            server_configured: true,
            app_online: true,
            app_refused: false,
            readers,
            racks,
            cards,
            problems: &[],
            expiry_warn_days: EXPIRY_WARN_DAYS,
            now: NOW,
        }
    }

    #[test]
    fn the_warning_period_decides_which_cards_expire_soon() {
        let cards = HashMap::from([("AAAA000000000001".to_string(), card("A", Some(45), None))]);
        let readers = [reader("R1", "PRESENT", "AAAA000000000001", Some(true))];
        let mut src = sources(&readers, &[], &cards);
        let health = summarize(&src).health;
        assert_eq!((health.cards_expiring, health.attention), (0, 0));

        src.expiry_warn_days = 60;
        let snapshot = summarize(&src);
        assert_eq!(
            (snapshot.health.cards_expiring, snapshot.health.attention),
            (1, 1)
        );
        assert_eq!(snapshot.expiry_warn_days, 60);

        // an expired card needs attention whatever the period is
        let cards = HashMap::from([("AAAA000000000001".to_string(), card("A", Some(-1), None))]);
        let mut src = sources(&readers, &[], &cards);
        src.expiry_warn_days = 1;
        assert_eq!(summarize(&src).health.cards_expired, 1);
    }

    #[test]
    fn a_problem_of_this_computer_is_a_warning_and_is_named() {
        let cards = HashMap::new();
        let problems = [
            StationProblem {
                kind: "pcsc_not_running".into(),
                text: "…".into(),
                fix: None,
            },
            StationProblem {
                kind: "port_denied".into(),
                text: "…".into(),
                fix: None,
            },
        ];
        let mut src = sources(&[], &[], &cards);
        assert_eq!(summarize(&src).health.severity(), Severity::Ok);
        src.problems = &problems;
        let health = summarize(&src).health;
        assert_eq!(health.problems, ["pcsc_not_running", "port_denied"]);
        assert_eq!(health.severity(), Severity::Warning);
        assert_eq!(
            health.cards_line(),
            "No cards inserted · card readers unavailable · no access to the rack port"
        );
        assert_eq!(report_of(&health)["problems"][1], "port_denied");
    }

    #[test]
    fn reader_status_is_the_first_meaningful_flag() {
        assert_eq!(reader_status("State(CHANGED | PRESENT)"), "PRESENT");
        assert_eq!(reader_status("State(PRESENT | INUSE)"), "PRESENT");
        assert_eq!(reader_status("PRESENT"), "PRESENT");
        assert_eq!(reader_status("State(CHANGED | EMPTY)"), "EMPTY");
        assert_eq!(reader_status("State(CHANGED)"), "CHANGED");
        assert_eq!(reader_status(""), "");
    }

    #[test]
    fn the_server_link_follows_the_app_connection() {
        let cards = HashMap::new();
        let link = |configured, online, refused| {
            summarize(&Sources {
                server_configured: configured,
                app_online: online,
                app_refused: refused,
                ..sources(&[], &[], &cards)
            })
            .health
            .server
        };
        assert_eq!(link(false, false, false), ServerLink::NotConfigured);
        assert_eq!(link(true, false, false), ServerLink::Offline);
        assert_eq!(link(true, false, true), ServerLink::Refused);
        assert_eq!(link(true, true, false), ServerLink::Connected);
    }

    #[test]
    fn reader_cards_are_counted_as_the_card_board_counts_them() {
        let cards = HashMap::from([
            (
                "AAAA000000000001".to_string(),
                card("Good", Some(400), Some(true)),
            ),
            (
                "AAAA000000000002".to_string(),
                card("Soon", Some(10), Some(true)),
            ),
            (
                "AAAA000000000003".to_string(),
                card("Old", Some(-5), Some(false)),
            ),
        ]);
        let mut refused = reader("R4", "PRESENT", "AAAA000000000003", Some(true));
        refused.problem = Some("not_registered".into());
        let readers = [
            reader(
                "R1",
                "State(CHANGED | PRESENT)",
                "AAAA000000000001",
                Some(true),
            ),
            reader("R2", "PRESENT", "AAAA000000000002", Some(false)),
            reader("R3", "State(CHANGED | PRESENT)", "", None),
            refused,
            reader("R5", "State(CHANGED | EMPTY)", "", None),
        ];
        let snapshot = summarize(&sources(&readers, &[], &cards));
        let health = &snapshot.health;
        assert_eq!(health.readers, 5);
        assert_eq!(health.cards_configured, 3);
        assert_eq!(health.cards_inserted, 3);
        assert_eq!(health.cards_online, 1);
        assert_eq!(health.cards_unknown, 1);
        assert_eq!(health.cards_unserved, 1);
        assert_eq!(health.cards_expiring, 1);
        assert_eq!(health.cards_expired, 1);
        assert_eq!(health.cards_auth_failed, 1);
        // the expiring card, and the expired one that is also refused and failed
        assert_eq!(health.attention, 2);
        assert_eq!(health.severity(), Severity::Warning);
        assert_eq!(
            snapshot.cards[0],
            CardHealth {
                number: "AAAA000000000001".into(),
                label: "Good (AAAA000000000001)".into(),
                days_to_expiry: Some(400),
                last_auth: Some((NOW - 100, true)),
            }
        );
        assert_eq!(snapshot.cards[1].days_to_expiry, Some(10));
        assert_eq!(snapshot.cards[2].days_to_expiry, Some(-5));
    }

    #[test]
    fn a_card_reporting_another_number_needs_attention() {
        let mut wrong = card("Wrong", None, Some(true));
        wrong.number_on_card = Some("BBBB000000000002".into());
        let mut right = card("Right", None, Some(true));
        right.number_on_card = Some("cccc000000000003".into());
        let cards = HashMap::from([
            ("AAAA000000000001".to_string(), wrong),
            ("CCCC000000000003".to_string(), right),
        ]);
        let readers = [
            reader("R1", "PRESENT", "AAAA000000000001", Some(true)),
            reader("R2", "PRESENT", "CCCC000000000003", Some(true)),
        ];
        let health = summarize(&sources(&readers, &[], &cards)).health;
        assert_eq!(health.cards_online, 2);
        assert_eq!(health.cards_wrong_number, 1);
        assert_eq!(health.attention, 1);
        assert_eq!(health.severity(), Severity::Warning);
    }

    #[test]
    fn a_card_waiting_for_the_server_is_neither_online_nor_refused() {
        let cards = HashMap::from([("AAAA000000000001".to_string(), card("A", None, None))]);
        let racks = [rack(
            true,
            vec![rack_card(
                1,
                Some("AAAA000000000001"),
                true,
                Some("unconfirmed"),
            )],
            vec![],
        )];
        let health = summarize(&sources(&[], &racks, &cards)).health;
        assert_eq!(health.cards_inserted, 1);
        assert_eq!(health.cards_online, 0);
        assert_eq!(health.cards_unserved, 0);
        assert_eq!(health.attention, 0);
    }

    #[test]
    fn rack_slots_in_error_need_attention_once_each() {
        let cards = HashMap::from([
            ("AAAA000000000001".to_string(), card("A", None, None)),
            ("AAAA000000000002".to_string(), card("B", None, None)),
        ]);
        let racks = [rack(
            true,
            vec![
                rack_card(1, Some("AAAA000000000001"), true, None),
                rack_card(2, Some("AAAA000000000002"), true, None),
                rack_card(3, None, false, None),
            ],
            // slot 2 holds a known card, slot 3 an unknown one, slot 9 was never identified
            vec![2, 3, 9],
        )];
        let health = summarize(&sources(&[], &racks, &cards)).health;
        assert_eq!(health.racks, 1);
        assert!(health.racks_down.is_empty());
        assert_eq!(health.cards_inserted, 2);
        assert_eq!(health.cards_online, 2);
        assert_eq!(health.cards_unknown, 1);
        assert_eq!(health.slot_errors, 3);
        assert_eq!(health.attention, 3);
    }

    #[test]
    fn a_disconnected_rack_keeps_its_cards_offline_and_drops_its_slot_table() {
        let cards = HashMap::from([("AAAA000000000001".to_string(), card("A", None, None))]);
        let racks = [rack(
            false,
            vec![rack_card(1, Some("AAAA000000000001"), true, None)],
            vec![1],
        )];
        let health = summarize(&sources(&[], &racks, &cards)).health;
        assert_eq!(health.racks_down, vec!["Rack A".to_string()]);
        assert_eq!(health.cards_inserted, 1);
        assert_eq!(health.cards_online, 0);
        assert_eq!(health.slot_errors, 0);
        assert_eq!(health.attention, 0);
        assert_eq!(health.severity(), Severity::Warning);
    }

    #[test]
    fn severity_puts_the_server_link_first() {
        let cards = HashMap::new();
        let mut src = sources(&[], &[], &cards);
        assert_eq!(summarize(&src).health.severity(), Severity::Ok);
        src.app_online = false;
        assert_eq!(summarize(&src).health.severity(), Severity::Error);
        src.server_configured = false;
        assert_eq!(summarize(&src).health.severity(), Severity::Error);
    }

    #[test]
    fn the_tray_lines_name_what_matters() {
        let cards = HashMap::new();
        let mut health = summarize(&sources(&[], &[], &cards)).health;
        assert_eq!(health.link_line(), "Server: connected");
        assert_eq!(health.cards_line(), "No cards inserted");

        health.cards_inserted = 14;
        health.cards_online = 12;
        health.attention = 2;
        health.cards_unknown = 1;
        health.racks_down = vec!["Rack A".into()];
        assert_eq!(
            health.cards_line(),
            "12 of 14 cards online · 2 need attention · 1 unknown · rack disconnected"
        );

        health.cards_inserted = 1;
        health.cards_online = 1;
        health.attention = 1;
        health.cards_unknown = 0;
        health.racks_down = vec!["Rack A".into(), "Rack B".into()];
        assert_eq!(
            health.cards_line(),
            "1 of 1 card online · 1 needs attention · 2 racks disconnected"
        );
    }

    #[test]
    fn the_report_carries_every_counter() {
        let cards = HashMap::from([("AAAA000000000001".to_string(), card("A", Some(3), None))]);
        let readers = [reader("R1", "PRESENT", "AAAA000000000001", Some(true))];
        let racks = [rack(false, vec![], vec![])];
        let report = report_of(&summarize(&sources(&readers, &racks, &cards)).health);
        assert_eq!(
            report,
            serde_json::json!({
                "readers": 1,
                "racks": {"total": 1, "connected": 0},
                "cards": {
                    "configured": 1,
                    "inserted": 1,
                    "online": 1,
                    "unknown": 0,
                    "unserved": 0,
                    "expiring": 1,
                    "expired": 0,
                    "auth_failed": 0,
                    "wrong_number": 0,
                },
                "slot_errors": 0,
                "problems": [],
                "attention": 1,
            })
        );
    }
}
