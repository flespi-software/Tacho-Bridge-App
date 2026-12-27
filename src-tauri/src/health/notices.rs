//! Operating system notifications: the few events worth telling about while
//! the window is hidden in the tray.
//!
//! `Notifier` turns a run of health snapshots into notices. It tells about a
//! state once, when it has lasted long enough not to be a blip:
//!   * the server connection is lost for `SERVER_LOST_SECS`, and is back;
//!   * a card rack is disconnected for `RACK_LOST_SECS`, and is back;
//!   * an authentication of a card failed (not again until one succeeds);
//!   * an inserted card expires within the warning period, or has expired.
//!
//! It holds no timers of its own: `step` is called with the current time
//! after every change and on the tick of the health loop.

use std::collections::{HashMap, HashSet};

use super::{CardHealth, RackHealth, ServerLink, Snapshot};

/// One notification of the operating system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

/// An outage shorter than this is a reconnect, not news.
const SERVER_LOST_SECS: u64 = 5 * 60;

/// A rack that is back within this time was replugged.
const RACK_LOST_SECS: u64 = 60;

/// A failed authentication older than this was not made in front of this
/// notifier: it is history read from the config, and is not told.
const AUTH_RECENT_SECS: u64 = 5 * 60;

/// The first look at the expiry dates: the readers and racks are scanned by
/// then, so the cards of one startup are told about together.
const EXPIRY_FIRST_CHECK_SECS: u64 = 2 * 60;

/// Expiry dates move by the day: a look every ten minutes is plenty, and
/// gathers the cards inserted meanwhile into one notice.
const EXPIRY_CHECK_SECS: u64 = 10 * 60;

/// Two steps further apart than this were separated by a suspended machine
/// (the health loop steps every minute): time spent asleep is not an outage.
const SUSPEND_GAP_SECS: u64 = 3 * 60;

/// Labels listed in one notice before "and N more".
const LISTED_MAX: usize = 3;

#[derive(Default)]
struct Outage {
    since: Option<u64>,
    told: bool,
}

impl Outage {
    /// The outage goes on: true once, when it has lasted `threshold`.
    fn lasts(&mut self, now: u64, threshold: u64) -> bool {
        let since = *self.since.get_or_insert(now);
        if self.told || now.saturating_sub(since) < threshold {
            return false;
        }
        self.told = true;
        true
    }

    /// The outage is over: true when it was told about.
    fn ends(&mut self) -> bool {
        std::mem::take(self).told
    }

    /// The machine was suspended: an outage not told about starts counting anew.
    fn resumed(&mut self) {
        if !self.told {
            self.since = None;
        }
    }
}

pub struct Notifier {
    last_step: u64,
    server: Outage,
    racks: HashMap<String, Outage>,
    /// The last authentication result seen per card.
    auth_seen: HashMap<String, (u64, bool)>,
    /// Cards whose failed authentication was told and has not succeeded since.
    auth_fail_told: HashSet<String>,
    /// Cards told about, apart for "expires soon" (false) and "expired" (true).
    expiry_told: HashSet<(String, bool)>,
    next_expiry_check: u64,
}

impl Notifier {
    pub fn new(now: u64) -> Self {
        Self {
            last_step: now,
            server: Outage::default(),
            racks: HashMap::new(),
            auth_seen: HashMap::new(),
            auth_fail_told: HashSet::new(),
            expiry_told: HashSet::new(),
            next_expiry_check: now + EXPIRY_FIRST_CHECK_SECS,
        }
    }

    /// Takes the next snapshot and returns what is worth telling now.
    pub fn step(&mut self, snapshot: &Snapshot, now: u64) -> Vec<Notice> {
        if now.saturating_sub(self.last_step) > SUSPEND_GAP_SECS {
            self.server.resumed();
            self.racks.values_mut().for_each(Outage::resumed);
        }
        self.last_step = now;

        let mut notices = Vec::new();
        self.server_link(snapshot.health.server, now, &mut notices);
        self.rack_links(&snapshot.racks, now, &mut notices);
        self.authentications(&snapshot.cards, now, &mut notices);
        self.expiry_dates(
            &snapshot.cards,
            snapshot.expiry_warn_days,
            now,
            &mut notices,
        );
        notices
    }

    fn server_link(&mut self, link: ServerLink, now: u64, notices: &mut Vec<Notice>) {
        match link {
            ServerLink::Connected => {
                if self.server.ends() {
                    notices.push(Notice {
                        title: "Server connection restored".to_string(),
                        body: "Tacho Bridge is connected to the server again.".to_string(),
                    });
                }
            }
            // Never set up: there was no connection to lose.
            ServerLink::NotConfigured => {
                self.server.ends();
            }
            ServerLink::Offline | ServerLink::Refused => {
                if self.server.lasts(now, SERVER_LOST_SECS) {
                    let body = if link == ServerLink::Refused {
                        "The server refuses this application. Cards cannot authenticate. \
                         Open Tacho Bridge for details."
                    } else {
                        "Tacho Bridge cannot reach the server and keeps trying. \
                         Cards cannot authenticate meanwhile."
                    };
                    notices.push(Notice {
                        title: "No connection to the server".to_string(),
                        body: body.to_string(),
                    });
                }
            }
        }
    }

    fn rack_links(&mut self, racks: &[RackHealth], now: u64, notices: &mut Vec<Notice>) {
        for rack in racks {
            let outage = self.racks.entry(rack.id.clone()).or_default();
            if rack.connected {
                if outage.ends() {
                    notices.push(Notice {
                        title: "Card rack connected".to_string(),
                        body: format!("{} is connected again.", rack.name),
                    });
                }
            } else if outage.lasts(now, RACK_LOST_SECS) {
                notices.push(Notice {
                    title: "Card rack disconnected".to_string(),
                    body: format!(
                        "{} is disconnected. Its cards cannot authenticate.",
                        rack.name
                    ),
                });
            }
        }
    }

    fn authentications(&mut self, cards: &[CardHealth], now: u64, notices: &mut Vec<Notice>) {
        let mut failed = Vec::new();
        for card in cards {
            let Some(last) = card.last_auth else {
                continue;
            };
            if self.auth_seen.insert(card.number.clone(), last) == Some(last) {
                continue;
            }
            let (at, success) = last;
            if success {
                self.auth_fail_told.remove(&card.number);
            } else if now.saturating_sub(at) <= AUTH_RECENT_SECS
                && self.auth_fail_told.insert(card.number.clone())
            {
                failed.push(card.label.clone());
            }
        }
        match failed.len() {
            0 => {}
            1 => notices.push(Notice {
                title: "Card authentication failed".to_string(),
                body: format!("{}. Open Tacho Bridge for details.", failed[0]),
            }),
            count => notices.push(Notice {
                title: "Card authentications failed".to_string(),
                body: format!("{count} cards: {}.", listed(&failed)),
            }),
        }
    }

    fn expiry_dates(
        &mut self,
        cards: &[CardHealth],
        warn_days: i64,
        now: u64,
        notices: &mut Vec<Notice>,
    ) {
        if now < self.next_expiry_check {
            return;
        }
        self.next_expiry_check = now + EXPIRY_CHECK_SECS;

        let mut expired = Vec::new();
        let mut expiring = Vec::new();
        for card in cards {
            let Some(days) = card.days_to_expiry.filter(|days| *days <= warn_days) else {
                continue;
            };
            let is_expired = days < 0;
            if !self.expiry_told.insert((card.number.clone(), is_expired)) {
                continue;
            }
            if is_expired {
                expired.push(card.label.clone());
            } else {
                expiring.push((card.label.clone(), days));
            }
        }

        match expired.len() {
            0 => {}
            1 => notices.push(Notice {
                title: "Card expired".to_string(),
                body: format!("{} has expired and cannot authenticate.", expired[0]),
            }),
            count => notices.push(Notice {
                title: "Cards expired".to_string(),
                body: format!("{count} cards have expired: {}.", listed(&expired)),
            }),
        }
        match expiring.as_slice() {
            [] => {}
            [(label, days)] => notices.push(Notice {
                title: "Card expires soon".to_string(),
                body: format!("{label} expires {}.", in_days(*days)),
            }),
            many => {
                let labels: Vec<String> = many.iter().map(|(label, _)| label.clone()).collect();
                notices.push(Notice {
                    title: "Cards expire soon".to_string(),
                    body: format!(
                        "{} cards expire within {warn_days} days: {}.",
                        many.len(),
                        listed(&labels)
                    ),
                });
            }
        }
    }
}

/// "today", "in 1 day", "in 12 days".
fn in_days(days: i64) -> String {
    match days {
        0 => "today".to_string(),
        1 => "in 1 day".to_string(),
        days => format!("in {days} days"),
    }
}

/// "a, b, c and 2 more".
fn listed(labels: &[String]) -> String {
    let shown = labels
        .iter()
        .take(LISTED_MAX)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match labels.len().saturating_sub(LISTED_MAX) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Shows a notice. A failure is only logged: a desktop without a
/// notification service must not disturb anything else.
pub fn show(app: &tauri::AppHandle, notice: &Notice) {
    use tauri_plugin_notification::NotificationExt;
    let shown = app
        .notification()
        .builder()
        .title(&notice.title)
        .body(&notice.body)
        .show();
    match shown {
        Ok(()) => log::info!("[NOTIFY] status=shown title=\"{}\"", notice.title),
        Err(e) => log::warn!(
            "[NOTIFY] status=failed title=\"{}\" err={}",
            notice.title,
            e
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::super::Health;
    use super::*;

    const T0: u64 = 1_800_000_000;

    fn snapshot(server: ServerLink) -> Snapshot {
        Snapshot {
            health: Health {
                server,
                readers: 0,
                racks: 0,
                racks_down: Vec::new(),
                cards_configured: 0,
                cards_inserted: 0,
                cards_online: 0,
                cards_unknown: 0,
                cards_unserved: 0,
                slot_errors: 0,
                cards_expiring: 0,
                cards_expired: 0,
                cards_auth_failed: 0,
                cards_wrong_number: 0,
                problems: Vec::new(),
                attention: 0,
            },
            cards: Vec::new(),
            racks: Vec::new(),
            expiry_warn_days: 30,
        }
    }

    fn card(number: &str, days: Option<i64>, last_auth: Option<(u64, bool)>) -> CardHealth {
        CardHealth {
            number: number.into(),
            label: format!("Card {number}"),
            days_to_expiry: days,
            last_auth,
        }
    }

    fn with_cards(cards: Vec<CardHealth>) -> Snapshot {
        Snapshot {
            cards,
            ..snapshot(ServerLink::Connected)
        }
    }

    fn with_rack(connected: bool) -> Snapshot {
        Snapshot {
            racks: vec![RackHealth {
                id: "rack-1".into(),
                name: "Rack A".into(),
                connected,
            }],
            ..snapshot(ServerLink::Connected)
        }
    }

    fn titles(notices: &[Notice]) -> Vec<&str> {
        notices.iter().map(|n| n.title.as_str()).collect()
    }

    #[test]
    fn a_lost_server_is_told_once_after_five_minutes_and_again_when_back() {
        let mut notifier = Notifier::new(T0);
        let offline = snapshot(ServerLink::Offline);
        assert!(notifier.step(&offline, T0).is_empty());
        assert!(notifier.step(&offline, T0 + 60).is_empty());
        assert!(notifier.step(&offline, T0 + 240).is_empty());
        assert_eq!(
            titles(&notifier.step(&offline, T0 + 300)),
            ["No connection to the server"]
        );
        assert!(notifier.step(&offline, T0 + 360).is_empty());
        assert_eq!(
            titles(&notifier.step(&snapshot(ServerLink::Connected), T0 + 420)),
            ["Server connection restored"]
        );
        assert!(notifier
            .step(&snapshot(ServerLink::Connected), T0 + 480)
            .is_empty());
    }

    #[test]
    fn a_short_outage_and_a_missing_address_are_not_news() {
        let mut notifier = Notifier::new(T0);
        assert!(notifier.step(&snapshot(ServerLink::Offline), T0).is_empty());
        assert!(notifier
            .step(&snapshot(ServerLink::Connected), T0 + 120)
            .is_empty());
        // the next outage counts from its own start
        assert!(notifier
            .step(&snapshot(ServerLink::Refused), T0 + 180)
            .is_empty());
        assert!(notifier
            .step(&snapshot(ServerLink::Refused), T0 + 360)
            .is_empty());
        let told = notifier.step(&snapshot(ServerLink::Refused), T0 + 480);
        assert_eq!(titles(&told), ["No connection to the server"]);
        assert!(told[0].body.contains("refuses"));

        let mut unset = Notifier::new(T0);
        for minute in 0..20 {
            assert!(unset
                .step(&snapshot(ServerLink::NotConfigured), T0 + minute * 60)
                .is_empty());
        }
    }

    #[test]
    fn time_spent_suspended_is_not_an_outage() {
        let mut notifier = Notifier::new(T0);
        let offline = snapshot(ServerLink::Offline);
        assert!(notifier.step(&offline, T0).is_empty());
        assert!(notifier.step(&offline, T0 + 60).is_empty());
        // eight hours asleep: the outage counts from the wake-up
        let woke = T0 + 8 * 3600;
        assert!(notifier.step(&offline, woke).is_empty());
        assert!(notifier.step(&offline, woke + 120).is_empty());
        assert!(notifier.step(&offline, woke + 240).is_empty());
        assert_eq!(notifier.step(&offline, woke + 300).len(), 1);
    }

    #[test]
    fn a_rack_is_told_after_a_minute_down_and_when_back() {
        let mut notifier = Notifier::new(T0);
        assert!(notifier.step(&with_rack(true), T0).is_empty());
        assert!(notifier.step(&with_rack(false), T0 + 10).is_empty());
        // replugged within the minute: nothing
        assert!(notifier.step(&with_rack(true), T0 + 40).is_empty());
        assert!(notifier.step(&with_rack(false), T0 + 100).is_empty());
        let down = notifier.step(&with_rack(false), T0 + 160);
        assert_eq!(titles(&down), ["Card rack disconnected"]);
        assert!(down[0].body.starts_with("Rack A is disconnected"));
        assert!(notifier.step(&with_rack(false), T0 + 220).is_empty());
        assert_eq!(
            titles(&notifier.step(&with_rack(true), T0 + 280)),
            ["Card rack connected"]
        );
    }

    #[test]
    fn a_failed_authentication_is_told_until_one_succeeds() {
        let mut notifier = Notifier::new(T0);
        // history read from the config at startup: old, not told
        let history = with_cards(vec![card("1", None, Some((T0 - 86_400, false)))]);
        assert!(notifier.step(&history, T0).is_empty());

        let failed = with_cards(vec![card("1", None, Some((T0 + 60, false)))]);
        let told = notifier.step(&failed, T0 + 61);
        assert_eq!(titles(&told), ["Card authentication failed"]);
        assert!(told[0].body.starts_with("Card 1."));
        // the same result again, and a second failure in a row: silent
        assert!(notifier.step(&failed, T0 + 62).is_empty());
        let again = with_cards(vec![card("1", None, Some((T0 + 120, false)))]);
        assert!(notifier.step(&again, T0 + 121).is_empty());
        // a success re-arms it
        let ok = with_cards(vec![card("1", None, Some((T0 + 180, true)))]);
        assert!(notifier.step(&ok, T0 + 181).is_empty());
        let later = with_cards(vec![card("1", None, Some((T0 + 240, false)))]);
        assert_eq!(notifier.step(&later, T0 + 241).len(), 1);
    }

    #[test]
    fn failures_of_one_moment_share_a_notice() {
        let mut notifier = Notifier::new(T0);
        let failed = with_cards(
            ["1", "2", "3", "4", "5"]
                .iter()
                .map(|n| card(n, None, Some((T0 + 10, false))))
                .collect(),
        );
        let told = notifier.step(&failed, T0 + 11);
        assert_eq!(titles(&told), ["Card authentications failed"]);
        assert_eq!(told[0].body, "5 cards: Card 1, Card 2, Card 3 and 2 more.");
    }

    #[test]
    fn expiry_is_told_once_per_card_after_the_startup_scan() {
        let mut notifier = Notifier::new(T0);
        let cards = with_cards(vec![
            card("1", Some(400), None),
            card("2", Some(12), None),
            card("3", Some(-3), None),
        ]);
        // the readers are still being scanned
        assert!(notifier.step(&cards, T0 + 30).is_empty());
        let told = notifier.step(&cards, T0 + 120);
        assert_eq!(titles(&told), ["Card expired", "Card expires soon"]);
        assert_eq!(told[0].body, "Card 3 has expired and cannot authenticate.");
        assert_eq!(told[1].body, "Card 2 expires in 12 days.");
        assert!(notifier.step(&cards, T0 + 720).is_empty());

        // a card inserted later is told at the next look, the known ones are not
        let more = with_cards(vec![
            card("2", Some(12), None),
            card("3", Some(-3), None),
            card("4", Some(0), None),
            card("5", Some(1), None),
        ]);
        assert!(notifier.step(&more, T0 + 900).is_empty());
        let told = notifier.step(&more, T0 + 1320);
        assert_eq!(titles(&told), ["Cards expire soon"]);
        assert_eq!(
            told[0].body,
            "2 cards expire within 30 days: Card 4, Card 5."
        );

        // the card told as expiring is told again once it has expired
        let expired = with_cards(vec![card("2", Some(-1), None)]);
        assert_eq!(
            titles(&notifier.step(&expired, T0 + 1920)),
            ["Card expired"]
        );
    }

    #[test]
    fn days_and_lists_read_naturally() {
        assert_eq!(in_days(0), "today");
        assert_eq!(in_days(1), "in 1 day");
        assert_eq!(in_days(30), "in 30 days");
        let labels: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(listed(&labels[..2]), "a, b");
        assert_eq!(listed(&labels[..3]), "a, b, c");
        assert_eq!(listed(&labels), "a, b, c and 1 more");
    }
}
