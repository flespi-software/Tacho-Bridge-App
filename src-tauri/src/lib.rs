// ───── Modules ─────
mod apdu_sniffer; // Passive sniffer for plaintext EF data in proxied APDUs.
mod app_connect; // Application connection to the MQTT broker.
mod backoff; // Shared exponential reconnect backoff.
mod cards_sync; // Card list synchronization with the server.
mod com_port; // Card rack over the COM (serial) port.
mod commands_settings; // Settings reporting to the server.
mod config; // Configuration handling.
mod credentials; // MQTT credentials: settings/prompt command and the set_credentials server command.
mod debug_log; // Extended debug log switched by the server (debug_log command).
mod global_app_handle; // Global access to app state and emitters.
mod headless; // Windowless run: the backend alone, without Tauri.
mod instance; // One backend per user: the lock shared by the window and headless runs.
mod logger; // Logging functionality.
mod logs_upload; // Log upload to the server (fetch_logs command).
mod mqtt; // MQTT communication.
mod server_address; // Server address change pushed by the server (set_server command).
mod shutdown; // Exit preparation and progress, without blocking the UI.
mod smart_card; // PCSC module for smart card operations.
mod updater; // Self-update from GitHub releases.

// ───── External Crates ─────
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{async_runtime, Listener, Manager, RunEvent, WindowEvent}; // Tauri application framework and async runtime.

/// Locks a std mutex, recovering it from poisoning: a panic in one holder must
/// not turn every later caller into a panic too. The guarded values are plain
/// state replaced in whole assignments, never left half-updated.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Set once the tray icon is successfully created. While the tray is active,
/// closing the window only hides it and the APDU bridge keeps running in the
/// background; if the tray could not be created (e.g. a Linux desktop without
/// appindicator support), the close button keeps its original quit behavior
/// so the user is never left without a way to exit.
static TRAY_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Reports whether the app is registered to start at login. Dev builds always
/// answer "no" — see `autostart_set`.
#[tauri::command]
async fn autostart_get(app: tauri::AppHandle) -> Result<bool, String> {
    if cfg!(debug_assertions) {
        return Ok(false);
    }
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

/// Registers/unregisters the app for launch at login (registry Run key on
/// Windows, LaunchAgent on macOS, autostart .desktop on Linux). Blocked in dev
/// builds: it would pin the transient target/debug binary path into the OS
/// autostart location.
#[tauri::command]
async fn autostart_set(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Err("autostart is not available in dev builds".to_string());
    }
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();
    let result = if enabled {
        autolaunch.enable()
    } else {
        autolaunch.disable()
    };
    match &result {
        Ok(()) => log::info!(
            "[AUTOSTART] status={}",
            if enabled { "enabled" } else { "disabled" }
        ),
        Err(e) => log::error!("[AUTOSTART] status=failed enabled={} err={}", enabled, e),
    }
    result.map_err(|e| e.to_string())
}

/// Brings the main window back from the tray / hidden state.
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Final cleanup shared by every exit path: tray Quit, macOS Cmd+Q, window
/// close without a tray, and the updater restart. Guarded so overlapping
/// paths run it only once.
fn shutdown_cleanup() {
    static CLEANUP_DONE: AtomicBool = AtomicBool::new(false);
    if CLEANUP_DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    // Darken the racks before releasing COM ports, then close app/card MQTT
    // connections with clean DISCONNECTs. Both cleanup stages are bounded,
    // including when a controller or the broker no longer answers.
    if !shutdown::is_prepared() {
        // Fallback for an exit that cannot be deferred (e.g. a restart).
        tauri::async_runtime::block_on(shutdown::prepare());
    }
    log::info!("-== Application is closed by user ==-\n");
}

/// Waits for a catchable termination request (SIGINT/SIGTERM, Ctrl+C on
/// Windows) and returns its name. `None`: the handler could not be installed.
/// Forced termination (SIGKILL / TerminateProcess) cannot run application code.
pub(crate) async fn shutdown_signal() -> Option<&'static str> {
    #[cfg(unix)]
    let signal = {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            log::error!("[SHUTDOWN] status=signal_handler_failed");
            return None;
        };
        tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        }
    };
    #[cfg(not(unix))]
    let signal = {
        if let Err(e) = tokio::signal::ctrl_c().await {
            log::error!("[SHUTDOWN] status=signal_handler_failed err={}", e);
            return None;
        }
        "Ctrl+C"
    };
    Some(signal)
}

/// Terminal interrupts/termination do not produce Tauri's Exit event on
/// their own. Route catchable signals through the same ordered cleanup as Quit.
fn install_shutdown_signals(app: tauri::AppHandle) {
    async_runtime::spawn(async move {
        let Some(signal) = shutdown_signal().await else {
            return;
        };
        log::info!("[SHUTDOWN] phase=request signal={}", signal);
        app.exit(0);
    });
}

/// Starts every backend subsystem: logging, configuration, the PC/SC card
/// monitor, the app-level MQTT connection, the rack monitor and the updater.
/// Called once from `setup()`, before the webview has loaded — card bridging is
/// then live regardless of what the frontend does. Without an app handle
/// (headless mode) the updater, which lives in a Tauri plugin, is left out.
fn initialize_backend(app_handle: Option<tauri::AppHandle>) {
    // Initialize logging (fern). Must be first so everything below logs.
    logger::setup_logging();
    instance::log_claim();

    // Read config.yaml (or create the default) and fill the runtime cache.
    match config::init_config() {
        Ok(_) => log::info!("Config initialized successfully."),
        Err(e) => {
            // Typical at login: ~/Documents not reachable yet (cloud-sync
            // placeholder, network home, a pending macOS permission prompt,
            // Windows Controlled Folder Access). Without a retry the cache
            // stays empty for the whole uptime: no MQTT, no cards, and the
            // config writers (they start from the file) cannot repair it.
            log::error!(
                "Failed to initialize config: {} (retrying in the background)",
                e
            );
            config::emit_access_warning();
            spawn_config_init_retry();
        }
    }

    // Resume an extended debug window a previous run was inside of (the
    // server asked for it, then the app was restarted or crashed).
    debug_log::restore_from_config();

    // The smart-card monitor is a blocking PC/SC loop (get_status_change parks
    // its thread until a card event), so it runs on the blocking pool, not on
    // an async worker.
    async_runtime::spawn_blocking(|| {
        smart_card::sc_monitor();
    });

    // Start the main MQTT app client connection.
    async_runtime::spawn(async {
        app_connect::app_connection().await;
    });

    // Background task for the card rack on the COM port. Runs concurrently with
    // the PCSC reader monitor — a plugged-in reader and a connected rack work
    // in parallel.
    supervise("rack_connection", com_port::rack_connection);

    let Some(app_handle) = app_handle else {
        return;
    };

    // One-shot update check against the release endpoint.
    let updater_handle = app_handle.clone();
    async_runtime::spawn(async move {
        updater::check_for_updates(updater_handle).await;
    });

    // Unattended update loop: idle while the setting is off, otherwise checks
    // hourly and installs during a pause in card activity (an install restarts
    // the app).
    supervise("auto_update_loop", move || {
        updater::auto_update_loop(app_handle.clone())
    });
}

/// First delay of the startup config retry; doubles up to the max.
const CONFIG_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(5);
/// Cap of the startup config retry delay.
const CONFIG_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Wakes the startup config retry ahead of its schedule (a permit is kept
/// when it is mid-attempt, so the kick is never lost).
static CONFIG_RETRY_KICK: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Next delay of the startup config retry: doubled, capped.
fn next_config_retry_delay(delay: std::time::Duration) -> std::time::Duration {
    (delay * 2).min(CONFIG_RETRY_MAX)
}

/// Keeps retrying `config::init_config` after it failed at startup (5 s
/// doubling to 5 min, or right away when kicked by a webview load) until it
/// succeeds, then brings up what the empty config held back.
fn spawn_config_init_retry() {
    async_runtime::spawn(async {
        let mut delay = CONFIG_RETRY_INITIAL;
        let mut attempt: u32 = 0;
        loop {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = CONFIG_RETRY_KICK.notified() => {}
            }
            attempt += 1;
            // File I/O: off the async workers. A panic inside is a failed
            // attempt like any other.
            match async_runtime::spawn_blocking(config::init_config).await {
                Ok(Ok(())) => {
                    log::info!("[CONFIG] status=recovered attempt={}", attempt);
                    on_config_recovered().await;
                    return;
                }
                Ok(Err(e)) => log::warn!(
                    "[CONFIG] status=still_unavailable attempt={} err={} retry_secs={}",
                    attempt,
                    e,
                    next_config_retry_delay(delay).as_secs()
                ),
                Err(e) => log::error!(
                    "[CONFIG] status=retry_task_failed attempt={} err={:?} retry_secs={}",
                    attempt,
                    e,
                    next_config_retry_delay(delay).as_secs()
                ),
            }
            delay = next_config_retry_delay(delay);
        }
    });
}

/// Brings the backend up to the config that has just become readable: the
/// steps startup ran against an empty cache, plus a refresh of the webview.
/// Each one is idempotent — a settings save may have loaded the config and
/// reconnected in the meantime (`config::update_server`).
async fn on_config_recovered() {
    // The persisted extended-debug window was invisible at startup.
    debug_log::restore_from_config();

    // The startup connection attempt returned at once (no host / ident) and
    // left nothing in the pool; a connection the settings dialog has started
    // since is left alone.
    if !app_connect::is_app_connection_registered().await {
        app_connect::app_connection().await;
    }

    // Inserted cards were seen with an empty card list: re-report them so the
    // known ones get their sessions. Running sessions are skipped.
    smart_card::request_rescan();

    // Close the access warning raised at startup — unless the logger still
    // writes to its fallback dir, which shows the same toast.
    if !logger::access_warning_active() {
        global_app_handle::emit_notification_event(
            "global-notification",
            global_app_handle::NotificationPayload {
                notification_type: "access_restored".to_string(),
                message: String::new(),
            },
        );
    }

    // The webview (if loaded) still shows the empty config.
    if let Some(app) = global_app_handle::get_app_handle() {
        if let Err(e) = config::emit_global_config_server(&app) {
            log::error!(
                "Failed to emit global config server after recovery: {:?}",
                e
            );
        }
        config::emit_all_card_configs();
    }
}

/// Runs a long-lived background loop and restarts it after a panic, so one
/// unexpected panic cannot silently switch a subsystem off until the next app
/// launch. A normal return ends the supervision (e.g. the app is shutting
/// down).
pub(crate) fn supervise<F, Fut>(name: &'static str, make: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    async_runtime::spawn(async move {
        loop {
            match tokio::spawn(make()).await {
                Ok(()) => return,
                Err(e) if e.is_panic() => {
                    log::error!("{name}: background task panicked, restarting in 5 s");
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                Err(_) => return,
            }
        }
    });
}

/// Creates the system tray icon with its Show/Quit menu. Failure is reported
/// to the caller instead of aborting setup — the app is fully usable without
/// a tray, closing the window then simply quits as before.
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "Show Window", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let tray_menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut tray = TrayIconBuilder::with_id("tba-tray")
        .tooltip("Tacho Bridge Application")
        .menu(&tray_menu)
        // macOS convention is menu on left click; on Windows the left click
        // restores the window and the menu stays on right click.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Quits the application through the regular exit path.
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    shutdown::request_exit(app, 0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Decided before anything of Tauri is touched: a headless run needs no
    // display, no webview and no window session.
    if headless::requested() {
        headless::run();
        return;
    }
    // Taken before the logger starts in setup(). A second window instance
    // finds it held too and is then stopped by the single-instance plugin;
    // a window started while a headless run serves the cards stays inert.
    let held_elsewhere = instance::claim() == instance::Claim::HeldElsewhere;

    tauri::Builder::default()
        // Must be the first registered plugin, so a second instance exits
        // before any other plugin initializes. A second instance cannot work
        // anyway (exclusive COM port, duplicate MQTT client_ids kicking each
        // other) — surface the existing window instead of starting one.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            log::warn!("Second instance launch blocked; focusing the existing window.");
            show_main_window(app);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        // Launch-at-login support; the `--minimized` argument makes an
        // auto-started instance stay in the tray instead of opening a window.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .setup(move |app| {
            // Obtain a lightweight reference to the app for convenient interaction
            let app_handle = app.app_handle();

            // Initialize the global application handle
            global_app_handle::set_app_handle(app_handle.clone());

            // ── One-time backend initialization ──
            //
            // Runs here, not from the webview's `frontend-loaded` event: the
            // APDU bridge is the product, and it must not depend on a webview
            // that may load late, fail to load, or (with the tray active) never
            // be shown at all — an app started with `--minimized` bridges cards
            // from the tray with no window in sight. Tauri calls setup() exactly
            // once, which is also why none of the subsystems below need their
            // own duplicate-spawn latch any more.
            //
            // Another instance (a headless run) already serves the cards: the
            // window only says so, with no backend and no tray, so closing it
            // ends the process.
            if !held_elsewhere {
                initialize_backend(Some(app_handle.clone()));
            }
            install_shutdown_signals(app_handle.clone());

            // System tray: with it active, closing the window hides the app
            // to the tray and card bridging keeps running in the background.
            if !held_elsewhere {
                match setup_tray(app) {
                    Ok(()) => TRAY_ACTIVE.store(true, Ordering::SeqCst),
                    Err(e) => {
                        log::error!("Tray icon unavailable, window close will quit the app: {e}")
                    }
                }
            }

            // The main window is created here, not by Tauri from the config
            // (`create: false`), so it is born with the version in its title:
            // a title set after creation is not shown on every platform.
            let title = format!("tba v{}", env!("CARGO_PKG_VERSION"));
            match app.config().app.windows.first() {
                Some(window_config) => {
                    tauri::WebviewWindowBuilder::from_config(app_handle, window_config)?
                        .title(title)
                        .build()?;
                }
                None => log::error!("No main window in the Tauri config"),
            }

            if let Some(window) = app.get_webview_window("main") {
                // Auto-started at login: stay in the tray instead of popping
                // the window up over whatever the user is doing. Only when the
                // tray actually exists — otherwise a hidden window would be
                // unreachable.
                if std::env::args().any(|arg| arg == "--minimized")
                    && TRAY_ACTIVE.load(Ordering::SeqCst)
                {
                    let _ = window.hide();
                }

                let front_app_handle = app_handle.clone();

                // The backend is already running (started in setup()); this
                // event only replays current state into a freshly loaded
                // webview — at startup, and again after every reload or dev
                // hot-reload.
                window.listen("frontend-loaded", move |event: tauri::Event| {
                    // ── Per-(re)load: replay current state to the fresh frontend ──
                    log::debug!("frontend-loaded: payload={:?}", event.payload());

                    // No backend in this process: nothing to replay but why.
                    if held_elsewhere {
                        global_app_handle::emit_notification_event(
                            "global-notification",
                            global_app_handle::NotificationPayload {
                                notification_type: "another_instance".to_string(),
                                message: instance::HELD_ELSEWHERE_MESSAGE.to_string(),
                            },
                        );
                        return;
                    }

                    match config::emit_global_config_server(&front_app_handle) {
                        Ok(_) => log::debug!("Global config server emitted successfully."),
                        Err(e) => log::error!("Failed to emit global config server: {:?}", e),
                    }

                    // Card list for the SmartCardList component.
                    config::emit_all_card_configs();

                    // Last known rack state: the rack monitor runs independently
                    // and may have reported the rack before the frontend subscribed.
                    global_app_handle::emit_current_rack_state();

                    // Last known app connection status: the connection task
                    // starts before the webview and its first ONLINE emit may
                    // have fired with no listener.
                    global_app_handle::emit_current_app_connection();

                    // A card list conflict raised before the webview listened.
                    cards_sync::emit_current();

                    // Notifications raised before the webview listened.
                    logger::replay_access_warning();
                    com_port::replay_port_busy();

                    // A continuous slot blink is stopped by its dialog, which
                    // went with the previous page.
                    com_port::stop_all_slot_blinks();

                    // Still running on an empty config (the startup load
                    // failed): say so again, and retry the load right away —
                    // the user is at the window now, possibly having just
                    // granted the access the startup lacked.
                    config::replay_access_warning();
                    if !config::is_initialized() {
                        CONFIG_RETRY_KICK.notify_one();
                    }
                    async_runtime::spawn(updater::replay_pending_update());

                    // Last reported reader states first: the rescan below skips
                    // cards whose session is already running.
                    global_app_handle::emit_current_reader_states();

                    // The PCSC monitor only emits on card-state CHANGES; a rescan
                    // from UNAWARE re-reports every present card through the
                    // normal pipeline, so the view converges on the real state.
                    smart_card::request_rescan();
                });

                // With an active tray, the close button only hides the window
                // and the APDU bridge keeps working. An actual quit is
                // deferred while asynchronous preparation shows progress.
                // Without a tray, closing the window starts that preparation.
                let close_window = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        if shutdown::is_exiting() {
                            api.prevent_close();
                        } else if TRAY_ACTIVE.load(Ordering::SeqCst) {
                            api.prevent_close();
                            let _ = close_window.hide();
                            log::info!("Window hidden to tray; background bridging continues.");
                        } else {
                            api.prevent_close();
                            shutdown::request_exit(close_window.app_handle().clone(), 0);
                        }
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            config::update_card,            // update list of cards from the frontend
            config::update_server,          // update server config from the frontend
            credentials::apply_credentials, // authentication switch + credentials from the dialogs
            debug_log::set_debug_log,       // extended debug log switch from the settings dialog
            config::update_theme,           // persist theme from the header button
            config::remove_card,            // remove card from config
            cards_sync::resolve_cards_sync, // card list conflict: take the server copy or keep the local one
            smart_card::manual_sync_cards,  // manual sync cards from the frontend
            app_connect::app_connection,    // App connection to the MQTT broker
            global_app_handle::get_app_connection_status, // cached connection status for a late-mounting webview
            updater::install_update,                      // download + install the pending update
            updater::check_updates_now, // forced update check from the settings dialog
            updater::get_changelog,     // bundled CHANGELOG.md for the settings dialog
            autostart_get,              // is the app registered to start at login
            autostart_set,              // register/unregister launch at login
            com_port::blink_rack_slot,  // blink a rack slot from the slot grid
            com_port::stop_blink_rack_slot,
            shutdown::get_shutdown_state,
            quit_app, // leave the window of a second instance
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_app_handle, event| match event {
            RunEvent::ExitRequested { api, code, .. }
                if code != Some(tauri::RESTART_EXIT_CODE) && !shutdown::exit_ready() =>
            {
                api.prevent_exit();
                shutdown::request_exit(_app_handle.clone(), code.unwrap_or(0));
            }
            // Single exit point for every quit path: tray Quit, Cmd+Q on
            // macOS, window close without a tray, updater restart.
            RunEvent::Exit => shutdown_cleanup(),
            // macOS: clicking the Dock icon while the window is hidden.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => show_main_window(_app_handle),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_retry_delay_doubles_then_caps() {
        let mut delay = CONFIG_RETRY_INITIAL;
        let mut seen = vec![delay.as_secs()];
        for _ in 0..8 {
            delay = next_config_retry_delay(delay);
            seen.push(delay.as_secs());
        }
        assert_eq!(seen, vec![5, 10, 20, 40, 80, 160, 300, 300, 300]);
    }
}
