//! Diagnostics the user reaches from the settings dialog, with no server in
//! between: the folder of the log files, and an archive to send to support.
//!
//! The server can fetch the log itself (`logs_upload`), but only over a
//! working connection — and "it does not connect" is the case support hears
//! about most. The archive holds what that case needs: a summary of the
//! station, the configuration without its password, and the recent log.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{Duration, Local};

/// How far back the log of the archive reaches.
const LOG_DAYS: i64 = 7;

/// The program that opens a folder in the file manager of the desktop.
#[cfg(target_os = "macos")]
const FILE_MANAGER: &str = "open";
#[cfg(target_os = "windows")]
const FILE_MANAGER: &str = "explorer";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const FILE_MANAGER: &str = "xdg-open";

/// The folder the log files are written to, shown in the settings dialog.
#[tauri::command]
pub fn get_log_dir() -> String {
    crate::logger::log_dir_path().display().to_string()
}

/// Opens the folder of the log files in the file manager.
#[tauri::command]
pub async fn open_log_dir() -> Result<(), String> {
    let dir = crate::logger::log_dir_path();
    tauri::async_runtime::spawn_blocking(move || open_in_file_manager(&dir))
        .await
        .map_err(|e| format!("internal error: {e}"))?
}

/// Writes the diagnostics archive next to the log and returns its path.
#[tauri::command]
pub async fn save_diagnostics() -> Result<String, String> {
    let dir = crate::logger::log_dir_path();
    let saved = tauri::async_runtime::spawn_blocking(move || write_archive(&dir))
        .await
        .map_err(|e| format!("internal error: {e}"))?;
    match &saved {
        Ok(path) => log::info!("[DIAGNOSTICS] status=saved path={}", path.display()),
        Err(e) => log::error!("[DIAGNOSTICS] status=failed err={}", e),
    }
    saved.map(|path| path.display().to_string())
}

/// Tests a server address from the settings dialog, before it is saved: the
/// name, the port and the TLS switch, step by step (`mqtt::probe`).
#[tauri::command]
pub async fn test_connection(host: String, tls: bool) -> Result<crate::mqtt::ProbeReport, String> {
    let report =
        tauri::async_runtime::spawn_blocking(move || crate::mqtt::probe_server(&host, tls))
            .await
            .map_err(|e| format!("internal error: {e}"))?;
    let failed = report.steps.iter().find(|step| !step.ok);
    log::info!(
        "[DIAGNOSTICS] connection_test tls={} ok={} failed_step={} suggest_tls={:?}",
        tls,
        report.ok,
        failed.map_or("none", |step| step.name),
        report.suggest_tls
    );
    Ok(report)
}

/// A value of an environment variable without the parts that point into
/// `appdir`; `None` when nothing is left. An AppImage runs with its library
/// and plugin paths set to its own mount: a file manager started with them
/// loads the wrong libraries and may not start at all.
fn without_appdir(value: &str, appdir: &str) -> Option<String> {
    let kept: Vec<&str> = value
        .split(':')
        .filter(|part| !part.is_empty() && !part.starts_with(appdir))
        .collect();
    (!kept.is_empty()).then(|| kept.join(":"))
}

fn open_in_file_manager(dir: &Path) -> Result<(), String> {
    let mut command = std::process::Command::new(FILE_MANAGER);
    command.arg(dir);
    if let Some(appdir) = std::env::var("APPDIR").ok().filter(|dir| !dir.is_empty()) {
        for (key, value) in std::env::vars() {
            if !value.contains(&appdir) {
                continue;
            }
            match without_appdir(&value, &appdir) {
                Some(kept) => command.env(&key, kept),
                None => command.env_remove(&key),
            };
        }
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start {FILE_MANAGER}: {e}"))?;
    // Reaped off this thread: the program returns at once on some desktops
    // and stays for the life of the file manager window on others.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// The configuration text with every password value blanked. Line by line,
/// not through the parser: a file the parser refuses is the one worth seeing.
fn redact_passwords(config: &str) -> String {
    let mut out = String::with_capacity(config.len());
    for line in config.lines() {
        let key = line.trim_start();
        if key.starts_with("password:") || key.starts_with("password :") {
            let indent = &line[..line.len() - key.len()];
            out.push_str(indent);
            out.push_str("password: <redacted>");
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// What the station looks like right now, as plain text.
fn summary() -> String {
    let snapshot = crate::health::snapshot();
    let health = &snapshot.health;
    let auth = crate::mqtt::auth_state();
    let mut lines = vec![
        format!("Tacho Bridge Application {}", env!("CARGO_PKG_VERSION")),
        format!("Saved: {}", Local::now().format("%Y-%m-%d %H:%M:%S %:z")),
        format!(
            "System: {} {} ({})",
            sys_info::os_type().unwrap_or_else(|_| "Unknown".to_string()),
            sys_info::os_release().unwrap_or_else(|_| "Unknown".to_string()),
            std::env::consts::ARCH
        ),
        String::new(),
        format!("App ident: {}", crate::config::app_ident()),
        format!("Server address: {}", crate::config::server_host()),
        format!("TLS: {}", on_off(crate::config::current_server_uses_tls())),
        format!(
            "Server authentication: {}{}",
            on_off(auth.enabled),
            if auth.enabled && !auth.active {
                " (no credentials in effect)"
            } else {
                ""
            }
        ),
        format!(
            "Configuration loaded: {}",
            yes_no(crate::config::is_initialized())
        ),
        String::new(),
        health.link_line().to_string(),
    ];
    if let Some(failure) = crate::global_app_handle::app_link_failure() {
        lines.push(format!(
            "Last connection failure: {} ({})",
            failure.text, failure.kind
        ));
    }
    lines.extend([
        format!("Readers: {}", health.readers),
        format!(
            "Racks: {} ({} disconnected)",
            health.racks,
            health.racks_down.len()
        ),
        format!(
            "Cards: {} configured, {} inserted, {} online, {} unknown, {} refused by the server",
            health.cards_configured,
            health.cards_inserted,
            health.cards_online,
            health.cards_unknown,
            health.cards_unserved
        ),
        format!(
            "Attention: {} ({} expiring, {} expired, {} with a failed authentication, {} with a wrong card number, {} slots in error)",
            health.attention,
            health.cards_expiring,
            health.cards_expired,
            health.cards_auth_failed,
            health.cards_wrong_number,
            health.slot_errors
        ),
        format!(
            "Problems of this computer: {}",
            if health.problems.is_empty() {
                "none".to_string()
            } else {
                health.problems.join(", ")
            }
        ),
        String::new(),
        format!(
            "Data folder: {} ({})",
            crate::app_paths::dir().display(),
            crate::app_paths::origin().as_str()
        ),
        format!(
            "Log folder: {}",
            crate::logger::log_dir_path().display()
        ),
    ]);
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn yes_no(yes: bool) -> &'static str {
    if yes {
        "yes"
    } else {
        "no"
    }
}

/// Writes `tba-diagnostics-<time>.zip` into `dir`: the summary, the
/// configuration without its password and the log of the last `LOG_DAYS`
/// days. Written under a temporary name and renamed, so a failed write
/// leaves no half archive behind.
fn write_archive(dir: &Path) -> Result<PathBuf, String> {
    let config = crate::config::app_dir()
        .ok()
        .map(|dir| dir.join("config.yaml"))
        .and_then(|path| std::fs::read_to_string(path).ok());
    let name = format!(
        "tba-diagnostics-{}.zip",
        Local::now().format("%Y%m%d-%H%M%S")
    );
    write_archive_as(dir, &name, &summary(), config.as_deref(), |out| {
        let cutoff = Local::now().naive_local() - Duration::days(LOG_DAYS);
        crate::logs_upload::write_log_slice(cutoff, out).map(|_| ())
    })
}

/// `write_archive` with its parts handed in.
fn write_archive_as(
    dir: &Path,
    name: &str,
    summary: &str,
    config: Option<&str>,
    write_log: impl FnOnce(&mut zip::ZipWriter<std::fs::File>) -> Result<(), String>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(name);
    let partial = dir.join(format!("{name}.part"));
    let written = (|| {
        let file = std::fs::File::create(&partial)
            .map_err(|e| format!("cannot create {}: {e}", partial.display()))?;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let zip_error = |e: zip::result::ZipError| format!("cannot write the archive: {e}");
        let io_error = |e: std::io::Error| format!("cannot write the archive: {e}");

        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("summary.txt", options)
            .map_err(zip_error)?;
        writer.write_all(summary.as_bytes()).map_err(io_error)?;
        if let Some(config) = config {
            writer
                .start_file("config.yaml", options)
                .map_err(zip_error)?;
            writer
                .write_all(redact_passwords(config).as_bytes())
                .map_err(io_error)?;
        }
        writer.start_file("log.txt", options).map_err(zip_error)?;
        write_log(&mut writer)?;
        writer.finish().map_err(zip_error)?;
        std::fs::rename(&partial, &path).map_err(|e| format!("cannot save {}: {e}", path.display()))
    })();
    match written {
        Ok(()) => Ok(path),
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tba-diagnostics-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> String {
        let mut content = String::new();
        std::io::Read::read_to_string(&mut archive.by_name(name).expect(name), &mut content)
            .expect("readable entry");
        content
    }

    #[test]
    fn passwords_are_blanked_wherever_they_stand() {
        let config = "ident: TBA0000000000001\nserver:\n  host: mqtt.example.com:8883\n  username: tba\n  password: s3cret:with:colons\n  password : spaced\ncards:\n  AAAA000000000001:\n    name: password: not a key\n";
        let redacted = redact_passwords(config);
        assert!(!redacted.contains("s3cret"));
        assert!(!redacted.contains("spaced"));
        assert_eq!(redacted.matches("  password: <redacted>\n").count(), 2);
        // everything else is kept as written
        assert!(redacted.contains("  username: tba\n"));
        assert!(redacted.contains("    name: password: not a key\n"));
        assert!(redacted.starts_with("ident: TBA0000000000001\n"));
    }

    #[test]
    fn appimage_paths_are_dropped_from_a_variable() {
        let appdir = "/tmp/.mount_tbaXYZ";
        assert_eq!(
            without_appdir("/tmp/.mount_tbaXYZ/usr/lib:/usr/lib:/opt/lib", appdir).as_deref(),
            Some("/usr/lib:/opt/lib")
        );
        assert_eq!(without_appdir("/tmp/.mount_tbaXYZ/usr/lib", appdir), None);
        assert_eq!(
            without_appdir("/usr/lib::/tmp/.mount_tbaXYZ/lib", appdir).as_deref(),
            Some("/usr/lib")
        );
    }

    #[test]
    fn the_archive_holds_the_summary_the_redacted_config_and_the_log() {
        let dir = scratch_dir("archive");
        let path = write_archive_as(
            &dir,
            "tba-diagnostics-test.zip",
            "summary text\n",
            Some("server:\n  password: secret\n"),
            |out| out.write_all(b"log line\n").map_err(|e| e.to_string()),
        )
        .expect("archive written");
        assert_eq!(path, dir.join("tba-diagnostics-test.zip"));
        assert!(!dir.join("tba-diagnostics-test.zip.part").exists());

        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&path).expect("open")).expect("valid zip");
        assert_eq!(entry(&mut archive, "summary.txt"), "summary text\n");
        assert_eq!(
            entry(&mut archive, "config.yaml"),
            "server:\n  password: <redacted>\n"
        );
        assert_eq!(entry(&mut archive, "log.txt"), "log line\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_config_is_left_out_and_a_failed_log_leaves_no_file() {
        let dir = scratch_dir("partial");
        let path = write_archive_as(&dir, "ok.zip", "s\n", None, |_| Ok(())).expect("written");
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(&path).expect("open")).expect("valid zip");
        assert!(archive.by_name("config.yaml").is_err());
        assert_eq!(entry(&mut archive, "log.txt"), "");

        let failed = write_archive_as(&dir, "bad.zip", "s\n", None, |_| {
            Err("log slice is too big".to_string())
        });
        assert_eq!(failed.unwrap_err(), "log slice is too big");
        assert!(!dir.join("bad.zip").exists());
        assert!(!dir.join("bad.zip.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_summary_names_the_version_and_the_station() {
        let text = summary();
        assert!(text.starts_with(&format!(
            "Tacho Bridge Application {}\n",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(text.contains("\nServer: "));
        assert!(text.contains("\nCards: "));
        assert!(text.contains("\nLog folder: "));
        assert!(!text.to_lowercase().contains("password"));
    }
}
