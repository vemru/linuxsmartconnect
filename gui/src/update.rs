//! In-app update checking, verified downloading, and installation for `smartconnect-gui`.
//!
//! Security model:
//! - Queries only `https://api.github.com/repos/vemru/linuxsmartconnect/...` over HTTPS 1.2+.
//! - Reconstructs every release download and release-page URL from the pinned repository constant,
//!   a strictly validated SemVer tag, and a validated asset filename — JSON URLs are never trusted.
//! - Requires an exact, single SHA-256 match in `SHA256SUMS` from the same release tag and verifies
//!   the downloaded file in Rust with `sha2::Sha256` before executing or passing it to a package
//!   manager.
//! - Stages downloads in a `0700` per-user directory (or a `0600` `create_new` sibling file for
//!   portable AppImage atomic replacement) and removes partial or mismatched files immediately.
//! - Invokes host tools (`curl`, `pkexec`, package managers, downloaded AppImages) with AppImage
//!   library/path overrides stripped so bundled libraries never break host binaries.

use std::cmp::Ordering;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const REPO: &str = "vemru/linuxsmartconnect";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE_URL: &str = "https://github.com/vemru/linuxsmartconnect/releases";
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

const API_LATEST_URL: &str = "https://api.github.com/repos/vemru/linuxsmartconnect/releases/latest";
const API_RELEASES_URL: &str =
    "https://api.github.com/repos/vemru/linuxsmartconnect/releases?per_page=10";
const MAX_METADATA_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const METADATA_TIMEOUT_SECS: u64 = 30;
const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;
const DOWNLOAD_TIMEOUT_SECS: u64 = 600;
const POLL_INTERVAL: Duration = Duration::from_millis(150);

// ── SemVer (matching .github/scripts/release_metadata.py) ───────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prerelease {
    Alpha(u64),
    Beta(u64),
    Rc(u64),
}

impl Prerelease {
    fn rank(self) -> (u8, u64) {
        match self {
            Self::Alpha(n) => (0, n),
            Self::Beta(n) => (1, n),
            Self::Rc(n) => (2, n),
        }
    }

    fn channel(self) -> &'static str {
        match self {
            Self::Alpha(_) => "alpha",
            Self::Beta(_) => "beta",
            Self::Rc(_) => "rc",
        }
    }

    fn number(self) -> u64 {
        match self {
            Self::Alpha(n) | Self::Beta(n) | Self::Rc(n) => n,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<Prerelease>,
}

fn parse_strict_number(s: &str) -> Result<u64, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid version number: {s:?}"));
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(format!("leading zero in version number: {s:?}"));
    }
    s.parse::<u64>()
        .map_err(|_| format!("version number out of range: {s:?}"))
}

impl Version {
    /// Parses `X.Y.Z` or `X.Y.Z-(alpha|beta|rc).N`, with an optional leading `v`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.strip_prefix('v').unwrap_or(raw);
        let (core, pre_str) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let (Some(maj), Some(min), Some(pat), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("unsupported version format: {raw:?}"));
        };
        let major = parse_strict_number(maj)?;
        let minor = parse_strict_number(min)?;
        let patch = parse_strict_number(pat)?;
        let pre = match pre_str {
            None => None,
            Some(p) => {
                let (channel, num_str) = p
                    .split_once('.')
                    .ok_or_else(|| format!("invalid prerelease suffix: {raw:?}"))?;
                let num = parse_strict_number(num_str)?;
                Some(match channel {
                    "alpha" => Prerelease::Alpha(num),
                    "beta" => Prerelease::Beta(num),
                    "rc" => Prerelease::Rc(num),
                    _ => return Err(format!("unsupported prerelease channel: {channel:?}")),
                })
            }
        };
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn current() -> Self {
        Self::parse(CURRENT_VERSION).expect("CARGO_PKG_VERSION must follow release schema")
    }

    pub fn is_prerelease(self) -> bool {
        self.pre.is_some()
    }

    pub fn display(self) -> String {
        match self.pre {
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
            Some(p) => format!(
                "{}.{}.{}-{}.{}",
                self.major,
                self.minor,
                self.patch,
                p.channel(),
                p.number()
            ),
        }
    }

    pub fn tag(self) -> String {
        format!("v{}", self.display())
    }

    pub fn arch_version(self) -> String {
        match self.pre {
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
            Some(p) => format!(
                "{}.{}.{}{}.{}",
                self.major,
                self.minor,
                self.patch,
                p.channel(),
                p.number()
            ),
        }
    }

    pub fn appimage_asset(self) -> String {
        format!("Smart_Connect-{}-anylinux-x86_64.AppImage", self.display())
    }

    pub fn arch_asset(self) -> String {
        format!(
            "smartconnect-linux-{}-1-x86_64.pkg.tar.zst",
            self.arch_version()
        )
    }

    pub fn rpm_asset(self) -> String {
        format!("smartconnect-linux-{}-1.fc44.x86_64.rpm", self.display())
    }

    pub fn deb_asset(self) -> String {
        format!("smartconnect-linux_{}-1_amd64.deb", self.display())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.rank().cmp(&b.rank()),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// ── Release metadata & URL construction ─────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetInfo {
    pub name: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: Version,
    pub published_date: Option<String>,
    pub notes: String,
    pub assets: Vec<AssetInfo>,
    pub has_checksums: bool,
}

impl ReleaseInfo {
    pub fn find_asset(&self, name: &str) -> Option<&AssetInfo> {
        if !self.has_checksums {
            return None;
        }
        self.assets.iter().find(|a| a.name == name)
    }

    pub fn page_url(&self) -> String {
        release_page_url(self.version)
    }
}

pub fn release_page_url(version: Version) -> String {
    format!("https://github.com/{REPO}/releases/tag/{}", version.tag())
}

pub fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains("..") {
        return Err(format!("invalid asset name: {name:?}"));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(format!("unexpected characters in asset name: {name:?}"));
    }
    Ok(())
}

pub fn release_download_url(version: Version, asset: &str) -> Result<String, String> {
    validate_asset_name(asset)?;
    Ok(format!(
        "https://github.com/{REPO}/releases/download/{}/{asset}",
        version.tag()
    ))
}

fn parse_release_object(obj: &Value, allow_prerelease: bool) -> Option<ReleaseInfo> {
    if obj.get("draft").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let is_pre = obj.get("prerelease").and_then(Value::as_bool) == Some(true);
    if is_pre && !allow_prerelease {
        return None;
    }
    let tag = obj.get("tag_name").and_then(Value::as_str)?;
    if !tag.starts_with('v') {
        return None;
    }
    let version = Version::parse(tag).ok()?;
    if version.is_prerelease() && !allow_prerelease {
        return None;
    }
    let published_date = obj
        .get("published_at")
        .and_then(Value::as_str)
        .and_then(|s| s.get(..10))
        .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-')
        .map(str::to_owned);
    let notes = obj
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut assets = Vec::new();
    let mut has_checksums = false;
    if let Some(arr) = obj.get("assets").and_then(Value::as_array) {
        for item in arr {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            if name == "SHA256SUMS" {
                has_checksums = true;
                continue;
            }
            if validate_asset_name(name).is_ok() {
                assets.push(AssetInfo {
                    name: name.to_owned(),
                    size: item.get("size").and_then(Value::as_u64),
                });
            }
        }
    }
    Some(ReleaseInfo {
        version,
        published_date,
        notes,
        assets,
        has_checksums,
    })
}

pub fn parse_latest_release(json: &str) -> Result<ReleaseInfo, String> {
    let val: Value =
        serde_json::from_str(json).map_err(|e| format!("invalid release JSON: {e}"))?;
    parse_release_object(&val, false)
        .ok_or_else(|| "latest release metadata did not contain a stable version tag".to_owned())
}

pub fn parse_releases_list(json: &str, allow_prerelease: bool) -> Result<ReleaseInfo, String> {
    let val: Value =
        serde_json::from_str(json).map_err(|e| format!("invalid release JSON: {e}"))?;
    let arr = val
        .as_array()
        .ok_or_else(|| "expected a list of releases from GitHub".to_owned())?;
    arr.iter()
        .filter_map(|item| parse_release_object(item, allow_prerelease))
        .max_by_key(|r| r.version)
        .ok_or_else(|| "no matching releases found".to_owned())
}

/// Converts simple Markdown release notes into clean plain text (never Pango markup).
pub fn format_release_notes(markdown: &str) -> String {
    let mut out = String::new();
    for line in markdown.lines() {
        let trimmed = line.trim_end();
        let cleaned = if let Some(rest) = trimmed.strip_prefix("### ") {
            rest.to_owned()
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            rest.to_owned()
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            rest.to_owned()
        } else if let Some(rest) = trimmed.strip_prefix("- ") {
            format!("• {rest}")
        } else if let Some(rest) = trimmed.strip_prefix("* ") {
            format!("• {rest}")
        } else {
            trimmed.to_owned()
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&cleaned);
    }
    out.trim().to_owned()
}

// ── SHA-256 manifest verification ───────────────────────────────────────────

/// Matches `packaging/web-install.sh`: requires strictly one valid `<64-hex>  <asset>` or
/// `<64-hex> *<asset>` entry for `asset`, rejecting duplicates, trailing tokens, or bad hex.
pub fn parse_sha256sums(manifest: &str, asset: &str) -> Result<String, String> {
    validate_asset_name(asset)?;
    let mut found: Option<String> = None;
    let mut mentions = 0usize;
    for line in manifest.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(_digest_token) = fields.next() else {
            continue;
        };
        let Some(name_token) = fields.next() else {
            continue;
        };
        let normalized_name = name_token.strip_prefix('*').unwrap_or(name_token);
        if normalized_name != asset {
            continue;
        }
        mentions += 1;
        let expected_text_sep = format!("  {asset}");
        let expected_bin_sep = format!(" *{asset}");
        if line.len() != 64 + 2 + asset.len() {
            return Err(format!("malformed SHA256SUMS entry for {asset}"));
        }
        let (digest, rest) = line
            .split_at_checked(64)
            .ok_or("invalid checksum encoding")?;
        if !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || (rest != expected_text_sep && rest != expected_bin_sep)
        {
            return Err(format!("malformed SHA256SUMS entry for {asset}"));
        }
        found = Some(digest.to_ascii_lowercase());
    }
    if mentions != 1 {
        return Err(format!(
            "expected exactly one SHA256SUMS entry for {asset}, found {mentions}"
        ));
    }
    found.ok_or_else(|| format!("missing SHA256SUMS entry for {asset}"))
}

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let actual = sha256_file_hex(path).map_err(|e| format!("could not hash download: {e}"))?;
    if actual != expected_hex.to_ascii_lowercase() {
        return Err(format!(
            "SHA-256 verification failed (expected {expected_hex}, got {actual})"
        ));
    }
    Ok(())
}

// ── Installation detection ──────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallKind {
    /// Unpacked AppImage installed under `~/.local/opt/smartconnect-linux`.
    AppImageInstalled { opt_dir: PathBuf },
    /// Launched straight from a standalone `.AppImage` file.
    AppImagePortable { appimage: PathBuf, writable: bool },
    /// Arch Linux package (`pacman`) owning `/usr/bin/smartconnect-gui`.
    ArchPackage,
    /// Fedora RPM package (`rpm`) owning `/usr/bin/smartconnect-gui`.
    FedoraPackage { version_id: String, immutable: bool },
    /// Debian `.deb` package (`dpkg`) owning `/usr/bin/smartconnect-gui`.
    DebianPackage { version_id: String },
    /// Per-user source install under `<prefix>/bin/smartconnect-gui`.
    SourceInstall,
    /// Development build or unrecognized layout.
    Manual,
}

impl InstallKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AppImageInstalled { .. } => "AppImage (user install)",
            Self::AppImagePortable { .. } => "AppImage (portable)",
            Self::ArchPackage => "Arch Linux package",
            Self::FedoraPackage {
                immutable: true, ..
            } => "Fedora package (immutable desktop)",
            Self::FedoraPackage { .. } => "Fedora RPM package",
            Self::DebianPackage { .. } => "Debian package",
            Self::SourceInstall => "Source install",
            Self::Manual => "Manual / local build",
        }
    }

    pub fn strategy(&self, release: &ReleaseInfo, arch: &str) -> UpdateStrategy {
        if arch != "x86_64" {
            return UpdateStrategy::ManualOnly {
                reason: "Prebuilt releases are x86-64 only. Build this version from source or view the release page.".to_owned(),
                copy_command: matches!(self, Self::SourceInstall)
                    .then(|| "git pull && ./packaging/install.sh --enable".to_owned()),
            };
        }
        let ver = release.version;
        match self {
            Self::AppImageInstalled { .. } => {
                let name = ver.appimage_asset();
                match release.find_asset(&name) {
                    Some(asset) => UpdateStrategy::AppImageInstall {
                        asset: asset.clone(),
                    },
                    None => missing_asset_strategy(&name),
                }
            }
            Self::AppImagePortable {
                appimage,
                writable: true,
            } => {
                let name = ver.appimage_asset();
                match release.find_asset(&name) {
                    Some(asset) => UpdateStrategy::AppImageReplace {
                        asset: asset.clone(),
                        target: appimage.clone(),
                    },
                    None => missing_asset_strategy(&name),
                }
            }
            Self::AppImagePortable {
                writable: false, ..
            } => UpdateStrategy::ManualOnly {
                reason: "This AppImage's folder is not writable. Download the new AppImage from the release page.".to_owned(),
                copy_command: None,
            },
            Self::ArchPackage => {
                let name = ver.arch_asset();
                match release.find_asset(&name) {
                    Some(asset) => UpdateStrategy::NativePackage {
                        manager: NativeManager::Pacman,
                        asset: asset.clone(),
                    },
                    None => missing_asset_strategy(&name),
                }
            }
            Self::FedoraPackage {
                version_id,
                immutable,
            } => {
                if version_id != "44" {
                    return UpdateStrategy::ManualOnly {
                        reason: format!(
                            "Prebuilt RPMs target Fedora 44 (detected Fedora {version_id}). View the release page or install from source."
                        ),
                        copy_command: None,
                    };
                }
                let name = ver.rpm_asset();
                match release.find_asset(&name) {
                    Some(asset) => UpdateStrategy::NativePackage {
                        manager: if *immutable {
                            NativeManager::RpmOstree
                        } else {
                            NativeManager::Dnf
                        },
                        asset: asset.clone(),
                    },
                    None => missing_asset_strategy(&name),
                }
            }
            Self::DebianPackage { version_id } => {
                if version_id != "13" {
                    return UpdateStrategy::ManualOnly {
                        reason: format!(
                            "Prebuilt .deb packages target Debian 13 (detected Debian {version_id}). View the release page or use the AppImage."
                        ),
                        copy_command: None,
                    };
                }
                let name = ver.deb_asset();
                match release.find_asset(&name) {
                    Some(asset) => UpdateStrategy::NativePackage {
                        manager: NativeManager::Apt,
                        asset: asset.clone(),
                    },
                    None => missing_asset_strategy(&name),
                }
            }
            Self::SourceInstall => UpdateStrategy::ManualOnly {
                reason: "Installed from source. Pull the latest changes in your checkout and rebuild with install.sh.".to_owned(),
                copy_command: Some("git pull && ./packaging/install.sh --enable".to_owned()),
            },
            Self::Manual => UpdateStrategy::ManualOnly {
                reason: "This build was not installed from a release package. Download an update from GitHub Releases or rebuild from source.".to_owned(),
                copy_command: None,
            },
        }
    }
}

fn missing_asset_strategy(name: &str) -> UpdateStrategy {
    UpdateStrategy::ManualOnly {
        reason: format!(
            "This release does not include a verified {name} package and SHA256SUMS manifest."
        ),
        copy_command: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeManager {
    Pacman,
    Dnf,
    RpmOstree,
    Apt,
}

impl NativeManager {
    pub fn can_pkexec(self) -> bool {
        !matches!(self, Self::RpmOstree)
    }

    fn tool(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Dnf => "dnf",
            Self::RpmOstree => "rpm-ostree",
            Self::Apt => "apt",
        }
    }
}

const INSTALL_SCRIPT: &str = include_str!("install_verified.sh");

#[derive(Clone, Debug)]
pub struct VerifiedPackage {
    pub path: PathBuf,
    digest: String,
}

impl VerifiedPackage {
    pub fn install_command(&self, manager: NativeManager) -> String {
        format!(
            "sudo /bin/sh -c {} smartconnect {} {} < {}",
            shell_quote(INSTALL_SCRIPT),
            manager.tool(),
            self.digest,
            shell_quote(&self.path.to_string_lossy())
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStrategy {
    AppImageInstall {
        asset: AssetInfo,
    },
    AppImageReplace {
        asset: AssetInfo,
        target: PathBuf,
    },
    NativePackage {
        manager: NativeManager,
        asset: AssetInfo,
    },
    ManualOnly {
        reason: String,
        copy_command: Option<String>,
    },
}

pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Computes the destination filename for a portable AppImage update.
/// If the user kept the official versioned filename, use the new versioned filename in the same
/// folder; otherwise replace the custom filename in place.
pub fn portable_target_path(current: &Path, new_version: Version) -> PathBuf {
    let parent = current.parent().unwrap_or_else(|| Path::new("."));
    let file_name = current.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if file_name.starts_with("Smart_Connect-") && file_name.ends_with("-anylinux-x86_64.AppImage") {
        parent.join(new_version.appimage_asset())
    } else {
        current.to_path_buf()
    }
}

fn os_release_version_id(content: &str) -> String {
    for line in content.lines() {
        if let Some(val) = line.strip_prefix("VERSION_ID=") {
            return val.trim().trim_matches('"').trim_matches('\'').to_owned();
        }
    }
    "unknown".to_owned()
}

fn is_dir_writable(dir: &Path) -> bool {
    // Check via a brief access(2) W_OK | X_OK probe without creating files.
    use std::ffi::CString;
    let Ok(cpath) = CString::new(dir.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    // SAFETY: valid NUL-terminated path passed to POSIX access(2).
    unsafe { libc::access(cpath.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

pub fn detect_install_kind() -> InstallKind {
    if let Some(appimage_os) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        let appimage = PathBuf::from(appimage_os);
        let writable = appimage.parent().is_some_and(is_dir_writable);
        return InstallKind::AppImagePortable { appimage, writable };
    }
    let Ok(exe) = std::env::current_exe() else {
        return InstallKind::Manual;
    };
    let root = exe.parent().and_then(Path::parent).map(Path::to_path_buf);
    if let Some(ref opt_dir) = root {
        if opt_dir.join("share/smartconnect-linux/build-id").is_file() {
            return InstallKind::AppImageInstalled {
                opt_dir: opt_dir.clone(),
            };
        }
    }
    if exe == Path::new("/usr/bin/smartconnect-gui") {
        if let Some(kind) = detect_system_package(&exe) {
            return kind;
        }
    }
    let exe_str = exe.to_string_lossy();
    if exe_str.ends_with("/bin/smartconnect-gui") && !exe_str.contains("/target/") {
        return InstallKind::SourceInstall;
    }
    InstallKind::Manual
}

fn detect_system_package(exe: &Path) -> Option<InstallKind> {
    let exe_arg = exe.to_string_lossy();
    if let Some(pacman) = find_host_tool("pacman") {
        if let Ok(out) = host_command(&pacman)
            .args(["-Qo", &exe_arg])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains("smartconnect-linux ")
            {
                return Some(InstallKind::ArchPackage);
            }
        }
    }
    if let Some(rpm) = find_host_tool("rpm") {
        if let Ok(out) = host_command(&rpm)
            .args(["-qf", "--qf", "%{NAME}", &exe_arg])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout).trim() == "smartconnect-linux"
            {
                let os_rel = fs::read_to_string("/etc/os-release").unwrap_or_default();
                let version_id = os_release_version_id(&os_rel);
                let immutable = Path::new("/run/ostree-booted").exists();
                return Some(InstallKind::FedoraPackage {
                    version_id,
                    immutable,
                });
            }
        }
    }
    if let Some(dpkg) = find_host_tool("dpkg-query") {
        if let Ok(out) = host_command(&dpkg)
            .args(["-S", &exe_arg])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|l| l.starts_with("smartconnect-linux:"))
            {
                let os_rel = fs::read_to_string("/etc/os-release").unwrap_or_default();
                let version_id = os_release_version_id(&os_rel);
                return Some(InstallKind::DebianPackage { version_id });
            }
        }
    }
    None
}

/// Checks whether a polkit authentication agent is likely running so `pkexec` does not hang or
/// trigger repeated failed-auth lockouts on desktops without an agent.
pub fn has_polkit_agent() -> bool {
    if crate::setup::desktop_has_polkit_agent() {
        return true;
    }
    const AGENTS: &[&str] = &[
        "polkit-gnome-au",
        "polkit-kde-auth",
        "polkit-mate-aut",
        "lxpolkit",
        "lxqt-policykit-",
        "hyprpolkitagent",
        "soteria",
        "xfce-polkit",
        "pantheon-agent-",
        "gnome-shell",
        "plasmashell",
        "cinnamon",
    ];
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = fs::read_to_string(entry.path().join("comm")) {
            let comm = comm.trim();
            if AGENTS.contains(&comm) {
                return true;
            }
        }
    }
    false
}

// ── Host command helpers ────────────────────────────────────────────────────

/// Builds a `Command` with AppImage/sharun overrides cleared so host binaries (`curl`, `pkexec`,
/// package managers, and newly downloaded AppImages) run cleanly with host libraries.
fn host_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    for var in [
        "APPDIR",
        "APPIMAGE",
        "ARGV0",
        "OWD",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
    ] {
        cmd.env_remove(var);
    }
    if let (Some(appdir), Some(path)) = (std::env::var_os("APPDIR"), std::env::var_os("PATH")) {
        let appdir_bin = PathBuf::from(appdir).join("bin");
        let cleaned: Vec<PathBuf> = std::env::split_paths(&path)
            .filter(|p| p != &appdir_bin)
            .collect();
        if let Ok(joined) = std::env::join_paths(cleaned) {
            cmd.env("PATH", joined);
        }
    }
    cmd
}

fn find_host_tool(name: &str) -> Option<PathBuf> {
    let appdir_bin = std::env::var_os("APPDIR").map(|d| PathBuf::from(d).join("bin"));
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if appdir_bin.as_ref().is_some_and(|b| b == &dir) {
                continue;
            }
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let fallback = PathBuf::from("/usr/bin").join(name);
    fallback.is_file().then_some(fallback)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn updates_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        });
    base.join("smartconnect-linux/updates")
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

fn make_staging_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = parent.join(format!(".tmp-{prefix}-{}-{nanos}", std::process::id()));
    DirBuilder::new().mode(0o700).create(&path)?;
    Ok(path)
}

fn make_private_cache_staging(prefix: &str) -> io::Result<PathBuf> {
    let cache = updates_cache_dir();
    ensure_private_dir(&cache)?;
    make_staging_dir(&cache, prefix)
}

/// Removes leftover temporary staging dirs and downloaded packages for versions already installed.
pub fn cleanup_stale_downloads() {
    cleanup_downloads_in(&updates_cache_dir());
}

fn cleanup_downloads_in(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let current = Version::current();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(".tmp-") {
            // Active transfers time out long before this grace period.
            if !entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|modified| {
                    modified
                        .elapsed()
                        .is_ok_and(|age| age >= Duration::from_secs(CHECK_INTERVAL_SECS))
                })
            {
                continue;
            }
            let _ = fs::remove_dir_all(entry.path());
            continue;
        }
        if let Ok(ver) = Version::parse(name_str) {
            if ver <= current {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

// ── Network & install execution ─────────────────────────────────────────────

#[derive(Clone, Debug)]
pub enum UpdateProgress {
    FetchingManifest,
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
}

#[derive(Clone, Debug)]
pub enum UpdateError {
    Cancelled,
    Message(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Update cancelled"),
            Self::Message(m) => f.write_str(m),
        }
    }
}

fn curl_path() -> Result<PathBuf, String> {
    find_host_tool("curl").ok_or_else(|| {
        "curl is required to check for updates. Install curl or open the releases page.".to_owned()
    })
}

fn fetch_https_text(url: &str, max_bytes: usize, accept: &str) -> Result<String, String> {
    if !url.starts_with("https://") {
        return Err("refusing non-HTTPS URL".to_owned());
    }
    let curl = curl_path()?;
    let user_agent = format!("smartconnect-linux/{CURRENT_VERSION}");
    let out = host_command(&curl)
        .args([
            "--disable", // Must be first to ignore ~/.curlrc.
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            "15",
            "--max-time",
            &METADATA_TIMEOUT_SECS.to_string(),
            "--max-filesize",
            &max_bytes.to_string(),
            "-H",
            &format!("User-Agent: {user_agent}"),
            "-H",
            &format!("Accept: {accept}"),
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("download failed ({})", out.status)
        } else {
            detail.to_owned()
        });
    }
    if out.stdout.len() > max_bytes {
        return Err("response exceeded maximum allowed size".to_owned());
    }
    String::from_utf8(out.stdout).map_err(|_| "server returned invalid UTF-8".to_owned())
}

/// Checks GitHub Releases for the latest matching version (blocking; run on a worker thread).
pub fn check_for_updates(include_prereleases: bool) -> Result<ReleaseInfo, String> {
    if include_prereleases {
        let body = fetch_https_text(
            API_RELEASES_URL,
            MAX_METADATA_BYTES,
            "application/vnd.github+json",
        )?;
        parse_releases_list(&body, true)
    } else {
        let body = fetch_https_text(
            API_LATEST_URL,
            MAX_METADATA_BYTES,
            "application/vnd.github+json",
        )?;
        parse_latest_release(&body)
    }
}

fn download_url_to_path(
    url: &str,
    dest: &Path,
    err_log: &Path,
    expected_size: Option<u64>,
    cancel: &Arc<AtomicBool>,
    progress: &impl Fn(UpdateProgress),
) -> Result<(), UpdateError> {
    if !url.starts_with("https://") {
        return Err(UpdateError::Message("refusing non-HTTPS URL".to_owned()));
    }
    let limit = expected_size.unwrap_or(MAX_ASSET_BYTES);
    if limit == 0 || limit > MAX_ASSET_BYTES {
        return Err(UpdateError::Message(
            "Invalid or oversized release asset".into(),
        ));
    }
    let curl = curl_path().map_err(UpdateError::Message)?;
    let err_file = fs::File::create(err_log)
        .map_err(|e| UpdateError::Message(format!("could not create log file: {e}")))?;
    let user_agent = format!("smartconnect-linux/{CURRENT_VERSION}");
    let mut child = host_command(&curl)
        .args([
            "--disable", // Must be first to ignore ~/.curlrc.
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            "15",
            "--max-time",
            &DOWNLOAD_TIMEOUT_SECS.to_string(),
            "--max-filesize",
            &limit.to_string(),
            "-H",
            &format!("User-Agent: {user_agent}"),
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(err_file))
        .spawn()
        .map_err(|e| UpdateError::Message(format!("could not run curl: {e}")))?;

    loop {
        if cancel.load(AtomicOrdering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(UpdateError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    let final_size = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                    if final_size == 0
                        || final_size > limit
                        || expected_size.is_some_and(|size| size != final_size)
                    {
                        return Err(UpdateError::Message("Release asset size mismatch".into()));
                    }
                    progress(UpdateProgress::Downloading {
                        downloaded: final_size,
                        total: expected_size.or(Some(final_size)),
                    });
                    return Ok(());
                }
                let stderr = fs::read_to_string(err_log).unwrap_or_default();
                let detail = stderr.trim();
                let msg = if detail.is_empty() {
                    format!("download failed ({status})")
                } else {
                    detail.lines().take(3).collect::<Vec<_>>().join(" ")
                };
                return Err(UpdateError::Message(msg));
            }
            Ok(None) => {
                let downloaded = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                if downloaded > limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(UpdateError::Message("Download exceeded size limit".into()));
                }
                progress(UpdateProgress::Downloading {
                    downloaded,
                    total: expected_size,
                });
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(UpdateError::Message(format!("download wait failed: {e}")));
            }
        }
    }
}

/// Downloads `asset` and `SHA256SUMS` for `version` into a verified file under `dest_dir`.
fn download_and_verify_into(
    version: Version,
    asset: &AssetInfo,
    mode: u32,
    dest_dir: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &impl Fn(UpdateProgress),
) -> Result<VerifiedPackage, UpdateError> {
    progress(UpdateProgress::FetchingManifest);
    if cancel.load(AtomicOrdering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }
    let sums_url = release_download_url(version, "SHA256SUMS").map_err(UpdateError::Message)?;
    let manifest = fetch_https_text(&sums_url, MAX_MANIFEST_BYTES, "text/plain")
        .map_err(UpdateError::Message)?;
    let expected_sha256 = parse_sha256sums(&manifest, &asset.name).map_err(UpdateError::Message)?;
    let asset_url = release_download_url(version, &asset.name).map_err(UpdateError::Message)?;

    let staging = make_private_cache_staging("dl")
        .map_err(|e| UpdateError::Message(format!("could not create download folder: {e}")))?;
    let part = staging.join(&asset.name);
    let err_log = staging.join("curl.err");
    // Pre-create with 0600 so curl writes into our regular file rather than following a symlink.
    if let Err(e) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
    {
        let _ = fs::remove_dir_all(&staging);
        return Err(UpdateError::Message(format!(
            "could not create staging file: {e}"
        )));
    }

    if let Err(err) =
        download_url_to_path(&asset_url, &part, &err_log, asset.size, cancel, progress)
    {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    progress(UpdateProgress::Verifying);
    if cancel.load(AtomicOrdering::Relaxed) {
        let _ = fs::remove_dir_all(&staging);
        return Err(UpdateError::Cancelled);
    }
    if let Err(msg) = verify_file_sha256(&part, &expected_sha256) {
        let _ = fs::remove_dir_all(&staging);
        return Err(UpdateError::Message(msg));
    }
    if cancel.load(AtomicOrdering::Acquire) {
        let _ = fs::remove_dir_all(&staging);
        return Err(UpdateError::Cancelled);
    }
    fs::set_permissions(&part, fs::Permissions::from_mode(mode)).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        UpdateError::Message(format!("could not set permissions: {e}"))
    })?;

    ensure_private_dir(dest_dir).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        UpdateError::Message(format!("could not prepare update folder: {e}"))
    })?;
    let final_path = dest_dir.join(&asset.name);
    if let Err(e) = fs::rename(&part, &final_path) {
        let _ = fs::remove_dir_all(&staging);
        return Err(UpdateError::Message(format!(
            "could not move verified download into place: {e}"
        )));
    }
    let _ = fs::remove_dir_all(&staging);
    Ok(VerifiedPackage {
        path: final_path,
        digest: expected_sha256,
    })
}

/// Downloads, verifies, and installs an AppImage update to `~/.local/opt/smartconnect-linux`.
/// Returns the path of the updated `smartconnect-gui` executable to restart into.
pub fn install_appimage_update(
    version: Version,
    asset: &AssetInfo,
    cancel: &Arc<AtomicBool>,
    progress: &impl Fn(UpdateProgress),
) -> Result<PathBuf, UpdateError> {
    let dest_dir = updates_cache_dir().join(version.display());
    let appimage_path =
        download_and_verify_into(version, asset, 0o755, &dest_dir, cancel, progress)?.path;
    if cancel.load(AtomicOrdering::Acquire) {
        let _ = fs::remove_file(&appimage_path);
        return Err(UpdateError::Cancelled);
    }

    progress(UpdateProgress::Installing);
    let mut cmd = host_command(&appimage_path);
    cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1")
        .arg("--install")
        .stdin(Stdio::null());
    let out = cmd.output();
    let _ = fs::remove_dir_all(&dest_dir);

    let out = out.map_err(|e| UpdateError::Message(format!("could not run updater: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        return Err(UpdateError::Message(if detail.is_empty() {
            format!("AppImage installer exited with {}", out.status)
        } else {
            detail.to_owned()
        }));
    }

    let installed_gui = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/opt/smartconnect-linux/bin/smartconnect-gui");
    Ok(installed_gui)
}

/// Downloads, verifies, and atomically installs a portable AppImage update beside `target`.
/// Returns the path of the new AppImage file to restart into.
pub fn replace_portable_appimage(
    version: Version,
    asset: &AssetInfo,
    target: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &impl Fn(UpdateProgress),
) -> Result<PathBuf, UpdateError> {
    progress(UpdateProgress::FetchingManifest);
    if cancel.load(AtomicOrdering::Relaxed) {
        return Err(UpdateError::Cancelled);
    }
    let sums_url = release_download_url(version, "SHA256SUMS").map_err(UpdateError::Message)?;
    let manifest = fetch_https_text(&sums_url, MAX_MANIFEST_BYTES, "text/plain")
        .map_err(UpdateError::Message)?;
    let expected_sha256 = parse_sha256sums(&manifest, &asset.name).map_err(UpdateError::Message)?;
    let asset_url = release_download_url(version, &asset.name).map_err(UpdateError::Message)?;

    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(
        ".smartconnect-update-{}-{nanos}.part",
        std::process::id()
    ));
    let err_dir = make_private_cache_staging("portable")
        .map_err(|e| UpdateError::Message(format!("could not create log folder: {e}")))?;
    let err_log = err_dir.join("curl.err");

    if let Err(e) = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)
    {
        let _ = fs::remove_dir_all(&err_dir);
        return Err(UpdateError::Message(format!(
            "could not create temporary file beside AppImage: {e}"
        )));
    }

    let dl = download_url_to_path(
        &asset_url, &tmp_path, &err_log, asset.size, cancel, progress,
    );
    let _ = fs::remove_dir_all(&err_dir);
    if let Err(err) = dl {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    progress(UpdateProgress::Verifying);
    if cancel.load(AtomicOrdering::Relaxed) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UpdateError::Cancelled);
    }
    if let Err(msg) = verify_file_sha256(&tmp_path, &expected_sha256) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UpdateError::Message(msg));
    }

    let result = publish_portable(&tmp_path, target, version, cancel, progress);
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

fn publish_portable(
    tmp: &Path,
    target: &Path,
    version: Version,
    cancel: &AtomicBool,
    progress: &impl Fn(UpdateProgress),
) -> Result<PathBuf, UpdateError> {
    if cancel.load(AtomicOrdering::Acquire) {
        return Err(UpdateError::Cancelled);
    }
    progress(UpdateProgress::Installing);
    let dest = portable_target_path(target, version);
    let publish = || -> io::Result<()> {
        fs::set_permissions(tmp, fs::Permissions::from_mode(0o755))?;
        if dest != target {
            // Publish without overwriting an existing file. Keep the old version for rollback.
            fs::hard_link(tmp, &dest)?;
            let _ = fs::remove_file(tmp);
        } else {
            let mut backup = target.as_os_str().to_owned();
            backup.push(format!(".before-{}", version.display()));
            fs::hard_link(target, &backup)?;
            if let Err(err) = fs::rename(tmp, target) {
                let _ = fs::remove_file(backup);
                return Err(err);
            }
        }
        Ok(())
    };
    publish().map_err(|e| {
        UpdateError::Message(format!(
            "Could not publish AppImage (existing files are preserved): {e}"
        ))
    })?;
    Ok(dest)
}

/// Downloads and SHA-256 verifies a native release package inside `~/.cache/smartconnect-linux/updates/<version>/`.
pub fn download_verified_native_package(
    version: Version,
    asset: &AssetInfo,
    cancel: &Arc<AtomicBool>,
    progress: &impl Fn(UpdateProgress),
) -> Result<VerifiedPackage, UpdateError> {
    let dest_dir = updates_cache_dir().join(version.display());
    download_and_verify_into(version, asset, 0o644, &dest_dir, cancel, progress)
}

/// Passes the package on stdin to a fixed verifier script via pkexec, then restarts the
/// systemd user unit if it is currently active.
pub fn install_native_package_pkexec(
    manager: NativeManager,
    pkg: &VerifiedPackage,
) -> Result<(), String> {
    if !manager.can_pkexec() {
        return Err("This system requires installing the package manually".into());
    }
    let input = fs::File::open(&pkg.path).map_err(|e| format!("Cannot open package: {e}"))?;
    let pkexec = find_host_tool("pkexec").ok_or_else(|| {
        "pkexec is not installed; copy the command and run it in a terminal".to_owned()
    })?;
    let out = host_command(&pkexec)
        .args([
            "/bin/sh",
            "-c",
            INSTALL_SCRIPT,
            "smartconnect",
            manager.tool(),
            &pkg.digest,
        ])
        .stdin(input)
        .output()
        .map_err(|e| format!("could not run pkexec: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("package installation failed ({})", out.status)
        } else {
            detail.lines().take(4).collect::<Vec<_>>().join(" ")
        });
    }
    restart_systemd_daemon_if_active();
    Ok(())
}

fn restart_systemd_daemon_if_active() {
    let Some(systemctl) = find_host_tool("systemctl") else {
        return;
    };
    let active = host_command(&systemctl)
        .args(["--user", "is-active", "--quiet", "smartconnectd.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if active {
        let _ = host_command(&systemctl)
            .args(["--user", "restart", "smartconnectd.service"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Wait for the old GUI process to exit before attempting to acquire its application ID.
pub fn spawn_delayed_restart(target: &Path) -> io::Result<()> {
    let sh = find_host_tool("sh").unwrap_or_else(|| PathBuf::from("/bin/sh"));
    if !target.is_file() || target.metadata()?.permissions().mode() & 0o111 == 0 {
        return Err(io::Error::other(
            "Updated executable is missing or not executable",
        ));
    }
    host_command(&sh)
        .args([
            "-c",
            r#"
            while kill -0 "$1" 2>/dev/null; do sleep 0.1; done
            "$2" || {
                echo "Smart Connect failed to restart: $2" >&2
                notify-send "Smart Connect" "Restart failed. Open Smart Connect manually."
            }"#,
            "smartconnect-restart",
        ])
        .arg(std::process::id().to_string())
        .arg(target)
        .stdin(Stdio::null())
        .spawn()
        .map(|_| ())
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated disposable home and GitHub access"]
    fn live_appimage_install_rehearsal() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(home.join(".disposable-update-test").is_file());
        assert!(
            std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref()
                == Some(std::ffi::OsStr::new("unix:path=/nonexistent"))
        );
        let release = check_for_updates(false).unwrap();
        let asset = release
            .find_asset(&release.version.appimage_asset())
            .unwrap();
        let gui = install_appimage_update(
            release.version,
            asset,
            &Arc::new(AtomicBool::new(false)),
            &|p| {
                if !matches!(p, UpdateProgress::Downloading { .. }) {
                    eprintln!("{p:?}");
                }
            },
        )
        .unwrap();
        assert!(gui.is_file());
        assert!(home
            .join(".local/opt/smartconnect-linux/share/smartconnect-linux/build-id")
            .is_file());
    }

    #[test]
    fn portable_publish_preserves_existing_files_and_honors_cancel() {
        let dir = make_staging_dir(&std::env::temp_dir(), "publish").unwrap();
        let old = dir.join("Smart_Connect-0.5.1-anylinux-x86_64.AppImage");
        let v = Version::parse("0.5.2").unwrap();
        let dest = portable_target_path(&old, v);
        let tmp = dir.join("staged");
        fs::write(&old, "old").unwrap();
        fs::write(&tmp, "new").unwrap();
        fs::write(&dest, "unrelated").unwrap();
        let cancel = AtomicBool::new(false);
        assert!(publish_portable(&tmp, &old, v, &cancel, &|_| {}).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"unrelated");
        fs::remove_file(&dest).unwrap();
        cancel.store(true, AtomicOrdering::Release);
        assert!(matches!(
            publish_portable(&tmp, &old, v, &cancel, &|_| panic!()),
            Err(UpdateError::Cancelled)
        ));
        assert!(!dest.exists());
        cancel.store(false, AtomicOrdering::Release);
        publish_portable(&tmp, &old, v, &cancel, &|_| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert_eq!(fs::read(&old).unwrap(), b"old");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cleanup_only_removes_expired_staging() {
        let dir = make_staging_dir(&std::env::temp_dir(), "cleanup").unwrap();
        let active = make_staging_dir(&dir, "dl").unwrap();
        let stale = make_staging_dir(&dir, "dl").unwrap();
        fs::File::open(&stale)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();
        cleanup_downloads_in(&dir);
        assert!(active.is_dir());
        assert!(!stale.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn native_installer_rechecks_the_private_copy_before_dispatch() {
        let dir = make_staging_dir(&std::env::temp_dir(), "native").unwrap();
        let path = dir.join("package with ' spaces.rpm");
        fs::write(&path, b"verified").unwrap();
        let pkg = VerifiedPackage {
            digest: sha256_file_hex(&path).unwrap(),
            path,
        };
        // Replace just the final package-manager invocation with a harmless probe.
        let script = INSTALL_SCRIPT
            .replace(
                "rpmkeys --define '_pkgverify_level all' --checksig",
                "test -s",
            )
            .replace(
                r#""$@" "$file" </dev/null"#,
                r#"printf '%s' "$*"; cat "$file""#,
            );
        assert_ne!(script, INSTALL_SCRIPT);
        let run = |manager: NativeManager| {
            Command::new("/bin/sh")
                .args(["-c", &script, "test", manager.tool(), &pkg.digest])
                .stdin(fs::File::open(&pkg.path).unwrap())
                .output()
                .unwrap()
        };
        for manager in [
            NativeManager::Pacman,
            NativeManager::Dnf,
            NativeManager::Apt,
            NativeManager::RpmOstree,
        ] {
            let out = run(manager);
            assert!(out.status.success());
            assert!(out.stdout.ends_with(b"verified"));
        }
        fs::write(&pkg.path, "changed").unwrap();
        let out = run(NativeManager::Dnf);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("Package changed"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_oversized_assets_before_launching_curl() {
        let path = Path::new("/dev/null");
        for size in [0, MAX_ASSET_BYTES + 1] {
            let err = download_url_to_path(
                "https://example.invalid/",
                path,
                path,
                Some(size),
                &Arc::new(AtomicBool::new(false)),
                &|_| panic!(),
            )
            .unwrap_err();
            assert!(err.to_string().contains("oversized"));
        }
    }

    #[test]
    fn parses_and_orders_versions() {
        let v051 = Version::parse("v0.5.1").unwrap();
        let v052_a = Version::parse("0.5.2-alpha.1").unwrap();
        let v052_b = Version::parse("v0.5.2-beta.2").unwrap();
        let v052_rc1 = Version::parse("v0.5.2-rc.1").unwrap();
        let v052_rc10 = Version::parse("v0.5.2-rc.10").unwrap();
        let v052 = Version::parse("v0.5.2").unwrap();
        let v0100 = Version::parse("v0.10.0").unwrap();

        assert!(v051 < v052_a);
        assert!(v052_a < v052_b);
        assert!(v052_b < v052_rc1);
        assert!(v052_rc1 < v052_rc10);
        assert!(v052_rc10 < v052);
        assert!(v052 < v0100);
        assert_eq!(v052_rc1.arch_version(), "0.5.2rc.1");
        assert_eq!(
            v052_rc1.arch_asset(),
            "smartconnect-linux-0.5.2rc.1-1-x86_64.pkg.tar.zst"
        );
        assert_eq!(
            v052.appimage_asset(),
            "Smart_Connect-0.5.2-anylinux-x86_64.AppImage"
        );
        assert_eq!(
            v052.rpm_asset(),
            "smartconnect-linux-0.5.2-1.fc44.x86_64.rpm"
        );
        assert_eq!(v052.deb_asset(), "smartconnect-linux_0.5.2-1_amd64.deb");

        for bad in [
            "",
            "1.02.3",
            "v1.2.3-rc.02",
            "v1.2.3+build",
            "v1.2.3-nightly.1",
            "v1.2",
            "v1.2.3/../../evil",
            "vv1.2.3",
        ] {
            assert!(Version::parse(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn parses_release_metadata_and_rejects_draft_or_unexpected_prerelease() {
        let stable_json = r####"{
            "tag_name": "v0.5.2",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-24T10:20:30Z",
            "body": "### Fixed\n- Bug one\n- Bug two",
            "assets": [
                {"name": "Smart_Connect-0.5.2-anylinux-x86_64.AppImage", "size": 1234},
                {"name": "SHA256SUMS", "size": 400},
                {"name": "../bad-name", "size": 10}
            ]
        }"####;
        let rel = parse_latest_release(stable_json).unwrap();
        assert_eq!(rel.version, Version::parse("0.5.2").unwrap());
        assert_eq!(rel.published_date.as_deref(), Some("2026-12-24"));
        assert!(rel.has_checksums);
        assert_eq!(rel.assets.len(), 1);
        assert_eq!(
            rel.page_url(),
            "https://github.com/vemru/linuxsmartconnect/releases/tag/v0.5.2"
        );
        assert_eq!(
            release_download_url(rel.version, &rel.assets[0].name).unwrap(),
            "https://github.com/vemru/linuxsmartconnect/releases/download/v0.5.2/Smart_Connect-0.5.2-anylinux-x86_64.AppImage"
        );
        assert!(parse_latest_release(
            stable_json
                .replace("\"prerelease\": false", "\"prerelease\": true")
                .as_str()
        )
        .is_err());
        assert!(parse_latest_release(
            stable_json
                .replace("\"draft\": false", "\"draft\": true")
                .as_str()
        )
        .is_err());

        let list_json = r#"[
            {"tag_name":"v0.5.1","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v0.5.2-rc.1","draft":false,"prerelease":true,"assets":[]},
            {"tag_name":"v0.6.0-beta.1","draft":true,"prerelease":true,"assets":[]}
        ]"#;
        assert_eq!(
            parse_releases_list(list_json, false).unwrap().version,
            Version::parse("0.5.1").unwrap()
        );
        assert_eq!(
            parse_releases_list(list_json, true).unwrap().version,
            Version::parse("0.5.2-rc.1").unwrap()
        );
    }

    #[test]
    fn validates_sha256sums_strictly() {
        let asset = "Smart_Connect-0.5.2-anylinux-x86_64.AppImage";
        let good_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let other_hex = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let manifest = format!("{other_hex}  other.pkg\n{good_hex}  {asset}\n");
        assert_eq!(parse_sha256sums(&manifest, asset).unwrap(), good_hex);

        let binary_marker = format!("{good_hex} *{asset}\n");
        assert_eq!(parse_sha256sums(&binary_marker, asset).unwrap(), good_hex);

        // Missing, duplicate, mixed duplicate, trailing garbage, wrong length.
        assert!(parse_sha256sums(&format!("{other_hex}  other.pkg\n"), asset).is_err());
        assert!(parse_sha256sums(
            &format!("{good_hex}  {asset}\n{good_hex}  {asset}\n"),
            asset
        )
        .is_err());
        assert!(parse_sha256sums(
            &format!("{good_hex}  {asset}\n{good_hex} *{asset}\n"),
            asset
        )
        .is_err());
        assert!(parse_sha256sums(&format!("{good_hex}  {asset} extra\n"), asset).is_err());
        assert!(parse_sha256sums(&format!("abcd  {asset}\n"), asset).is_err());
    }

    #[test]
    fn strategy_respects_arch_distro_and_missing_manifest() {
        let ver = Version::parse("0.5.2").unwrap();
        let release = ReleaseInfo {
            version: ver,
            published_date: None,
            notes: String::new(),
            assets: vec![
                AssetInfo {
                    name: ver.appimage_asset(),
                    size: Some(100),
                },
                AssetInfo {
                    name: ver.arch_asset(),
                    size: Some(100),
                },
                AssetInfo {
                    name: ver.rpm_asset(),
                    size: Some(100),
                },
                AssetInfo {
                    name: ver.deb_asset(),
                    size: Some(100),
                },
            ],
            has_checksums: true,
        };
        assert!(matches!(
            InstallKind::AppImageInstalled {
                opt_dir: PathBuf::from("/opt/sc")
            }
            .strategy(&release, "x86_64"),
            UpdateStrategy::AppImageInstall { .. }
        ));
        assert!(matches!(
            InstallKind::ArchPackage.strategy(&release, "x86_64"),
            UpdateStrategy::NativePackage {
                manager: NativeManager::Pacman,
                ..
            }
        ));
        assert!(matches!(
            InstallKind::FedoraPackage {
                version_id: "44".into(),
                immutable: true
            }
            .strategy(&release, "x86_64"),
            UpdateStrategy::NativePackage {
                manager: NativeManager::RpmOstree,
                ..
            }
        ));
        assert!(matches!(
            InstallKind::FedoraPackage {
                version_id: "43".into(),
                immutable: false
            }
            .strategy(&release, "x86_64"),
            UpdateStrategy::ManualOnly { .. }
        ));
        assert!(matches!(
            InstallKind::DebianPackage {
                version_id: "12".into()
            }
            .strategy(&release, "x86_64"),
            UpdateStrategy::ManualOnly { .. }
        ));
        assert!(matches!(
            InstallKind::ArchPackage.strategy(&release, "aarch64"),
            UpdateStrategy::ManualOnly { .. }
        ));
        let mut no_sums = release.clone();
        no_sums.has_checksums = false;
        assert!(matches!(
            InstallKind::ArchPackage.strategy(&no_sums, "x86_64"),
            UpdateStrategy::ManualOnly { .. }
        ));
    }

    #[test]
    fn portable_target_updates_official_names_and_keeps_custom_names() {
        let v = Version::parse("0.5.2").unwrap();
        assert_eq!(
            portable_target_path(
                Path::new("/home/u/Apps/Smart_Connect-0.5.1-anylinux-x86_64.AppImage"),
                v
            ),
            PathBuf::from("/home/u/Apps/Smart_Connect-0.5.2-anylinux-x86_64.AppImage")
        );
        assert_eq!(
            portable_target_path(Path::new("/home/u/Apps/SmartConnect.AppImage"), v),
            PathBuf::from("/home/u/Apps/SmartConnect.AppImage")
        );
    }

    #[test]
    fn verify_file_sha256_matches_and_rejects_mismatch() {
        let dir = make_staging_dir(&std::env::temp_dir(), "sc-sha-test").unwrap();
        let file = dir.join("sample.bin");
        fs::write(&file, b"hello smartconnect").unwrap();
        let digest = sha256_file_hex(&file).unwrap();
        assert!(verify_file_sha256(&file, &digest).is_ok());
        assert!(verify_file_sha256(&file, &"0".repeat(64)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("/tmp/a b'c.deb"), "'/tmp/a b'\\''c.deb'");
    }

    #[test]
    fn formats_release_notes_as_plain_text() {
        assert_eq!(
            format_release_notes("### Added\n- First item\n* Second item"),
            "Added\n• First item\n• Second item"
        );
    }

    #[test]
    fn parses_os_release_version_id() {
        assert_eq!(os_release_version_id("NAME=Fedora\nVERSION_ID=44\n"), "44");
        assert_eq!(os_release_version_id("VERSION_ID=\"13\"\n"), "13");
        assert_eq!(os_release_version_id("ID=arch\n"), "unknown");
    }
}
