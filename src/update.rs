//! Software versions and update checks.
//!
//! The app's version is the `version` in Cargo.toml (`CARGO_PKG_VERSION`). Releases are
//! published on GitHub as tags like `v2.1.0`; this module asks GitHub's public API for the
//! latest release, compares versions, and tells the panel when a newer one exists. The
//! download itself happens in the browser from the release page: the app never downloads
//! or runs code on its own (see README "Updates" for how to add signed self-updating).
//!
//! The HTTPS request goes through WinHTTP (part of Windows): TLS, certificate checks and the
//! system proxy settings are the operating system's, nothing is hand-rolled.

use std::cmp::Ordering as CmpOrdering;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::shared::{self, shared, LockExt};

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// How often automatic checks may run.
const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;
/// Wait after start-up before the first automatic check (don't slow down log-in).
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// Biggest response accepted from the API.
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

// ---------------------------------------------------------------------------- versions

/// A semantic version: `MAJOR.MINOR.PATCH` with an optional `-prerelease` part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
    pre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionError {
    Empty,
    /// A part that isn't a number, or more than three numeric parts.
    BadNumber(String),
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VersionError::Empty => write!(f, "empty version"),
            VersionError::BadNumber(p) => write!(f, "'{p}' is not a version number"),
        }
    }
}

impl std::error::Error for VersionError {}

impl Version {
    /// Reads `2.1.0`, `v2.1`, `V3`, `2.1.0-beta.2` or `2.1.0+build5` (build data ignored).
    pub fn parse(s: &str) -> Result<Self, VersionError> {
        let s = s.trim();
        let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
        let s = s.split('+').next().unwrap_or("");
        if s.is_empty() {
            return Err(VersionError::Empty);
        }
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.chars().take(64).collect::<String>())),
            Some((c, _)) => (c, None),
            None => (s, None),
        };
        let mut nums = [0u32; 3];
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() > 3 {
            return Err(VersionError::BadNumber(core.chars().take(32).collect()));
        }
        for (i, p) in parts.iter().enumerate() {
            nums[i] = p.parse::<u32>().map_err(|_| VersionError::BadNumber(p.chars().take(32).collect()))?;
        }
        Ok(Version { major: nums[0], minor: nums[1], patch: nums[2], pre })
    }

    pub fn current() -> Self {
        // CARGO_PKG_VERSION is always valid semver (cargo refuses to build otherwise).
        Version::parse(CURRENT).unwrap_or(Version { major: 0, minor: 0, patch: 0, pre: None })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(p) = &self.pre {
            write!(f, "-{p}")?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| {
            // A pre-release comes before the release of the same number.
            match (&self.pre, &other.pre) {
                (None, None) => CmpOrdering::Equal,
                (None, Some(_)) => CmpOrdering::Greater,
                (Some(_), None) => CmpOrdering::Less,
                (Some(a), Some(b)) => cmp_prerelease(a, b),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

/// Semver rule: dot-separated identifiers, numeric ones compared as numbers and ranked below
/// alphanumeric ones; a shorter list ranks lower when all shared parts are equal.
fn cmp_prerelease(a: &str, b: &str) -> CmpOrdering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return CmpOrdering::Equal,
            (None, Some(_)) => return CmpOrdering::Less,
            (Some(_), None) => return CmpOrdering::Greater,
            (Some(x), Some(y)) => {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(n), Ok(m)) => n.cmp(&m),
                    (Ok(_), Err(_)) => CmpOrdering::Less,
                    (Err(_), Ok(_)) => CmpOrdering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if o != CmpOrdering::Equal {
                    return o;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------- update source

/// A GitHub repository, validated so it can be put into a URL safely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    owner: String,
    name: String,
}

impl Repo {
    /// From `https://github.com/OWNER/NAME` (an optional trailing `/` or `.git` is allowed).
    pub fn from_url(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("https://github.com/")?;
        let rest = rest.trim_end_matches('/');
        let rest = rest.strip_suffix(".git").unwrap_or(rest);
        let (owner, name) = rest.split_once('/')?;
        let ok = |s: &str| !s.is_empty() && s.len() <= 100 && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
        (ok(owner) && ok(name)).then(|| Repo { owner: owner.to_string(), name: name.to_string() })
    }

    /// The repository this build was made from (Cargo.toml `repository`).
    pub fn of_this_build() -> Option<Self> {
        Repo::from_url(env!("CARGO_PKG_REPOSITORY"))
    }

    fn api_path(&self) -> String {
        format!("/repos/{}/{}/releases/latest", self.owner, self.name)
    }

    fn releases_prefix(&self) -> String {
        format!("https://github.com/{}/{}/releases/", self.owner, self.name)
    }

    /// The page listing every release.
    pub fn releases_page(&self) -> String {
        format!("{}latest", self.releases_prefix())
    }

    /// Only ever open pages inside this repository's releases, whatever the API returned.
    fn safe_page(&self, from_api: Option<&str>) -> String {
        match from_api {
            Some(u) if u.starts_with(&self.releases_prefix()) && u.len() < 512 && !u.chars().any(|c| c.is_whitespace() || c.is_control()) => u.to_string(),
            _ => self.releases_page(),
        }
    }
}

// ---------------------------------------------------------------------------- status

/// A newer release that can be downloaded.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// Release page on GitHub (validated to belong to our repository).
    pub page: String,
}

/// What the panel shows in its Updates card.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum UpdateStatus {
    #[default]
    NotChecked,
    Checking,
    UpToDate,
    Available(Release),
    Failed(String),
    /// No repository is configured for this build.
    NoSource,
}

/// Why a check failed. Messages are short and contain no personal data.
#[derive(Debug)]
pub enum UpdateError {
    Http(String),
    Status(u32),
    NoReleases,
    BadResponse(String),
    Version(VersionError),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Http(m) => write!(f, "couldn't reach GitHub ({m})"),
            UpdateError::Status(403) | UpdateError::Status(429) => write!(f, "GitHub is limiting requests, try again later"),
            UpdateError::Status(c) => write!(f, "GitHub answered with status {c}"),
            UpdateError::NoReleases => write!(f, "no releases have been published yet"),
            UpdateError::BadResponse(m) => write!(f, "unexpected answer from GitHub ({m})"),
            UpdateError::Version(e) => write!(f, "release has a bad version tag ({e})"),
        }
    }
}

impl std::error::Error for UpdateError {}

/// Turns the API's JSON into a release, if it's newer than `current`.
pub fn newer_release(repo: &Repo, json: &str, current: &Version) -> Result<Option<Release>, UpdateError> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| UpdateError::BadResponse(format!("line {}", e.line())))?;
    if v.get("draft").and_then(serde_json::Value::as_bool) == Some(true) || v.get("prerelease").and_then(serde_json::Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let tag = v.get("tag_name").and_then(serde_json::Value::as_str).ok_or_else(|| UpdateError::BadResponse("no tag".into()))?;
    let version = Version::parse(tag).map_err(UpdateError::Version)?;
    if &version <= current {
        return Ok(None);
    }
    let page = repo.safe_page(v.get("html_url").and_then(serde_json::Value::as_str));
    Ok(Some(Release { version, page }))
}

// ---------------------------------------------------------------------------- checking

static RUNNING: AtomicBool = AtomicBool::new(false);

fn set_status(s: UpdateStatus) {
    *shared().update.locked() = s;
    shared::repaint();
}

fn check_blocking(repo: &Repo) -> Result<Option<Release>, UpdateError> {
    let agent = format!("BatteryBuddy-UpdateCheck/{CURRENT}");
    let resp = http::get_https("api.github.com", &repo.api_path(), &agent, MAX_BODY_BYTES).map_err(UpdateError::Http)?;
    match resp.status {
        200 => {}
        404 => return Err(UpdateError::NoReleases),
        s => return Err(UpdateError::Status(s)),
    }
    let text = String::from_utf8(resp.body).map_err(|_| UpdateError::BadResponse("not text".into()))?;
    newer_release(repo, &text, &Version::current())
}

/// Checks now on a background thread (does nothing if a check is already running).
pub fn check_now() {
    let Some(repo) = Repo::of_this_build() else {
        set_status(UpdateStatus::NoSource);
        return;
    };
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    set_status(UpdateStatus::Checking);
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        let status = match check_blocking(&repo) {
            Ok(Some(r)) => UpdateStatus::Available(r),
            Ok(None) => UpdateStatus::UpToDate,
            Err(e) => UpdateStatus::Failed(e.to_string()),
        };
        if !matches!(status, UpdateStatus::Failed(_)) {
            let mut st = shared().settings.locked().clone();
            st.update_last_check = shared::now_ms() / 1000;
            st.save();
            *shared().settings.locked() = st;
        }
        set_status(status);
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
        set_status(UpdateStatus::Failed("couldn't start the check".into()));
    }
}

/// Runs one check right away and describes the result (for `--check-update`).
pub fn check_to_text() -> String {
    let Some(repo) = Repo::of_this_build() else { return "No update source configured for this build.\n".into() };
    match check_blocking(&repo) {
        Ok(Some(r)) => format!("This is {CURRENT}. Version {} is available: {}\n", r.version, r.page),
        Ok(None) => format!("This is {CURRENT}, the latest version.\n"),
        Err(e) => format!("This is {CURRENT}. Couldn't check: {e}\n"),
    }
}

/// Whether an automatic check is due.
pub fn is_due(auto: bool, last_check_secs: u64, now_secs: u64) -> bool {
    auto && now_secs.saturating_sub(last_check_secs) >= CHECK_EVERY_SECS
}

/// Background thread: checks once a day when automatic checks are on.
pub fn start_auto_checker() {
    let _ = std::thread::Builder::new().name("update-timer".into()).spawn(|| {
        std::thread::sleep(FIRST_CHECK_DELAY);
        loop {
            let (auto, last) = {
                let s = shared().settings.locked();
                (s.auto_update, s.update_last_check)
            };
            if is_due(auto, last, shared::now_ms() / 1000) {
                check_now();
            }
            std::thread::sleep(Duration::from_secs(60 * 60));
        }
    });
}

// ---------------------------------------------------------------------------- WinHTTP

mod http {
    //! Minimal HTTPS GET over WinHTTP. All `unsafe` FFI for networking lives here.

    use std::ffi::c_void;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Networking::WinHttp::*;

    pub struct Response {
        pub status: u32,
        pub body: Vec<u8>,
    }

    /// Owns a WinHTTP handle and closes it when dropped.
    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void, what: &str) -> Result<Self, String> {
            if raw.is_null() {
                Err(format!("{what} failed: {}", last_error()))
            } else {
                Ok(Handle(raw))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the pointer came from a successful WinHttpOpen/Connect/OpenRequest and is
            // closed exactly once, here. Child handles are dropped before parents because they
            // are declared later in `get_https` (reverse drop order).
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    fn last_error() -> String {
        let e = windows::core::Error::from_win32();
        format!("error 0x{:08X}", e.code().0 as u32)
    }

    fn wide(s: &str) -> HSTRING {
        HSTRING::from(s)
    }

    /// GET `https://{host}{path}` with a JSON accept header. TLS 1.2+ only, 15 s timeouts,
    /// at most `max_bytes` of body.
    pub fn get_https(host: &str, path: &str, agent: &str, max_bytes: usize) -> Result<Response, String> {
        let agent_w = wide(agent);
        let host_w = wide(host);
        let path_w = wide(path);
        let verb = wide("GET");
        // SAFETY: every string passed is an HSTRING that outlives the call using it; handles
        // are wrapped in `Handle` right away so they are closed on every return path; buffer
        // pointers and lengths come from live Vecs / locals of the stated size.
        unsafe {
            let session = Handle::new(WinHttpOpen(PCWSTR(agent_w.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0), "open")?;
            let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 15_000);
            let protocols: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            // TLS 1.3 isn't known to older Windows 10 builds; fall back to 1.2 only.
            if WinHttpSetOption(Some(session.0 as *const c_void), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&protocols.to_ne_bytes())).is_err() {
                let tls12: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
                let _ = WinHttpSetOption(Some(session.0 as *const c_void), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&tls12.to_ne_bytes()));
            }
            let connect = Handle::new(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0), "connect")?;
            let request = Handle::new(
                WinHttpOpenRequest(connect.0, PCWSTR(verb.as_ptr()), PCWSTR(path_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE),
                "request",
            )?;
            let headers: Vec<u16> = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n".encode_utf16().collect();
            WinHttpAddRequestHeaders(request.0, &headers, WINHTTP_ADDREQ_FLAG_ADD).map_err(|_| format!("headers failed: {}", last_error()))?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(|_| format!("send failed: {}", last_error()))?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|_| format!("no response: {}", last_error()))?;

            let mut status: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut len,
                std::ptr::null_mut(),
            )
            .map_err(|_| format!("status failed: {}", last_error()))?;

            let mut body = Vec::new();
            let mut chunk = vec![0u8; 16 * 1024];
            // `chunk.len()` is 16 KiB, so the conversion to the API's u32 can't truncate.
            let chunk_len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            loop {
                let mut read = 0u32;
                WinHttpReadData(request.0, chunk.as_mut_ptr() as *mut c_void, chunk_len, &mut read).map_err(|_| format!("read failed: {}", last_error()))?;
                if read == 0 {
                    break;
                }
                let n = (read as usize).min(chunk.len());
                if body.len() + n > max_bytes {
                    return Err("response too large".into());
                }
                body.extend_from_slice(&chunk[..n]);
            }
            Ok(Response { status, body })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        match Version::parse(s) {
            Ok(v) => v,
            Err(e) => panic!("{s}: {e}"),
        }
    }

    #[test]
    fn parses_versions() {
        assert_eq!(v("v2.1.0").to_string(), "2.1.0");
        assert_eq!(v("2.1").to_string(), "2.1.0");
        assert_eq!(v("V3").to_string(), "3.0.0");
        assert_eq!(v("2.0.0-beta.2+build9").to_string(), "2.0.0-beta.2");
        assert!(Version::parse("").is_err());
        assert!(Version::parse("v").is_err());
        assert!(Version::parse("1.2.3.4").is_err());
        assert!(Version::parse("one.two").is_err());
        assert!(Version::parse("99999999999.0.0").is_err(), "overflow is an error, not a wrap");
    }

    #[test]
    fn orders_versions() {
        assert!(v("2.0.0") > v("1.9.9"));
        assert!(v("2.0.10") > v("2.0.9"));
        assert!(v("2.0.0") > v("2.0.0-rc.1"));
        assert!(v("2.0.0-rc.2") > v("2.0.0-rc.1"));
        assert!(v("2.0.0-rc.10") > v("2.0.0-rc.9"));
        assert!(v("2.0.0-beta") < v("2.0.0-beta.1"));
        assert!(v("2.0.0-alpha.beta") > v("2.0.0-alpha.1"));
        assert_eq!(v("v2.0").cmp(&v("2.0.0")), CmpOrdering::Equal);
    }

    #[test]
    fn current_version_parses() {
        assert_eq!(Version::current().to_string(), CURRENT);
    }

    #[test]
    fn repo_validation() {
        let r = Repo::from_url("https://github.com/someone/Some-App.git/");
        assert_eq!(r, Some(Repo { owner: "someone".into(), name: "Some-App".into() }));
        assert_eq!(Repo::from_url("http://github.com/a/b"), None, "https only");
        assert_eq!(Repo::from_url("https://evil.com/a/b"), None);
        assert_eq!(Repo::from_url("https://github.com/a/b/c"), None);
        assert_eq!(Repo::from_url("https://github.com/../b"), None);
        assert_eq!(Repo::from_url("https://github.com/a/b?x=1"), None);
        assert_eq!(Repo::from_url(""), None);
    }

    fn repo() -> Repo {
        Repo { owner: "o".into(), name: "r".into() }
    }

    #[test]
    fn finds_newer_release() {
        let json = r#"{"tag_name":"v9.0.0","html_url":"https://github.com/o/r/releases/tag/v9.0.0","draft":false,"prerelease":false}"#;
        let got = newer_release(&repo(), json, &v("2.0.0")).ok().flatten();
        assert_eq!(got.map(|r| (r.version.to_string(), r.page)), Some(("9.0.0".into(), "https://github.com/o/r/releases/tag/v9.0.0".into())));
    }

    #[test]
    fn ignores_older_equal_and_prerelease() {
        let old = r#"{"tag_name":"v1.0.0","html_url":"https://github.com/o/r/releases/tag/v1.0.0"}"#;
        assert!(matches!(newer_release(&repo(), old, &v("2.0.0")), Ok(None)));
        let same = r#"{"tag_name":"2.0.0"}"#;
        assert!(matches!(newer_release(&repo(), same, &v("2.0.0")), Ok(None)));
        let pre = r#"{"tag_name":"v3.0.0-rc.1","prerelease":true}"#;
        assert!(matches!(newer_release(&repo(), pre, &v("2.0.0")), Ok(None)));
    }

    #[test]
    fn foreign_links_are_replaced() {
        let json = r#"{"tag_name":"v9.0.0","html_url":"https://evil.example/download.exe"}"#;
        let got = newer_release(&repo(), json, &v("2.0.0")).ok().flatten().map(|r| r.page);
        assert_eq!(got.as_deref(), Some("https://github.com/o/r/releases/latest"));
    }

    #[test]
    fn bad_json_and_tags_are_errors() {
        assert!(matches!(newer_release(&repo(), "not json", &v("1.0.0")), Err(UpdateError::BadResponse(_))));
        assert!(matches!(newer_release(&repo(), "{}", &v("1.0.0")), Err(UpdateError::BadResponse(_))));
        assert!(matches!(newer_release(&repo(), r#"{"tag_name":"latest"}"#, &v("1.0.0")), Err(UpdateError::Version(_))));
    }

    #[test]
    fn due_rules() {
        assert!(is_due(true, 0, CHECK_EVERY_SECS));
        assert!(!is_due(true, 100, 100 + CHECK_EVERY_SECS - 1));
        assert!(!is_due(false, 0, u64::MAX));
        assert!(!is_due(true, u64::MAX, 0), "clock going backwards never triggers");
    }
}
