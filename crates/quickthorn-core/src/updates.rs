//! Whether a newer Quickthorn has been published (ADR-0228).
//!
//! The check only reads GitHub's public "latest release" page. It sends no
//! version, account or identifier, and nothing is downloaded or installed.
//! [`UpdateChecks::automatic`] is the check the user did not ask for, so it is
//! the one that follows `updates.check` and the once-a-day limit.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Replaces the address that is asked for the latest release (tests, mirrors).
/// The answer can only name a version; where it is offered from never changes.
pub const FEED_ENV: &str = "QUICKTHORN_UPDATE_FEED";
const FEED: &str = "https://api.github.com/repos/izkac/quickthorn/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/izkac/quickthorn/releases/tag/v";
const DAY: u64 = 24 * 60 * 60;
const MAX_ANSWER: u64 = 1024 * 1024;

/// Why a check gave no answer. Each text says what the user can do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    #[error(
        "Cannot reach GitHub to check for updates. Check the internet connection and try again."
    )]
    Unreachable,
    #[error("GitHub did not answer the update check (status {0}). Try again later.")]
    Refused(u16),
    #[error("GitHub's answer does not name a Quickthorn version. Try again later.")]
    Unexpected,
    #[error("`{0}` is not a Quickthorn version.")]
    NotAVersion(String),
    #[error("Cannot remember the skipped version: {0}")]
    Memory(String),
}

/// A released version, `major.minor.patch`. Releases use nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u64; 3]);

impl FromStr for Version {
    type Err = UpdateError;

    /// Accepts `0.9.4` and the tag form `v0.9.4`.
    fn from_str(text: &str) -> Result<Self, UpdateError> {
        let refuse = || UpdateError::NotAVersion(text.to_owned());
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut version = [0; 3];
        for slot in &mut version {
            *slot = parts
                .next()
                .filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|part| part.parse().ok())
                .ok_or_else(refuse)?;
        }
        if parts.next().is_some() {
            return Err(refuse());
        }
        Ok(Self(version))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl Version {
    /// The page that describes this release and offers its downloads.
    pub fn page(self) -> String {
        format!("{RELEASE_PAGE}{self}")
    }
}

/// The answer to one check, as every frontend shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateStatus {
    /// The version that is running.
    pub current: String,
    /// The latest published version.
    pub latest: String,
    /// Whether `latest` is newer than `current`.
    pub available: bool,
    /// The release page of `latest`.
    pub url: String,
}

impl UpdateStatus {
    pub fn new(current: Version, latest: Version) -> Self {
        Self {
            current: current.to_string(),
            latest: latest.to_string(),
            available: latest > current,
            url: latest.page(),
        }
    }
}

/// Ask GitHub for the latest published release. Drafts and previews are not
/// offered there. Blocks for up to 20 seconds; never call it under a lock.
///
/// # Errors
/// When GitHub cannot be reached, refuses, or answers something else.
pub fn fetch_latest() -> Result<Version, UpdateError> {
    match std::env::var(FEED_ENV) {
        Ok(feed) if !feed.is_empty() => fetch_from(&feed),
        _ => fetch_from(FEED),
    }
}

fn fetch_from(feed: &str) -> Result<Version, UpdateError> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let response = reqwest::blocking::Client::builder()
        // GitHub requires a name. The version stays out of it.
        .user_agent("Quickthorn")
        .https_only(feed.starts_with("https:"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .and_then(|client| {
            client
                .get(feed)
                .header("Accept", "application/vnd.github+json")
                .send()
        })
        .map_err(|_| UpdateError::Unreachable)?;
    if !response.status().is_success() {
        return Err(UpdateError::Refused(response.status().as_u16()));
    }
    let mut answer = Vec::new();
    response
        .take(MAX_ANSWER)
        .read_to_end(&mut answer)
        .map_err(|_| UpdateError::Unreachable)?;
    serde_json::from_slice::<Release>(&answer)
        .ok()
        .and_then(|release| release.tag_name.parse().ok())
        .ok_or(UpdateError::Unexpected)
}

/// What the checks remember between starts, in `updates.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    /// When GitHub was last asked, in seconds since 1970.
    checked_at: Option<u64>,
    /// The latest version it named.
    latest: Option<String>,
    /// The version the user does not want to hear about.
    skipped: Option<String>,
}

/// The checks of one installed app, with their memory on disk.
#[derive(Debug, Clone)]
pub struct UpdateChecks {
    memory: PathBuf,
    current: Version,
}

impl UpdateChecks {
    /// Keep the memory in `updates.json` next to the settings file.
    pub fn beside(settings: &Path, current: Version) -> Self {
        Self {
            memory: settings.with_file_name("updates.json"),
            current,
        }
    }

    /// The check nobody asked for. Returns a newer version the user has not
    /// skipped, and calls `fetch` at most once a day; in between it answers
    /// from memory. A day without a connection does not count as asked.
    ///
    /// With `enabled` off it does nothing at all.
    pub fn automatic(
        &self,
        enabled: bool,
        now: SystemTime,
        fetch: impl FnOnce() -> Result<Version, UpdateError>,
    ) -> Option<UpdateStatus> {
        if !enabled {
            return None;
        }
        let mut memory = self.load();
        let now = seconds(now);
        // A time in the future means the clock was set back since.
        let due = memory
            .checked_at
            .is_none_or(|checked| checked > now || now - checked >= DAY);
        if due {
            let before = memory.checked_at.replace(now);
            // Without a memory every start would ask GitHub again.
            self.save(&memory).ok()?;
            match fetch() {
                Ok(latest) => memory.latest = Some(latest.to_string()),
                Err(UpdateError::Unreachable) => memory.checked_at = before,
                Err(_) => {}
            }
            // The user may have skipped a version while GitHub was answering.
            memory.skipped = self.load().skipped;
            self.save(&memory).ok()?;
        }
        let latest = memory
            .latest
            .filter(|v| memory.skipped.as_ref() != Some(v))?;
        Some(UpdateStatus::new(self.current, latest.parse().ok()?)).filter(|s| s.available)
    }

    /// The check the user asked for: always asks, and also answers when there
    /// is nothing new or the version was skipped.
    ///
    /// # Errors
    /// The reason from `fetch`.
    pub fn on_request(
        &self,
        now: SystemTime,
        fetch: impl FnOnce() -> Result<Version, UpdateError>,
    ) -> Result<UpdateStatus, UpdateError> {
        let latest = fetch()?;
        let mut memory = self.load();
        memory.checked_at = Some(seconds(now));
        memory.latest = Some(latest.to_string());
        // Forgetting only costs one more check tomorrow.
        let _ = self.save(&memory);
        Ok(UpdateStatus::new(self.current, latest))
    }

    /// Stay quiet about `version`. A later one is announced again.
    ///
    /// # Errors
    /// When it is not a version, or cannot be saved.
    pub fn skip(&self, version: &str) -> Result<(), UpdateError> {
        let version: Version = version.parse()?;
        let mut memory = self.load();
        memory.skipped = Some(version.to_string());
        self.save(&memory)
            .map_err(|error| UpdateError::Memory(error.to_string()))
    }

    /// A missing or damaged file only means the next check starts over.
    fn load(&self) -> Memory {
        std::fs::read(&self.memory)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, memory: &Memory) -> std::io::Result<()> {
        crate::atomic_file::write(&self.memory, &serde_json::to_vec_pretty(memory)?)
    }
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const START: Duration = Duration::from_secs(1_800_000_000);
    fn at(hours: u64) -> SystemTime {
        UNIX_EPOCH + START + Duration::from_secs(hours * 3600)
    }
    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }
    fn checks(dir: &tempfile::TempDir, current: &str) -> UpdateChecks {
        UpdateChecks::beside(&dir.path().join("settings.toml"), version(current))
    }
    fn not_asked() -> Result<Version, UpdateError> {
        panic!("GitHub must not be asked")
    }
    fn names(latest: &str) -> impl FnOnce() -> Result<Version, UpdateError> {
        let latest = version(latest);
        move || Ok(latest)
    }

    #[test]
    fn versions_compare_by_number_and_refuse_anything_else() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(version("v1.0.0") > version("0.99.99"));
        assert_eq!(version("v0.9.4").to_string(), "0.9.4");
        assert_eq!(
            version("0.9.4").page(),
            "https://github.com/izkac/quickthorn/releases/tag/v0.9.4"
        );
        for bad in [
            "",
            "v",
            "1.2",
            "1.2.3.4",
            "1.2.3-rc1",
            "+1.2.3",
            "1..3",
            "1.2.3/../../evil",
            "99999999999999999999999.0.0",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_newer_version_is_announced_and_github_is_asked_once_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        let first = checks.automatic(true, at(0), names("0.9.4")).unwrap();
        assert_eq!(
            (first.current.as_str(), first.latest.as_str()),
            ("0.9.3", "0.9.4")
        );
        // The next starts answer from memory.
        assert_eq!(checks.automatic(true, at(23), not_asked), Some(first));
        let next = checks.automatic(true, at(24), names("0.9.5")).unwrap();
        assert_eq!(next.latest, "0.9.5");
        // After the update nothing is left to announce.
        let updated = UpdateChecks {
            current: version("0.9.5"),
            ..checks
        };
        assert_eq!(updated.automatic(true, at(25), not_asked), None);
    }

    #[test]
    fn switched_off_it_neither_asks_nor_announces_nor_writes() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        assert_eq!(checks.automatic(false, at(0), not_asked), None);
        assert!(!checks.memory.exists());
        // Not even what it already knows.
        checks.automatic(true, at(0), names("0.9.4")).unwrap();
        assert_eq!(checks.automatic(false, at(1), not_asked), None);
    }

    #[test]
    fn no_connection_is_tried_again_but_a_refusal_waits_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        let offline = || Err(UpdateError::Unreachable);
        assert_eq!(checks.automatic(true, at(0), offline), None);
        assert!(checks.automatic(true, at(1), names("0.9.4")).is_some());
        // Offline on a later day keeps what is known.
        assert!(checks.automatic(true, at(30), offline).is_some());
        let refused = || Err(UpdateError::Refused(403));
        assert!(checks.automatic(true, at(31), refused).is_some());
        assert!(checks.automatic(true, at(32), not_asked).is_some());
    }

    #[test]
    fn a_skipped_version_stays_quiet_until_a_later_one() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        checks.automatic(true, at(0), names("0.9.4")).unwrap();
        checks.skip("0.9.4").unwrap();
        assert_eq!(checks.automatic(true, at(1), not_asked), None);
        // Asking for it still answers, and does not undo the skip.
        let asked = checks.on_request(at(2), names("0.9.4")).unwrap();
        assert!(asked.available);
        assert_eq!(checks.automatic(true, at(3), not_asked), None);
        assert!(checks.automatic(true, at(26), names("0.9.5")).is_some());
        assert!(checks.skip("../0.9.5").is_err());
    }

    #[test]
    fn a_version_skipped_while_github_answers_stays_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        let during = checks.clone();
        let answer = checks.automatic(true, at(0), || {
            during.skip("0.9.4").unwrap();
            Ok(version("0.9.4"))
        });
        assert_eq!(answer, None);
    }

    #[test]
    fn asking_reports_no_news_and_counts_as_todays_check() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.4");
        let status = checks.on_request(at(0), names("0.9.4")).unwrap();
        assert!(!status.available);
        assert_eq!(checks.automatic(true, at(1), not_asked), None);
        assert_eq!(
            checks.on_request(at(2), || Err(UpdateError::Unreachable)),
            Err(UpdateError::Unreachable)
        );
    }

    #[test]
    fn a_damaged_memory_or_a_clock_set_back_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let checks = checks(&dir, "0.9.3");
        std::fs::write(&checks.memory, "{ not json").unwrap();
        assert!(checks.automatic(true, at(48), names("0.9.4")).is_some());
        assert!(checks.automatic(true, at(0), names("0.9.5")).is_some());
    }

    #[test]
    fn without_a_place_for_its_memory_it_does_not_ask() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        let checks = UpdateChecks::beside(&dir.path().join("file/settings.toml"), version("0.9.3"));
        assert_eq!(checks.automatic(true, at(0), not_asked), None);
    }

    /// Answers one request with `answer` and returns what was sent.
    fn serve(answer: String) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = format!("http://{}/latest", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        });
        (feed, served)
    }
    fn http(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn the_request_says_nothing_about_the_user() {
        let (feed, served) = serve(http("200 OK", r#"{"tag_name":"v0.9.4","body":"News"}"#));
        assert_eq!(fetch_from(&feed), Ok(version("0.9.4")));
        let request = served.join().unwrap().to_lowercase();
        let host = feed
            .trim_start_matches("http://")
            .trim_end_matches("/latest");
        assert_eq!(
            request
                .lines()
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>(),
            [
                "get /latest http/1.1",
                "accept: application/vnd.github+json",
                "user-agent: quickthorn",
                &format!("host: {host}"),
            ]
        );
    }

    #[test]
    fn other_answers_are_explained() {
        let (feed, _) = serve(http("403 Forbidden", "{}"));
        assert_eq!(fetch_from(&feed), Err(UpdateError::Refused(403)));
        for body in ["<html>", r#"{"tag_name":"nightly"}"#, "{}"] {
            let (feed, _) = serve(http("200 OK", body));
            assert_eq!(fetch_from(&feed), Err(UpdateError::Unexpected), "{body}");
        }
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let feed = format!("http://{}/", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(fetch_from(&feed), Err(UpdateError::Unreachable));
    }
}
