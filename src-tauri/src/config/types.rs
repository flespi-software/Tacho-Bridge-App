//! The shape of config.yaml and the rules its values follow.
//!
//! The parse is deliberately lenient: a hand-edited file with one mistyped
//! card, an unknown theme or an unquoted number must not fail as a whole,
//! because a failed parse resets the file (see `init`). The validators here
//! are the single source of the card number, app ident and `host:port`
//! formats, and `generate_default_config` is what a first run writes.

// ───── Std Lib ─────
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

// ───── External Crates ─────
use serde::{Deserialize, Serialize};

/// Represents the configuration settings for the application.
#[derive(Serialize, Deserialize, Debug)]
pub struct ConfigurationFile {
    // `default` on the descriptive fields: a hand-prepared config with only
    // `server:` and `cards:` must not fail the parse (which resets the file).
    #[serde(default)]
    pub(super) name: String, // The name of the application.
    #[serde(default)]
    pub(super) version: String, // The version of the application.
    #[serde(default)]
    pub(super) description: String, // A brief description of the application.
    pub(super) appearance: Option<AppearanceConfig>, // Optional UI configuration settings.
    pub(super) ident: Option<String>,                // Optional ident for the application.
    pub(super) server: Option<ServerConfig>,         // Optional server configuration settings.
    // `default` keeps a missing or empty `cards:` key (YAML null) from failing
    // the whole config parse — a parse failure resets the file and wipes the
    // user's server host and card list.
    #[serde(default, deserialize_with = "cards_or_empty")]
    pub(super) cards: HashMap<String, CardConfig>, // Hashmap of the cards with the CardConfig structure
    // Update channel: true → the app also offers pre-release (alpha/beta/rc)
    // builds; false/absent → stable releases only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) beta_updates: Option<bool>,
    // Unattended updates: true → a background loop periodically checks the
    // selected channel and installs a found update on its own, waiting for a
    // pause in card activity so a restart never interrupts an authentication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) auto_install_updates: Option<bool>,
    // Operating system notifications about what goes wrong while the window
    // is hidden (see `health::notices`): false → none; true/absent → shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) os_notifications: Option<bool>,
    // How many days before its expiry a card starts to need attention (the
    // window, the tray, the notifications). Absent: `EXPIRY_WARN_DAYS_DEFAULT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expiry_warn_days: Option<u16>,
    // Extended debug log requested by the server (`debug_log` command): the
    // unix time it expires at, `0` = until switched off. Persisted so a crash
    // or restart inside the window resumes it (see `debug_log.rs`); absent =
    // off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) debug_log_until: Option<u64>,
    // The server copy of the card list this config was last synchronized with
    // (see `cards_sync`); absent = never synchronized.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "sync_lenient"
    )]
    pub(super) sync: Option<SyncState>,
}

/// The server copy of the card list the local one was last synchronized with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncState {
    /// Revision of the server copy: a counter the server alone advances.
    pub rev: u64,
    /// Unix time the server stored that revision at; shown to the user only.
    #[serde(default)]
    pub updated: u64,
    /// `cards_sync::cards_hash` of the list at that moment: a different hash
    /// of the current list means it was changed locally since.
    pub hash: String,
    /// Hash of the list after changes the application made on top of `hash`
    /// by itself (a T protocol read off a card): a list with this hash was
    /// not changed by the user. Older versions ignore the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_hash: Option<String>,
    /// The server copy of `rev` had entries that could not be taken, so the
    /// list is not that copy and must not replace it unasked. Older versions
    /// ignore the key and ask as well: `hash` is the hash of the stored list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// A damaged `sync:` section reads as "never synchronized" instead of failing
/// the whole config parse (which resets the file).
fn sync_lenient<'de, D>(deserializer: D) -> Result<Option<SyncState>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_norway::Value::deserialize(deserializer)?;
    Ok(serde_norway::from_value::<Option<SyncState>>(value)
        .ok()
        .flatten())
}

/// Treats an explicitly empty `cards:` key (YAML null) as an empty map instead
/// of a type error, so a hand-emptied section can't nuke the whole config.
fn cards_or_empty<'de, D>(deserializer: D) -> Result<HashMap<String, CardConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let maybe: Option<serde_norway::Mapping> = Option::deserialize(deserializer)?;
    Ok(maybe.map(cards_from_mapping).unwrap_or_default())
}

/// Converts the `cards:` mapping entry by entry, so one malformed card (an
/// entry that is not a mapping, a key that is not a card number) costs only
/// that card instead of failing the whole parse — which would reset the file
/// and wipe the server host, every other card and the device ident. A field
/// of the wrong type costs only the field (see `lenient_field`).
pub(super) fn cards_from_mapping(mapping: serde_norway::Mapping) -> HashMap<String, CardConfig> {
    let mut cards = HashMap::with_capacity(mapping.len());
    for (key, value) in mapping {
        let card_number = match &key {
            serde_norway::Value::String(s) => s.clone(),
            serde_norway::Value::Number(n) => n.to_string(),
            other => {
                log::error!("config: skipping a card with an invalid key {:?}", other);
                continue;
            }
        };
        // A key with no value (`CARD123:`) is a card typed in by hand.
        let value = if value.is_null() {
            serde_norway::Value::Mapping(serde_norway::Mapping::new())
        } else {
            value
        };
        match serde_norway::from_value::<CardConfig>(value.clone()) {
            Ok(card) => {
                cards.insert(card_number, card);
            }
            Err(e) => {
                // The entry is lost on the next save: keep it in the log so it
                // can be restored by hand.
                log::error!(
                    "config: skipping malformed card {} ({}): {}",
                    card_number,
                    e,
                    serde_norway::to_string(&value).unwrap_or_default().trim()
                );
            }
        }
    }
    cards
}

/// An unknown or mistyped theme falls back to Auto instead of failing the
/// whole config parse.
fn dark_theme_lenient<'de, D>(deserializer: D) -> Result<DarkTheme, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_norway::Value::deserialize(deserializer)?;
    Ok(dark_theme_from_label(value.as_str().unwrap_or_default()))
}

/// The theme of an `appearance:` section that names none.
fn default_dark_theme() -> DarkTheme {
    DarkTheme::Auto
}

// Server Configuration structure, part of ConfigurationFile that contains data about the server.
#[derive(Serialize, Deserialize, Clone)]
pub struct ServerConfig {
    pub host: String,
    /// TLS for every broker connection, on any port (the settings dialog
    /// switch). Absent (a config written before the switch existed) → TLS on
    /// the standard MQTT-over-TLS port 8883 only, see `server_uses_tls`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<bool>,
    /// MQTT authentication of every broker connection (see `mqtt::credentials`):
    /// `true` → connect with the credentials below (or the ones entered for
    /// this run only, kept in memory — then the two fields are absent here);
    /// `false`/absent → anonymous connect, whatever the fields hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_enabled: Option<bool>,
    /// Saved credentials: the username and password the server's channel
    /// expects. Absent fields are not written back to the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// Hand-written so a `{:?}` of the config anywhere (there are several at
/// debug level) can never put the password into the log file.
impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConfig")
            .field("host", &self.host)
            .field("tls", &self.tls)
            .field("auth_enabled", &self.auth_enabled)
            // the username is half of the sign-in: kept out of the log too
            .field("username", &self.username.as_ref().map(|_| "<redacted>"))
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

// Dark Theme enum, part of AppearanceConfig that contains data about the theme.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum DarkTheme {
    Auto,
    Dark,
    Light,
}

/// A text field of a card typed in by hand without quotes (`iccid: 1122334455667788`,
/// `name: 2024`) reads as a YAML number: taken as the text it was meant to be.
/// Only what prints back exactly as typed is taken: a float (an all-digit
/// value with an `E` inside reads as one) has lost its original text, and
/// is dropped like any other value that is not text (see `dropped_field`).
fn lenient_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match serde_norway::Value::deserialize(deserializer)? {
        serde_norway::Value::Null => Ok(None),
        serde_norway::Value::String(text) => Ok(Some(text)),
        serde_norway::Value::Number(number) if number.is_u64() => Ok(Some(number.to_string())),
        other => Ok(dropped_field(&other, "expected text")),
    }
}

/// A card field holding a value of the wrong type (a hand-typed
/// `expire: "2026-01-01"`, `card_type: 300`) costs only that field: failing
/// the field would skip the whole card, and the next save of anything would
/// erase it from the file with its ICCID link and name. Most such fields are
/// learned from the card again anyway. The value goes to the log, so it can
/// be restored by hand.
fn lenient_field<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_norway::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    match serde_norway::from_value::<T>(value.clone()) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(e) => Ok(dropped_field(&value, &e.to_string())),
    }
}

/// Logs a card field value that cannot be read, and reads it as absent.
fn dropped_field<T>(value: &serde_norway::Value, reason: &str) -> Option<T> {
    log::error!(
        "config: ignoring a malformed card field value ({}): {}",
        reason,
        serde_norway::to_string(value).unwrap_or_default().trim()
    );
    None
}

/// `lenient_opt_string` for a field where an absent value is an empty string.
fn lenient_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    lenient_opt_string(deserializer).map(Option::unwrap_or_default)
}

/// One card entry of config.yaml, keyed by its card number. The frontend sends
/// the same structure as JSON.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CardConfig {
    // default: a card typed in by hand before its ICCID is known
    #[serde(default, deserialize_with = "lenient_string")]
    pub iccid: String, // ICCID
    #[serde(default, deserialize_with = "lenient_field")]
    pub expire: Option<u64>, // Expire date
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub name: Option<String>, // Custom card name (for ease of user identification)
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub t_protocol: Option<String>, // Card communication protocol "T0"/"T1"; auto-filled from ATR on first connection, may be overridden manually
    #[serde(default, deserialize_with = "lenient_field")]
    pub card_type: Option<u8>, // typeOfTachographCardId: 1=Driver, 2=Workshop, 3=Control, 4=Company
    #[serde(default, deserialize_with = "lenient_field")]
    pub structure_version: Option<(u8, u8)>, // cardStructureVersion (major, minor): major 0x00=Gen1, 0x01=Gen2; minor = data-element revision
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub company_name: Option<String>, // Company name (from EF_Identification, Company Card only)
    #[serde(default, deserialize_with = "lenient_opt_string")]
    pub company_address: Option<String>, // Company address (from EF_Identification, Company Card only)
    #[serde(default, deserialize_with = "lenient_field")]
    pub last_auth: Option<(u64, bool)>, // Last completed authentication: (unix_timestamp, success_flag)
    /// The card number the card itself reports (`cardNumber` of
    /// EF_Identification, seen during an authentication). The entry is keyed
    /// by the number the user typed: when the two differ, the server takes
    /// the card for another one.
    #[serde(
        default,
        deserialize_with = "lenient_opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub number_on_card: Option<String>,
    /// The latest finished authentications, oldest first, at most
    /// `AUTH_LOG_KEEP`: `last_auth` says how the last one ended, this says
    /// whether it is a one-off or how the card has been doing for a while.
    #[serde(
        default,
        deserialize_with = "lenient_auth_log",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub auth_log: Vec<AuthRecord>,
}

/// Days before its expiry a card starts to need attention, unless set.
pub const EXPIRY_WARN_DAYS_DEFAULT: u16 = 30;
/// The longest warning period that can be set: a year.
pub const EXPIRY_WARN_DAYS_MAX: u16 = 365;

/// The warning period in effect for a stored value: the default when none is
/// stored, and never outside one day to a year.
pub fn expiry_warn_days_of(stored: Option<u16>) -> u16 {
    stored
        .unwrap_or(EXPIRY_WARN_DAYS_DEFAULT)
        .clamp(1, EXPIRY_WARN_DAYS_MAX)
}

/// Authentications kept per card.
pub const AUTH_LOG_KEEP: usize = 10;

/// One finished authentication of a card. Written as one line of text,
/// `<unix time> ok` or `<unix time> fail <reason>`: ten of them per card
/// stay readable in config.yaml.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRecord {
    /// Unix time the session ended, seconds.
    pub at: u64,
    pub ok: bool,
    /// Why it failed, as a short code (`no_card_reply`, `card_reset_failed`,
    /// `not_finished`, or the error code of the rack exchange).
    pub why: Option<String>,
}

impl std::fmt::Display for AuthRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.why, self.ok) {
            (_, true) => write!(f, "{} ok", self.at),
            (Some(why), false) => write!(f, "{} fail {}", self.at, why),
            (None, false) => write!(f, "{} fail", self.at),
        }
    }
}

impl std::str::FromStr for AuthRecord {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.split_whitespace();
        let at = parts
            .next()
            .and_then(|at| at.parse::<u64>().ok())
            .ok_or_else(|| format!("no time in '{text}'"))?;
        let ok = match parts.next() {
            Some("ok") => true,
            Some("fail") => false,
            _ => return Err(format!("no outcome in '{text}'")),
        };
        let why = parts.next().filter(|_| !ok).map(str::to_string);
        Ok(AuthRecord { at, ok, why })
    }
}

impl serde::Serialize for AuthRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for AuthRecord {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The authentication history, read as empty when it cannot be read: it is
/// a convenience, never a reason to drop the card it belongs to.
fn lenient_auth_log<'de, D>(deserializer: D) -> Result<Vec<AuthRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    lenient_field(deserializer).map(Option::unwrap_or_default)
}

impl CardConfig {
    /// Records a finished authentication: into the history, and as the last
    /// one unless a newer one is already recorded (the writes are detached
    /// and can land out of order). Returns whether anything changed.
    pub fn record_auth(&mut self, record: AuthRecord) -> bool {
        let (at, ok) = (record.at, record.ok);
        let logged = self.log_auth(record);
        if self.last_auth.is_some_and(|(recorded, _)| recorded > at) {
            return logged;
        }
        self.last_auth = Some((at, ok));
        true
    }

    /// Adds a finished authentication to the history, kept in time order
    /// (the writes are detached and can land out of order) and cut to the
    /// latest `AUTH_LOG_KEEP`. Returns whether the history changed.
    pub fn log_auth(&mut self, record: AuthRecord) -> bool {
        if self.auth_log.contains(&record) {
            return false;
        }
        let position = self.auth_log.partition_point(|kept| kept.at <= record.at);
        // Older than everything kept in a full history: nothing to add.
        if position == 0 && self.auth_log.len() >= AUTH_LOG_KEEP {
            return false;
        }
        self.auth_log.insert(position, record);
        let excess = self.auth_log.len().saturating_sub(AUTH_LOG_KEEP);
        self.auth_log.drain(..excess);
        true
    }

    /// The number the card reports, when it is not the number the entry is
    /// configured under.
    pub fn mismatched_number<'a>(&'a self, configured: &str) -> Option<&'a str> {
        self.number_on_card
            .as_deref()
            .filter(|on_card| !on_card.eq_ignore_ascii_case(configured))
    }

    /// Cuts the entry loose from its physical card: the ICCID and everything
    /// that was read off that card go, the name the user gave stays.
    pub fn unlink(&mut self) {
        *self = CardConfig {
            name: self.name.take(),
            ..Default::default()
        };
    }
}
// UI Configuration structure, part of ConfigurationFile that contains data about how UI looks like.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AppearanceConfig {
    #[serde(
        default = "default_dark_theme",
        deserialize_with = "dark_theme_lenient"
    )]
    pub dark_theme: DarkTheme,
}

/// Maps the frontend's theme label to the config enum; unknown values fall back
/// to Auto, mirroring the deserialization default.
pub(super) fn dark_theme_from_label(theme: &str) -> DarkTheme {
    match theme {
        "Auto" => DarkTheme::Auto,
        "Dark" => DarkTheme::Dark,
        "Light" => DarkTheme::Light,
        _ => DarkTheme::Auto,
    }
}

/// Splits a `host:port` string (e.g. "example.com:8080") into its host and
/// port. Also the validator for every address the app accepts (settings
/// dialog, `set_server`): an empty host or port 0 would leave the device
/// unable to connect, with no remote way back.
pub fn split_host_to_parts(host: &str) -> Result<(String, u16), String> {
    let format_err = || "Host doesn't correspond to the format 'host:port'".to_string();
    let host = host.trim();
    // An IPv6 literal is bracketed: `[2001:db8::1]:8883`.
    let (name, port) = match host.strip_prefix('[') {
        Some(rest) => rest.split_once("]:").ok_or_else(format_err)?,
        None => host.split_once(':').ok_or_else(format_err)?,
    };
    let name = name.trim();
    if name.is_empty() || port.contains(':') {
        return Err(format_err());
    }
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| "Invalid port number".to_string())?;
    Ok((name.to_string(), port))
}

/// The tachograph card number format (same rule as the frontend dialog).
pub fn is_valid_card_number(number: &str) -> bool {
    number.len() == 16
        && number
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// The app identity format the server registers devices under: "TBA" + 13
/// digits (mirrors `TBA_IDENT_REGEXP` in the frontend).
pub(super) fn is_valid_ident(ident: &str) -> bool {
    ident.len() == 16 && ident.starts_with("TBA") && ident[3..].bytes().all(|b| b.is_ascii_digit())
}

/// Generates a unique ident value based on the current time in microseconds.
/// The ident value is in the format "TBA" followed by 13 digits.
pub(super) fn generate_ident() -> String {
    // A system clock set before 1970 makes duration_since fail; fall back to
    // zero (ident "TBA0000000000000") instead of panicking at first launch —
    // the user can always set their own ident in the settings dialog.
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or_else(|e| {
            log::warn!("System clock is before UNIX epoch ({e}); using zero ident");
            0
        });
    format!("TBA{:013}", micros % 1_000_000_000_000u128)
}

// Default structure config
pub(super) fn generate_default_config() -> ConfigurationFile {
    ConfigurationFile {
        name: "Tacho Bridge Application".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        description: "Application for the tachograph cards authentication".to_string(),
        appearance: Some(AppearanceConfig {
            dark_theme: DarkTheme::Auto,
        }),
        ident: Some(generate_ident()),
        server: None,
        cards: HashMap::new(),
        beta_updates: None,
        auto_install_updates: None,
        os_notifications: None,
        expiry_warn_days: None,
        debug_log_until: None,
        sync: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(at: u64, ok: bool, why: Option<&str>) -> AuthRecord {
        AuthRecord {
            at,
            ok,
            why: why.map(str::to_string),
        }
    }

    #[test]
    fn an_authentication_record_is_one_line_of_text() {
        assert_eq!(
            record(1_700_000_000, true, None).to_string(),
            "1700000000 ok"
        );
        assert_eq!(
            record(1_700_000_000, false, Some("no_card_reply")).to_string(),
            "1700000000 fail no_card_reply"
        );
        assert_eq!(record(7, false, None).to_string(), "7 fail");
        // a reason says nothing about a success
        assert_eq!(record(7, true, Some("x")).to_string(), "7 ok");

        for text in ["1700000000 ok", "1700000000 fail no_card_reply", "7 fail"] {
            let parsed: AuthRecord = text.parse().expect(text);
            assert_eq!(parsed.to_string(), text);
        }
        assert_eq!(
            "7 ok ignored".parse::<AuthRecord>(),
            Ok(record(7, true, None))
        );
        for text in ["", "ok", "yesterday ok", "7", "7 maybe"] {
            assert!(text.parse::<AuthRecord>().is_err(), "{text}");
        }
    }

    #[test]
    fn the_history_keeps_the_latest_authentications_in_time_order() {
        let mut card = CardConfig::default();
        for at in 1..=AUTH_LOG_KEEP as u64 + 3 {
            assert!(card.log_auth(record(at * 10, at % 2 == 0, None)));
        }
        assert_eq!(card.auth_log.len(), AUTH_LOG_KEEP);
        assert_eq!(card.auth_log.first().map(|r| r.at), Some(40));
        assert_eq!(card.auth_log.last().map(|r| r.at), Some(130));

        // a result that landed late takes its place in time
        assert!(card.log_auth(record(75, false, Some("no_card_reply"))));
        let times: Vec<u64> = card.auth_log.iter().map(|r| r.at).collect();
        assert_eq!(times, [50, 60, 70, 75, 80, 90, 100, 110, 120, 130]);

        // the same result twice, and one older than all that is kept, change nothing
        assert!(!card.log_auth(record(75, false, Some("no_card_reply"))));
        assert!(!card.log_auth(record(1, true, None)));
        assert_eq!(card.auth_log.len(), AUTH_LOG_KEEP);
    }

    #[test]
    fn the_history_is_stored_in_the_card_entry_and_survives_a_broken_value() {
        let mut card = CardConfig {
            iccid: "0011223344556677".to_string(),
            ..Default::default()
        };
        // nothing is written for a card without a history
        assert!(!serde_norway::to_string(&card).unwrap().contains("auth_log"));

        card.log_auth(record(1_700_000_000, true, None));
        card.log_auth(record(1_700_000_100, false, Some("card_reset_failed")));
        let yaml = serde_norway::to_string(&card).unwrap();
        assert!(yaml.contains("auth_log:\n- 1700000000 ok\n- 1700000100 fail card_reset_failed\n"));
        let back: CardConfig = serde_norway::from_str(&yaml).unwrap();
        assert_eq!(back.auth_log, card.auth_log);

        // a history that cannot be read costs the history, not the card
        let broken: CardConfig =
            serde_norway::from_str("iccid: '0011223344556677'\nauth_log:\n- nonsense\n").unwrap();
        assert_eq!(broken.iccid, "0011223344556677");
        assert!(broken.auth_log.is_empty());
    }

    #[test]
    fn unlinking_drops_the_history_with_the_card() {
        let mut card = CardConfig {
            iccid: "0011223344556677".to_string(),
            name: Some("Truck 7".to_string()),
            ..Default::default()
        };
        card.log_auth(record(1_700_000_000, true, None));
        card.unlink();
        assert!(card.auth_log.is_empty());
        assert_eq!(card.name.as_deref(), Some("Truck 7"));
    }

    #[test]
    fn empty_or_missing_cards_key_does_not_fail_parse() {
        // An empty `cards:` key is YAML null — before `cards_or_empty` this
        // failed the whole parse and reset the config, wiping host and cards.
        let with_null_cards = "name: tba\nversion: 1.0.0\ndescription: d\nserver:\n  host: example.com:1883\ncards:\n";
        let parsed: ConfigurationFile =
            serde_norway::from_str(with_null_cards).expect("null cards must parse");
        assert!(parsed.cards.is_empty());
        assert_eq!(parsed.server.unwrap().host, "example.com:1883");

        let without_cards = "name: tba\nversion: 1.0.0\ndescription: d\n";
        let parsed: ConfigurationFile =
            serde_norway::from_str(without_cards).expect("missing cards must parse");
        assert!(parsed.cards.is_empty());
    }

    #[test]
    fn split_host_to_parts_valid() {
        let (host, port) = split_host_to_parts("mqtt.flespi.io:8883").expect("split");
        assert_eq!(host, "mqtt.flespi.io");
        assert_eq!(port, 8883);
    }

    #[test]
    fn split_host_to_parts_missing_port() {
        assert!(split_host_to_parts("mqtt.flespi.io").is_err());
    }

    #[test]
    fn split_host_to_parts_bad_port() {
        assert!(split_host_to_parts("mqtt.flespi.io:notaport").is_err());
        assert!(split_host_to_parts("mqtt.flespi.io:0").is_err());
    }

    #[test]
    fn split_host_to_parts_rejects_empty_host_and_extra_colons() {
        assert!(split_host_to_parts(":1883").is_err());
        assert!(split_host_to_parts("a:b:1883").is_err());
    }

    #[test]
    fn card_number_format() {
        assert!(is_valid_card_number("ABCDEF0123456789"));
        assert!(!is_valid_card_number("abcdef0123456789"));
        assert!(!is_valid_card_number("ABCDEF012345678"));
        assert!(!is_valid_card_number("ABCDEF012345678/"));
        assert!(!is_valid_card_number("ABCDEF012345678#"));
    }

    #[test]
    fn split_host_to_parts_accepts_bracketed_ipv6() {
        let (host, port) = split_host_to_parts("[2001:db8::1]:8883").expect("split");
        assert_eq!(host, "2001:db8::1");
        assert_eq!(port, 8883);
        assert!(split_host_to_parts("[2001:db8::1]").is_err());
        assert!(split_host_to_parts("[]:8883").is_err());
    }

    #[test]
    fn generate_default_config_is_well_formed() {
        let cfg = generate_default_config();
        assert!(!cfg.name.is_empty());
        assert!(!cfg.version.is_empty());
        assert!(cfg.cards.is_empty());
        let ident = cfg.ident.expect("default ident");
        assert!(ident.starts_with("TBA"));
        assert_eq!(ident.len(), 3 + 13);
    }

    #[test]
    fn generate_ident_format() {
        let id = generate_ident();
        assert!(id.starts_with("TBA"));
        assert_eq!(id.len(), 3 + 13);
        assert!(id[3..].chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn card_config_yaml_roundtrip_preserves_optional_fields() {
        let card = CardConfig {
            iccid: "1234567890123456".to_string(),
            expire: None,
            name: None,
            t_protocol: None,
            card_type: None,
            structure_version: None,
            company_name: None,
            company_address: None,
            last_auth: None,
            ..Default::default()
        };
        let yaml = serde_norway::to_string(&card).expect("ser");
        let back: CardConfig = serde_norway::from_str(&yaml).expect("de");
        assert_eq!(back.iccid, "1234567890123456");
        assert!(back.expire.is_none());
        assert!(back.last_auth.is_none());
    }

    #[test]
    fn malformed_card_or_theme_does_not_fail_the_parse() {
        let yaml = r#"
ident: TBA1234567890123
server:
  host: mqtt.flespi.io
appearance:
  dark_theme: auto
cards:
  GOODCARD00000001:
    iccid: "1111"
    expire: 1700000000
  BADCARD000000002:
    iccid: "2222"
    expire: "2026-01-01"
  1234567890123456:
    iccid: "3333"
  EMPTYCARD0000003:
  LISTCARD00000004:
    - not a card
"#;
        let cfg: ConfigurationFile = serde_norway::from_str(yaml).expect("lenient parse");
        assert_eq!(cfg.ident.as_deref(), Some("TBA1234567890123"));
        assert!(matches!(
            cfg.appearance.as_ref().map(|a| &a.dark_theme),
            Some(DarkTheme::Auto)
        ));
        assert!(cfg.cards.contains_key("GOODCARD00000001"));
        // a field of the wrong type costs the field, not the card
        assert_eq!(cfg.cards["BADCARD000000002"].iccid, "2222");
        assert_eq!(cfg.cards["BADCARD000000002"].expire, None);
        assert_eq!(cfg.cards["1234567890123456"].iccid, "3333");
        assert!(cfg.cards.contains_key("EMPTYCARD0000003"));
        // an entry that is not a card at all is skipped
        assert!(!cfg.cards.contains_key("LISTCARD00000004"));
    }

    #[test]
    fn learned_card_fields_of_the_wrong_type_are_dropped_alone() {
        let yaml = r#"
cards:
  CARD000000000001:
    iccid: "1122334455667788"
    name: Truck 7
    card_type: 300
    structure_version: [1]
    last_auth: "yesterday"
    t_protocol: [T1]
  CARD000000000002:
    iccid: "8899AABBCCDDEEFF"
    expire: 1700000000
    card_type: 4
    structure_version: [1, 2]
    last_auth: [1700000000, true]
"#;
        let cfg: ConfigurationFile = serde_norway::from_str(yaml).expect("lenient parse");
        let bad = &cfg.cards["CARD000000000001"];
        assert_eq!(bad.iccid, "1122334455667788");
        assert_eq!(bad.name.as_deref(), Some("Truck 7"));
        assert_eq!(bad.card_type, None);
        assert_eq!(bad.structure_version, None);
        assert_eq!(bad.last_auth, None);
        assert_eq!(bad.t_protocol, None);
        let good = &cfg.cards["CARD000000000002"];
        assert_eq!(good.expire, Some(1700000000));
        assert_eq!(good.card_type, Some(4));
        assert_eq!(good.structure_version, Some((1, 2)));
        assert_eq!(good.last_auth, Some((1700000000, true)));
        // the frontend's JSON goes through the same rules
        let card: CardConfig =
            serde_json::from_str(r#"{"iccid":"1","expire":"soon","card_type":2}"#).expect("json");
        assert_eq!(card.expire, None);
        assert_eq!(card.card_type, Some(2));
    }

    #[test]
    fn unquoted_numeric_card_fields_are_read_as_text() {
        let yaml = r#"
cards:
  CARD000000000001:
    iccid: 1122334455667788
    name: 2024
  CARD000000000002:
    iccid: 0011223344556677
  CARD000000000003:
    iccid: "8899AABBCCDDEEFF"
    name: Truck 7
"#;
        let cfg: ConfigurationFile = serde_norway::from_str(yaml).expect("lenient parse");
        assert_eq!(cfg.cards["CARD000000000001"].iccid, "1122334455667788");
        assert_eq!(cfg.cards["CARD000000000001"].name.as_deref(), Some("2024"));
        // leading zeros survive: such a scalar is a string in YAML 1.2
        assert_eq!(cfg.cards["CARD000000000002"].iccid, "0011223344556677");
        assert_eq!(cfg.cards["CARD000000000003"].iccid, "8899AABBCCDDEEFF");
        assert_eq!(
            cfg.cards["CARD000000000003"].name.as_deref(),
            Some("Truck 7")
        );
        // the frontend sends the same structure as JSON
        let card: CardConfig =
            serde_json::from_str(r#"{"iccid":"1122334455667788","name":null}"#).expect("json");
        assert_eq!(card.iccid, "1122334455667788");
        assert_eq!(card.name, None);
    }

    #[test]
    fn app_ident_format() {
        assert!(is_valid_ident("TBA1234567890123"));
        assert!(is_valid_ident("TBA0000000000000"));
        assert!(is_valid_ident(&generate_ident()));
        // the length, the prefix and its case, digits only after it
        assert!(!is_valid_ident("TBA123456789012"));
        assert!(!is_valid_ident("TBA12345678901234"));
        assert!(!is_valid_ident("tba1234567890123"));
        assert!(!is_valid_ident("ABC1234567890123"));
        assert!(!is_valid_ident("TBA123456789012A"));
        assert!(!is_valid_ident("TBA12345 7890123"));
        assert!(!is_valid_ident(""));
        // 16 bytes with a two-byte character among them
        assert!(!is_valid_ident("TBA12345678901\u{e9}"));
    }

    #[test]
    fn a_damaged_sync_section_reads_as_never_synchronized() {
        for sync in [
            "sync:",
            "sync: broken",
            "sync: 5",
            "sync:\n  rev: many\n  hash: aa",
            "sync:\n  rev: 5",
        ] {
            let yaml = format!("ident: TBA1234567890123\n{sync}\n");
            let cfg: ConfigurationFile = serde_norway::from_str(&yaml).expect("lenient parse");
            assert_eq!(cfg.sync, None, "{sync}");
            // the rest of the file is read as usual
            assert_eq!(cfg.ident.as_deref(), Some("TBA1234567890123"));
        }
    }

    #[test]
    fn a_sync_section_is_read_and_written_without_its_optional_keys() {
        let yaml = "sync:\n  rev: 5\n  hash: aa\n";
        let cfg: ConfigurationFile = serde_norway::from_str(yaml).expect("parse");
        let state = cfg.sync.expect("sync state");
        assert_eq!(
            state,
            SyncState {
                rev: 5,
                updated: 0,
                hash: "aa".to_string(),
                own_hash: None,
                partial: false,
            }
        );
        let written = serde_norway::to_string(&state).expect("ser");
        assert!(!written.contains("own_hash"), "{written}");
        assert!(!written.contains("partial"), "{written}");

        let marked = SyncState {
            own_hash: Some("bb".to_string()),
            partial: true,
            ..state
        };
        let written = serde_norway::to_string(&marked).expect("ser");
        let back: SyncState = serde_norway::from_str(&written).expect("de");
        assert_eq!(back, marked);
    }

    #[test]
    fn server_config_debug_hides_the_credentials() {
        let mut server = ServerConfig {
            host: "mqtt.example.com:8883".to_string(),
            tls: Some(true),
            auth_enabled: Some(true),
            username: Some("fake-user".to_string()),
            password: Some("fake-password".to_string()),
        };
        let text = format!("{server:?}");
        assert!(text.contains("mqtt.example.com:8883"), "{text}");
        assert!(text.contains("username: Some(\"<redacted>\")"), "{text}");
        assert!(text.contains("password: Some(\"<redacted>\")"), "{text}");
        assert!(!text.contains("fake-user"), "{text}");
        assert!(!text.contains("fake-password"), "{text}");

        // inside a dump of the whole config too
        let mut cfg = generate_default_config();
        cfg.server = Some(server.clone());
        let text = format!("{cfg:?}");
        assert!(text.contains("mqtt.example.com:8883"), "{text}");
        assert!(!text.contains("fake-user"), "{text}");
        assert!(!text.contains("fake-password"), "{text}");

        // absent credentials are shown as absent
        server.username = None;
        server.password = None;
        let text = format!("{server:?}");
        assert!(text.contains("username: None"), "{text}");
        assert!(text.contains("password: None"), "{text}");
    }

    #[test]
    fn split_host_to_parts_ignores_surrounding_whitespace() {
        let expected: Result<(String, u16), String> = Ok(("mqtt.example.com".to_string(), 8883));
        assert_eq!(split_host_to_parts("  mqtt.example.com:8883\n"), expected);
        assert_eq!(split_host_to_parts("mqtt.example.com : 8883"), expected);
        // nothing but whitespace is no host
        assert!(split_host_to_parts("   ").is_err());
        assert!(split_host_to_parts(" :8883").is_err());
    }

    #[test]
    fn split_host_to_parts_accepts_the_whole_port_range_but_zero() {
        assert_eq!(
            split_host_to_parts("mqtt.example.com:1"),
            Ok(("mqtt.example.com".to_string(), 1))
        );
        assert_eq!(
            split_host_to_parts("mqtt.example.com:65535"),
            Ok(("mqtt.example.com".to_string(), 65535))
        );
        assert!(split_host_to_parts("mqtt.example.com:65536").is_err());
        assert!(split_host_to_parts("mqtt.example.com:-1").is_err());
        assert!(split_host_to_parts("mqtt.example.com:8883/path").is_err());
        assert!(split_host_to_parts("[2001:db8::1]:8883:1").is_err());
    }

    #[test]
    fn split_host_to_parts_tells_a_bad_port_from_a_bad_format() {
        let format = split_host_to_parts("mqtt.example.com").unwrap_err();
        let port = split_host_to_parts("mqtt.example.com:65536").unwrap_err();
        assert_ne!(format, port);
        assert_eq!(split_host_to_parts(":8883").unwrap_err(), format);
        assert_eq!(split_host_to_parts("a:b:8883").unwrap_err(), format);
        // a port that is missing, zero or not a number
        assert_eq!(split_host_to_parts("mqtt.example.com:").unwrap_err(), port);
        assert_eq!(split_host_to_parts("mqtt.example.com:0").unwrap_err(), port);
        assert_eq!(split_host_to_parts("mqtt.example.com:x").unwrap_err(), port);
    }

    #[test]
    fn a_float_looking_card_field_is_dropped_alone() {
        // all digits with an `E` inside: YAML reads a float, the typed text is lost
        let yaml = r#"
cards:
  CARD000000000001:
    iccid: 123456789012E123
    name: Truck 7
"#;
        let cfg: ConfigurationFile = serde_norway::from_str(yaml).expect("lenient parse");
        let card = &cfg.cards["CARD000000000001"];
        assert_eq!(card.iccid, "");
        assert_eq!(card.name.as_deref(), Some("Truck 7"));
        // the frontend's JSON goes through the same rule
        let card: CardConfig = serde_json::from_str(r#"{"iccid":1.5,"name":-5}"#).expect("json");
        assert_eq!(card.iccid, "");
        assert_eq!(card.name, None);
        let card: CardConfig =
            serde_json::from_str(r#"{"iccid":1122334455667788,"name":true}"#).expect("json");
        assert_eq!(card.iccid, "1122334455667788");
        assert_eq!(card.name, None);
    }

    #[test]
    fn theme_labels_map_to_the_enum_and_unknown_ones_to_auto() {
        assert!(matches!(dark_theme_from_label("Dark"), DarkTheme::Dark));
        assert!(matches!(dark_theme_from_label("Light"), DarkTheme::Light));
        assert!(matches!(dark_theme_from_label("Auto"), DarkTheme::Auto));
        assert!(matches!(dark_theme_from_label("dark"), DarkTheme::Auto));
        assert!(matches!(dark_theme_from_label(""), DarkTheme::Auto));
    }
}
