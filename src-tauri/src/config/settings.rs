//! Writers of the non-card settings, and their report to the frontend.
//!
//! The settings dialog, the theme button, the MQTT credentials, the
//! server-pushed address (`set_server`) and the extended-debug window each
//! persist their own fields under the config write lock, leaving everything
//! else in the file as it was. `emit_global_config_server` is the one event
//! the frontend learns all of them from.

// ───── Std Lib ─────
use std::collections::HashMap;
use std::error::Error;
use std::path::Path;

// ───── External Crates ─────
use tauri::Emitter;

// ───── Local Modules ─────
use super::cache::{
    app_ident, auto_install_updates, beta_updates, current_server_uses_tls, dark_theme_label,
    load_config_to_cache, os_notifications, server_host, tls_in_effect,
};
use super::store::{config_write_guard, get_config_path, load_config, save_config};
use super::types::{
    dark_theme_from_label, is_valid_ident, split_host_to_parts, AppearanceConfig, ServerConfig,
};

/// Persists only the appearance section; host/ident are untouched.
pub(super) fn update_appearance_config(
    config_path: &Path,
    theme: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Serialize the whole read-modify-write against all other config writers.
    let _guard = config_write_guard();

    let mut config = load_config(config_path)?;
    config.appearance = Some(AppearanceConfig {
        dark_theme: dark_theme_from_label(theme),
    });
    save_config(config_path, &config)?;
    load_config_to_cache(&config);

    Ok(())
}

/// Saves the settings dialog: server address, the TLS switch, app ident, theme,
/// update options and the notifications switch, under the config write lock.
#[allow(clippy::too_many_arguments)]
pub(super) fn update_server_config(
    config_path: &Path,
    host: &str,
    tls: bool,
    ident: &str,
    theme: &str,
    beta_updates: bool,
    auto_install_updates: bool,
    os_notifications: bool,
    expiry_warn_days: u16,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // The dialog validates too; this guards the device identity and the
    // broker address against any other caller.
    split_host_to_parts(host)?;
    if !is_valid_ident(ident) {
        return Err(format!("invalid app ident '{}'", ident).into());
    }

    // Serialize the whole read-modify-write against all other config writers.
    let _guard = config_write_guard();

    let mut config = load_config(config_path)?;

    // The server settings carry no MQTT credentials (they are saved on their
    // own, see `credentials.rs`) — carry the stored values over so saving the
    // dialog does not silently strip authentication from the config.
    let previous = config.server.take();
    // The synchronization state belongs to one ident on one server: under
    // another one the list counts as never synchronized.
    if previous.as_ref().map(|s| s.host.trim()) != Some(host.trim())
        || config.ident.as_deref() != Some(ident)
    {
        config.sync = None;
    }
    config.server = Some(ServerConfig {
        host: host.to_string(),
        tls: Some(tls),
        auth_enabled: previous.as_ref().and_then(|s| s.auth_enabled),
        username: previous.as_ref().and_then(|s| s.username.clone()),
        password: previous.and_then(|s| s.password),
    });
    config.ident = Some(ident.to_string());
    config.appearance = Some(AppearanceConfig {
        dark_theme: dark_theme_from_label(theme),
    });
    config.beta_updates = Some(beta_updates);
    config.auto_install_updates = Some(auto_install_updates);
    config.os_notifications = Some(os_notifications);
    config.expiry_warn_days = Some(super::types::expiry_warn_days_of(Some(expiry_warn_days)));

    save_config(config_path, &config)?;
    load_config_to_cache(&config);

    Ok(())
}

/// Persists the extended-debug window (see `debug_log_until`). Blocking disk
/// I/O under the config write lock — call from a blocking context.
pub fn set_debug_log_until(until: Option<u64>) -> Result<(), String> {
    let _guard = config_write_guard();
    let config_path = get_config_path().map_err(|e| e.to_string())?;
    let mut config = load_config(&config_path).map_err(|e| e.to_string())?;
    if config.debug_log_until == until {
        // nothing to write: keep the hand-edited file byte-for-byte
        return Ok(());
    }
    config.debug_log_until = until;
    save_config(&config_path, &config).map_err(|e| e.to_string())?;
    load_config_to_cache(&config);
    Ok(())
}

/// Persists the authentication switch and, when `save` is set, the
/// credentials; with `save` unset the saved credentials are removed from the
/// file (the caller keeps the pair in memory for this run only). `None`
/// values leave the stored field as it is. Blocking disk I/O under the config
/// write lock — call from a blocking context.
pub fn set_server_credentials(
    enabled: bool,
    username: Option<&str>,
    password: Option<&str>,
    save: bool,
) -> Result<(), String> {
    let _guard = config_write_guard();
    let config_path = get_config_path().map_err(|e| e.to_string())?;
    let mut config = load_config(&config_path).map_err(|e| e.to_string())?;
    let server = config
        .server
        .as_mut()
        .ok_or_else(|| "server address is not configured".to_string())?;
    let before = (
        server.auth_enabled,
        server.username.clone(),
        server.password.clone(),
    );
    server.auth_enabled = Some(enabled);
    if save {
        if let Some(username) = username {
            server.username = Some(username.to_string());
        }
        if let Some(password) = password {
            server.password = Some(password.to_string());
        }
    } else {
        server.username = None;
        server.password = None;
    }
    if before
        == (
            server.auth_enabled,
            server.username.clone(),
            server.password.clone(),
        )
    {
        // nothing to write: keep the hand-edited file byte-for-byte
        load_config_to_cache(&config);
        return Ok(());
    }
    save_config(&config_path, &config).map_err(|e| e.to_string())?;
    load_config_to_cache(&config);
    Ok(())
}

/// Persists a new server address (`host:port`, validated by the caller with
/// `split_host_to_parts`). Blocking disk I/O under the config write lock -
/// call from a blocking context. Reconnecting is the caller's job.
pub fn set_server_host(host: &str) -> Result<(), String> {
    let _guard = config_write_guard();
    let config_path = get_config_path().map_err(|e| e.to_string())?;
    set_server_host_at(&config_path, host)
}

/// `set_server_host` on the config at `config_path`; the caller holds the
/// config write lock.
fn set_server_host_at(config_path: &Path, host: &str) -> Result<(), String> {
    let mut config = load_config(config_path).map_err(|e| e.to_string())?;
    let server = config
        .server
        .as_mut()
        .ok_or_else(|| "server address is not configured".to_string())?;
    if server.host == host {
        // nothing to write: keep the hand-edited file byte-for-byte
        load_config_to_cache(&config);
        return Ok(());
    }
    let changed = server.host.trim() != host.trim();
    if changed && server.tls.is_none() {
        // A config with no saved TLS choice (older than the switch) gets TLS
        // by the port rule. Pin the choice in effect before the address moves:
        // a new port pushed by the server must not quietly switch an encrypted
        // installation to plain TCP, credentials included. Only the user
        // changes it, in Settings.
        if let Ok((_, port)) = split_host_to_parts(&server.host) {
            server.tls = Some(tls_in_effect(None, port));
        }
    }
    server.host = host.to_string();
    if changed {
        // The synchronization state belongs to the server it was obtained from.
        config.sync = None;
    }
    save_config(config_path, &config).map_err(|e| e.to_string())?;
    load_config_to_cache(&config);
    Ok(())
}

/// Emits the settings of the config (server address and ident, theme, update
/// channel, authentication, debug log window) to the frontend as the
/// `global-config-server` event.
pub fn emit_global_config_server(app: &tauri::AppHandle) -> Result<(), Box<dyn Error>> {
    let host = server_host();
    let ident = app_ident();
    let appearance = dark_theme_label();

    let mut config_app_payload = HashMap::new();
    // The switch as it is in effect, for the settings dialog.
    let tls = current_server_uses_tls();
    config_app_payload.insert("host", host);
    config_app_payload.insert("tls", tls.to_string());
    config_app_payload.insert("ident", ident);
    config_app_payload.insert("dark_theme", appearance);
    config_app_payload.insert("beta_updates", beta_updates().to_string());
    config_app_payload.insert("auto_install_updates", auto_install_updates().to_string());
    config_app_payload.insert("os_notifications", os_notifications().to_string());
    config_app_payload.insert(
        "expiry_warn_days",
        super::cache::expiry_warn_days().to_string(),
    );
    // Authentication state for the settings dialog and the startup prompt,
    // the password included: the dialog shows the pair in effect.
    let auth = crate::mqtt::auth_state();
    config_app_payload.insert("auth_enabled", auth.enabled.to_string());
    config_app_payload.insert("auth_username", auth.username);
    config_app_payload.insert("auth_password", auth.password);
    config_app_payload.insert("auth_saved", auth.saved.to_string());
    config_app_payload.insert("auth_active", auth.active.to_string());
    // Extended debug log state for the settings dialog.
    let debug = crate::debug_log::status_json();
    config_app_payload.insert(
        "debug_log_enabled",
        debug["enabled"].as_bool().unwrap_or(false).to_string(),
    );
    config_app_payload.insert(
        "debug_log_until",
        debug["until"].as_u64().unwrap_or(0).to_string(),
    );

    if let Err(e) = app.emit("global-config-server", config_app_payload) {
        return Err(Box::new(e));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_support::{sample_config, unique_tmp_dir};
    use std::fs;

    #[test]
    fn update_server_config_preserves_hand_edited_credentials() {
        // The credentials are saved apart from the other settings: a save
        // through update_server_config must carry the hand-edited values over
        // instead of stripping authentication from the config.
        let dir = unique_tmp_dir("credentials_preserved");
        let path = dir.join("config.yaml");

        let mut cfg = sample_config();
        if let Some(server) = cfg.server.as_mut() {
            server.username = Some("tba-user".to_string());
            server.password = Some("secret".to_string());
        }
        save_config(&path, &cfg).expect("save");

        update_server_config(
            &path,
            "new.example.com:25537",
            true,
            "TBA0000000000001",
            "Auto",
            true,
            false,
            false,
            500,
        )
        .expect("update server config");

        let loaded = load_config(&path).expect("load");
        assert_eq!(loaded.beta_updates, Some(true));
        assert_eq!(loaded.auto_install_updates, Some(false));
        assert_eq!(loaded.os_notifications, Some(false));
        // out of range: stored as the longest period there is
        assert_eq!(loaded.expiry_warn_days, Some(365));
        let server = loaded.server.expect("server section");
        assert_eq!(server.host, "new.example.com:25537");
        assert_eq!(server.tls, Some(true));
        assert_eq!(server.username.as_deref(), Some("tba-user"));
        assert_eq!(server.password.as_deref(), Some("secret"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_server_config_drops_the_sync_state_of_another_ident_or_host() {
        let dir = unique_tmp_dir("sync_state_dropped");
        let path = dir.join("config.yaml");
        let save = |host: &str, ident: &str| {
            update_server_config(&path, host, false, ident, "Auto", true, false, true, 30)
                .expect("update")
        };
        let synced = || {
            let mut cfg = sample_config();
            cfg.sync = Some(crate::config::SyncState {
                rev: 5,
                updated: 0,
                hash: "aa".to_string(),
                own_hash: None,
                partial: false,
            });
            save_config(&path, &cfg).expect("save");
        };

        synced();
        save("mqtt.example.com:8883", "TBA0000000000001");
        assert!(load_config(&path).expect("load").sync.is_some());

        save("mqtt.example.com:8883", "TBA0000000000002");
        assert!(load_config(&path).expect("load").sync.is_none());

        synced();
        save("other.example.com:8883", "TBA0000000000001");
        assert!(load_config(&path).expect("load").sync.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_server_host_pins_the_tls_in_effect_of_a_config_without_a_choice() {
        let dir = unique_tmp_dir("tls_pinned");
        let path = dir.join("config.yaml");
        let tls_after = |old_host: &str, tls: Option<bool>, new_host: &str| {
            let mut cfg = sample_config();
            if let Some(server) = cfg.server.as_mut() {
                server.host = old_host.to_string();
                server.tls = tls;
            }
            save_config(&path, &cfg).expect("save");
            set_server_host_at(&path, new_host).expect("set server host");
            let server = load_config(&path).expect("load").server.expect("server");
            assert_eq!(server.host, new_host);
            server.tls
        };

        // No saved choice: the port rule's answer for the old address stays,
        // whatever port the new one has.
        assert_eq!(
            tls_after("mqtt.example.com:8883", None, "other.example.com:1883"),
            Some(true)
        );
        assert_eq!(
            tls_after("mqtt.example.com:1883", None, "other.example.com:8883"),
            Some(false)
        );
        // A saved choice is the user's: left as it is.
        assert_eq!(
            tls_after(
                "mqtt.example.com:8883",
                Some(false),
                "other.example.com:8883"
            ),
            Some(false)
        );
        // The same address again changes nothing, the file included.
        assert_eq!(
            tls_after("mqtt.example.com:8883", None, "mqtt.example.com:8883"),
            None
        );
        let mut text = fs::read_to_string(&path).expect("read");
        text.push_str("# a hand-written note\n");
        fs::write(&path, &text).expect("write");
        set_server_host_at(&path, "mqtt.example.com:8883").expect("set server host");
        assert_eq!(fs::read_to_string(&path).expect("read"), text);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_server_config_refuses_a_bad_address_or_ident_before_any_write() {
        let dir = unique_tmp_dir("settings_refused");
        let path = dir.join("config.yaml");
        save_config(&path, &sample_config()).expect("save");
        let written = fs::read(&path).expect("read");
        let save = |host: &str, ident: &str| {
            update_server_config(&path, host, true, ident, "Auto", false, false, true, 30)
        };

        assert!(save("mqtt.example.com", "TBA0000000000001").is_err());
        assert!(save("mqtt.example.com:0", "TBA0000000000001").is_err());
        assert!(save("mqtt.example.com:8883", "TBA123").is_err());
        assert!(save("mqtt.example.com:8883", "").is_err());
        assert_eq!(fs::read(&path).expect("read"), written);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_appearance_config_changes_the_theme_only() {
        let dir = unique_tmp_dir("appearance");
        let path = dir.join("config.yaml");
        save_config(&path, &sample_config()).expect("save");

        update_appearance_config(&path, "Dark").expect("update appearance");
        let loaded = load_config(&path).expect("load");
        let theme = loaded.appearance.map(|a| format!("{:?}", a.dark_theme));
        assert_eq!(theme.as_deref(), Some("Dark"));
        // everything else is as it was
        assert_eq!(loaded.ident.as_deref(), Some("TBA0000000000001"));
        assert_eq!(
            loaded.server.map(|s| s.host).as_deref(),
            Some("mqtt.example.com:8883")
        );
        assert_eq!(loaded.cards.len(), 1);

        // a label that names no theme falls back to Auto
        update_appearance_config(&path, "Sepia").expect("update appearance");
        let loaded = load_config(&path).expect("load");
        let theme = loaded.appearance.map(|a| format!("{:?}", a.dark_theme));
        assert_eq!(theme.as_deref(), Some("Auto"));

        assert!(update_appearance_config(&dir.join("absent.yaml"), "Dark").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_server_host_drops_the_sync_state_of_the_previous_address() {
        let dir = unique_tmp_dir("host_sync_dropped");
        let path = dir.join("config.yaml");
        let mut cfg = sample_config();
        cfg.sync = Some(crate::config::SyncState {
            rev: 5,
            updated: 0,
            hash: "aa".to_string(),
            own_hash: None,
            partial: false,
        });
        save_config(&path, &cfg).expect("save");

        set_server_host_at(&path, "other.example.com:8883").expect("set server host");
        let loaded = load_config(&path).expect("load");
        assert!(loaded.sync.is_none());
        assert_eq!(
            loaded.server.map(|s| s.host).as_deref(),
            Some("other.example.com:8883")
        );
        // the ident and the cards do not belong to the address
        assert_eq!(loaded.ident.as_deref(), Some("TBA0000000000001"));
        assert_eq!(loaded.cards.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_server_host_needs_a_server_section() {
        let dir = unique_tmp_dir("host_no_server");
        let path = dir.join("config.yaml");
        let mut cfg = sample_config();
        cfg.server = None;
        save_config(&path, &cfg).expect("save");
        let written = fs::read(&path).expect("read");

        assert!(set_server_host_at(&path, "mqtt.example.com:8883").is_err());
        assert_eq!(fs::read(&path).expect("read"), written);

        let _ = fs::remove_dir_all(&dir);
    }
}
