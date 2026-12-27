//! A one-off test of a server address, run from the settings dialog before
//! the address is saved.
//!
//! A wrong address, a closed port and a TLS switch that does not match the
//! port all end the same way for a connection: it does not come up. The test
//! takes the way apart — name, port, TLS — and says which step fails.
//!
//! It stops short of the MQTT sign-in on purpose: the client id is the
//! identity of the application, and a second connection under it would take
//! the session of the running one over. Whether the server knows this
//! application is told by the connection itself, once the address is saved.

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rumqttc::tokio_rustls::rustls;
use serde::Serialize;

use super::client::{describe_tls_error, tls_client_config, ADVICE_HANDSHAKE};

/// How long one address may take to accept the connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server may stay silent during the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(6);
/// Addresses of a name tried before giving up.
const ADDRESSES_TRIED: usize = 3;

const ADVICE_NAME: &str = "Check the server address and the internet connection of this computer.";
const ADVICE_REFUSED: &str =
    "Check the port in the server address, and that the server is running.";
const ADVICE_SILENT: &str = "Check the server address, and that no firewall blocks the port.";
const ADVICE_TLS_ON: &str = "Switch TLS on.";

/// One step of the test.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ProbeStep {
    /// `address`, `name`, `port` or `tls`.
    pub name: &'static str,
    pub ok: bool,
    /// What the step found, as a sentence for the user.
    pub text: String,
}

/// The outcome of the test: its steps in order, the last one the failed one.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub ok: bool,
    pub steps: Vec<ProbeStep>,
    /// What to do about the failed step.
    pub advice: Option<String>,
    /// The TLS switch the port seems to need, when it is not the tested one.
    pub suggest_tls: Option<bool>,
}

impl ProbeReport {
    fn new() -> Self {
        Self {
            ok: true,
            steps: Vec::new(),
            advice: None,
            suggest_tls: None,
        }
    }

    fn pass(&mut self, name: &'static str, text: String) {
        self.steps.push(ProbeStep {
            name,
            ok: true,
            text,
        });
    }

    fn fail(mut self, name: &'static str, text: String, advice: &str) -> Self {
        self.steps.push(ProbeStep {
            name,
            ok: false,
            text,
        });
        self.ok = false;
        self.advice = Some(advice.to_string());
        self
    }
}

/// How a TLS handshake over an open connection ended.
enum Handshake {
    Done,
    /// TLS itself refused: a certificate, a protocol error, an alert.
    Refused(rustls::Error),
    /// The connection gave no handshake: closed, reset or silent.
    Broken,
}

fn handshake(stream: &mut TcpStream, host: &str, config: Arc<rustls::ClientConfig>) -> Handshake {
    let Ok(name) = rustls::pki_types::ServerName::try_from(host.to_string()) else {
        return Handshake::Broken;
    };
    let mut connection = match rustls::ClientConnection::new(config, name) {
        Ok(connection) => connection,
        Err(e) => return Handshake::Refused(e),
    };
    while connection.is_handshaking() {
        if let Err(e) = connection.complete_io(stream) {
            let refused = e
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .cloned();
            return match refused {
                Some(tls) => Handshake::Refused(tls),
                None => Handshake::Broken,
            };
        }
    }
    Handshake::Done
}

/// Whether a refused handshake still came from a TLS server: it sent its
/// certificate or a TLS alert. Anything else is a port answering in another
/// protocol.
fn refused_by_tls_server(error: &rustls::Error) -> bool {
    matches!(
        error,
        rustls::Error::InvalidCertificate(_)
            | rustls::Error::AlertReceived(_)
            | rustls::Error::PeerIncompatible(_)
            | rustls::Error::NoCertificatesPresented
    )
}

fn connect(addresses: &[SocketAddr]) -> Result<TcpStream, std::io::Error> {
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address");
    for address in addresses.iter().take(ADDRESSES_TRIED) {
        match TcpStream::connect_timeout(address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
                stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
                return Ok(stream);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Tests the address `host_port` with TLS on or off. Blocking: network I/O
/// with timeouts, up to about half a minute for a server that never answers.
pub fn probe_server(host_port: &str, tls: bool) -> ProbeReport {
    probe_with(host_port, tls, tls_client_config())
}

fn probe_with(host_port: &str, tls: bool, config: Arc<rustls::ClientConfig>) -> ProbeReport {
    let mut report = ProbeReport::new();

    let (host, port) = match crate::config::split_host_to_parts(host_port) {
        Ok(parts) => parts,
        Err(e) => {
            return report.fail(
                "address",
                format!("{e}."),
                "Enter the address as host:port, e.g. mqtt.flespi.io:8883.",
            )
        }
    };

    let addresses: Vec<SocketAddr> = match (host.as_str(), port).to_socket_addrs() {
        Ok(found) => found.collect(),
        Err(_) => Vec::new(),
    };
    let Some(first) = addresses.first() else {
        return report.fail(
            "name",
            format!("The name {host} could not be resolved."),
            ADVICE_NAME,
        );
    };
    // An address typed as numbers has no name to look up.
    if host.parse::<IpAddr>().is_err() {
        let more = match addresses.len() - 1 {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        report.pass("name", format!("{host} is {}{more}.", first.ip()));
    }

    let mut stream = match connect(&addresses) {
        Ok(stream) => stream,
        Err(e) => {
            return match e.kind() {
                std::io::ErrorKind::ConnectionRefused => report.fail(
                    "port",
                    format!("Nothing accepts connections on port {port} of {host}."),
                    ADVICE_REFUSED,
                ),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => report.fail(
                    "port",
                    format!(
                        "No answer from {host}:{port} within {} seconds.",
                        CONNECT_TIMEOUT.as_secs()
                    ),
                    ADVICE_SILENT,
                ),
                _ => report.fail(
                    "port",
                    format!("Cannot connect to {host}:{port}: {e}."),
                    ADVICE_SILENT,
                ),
            }
        }
    };
    report.pass("port", format!("Port {port} accepts connections."));

    let outcome = handshake(&mut stream, &host, config);
    if tls {
        match outcome {
            Handshake::Done => {
                report.pass(
                    "tls",
                    "TLS works and the server certificate is trusted.".to_string(),
                );
                report
            }
            Handshake::Refused(error) if refused_by_tls_server(&error) => {
                let (reason, advice) = describe_tls_error(&error);
                report.fail("tls", reason, advice)
            }
            Handshake::Refused(_) | Handshake::Broken => {
                let mut report = report.fail(
                    "tls",
                    "This port does not answer as a TLS port.".to_string(),
                    ADVICE_HANDSHAKE,
                );
                report.suggest_tls = Some(false);
                report
            }
        }
    } else {
        // The same handshake tells a TLS port from a plain one: only a TLS
        // server answers it, with its certificate or with an alert.
        let speaks_tls = match &outcome {
            Handshake::Done => true,
            Handshake::Refused(error) => refused_by_tls_server(error),
            Handshake::Broken => false,
        };
        if speaks_tls {
            let mut report = report.fail(
                "tls",
                "This port expects TLS, but TLS is switched off.".to_string(),
                ADVICE_TLS_ON,
            );
            report.suggest_tls = Some(true);
            report
        } else {
            report.pass("tls", "The port answers without TLS, as set.".to_string());
            report
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    fn config() -> Arc<rustls::ClientConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("default TLS versions")
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
        )
    }

    /// A local port that answers every connection with `reply` and closes.
    fn plain_server(reply: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.write_all(reply);
            }
        });
        address.to_string()
    }

    fn names(report: &ProbeReport) -> Vec<(&'static str, bool)> {
        report
            .steps
            .iter()
            .map(|step| (step.name, step.ok))
            .collect()
    }

    #[test]
    fn a_malformed_address_fails_before_anything_is_sent() {
        let report = probe_with("mqtt.flespi.io", false, config());
        assert!(!report.ok);
        assert_eq!(names(&report), [("address", false)]);
        assert!(report.advice.unwrap().contains("host:port"));
    }

    #[test]
    fn a_closed_port_is_named_as_such() {
        // Bound and dropped: the port is free, nothing listens on it.
        let address = {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            listener.local_addr().expect("address").to_string()
        };
        let report = probe_with(&address, true, config());
        assert!(!report.ok);
        assert_eq!(names(&report), [("port", false)]);
        assert!(report.steps[0]
            .text
            .starts_with("Nothing accepts connections on port"));
        assert_eq!(report.advice.as_deref(), Some(ADVICE_REFUSED));
        assert_eq!(report.suggest_tls, None);
    }

    #[test]
    fn a_plain_port_passes_with_tls_off() {
        let address = plain_server(b"");
        let report = probe_with(&address, false, config());
        assert!(report.ok, "{report:?}");
        assert_eq!(names(&report), [("port", true), ("tls", true)]);
        assert_eq!(report.advice, None);
        assert_eq!(report.suggest_tls, None);
    }

    #[test]
    fn a_plain_port_tested_with_tls_suggests_switching_it_off() {
        // closes at once, or answers in another protocol: neither is TLS
        for reply in [&b""[..], &b"\x20\x02\x00\x00"[..]] {
            let address = plain_server(reply);
            let report = probe_with(&address, true, config());
            assert!(!report.ok);
            assert_eq!(names(&report), [("port", true), ("tls", false)]);
            assert_eq!(
                report.steps[1].text,
                "This port does not answer as a TLS port."
            );
            assert_eq!(report.advice.as_deref(), Some(ADVICE_HANDSHAKE));
            assert_eq!(report.suggest_tls, Some(false));
        }
    }

    #[test]
    fn a_tls_alert_marks_a_tls_port() {
        // A fatal handshake_failure alert, as a TLS server sends it.
        let address = plain_server(b"\x15\x03\x03\x00\x02\x02\x28");
        let report = probe_with(&address, false, config());
        assert!(!report.ok, "{report:?}");
        assert_eq!(names(&report), [("port", true), ("tls", false)]);
        assert_eq!(
            report.steps[1].text,
            "This port expects TLS, but TLS is switched off."
        );
        assert_eq!(report.suggest_tls, Some(true));
    }

    #[test]
    fn only_a_certificate_or_an_alert_proves_a_tls_server() {
        assert!(refused_by_tls_server(&rustls::Error::InvalidCertificate(
            rustls::CertificateError::Expired
        )));
        assert!(refused_by_tls_server(&rustls::Error::AlertReceived(
            rustls::AlertDescription::HandshakeFailure
        )));
        assert!(!refused_by_tls_server(&rustls::Error::InvalidMessage(
            rustls::InvalidMessage::InvalidContentType
        )));
    }
}
