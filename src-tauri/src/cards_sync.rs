//! Card list synchronization with the server.
//!
//! The server keeps a copy of the card list per application ident, so a new
//! copy of the application connecting with the same ident gets its cards
//! back. The contract is in `communication_protocol.md` ("Card list
//! synchronization"); in short:
//!   * the settings report carries `sync: {rev, hash}`; only a server that
//!     knows the key answers, on the `sync` topic, with its copy
//!     (`rev`, `updated`, `hash`, and `cards` when the hashes differ);
//!   * TBA replaces the server copy by publishing `{rev, hash, cards}` to
//!     `sync`, where `rev` is the revision the list is based on; the server
//!     stores it only on top of that revision and answers with its copy again.
//!
//! Nothing is published to `sync` before the server has spoken there on the
//! current connection, so a server without the feature never sees the topic.
//!
//! Which side wins is decided here (`decide`): a side that did not change
//! since the last synchronization follows the other one silently; when both
//! changed, the user chooses (window dialog, or the console of a headless run
//! started from a terminal). Without anybody to ask the local list stays in
//! use and the conflict is logged.

// ───── Std Lib ─────
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

// ───── External Crates ─────
use rumqttc::v5::AsyncClient;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tauri::async_runtime;
use tauri::Emitter;

// ───── Local Modules ─────
use crate::config::{SyncState, SyncedCards};

/// Topic of the synchronization, both ways.
const SYNC_TOPIC: &str = "sync";

/// Frontend event carrying the conflict to resolve, or `null` once there is none.
const CONFLICT_EVENT: &str = "cards-sync-conflict";

/// Frontend event carrying what the synchronization is doing: `state` is
/// `idle`, `checking`, `switching`, `in_sync`, `taken`, `sent`, `conflict` or
/// `failed`.
const STATUS_EVENT: &str = "cards-sync-status";

/// The last status, replayed to a freshly loaded frontend.
static STATUS: Mutex<Option<serde_json::Value>> = Mutex::new(None);

/// Tells the frontend what the synchronization is doing and keeps it for a replay.
fn emit_status(status: serde_json::Value) {
    *lock(&STATUS) = Some(status.clone());
    if let Some(app) = crate::global_app_handle::get_app_handle() {
        if let Err(e) = app.emit(STATUS_EVENT, status) {
            log::error!("emit '{}' failed: {:?}", STATUS_EVENT, e);
        }
    }
}

fn emit_state(state: &str) {
    emit_status(serde_json::json!({ "state": state }));
}

/// The server copy as it arrives on the `sync` topic.
#[derive(Deserialize, Clone, Debug)]
struct ServerCopy {
    /// 0 = the server stores nothing for this ident.
    rev: u64,
    #[serde(default)]
    updated: u64,
    #[serde(default)]
    hash: String,
    /// Present when the server hash differs from the reported one.
    #[serde(default)]
    cards: Option<SyncedCards>,
}

/// The app connection the server has spoken `sync` on; `None` until then, so
/// nothing is published to a server without the feature.
static LINK: Mutex<Option<AsyncClient>> = Mutex::new(None);

/// The server copy of a conflict waiting for the user's choice.
static PENDING: Mutex<Option<ServerCopy>> = Mutex::new(None);

/// `(base rev, hash)` of the lists published on the current connection: tells
/// the answer to an own publish from a change made by somebody else, and keeps
/// a list the server did not take from being published in a loop.
static PUSHED: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

/// Highest revision among the answers to own publishes taken on the current
/// connection: an answer overtaken by a later one is recognized by it.
static OWN_REV: AtomicU64 = AtomicU64::new(0);

/// Counts app connections and identity changes: a server copy is acted on
/// only under the count it arrived with.
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// Set between an identity change and the next app connection: what still
/// arrives on `sync` meanwhile is about the previous ident or server.
static MUTED: AtomicBool = AtomicBool::new(false);

/// A console question is open (headless run): one at a time.
static ASKING: AtomicBool = AtomicBool::new(false);

/// Taken for every step that reads the synchronization state and acts on it
/// (a server copy, a local change, the user's choice), so each one decides on
/// what the previous one left: server copies arrive in their own tasks, and an
/// older answer must not record its revision over a newer one taken meanwhile.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

use crate::lock;

/// Hash of a card list: SHA-256 over one `number TAB iccid TAB name TAB
/// t_protocol LF` line per card, in card number order. Opaque to the server,
/// so only TBA versions have to agree on it.
pub fn cards_hash(cards: &SyncedCards) -> String {
    let mut hasher = Sha256::new();
    for (number, card) in cards {
        let line = format!(
            "{}\t{}\t{}\t{}\n",
            number,
            card.iccid,
            card.name.as_deref().unwrap_or(""),
            card.t_protocol.as_deref().unwrap_or("")
        );
        hasher.update(line.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// The `sync` key of the settings report: the revision the local list was
/// last synchronized with and the hash of the list as it is now.
pub fn report_json() -> serde_json::Value {
    serde_json::json!({
        "rev": crate::config::sync_state().map_or(0, |state| state.rev),
        "hash": cards_hash(&crate::config::synced_cards()),
    })
}

/// A new app connection: whether its server synchronizes is not known yet.
pub fn on_app_connack() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    MUTED.store(false, Ordering::SeqCst);
    OWN_REV.store(0, Ordering::SeqCst);
    *lock(&LINK) = None;
    lock(&PUSHED).clear();
    // Until the server answers; one without the feature never does, and the
    // frontend gives up waiting on its own.
    emit_state("checking");
}

/// The app connection is down: a change made now waits for the next one.
pub fn on_app_offline() {
    *lock(&LINK) = None;
    emit_state("idle");
}

/// The app ident or the server address was changed: a conflict raised under
/// the previous one is about another card list.
pub fn on_identity_change() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    MUTED.store(true, Ordering::SeqCst);
    *lock(&LINK) = None;
    lock(&PUSHED).clear();
    clear_conflict();
    // The list of the new ident is read on the connection that follows.
    emit_state("switching");
}

/// What to do about a server copy.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// Nothing to synchronize.
    Nothing,
    /// The lists are equal: remember the server revision.
    InSync,
    /// Replace the local list by the server copy.
    Take,
    /// Replace the server copy by the local list, on top of this revision.
    Push(u64),
    /// Both sides changed: the user chooses.
    Conflict,
}

/// Decides by who changed since the last synchronization (`base`): the local
/// list did when its hash is not the recorded one, the server copy did when
/// its revision is not the recorded one. A list that was never synchronized
/// counts as changed when it has cards, and the server copy always does then.
/// A list the application changed by itself (`own_hash`) goes to a server
/// that did not change and gives way to one that did: nobody is asked about
/// a change nobody made. After a server copy that could be taken only in part
/// (`partial`) the local list never replaces that copy unasked.
fn decide(
    local_hash: &str,
    local_empty: bool,
    base: Option<&SyncState>,
    server_rev: u64,
    server_hash: &str,
) -> Decision {
    let decision = decide_by_change(local_hash, local_empty, base, server_rev, server_hash);
    let partial = base.is_some_and(|base| base.partial);
    match decision {
        Decision::Push(rev) if partial && rev > 0 => Decision::Conflict,
        decision => decision,
    }
}

fn decide_by_change(
    local_hash: &str,
    local_empty: bool,
    base: Option<&SyncState>,
    server_rev: u64,
    server_hash: &str,
) -> Decision {
    if server_rev == 0 {
        return if local_empty {
            Decision::Nothing
        } else {
            Decision::Push(0)
        };
    }
    if server_hash == local_hash {
        return Decision::InSync;
    }
    let local_changed = match base {
        Some(base) => base.hash != local_hash,
        None => !local_empty,
    };
    let server_changed = base.is_none_or(|base| base.rev != server_rev);
    if base.is_some_and(|base| base.own_hash.as_deref() == Some(local_hash)) {
        return if server_changed {
            Decision::Take
        } else {
            Decision::Push(server_rev)
        };
    }
    match (local_changed, server_changed) {
        (false, true) => Decision::Take,
        (true, false) => Decision::Push(server_rev),
        // (false, false) cannot be reached by honest counting (a server that
        // lost its copy and counted up to the same revision again): ask.
        _ => Decision::Conflict,
    }
}

/// Takes a publish of the app connection when it is the server copy on the
/// `sync` topic. Returns false for any other topic.
pub fn handle_publish(client: &AsyncClient, log_header: &str, topic: &str, payload: &[u8]) -> bool {
    if topic != SYNC_TOPIC {
        return false;
    }
    let server = match serde_json::from_slice::<ServerCopy>(payload) {
        Ok(server) => server,
        Err(e) => {
            log::error!("{} [SYNC] status=invalid_server_copy err={}", log_header, e);
            return true;
        }
    };
    if MUTED.load(Ordering::SeqCst) {
        log::info!(
            "{} [SYNC] status=server_copy_skipped reason=identity_changed rev={}",
            log_header,
            server.rev
        );
        return true;
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    *lock(&LINK) = Some(client.clone());
    let client = client.clone();
    let log_header = log_header.to_string();
    async_runtime::spawn(async move {
        let _turn = TURN.lock().await;
        // Waited for its turn across a reconnect or an identity change: the
        // copy is about a connection that is gone.
        if EPOCH.load(Ordering::SeqCst) != epoch {
            return;
        }
        process(&client, &log_header, server).await;
    });
    true
}

/// Acts on a server copy.
async fn process(client: &AsyncClient, log_header: &str, server: ServerCopy) {
    // The answer to an own publish the server took: that revision is the
    // base now, whatever was changed locally while the answer travelled.
    let own = server.rev > 0
        && lock(&PUSHED)
            .iter()
            .any(|(rev, hash)| *rev + 1 == server.rev && *hash == server.hash);
    if own {
        // Answers are handled in their own tasks: one overtaken by the answer
        // to a later publish must not bring its revision back.
        let newest = OWN_REV.fetch_max(server.rev, Ordering::SeqCst);
        if newest > server.rev {
            log::info!(
                "{} [SYNC] status=server_copy_skipped reason=stale rev={} newest_rev={}",
                log_header,
                server.rev,
                newest
            );
            return;
        }
        save_state(log_header, &server).await;
    }

    let cards = crate::config::synced_cards();
    let local_hash = cards_hash(&cards);
    let base = crate::config::sync_state();
    let decision = decide(
        &local_hash,
        cards.is_empty(),
        base.as_ref(),
        server.rev,
        &server.hash,
    );
    log::info!(
        "{} [SYNC] status=server_copy rev={} local_rev={} cards={} decision={:?}",
        log_header,
        server.rev,
        base.as_ref().map_or(0, |state| state.rev),
        cards.len(),
        decision
    );
    match decision {
        Decision::Nothing => {
            clear_conflict();
            emit_in_sync(cards.len());
        }
        Decision::InSync => {
            save_state(log_header, &server).await;
            clear_conflict();
            if own {
                // The server took the list published from here.
                emit_status(serde_json::json!({ "state": "sent", "cards": cards.len() }));
            } else {
                emit_in_sync(cards.len());
            }
        }
        // A failure is logged inside; the next server copy decides again.
        // Either way an older conflict is superseded by this copy.
        Decision::Take => {
            let _ = apply_server_copy(log_header, server, false, Some(local_hash)).await;
            clear_conflict();
        }
        // The answer to the publish reports the outcome; a failed one does here.
        Decision::Push(rev) => {
            if let Err(e) = push(client, log_header, rev).await {
                emit_failed(&e);
            }
            clear_conflict();
        }
        Decision::Conflict => raise_conflict(log_header, server, cards.len()),
    }
}

fn emit_in_sync(cards: usize) {
    emit_status(serde_json::json!({ "state": "in_sync", "cards": cards }));
}

fn emit_failed(message: &str) {
    emit_status(serde_json::json!({ "state": "failed", "message": message }));
}

/// Records the server copy as the one the local list is in sync with.
async fn save_state(log_header: &str, server: &ServerCopy) {
    let state = SyncState {
        rev: server.rev,
        updated: server.updated,
        hash: server.hash.clone(),
        own_hash: None,
        partial: false,
    };
    if crate::config::sync_state().as_ref() == Some(&state) {
        return;
    }
    let saved = async_runtime::spawn_blocking(move || crate::config::set_sync_state(state))
        .await
        .unwrap_or_else(|e| Err(format!("blocking task failed: {e}")));
    if let Err(e) = saved {
        log::error!("{} [SYNC] status=state_save_failed err={}", log_header, e);
    }
}

/// Replaces the local list by the server copy and brings the card sessions
/// in line with it. A failure is logged; its text is for the user.
/// `chosen`: the user asked for it in a conflict, `decided_on`: the local list
/// an automatic replacement was decided on (see `replace_synced_cards`).
async fn apply_server_copy(
    log_header: &str,
    server: ServerCopy,
    chosen: bool,
    decided_on: Option<String>,
) -> Result<(), String> {
    let Some(cards) = server.cards else {
        // The server sends the cards when its hash differs from the reported
        // one; a list changed here after the report gets an answer without.
        log::error!("{} [SYNC] status=take_failed reason=no_cards", log_header);
        let message =
            "the server copy came without its card list; it is sent again on the next connection";
        emit_failed(message);
        return Err(message.to_string());
    };
    let count = cards.len();
    let state = SyncState {
        rev: server.rev,
        updated: server.updated,
        hash: server.hash,
        own_hash: None,
        partial: false,
    };
    let replaced = async_runtime::spawn_blocking(move || {
        crate::config::replace_synced_cards(cards, state, chosen, decided_on.as_deref())
    })
    .await
    .unwrap_or_else(|e| Err(format!("blocking task failed: {e}")));
    let replaced = match replaced {
        Ok(Some(replaced)) => replaced,
        Ok(None) => {
            // Changed on both sides: the local change goes to the server,
            // which answers with its copy, and that answer is a conflict.
            log::info!(
                "{} [SYNC] status=take_skipped reason=local_list_changed rev={}",
                log_header,
                server.rev
            );
            on_local_change();
            return Ok(());
        }
        Err(e) => {
            log::error!("{} [SYNC] status=take_failed err={}", log_header, e);
            let message = format!("cannot replace the card list: {e}");
            emit_failed(&message);
            return Err(message);
        }
    };
    log::info!(
        "{} [SYNC] status=taken rev={} cards={} removed={} relinked={}",
        log_header,
        server.rev,
        count,
        replaced.removed.len(),
        replaced.relinked.len()
    );
    emit_status(serde_json::json!({
        "state": "taken",
        "cards": count,
        "changes": replaced.changes,
    }));
    // Same follow-up as a card removed or saved from the window. A number
    // linked to another physical card must not stay served by the previous
    // one: its session ends too, and the rescan below starts the right one.
    let ended: Vec<String> = replaced
        .removed
        .into_iter()
        .chain(replaced.relinked)
        .collect();
    for number in &ended {
        crate::com_port::disconnect_rack_card(number);
    }
    crate::mqtt::remove_connections(ended).await;
    crate::smart_card::request_rescan();
    crate::com_port::connect_pending_rack_cards().await;
    Ok(())
}

/// Publishes the local list to replace the server copy of revision `rev`.
/// A failure is logged; its text is for the user.
async fn push(client: &AsyncClient, log_header: &str, rev: u64) -> Result<(), String> {
    let cards = crate::config::synced_cards();
    let hash = cards_hash(&cards);
    let key = (rev, hash.clone());
    {
        let mut pushed = lock(&PUSHED);
        if pushed.contains(&key) {
            // Published already and the server still holds another copy.
            log::warn!(
                "{} [SYNC] status=push_skipped reason=repeat rev={}",
                log_header,
                rev
            );
            return Err(
                "this card list was sent already and the server did not take it; try again after the next connection"
                    .to_string(),
            );
        }
        pushed.push(key.clone());
    }
    let payload = serde_json::json!({"rev": rev, "hash": hash, "cards": cards}).to_string();
    match crate::commands_settings::publish_bounded(client, SYNC_TOPIC, payload).await {
        Ok(()) => {
            log::info!(
                "{} [SYNC] status=pushed base_rev={} cards={}",
                log_header,
                rev,
                cards.len()
            );
            Ok(())
        }
        Err(e) => {
            // Not published, so a retry of the same list must not be taken
            // for a repeat.
            lock(&PUSHED).retain(|pushed| *pushed != key);
            log::error!("{} [SYNC] status=push_failed err={}", log_header, e);
            Err(format!("cannot send the card list to the server: {e}"))
        }
    }
}

/// The local card list was changed (by the user, or a value read off a card):
/// publish it when the server synchronizes and no conflict is open. Otherwise
/// the next connection does.
pub fn on_local_change() {
    if lock(&LINK).is_none() {
        return;
    }
    async_runtime::spawn(async move {
        let _turn = TURN.lock().await;
        let Some(client) = lock(&LINK).clone() else {
            return;
        };
        if lock(&PENDING).is_some() {
            return;
        }
        let base = crate::config::sync_state();
        let hash = cards_hash(&crate::config::synced_cards());
        if base.as_ref().is_some_and(|state| state.hash == hash) {
            return;
        }
        if base.as_ref().is_some_and(|state| state.partial) {
            // The next connection asks the user (see `decide`).
            log::info!("[SYNC] status=push_held reason=partial_server_copy");
            return;
        }
        // A failure is logged inside; the next connection publishes it.
        let _ = push(&client, "sync |", base.map_or(0, |state| state.rev)).await;
    });
}

/// The user's answer to a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// Replace the local list by the server copy.
    Server,
    /// Replace the server copy by the local list.
    Local,
}

/// What the user is shown about a conflict. `server_cards` is null when the
/// server copy came without its list: it cannot be taken then.
fn conflict_json(server: &ServerCopy, local_cards: usize) -> serde_json::Value {
    serde_json::json!({
        "server_rev": server.rev,
        "server_updated": server.updated,
        "server_cards": server.cards.as_ref().map(|cards| cards.len()),
        "local_cards": local_cards,
    })
}

/// Card count of a server copy for the log: "unknown" without its list.
fn server_cards_text(server: &ServerCopy) -> String {
    server
        .cards
        .as_ref()
        .map_or_else(|| "unknown".to_string(), |cards| cards.len().to_string())
}

fn emit_conflict(payload: serde_json::Value) {
    if let Some(app) = crate::global_app_handle::get_app_handle() {
        if let Err(e) = app.emit(CONFLICT_EVENT, payload) {
            log::error!("emit '{}' failed: {:?}", CONFLICT_EVENT, e);
        }
    }
}

/// Replays the open conflict (or its absence) to a freshly loaded frontend.
pub fn emit_current() {
    let pending = lock(&PENDING).clone();
    let payload = match pending {
        Some(server) => conflict_json(&server, crate::config::synced_cards().len()),
        None => serde_json::Value::Null,
    };
    emit_conflict(payload);
    let status = lock(&STATUS).clone();
    if let Some(status) = status {
        emit_status(status);
    }
}

fn clear_conflict() {
    if lock(&PENDING).take().is_some() {
        emit_conflict(serde_json::Value::Null);
    }
}

/// Keeps the conflict for the user to resolve and asks: the window, or the
/// console of a headless run. The local list stays in use meanwhile.
fn raise_conflict(log_header: &str, server: ServerCopy, local_cards: usize) {
    log::warn!(
        "{} [SYNC] status=conflict server_rev={} server_cards={} local_cards={} \
         hint=\"the card list was changed both here and on the server; the local one stays in use until a choice is made\"",
        log_header,
        server.rev,
        server_cards_text(&server),
        local_cards
    );
    let payload = conflict_json(&server, local_cards);
    *lock(&PENDING) = Some(server);
    emit_conflict(payload);
    emit_state("conflict");
    if crate::headless::requested() && !ASKING.swap(true, Ordering::SeqCst) {
        async_runtime::spawn(async move {
            loop {
                let answered = ask_until_answered().await;
                ASKING.store(false, Ordering::SeqCst);
                // A conflict raised while this task was finishing found the
                // question still open and asked nobody: take it over.
                if !answered || lock(&PENDING).is_none() {
                    break;
                }
                if ASKING.swap(true, Ordering::SeqCst) {
                    break;
                }
            }
        });
    }
}

/// Identifies a server copy: an answer is for the conflict it was asked about.
fn copy_id(server: &ServerCopy) -> (u64, String) {
    (server.rev, server.hash.clone())
}

/// Asks on the console until no conflict is open: a choice that failed, or
/// was made about a server copy replaced meanwhile, is asked again. Returns
/// false when there is nobody to ask.
async fn ask_until_answered() -> bool {
    loop {
        let Some(server) = lock(&PENDING).clone() else {
            return true;
        };
        let shown = copy_id(&server);
        let payload = conflict_json(&server, crate::config::synced_cards().len());
        let choice = async_runtime::spawn_blocking(move || ask_on_console(&payload))
            .await
            .unwrap_or(None);
        let Some(choice) = choice else {
            return false;
        };
        // A failure is logged inside and leaves the conflict open.
        if let Err(e) = resolve(choice, Some(&shown)).await {
            println!("Not done: {e}.");
        }
    }
}

/// Asks on the console of a run started from a terminal; `None` when there is
/// no terminal (a service) or the input ended.
fn ask_on_console(conflict: &serde_json::Value) -> Option<Choice> {
    use std::io::{BufRead, IsTerminal, Write};

    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return None;
    }
    // Without its list the server copy cannot be taken (see `conflict_json`).
    let server_known = conflict["server_cards"].is_u64();
    let server_cards = if server_known {
        conflict["server_cards"].to_string()
    } else {
        "an unknown number of".to_string()
    };
    println!(
        "\nThe card list differs from the copy on the server and both were changed.\n  \
         server: revision {}, {} card(s), stored at unix time {}\n  \
         local:  {} card(s)",
        conflict["server_rev"], server_cards, conflict["server_updated"], conflict["local_cards"]
    );
    loop {
        print!("Take the list from the [s]erver or keep the [l]ocal one and update the server? ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => match line.trim().to_ascii_lowercase().as_str() {
                "s" | "server" if server_known => return Some(Choice::Server),
                "s" | "server" => println!(
                    "The server sent no card list this time; it can be taken after the next \
                     connection."
                ),
                "l" | "local" => return Some(Choice::Local),
                _ => {}
            },
        }
    }
}

/// Applies the user's choice to the open conflict. The conflict stays open
/// until the choice is carried out, so a failed one can be made again.
/// `shown` is the server copy the choice was made about, when the asker may
/// lag behind the open conflict (the console).
async fn resolve(choice: Choice, shown: Option<&(u64, String)>) -> Result<(), String> {
    let _turn = TURN.lock().await;
    let Some(server) = lock(&PENDING).clone() else {
        return Err("no card list conflict to resolve".to_string());
    };
    if shown.is_some_and(|shown| *shown != copy_id(&server)) {
        log::warn!(
            "[SYNC] status=resolve_skipped reason=conflict_changed choice={:?} server_rev={}",
            choice,
            server.rev
        );
        return Err("the server copy changed meanwhile; choose again".to_string());
    }
    let server_rev = server.rev;
    let outcome = match choice {
        Choice::Server => apply_server_copy("sync |", server, true, None).await,
        Choice::Local => {
            // Bound first: the guard must not live across the publish.
            let link = lock(&LINK).clone();
            match link {
                // On top of the server revision the user has just been shown.
                Some(client) => push(&client, "sync |", server_rev).await,
                None => Err(
                    "not connected to the server; try again once the connection is up".to_string(),
                ),
            }
        }
    };
    match &outcome {
        Ok(()) => {
            log::info!(
                "[SYNC] status=resolved choice={:?} server_rev={}",
                choice,
                server_rev
            );
            clear_conflict();
        }
        Err(e) => log::error!(
            "[SYNC] status=resolve_failed choice={:?} server_rev={} err={}",
            choice,
            server_rev,
            e
        ),
    }
    outcome
}

/// The conflict dialog of the window: `choice` is "server" or "local".
#[tauri::command]
pub async fn resolve_cards_sync(choice: String) -> Result<(), String> {
    let choice = match choice.as_str() {
        "server" => Choice::Server,
        "local" => Choice::Local,
        other => return Err(format!("unknown choice '{other}'")),
    };
    resolve(choice, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(rev: u64, hash: &str) -> SyncState {
        SyncState {
            rev,
            updated: 0,
            hash: hash.to_string(),
            own_hash: None,
            partial: false,
        }
    }

    #[test]
    fn empty_server_takes_a_local_list_and_nothing_else() {
        assert_eq!(decide("a", false, None, 0, ""), Decision::Push(0));
        assert_eq!(decide("a", true, None, 0, ""), Decision::Nothing);
        // a server that lost its copy gets it back
        assert_eq!(
            decide("a", false, Some(&base(5, "a")), 0, ""),
            Decision::Push(0)
        );
    }

    #[test]
    fn equal_lists_are_in_sync_whatever_the_history() {
        assert_eq!(decide("a", false, None, 3, "a"), Decision::InSync);
        assert_eq!(
            decide("a", false, Some(&base(1, "b")), 3, "a"),
            Decision::InSync
        );
    }

    #[test]
    fn the_unchanged_side_follows_the_changed_one() {
        // a fresh copy of the application: no cards, never synchronized
        assert_eq!(decide("e", true, None, 3, "a"), Decision::Take);
        // the server moved on, nothing was changed here
        assert_eq!(
            decide("a", false, Some(&base(5, "a")), 6, "b"),
            Decision::Take
        );
        // changed here, the server still holds the base revision
        assert_eq!(
            decide("b", false, Some(&base(5, "a")), 5, "a"),
            Decision::Push(5)
        );
    }

    #[test]
    fn both_sides_changed_is_a_conflict() {
        assert_eq!(
            decide("b", false, Some(&base(5, "a")), 6, "c"),
            Decision::Conflict
        );
        // cards entered before the first synchronization against a stored copy
        assert_eq!(decide("b", false, None, 3, "a"), Decision::Conflict);
    }

    #[test]
    fn a_list_changed_by_the_application_itself_never_asks() {
        let own = SyncState {
            own_hash: Some("b".to_string()),
            ..base(5, "a")
        };
        // the server still holds the base revision: it learns the change
        assert_eq!(decide("b", false, Some(&own), 5, "a"), Decision::Push(5));
        // the server moved on: its copy is taken, as for an unchanged list
        assert_eq!(decide("b", false, Some(&own), 6, "c"), Decision::Take);
        // the user's edit on top of it is a change again
        assert_eq!(decide("d", false, Some(&own), 6, "c"), Decision::Conflict);
    }

    #[test]
    fn a_partly_taken_server_copy_is_never_replaced_unasked() {
        let partial = SyncState {
            partial: true,
            ..base(5, "a")
        };
        // the user's edit, or the application's own change, on top of it
        assert_eq!(
            decide("b", false, Some(&partial), 5, "s"),
            Decision::Conflict
        );
        let own = SyncState {
            own_hash: Some("b".to_string()),
            ..partial.clone()
        };
        assert_eq!(decide("b", false, Some(&own), 5, "s"), Decision::Conflict);
        // a server that moved on is followed, one that lost its copy gets the list
        assert_eq!(decide("a", false, Some(&partial), 6, "c"), Decision::Take);
        assert_eq!(decide("a", false, Some(&partial), 0, ""), Decision::Push(0));
    }

    #[test]
    fn hash_follows_the_synchronized_fields_only_in_card_order() {
        let parse = |json: &str| serde_json::from_str::<SyncedCards>(json).unwrap();
        let one = parse(
            r#"{"B000000000000000":{"iccid":"22"},"A000000000000000":{"iccid":"11","name":"first"}}"#,
        );
        let other = parse(
            r#"{"A000000000000000":{"iccid":"11","name":"first"},"B000000000000000":{"iccid":"22"}}"#,
        );
        assert_eq!(cards_hash(&one), cards_hash(&other));
        assert_eq!(cards_hash(&one).len(), 64);

        let renamed = parse(
            r#"{"A000000000000000":{"iccid":"11","name":"first"},"B000000000000000":{"iccid":"22","name":"renamed"}}"#,
        );
        assert_ne!(cards_hash(&one), cards_hash(&renamed));
    }

    // The hash is stored in config.yaml and compared with the server's copy:
    // a hashing library update must never change it. Reference values from
    // `shasum -a 256`.
    #[test]
    fn hash_is_plain_sha256_of_the_card_lines() {
        assert_eq!(
            cards_hash(&SyncedCards::new()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let one: SyncedCards =
            serde_json::from_str(r#"{"A000000000000000":{"iccid":"11","name":"first"}}"#).unwrap();
        assert_eq!(
            cards_hash(&one),
            "ecf99c11150bc98a9523339fd381f9737037d6953985000fa2232449e49c0104"
        );
    }

    #[test]
    fn conflict_without_the_server_list_reports_its_count_as_unknown() {
        let without: ServerCopy = serde_json::from_str(r#"{"rev":6,"hash":"aa"}"#).unwrap();
        assert!(conflict_json(&without, 2)["server_cards"].is_null());
        assert_eq!(server_cards_text(&without), "unknown");

        let with: ServerCopy =
            serde_json::from_str(r#"{"rev":6,"hash":"aa","cards":{"A000000000000000":{}}}"#)
                .unwrap();
        assert_eq!(conflict_json(&with, 2)["server_cards"], 1);
    }

    #[test]
    fn server_copy_parses_with_and_without_cards() {
        let empty: ServerCopy = serde_json::from_str(r#"{"rev":0}"#).unwrap();
        assert_eq!(empty.rev, 0);
        assert!(empty.cards.is_none());

        let full: ServerCopy = serde_json::from_str(
            r#"{"rev":5,"updated":1795700000,"hash":"aa","cards":{"4220000000490000":{"iccid":"00021B3C11170122","name":"first"}}}"#,
        )
        .unwrap();
        assert_eq!(full.updated, 1_795_700_000);
        let cards = full.cards.unwrap();
        assert_eq!(cards["4220000000490000"].iccid, "00021B3C11170122");
        assert_eq!(cards["4220000000490000"].t_protocol, None);
    }

    #[test]
    fn lists_that_differ_with_neither_side_changed_are_a_conflict() {
        // a server that lost its copy and counted up to the same revision again
        assert_eq!(
            decide("a", false, Some(&base(5, "a")), 5, "b"),
            Decision::Conflict
        );
        // the same against an empty local list
        assert_eq!(
            decide("e", true, Some(&base(5, "e")), 5, "b"),
            Decision::Conflict
        );
    }
}
