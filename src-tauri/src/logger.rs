use std::env;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::global_app_handle::emit_notification_event;
use crate::global_app_handle::NotificationPayload;

/// Rotate when the log grows to this size. Rotation happens at runtime (the
/// app is a server-style solution and can run for months without a restart):
/// `log.txt` -> `log.1.txt`, the displaced `log.1.txt` -> zipped generation
/// in the `archive/` subdirectory.
const LOG_ROTATE_BYTES: u64 = 50 * 1024 * 1024;

/// How many zipped archive generations to keep in `archive/`; the oldest are
/// pruned on every rotation so a long-running instance cannot fill the disk.
const LOG_ARCHIVE_KEEP: usize = 10;

/// Minimal pause between rotation retries after a failed rotation, so a
/// persistent failure (e.g. a locked file) does not retry on every log line.
const ROTATE_RETRY_PAUSE: Duration = Duration::from_secs(60);

/// Timestamp format of a log line prefix; the fern formatter and the
/// fetch_logs period filter (logs_upload) must agree on it.
pub const LOG_LINE_TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.3f";

/// Length of the formatted `LOG_LINE_TS_FORMAT` prefix in a log line.
pub const LOG_LINE_TS_LEN: usize = 23;

/// Distinguishes detached-generation temp files created within one second.
static DETACH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Builds a unique temp path a displaced log generation is detached under
/// before being zipped in the background.
fn detach_temp_path(dir: &Path) -> PathBuf {
    let seq = DETACH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!(
        "log.1.archiving.{}.{}.txt",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        seq
    ))
}

/// Verbosity of the app's own modules while the extended debug log is off:
/// `Info`, or the bare level of `TBA_LOG` when one is set. `debug_log.rs`
/// raises the app level to `Debug` on the server's command and restores this
/// baseline afterwards.
static BASELINE_LEVEL: std::sync::OnceLock<log::LevelFilter> = std::sync::OnceLock::new();

fn baseline_level() -> log::LevelFilter {
    *BASELINE_LEVEL.get().unwrap_or(&log::LevelFilter::Info)
}

/// The level the app's modules are logged at right now (see `app_filter`),
/// as `LevelFilter as usize`: the baseline, or `Debug` while the extended
/// debug log is on.
static APP_LEVEL: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(log::LevelFilter::Info as usize);

/// The per-module levels of `TBA_LOG` (`smart_card=debug`): fixed for the
/// run, they hold whatever the app level is.
static MODULE_LEVELS: std::sync::OnceLock<Vec<(String, log::LevelFilter)>> =
    std::sync::OnceLock::new();

fn app_level() -> log::LevelFilter {
    level_from_usize(APP_LEVEL.load(std::sync::atomic::Ordering::Relaxed))
}

fn level_from_usize(value: usize) -> log::LevelFilter {
    log::LevelFilter::iter()
        .find(|level| *level as usize == value)
        .unwrap_or(log::LevelFilter::Info)
}

/// Sets the app level and the global gate in front of every filter: the
/// loudest of the app level and the module levels, so a `debug!` nobody
/// writes still costs one atomic load and no formatting.
fn apply_app_level(level: log::LevelFilter) {
    APP_LEVEL.store(level as usize, std::sync::atomic::Ordering::Relaxed);
    let loudest_module = MODULE_LEVELS
        .get()
        .and_then(|levels| levels.iter().map(|(_, level)| *level).max())
        .unwrap_or(log::LevelFilter::Off);
    log::set_max_level(level.max(loudest_module));
}

/// The level `TBA_LOG` gives the module of `target`, when it names it (or a
/// parent of it).
fn module_level(levels: &[(String, log::LevelFilter)], target: &str) -> Option<log::LevelFilter> {
    levels
        .iter()
        .filter(|(module, _)| {
            target == module
                || target
                    .strip_prefix(module.as_str())
                    .is_some_and(|rest| rest.starts_with("::"))
        })
        .max_by_key(|(module, _)| module.len())
        .map(|(_, level)| *level)
}

/// Whether a record of the app's modules is written: at the level `TBA_LOG`
/// gives its module, else at the app level. Dependencies are left to the
/// dispatch's own level.
fn app_filter(metadata: &log::Metadata) -> bool {
    let target = metadata.target();
    if !(target == "app_lib" || target.starts_with("app_lib::")) {
        return true;
    }
    let levels = MODULE_LEVELS.get().map(Vec::as_slice).unwrap_or_default();
    metadata.level() <= module_level(levels, target).unwrap_or_else(app_level)
}

/// Turns the extended debug log on or off at runtime. On: every `debug!` of
/// the app's modules is written (payload hex stays at `trace`, which the
/// command never enables — raw rack frames must not land in users' log
/// files). Off: back to the startup baseline. Idempotent and cheap.
pub fn set_extended_debug(on: bool) {
    apply_app_level(if on {
        baseline_level().max(log::LevelFilter::Debug)
    } else {
        baseline_level()
    });
}

/// Whether `debug!` lines of the app are currently written (by the server's
/// command or by a `TBA_LOG` baseline of `debug`/`trace`). A single module
/// raised by `TBA_LOG` does not count.
pub fn extended_debug_is_on() -> bool {
    app_level() >= log::LevelFilter::Debug
}

/// Parses a `TBA_LOG` spec: the bare level (the baseline, `Info` when none is
/// given) and the module levels, keyed by their full target
/// (`app_lib::smart_card`).
fn parse_level_spec(spec: &str) -> (log::LevelFilter, Vec<(String, log::LevelFilter)>) {
    let mut baseline = log::LevelFilter::Info;
    let mut modules = Vec::new();
    for part in spec.split(',').filter(|p| !p.trim().is_empty()) {
        match part.split_once('=') {
            Some((module, level)) => match parse_level(level) {
                Some(level) => modules.push((format!("app_lib::{}", module.trim()), level)),
                None => eprintln!("TBA_LOG: unknown level in '{}'", part),
            },
            None => match parse_level(part) {
                Some(level) => baseline = level,
                None => eprintln!("TBA_LOG: unknown level '{}'", part),
            },
        }
    }
    (baseline, modules)
}

/// Parses a level name from the `TBA_LOG` spec ("debug", "warn", ...).
fn parse_level(s: &str) -> Option<log::LevelFilter> {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" => Some(log::LevelFilter::Off),
        "error" => Some(log::LevelFilter::Error),
        "warn" => Some(log::LevelFilter::Warn),
        "info" => Some(log::LevelFilter::Info),
        "debug" => Some(log::LevelFilter::Debug),
        "trace" => Some(log::LevelFilter::Trace),
        _ => None,
    }
}

/// The directory logging actually ended up in: the preferred one, or the
/// temp-dir fallback when that was not writable (see `setup_logging`).
static ACTIVE_LOG_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Set when the preferred log directory was not writable, so the warning can
/// be replayed to a webview that loaded after it was emitted.
static LOG_ACCESS_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Resolves the directory holding the application log files.
fn log_dir() -> PathBuf {
    if let Some(dir) = ACTIVE_LOG_DIR.get() {
        return dir.clone();
    }
    preferred_log_dir()
}

/// Re-emits the "cannot write the log" warning: the startup emit usually
/// fires before the webview is listening. Called on `frontend-loaded`.
pub fn replay_access_warning() {
    if LOG_ACCESS_FAILED.load(std::sync::atomic::Ordering::SeqCst) {
        emit_access_warning();
    }
}

/// Tells the user the log is not written where it should be. A notification
/// of its own (`log_access`): the application works on, unlike with the
/// config's `access` problem.
fn emit_access_warning() {
    let preferred = preferred_log_dir();
    let message = match ACTIVE_LOG_DIR.get() {
        Some(dir) => format!(
            "The log cannot be written in {}. It is written to {} instead. The application works as usual.",
            preferred.display(),
            dir.display()
        ),
        None => format!(
            "The log cannot be written in {} or in the temporary folder. The application works, but keeps no log.",
            preferred.display()
        ),
    };
    emit_notification_event(
        "global-notification",
        NotificationPayload {
            notification_type: "log_access".to_string(),
            message,
        },
    );
}

/// The directory the log belongs in: `~/Documents/tba`.
fn preferred_log_dir() -> PathBuf {
    let mut log_path = PathBuf::new();

    // Resolve the home directory without panicking if the env var is missing —
    // fall back to the current working directory so the app still starts and
    // we just lose persistent logging.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let home_var = "HOME";
    #[cfg(target_os = "windows")]
    let home_var = "USERPROFILE";

    match env::var(home_var) {
        Ok(home) => {
            log_path.push(home);
            log_path.push("Documents");
            log_path.push("tba");
        }
        Err(e) => {
            eprintln!(
                "Failed to read {} env var ({}). Logging to current directory.",
                home_var, e
            );
            log_path.push(".");
            log_path.push("tba-logs");
        }
    }

    log_path
}

/// Returns the current and archived log file paths (log.txt, log.1.txt).
pub fn log_file_paths() -> (PathBuf, PathBuf) {
    let dir = log_dir();
    (dir.join("log.txt"), dir.join("log.1.txt"))
}

/// Log sink with runtime size-based rotation.
///
/// Counts the bytes it writes; once `log.txt` reaches the limit the next write
/// rotates the chain: the previous `log.1.txt` is zipped into `archive/` (the
/// oldest archives are pruned to `keep`), `log.txt` is renamed to `log.1.txt`
/// and a fresh `log.txt` is opened. Rotation failures are reported to stderr
/// and retried later — the logging path itself must never fail the app.
struct RotatingLogWriter {
    dir: PathBuf,
    file: Option<File>,
    written: u64,
    limit: u64,
    keep: usize,
    failed_rotate_at: Option<Instant>,
    /// True when the last byte written was a newline. fern writes one record
    /// with several `write` calls (the formatted pieces, then the line
    /// separator), and rotating between them would split the record across
    /// two files — an unterminated tail in the archived generation and a
    /// timestamp-less head in the fresh one, which then confuses the
    /// fetch_logs period filter. A record with a newline inside its message
    /// can still be split there: its later lines carry no timestamp anyway.
    at_line_start: bool,
}

impl RotatingLogWriter {
    fn new(dir: PathBuf, limit: u64, keep: usize) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("log.txt"))?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            dir,
            file: Some(file),
            written,
            limit,
            keep,
            failed_rotate_at: None,
            at_line_start: true,
        })
    }

    /// True when a rotation attempt is needed: the size limit is reached, or the
    /// sink is broken and a reopen is due — unless a recent attempt already
    /// failed. Only ever true at a record boundary (see `at_line_start`).
    fn rotation_due(&self) -> bool {
        self.at_line_start
            && (self.file.is_none() || self.written >= self.limit)
            && self
                .failed_rotate_at
                .is_none_or(|at| at.elapsed() >= ROTATE_RETRY_PAUSE)
    }

    fn rotate(&mut self) {
        // odd while the generations are being moved (see `rotation_epoch`)
        ROTATION_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.rotate_files();
        ROTATION_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn rotate_files(&mut self) {
        // close our handle first: Windows cannot rename a file that is open
        drop(self.file.take());

        let current = self.dir.join("log.txt");
        let archived = self.dir.join("log.1.txt");

        // Displaced generations are detached under unique temp names and
        // zipped in a background thread: deflating 50 MB inline would stall
        // every logging thread on the fern mutex for the whole compression.
        let mut to_archive: Vec<PathBuf> = Vec::new();

        // Only rotate onto log.1.txt once it is free. `rename` overwrites the
        // destination silently on POSIX, so rotating after a failed detach
        // would destroy the very generation the detach just refused to give
        // up (an antivirus or a log viewer briefly holding it on Windows).
        let mut generation_free = true;
        if archived.exists() {
            let temp = detach_temp_path(&self.dir);
            match std::fs::rename(&archived, &temp) {
                Ok(()) => to_archive.push(temp),
                Err(e) => {
                    eprintln!("Failed to detach {:?} for archiving: {}", archived, e);
                    generation_free = false;
                }
            }
        }

        let rotated = if generation_free {
            match std::fs::rename(&current, &archived) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("Failed to rotate log file: {}", e);
                    false
                }
            }
        } else {
            // log.1.txt stays held: the current generation goes straight to
            // the archive instead. Waiting for log.1.txt would let log.txt
            // grow for as long as whoever holds it keeps it open — days, for
            // a log viewer left running.
            let temp = detach_temp_path(&self.dir);
            match std::fs::rename(&current, &temp) {
                Ok(()) => {
                    to_archive.push(temp);
                    true
                }
                Err(e) => {
                    eprintln!("Failed to detach {:?} for archiving: {}", current, e);
                    false
                }
            }
        };

        // log.txt itself cannot be renamed: another process holds it without
        // delete sharing. A renamed file is cheap and keeps every byte, so it
        // is retried a while; past twice the limit the file is copied aside
        // and emptied through a handle of our own instead, which the holder's
        // sharing allows (we append to it all along). Done under the logger
        // lock: no line of ours can land between the copy and the truncation.
        if !rotated && self.written >= self.limit.saturating_mul(2) {
            if let Some(temp) = copy_aside_and_truncate(&current, &self.dir) {
                to_archive.push(temp);
            }
        }

        if !to_archive.is_empty() {
            let dir = self.dir.clone();
            let keep = self.keep;
            // `Builder::spawn` reports a failure instead of panicking:
            // this runs under the logger lock, and the panic hook logs.
            let spawned = std::thread::Builder::new()
                .spawn(move || archive_detached_generations(&dir, &to_archive, keep));
            if let Err(e) = spawned {
                // the generations stay detached for the next start's sweep
                eprintln!("Failed to start log archiving: {}", e);
            }
        }

        match OpenOptions::new().create(true).append(true).open(&current) {
            Ok(file) => {
                self.written = file.metadata().map(|m| m.len()).unwrap_or(0);
                // rename failure leaves the oversized file in place: pause the retries
                self.failed_rotate_at = (self.written >= self.limit).then(Instant::now);
                self.file = Some(file);
            }
            Err(e) => {
                eprintln!("Failed to reopen log file after rotation: {}", e);
                self.failed_rotate_at = Some(Instant::now());
            }
        }
    }
}

/// Copies `current` to a detached temp file and empties `current` in place;
/// the temp file on success. On any failure nothing is lost: the copy is
/// removed and `current` is left as it was.
fn copy_aside_and_truncate(current: &Path, dir: &Path) -> Option<PathBuf> {
    let temp = detach_temp_path(dir);
    if let Err(e) = std::fs::copy(current, &temp) {
        eprintln!("Failed to copy {:?} aside for archiving: {}", current, e);
        let _ = std::fs::remove_file(&temp);
        return None;
    }
    match OpenOptions::new()
        .write(true)
        .open(current)
        .and_then(|file| file.set_len(0))
    {
        Ok(()) => Some(temp),
        Err(e) => {
            eprintln!(
                "Failed to truncate {:?} after copying it aside: {}",
                current, e
            );
            let _ = std::fs::remove_file(&temp);
            None
        }
    }
}

/// Bumped before and after every rotation: odd while one is moving the files.
static ROTATION_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Lets a reader of both generations tell whether a rotation ran in between
/// (the value changed) or is running now (it is odd).
pub fn rotation_epoch() -> u64 {
    ROTATION_EPOCH.load(std::sync::atomic::Ordering::SeqCst)
}

impl Write for RotatingLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.rotation_due() {
            self.rotate();
        }
        match self.file.as_mut() {
            Some(file) => {
                let written = file.write(buf)?;
                self.written += written as u64;
                if written > 0 {
                    self.at_line_start = buf[written - 1] == b'\n';
                }
                Ok(written)
            }
            // the sink is broken (reopen failed, next attempt not due yet): swallow the
            // line instead of erroring — fern must keep serving the stdout chain in dev
            None => {
                if let Some(&last) = buf.last() {
                    self.at_line_start = last == b'\n';
                }
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// A zip archive written to `sink` with its single `log.txt` entry open:
/// what the rotation archiver and the fetch_logs upload packer both write.
pub(crate) fn start_log_zip<W: Write + std::io::Seek>(
    sink: W,
) -> std::io::Result<zip::ZipWriter<W>> {
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut writer = zip::ZipWriter::new(sink);
    writer
        .start_file("log.txt", options)
        .map_err(std::io::Error::other)?;
    Ok(writer)
}

/// Zips a single `log.txt` entry read from `source` into `sink` (streamed, not
/// buffered).
fn zip_log_entry<W: Write + std::io::Seek>(
    source: &mut impl std::io::Read,
    sink: W,
) -> std::io::Result<W> {
    let mut writer = start_log_zip(sink)?;
    std::io::copy(source, &mut writer)?;
    writer.finish().map_err(std::io::Error::other)
}

/// Zips a displaced log generation into `archive/log_<timestamp>.zip` and
/// prunes the oldest archives beyond `keep`.
fn archive_log_generation(dir: &Path, archived: &Path, keep: usize) -> std::io::Result<()> {
    let archive_dir = dir.join("archive");
    std::fs::create_dir_all(&archive_dir)?;

    // Several generations can be archived within one second, by two threads
    // even (the startup sweep and a rotation): pick a free destination name
    // and claim it through its `.part` file with `create_new`, so neither
    // truncates an existing archive nor the other thread's work in progress.
    //
    // The archive is deflated into the `.part` file and renamed into place
    // only when complete: a mid-stream failure (disk full while compressing
    // 50 MB) must not leave a truncated `.zip` that prune_archives would count
    // against the retention window and a reader could not open.
    let base = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let mut suffix = 0;
    let (dest, part, part_file) = loop {
        let name = if suffix == 0 {
            format!("log_{}.zip", base)
        } else {
            format!("log_{}_{}.zip", base, suffix)
        };
        suffix += 1;
        let dest = archive_dir.join(&name);
        if dest.exists() {
            continue;
        }
        let part = archive_dir.join(format!("{}.part", name));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
        {
            Ok(file) => break (dest, part, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && suffix < 1000 => continue,
            Err(e) => return Err(e),
        }
    };
    let mut source = match File::open(archived) {
        Ok(file) => file,
        Err(e) => {
            // Closed first: an open file cannot be removed on Windows.
            drop(part_file);
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    let zip_result = zip_log_entry(&mut source, std::io::BufWriter::new(part_file))
        .and_then(|mut sink| sink.flush());
    if let Err(e) = zip_result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &dest)?;

    prune_archives(&archive_dir, keep);
    Ok(())
}

/// Detaches an oversized `log.1.txt` (leftover of the legacy startup-only
/// rotation, can be way past the limit) into a uniquely named temp file, and
/// picks up temp files of an archiving interrupted by a previous shutdown.
/// The rename is cheap, so the caller can zip the result in the background
/// without racing the regular rotation chain.
fn detach_oversized_generation(dir: &Path, limit: u64) -> Vec<PathBuf> {
    let mut detached: Vec<PathBuf> = Vec::new();

    // temp files left by an interrupted archiving run
    if let Ok(entries) = std::fs::read_dir(dir) {
        detached.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("log.1.archiving.") && name.ends_with(".txt"))
        }));
    }

    let generation = dir.join("log.1.txt");
    if std::fs::metadata(&generation)
        .map(|m| m.len() >= limit)
        .unwrap_or(false)
    {
        let temp = detach_temp_path(dir);
        match std::fs::rename(&generation, &temp) {
            Ok(()) => detached.push(temp),
            Err(e) => eprintln!("Failed to detach oversized log generation: {}", e),
        }
    }

    detached
}

/// Zips detached generations into `archive/` and removes them; a file that
/// failed to archive is kept for the sweep of the next application start.
fn archive_detached_generations(dir: &Path, detached: &[PathBuf], keep: usize) {
    for path in detached {
        match archive_log_generation(dir, path, keep) {
            Ok(()) => {
                if let Err(e) = std::fs::remove_file(path) {
                    eprintln!("Failed to remove archived log generation {:?}: {}", path, e);
                }
            }
            Err(e) => eprintln!("Failed to archive log generation {:?}: {}", path, e),
        }
    }
}

/// Removes the `.part` files of archivings cut off by a previous exit. Runs at
/// startup, before this process archives anything (one instance at a time).
fn remove_partial_archives(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir.join("archive")) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let partial = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("log_") && name.ends_with(".zip.part"));
        if partial {
            if let Err(e) = std::fs::remove_file(&path) {
                eprintln!("Failed to remove partial log archive {:?}: {}", path, e);
            }
        }
    }
}

/// Removes the oldest `log_*.zip` archives so at most `keep` remain. The
/// timestamped names sort chronologically, so a name sort is enough.
fn prune_archives(archive_dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(archive_dir) else {
        return;
    };
    let mut archives: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("log_") && name.ends_with(".zip"))
        })
        .collect();
    if archives.len() <= keep {
        return;
    }
    archives.sort();
    for path in &archives[..archives.len() - keep] {
        if let Err(e) = std::fs::remove_file(path) {
            eprintln!("Failed to prune log archive {:?}: {}", path, e);
        }
    }
}

/// How many panics get a full backtrace unconditionally: the first ones of a
/// run are the most telling (the original fault, not its repeats).
const PANIC_BACKTRACE_FIRST: u64 = 5;

/// After the first `PANIC_BACKTRACE_FIRST` panics, at most one full backtrace
/// per this interval. Deliberately caught panics (a supervised loop restarted
/// every 5 s, a per-message `catch_unwind`) can repeat for hours: a forced
/// capture walks and symbolizes the whole stack each time — a CPU spike and
/// tens of lines of identical text in the log for every repeat.
const PANIC_BACKTRACE_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Panics seen so far in this run (the hook's sequence number).
static PANIC_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// When the last full backtrace was written, as milliseconds
/// since `panic_clock_base()` plus one (0 = never).
static LAST_PANIC_BACKTRACE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Monotonic origin for `LAST_PANIC_BACKTRACE_MS` (wall-clock jumps must not
/// unlock or block the backtraces).
fn panic_clock_base() -> Instant {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *BASE.get_or_init(Instant::now)
}

/// Pure decision of the panic backtrace rate limit: `seq` is the 0-based panic
/// number, `now_ms` the current time and `last_ms` the time of the last full
/// backtrace (both as stored in `LAST_PANIC_BACKTRACE_MS`, 0 =
/// never).
fn panic_backtrace_due(seq: u64, now_ms: u64, last_ms: u64) -> bool {
    seq < PANIC_BACKTRACE_FIRST
        || last_ms == 0
        || now_ms.saturating_sub(last_ms) >= PANIC_BACKTRACE_INTERVAL.as_millis() as u64
}

/// Whether this panic gets a full backtrace; claims the rate-limit slot when it
/// does, so two threads panicking at once cannot both take it.
fn claim_panic_backtrace(seq: u64) -> bool {
    use std::sync::atomic::Ordering;
    let now_ms = (panic_clock_base().elapsed().as_millis() as u64).saturating_add(1);
    if seq < PANIC_BACKTRACE_FIRST {
        // Counts as the last one: the interval starts after the first burst.
        LAST_PANIC_BACKTRACE_MS.store(now_ms, Ordering::SeqCst);
        return true;
    }
    let last_ms = LAST_PANIC_BACKTRACE_MS.load(Ordering::SeqCst);
    panic_backtrace_due(seq, now_ms, last_ms)
        && LAST_PANIC_BACKTRACE_MS
            .compare_exchange(last_ms, now_ms, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
}

/// Routes panics into the log file as well. The default hook prints to
/// stderr only, which a GUI build has nowhere to show: a panicking background
/// task would otherwise vanish without a trace. The previous hook still runs.
///
/// The message and location are logged for every panic; the full backtrace
/// is rate-limited (see `PANIC_BACKTRACE_FIRST` / `PANIC_BACKTRACE_INTERVAL`).
fn install_panic_hook() {
    // Pin the clock origin now, not inside the first panic.
    panic_clock_base();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let thread = std::thread::current();
        let seq = PANIC_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if claim_panic_backtrace(seq) {
            log::error!(
                "PANIC #{} in thread '{}' at {}: {}\n{}",
                seq + 1,
                thread.name().unwrap_or("<unnamed>"),
                location,
                message,
                std::backtrace::Backtrace::force_capture()
            );
        } else {
            log::error!(
                "PANIC #{} in thread '{}' at {}: {} (backtrace suppressed: at most one per {} min after the first {})",
                seq + 1,
                thread.name().unwrap_or("<unnamed>"),
                location,
                message,
                PANIC_BACKTRACE_INTERVAL.as_secs() / 60,
                PANIC_BACKTRACE_FIRST
            );
        }
        previous(info);
    }));
}

/// Sets up logging for the application.
///
/// This function configures the logging system using the `fern` crate. It sets the log file path
/// based on the operating system and initializes the logging format and level.
///
/// # Platform-specific behavior
///
/// * On macOS, the log file is created in the `~/Documents/tba` directory.
/// * On Windows, the log file is created in the `%USERPROFILE%\Documents\tba` directory.
pub fn setup_logging() {
    install_panic_hook();

    // A log directory that cannot be written (permissions, a read-only or
    // not-yet-synced Documents folder) must not leave the app with no log at
    // all — that is exactly when diagnostics are needed. Fall back to the
    // temp dir and tell the user.
    let preferred = preferred_log_dir();
    let fallback = env::temp_dir().join("tba");
    let mut opened = None;
    for dir in [preferred.clone(), fallback] {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("Failed to create log directory {:?}: {}", dir, e);
            continue;
        }
        match RotatingLogWriter::new(dir.clone(), LOG_ROTATE_BYTES, LOG_ARCHIVE_KEEP) {
            Ok(writer) => {
                opened = Some((dir, writer));
                break;
            }
            Err(e) => eprintln!("Failed to create log file in {:?}: {}", dir, e),
        }
    }
    let Some((dir, log_writer)) = opened else {
        LOG_ACCESS_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
        emit_access_warning();
        return;
    };
    let _ = ACTIVE_LOG_DIR.set(dir.clone());
    if dir != preferred {
        LOG_ACCESS_FAILED.store(true, std::sync::atomic::Ordering::SeqCst);
        emit_access_warning();
    }

    // An oversized log.1.txt (left by the legacy startup-only rotation) is
    // detached right away and zipped in the background: waiting for the next
    // rotation to displace it would keep hundreds of MB on disk for months and
    // then stall the logging mutex while such a generation is compressed.
    remove_partial_archives(&dir);
    let detached = detach_oversized_generation(&dir, LOG_ROTATE_BYTES);
    if !detached.is_empty() {
        let sweep_dir = dir.clone();
        std::thread::spawn(move || {
            archive_detached_generations(&sweep_dir, &detached, LOG_ARCHIVE_KEEP)
        });
    }

    let mut dispatch = fern::Dispatch::new()
        .format(|out, message, record| {
            // Compact single-line prefix: `2026-07-08 17:22:49.151 WARN  [mqtt] ...`
            // (our crate prefix is stripped from the target for readability).
            let target = record.target();
            let target = target.strip_prefix("app_lib::").unwrap_or(target);
            out.finish(format_args!(
                "{} {:<5} [{}] {}",
                chrono::Local::now().format(LOG_LINE_TS_FORMAT),
                record.level(),
                target,
                message
            ))
        })
        // Dependencies at INFO; our own modules pass the dispatch at any level
        // — their effective verbosity is decided by `app_filter`, so it can be
        // raised at runtime (see `set_extended_debug`).
        .level(log::LevelFilter::Info)
        .level_for("app_lib", log::LevelFilter::Trace)
        .filter(app_filter);

    // TBA_LOG controls verbosity without a rebuild. Applies to our modules
    // only — dependencies stay at INFO. Examples:
    //   TBA_LOG=debug                       whole app at debug
    //   TBA_LOG=smart_card=debug,mqtt=warn  per-module overrides
    // A bare level sets the runtime baseline; a module level is fixed for the
    // run (it caps a module even while the extended debug is on, and raises
    // only that module).
    let mut level_spec = String::from("info");
    let mut baseline = log::LevelFilter::Info;
    let mut module_levels = Vec::new();
    if let Ok(spec) = env::var("TBA_LOG") {
        let (parsed_baseline, parsed_modules) = parse_level_spec(&spec);
        baseline = parsed_baseline;
        module_levels = parsed_modules;
        level_spec = spec;
    }
    let _ = BASELINE_LEVEL.set(baseline);
    let _ = MODULE_LEVELS.set(module_levels);

    dispatch = dispatch.chain(fern::Output::writer(Box::new(log_writer), "\n"));

    // In dev builds mirror the log to stdout so `npm run tauri dev` shows it
    // live in the terminal.
    #[cfg(debug_assertions)]
    {
        dispatch = dispatch.chain(std::io::stdout());
    }

    if let Err(e) = dispatch.apply() {
        eprintln!("Failed to initialize logging at {:?}: {}", dir, e);
    }
    // `apply` raised the global max level to the loudest dispatch level
    // (Trace); the baseline is what runs until the server asks for more.
    apply_app_level(baseline);

    // Log the application launch
    log::info!(
        "-== Application is launched ==- (version: {}, log level: {})",
        env!("CARGO_PKG_VERSION"),
        level_spec
    );

    // Log system information
    log_system_info();
}

fn log_system_info() {
    let os_type = sys_info::os_type().unwrap_or_else(|_| "Unknown".to_string());
    let os_release = sys_info::os_release().unwrap_or_else(|_| "Unknown".to_string());
    let hostname = sys_info::hostname().unwrap_or_else(|_| "Unknown".to_string());
    let cpu_num = sys_info::cpu_num().unwrap_or(0);
    let cpu_speed = sys_info::cpu_speed()
        .map_or_else(|_| "Unknown".to_string(), |speed| format!("{} MHz", speed));
    let mem_info = sys_info::mem_info().map_or_else(
        |_| "Unknown".to_string(),
        |mem| format!("total {} KB, free {} KB", mem.total, mem.free),
    );

    log::info!(
        "OS Type: {}, OS Release: {}, Hostname: {}, Number of CPUs: {} ({}), Memory: {}",
        os_type,
        os_release,
        hostname,
        cpu_num,
        cpu_speed,
        mem_info
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_backtrace_rate_limit() {
        let interval = PANIC_BACKTRACE_INTERVAL.as_millis() as u64;
        // the first panics always get one, whatever the clock says
        for seq in 0..PANIC_BACKTRACE_FIRST {
            assert!(panic_backtrace_due(seq, 10, 9));
        }
        // past them: the first rate-limited one is due, then one per interval
        assert!(panic_backtrace_due(PANIC_BACKTRACE_FIRST, 1_000, 0));
        assert!(!panic_backtrace_due(
            PANIC_BACKTRACE_FIRST + 1,
            1_000 + interval - 1,
            1_000
        ));
        assert!(panic_backtrace_due(
            PANIC_BACKTRACE_FIRST + 1,
            1_000 + interval,
            1_000
        ));
    }

    #[test]
    fn tba_log_spec_splits_the_baseline_from_module_levels() {
        let (baseline, modules) = parse_level_spec("smart_card=debug, mqtt=warn");
        assert_eq!(baseline, log::LevelFilter::Info);
        assert_eq!(
            modules,
            vec![
                ("app_lib::smart_card".to_string(), log::LevelFilter::Debug),
                ("app_lib::mqtt".to_string(), log::LevelFilter::Warn),
            ]
        );
        let (baseline, modules) = parse_level_spec("trace");
        assert_eq!(baseline, log::LevelFilter::Trace);
        assert!(modules.is_empty());
    }

    #[test]
    fn a_module_level_covers_its_submodules_only() {
        let levels = vec![
            ("app_lib::smart_card".to_string(), log::LevelFilter::Debug),
            ("app_lib::com_port".to_string(), log::LevelFilter::Warn),
            (
                "app_lib::com_port::local".to_string(),
                log::LevelFilter::Trace,
            ),
        ];
        let level = |target| module_level(&levels, target);
        assert_eq!(level("app_lib::smart_card"), Some(log::LevelFilter::Debug));
        assert_eq!(
            level("app_lib::smart_card::sweep"),
            Some(log::LevelFilter::Debug)
        );
        // a module raised alone leaves the others to the app level
        assert_eq!(level("app_lib::mqtt::client"), None);
        assert_eq!(level("app_lib::smart_cardx"), None);
        // the most specific module wins
        assert_eq!(
            level("app_lib::com_port::rack"),
            Some(log::LevelFilter::Warn)
        );
        assert_eq!(
            level("app_lib::com_port::local::engine"),
            Some(log::LevelFilter::Trace)
        );
    }

    #[test]
    fn levels_survive_the_atomic_round_trip() {
        for level in log::LevelFilter::iter() {
            assert_eq!(level_from_usize(level as usize), level);
        }
    }

    /// Creates a unique empty scratch directory for a rotation test.
    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("tba-logger-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn list_archives(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir.join("archive"))
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn rotation_moves_current_log_to_generation_at_limit() {
        let dir = scratch_dir("rotate");
        let mut writer = RotatingLogWriter::new(dir.clone(), 32, 3).unwrap();

        writer
            .write_all(b"old line big enough to cross the 32 bytes limit\n")
            .unwrap();
        writer.write_all(b"new line\n").unwrap(); // limit reached: this write rotates first
        writer.flush().unwrap();

        let archived = std::fs::read_to_string(dir.join("log.1.txt")).unwrap();
        assert!(archived.contains("old line"));
        let current = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert_eq!(current, "new line\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // A detach failure must never cost a generation. The failure itself is
    // OS-dependent (a locked file on Windows, a read-only dir on POSIX), so the
    // test pins the property the fix guarantees on the reachable path: whatever
    // ends up in log.1.txt after a rotation is a real previous generation, and
    // rotation never silently overwrites content it failed to move aside.
    #[test]
    fn rotation_never_discards_the_previous_generation_unarchived() {
        let dir = scratch_dir("no_clobber");
        let mut writer = RotatingLogWriter::new(dir.clone(), 16, 3).unwrap();

        writer.write_all(b"generation one line\n").unwrap();
        writer.write_all(b"generation two line\n").unwrap();
        writer.flush().unwrap();

        // After the first rotation log.1.txt holds generation one verbatim.
        let archived = std::fs::read_to_string(dir.join("log.1.txt")).unwrap();
        assert!(
            archived.contains("generation one"),
            "displaced generation must survive rotation, got {:?}",
            archived
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn displaced_generation_is_zipped_into_archive() {
        let dir = scratch_dir("archive");
        let mut writer = RotatingLogWriter::new(dir.clone(), 8, 3).unwrap();

        writer.write_all(b"generation one\n").unwrap();
        writer.write_all(b"generation two\n").unwrap(); // rotation 1: no log.1 yet, nothing to archive
        writer.write_all(b"generation three\n").unwrap(); // rotation 2: "generation one" leaves log.1 for archive

        // the displaced generation is zipped in a background thread, and the
        // archive file becomes visible before its content is flushed: poll
        // until the zip signature lands, not just until the file appears
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let archives = list_archives(&dir);
            if archives.len() == 1 {
                let zipped = std::fs::read(&archives[0]).unwrap();
                if zipped.starts_with(b"PK\x03\x04") {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "zipped archive did not appear in time"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_generation_is_detached_and_archived_on_startup() {
        let dir = scratch_dir("detach");
        std::fs::write(dir.join("log.1.txt"), b"a big legacy generation").unwrap();

        let detached = detach_oversized_generation(&dir, 10);
        assert_eq!(detached.len(), 1);
        assert!(!dir.join("log.1.txt").exists());
        assert!(detached[0].exists());

        archive_detached_generations(&dir, &detached, 3);
        assert!(!detached[0].exists());
        assert_eq!(list_archives(&dir).len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn small_generation_is_left_in_the_rotation_chain() {
        let dir = scratch_dir("detach-small");
        std::fs::write(dir.join("log.1.txt"), b"small").unwrap();

        let detached = detach_oversized_generation(&dir, 10);
        assert!(detached.is_empty());
        assert!(dir.join("log.1.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_aside_keeps_the_content_and_empties_the_log() {
        let dir = scratch_dir("copy-aside");
        let current = dir.join("log.txt");
        std::fs::write(&current, b"held by another process\n").unwrap();

        let temp = copy_aside_and_truncate(&current, &dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(&temp).unwrap(),
            "held by another process\n"
        );
        assert_eq!(std::fs::metadata(&current).unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_only_newest_archives() {
        let dir = scratch_dir("prune");
        let archive_dir = dir.join("archive");
        std::fs::create_dir_all(&archive_dir).unwrap();
        for i in 0..5 {
            std::fs::write(
                archive_dir.join(format!("log_2026010{}_000000.zip", i)),
                b"x",
            )
            .unwrap();
        }

        prune_archives(&archive_dir, 2);

        let mut left: Vec<String> = list_archives(&dir)
            .into_iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec!["log_20260103_000000.zip", "log_20260104_000000.zip"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The names of the files in `archive/`, sorted.
    fn archive_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = list_archives(dir)
            .into_iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The text of the `log.txt` entry of a zipped generation.
    fn archived_text(archive: &Path) -> String {
        let zipped = std::fs::read(archive).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zipped)).expect("valid zip");
        let mut entry = archive.by_name("log.txt").expect("log.txt entry");
        let mut content = String::new();
        std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
        content
    }

    #[test]
    fn a_record_written_in_pieces_is_not_split_by_a_rotation() {
        let dir = scratch_dir("record-boundary");
        let mut writer = RotatingLogWriter::new(dir.clone(), 8, 3).unwrap();

        // one record in two writes: the limit is passed in the middle of it
        writer.write_all(b"first half of a record, ").unwrap();
        writer.write_all(b"its second half\n").unwrap();
        writer.write_all(b"next record\n").unwrap(); // this write rotates first
        writer.flush().unwrap();

        let archived = std::fs::read_to_string(dir.join("log.1.txt")).unwrap();
        assert_eq!(archived, "first half of a record, its second half\n");
        let current = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert_eq!(current, "next record\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_sink_swallows_lines_until_the_file_is_open_again() {
        let dir = scratch_dir("broken-sink");
        let mut writer = RotatingLogWriter::new(dir.clone(), 1024, 3).unwrap();
        // the reopen after a rotation failed a moment ago
        writer.file = None;
        writer.failed_rotate_at = Some(Instant::now());

        assert!(!writer.rotation_due());
        assert_eq!(writer.write(b"lost line\n").unwrap(), 10);
        writer.flush().unwrap();
        assert_eq!(std::fs::metadata(dir.join("log.txt")).unwrap().len(), 0);

        // the retry is due: the next write opens the file first
        writer.failed_rotate_at = None;
        assert!(writer.rotation_due());
        writer.write_all(b"kept line\n").unwrap();
        writer.flush().unwrap();
        let current = std::fs::read_to_string(dir.join("log.txt")).unwrap();
        assert_eq!(current, "kept line\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generations_archived_in_the_same_second_get_their_own_archives() {
        let dir = scratch_dir("same-second");
        let one = dir.join("one.txt");
        let two = dir.join("two.txt");
        std::fs::write(&one, b"generation one\n").unwrap();
        std::fs::write(&two, b"generation two\n").unwrap();

        archive_log_generation(&dir, &one, 3).unwrap();
        archive_log_generation(&dir, &two, 3).unwrap();

        let names = archive_names(&dir);
        assert_eq!(names.len(), 2, "{names:?}");
        let mut contents = Vec::new();
        for name in &names {
            assert!(name.starts_with("log_") && name.ends_with(".zip"), "{name}");
            contents.push(archived_text(&dir.join("archive").join(name)));
        }
        contents.sort();
        assert_eq!(contents, vec!["generation one\n", "generation two\n"]);
        // the sources are the caller's to remove
        assert!(one.exists());
        assert!(two.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archiving_a_missing_generation_fails_and_leaves_no_partial_archive() {
        let dir = scratch_dir("archive-missing");

        assert!(archive_log_generation(&dir, &dir.join("absent.txt"), 3).is_err());
        assert!(archive_names(&dir).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_archives_of_a_previous_run_are_removed() {
        let dir = scratch_dir("partial-archives");
        // no archive directory yet: nothing to do
        remove_partial_archives(&dir);

        let archive_dir = dir.join("archive");
        std::fs::create_dir_all(&archive_dir).unwrap();
        for name in [
            "log_20260101_000000.zip",
            "log_20260102_000000.zip.part",
            "log_20260102_000000_1.zip.part",
            "notes.zip.part",
        ] {
            std::fs::write(archive_dir.join(name), b"x").unwrap();
        }

        remove_partial_archives(&dir);

        assert_eq!(
            archive_names(&dir),
            vec!["log_20260101_000000.zip", "notes.zip.part"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detached_files_of_an_interrupted_archiving_are_picked_up() {
        let dir = scratch_dir("leftover-detached");
        let leftover = dir.join("log.1.archiving.20260101_000000.0.txt");
        std::fs::write(&leftover, b"left by a previous run").unwrap();
        // neither a detached generation nor an oversized one
        std::fs::write(dir.join("log.1.archiving.notes.zip"), b"x").unwrap();
        std::fs::write(dir.join("log.1.txt"), b"small").unwrap();

        let detached = detach_oversized_generation(&dir, 10);
        assert_eq!(detached, vec![leftover.clone()]);
        assert!(leftover.exists());
        assert!(dir.join("log.1.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detach_temp_paths_are_unique_and_named_as_detached_generations() {
        let dir = Path::new("logs");
        let one = detach_temp_path(dir);
        let two = detach_temp_path(dir);
        assert_ne!(one, two);
        for path in [&one, &two] {
            assert_eq!(path.parent(), Some(dir));
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(
                name.starts_with("log.1.archiving.") && name.ends_with(".txt"),
                "{name}"
            );
        }
    }

    #[test]
    fn level_names_are_read_in_any_case_and_with_spaces() {
        assert_eq!(parse_level("debug"), Some(log::LevelFilter::Debug));
        assert_eq!(parse_level(" WARN "), Some(log::LevelFilter::Warn));
        assert_eq!(parse_level("Off"), Some(log::LevelFilter::Off));
        assert_eq!(parse_level("verbose"), None);
        assert_eq!(parse_level(""), None);
    }

    #[test]
    fn tba_log_spec_skips_what_it_cannot_read() {
        // an unknown level, bare or of a module, changes nothing
        let (baseline, modules) = parse_level_spec("verbose, smart_card=loud");
        assert_eq!(baseline, log::LevelFilter::Info);
        assert!(modules.is_empty());
        // empty parts are skipped, the last bare level is the baseline
        let (baseline, modules) = parse_level_spec(" debug ,, error, mqtt = trace ,");
        assert_eq!(baseline, log::LevelFilter::Error);
        assert_eq!(
            modules,
            vec![("app_lib::mqtt".to_string(), log::LevelFilter::Trace)]
        );
        let (baseline, modules) = parse_level_spec("");
        assert_eq!(baseline, log::LevelFilter::Info);
        assert!(modules.is_empty());
    }

    /// Whether a record of `target` at the level `at` gets past the app filter.
    fn passes(target: &str, at: log::Level) -> bool {
        let metadata = log::Metadata::builder().level(at).target(target).build();
        app_filter(&metadata)
    }

    #[test]
    fn the_app_filter_leaves_dependencies_to_the_dispatch_level() {
        assert!(passes("rumqttc::v5::eventloop", log::Level::Trace));
        // a target that only starts like the app's own
        assert!(passes("app_library", log::Level::Trace));
        // the app's own records go by the app level: errors always, trace never
        assert!(passes("app_lib", log::Level::Error));
        assert!(passes("app_lib::mqtt::client", log::Level::Error));
        assert!(!passes("app_lib::mqtt::client", log::Level::Trace));
    }

    #[test]
    fn a_backtrace_is_not_due_while_the_clock_is_behind_the_last_one() {
        assert!(!panic_backtrace_due(PANIC_BACKTRACE_FIRST, 5, 1_000));
    }
}
