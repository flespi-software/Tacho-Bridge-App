//! The config side of the card list synchronization (see `cards_sync`): the
//! part of a card entry that is synchronized, the state of the last
//! synchronization, and the replacement of the local list by the server copy.

// ───── Std Lib ─────
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;

// ───── External Crates ─────
use serde::{Deserialize, Serialize};

// ───── Local Modules ─────
use super::cache::{cache_guard, load_config_to_cache};
use super::store::{config_write_guard, get_config_path, load_config, save_config};
use super::types::{is_valid_card_number, CardConfig, ConfigurationFile, SyncState};
use crate::global_app_handle::emit_card_config_event;

/// The synchronized part of a card entry: what links a physical card to its
/// number plus what the user set by hand. Everything else in `CardConfig` is
/// read off the card or recorded by this instance and is not carried over.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncedCard {
    #[serde(default)]
    pub iccid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_protocol: Option<String>,
}

/// The card list as it is synchronized, keyed (and so ordered) by card number.
pub type SyncedCards = BTreeMap<String, SyncedCard>;

/// The synchronized view of the current card list.
pub fn synced_cards() -> SyncedCards {
    synced_view(&cache_guard().cards)
}

/// The synchronized view of a card list.
fn synced_view(cards: &HashMap<String, CardConfig>) -> SyncedCards {
    cards
        .iter()
        .map(|(number, card)| {
            (
                number.clone(),
                SyncedCard {
                    iccid: card.iccid.clone(),
                    name: card.name.clone(),
                    t_protocol: card.t_protocol.clone(),
                },
            )
        })
        .collect()
}

/// The server copy the list was last synchronized with; `None` = never.
pub fn sync_state() -> Option<SyncState> {
    cache_guard().sync.clone()
}

/// Records the server copy the list is now in sync with. Blocking disk I/O.
pub fn set_sync_state(state: SyncState) -> Result<(), String> {
    let config_path = get_config_path().map_err(|e| e.to_string())?;
    let _guard = config_write_guard();
    let mut config = load_config(&config_path).map_err(|e| e.to_string())?;
    if config.sync.as_ref() == Some(&state) {
        return Ok(());
    }
    config.sync = Some(state);
    save_config(&config_path, &config).map_err(|e| e.to_string())?;
    load_config_to_cache(&config);
    Ok(())
}

/// The outcome of `replace_synced_cards`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReplacedCards {
    /// Numbers no longer in the list.
    pub removed: Vec<String>,
    /// Numbers that stay but were linked to another physical card (ICCID).
    pub relinked: Vec<String>,
    /// What the replacement changed, card by card, for the user to see.
    pub changes: Vec<CardChange>,
}

/// One card the server copy added, changed or removed.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct CardChange {
    pub number: String,
    pub name: Option<String>,
    /// `added`, `updated` or `removed`.
    pub change: &'static str,
}

/// Replaces the local card list by the server copy and records `state` with
/// it, in one write. The file as it was is kept next to it: as
/// `config.yaml.before-sync` when the user chose the replacement (`chosen`),
/// as `config.yaml.before-sync.auto` otherwise, so the list the dialog
/// promised to keep outlives the replacements nobody was asked about. A card
/// that stays keeps what this instance knows about it beyond the synchronized
/// fields. Returns the numbers whose sessions the caller ends. Blocking disk
/// I/O.
///
/// `decided_on` is the hash of the local list an automatic replacement was
/// decided on. A list changed since (a card added or renamed meanwhile) is
/// left alone and `None` returned: that change makes a conflict, which the
/// push it queued brings up, and replacing the list here would drop it
/// silently. A replacement the user chose (`None`) applies to whatever is there.
pub fn replace_synced_cards(
    cards: SyncedCards,
    state: SyncState,
    chosen: bool,
    decided_on: Option<&str>,
) -> Result<Option<ReplacedCards>, String> {
    let config_path = get_config_path().map_err(|e| e.to_string())?;
    let _guard = config_write_guard();
    let mut config = load_config(&config_path).map_err(|e| e.to_string())?;
    if decided_on.is_some_and(|hash| synced_hash(&config) != hash) {
        // The cache may be what lagged (a hand edit of the file): the next
        // decision is made on the file.
        load_config_to_cache(&config);
        return Ok(None);
    }

    let mut backup_name = config_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    backup_name.push(if chosen {
        ".before-sync"
    } else {
        ".before-sync.auto"
    });
    let backup_path = config_path.with_file_name(backup_name);
    // Without the copy the replaced list could not be brought back.
    fs::copy(&config_path, &backup_path)
        .map_err(|e| format!("cannot back up the configuration: {e}"))?;

    let (replaced, updated) = merge_synced_cards(&mut config, cards, state);

    save_config(&config_path, &config).map_err(|e| e.to_string())?;
    load_config_to_cache(&config);

    for number in &replaced.removed {
        emit_card_config_event("global-card-config-updated", number.clone(), None);
    }
    for number in updated {
        let card = config.cards.get(&number).cloned();
        emit_card_config_event("global-card-config-updated", number, card);
    }
    Ok(Some(replaced))
}

/// The in-memory part of `replace_synced_cards`. Also returns the numbers of
/// the cards taken from the server copy, for the frontend events.
fn merge_synced_cards(
    config: &mut ConfigurationFile,
    cards: SyncedCards,
    mut state: SyncState,
) -> (ReplacedCards, Vec<String>) {
    let mut removed: Vec<String> = config
        .cards
        .keys()
        .filter(|number| !cards.contains_key(*number))
        .cloned()
        .collect();
    let mut changes: Vec<CardChange> = Vec::new();
    for number in &removed {
        if let Some(card) = config.cards.remove(number) {
            changes.push(CardChange {
                number: number.clone(),
                name: card.name,
                change: "removed",
            });
        }
    }
    // An entry that cannot be taken does not stay in its local form either:
    // kept, it could hold an ICCID the copy gives to another number.
    let mut skip = |config: &mut ConfigurationFile, number: &str| {
        if config.cards.remove(number).is_some() {
            removed.push(number.to_string());
        }
    };
    let mut relinked: Vec<String> = Vec::new();
    let mut skipped = false;
    let mut updated: Vec<String> = Vec::new();
    let mut linked_iccids: HashSet<String> = HashSet::new();
    for (number, synced) in cards {
        // Same rules as a card saved from the form: the number becomes an
        // MQTT client id, the ICCID is matched against what a card reports.
        if !is_valid_card_number(&number) || !synced.iccid.bytes().all(|b| b.is_ascii_hexdigit()) {
            log::error!(
                "[SYNC] status=card_skipped reason=invalid card_number={}",
                number
            );
            skip(&mut *config, &number);
            skipped = true;
            continue;
        }
        // One physical card belongs to one number (see `update_card_config`):
        // of two entries with the same ICCID the first in number order keeps it.
        // Any letter case: the lookup by ICCID ignores it too.
        if !synced.iccid.is_empty() && !linked_iccids.insert(synced.iccid.to_ascii_uppercase()) {
            log::error!(
                "[SYNC] status=card_skipped reason=duplicate_iccid card_number={} iccid={}",
                number,
                synced.iccid
            );
            skip(&mut *config, &number);
            skipped = true;
            continue;
        }
        let name = synced.name.clone();
        let change = match config.cards.get(&number) {
            None => Some("added"),
            Some(existing)
                if existing.iccid != synced.iccid
                    || existing.name != synced.name
                    || existing.t_protocol != synced.t_protocol =>
            {
                Some("updated")
            }
            Some(_) => None,
        };
        if let Some(change) = change {
            changes.push(CardChange {
                number: number.clone(),
                name,
                change,
            });
        }
        match config.cards.get_mut(&number) {
            Some(existing) => {
                // A session of this number serves the card it was linked to.
                if !existing.iccid.is_empty() && !existing.iccid.eq_ignore_ascii_case(&synced.iccid)
                {
                    relinked.push(number.clone());
                }
                existing.iccid = synced.iccid;
                existing.name = synced.name;
                existing.t_protocol = synced.t_protocol;
            }
            None => {
                config.cards.insert(
                    number.clone(),
                    CardConfig {
                        iccid: synced.iccid,
                        expire: None,
                        name: synced.name,
                        t_protocol: synced.t_protocol,
                        card_type: None,
                        structure_version: None,
                        company_name: None,
                        company_address: None,
                        last_auth: None,
                        ..Default::default()
                    },
                );
            }
        }
        updated.push(number);
    }
    if skipped {
        // The stored list is not the server copy then: it is recorded under
        // its own hash and marked, and the next connection asks the user
        // instead of replacing the server copy by it.
        state.hash = synced_hash(config);
        state.partial = true;
    }
    config.sync = Some(state);
    // In card number order, the removed ones among the others.
    changes.sort_by(|a, b| a.number.cmp(&b.number));
    (
        ReplacedCards {
            removed,
            relinked,
            changes,
        },
        updated,
    )
}

/// Keeps the list following the server copy across a change the application
/// made itself (a value read off a card, not the user's edit): `before` is
/// the hash of the list ahead of that change. Without it a protocol detected
/// while the server could not be told would read as the user's change, and
/// the next server change as a conflict nobody caused.
pub(super) fn follow_own_change(config: &mut ConfigurationFile, before: &str) {
    let after = synced_hash(config);
    let Some(state) = config.sync.as_mut() else {
        return;
    };
    if after != before && (state.hash == before || state.own_hash.as_deref() == Some(before)) {
        state.own_hash = Some(after);
    }
}

/// Hash of the synchronized view of the card list of `config`.
pub(super) fn synced_hash(config: &ConfigurationFile) -> String {
    crate::cards_sync::cards_hash(&synced_view(&config.cards))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_support::sample_config;

    const NUMBER: &str = "ABCDEF0123456789";

    fn state(rev: u64, hash: &str) -> SyncState {
        SyncState {
            rev,
            updated: 0,
            hash: hash.to_string(),
            own_hash: None,
            partial: false,
        }
    }

    fn synced(iccid: &str) -> SyncedCard {
        SyncedCard {
            iccid: iccid.to_string(),
            name: None,
            t_protocol: None,
        }
    }

    #[test]
    fn merge_reports_removed_and_relinked_numbers() {
        let mut config = sample_config();
        config
            .cards
            .insert("0000000000000001".to_string(), config.cards[NUMBER].clone());
        let mut cards = SyncedCards::new();
        cards.insert(NUMBER.to_string(), synced("AABB"));
        cards.insert("0000000000000002".to_string(), synced("CCDD"));

        let (replaced, updated) = merge_synced_cards(&mut config, cards, state(6, "server"));

        assert_eq!(replaced.removed, vec!["0000000000000001".to_string()]);
        assert_eq!(replaced.relinked, vec![NUMBER.to_string()]);
        assert_eq!(updated.len(), 2);
        assert_eq!(config.cards[NUMBER].iccid, "AABB");
        // what this instance knows beyond the synchronized fields stays
        assert_eq!(config.cards[NUMBER].card_type, Some(4));
        assert_eq!(config.sync, Some(state(6, "server")));
    }

    #[test]
    fn merge_with_a_skipped_card_records_the_hash_of_the_stored_list() {
        let mut config = sample_config();
        // linked here to the card the copy gives to another number
        let mut local = config.cards[NUMBER].clone();
        local.iccid = "AABB".to_string();
        config.cards.insert("FFFFFFFFFFFFFFFF".to_string(), local);
        let mut cards = SyncedCards::new();
        cards.insert(NUMBER.to_string(), synced("AABB"));
        // the same physical card under a second number: skipped
        cards.insert("FFFFFFFFFFFFFFFF".to_string(), synced("AABB"));
        cards.insert("not a number".to_string(), synced(""));

        let (replaced, _) = merge_synced_cards(&mut config, cards, state(6, "server"));

        assert_eq!(config.cards.len(), 1);
        assert_eq!(config.cards[NUMBER].iccid, "AABB");
        assert_eq!(replaced.removed, vec!["FFFFFFFFFFFFFFFF".to_string()]);
        let recorded = config.sync.clone().expect("state");
        assert!(recorded.partial);
        assert_eq!(recorded.rev, 6);
        assert_eq!(recorded.hash, synced_hash(&config));
        assert_ne!(recorded.hash, "server");
    }

    #[test]
    fn own_change_keeps_following_the_server_copy() {
        let mut config = sample_config();
        let base = synced_hash(&config);
        config.sync = Some(state(5, &base));

        // a protocol read off the card
        config.cards.get_mut(NUMBER).unwrap().t_protocol = Some("T1".to_string());
        follow_own_change(&mut config, &base);
        let first = synced_hash(&config);
        assert_eq!(
            config.sync.as_ref().unwrap().own_hash.as_deref(),
            Some(first.as_str())
        );
        assert_eq!(config.sync.as_ref().unwrap().hash, base);

        // a second one on top of the first
        config.cards.get_mut(NUMBER).unwrap().t_protocol = Some("T0".to_string());
        follow_own_change(&mut config, &first);
        assert_eq!(
            config.sync.as_ref().unwrap().own_hash,
            Some(synced_hash(&config))
        );
    }

    #[test]
    fn own_change_on_top_of_the_users_one_does_not_hide_it() {
        let mut config = sample_config();
        config.sync = Some(state(5, "hash of the list before the user's edit"));

        let before = synced_hash(&config);
        config.cards.get_mut(NUMBER).unwrap().t_protocol = Some("T1".to_string());
        follow_own_change(&mut config, &before);

        assert_eq!(config.sync.as_ref().unwrap().own_hash, None);
    }

    fn named(iccid: &str, name: &str, t_protocol: Option<&str>) -> SyncedCard {
        SyncedCard {
            iccid: iccid.to_string(),
            name: Some(name.to_string()),
            t_protocol: t_protocol.map(str::to_string),
        }
    }

    fn change(number: &str, name: &str, kind: &'static str) -> CardChange {
        CardChange {
            number: number.to_string(),
            name: Some(name.to_string()),
            change: kind,
        }
    }

    #[test]
    fn merge_lists_the_changes_in_card_number_order() {
        let mut config = sample_config();
        let mut old = config.cards[NUMBER].clone();
        old.iccid = "0011".to_string();
        old.name = Some("Old one".to_string());
        config.cards.insert("0000000000000001".to_string(), old);
        let mut same = config.cards[NUMBER].clone();
        same.iccid = "3333".to_string();
        same.name = Some("Same".to_string());
        config.cards.insert("0000000000000003".to_string(), same);
        let cards: SyncedCards = [
            // renamed on the server, the same physical card
            (NUMBER, named("1122334455667788", "Renamed", Some("T0"))),
            ("0000000000000002", named("CCDD", "New one", None)),
            // as it is here
            ("0000000000000003", named("3333", "Same", Some("T0"))),
        ]
        .into_iter()
        .map(|(number, card)| (number.to_string(), card))
        .collect();

        let (replaced, updated) = merge_synced_cards(&mut config, cards, state(6, "server"));

        // the removed one among the others, the unchanged one left out
        assert_eq!(
            replaced.changes,
            vec![
                change("0000000000000001", "Old one", "removed"),
                change("0000000000000002", "New one", "added"),
                change(NUMBER, "Renamed", "updated"),
            ]
        );
        assert_eq!(replaced.removed, vec!["0000000000000001".to_string()]);
        assert!(replaced.relinked.is_empty());
        // every card taken from the copy, changed or not
        assert_eq!(
            updated,
            vec!["0000000000000002", "0000000000000003", NUMBER]
        );
        assert_eq!(config.cards.len(), 3);
        assert_eq!(config.cards[NUMBER].name.as_deref(), Some("Renamed"));
        assert_eq!(config.sync, Some(state(6, "server")));
    }

    #[test]
    fn merge_links_an_unlinked_card_without_reporting_a_relink() {
        let mut config = sample_config();
        config.cards.get_mut(NUMBER).unwrap().iccid = String::new();
        let mut cards = synced_view(&config.cards);
        cards.get_mut(NUMBER).unwrap().iccid = "AABB".to_string();

        let (replaced, updated) = merge_synced_cards(&mut config, cards, state(6, "server"));

        // no session of this number served another card before
        assert!(replaced.relinked.is_empty());
        assert!(replaced.removed.is_empty());
        assert_eq!(
            replaced.changes,
            vec![change(NUMBER, "My Company Card", "updated")]
        );
        assert_eq!(updated, vec![NUMBER]);
        assert_eq!(config.cards[NUMBER].iccid, "AABB");
    }

    #[test]
    fn merge_of_the_list_as_it_is_reports_no_change() {
        let mut config = sample_config();
        let cards = synced_view(&config.cards);

        let (replaced, updated) = merge_synced_cards(&mut config, cards, state(6, "server"));

        assert_eq!(replaced, ReplacedCards::default());
        assert_eq!(updated, vec![NUMBER]);
        // what this instance knows beyond the synchronized fields stays
        assert_eq!(config.cards[NUMBER].last_auth, Some((1_700_000_500, true)));
        assert_eq!(config.sync, Some(state(6, "server")));
    }

    #[test]
    fn merge_of_an_empty_copy_removes_every_card() {
        let mut config = sample_config();
        let cards = SyncedCards::new();

        let (replaced, updated) = merge_synced_cards(&mut config, cards, state(6, "server"));

        assert!(config.cards.is_empty());
        assert!(updated.is_empty());
        assert_eq!(replaced.removed, vec![NUMBER]);
        assert!(replaced.relinked.is_empty());
        assert_eq!(
            replaced.changes,
            vec![change(NUMBER, "My Company Card", "removed")]
        );
        assert_eq!(config.sync, Some(state(6, "server")));
    }

    #[test]
    fn synced_view_carries_the_synchronized_fields_only() {
        let view = synced_view(&sample_config().cards);
        assert_eq!(view.len(), 1);
        assert_eq!(
            view[NUMBER],
            named("1122334455667788", "My Company Card", Some("T0"))
        );
        // absent optional fields are not written: the hash is taken over this form
        assert_eq!(
            serde_json::to_string(&synced("AABB")).unwrap(),
            r#"{"iccid":"AABB"}"#
        );
        let empty: SyncedCard = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, synced(""));
    }
}
