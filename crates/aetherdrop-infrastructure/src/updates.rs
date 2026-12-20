use std::cmp::Ordering;
use std::path::Path;

use aetherdrop_core::SafeOutput;
use serde::{Deserialize, Serialize};

use crate::REPO_SLUG;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVersion {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
        let core = trimmed.split(&['-', '+'][..]).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some(Self { major, minor, patch })
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Self {
            major: 1,
            minor: 0,
            patch: 5,
        })
    }
}

impl Ord for SemVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

impl PartialOrd for SemVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for SemVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: SemVersion,
    pub tag: String,
    pub html_url: String,
    pub setup_url: Option<String>,
    pub checksums_url: Option<String>,
    pub notes: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// Checks GitHub Releases for newer versions and verifies installer SHA-256 checksums.
pub struct UpdateService;

impl UpdateService {
    pub fn check_latest() -> Result<Option<ReleaseInfo>, String> {
        let url = format!("https://api.github.com/repos/{REPO_SLUG}/releases?per_page=20");
        let output = std::process::Command::new("curl.exe")
            .args([
                "--silent",
                "--show-error",
                "--fail",
                "--max-time",
                "15",
                "-H",
                "User-Agent: AetherDrop-Rust/1.0.5",
                "-H",
                "Accept: application/vnd.github+json",
                &url,
            ])
            .output()
            .map_err(|e| format!("Could not run curl.exe: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let releases: Vec<GhRelease> =
            serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;

        let current = SemVersion::current();
        let mut best: Option<ReleaseInfo> = None;

        for rel in releases {
            if rel.draft || rel.prerelease {
                continue;
            }
            let Some(ver) = SemVersion::parse(&rel.tag_name) else {
                continue;
            };
            if ver <= current {
                continue;
            }
            if best.as_ref().map(|b| ver > b.version).unwrap_or(true) {
                let setup_url = rel
                    .assets
                    .iter()
                    .find(|a| {
                        let n = a.name.to_ascii_lowercase();
                        n == "aetherdrop-setup.exe"
                            || (n.starts_with("aetherdrop-") && n.ends_with("-setup.exe"))
                    })
                    .map(|a| a.browser_download_url.clone());
                let checksums_url = rel
                    .assets
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
                    .map(|a| a.browser_download_url.clone());
                best = Some(ReleaseInfo {
                    version: ver,
                    tag: rel.tag_name,
                    html_url: rel.html_url,
                    setup_url,
                    checksums_url,
                    notes: rel.body.unwrap_or_default(),
                });
            }
        }
        Ok(best)
    }

    pub fn verify_checksum(file: &Path, sha256sums_txt: &str, expected_filename: &str) -> Result<bool, String> {
        let actual = SafeOutput::sha256(file).map_err(|e| e.to_string())?;
        for line in sha256sums_txt.lines() {
            let mut parts = line.split_whitespace();
            let Some(hash) = parts.next() else { continue };
            let Some(name) = parts.next() else { continue };
            let clean_name = name.trim_start_matches('*');
            if clean_name.eq_ignore_ascii_case(expected_filename) {
                return Ok(hash.eq_ignore_ascii_case(&actual));
            }
        }
        Err("Expected file not found in SHA256SUMS.txt".to_string())
    }
}
