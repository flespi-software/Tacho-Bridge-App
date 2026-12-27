//! Where the application keeps its files: the configuration, the log, the
//! instance lock.
//!
//! The folder is `~/Documents/tba`, as it has been from the first version on:
//! a version before this one finds the same files there, so going back to it
//! keeps the identity and the card list of the station.
//!
//! `TBA_DIR` names the folder outright, for a service or a daemon that has no
//! home folder of its own. It is read by this version and later ones only: a
//! station that sets it does not share its files with an older version.
//!
//! The choice is made once per run.

use std::path::PathBuf;
use std::sync::OnceLock;

/// Environment variable naming the folder outright.
pub const DIR_ENV: &str = "TBA_DIR";

/// The name of the folder.
const FOLDER: &str = "tba";

/// Why the folder in use was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// `TBA_DIR` names it.
    Override,
    /// `~/Documents/tba`.
    Documents,
    /// No home folder is known: a folder under the working directory, for
    /// the log only. The configuration is not kept there (`config::app_dir`).
    Fallback,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Override => "override",
            Origin::Documents => "documents",
            Origin::Fallback => "fallback",
        }
    }
}

/// The environment variable that names the home folder.
fn home_var() -> &'static str {
    if cfg!(target_os = "windows") {
        "USERPROFILE"
    } else {
        "HOME"
    }
}

/// Chooses the folder for the given environment.
fn choose(home_var: &str, env: &dyn Fn(&str) -> Option<String>) -> (PathBuf, Origin) {
    let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());
    if let Some(dir) = set(DIR_ENV) {
        return (PathBuf::from(dir), Origin::Override);
    }
    match set(home_var) {
        Some(home) => (
            PathBuf::from(home).join("Documents").join(FOLDER),
            Origin::Documents,
        ),
        None => (PathBuf::from(".").join("tba-logs"), Origin::Fallback),
    }
}

static CHOICE: OnceLock<(PathBuf, Origin)> = OnceLock::new();

fn choice() -> &'static (PathBuf, Origin) {
    CHOICE.get_or_init(|| choose(home_var(), &|name| std::env::var(name).ok()))
}

/// The folder of the application files. Not created here: the callers create
/// it, and report it when they cannot.
pub fn dir() -> PathBuf {
    choice().0.clone()
}

/// Why `dir` is where it is.
pub fn origin() -> Origin {
    choice().1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        }
    }

    #[test]
    fn the_files_are_kept_in_the_documents_folder() {
        assert_eq!(
            choose("HOME", &env_of(&[("HOME", "/home/op")])),
            (PathBuf::from("/home/op/Documents/tba"), Origin::Documents)
        );
        assert_eq!(
            choose("USERPROFILE", &env_of(&[("USERPROFILE", "C:/Users/op")])),
            (
                PathBuf::from("C:/Users/op/Documents/tba"),
                Origin::Documents
            )
        );
    }

    #[test]
    fn the_data_folders_of_the_system_are_not_used() {
        // Where a version before this one would not look for the files.
        let env = env_of(&[
            ("HOME", "/home/op"),
            ("XDG_DATA_HOME", "/data/op"),
            ("LOCALAPPDATA", "D:/Local"),
        ]);
        assert_eq!(
            choose("HOME", &env).0,
            PathBuf::from("/home/op/Documents/tba")
        );
    }

    #[test]
    fn the_override_wins_over_the_documents_folder() {
        let env = env_of(&[("HOME", "/home/op"), (DIR_ENV, "/var/lib/tba")]);
        assert_eq!(
            choose("HOME", &env),
            (PathBuf::from("/var/lib/tba"), Origin::Override)
        );
        // an empty value is no override
        let env = env_of(&[("HOME", "/home/op"), (DIR_ENV, "  ")]);
        assert_eq!(choose("HOME", &env).1, Origin::Documents);
    }

    #[test]
    fn without_a_home_folder_the_files_go_under_the_working_directory() {
        assert_eq!(
            choose("HOME", &env_of(&[])),
            (PathBuf::from("./tba-logs"), Origin::Fallback)
        );
        // an empty home folder is no home folder
        assert_eq!(choose("HOME", &env_of(&[("HOME", "")])).1, Origin::Fallback);
        // the home folder of another system is not looked at
        assert_eq!(
            choose("USERPROFILE", &env_of(&[("HOME", "/home/op")])).1,
            Origin::Fallback
        );
    }
}
