//! Self-update via `tauri-plugin-updater`.
//!
//! Flow: `check_for_updates` runs once at startup (and again on demand via the
//! `check_updates_now` command or a channel switch), asks the channel's
//! manifest endpoint and, when a newer signed build exists, stores it and
//! notifies the frontend. The user clicks "Install" → the frontend invokes
//! `install_update` → download, signature check, install, restart.

use tauri::AppHandle;
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::Mutex;

use crate::global_app_handle::{emit_notification_event, NotificationPayload};

/// The update found by the last check, waiting for the user to accept it,
/// together with the channel it was found on.
static PENDING_UPDATE: Mutex<Option<PendingUpdate>> = Mutex::const_new(None);

/// A parked update plus the bookkeeping the auto-install loop needs.
struct PendingUpdate {
    update: tauri_plugin_updater::Update,
    /// Channel this update came from. A parked pre-release must never be
    /// installed after the user switches back to stable, so a channel mismatch
    /// discards it instead of installing it.
    beta: bool,
    /// Consecutive failed install attempts, used to back off and eventually
    /// give up on a permanently broken artifact (bad signature, truncated
    /// asset) instead of re-downloading it every tick forever.
    failed_attempts: u32,
    /// Monotonic time of the last failed attempt; the next retry waits for the
    /// backoff derived from `failed_attempts`.
    last_failure: Option<std::time::Instant>,
    /// Set when the unattended install gave up on this version: it stays
    /// parked (the user can still install it from the notification), but the
    /// loop leaves it alone for `GIVE_UP_PAUSE`.
    gave_up_at: Option<std::time::Instant>,
    /// Whether the "installing, the app will restart" banner was shown.
    install_announced: bool,
}

/// After this many consecutive failures the unattended install gives up on the
/// version for `GIVE_UP_PAUSE` — a permanently broken artifact (bad signature,
/// truncated asset) is then not re-downloaded around the clock.
const MAX_INSTALL_ATTEMPTS: u32 = 5;

/// How long a version the loop gave up on is left alone.
const GIVE_UP_PAUSE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Why an install did not happen.
enum InstallError {
    /// A card authentication is in progress; nothing failed, try later.
    Postponed(String),
    Failed(String),
    /// Nothing installable is parked any more (dropped after a channel
    /// change or an up-to-date check): a retry cannot succeed.
    Withdrawn(String),
}

/// An install the user asked for that did not happen, as the frontend gets
/// it: `kind` tells whether the update toast is worth showing again.
#[derive(serde::Serialize)]
pub struct InstallRefusal {
    /// "postponed" | "failed" | "withdrawn"
    kind: &'static str,
    message: String,
}

impl From<InstallError> for InstallRefusal {
    fn from(e: InstallError) -> Self {
        let (kind, message) = match e {
            InstallError::Postponed(message) => ("postponed", message),
            InstallError::Failed(message) => ("failed", message),
            InstallError::Withdrawn(message) => ("withdrawn", message),
        };
        Self { kind, message }
    }
}

/// The update channel saved in the settings: `true` for pre-releases.
fn saved_beta() -> bool {
    crate::config::beta_updates()
}

/// Backoff before retrying a failed install: 10 min, 20, 40, 80 …
fn install_retry_backoff(failed_attempts: u32) -> std::time::Duration {
    let minutes = 10u64 << failed_attempts.min(3);
    std::time::Duration::from_secs(minutes * 60)
}

/// Set while a download+install is in flight, so only one can run at a time.
///
/// Two callers can reach `install_update` concurrently: the unattended loop and
/// the user clicking "Install" on the notification. Without this guard the
/// second one finds an empty `PENDING_UPDATE` (the first `take()`s it) and
/// reports a spurious "no pending update" error, and a failure of the first
/// would then restore an update the second already gave up on. Guarding is also
/// what makes the restore-on-failure below safe to reason about: at most one
/// task ever owns the taken update.
static INSTALL_IN_PROGRESS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Clears `INSTALL_IN_PROGRESS` on every exit path, including a panic or the
/// task being aborted mid-install (the auto-update loop can be torn down at
/// shutdown). A plain assignment at the end of `install_update` would leak the
/// flag on those paths and block every later install attempt until a restart.
struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALL_IN_PROGRESS.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Log tag prefix, mirrors the `[RACK]`/`[CONN]` style used elsewhere.
const TAG: &str = "[UPDATER]";

/// Manifest for the pre-release channel: a rolling release the CI updates on
/// every build (stable or pre-release). The default endpoint in tauri.conf.json
/// (`releases/latest/download/latest.json`) is the stable channel — GitHub
/// keeps it pointed at the newest non-prerelease release.
const BETA_MANIFEST_URL: &str =
    "https://github.com/flespi-software/Tacho-Bridge-App/releases/download/updater-beta/latest.json";

/// Outcome of a manifest check, consumed by the settings dialog.
#[derive(Clone, serde::Serialize)]
pub struct CheckResult {
    /// "update_available" | "up_to_date" | "available_after_save" (found on
    /// the channel selected in the dialog but not saved yet: nothing is parked)
    pub status: &'static str,
    /// The available version, or the running one when already up to date.
    pub version: String,
}

/// Runs one check against the channel endpoint. On an available update the
/// frontend is notified (`update` notification with the Install action) and
/// the update is parked in `PENDING_UPDATE` for `install_update`.
/// `beta_override` lets the settings dialog check the channel currently
/// selected on screen, even before it has been saved; `None` uses the
/// persisted setting. A check of an unsaved channel only reports what it
/// found: it parks, announces and drops nothing, because an install follows
/// the saved channel (a toast it could not honor would fail on every click).
async fn perform_check(
    app: &AppHandle,
    beta_override: Option<bool>,
) -> Result<CheckResult, String> {
    let saved = saved_beta();
    let beta = beta_override.unwrap_or(saved);
    let preview = beta != saved;

    let updater = if beta {
        let url = BETA_MANIFEST_URL
            .parse()
            .map_err(|e| format!("bad beta manifest url: {e}"))?;
        app.updater_builder()
            .endpoints(vec![url])
            .map_err(|e| e.to_string())?
            .timeout(CHECK_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?
    } else {
        app.updater_builder()
            .timeout(CHECK_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?
    };

    log::info!(
        "{TAG} phase=check status=start channel={}{}",
        if beta { "beta" } else { "stable" },
        if preview { " unsaved_channel=true" } else { "" }
    );

    // The request timeout covers a stalled transfer; this outer bound also
    // covers DNS/TLS setup hanging on a half-open link after sleep, which
    // would otherwise park the auto-update loop for the life of the process.
    let checked = match tokio::time::timeout(CHECK_TIMEOUT * 2, updater.check()).await {
        Ok(result) => result,
        Err(_) => {
            log::warn!("{TAG} phase=check status=failed err=timeout");
            return Err("update check timed out".to_string());
        }
    };
    match checked {
        Ok(Some(update)) => {
            let version = update.version.clone();
            log::info!(
                "{TAG} phase=check status=update_available current={} available={}",
                env!("CARGO_PKG_VERSION"),
                version
            );
            if preview {
                return Ok(CheckResult {
                    status: "available_after_save",
                    version,
                });
            }
            let already_announced = {
                let mut guard = PENDING_UPDATE.lock().await;
                // The same version found again keeps its install history: a
                // re-check must not reset the backoff or the give-up.
                let same = guard
                    .as_ref()
                    .filter(|pending| pending.update.version == version && pending.beta == beta);
                let already_announced = same.is_some();
                let (failed_attempts, last_failure, gave_up_at, install_announced) = same
                    .map(|p| {
                        (
                            p.failed_attempts,
                            p.last_failure,
                            p.gave_up_at,
                            p.install_announced,
                        )
                    })
                    .unwrap_or_default();
                *guard = Some(PendingUpdate {
                    update,
                    beta,
                    failed_attempts,
                    last_failure,
                    gave_up_at,
                    install_announced,
                });
                already_announced
            };
            crate::update_state::set_available(Some(version.clone()));
            // The toast is sticky with its own Install button: announcing the
            // same version again on every hourly or manual check would stack
            // duplicates on screen.
            if !already_announced {
                announce_update(&version);
            }
            Ok(CheckResult {
                status: "update_available",
                version,
            })
        }
        Ok(None) => {
            log::info!(
                "{TAG} phase=check status=up_to_date current={}",
                env!("CARGO_PKG_VERSION")
            );
            // The channel we just asked has nothing newer than what is running,
            // so anything still parked is stale — typically a pre-release
            // parked while beta was on, which must not be installed now that
            // the check answers for stable. Leaving it would let the auto-loop
            // install a build the user opted out of. Not after a check of an
            // unsaved channel: it says nothing about the saved one.
            if !preview {
                crate::update_state::set_available(None);
                if let Some(stale) = PENDING_UPDATE.lock().await.take() {
                    log::info!(
                        "{TAG} phase=check status=dropped_stale_pending version={} parked_channel={}",
                        stale.update.version,
                        if stale.beta { "beta" } else { "stable" }
                    );
                    withdraw_update();
                }
            }
            Ok(CheckResult {
                status: "up_to_date",
                version: env!("CARGO_PKG_VERSION").to_string(),
            })
        }
        Err(e) => {
            // Expected until the first release of the channel ships a manifest.
            log::warn!("{TAG} phase=check status=failed err={e}");
            Err(e.to_string())
        }
    }
}

/// Startup / background variant: outcome only matters via logs and the
/// frontend notification, errors are swallowed.
pub async fn check_for_updates(app: AppHandle) {
    let _ = perform_check(&app, None).await;
}

/// How often the auto-install loop wakes up to look at its state. Cheap: no
/// network unless a check is due, so the loop reacts to the settings toggle
/// and to card activity going quiet within minutes.
const AUTO_TICK: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Minimal spacing between two network checks of the manifest endpoint.
/// Releases ship at most a few times a day — polling GitHub more often than
/// hourly buys nothing and just burns traffic.
const AUTO_CHECK_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The card link must be this quiet before an unattended install may restart
/// the app.
const AUTO_INSTALL_QUIET_SECS: u64 = crate::mqtt::CARD_QUIET_SECS;

/// Bound of one manifest request; a check runs at most twice this long.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Bound of the whole artifact download. A stalled one would otherwise keep
/// `INSTALL_IN_PROGRESS` set and block every later install for good.
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Update loop, spawned once at startup and running for the whole app
/// lifetime. Re-checks the channel manifest at most once an hour whatever the
/// `auto_install_updates` setting says: with it off, that check is what still
/// announces a release published while the app runs for weeks. With it on,
/// the loop also installs a found update (parked in `PENDING_UPDATE` by the
/// shared check path) as soon as the card link has been quiet for
/// `AUTO_INSTALL_QUIET_SECS` — an
/// install restarts the app, and a restart mid-authentication would break the
/// VU's session. While cards stay busy the install is re-attempted every tick.
pub async fn auto_update_loop(app: AppHandle) {
    // The startup check in lib.rs has just run; start the hourly clock now.
    let mut last_network_check = std::time::Instant::now();
    loop {
        tokio::time::sleep(AUTO_TICK).await;

        let enabled = crate::config::auto_install_updates();

        // Look for a new version when the hourly budget allows. With
        // auto-install on, not while an installable update is waiting: it is
        // about to be installed. With it off, a parked update stops nothing:
        // a newer release is announced in its place, while the same version
        // found again is not announced twice (see `perform_check`).
        let nothing_installable = PENDING_UPDATE
            .lock()
            .await
            .as_ref()
            .is_none_or(|pending| pending.gave_up_at.is_some());
        if (nothing_installable || !enabled)
            && last_network_check.elapsed() >= AUTO_CHECK_MIN_INTERVAL
        {
            last_network_check = std::time::Instant::now();
            let _ = perform_check(&app, None).await;
        }

        if !enabled {
            continue;
        }

        // Install the parked update once the card link is quiet. Skip the tick
        // while an install is already running — the user may have clicked
        // "Install" on the notification — so we never start a second download
        // of the same update alongside it.
        if INSTALL_IN_PROGRESS.load(std::sync::atomic::Ordering::SeqCst) {
            continue;
        }
        // The channel the user is on right now. A parked update from the other
        // channel is discarded rather than installed: flipping beta off must
        // not leave a pre-release queued for unattended install.
        let beta_now = saved_beta();
        let (version, prior_attempts, announce) = {
            let mut guard = PENDING_UPDATE.lock().await;
            let Some(pending) = guard.as_mut() else {
                continue;
            };
            if let Some(gave_up_at) = pending.gave_up_at {
                if gave_up_at.elapsed() < GIVE_UP_PAUSE {
                    continue;
                }
                pending.gave_up_at = None;
                pending.failed_attempts = 0;
                pending.last_failure = None;
            }
            if pending.beta != beta_now {
                log::info!(
                    "{TAG} phase=auto_install status=dropped version={} reason=channel_changed parked_channel={} current_channel={}",
                    pending.update.version,
                    if pending.beta { "beta" } else { "stable" },
                    if beta_now { "beta" } else { "stable" }
                );
                *guard = None;
                withdraw_update();
                continue;
            }
            // Respect the backoff after a failed attempt so a permanently
            // broken artifact is not re-downloaded on every tick.
            if let Some(last_failure) = pending.last_failure {
                let wait = install_retry_backoff(pending.failed_attempts.saturating_sub(1));
                if last_failure.elapsed() < wait {
                    continue;
                }
            }
            (
                pending.update.version.clone(),
                pending.failed_attempts,
                !pending.install_announced,
            )
        };
        let quiet_for = crate::mqtt::seconds_since_card_activity();
        if quiet_for < AUTO_INSTALL_QUIET_SECS {
            log::info!(
                "{TAG} phase=auto_install status=postponed version={} reason=card_activity quiet_secs={}",
                version,
                quiet_for
            );
            continue;
        }

        // Credentials entered "for this run only" live in memory: an
        // unattended restart would bring the app back unable to connect until
        // someone types them in again. Leave the install to the user.
        let auth = crate::mqtt::auth_state();
        if auth.enabled && auth.active && !auth.saved {
            log::info!(
                "{TAG} phase=auto_install status=postponed version={version} reason=session_only_credentials"
            );
            continue;
        }

        log::info!(
            "{TAG} phase=auto_install status=starting version={version} attempt={}",
            prior_attempts + 1
        );
        // Announce the install once. A retry after a failed or postponed
        // attempt must not re-promise a restart that never came.
        if announce {
            if let Some(pending) = PENDING_UPDATE.lock().await.as_mut() {
                pending.install_announced = true;
            }
            emit_notification_event(
                "global-notification",
                NotificationPayload {
                    notification_type: "version".to_string(),
                    message: format!(
                        "Installing update {version} — the application will restart shortly."
                    ),
                },
            );
        }
        // On success the app is restarting (the restart is only requested, so
        // this returns Ok); on failure the update stays parked and the next
        // tick retries after a backoff.
        match install_parked(&app, true).await {
            Ok(()) => {}
            // Cards got busy meanwhile: not the artifact's fault.
            Err(InstallError::Postponed(e)) => {
                log::info!("{TAG} phase=auto_install status=postponed version={version} err={e}");
            }
            Err(InstallError::Failed(e)) => {
                log::error!("{TAG} phase=auto_install status=failed version={version} err={e}");
                record_install_failure(&version).await;
            }
            // Dropped meanwhile (a check or a channel change): already logged.
            Err(InstallError::Withdrawn(_)) => {}
        }
    }
}

/// Counts a failed unattended install against the update that was tried.
async fn record_install_failure(version: &str) {
    let mut guard = PENDING_UPDATE.lock().await;
    // Only count the failure against the update we actually tried: a
    // concurrent check may have replaced the slot meanwhile.
    let Some(pending) = guard.as_mut().filter(|p| p.update.version == version) else {
        return;
    };
    pending.failed_attempts += 1;
    pending.last_failure = Some(std::time::Instant::now());
    if pending.failed_attempts >= MAX_INSTALL_ATTEMPTS {
        log::error!(
            "{TAG} phase=auto_install status=gave_up version={version} attempts={} retry_in_hours={}",
            pending.failed_attempts,
            GIVE_UP_PAUSE.as_secs() / 3600
        );
        pending.gave_up_at = Some(std::time::Instant::now());
    }
}

/// Forced check from the settings dialog. Returns the outcome so the dialog
/// can tell the user "you are up to date" explicitly. The dialog passes its
/// on-screen channel toggle so the check honors it even before Save.
#[tauri::command]
pub async fn check_updates_now(
    app: AppHandle,
    beta_updates: Option<bool>,
) -> Result<CheckResult, String> {
    log::info!("{TAG} phase=check status=manual_trigger");
    perform_check(&app, beta_updates).await
}

/// The changelog bundled into this build — the settings dialog renders it.
#[tauri::command]
pub fn get_changelog() -> &'static str {
    include_str!("../../CHANGELOG.md")
}

/// Downloads and installs the pending update, then restarts the application.
/// Invoked from the frontend when the user accepts the update notification.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), InstallRefusal> {
    install_parked(&app, false)
        .await
        .map_err(InstallRefusal::from)
}

/// Set while the bundle is being replaced: an exit in the middle could leave it half-written.
static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the bundle is being replaced right now (see `shutdown::request_exit`).
pub fn is_installing() -> bool {
    INSTALLING.load(std::sync::atomic::Ordering::SeqCst)
}

/// The install itself, with a postponement told apart from a failure.
/// `unattended` (the auto-update loop) picks the stricter card-activity rule,
/// see `card_link_busy`.
async fn install_parked(app: &AppHandle, unattended: bool) -> Result<(), InstallError> {
    // Claim the install slot before touching PENDING_UPDATE, so a concurrent
    // caller (auto-loop vs. the user's "Install" click) backs off instead of
    // racing us for the taken update.
    if INSTALL_IN_PROGRESS.swap(true, std::sync::atomic::Ordering::SeqCst) {
        log::info!("{TAG} phase=install status=skipped reason=already_in_progress");
        return Err(InstallError::Postponed(
            "an update install is already in progress".to_string(),
        ));
    }
    let _install_guard = InstallGuard;

    // Clone the parked update instead of taking it. `Update` is a descriptor
    // (version + download URL + signature), not the payload, so a clone is
    // cheap — and leaving the original in place means an install that never
    // reaches its error branch cannot lose it. The previous `take()` dropped
    // the update on the floor whenever this task was aborted mid-download (app
    // shutdown, auto-loop teardown): the slot stayed empty and the update could
    // only reappear after a fresh network check. The slot is cleared explicitly
    // on success, just before the restart.
    let update = {
        let mut guard = PENDING_UPDATE.lock().await;
        let pending = guard.as_ref().ok_or_else(|| {
            InstallError::Withdrawn("the update is no longer available".to_string())
        })?;
        // A pre-release parked before the user went back to stable is not installed
        // by a click on its old notification either (the auto-loop drops it the same way).
        if pending.beta != saved_beta() {
            log::info!(
                "{TAG} phase=install status=dropped version={} reason=channel_changed",
                pending.update.version
            );
            *guard = None;
            return Err(InstallError::Withdrawn(
                "the update channel changed, check for updates again".to_string(),
            ));
        }
        pending.update.clone()
    };

    log::info!(
        "{TAG} phase=install status=downloading version={}",
        update.version
    );

    refuse_while_card_active(unattended)?;

    let mut downloaded: usize = 0;
    let mut last_logged_pct: u64 = 0;
    let download = update.download(
        move |chunk, total| {
            downloaded += chunk;
            if let Some(total) = total {
                let pct = (downloaded as u64 * 100) / total.max(1);
                // One log line per ~25% keeps the log readable.
                if pct >= last_logged_pct + 25 {
                    last_logged_pct = pct;
                    log::info!("{TAG} phase=install status=downloading progress={pct}%");
                }
            }
        },
        || log::info!("{TAG} phase=install status=downloaded"),
    );
    // The update stays parked on any failure (we only cloned it), so a
    // transient download failure leaves it available: the user can retry from
    // the notification and the auto-loop picks it up on its next tick.
    let bytes = match tokio::time::timeout(DOWNLOAD_TIMEOUT, download).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            log::error!("{TAG} phase=install status=failed err={e}");
            return Err(InstallError::Failed(e.to_string()));
        }
        Err(_) => {
            log::error!("{TAG} phase=install status=failed err=download_timeout");
            return Err(InstallError::Failed(
                "the update download timed out".to_string(),
            ));
        }
    };

    // The download can take minutes on a slow link: an authentication that
    // started meanwhile must not be cut by the restart. Wait for it to end
    // with the bytes in hand rather than throw them away.
    wait_for_card_quiet(unattended).await?;

    // Release the rack's serial port and close the broker sessions before
    // installing: on Windows the NSIS install exits the process from inside
    // `install`, so the regular exit cleanup never runs there.
    crate::shutdown::prepare().await;
    // Raised before the exit check: a Quit either sees it and waits, or is seen here.
    INSTALLING.store(true, std::sync::atomic::Ordering::SeqCst);
    if crate::shutdown::is_exiting() {
        INSTALLING.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err(InstallError::Postponed(
            "the application is exiting".to_string(),
        ));
    }
    crate::shutdown::set_phase(crate::shutdown::Phase::Installing);

    // Unpacking and replacing the bundle takes seconds of blocking file I/O.
    let installed = tauri::async_runtime::spawn_blocking(move || update.install(bytes))
        .await
        .map_err(|e| e.to_string())
        .and_then(|result| result.map_err(|e| e.to_string()));
    INSTALLING.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Err(e) = installed {
        log::error!("{TAG} phase=install status=failed step=install err={e}");
        // Bring back what was torn down for the install.
        if crate::shutdown::reset_after_failed_update().await {
            crate::com_port::resume();
            crate::app_connect::reconnect_everything("update_install_failed").await;
        }
        return Err(InstallError::Failed(e));
    }

    // Installed successfully — drop it so the restarted app does not find a
    // stale entry for the version it is now running.
    *PENDING_UPDATE.lock().await = None;
    crate::update_state::set_available(None);

    log::info!("{TAG} phase=install status=installed action=restart");
    // `request_restart` goes through the regular exit path on the main
    // thread. `restart()` called from here would park this tokio worker for
    // good while the exit cleanup `block_on`s the MQTT flush — on a
    // single-worker runtime nothing would be left to drive it.
    app.request_restart();
    Ok(())
}

fn announce_update(version: &str) {
    emit_notification_event(
        "global-notification",
        NotificationPayload {
            notification_type: "update".to_string(),
            message: format!(
                "Version {version} is available. Install it now? The application will restart."
            ),
        },
    );
}

/// Tells the frontend the announced update is gone, so its sticky toast does
/// not offer an install that can only fail.
fn withdraw_update() {
    emit_notification_event(
        "global-notification",
        NotificationPayload {
            notification_type: "update_withdrawn".to_string(),
            message: String::new(),
        },
    );
}

/// Re-announces a parked update to a freshly loaded webview: the startup
/// check usually finishes before the frontend listens for notifications.
/// Not one of the other channel: installing it would be refused.
pub async fn replay_pending_update() {
    let saved = saved_beta();
    let version = PENDING_UPDATE
        .lock()
        .await
        .as_ref()
        .filter(|pending| pending.beta == saved)
        .map(|pending| pending.update.version.clone());
    if let Some(version) = version {
        announce_update(&version);
    }
}

/// Whether the card link is too busy for a restart.
///
/// Unattended, any card traffic within `AUTO_INSTALL_QUIET_SECS` counts:
/// nobody is watching, so the cautious rule. On the user's click only an
/// authentication actually in progress blocks — a reader or rack card shown
/// as authenticating, with traffic in that same window (a flag left behind by
/// a session that died silently must not block for good). The server's rack
/// discovery right after startup is card traffic but no authentication, and
/// used to refuse the click for a full minute after every launch.
fn card_link_busy(unattended: bool) -> bool {
    if crate::mqtt::seconds_since_card_activity() >= AUTO_INSTALL_QUIET_SECS {
        return false;
    }
    unattended
        || crate::global_app_handle::any_reader_authenticating()
        || crate::com_port::any_card_authenticating()
}

/// An install restarts the app; a card authentication in flight would be cut
/// mid-way and fail on the VU side.
fn refuse_while_card_active(unattended: bool) -> Result<(), InstallError> {
    if card_link_busy(unattended) {
        let quiet_for = crate::mqtt::seconds_since_card_activity();
        log::info!(
            "{TAG} phase=install status=postponed reason=card_activity unattended={unattended} quiet_secs={quiet_for}"
        );
        return Err(InstallError::Postponed(format!(
            "a card authentication is in progress; retry in {} seconds",
            AUTO_INSTALL_QUIET_SECS.saturating_sub(quiet_for)
        )));
    }
    Ok(())
}

/// How long a downloaded update waits for the card link to go quiet.
const QUIET_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// `refuse_while_card_active`, waiting up to `QUIET_WAIT_MAX` for the link to
/// go quiet first.
async fn wait_for_card_quiet(unattended: bool) -> Result<(), InstallError> {
    crate::mqtt::wait_while(|| card_link_busy(unattended), QUIET_WAIT_MAX).await;
    refuse_while_card_active(unattended)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_retry_backoff_grows_then_caps() {
        // A deterministically failing artifact must not be re-downloaded every
        // 5-minute tick: the wait grows from 10 minutes and stops doubling once
        // it reaches 80, so the retries stay bounded and cheap.
        assert_eq!(install_retry_backoff(0).as_secs(), 10 * 60);
        assert_eq!(install_retry_backoff(1).as_secs(), 20 * 60);
        assert_eq!(install_retry_backoff(2).as_secs(), 40 * 60);
        assert_eq!(install_retry_backoff(3).as_secs(), 80 * 60);
        assert_eq!(install_retry_backoff(9).as_secs(), 80 * 60);
    }

    #[test]
    fn giving_up_happens_far_sooner_than_a_day_of_ticks() {
        // Before the cap existed a broken update was retried on every 5-minute
        // tick — ~288 full re-downloads a day. Bound the total retry window
        // instead of the bare attempt count, so the guarantee survives a change
        // to either constant.
        let total_wait: u64 = (0..MAX_INSTALL_ATTEMPTS)
            .map(|attempt| install_retry_backoff(attempt).as_secs())
            .sum();
        assert!(
            total_wait < 24 * 60 * 60,
            "retries must give up within a day, got {total_wait}s"
        );
    }

    #[test]
    fn an_install_refusal_carries_its_kind_and_message_to_the_frontend() {
        let refusal = |e: InstallError| serde_json::to_value(InstallRefusal::from(e)).unwrap();
        assert_eq!(
            refusal(InstallError::Postponed("card busy".to_string())),
            serde_json::json!({"kind": "postponed", "message": "card busy"})
        );
        assert_eq!(
            refusal(InstallError::Failed("bad signature".to_string())),
            serde_json::json!({"kind": "failed", "message": "bad signature"})
        );
        assert_eq!(
            refusal(InstallError::Withdrawn("nothing parked".to_string())),
            serde_json::json!({"kind": "withdrawn", "message": "nothing parked"})
        );
    }
}
