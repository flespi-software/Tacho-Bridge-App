//! Building the MQTT connections every loop of the application shares (the
//! card sessions, the app connection, the rack card sessions), and the
//! one-line reporting of their connection failures.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rumqttc::tokio_rustls::rustls;
use rumqttc::v5::{AsyncClient, ConnectionError, MqttOptions, StateError, TlsError};

use super::credentials::resolved_credentials;

/// Maps a connection error to a short stable `kind` for one-line logs, plus a
/// flag saying whether it is routine network churn. Expected errors are logged
/// as a single WARN line without the full Debug dump (it repeats the same
/// "Connection reset by peer" several times per blip); unexpected ones keep
/// the details at ERROR. Shared by all three MQTT loops
/// (app, per-card, rack).
pub(crate) fn classify_connection_error(e: &ConnectionError) -> (String, bool) {
    use std::io::ErrorKind as K;

    fn io_kind(io: &std::io::Error) -> (String, bool) {
        // DNS failures surface as Uncategorized with a lookup message —
        // routine when the machine is offline.
        let msg = io.to_string();
        if msg.contains("lookup address") || msg.contains("dns error") {
            return ("dns_lookup_failed".to_string(), true);
        }
        let expected = matches!(
            io.kind(),
            K::ConnectionAborted
                | K::ConnectionReset
                | K::ConnectionRefused
                | K::TimedOut
                | K::BrokenPipe
                | K::NotConnected
                | K::UnexpectedEof
        );
        (format!("io_{:?}", io.kind()), expected)
    }

    // A refused certificate is reported once, in full, by `report_tls_failure`:
    // every retry after it is the same failure again, one short line each.
    if let Some(failure) = tls_failure(e) {
        return (failure.kind.to_string(), true);
    }

    match e {
        ConnectionError::Io(io) => io_kind(io),
        ConnectionError::MqttState(StateError::Io(io)) => io_kind(io),
        ConnectionError::MqttState(StateError::Deserialization(
            rumqttc::v5::mqttbytes::Error::Io(io),
        )) => io_kind(io),
        ConnectionError::MqttState(StateError::AwaitPingResp) => {
            ("await_ping_resp".to_string(), true)
        }
        ConnectionError::MqttState(StateError::ConnectionAborted) => {
            ("connection_aborted".to_string(), true)
        }
        ConnectionError::MqttState(StateError::ServerDisconnect { reason_code, .. }) => {
            (format!("server_disconnect_{:?}", reason_code), true)
        }
        ConnectionError::Timeout(_) => ("timeout".to_string(), true),
        ConnectionError::ConnectionRefused(code) => (format!("conn_refused_{:?}", code), true),
        _ => ("unhandled".to_string(), false),
    }
}

/// What a failure `kind` of `classify_connection_error` means, as a sentence
/// for the user: the window shows it while the application is disconnected.
pub(crate) fn failure_text(kind: &str) -> &'static str {
    match kind {
        "dns_lookup_failed" => {
            "The server name could not be resolved. Check the server address and the internet connection."
        }
        "io_ConnectionRefused" => {
            "Nothing accepts connections at the server address. Check the address and the port."
        }
        "io_TimedOut" | "timeout" => {
            "The server did not answer in time. Check the internet connection and the firewall."
        }
        "await_ping_resp" => "The server stopped answering. The connection is being set up again.",
        "io_ConnectionReset"
        | "io_ConnectionAborted"
        | "io_UnexpectedEof"
        | "io_BrokenPipe"
        | "io_NotConnected"
        | "connection_aborted" => "The server closed the connection.",
        kind if kind.starts_with("server_disconnect_") => {
            "The server disconnected the application."
        }
        kind if kind.starts_with("conn_refused_") => "The server refused the sign-in.",
        kind if kind.starts_with("tls_") => {
            "The secure (TLS) connection to the server failed."
        }
        _ => "The connection to the server failed.",
    }
}

/// The server was reached and refused the CONNECT itself: the credentials,
/// or an ident it has no device for. Anything else is a link failure.
pub(crate) fn is_refusal(e: &ConnectionError) -> bool {
    use rumqttc::v5::mqttbytes::v5::ConnectReturnCode;
    matches!(
        e,
        ConnectionError::ConnectionRefused(
            ConnectReturnCode::BadUserNamePassword | ConnectReturnCode::NotAuthorized
        )
    )
}

/// The server took the connection and closed it without a CONNACK. That is
/// how a flespi channel turns down a CONNECT its protocol rejects (its
/// refusing CONNACK does not make it to the wire), so on an attempt that was
/// never online it reads as a refusal. An unreachable server fails otherwise:
/// refused, timed out or unresolved.
pub(crate) fn is_closed_by_server(e: &ConnectionError) -> bool {
    use std::io::ErrorKind as K;
    let io_closed = |io: &std::io::Error| {
        matches!(
            io.kind(),
            K::ConnectionAborted | K::ConnectionReset | K::UnexpectedEof | K::BrokenPipe
        )
    };
    match e {
        ConnectionError::Io(io) | ConnectionError::MqttState(StateError::Io(io)) => io_closed(io),
        ConnectionError::MqttState(StateError::Deserialization(
            rumqttc::v5::mqttbytes::Error::Io(io),
        )) => io_closed(io),
        ConnectionError::MqttState(StateError::ConnectionAborted) => true,
        _ => false,
    }
}

/// Reports the application connection as refused by the server: logged, and
/// kept as the connection state the window shows until a connection.
pub(crate) fn report_app_refused(log_header: &str, kind: &str) {
    let enabled = crate::config::auth_enabled();
    let ident = crate::config::app_ident();
    // Once per refusal, not per retry: the attempts repeat every few seconds.
    if crate::global_app_handle::app_refused(app_refused_message(&ident, enabled)) {
        // A TLS port closes a plain connection the same way, before any CONNACK.
        let tls_hint = if crate::config::current_server_uses_tls() {
            ""
        } else {
            ", or TLS is enabled for the server port while it is off in Settings"
        };
        log::warn!(
            "{} [CONN] status=refused_by_server kind={} hint=\"no device of the 'Tacho Bridge App' type with this ident on the server, or the credentials are not accepted{}\"",
            log_header,
            kind,
            tls_hint
        );
    }
}

/// Which connection of the application a failure belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Link {
    /// The application connection (`app_connect`).
    App,
    /// A card session, of a reader or of a rack.
    Card,
}

/// Logs a connection failure as exactly one line: WARN with a short kind for
/// routine churn, ERROR with full details for anything unexpected. A refusal
/// or a TLS failure adds its own line once, not on every retry.
pub(crate) fn log_connection_failure(
    link: Link,
    log_header: &str,
    scope: &str,
    transition: &str,
    e: &ConnectionError,
    retry_in_secs: u64,
) {
    let (kind, expected) = classify_connection_error(e);
    if let (true, ConnectionError::ConnectionRefused(code)) = (is_refusal(e), e) {
        report_auth_rejection(link, log_header, &format!("{:?}", code));
    }
    if let Some(failure) = tls_failure(e) {
        report_tls_failure(log_header, &failure, e);
    }
    if expected {
        log::warn!(
            "{} [{}] state={} kind={} retry_in={}s",
            log_header,
            scope,
            transition,
            kind,
            retry_in_secs
        );
    } else {
        log::error!(
            "{} [{}] state={} kind={} err={:?} retry_in={}s",
            log_header,
            scope,
            transition,
            kind,
            e,
            retry_in_secs
        );
    }
}

/// Keep-alive for every MQTT connection the app opens. The broker drops a
/// silent client after roughly 1.5× this, and the client notices a half-open
/// link (no PINGRESP) after about twice this — so it bounds how long VU
/// requests can vanish into a dead link after a resume or a network switch.
pub(super) const MQTT_KEEP_ALIVE_SECS: u64 = 60;

/// Capacity of the event loop's internal request channel.
const MQTT_CHANNEL_CAPACITY: usize = 10;

/// Longest a `poll()` may stay parked before the link is declared dead. A
/// healthy event loop returns at least once per keep-alive (its PINGREQ), and
/// a connect attempt is bounded by rumqttc's own connection timeout — so twice
/// the keep-alive is never reached on a working link.
const POLL_STALL_LIMIT: Duration = Duration::from_secs(2 * MQTT_KEEP_ALIVE_SECS);

/// `eventloop.poll()` with a stall limit. rumqttc writes and flushes outgoing
/// packets without a timeout, and its keep-alive timer is another branch of the
/// same `select!`: when the socket's send buffer fills on a half-open link (a
/// log upload's megabyte chunk, say), `poll()` stays parked until the OS gives
/// up on the TCP retransmissions — about 15 minutes on Linux — while the link
/// still looks online. Past the limit the network is dropped the way rumqttc
/// drops it on any error (`clean()`: unacked packets kept for the next
/// session), so the next `poll()` reconnects; a half-written packet goes with
/// the dropped socket.
pub(crate) async fn poll_bounded(
    eventloop: &mut rumqttc::v5::EventLoop,
) -> Result<rumqttc::v5::Event, ConnectionError> {
    match tokio::time::timeout(POLL_STALL_LIMIT, eventloop.poll()).await {
        Ok(result) => result,
        Err(_) => {
            eventloop.clean();
            Err(ConnectionError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "event loop stalled for {}s (socket write not completing)",
                    POLL_STALL_LIMIT.as_secs()
                ),
            )))
        }
    }
}

/// Builds an MQTT client and its event loop with the settings every connection
/// in the app shares: broker credentials from config and the common keep-alive.
///
/// Used by all three connection loops (the reader card APDU bridge, the
/// app-level connection and the rack card loop) so they cannot drift apart on
/// how they authenticate or how quickly a dead link is detected. Callers log
/// the attempt themselves — each has its own identifiers to report.
pub(crate) fn build_mqtt_client(
    client_id: impl Into<String>,
    host: &str,
    port: u16,
) -> (AsyncClient, rumqttc::v5::EventLoop) {
    let mut mqtt_options = MqttOptions::new(client_id.into(), host, port);
    mqtt_options.set_keep_alive(Duration::from_secs(MQTT_KEEP_ALIVE_SECS));
    if crate::config::server_uses_tls(port) {
        // TLS on means TLS or no connection: never plain TCP behind the
        // user's back, see `tls_transport`.
        mqtt_options.set_transport(tls_transport());
    }
    apply_mqtt_credentials(&mut mqtt_options);
    // No Debug dump of mqtt_options anywhere: it would print the credentials.
    AsyncClient::new(mqtt_options, MQTT_CHANNEL_CAPACITY)
}

/// TLS transport with the system root certificates, built once and shared by
/// every connection.
///
/// Never a fallback to plain TCP: a connection the user configured as TLS that
/// went out unencrypted would hand the card's APDU bridge to anyone on the
/// path. When no root certificate can be loaded the store stays empty, every
/// handshake then fails verification, and that is reported to the user
/// (`report_tls_failure`) like any other refused certificate.
///
/// Built here instead of with rumqttc's default config, which panics on any
/// certificate of the system store it cannot read or parse: one odd entry
/// would disable TLS on that machine. Those are skipped and logged instead.
/// The crypto provider (aws-lc-rs) is given to this config alone, not taken
/// from the process default: two providers are compiled in, and the default
/// is whichever library installs one first (the updater installs ring when it
/// finds none).
fn tls_transport() -> rumqttc::Transport {
    static TRANSPORT: OnceLock<rumqttc::Transport> = OnceLock::new();
    TRANSPORT
        .get_or_init(|| {
            rumqttc::Transport::tls_with_config(rumqttc::TlsConfiguration::Rustls(
                tls_client_config(),
            ))
        })
        .clone()
}

/// The TLS client settings of every connection, the connection test
/// (`probe`) included: what the test accepts is what a connection accepts.
pub(crate) fn tls_client_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            Arc::new(
                rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .expect("aws-lc-rs supports the default TLS versions")
                    .with_root_certificates(system_root_certificates())
                    .with_no_client_auth(),
            )
        })
        .clone()
}

/// Set when the system gave no usable root certificate: every handshake then
/// fails as an unknown issuer, which is this computer's problem, not the
/// server's (see `tls_failure`).
static NO_SYSTEM_ROOTS: AtomicBool = AtomicBool::new(false);

/// Most unreadable system certificates logged one by one; the rest are counted.
const ROOT_ERRORS_LOGGED: usize = 5;

/// The trust anchors of the operating system. Certificates that cannot be
/// read or parsed are skipped (logged), the usable ones are kept.
fn system_root_certificates() -> rustls::RootCertStore {
    let loaded = rustls_native_certs::load_native_certs();
    for error in loaded.errors.iter().take(ROOT_ERRORS_LOGGED) {
        log::warn!(
            "[CONN] phase=tls_setup status=system_certificate_skipped err={}",
            error
        );
    }
    let mut roots = rustls::RootCertStore::empty();
    let (added, ignored) = roots.add_parsable_certificates(loaded.certs);
    if roots.is_empty() {
        NO_SYSTEM_ROOTS.store(true, Ordering::Relaxed);
        log::error!(
            "[CONN] phase=tls_setup status=no_root_certificates load_errors={} unparsable={} hint=\"no server certificate can be verified: TLS connections will fail\"",
            loaded.errors.len(),
            ignored
        );
    } else {
        log::info!(
            "[CONN] phase=tls_setup status=roots_loaded roots={} unparsable={} load_errors={}",
            added,
            ignored,
            loaded.errors.len()
        );
    }
    roots
}

/// A connection attempt that failed in TLS itself: the server was reached and
/// its certificate (or the handshake) was refused — not a network failure.
struct TlsFailureCause {
    /// Short stable kind for the log, `tls_` + what failed.
    kind: &'static str,
    /// What failed, as one sentence for the user.
    reason: String,
    /// What the user can do about it, as one sentence.
    advice: &'static str,
}

/// A refused certificate is never a reason to switch TLS off: it is what a
/// server standing in for the real one looks like, and without TLS the
/// credentials and the card exchange would go to it in clear text.
const ADVICE_CERTIFICATE: &str =
    "Check the server address in Settings. If it is correct, the certificate has to be fixed on the server: contact its administrator.";
const ADVICE_CLOCK: &str =
    "Check the date and time of this computer. If they are correct, the certificate has to be renewed on the server.";
/// The one failure switching TLS off answers: no TLS on the server port.
pub(super) const ADVICE_HANDSHAKE: &str =
    "If TLS is not enabled for this server port, switch TLS off in Settings.";
const ADVICE_NO_ROOTS: &str =
    "Check the certificate store of the operating system: without trusted root certificates no server can be verified.";

/// The rustls error of a failed TLS handshake, if any. `ConnectionError::Tls`
/// comes from the handshake only (rumqttc's `tls_connect`), so a link lost
/// in the middle of a session is never taken for a refused certificate. The
/// handshake failure itself reaches it as an `io::Error` wrapping rustls'.
fn rustls_error(e: &ConnectionError) -> Option<&rustls::Error> {
    match e {
        ConnectionError::Tls(TlsError::TLS(error)) => Some(error),
        ConnectionError::Tls(TlsError::Io(io)) => io.get_ref()?.downcast_ref::<rustls::Error>(),
        _ => None,
    }
}

/// Classifies a TLS failure of a connection attempt; `None` for anything else.
fn tls_failure(e: &ConnectionError) -> Option<TlsFailureCause> {
    tls_failure_with(e, NO_SYSTEM_ROOTS.load(Ordering::Relaxed))
}

/// A failed TLS handshake as the user is told about it: the reason and what
/// to do, the same wording a failed connection gets.
pub(super) fn describe_tls_error(error: &rustls::Error) -> (String, &'static str) {
    let failure = tls_failure_of(error, NO_SYSTEM_ROOTS.load(Ordering::Relaxed));
    (failure.reason, failure.advice)
}

/// `tls_failure` for a given state of the system root certificates.
fn tls_failure_with(e: &ConnectionError, no_system_roots: bool) -> Option<TlsFailureCause> {
    Some(tls_failure_of(rustls_error(e)?, no_system_roots))
}

/// Classifies the rustls error of a failed handshake.
fn tls_failure_of(error: &rustls::Error, no_system_roots: bool) -> TlsFailureCause {
    use rustls::CertificateError as C;

    let date = |time: &rustls::pki_types::UnixTime| {
        i64::try_from(time.as_secs())
            .ok()
            .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "?".to_string())
    };
    let failure = |kind, reason: String, advice| TlsFailureCause {
        kind,
        reason,
        advice,
    };

    let certificate = match error {
        rustls::Error::InvalidCertificate(certificate) => certificate,
        other => {
            return failure(
                "tls_handshake_failed",
                format!("The TLS handshake with the server failed: {}.", other),
                ADVICE_HANDSHAKE,
            )
        }
    };
    match certificate {
        C::Expired => failure(
            "tls_certificate_expired",
            "The server certificate has expired.".to_string(),
            ADVICE_CLOCK,
        ),
        C::ExpiredContext { not_after, .. } => failure(
            "tls_certificate_expired",
            format!("The server certificate expired on {}.", date(not_after)),
            ADVICE_CLOCK,
        ),
        C::NotValidYet | C::NotValidYetContext { .. } => failure(
            "tls_certificate_not_yet_valid",
            "The server certificate is not valid yet.".to_string(),
            ADVICE_CLOCK,
        ),
        C::NotValidForName => failure(
            "tls_certificate_name_mismatch",
            "The server certificate is issued for another name than the server address."
                .to_string(),
            ADVICE_CERTIFICATE,
        ),
        C::NotValidForNameContext {
            expected,
            presented,
        } => failure(
            "tls_certificate_name_mismatch",
            format!(
                "The server certificate is not issued for {}: it is issued for {}.",
                expected.to_str(),
                presented_names(presented)
            ),
            ADVICE_CERTIFICATE,
        ),
        // With no root certificate at all every issuer is unknown.
        C::UnknownIssuer if no_system_roots => failure(
            "tls_no_root_certificates",
            "This computer has no trusted root certificates, so the server certificate cannot be verified.".to_string(),
            ADVICE_NO_ROOTS,
        ),
        C::UnknownIssuer => failure(
            "tls_certificate_untrusted",
            "The server certificate is not issued by a trusted certificate authority (self-signed or unknown issuer).".to_string(),
            ADVICE_CERTIFICATE,
        ),
        C::Revoked => failure(
            "tls_certificate_revoked",
            "The server certificate has been revoked.".to_string(),
            ADVICE_CERTIFICATE,
        ),
        other => failure(
            "tls_certificate_invalid",
            format!("The server certificate is invalid ({:?}).", other),
            ADVICE_CERTIFICATE,
        ),
    }
}

/// Most certificate names listed in a name-mismatch reason.
const PRESENTED_NAMES_SHOWN: usize = 5;

/// The names of a certificate, as rustls reports them (`DnsName("host")`,
/// `IpAddress(127.0.0.1)`), as a short readable list.
fn presented_names(presented: &[String]) -> String {
    if presented.is_empty() {
        return "no name at all".to_string();
    }
    let plain = |name: &String| {
        name.strip_prefix("DnsName(\"")
            .and_then(|rest| rest.strip_suffix("\")"))
            .or_else(|| {
                name.strip_prefix("IpAddress(")
                    .and_then(|rest| rest.strip_suffix(')'))
            })
            .unwrap_or(name.as_str())
            .to_string()
    };
    let mut list = presented
        .iter()
        .take(PRESENTED_NAMES_SHOWN)
        .map(plain)
        .collect::<Vec<_>>()
        .join(", ");
    if presented.len() > PRESENTED_NAMES_SHOWN {
        list.push_str(&format!(
            " and {} more",
            presented.len() - PRESENTED_NAMES_SHOWN
        ));
    }
    list
}

/// Reports a TLS failure: logged in full and raised in the window, once per
/// connection setup — every MQTT loop hits the same certificate on every
/// retry, and the window keeps it until a connection gets through or the
/// connections are set up anew (`global_app_handle::tls_failed`).
fn report_tls_failure(log_header: &str, failure: &TlsFailureCause, e: &ConnectionError) {
    let host = crate::config::server_host();
    if !crate::global_app_handle::tls_failed(
        host.clone(),
        failure.reason.clone(),
        failure.advice.to_string(),
    ) {
        return;
    }
    log::error!(
        "{} [CONN] status=tls_failed kind={} host={} reason=\"{}\" err={:?} hint=\"{}\"",
        log_header,
        failure.kind,
        host,
        failure.reason,
        e,
        failure.advice
    );
}

/// Applies the MQTT credentials to freshly built connection options — see
/// `resolved_credentials`. Shared by all three MQTT loops (app, reader card,
/// rack card) so authentication can never be enabled for one transport
/// and forgotten for another.
pub(crate) fn apply_mqtt_credentials(mqtt_options: &mut MqttOptions) {
    match resolved_credentials() {
        Some((username, password)) => {
            // The values themselves must never reach the log file.
            log::debug!("[CONN] mqtt credentials applied (username set)");
            mqtt_options.set_credentials(username, password);
        }
        None if crate::config::auth_enabled() => {
            log::warn!("[CONN] authentication is enabled but no credentials are set: connecting anonymously");
        }
        None => {}
    }
}

/// Last time the "authentication rejected" notification was raised: every
/// MQTT loop retries on its own schedule, and each retry is refused again —
/// one toast per minute is enough for the user to act on.
static AUTH_REJECTED_NOTIFIED: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

/// What to do about a refused application connection: the device of the
/// ident first, since a new installation has none, then the credentials.
fn app_refused_message(ident: &str, auth_enabled: bool) -> String {
    let credentials = if auth_enabled {
        "Ident is right: check the username and password in Settings."
    } else {
        "Channel requires authentication: enable it in Settings."
    };
    format!(
        "The server does not know this application (ident {ident}).\n\
         • New installation: create a 'Tacho Bridge App' device with this ident on the server.\n\
         • Device already exists: enter its ident in Settings.\n\
         • {credentials}"
    )
}

/// Surfaces a CONNACK that refused the credentials: an explicit log line and
/// a UI notification naming the cause, instead of the generic offline state.
/// Both once: the refused attempts repeat every few seconds, and each one
/// already logs its own WARN line.
fn report_auth_rejection(link: Link, log_header: &str, code: &str) {
    let enabled = crate::config::auth_enabled();
    let log_rejection = || {
        log::error!(
            "{} [CONN] status=auth_rejected code={} auth_enabled={}",
            log_header,
            code,
            enabled
        );
    };
    // The application connection is refused with the same code when its ident
    // has no device in the channel: the server does not say which it was.
    // A state of the connection, not a toast: it lasts until a connection.
    if link == Link::App {
        let ident = crate::config::app_ident();
        if crate::global_app_handle::app_refused(app_refused_message(&ident, enabled)) {
            log_rejection();
        }
        return;
    }
    let mut last = crate::lock(&AUTH_REJECTED_NOTIFIED);
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return;
    }
    *last = Some(std::time::Instant::now());
    log_rejection();
    let message = if enabled {
        "The server rejected the authentication: the credentials are not set or invalid. Check Settings → Server authentication."
    } else {
        "The server requires authentication. Enable it in Settings → Server authentication and enter the credentials."
    };
    crate::global_app_handle::emit_notification_event(
        "global-notification",
        crate::global_app_handle::NotificationPayload {
            notification_type: "auth_rejected".to_string(),
            message: message.to_string(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::CertificateError;

    /// A handshake failure the way it reaches the event loop: rustls' error
    /// inside the `io::Error` of tokio-rustls.
    fn handshake_error(error: rustls::Error) -> ConnectionError {
        ConnectionError::Tls(TlsError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            error,
        )))
    }

    fn certificate_error(error: CertificateError) -> ConnectionError {
        handshake_error(rustls::Error::InvalidCertificate(error))
    }

    #[test]
    fn name_mismatch_names_the_expected_host_and_the_certificate_names() {
        let e = certificate_error(CertificateError::NotValidForNameContext {
            expected: ServerName::try_from("ch1227228.flespi.gw")
                .expect("valid name")
                .to_owned(),
            presented: vec![
                "DnsName(\"localhost\")".to_string(),
                "DnsName(\"apibox.localhost\")".to_string(),
                "IpAddress(127.0.0.1)".to_string(),
            ],
        });
        let failure = tls_failure(&e).expect("a TLS failure");
        assert_eq!(failure.kind, "tls_certificate_name_mismatch");
        assert_eq!(
            failure.reason,
            "The server certificate is not issued for ch1227228.flespi.gw: it is issued for localhost, apibox.localhost, 127.0.0.1."
        );
        // Every retry after the first report is one short WARN line.
        assert_eq!(
            classify_connection_error(&e),
            ("tls_certificate_name_mismatch".to_string(), true)
        );
    }

    #[test]
    fn a_long_name_list_is_cut_short() {
        let names: Vec<String> = (0..8).map(|i| format!("DnsName(\"h{i}\")")).collect();
        assert_eq!(presented_names(&names), "h0, h1, h2, h3, h4 and 3 more");
        assert_eq!(presented_names(&[]), "no name at all");
    }

    #[test]
    fn expired_certificate_reports_its_end_date() {
        let e = certificate_error(CertificateError::ExpiredContext {
            time: UnixTime::since_unix_epoch(std::time::Duration::from_secs(1_800_000_000)),
            // 2026-12-01 00:00:00 UTC
            not_after: UnixTime::since_unix_epoch(std::time::Duration::from_secs(1_796_083_200)),
        });
        let failure = tls_failure(&e).expect("a TLS failure");
        assert_eq!(failure.kind, "tls_certificate_expired");
        assert_eq!(
            failure.reason,
            "The server certificate expired on 2026-12-01."
        );
    }

    #[test]
    fn untrusted_issuer_and_other_handshake_failures_are_tls_failures() {
        let untrusted =
            tls_failure_with(&certificate_error(CertificateError::UnknownIssuer), false)
                .expect("a TLS failure");
        assert_eq!(untrusted.kind, "tls_certificate_untrusted");

        let handshake = tls_failure(&ConnectionError::Tls(TlsError::TLS(
            rustls::Error::HandshakeNotComplete,
        )))
        .expect("a TLS failure");
        assert_eq!(handshake.kind, "tls_handshake_failed");
    }

    #[test]
    fn only_a_failed_handshake_advises_switching_tls_off() {
        let advice = |error: rustls::Error| {
            tls_failure_with(&handshake_error(error), false)
                .expect("a TLS failure")
                .advice
        };
        assert!(advice(rustls::Error::HandshakeNotComplete).contains("switch TLS off"));
        for certificate in [
            CertificateError::Expired,
            CertificateError::NotValidYet,
            CertificateError::NotValidForName,
            CertificateError::UnknownIssuer,
            CertificateError::Revoked,
            CertificateError::BadSignature,
        ] {
            let advice = advice(rustls::Error::InvalidCertificate(certificate));
            assert!(!advice.contains("TLS off"), "{advice}");
        }
    }

    #[test]
    fn an_unknown_issuer_without_system_roots_blames_this_computer() {
        let e = certificate_error(CertificateError::UnknownIssuer);
        let failure = tls_failure_with(&e, true).expect("a TLS failure");
        assert_eq!(failure.kind, "tls_no_root_certificates");
        assert_eq!(failure.advice, ADVICE_NO_ROOTS);
        // Any other certificate failure is still the server's.
        let expired = tls_failure_with(&certificate_error(CertificateError::Expired), true)
            .expect("a TLS failure");
        assert_eq!(expired.kind, "tls_certificate_expired");
    }

    #[test]
    fn network_failures_are_not_tls_failures() {
        let reset = ConnectionError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert!(tls_failure(&reset).is_none());
        let in_tls = ConnectionError::Tls(TlsError::Io(std::io::Error::from(
            std::io::ErrorKind::UnexpectedEof,
        )));
        assert!(tls_failure(&in_tls).is_none());
    }

    #[test]
    fn the_tls_transport_is_built_without_a_fallback() {
        assert!(matches!(tls_transport(), rumqttc::Transport::Tls(_)));
    }

    fn io_error(kind: std::io::ErrorKind) -> ConnectionError {
        ConnectionError::Io(std::io::Error::from(kind))
    }

    /// The same socket failure as rumqttc reports it from inside its MQTT state.
    fn state_io_error(kind: std::io::ErrorKind) -> ConnectionError {
        ConnectionError::MqttState(StateError::Io(std::io::Error::from(kind)))
    }

    /// The same socket failure met while reading a packet.
    fn read_io_error(kind: std::io::ErrorKind) -> ConnectionError {
        ConnectionError::MqttState(StateError::Deserialization(
            rumqttc::v5::mqttbytes::Error::Io(std::io::Error::from(kind)),
        ))
    }

    #[test]
    fn every_failure_kind_has_a_sentence_for_the_user() {
        use std::io::ErrorKind as K;
        let text = |e: &ConnectionError| failure_text(&classify_connection_error(e).0);
        assert!(text(&io_error(K::ConnectionRefused)).starts_with("Nothing accepts connections"));
        assert!(text(&io_error(K::TimedOut)).starts_with("The server did not answer in time"));
        assert_eq!(
            text(&state_io_error(K::ConnectionReset)),
            "The server closed the connection."
        );
        assert_eq!(
            text(&ConnectionError::MqttState(StateError::AwaitPingResp)),
            "The server stopped answering. The connection is being set up again."
        );
        assert!(failure_text("dns_lookup_failed").starts_with("The server name could not"));
        assert_eq!(
            failure_text("server_disconnect_SessionTakenOver"),
            "The server disconnected the application."
        );
        assert_eq!(
            failure_text("conn_refused_NotAuthorized"),
            "The server refused the sign-in."
        );
        assert_eq!(
            failure_text("tls_certificate_expired"),
            "The secure (TLS) connection to the server failed."
        );
        assert_eq!(
            failure_text("unhandled"),
            "The connection to the server failed."
        );
    }

    #[test]
    fn routine_socket_failures_are_expected_and_named_by_their_kind() {
        use std::io::ErrorKind as K;
        assert_eq!(
            classify_connection_error(&io_error(K::ConnectionReset)),
            ("io_ConnectionReset".to_string(), true)
        );
        for kind in [
            K::ConnectionAborted,
            K::ConnectionReset,
            K::ConnectionRefused,
            K::TimedOut,
            K::BrokenPipe,
            K::NotConnected,
            K::UnexpectedEof,
        ] {
            let (name, expected) = classify_connection_error(&io_error(kind));
            assert_eq!(name, format!("io_{kind:?}"));
            assert!(expected, "{kind:?}");
        }
        // wherever rumqttc met it
        assert_eq!(
            classify_connection_error(&state_io_error(K::BrokenPipe)),
            ("io_BrokenPipe".to_string(), true)
        );
        assert_eq!(
            classify_connection_error(&read_io_error(K::UnexpectedEof)),
            ("io_UnexpectedEof".to_string(), true)
        );
    }

    #[test]
    fn an_unusual_socket_failure_is_not_expected() {
        assert_eq!(
            classify_connection_error(&io_error(std::io::ErrorKind::PermissionDenied)),
            ("io_PermissionDenied".to_string(), false)
        );
    }

    #[test]
    fn a_failed_name_lookup_is_a_routine_dns_failure() {
        let dns = ("dns_lookup_failed".to_string(), true);
        let lookup = ConnectionError::Io(std::io::Error::other(
            "failed to lookup address information: Name or service not known",
        ));
        assert_eq!(classify_connection_error(&lookup), dns);
        // the message decides, not the kind
        let resolver = ConnectionError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "dns error: no record found",
        ));
        assert_eq!(classify_connection_error(&resolver), dns);
        let in_state = ConnectionError::MqttState(StateError::Io(std::io::Error::other(
            "failed to lookup address information",
        )));
        assert_eq!(classify_connection_error(&in_state), dns);
    }

    #[test]
    fn mqtt_state_failures_are_expected_under_their_own_kind() {
        assert_eq!(
            classify_connection_error(&ConnectionError::MqttState(StateError::AwaitPingResp)),
            ("await_ping_resp".to_string(), true)
        );
        assert_eq!(
            classify_connection_error(&ConnectionError::MqttState(StateError::ConnectionAborted)),
            ("connection_aborted".to_string(), true)
        );
    }

    #[test]
    fn a_refusing_connack_is_classified_by_its_code() {
        use rumqttc::v5::mqttbytes::v5::ConnectReturnCode;
        assert_eq!(
            classify_connection_error(&ConnectionError::ConnectionRefused(
                ConnectReturnCode::NotAuthorized
            )),
            ("conn_refused_NotAuthorized".to_string(), true)
        );
        assert_eq!(
            classify_connection_error(&ConnectionError::ConnectionRefused(
                ConnectReturnCode::Banned
            )),
            ("conn_refused_Banned".to_string(), true)
        );
    }

    #[test]
    fn only_a_connack_about_the_sign_in_is_a_refusal() {
        use rumqttc::v5::mqttbytes::v5::ConnectReturnCode;
        use std::io::ErrorKind as K;
        assert!(is_refusal(&ConnectionError::ConnectionRefused(
            ConnectReturnCode::NotAuthorized
        )));
        assert!(is_refusal(&ConnectionError::ConnectionRefused(
            ConnectReturnCode::BadUserNamePassword
        )));
        // another refusing code, and failures of the link itself
        assert!(!is_refusal(&ConnectionError::ConnectionRefused(
            ConnectReturnCode::Banned
        )));
        assert!(!is_refusal(&io_error(K::ConnectionRefused)));
        assert!(!is_refusal(&ConnectionError::MqttState(
            StateError::ConnectionAborted
        )));
    }

    #[test]
    fn a_connection_dropped_by_the_peer_reads_as_closed_by_server() {
        use std::io::ErrorKind as K;
        for kind in [
            K::ConnectionAborted,
            K::ConnectionReset,
            K::UnexpectedEof,
            K::BrokenPipe,
        ] {
            assert!(is_closed_by_server(&io_error(kind)), "{kind:?}");
            assert!(is_closed_by_server(&state_io_error(kind)), "{kind:?}");
            assert!(is_closed_by_server(&read_io_error(kind)), "{kind:?}");
        }
        assert!(is_closed_by_server(&ConnectionError::MqttState(
            StateError::ConnectionAborted
        )));
    }

    #[test]
    fn an_unreachable_server_is_not_closed_by_server() {
        use rumqttc::v5::mqttbytes::v5::ConnectReturnCode;
        use std::io::ErrorKind as K;
        for kind in [K::ConnectionRefused, K::TimedOut, K::NotConnected] {
            assert!(!is_closed_by_server(&io_error(kind)), "{kind:?}");
            assert!(!is_closed_by_server(&state_io_error(kind)), "{kind:?}");
            assert!(!is_closed_by_server(&read_io_error(kind)), "{kind:?}");
        }
        assert!(!is_closed_by_server(&ConnectionError::MqttState(
            StateError::AwaitPingResp
        )));
        // an answer from the server, even a refusing one, is not a closed connection
        assert!(!is_closed_by_server(&ConnectionError::ConnectionRefused(
            ConnectReturnCode::NotAuthorized
        )));
    }

    #[test]
    fn a_refused_application_is_told_its_ident_and_what_to_check() {
        let with_auth = app_refused_message("TBA0000000000001", true);
        assert!(
            with_auth
                .starts_with("The server does not know this application (ident TBA0000000000001)."),
            "{with_auth}"
        );
        assert!(with_auth.contains("check the username and password in Settings"));
        assert!(!with_auth.contains("enable it in Settings"));
        // one line for the cause, one per thing to check
        assert_eq!(with_auth.lines().count(), 4);

        let anonymous = app_refused_message("TBA0000000000001", false);
        assert!(anonymous.contains("Channel requires authentication: enable it in Settings."));
        assert!(!anonymous.contains("username"));
        assert_eq!(anonymous.lines().count(), 4);
    }

    #[test]
    fn certificate_names_of_an_unknown_form_are_listed_as_they_are() {
        let names = vec![
            "DnsName(\"a.example\")".to_string(),
            "IpAddress(192.0.2.1)".to_string(),
            "something else".to_string(),
        ];
        assert_eq!(
            presented_names(&names),
            "a.example, 192.0.2.1, something else"
        );
    }

    #[test]
    fn every_certificate_failure_has_its_own_kind() {
        let kind = |error: CertificateError| {
            tls_failure_with(&certificate_error(error), false)
                .expect("a TLS failure")
                .kind
        };
        assert_eq!(kind(CertificateError::Expired), "tls_certificate_expired");
        assert_eq!(
            kind(CertificateError::NotValidYet),
            "tls_certificate_not_yet_valid"
        );
        assert_eq!(
            kind(CertificateError::NotValidForName),
            "tls_certificate_name_mismatch"
        );
        assert_eq!(kind(CertificateError::Revoked), "tls_certificate_revoked");
        assert_eq!(
            kind(CertificateError::BadSignature),
            "tls_certificate_invalid"
        );
    }
}
