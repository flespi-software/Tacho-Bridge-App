//! What the station knows about a newer version, for the server.
//!
//! The window application updates itself (`updater`) and tells the user. A
//! headless station has nobody to tell and no updater: it would run the
//! version it was started with for years, and nothing would say so. Both
//! now put the newer version they know of into the settings report
//! (`update`), so the server sees which stations are behind.
//!
//! A headless run finds the version out by itself: it reads the release
//! manifest of its channel now and then. It only reads it: replacing the
//! program under a running service is the job of whoever installed it (the
//! package manager, the script that placed the AppImage).

use std::sync::Mutex;
use std::time::Duration;

/// Log tag, the same as the updater's.
const TAG: &str = "[UPDATER]";

/// The stable channel: GitHub keeps it at the newest non-prerelease release.
/// The same address as the updater endpoint in tauri.conf.json.
const STABLE_MANIFEST_URL: &str =
    "https://github.com/flespi-software/Tacho-Bridge-App/releases/latest/download/latest.json";
/// The pre-release channel, the same rolling manifest the updater reads.
const BETA_MANIFEST_URL: &str =
    "https://github.com/flespi-software/Tacho-Bridge-App/releases/download/updater-beta/latest.json";

/// First check after the start: the connections come first.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(2 * 60);
/// Between two checks. A headless station cannot act on the answer itself,
/// so there is no hurry.
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// Bound of one manifest request, connection setup included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The manifest is a few kilobytes: anything larger is not one.
const MANIFEST_MAX_BYTES: usize = 256 * 1024;

/// The newer version this station knows of, `None` when it knows of none.
static AVAILABLE: Mutex<Option<String>> = Mutex::new(None);

/// Records the newer version found (`Some`) or that there is none (`None`).
pub fn set_available(version: Option<String>) {
    *crate::lock(&AVAILABLE) = version;
}

/// The newer version this station knows of.
pub fn available() -> Option<String> {
    crate::lock(&AVAILABLE).clone()
}

/// The `update` key of the settings report.
pub fn report_json() -> serde_json::Value {
    let headless = crate::global_app_handle::is_headless();
    serde_json::json!({
        "available": available(),
        "channel": if crate::config::beta_updates() { "beta" } else { "stable" },
        // Whether this run can install it by itself, and whether it does so
        // unattended.
        "self_update": !headless,
        "auto_install": !headless && crate::config::auto_install_updates(),
    })
}

/// Whether `candidate` is a newer version than `current`. Anything that is
/// not a version is not newer.
fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |text: &str| semver::Version::parse(text.trim().trim_start_matches('v')).ok();
    match (parse(candidate), parse(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// The version a release manifest (`latest.json`) announces.
fn manifest_version(manifest: &[u8]) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_slice(manifest).map_err(|e| format!("manifest is not JSON: {e}"))?;
    json.get("version")
        .and_then(|version| version.as_str())
        .map(|version| version.trim().trim_start_matches('v').to_string())
        .filter(|version| !version.is_empty())
        .ok_or_else(|| "manifest has no version".to_string())
}

/// The HTTP client of the manifest request. TLS as for the server
/// connections: the same settings, the system root certificates.
fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_preconfigured_tls((*crate::mqtt::tls_client_config()).clone())
        .timeout(REQUEST_TIMEOUT)
        .user_agent("tacho-bridge-application")
        .build()
        .map_err(|e| format!("cannot set up the request: {e}"))
}

/// Reads the manifest of a channel and returns the version it announces.
async fn fetch_manifest_version(url: &str) -> Result<String, String> {
    let client = http_client()?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("the server answered {}", response.status()));
    }
    let body = response
        .bytes()
        .await
        .map_err(|e| format!("reading the answer failed: {e}"))?;
    if body.len() > MANIFEST_MAX_BYTES {
        return Err(format!("the answer is too large ({} bytes)", body.len()));
    }
    manifest_version(&body)
}

/// One check of the saved channel: records and logs what it found.
async fn check_once() {
    let beta = crate::config::beta_updates();
    let url = if beta {
        BETA_MANIFEST_URL
    } else {
        STABLE_MANIFEST_URL
    };
    let channel = if beta { "beta" } else { "stable" };
    let current = env!("CARGO_PKG_VERSION");
    match fetch_manifest_version(url).await {
        Ok(version) if is_newer(&version, current) => {
            // Said once per version at this level: the check repeats for as
            // long as the process runs.
            if available().as_deref() == Some(version.as_str()) {
                log::debug!(
                    "{TAG} phase=check status=update_available channel={channel} current={current} available={version}"
                );
            } else {
                log::warn!(
                    "{TAG} phase=check status=update_available channel={channel} current={current} available={version} hint=\"a headless run does not update itself: replace the program and restart it\""
                );
            }
            set_available(Some(version));
        }
        Ok(version) => {
            log::info!(
                "{TAG} phase=check status=up_to_date channel={channel} current={current} latest={version}"
            );
            set_available(None);
        }
        // What was known before stays: a failed request says nothing new.
        Err(e) => log::warn!("{TAG} phase=check status=failed channel={channel} err={e}"),
    }
}

/// The check loop of a headless run, for the life of the process.
pub async fn headless_check_loop() {
    tokio::time::sleep(FIRST_CHECK_DELAY).await;
    loop {
        if crate::shutdown::is_exiting() {
            return;
        }
        check_once().await;
        tokio::time::sleep(CHECK_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_is_newer() {
        assert!(is_newer("0.8.6", "0.8.5"));
        assert!(is_newer("0.9.0", "0.8.12"));
        assert!(is_newer("v0.8.6", "0.8.5"));
        assert!(!is_newer("0.8.5", "0.8.5"));
        assert!(!is_newer("0.8.4", "0.8.5"));
    }

    #[test]
    fn pre_releases_are_ordered_by_their_number_and_precede_the_release() {
        assert!(is_newer("0.8.5-beta.10", "0.8.5-beta.9"));
        assert!(is_newer("0.8.5", "0.8.5-beta.9"));
        assert!(!is_newer("0.8.5-beta.9", "0.8.5"));
        assert!(is_newer("0.8.6-beta.1", "0.8.5"));
    }

    #[test]
    fn what_is_not_a_version_is_never_newer() {
        assert!(!is_newer("latest", "0.8.5"));
        assert!(!is_newer("", "0.8.5"));
        assert!(!is_newer("0.8.6", "unknown"));
    }

    #[test]
    fn the_version_is_read_from_the_release_manifest() {
        let manifest =
            br#"{"version":"0.8.6","notes":"","pub_date":"2026-12-01T00:00:00Z","platforms":{}}"#;
        assert_eq!(manifest_version(manifest).as_deref(), Ok("0.8.6"));
        assert_eq!(
            manifest_version(br#"{"version":"v0.8.6-beta.2"}"#).as_deref(),
            Ok("0.8.6-beta.2")
        );
    }

    #[test]
    fn a_broken_manifest_is_an_error_not_a_version() {
        assert!(manifest_version(b"<html>Not Found</html>").is_err());
        assert!(manifest_version(br#"{"platforms":{}}"#).is_err());
        assert!(manifest_version(br#"{"version":""}"#).is_err());
        assert!(manifest_version(br#"{"version":7}"#).is_err());
    }

    #[test]
    fn the_request_client_takes_the_tls_settings_of_the_connections() {
        // The settings are handed over as an opaque value and checked when
        // the client is built: a mismatch of the TLS library would show here.
        http_client().expect("client built");
    }

    #[test]
    fn the_report_names_the_channel_and_what_is_known() {
        let report = report_json();
        assert!(report["channel"] == "stable" || report["channel"] == "beta");
        assert!(report["available"].is_null() || report["available"].is_string());
        assert!(report["self_update"].is_boolean());
        assert!(report["auto_install"].is_boolean());
    }

    /// Reads the real manifests. Network: run by hand with
    /// `cargo test --lib update_state -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_release_manifests_are_readable() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        for url in [STABLE_MANIFEST_URL, BETA_MANIFEST_URL] {
            let version = runtime
                .block_on(fetch_manifest_version(url))
                .unwrap_or_else(|e| panic!("{url}: {e}"));
            println!("{url} -> {version}");
            assert!(semver::Version::parse(&version).is_ok(), "{version}");
        }
    }
}
