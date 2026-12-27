//! The application's own MQTT connection to the broker: server commands,
//! settings reports and the rack traffic ride it, unlike the per-card
//! connections of `mqtt`.

// ───── Std Lib ─────
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

// ───── External Crates ─────
use rumqttc::v5::mqttbytes::v5::Publish;
use rumqttc::v5::{AsyncClient, ConnectionError, Event, EventLoop, Incoming};
use serde_json::Value;
use tauri::async_runtime::{self, JoinHandle};

// ───── Local Modules ─────
use crate::backoff::LinkState;
use crate::config::split_host_to_parts;
use crate::global_app_handle::app_emit_event;
use crate::smart_card::{ProcessingCard, TASK_POOL};

/// Session id of the app connection currently in charge. A replaced loop can
/// still be alive for a moment (its shutdown is detached and may race its own
/// CONNECT): only the current one may register its client with the racks,
/// report the status to the UI, or announce the racks on CONNACK.
static CURRENT_APP_SESSION: AtomicU64 = AtomicU64::new(0);

fn is_current_app_session(session_id: u64) -> bool {
    CURRENT_APP_SESSION.load(Ordering::SeqCst) == session_id
}

/// Rebuilds every MQTT connection with the current settings — what the
/// settings dialog does after a save, available to the backend for changes
/// that arrive from the server (credentials). Each step on its own: a PC/SC
/// failure must not keep the app connection from moving.
pub async fn reconnect_everything(reason: &str) {
    log::info!("[CONN] phase=reconnect_all reason={}", reason);
    // Rebuilds the app connection too (see `manual_sync_cards`).
    if let Err(e) = crate::smart_card::manual_sync_cards(String::new(), true).await {
        log::warn!(
            "[CONN] phase=reconnect_all step=cards status=failed err={}",
            e
        );
    }
    crate::com_port::restart_rack_links(reason);
}

/// Whether an app-level connection is registered in the task pool (the one
/// entry without a reader) — running, or in its reconnect backoff.
pub async fn is_app_connection_registered() -> bool {
    TASK_POOL
        .lock()
        .await
        .iter()
        .any(|card| card.reader_name.is_none())
}

/// Longest wait before the next attempt after the server refused the connection.
const REFUSED_RETRY_MAX_SECS: u64 = 10;

/// Closes without a CONNACK in a row before they are reported as a refusal.
/// One alone is not: a broker restarting, or a balancer in front of it,
/// accepts and resets connections the same way for a while. A real refusal
/// repeats on every attempt, so waiting for a few only delays its message by
/// a couple of retries.
const REFUSED_CLOSES_TO_REPORT: u32 = 3;

/// (Re)establishes the application-level MQTT connection with the current
/// settings, replacing the running one.
#[tauri::command]
pub async fn app_connection() {
    log::info!("[CONN] phase=app_connection status=start");
    // Set up anew (settings saved, a reconnect): a TLS failure that repeats
    // is shown again at this connection, not kept dismissed from before.
    crate::global_app_handle::tls_failure_over();

    // Getting server data from the cache
    let full_host = crate::config::server_host();
    let (host, port) = match split_host_to_parts(&full_host) {
        Ok((host, port)) => {
            log::debug!(
                "[CONN] phase=config status=host_loaded host={}:{}",
                host,
                port
            );
            (host, port)
        }
        Err(e) => {
            log::error!(
                "[CONN] phase=config status=failed reason=invalid_host err={}",
                e
            );
            return;
        }
    };
    // Getting ident from the cache
    let client_id = crate::config::app_ident();

    if client_id.is_empty() {
        log::warn!("[CONN] phase=config status=failed reason=empty_client_id");
        return;
    }

    let mut task_pool = TASK_POOL.lock().await;

    // Exit (or an update install) has drained the pool already: a connection
    // registered now would outlive the teardown. Same gate as the card
    // sessions (`mqtt::ensure_connection`).
    if crate::shutdown::in_progress() {
        log::info!("[CONN] phase=app_connection status=skip_shutdown");
        return;
    }

    // Take over before the predecessor is told to close, so its teardown
    // already sees itself superseded.
    let session_id = crate::smart_card::next_session_id();
    CURRENT_APP_SESSION.store(session_id, Ordering::SeqCst);

    // The app-level connection is the only pool entry without a reader. If one
    // already exists (possibly stuck deep in reconnect backoff, or registered
    // under a previous ident), replace it: close the old task and start fresh,
    // so a manual reconnect acts immediately instead of being silently skipped.
    if let Some(index) = task_pool.iter().position(|card| card.reader_name.is_none()) {
        let old = task_pool.remove(index);
        old.retire();
        log::info!(
            "[CONN] phase=app_connection status=replacing_existing old_client_id={} client_id={}",
            old.client_id,
            client_id
        );
        // Close gracefully (clean MQTT DISCONNECT); detached so the new
        // connection is not delayed behind the old one's shutdown.
        async_runtime::spawn(crate::mqtt::shutdown_connections(
            vec![old],
            crate::mqtt::SHUTDOWN_REASON_APP_CONNECTION_REPLACED,
        ));
    }

    log::info!(
        "[CONN] phase=connect_attempt status=initialized client_id={} host={}:{}",
        client_id,
        host,
        port
    );
    let (mqtt_client, eventloop) = crate::mqtt::build_mqtt_client(client_id.clone(), &host, port);
    // The racks publish through the app connection (`rack/<id>/...`): hand
    // them the new client right away, so a rack linking before the first
    // CONNACK queues its report into the right connection.
    crate::com_port::register_app_client(&mqtt_client);
    let log_header = format!("{} |", client_id);

    let panic_header = log_header.clone();
    let event_loop = AppSession {
        session_id,
        log_header,
        client: mqtt_client.clone(),
        link: LinkState::new(),
        closed_in_a_row: 0,
    }
    .run(eventloop);
    // Nothing else restarts this loop (it is not under `supervise`: a reconnect
    // replaces it through this very function), and only the publish handler
    // above has its own catch_unwind — a panic in the CONNACK/offline rack
    // hooks, the status emit, the failure logging or rumqttc's poll() would
    // end the task for good with the UI still showing "online". Caught here,
    // the panic marks the connection offline and schedules a fresh one.
    let handle: JoinHandle<()> = async_runtime::spawn(async move {
        if CatchUnwind::new(event_loop).await.is_err() {
            on_event_loop_panic(&panic_header, session_id);
        }
    });

    log::info!(
        "[CONN] phase=task_pool status=registered client_id={} pool_size={}",
        client_id,
        task_pool.len() + 1
    );
    task_pool.push(ProcessingCard {
        client_id,
        session_id,
        reader_name: None,
        atr: None,
        mqtt_client,
        task_handle: handle,
        retired: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });

    crate::smart_card::log_task_pool(&task_pool);
}

/// One app connection loop (see `app_connection`), as its event handlers
/// see it.
struct AppSession {
    session_id: u64,
    log_header: String,
    client: AsyncClient,
    link: LinkState,
    /// Consecutive closes without a CONNACK (see `REFUSED_CLOSES_TO_REPORT`).
    closed_in_a_row: u32,
}

impl AppSession {
    /// Polls the connection until it is closed or replaced.
    async fn run(mut self, mut eventloop: EventLoop) {
        log::info!("{} [CONN] phase=eventloop status=started", self.log_header);
        loop {
            let flow = match crate::mqtt::poll_bounded(&mut eventloop).await {
                Ok(event) => self.on_event(event),
                Err(e) => self.on_connection_error(e).await,
            };
            if flow.is_break() {
                break;
            }
        }
    }

    /// Whether this loop is still the app connection in charge.
    fn current(&self) -> bool {
        is_current_app_session(self.session_id)
    }

    fn on_event(&mut self, event: Event) -> ControlFlow<()> {
        if !self.current() {
            return self.on_event_superseded(&event);
        }
        if self.link.up(&self.log_header, "CONN") {
            self.closed_in_a_row = 0;
            app_emit_event(true);
        }

        // A publish payload is never logged, not even at trace: it carries
        // rack envelopes and the `set_credentials` password.
        match &event {
            Event::Incoming(Incoming::Publish(publish)) => log::trace!(
                "App {} Notification: publish topic={:?} bytes={}",
                self.log_header,
                publish.topic,
                publish.payload.len()
            ),
            other => log::trace!("App {} Notification: {:?}", self.log_header, other),
        }

        match event {
            Event::Incoming(Incoming::Publish(publish)) => self.on_publish(&publish),
            Event::Incoming(Incoming::ConnAck(..)) => self.on_connack(),
            Event::Outgoing(rumqttc::Outgoing::Disconnect) => {
                self.on_disconnect_sent();
                return ControlFlow::Break(());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    /// An event of a replaced loop. The successor owns the broker session,
    /// the racks' client and the UI status, so nothing here is acted on. The
    /// loop keeps polling until the detached shutdown's DISCONNECT is flushed,
    /// and ends at once on a CONNACK it won: holding the session would take
    /// it over from the successor.
    fn on_event_superseded(&self, event: &Event) -> ControlFlow<()> {
        match event {
            Event::Outgoing(rumqttc::Outgoing::Disconnect)
            | Event::Incoming(Incoming::ConnAck(..)) => {
                log::info!(
                    "{} [CONN] phase=shutdown status=superseded",
                    self.log_header
                );
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }

    /// Server input, handled inline in this loop. Nothing restarts the loop:
    /// a panic must cost that one message, not the connection.
    fn on_publish(&self, publish: &Publish) {
        let handled = std::panic::catch_unwind(AssertUnwindSafe(|| {
            handle_publish(&self.client, &self.log_header, publish)
        }));
        if handled.is_err() {
            log::error!("{} [MQTT] status=publish_handler_panicked", self.log_header);
        }
    }

    fn on_connack(&self) {
        // The OFFLINE->ONLINE transition is already logged at info; CONNACK
        // itself is a detail.
        log::debug!("{} [CONN] event=CONNACK status=received", self.log_header);
        // Before the report: its `sync` key is what a synchronizing server
        // answers.
        crate::cards_sync::on_app_connack();
        // One-shot settings report per established connection. Spawned, never
        // awaited here: publish() parks when the client's bounded request
        // channel is full (e.g. log-upload chunks buffered during a network
        // blip), and that channel is drained only by the poll() this loop
        // must return to — awaiting would deadlock the connection permanently.
        let client = self.client.clone();
        let header = self.log_header.clone();
        async_runtime::spawn(async move {
            crate::commands_settings::publish_settings_report(&client, &header).await;
        });
        // The server runs a fresh instance per connection: every linked rack
        // is announced again (`link up`) so its discovery restarts. Spawned
        // inside, for the same reason as the settings report.
        crate::com_port::on_app_connack(&self.client);
    }

    /// A graceful teardown: the DISCONNECT packet is already flushed to the
    /// socket, so the loop ends instead of treating the closing connection as
    /// a network failure and reconnecting.
    fn on_disconnect_sent(&self) {
        log::info!(
            "{} [CONN] phase=shutdown status=disconnect_sent",
            self.log_header
        );
        if self.current() {
            // Closed without a successor (yet): the racks must hold their
            // reports, and the UI must not show a closed link as online.
            crate::com_port::on_app_offline();
            crate::cards_sync::on_app_offline();
            if self.link.is_online() {
                app_emit_event(false);
            }
        }
    }

    /// A failed poll: offline, then a reconnect after the backoff delay.
    async fn on_connection_error(&mut self, e: ConnectionError) -> ControlFlow<()> {
        if !self.current() {
            // A replaced connection has nothing to reconnect for.
            log::info!(
                "{} [CONN] phase=shutdown status=superseded err={}",
                self.log_header,
                e
            );
            return ControlFlow::Break(());
        }
        let down = self.link.down();
        // The cached status too: a manual reconnect replaces an online
        // connection without an offline report, and this fresh loop has never
        // been online — the UI would keep showing the old "online" through
        // every failed retry.
        if down.was_online || crate::global_app_handle::get_app_connection_status() {
            app_emit_event(false);
        }
        // The racks publish through this connection: hold their reports until
        // the next CONNACK, which announces them all.
        crate::com_port::on_app_offline();
        crate::cards_sync::on_app_offline();

        let mut retry_in_secs = down.retry_in_secs;
        // Closed with no CONNACK on an attempt that never got online: the
        // server turned the CONNECT down.
        let dropped = !down.was_online && crate::mqtt::is_closed_by_server(&e);
        self.closed_in_a_row = if dropped {
            self.closed_in_a_row.saturating_add(1)
        } else {
            0
        };
        if self.closed_in_a_row >= REFUSED_CLOSES_TO_REPORT {
            crate::mqtt::report_app_refused(&self.log_header, "closed_without_connack");
        }
        if dropped || crate::mqtt::is_refusal(&e) {
            // The server answers at once and the fix is made on it (the
            // device of this ident): notice it promptly.
            retry_in_secs = retry_in_secs.min(REFUSED_RETRY_MAX_SECS);
        } else {
            // The server is not reached at all: an earlier refusal says
            // nothing about it any more.
            crate::global_app_handle::app_refusal_over();
        }
        // The window names the reason next to "Disconnected", and when the
        // next attempt comes.
        let (kind, _) = crate::mqtt::classify_connection_error(&e);
        crate::global_app_handle::app_link_failed(
            &kind,
            crate::mqtt::failure_text(&kind),
            retry_in_secs,
        );
        // One line per failed poll: kind + retry delay; full error details
        // only for genuinely unexpected failures.
        crate::mqtt::log_connection_failure(
            crate::mqtt::Link::App,
            &self.log_header,
            "CONN",
            down.transition(),
            &e,
            retry_in_secs,
        );

        tokio::time::sleep(Duration::from_secs(retry_in_secs)).await;
        // Replaced during the sleep: a reconnect would kick its successor.
        if self.current() {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }
}

/// Delay before a panicked app connection is rebuilt: long enough that a
/// panic repeating on every connect cannot spin, short enough that the server
/// commands and the rack traffic come back without user action.
const PANIC_RESTART_DELAY: Duration = Duration::from_secs(5);

/// Cleanup after the app event loop panicked (see the spawn in
/// `app_connection`): report the connection offline, hold the racks' reports,
/// and rebuild the connection after `PANIC_RESTART_DELAY` — unless it has been
/// replaced meanwhile, in which case the successor owns all of that.
fn on_event_loop_panic(log_header: &str, session_id: u64) {
    if !is_current_app_session(session_id) {
        log::error!(
            "{} [CONN] status=eventloop_panicked superseded=true action=none",
            log_header
        );
        return;
    }
    log::error!(
        "{} [CONN] status=eventloop_panicked action=restart delay_secs={}",
        log_header,
        PANIC_RESTART_DELAY.as_secs()
    );
    // Each step on its own guard: one of them may be what just panicked, and
    // the restart below must be scheduled regardless.
    let _ = std::panic::catch_unwind(|| app_emit_event(false));
    let _ = std::panic::catch_unwind(crate::com_port::on_app_offline);
    let _ = std::panic::catch_unwind(crate::cards_sync::on_app_offline);
    schedule_app_restart(session_id);
}

/// Rebuilds the app connection after `PANIC_RESTART_DELAY` if `session_id` is
/// still the one in charge. A plain fn (not part of `app_connection`'s body):
/// the restart future embeds `app_connection()`'s own future, which inside
/// that body would make its type recursive.
fn schedule_app_restart(session_id: u64) {
    async_runtime::spawn(async move {
        tokio::time::sleep(PANIC_RESTART_DELAY).await;
        if is_current_app_session(session_id) {
            // Replaces the dead pool entry like any reconnect does.
            let restart: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
                Box::pin(app_connection());
            restart.await;
        }
    });
}

/// Future adapter that turns a panic while polling the inner future into an
/// `Err` (the `catch_unwind` of `futures::FutureExt`, which is not a direct
/// dependency). After a panic the inner future is never polled again.
struct CatchUnwind<F> {
    inner: std::pin::Pin<Box<F>>,
}

impl<F: std::future::Future> CatchUnwind<F> {
    fn new(inner: F) -> Self {
        Self {
            inner: Box::pin(inner),
        }
    }
}

impl<F: std::future::Future> std::future::Future for CatchUnwind<F> {
    type Output = Result<F::Output, Box<dyn std::any::Any + Send>>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let inner = self.inner.as_mut();
        match std::panic::catch_unwind(AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
            Ok(std::task::Poll::Ready(output)) => std::task::Poll::Ready(Ok(output)),
            Err(panic) => std::task::Poll::Ready(Err(panic)),
        }
    }
}

/// Routes one publish of the app connection: rack traffic, or a server command.
fn handle_publish(mqtt_client: &AsyncClient, log_header: &str, publish: &Publish) {
    let topic = match std::str::from_utf8(&publish.topic) {
        Ok(topic) => topic,
        Err(e) => {
            log::error!("{} invalid UTF-8 in publish topic: {:?}", log_header, e);
            return;
        }
    };

    // Debug log: when the server sent it (its `timestamp` user property)
    // against when it got here — the MQTT transit part of a slow exchange.
    log::debug!(
        "{} [MQTT] rx topic={} bytes={} pkid={} server_ts={}",
        log_header,
        topic,
        publish.payload.len(),
        publish.pkid,
        crate::debug_log::server_timestamp(publish)
    );

    // Rack traffic rides this connection under the `rack/<id>/` prefix; its
    // payloads are handled as raw bytes by the rack module.
    if crate::com_port::handle_app_publish(mqtt_client, topic, &publish.payload) {
        return;
    }

    // The server copy of the card list, on the `sync` topic.
    if crate::cards_sync::handle_publish(mqtt_client, log_header, topic, &publish.payload) {
        return;
    }

    // server command requests come as JSON publishes on request/<id>/0
    match serde_json::from_slice::<Value>(&publish.payload) {
        Ok(json_payload) => {
            // Never the payload itself: set_credentials carries the password,
            // and the log file is uploaded by fetch_logs.
            log::debug!(
                "{} server command name={}",
                log_header,
                json_payload.get("name").unwrap_or(&Value::Null)
            );
            let handled = crate::commands_settings::dispatch_request(
                mqtt_client,
                log_header,
                topic,
                &json_payload,
            );
            if !handled {
                log::warn!(
                    "{} unsupported publish topic={} name={} bytes={}",
                    log_header,
                    topic,
                    json_payload.get("name").unwrap_or(&Value::Null),
                    publish.payload.len()
                );
            }
        }
        Err(e) => {
            log::error!("{} parsing JSON payload issue: {:?}", log_header, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catch_unwind_passes_output_and_catches_panics() {
        assert_eq!(CatchUnwind::new(async { 7 }).await.ok(), Some(7));

        // A panic after an await point (a later poll, like the event loop's)
        // is caught too.
        let panicking = CatchUnwind::new(async {
            tokio::task::yield_now().await;
            panic!("event loop panic");
        });
        assert!(panicking.await.is_err());
    }
}
