//! One backend per user. The headless run and the window application share
//! the config, the readers, the rack COM port and the MQTT client ids: two at
//! once disconnect each other on the broker and interleave their card
//! exchanges. The window application's second launch is already stopped by
//! the single-instance plugin, but a headless run never builds Tauri, so both
//! modes also take this OS file lock in the app folder. The OS releases it
//! when the process ends, so a crash never leaves it behind.
//!
//! Taken before the logger starts: a second instance must not rotate the log
//! the first one writes.

use std::fs::{File, OpenOptions, TryLockError};
use std::sync::OnceLock;

/// Name of the lock file in the app folder.
const LOCK_FILE: &str = ".instance.lock";

/// The open lock file, held for the life of the process.
static LOCK: OnceLock<File> = OnceLock::new();

/// What the claim found, kept for the log (the logger starts after it).
static OUTCOME: OnceLock<Claim> = OnceLock::new();

/// The result of `claim`.
#[derive(Clone, Debug, PartialEq)]
pub enum Claim {
    /// This process runs the backend.
    Acquired,
    /// Another instance runs the backend.
    HeldElsewhere,
    /// The lock could not be taken (the app folder is not reachable yet, or
    /// the file system has no locks): the backend runs without it.
    Unavailable(String),
}

/// Takes the instance lock for this process. Called once, first thing.
pub fn claim() -> Claim {
    let outcome = OUTCOME.get_or_init(|| {
        let dir = match crate::config::app_dir() {
            Ok(dir) => dir,
            Err(e) => return Claim::Unavailable(e.to_string()),
        };
        claim_in(&dir.join(LOCK_FILE))
    });
    outcome.clone()
}

/// Takes the lock on `path`, keeping the file open on success.
fn claim_in(path: &std::path::Path) -> Claim {
    let file = match OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    {
        Ok(file) => file,
        Err(e) => return Claim::Unavailable(e.to_string()),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = LOCK.set(file);
            Claim::Acquired
        }
        Err(TryLockError::WouldBlock) => Claim::HeldElsewhere,
        Err(TryLockError::Error(e)) => Claim::Unavailable(e.to_string()),
    }
}

/// Logs the claim once the logger is up.
pub fn log_claim() {
    match OUTCOME.get() {
        Some(Claim::Unavailable(e)) => log::warn!(
            "[INSTANCE] status=lock_unavailable err=\"{}\" hint=\"a second instance would not be detected\"",
            e
        ),
        Some(Claim::Acquired) => log::debug!("[INSTANCE] status=lock_acquired"),
        Some(Claim::HeldElsewhere) | None => {}
    }
}

/// What a second instance says. Shown in the window, and printed by a
/// headless run.
pub const HELD_ELSEWHERE_MESSAGE: &str = "Another Tacho Bridge instance is already running for \
     this user (possibly a headless one started with --headless). This instance does not \
     serve any cards. Stop the other instance and start the application again.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_claim_of_the_same_file_finds_it_held() {
        let dir = std::env::temp_dir().join(format!("tba-instance-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOCK_FILE);
        let first = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .unwrap();
        first.try_lock().unwrap();
        // `claim_in` keeps a successful lock in the process-wide static, so
        // the held file is taken by hand above and only the second claim
        // goes through it.
        assert_eq!(claim_in(&path), Claim::HeldElsewhere);
        drop(first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreachable_folder_is_reported_not_fatal() {
        let path = std::env::temp_dir()
            .join(format!("tba-instance-missing-{}", std::process::id()))
            .join("nested")
            .join(LOCK_FILE);
        assert!(matches!(claim_in(&path), Claim::Unavailable(_)));
    }
}
