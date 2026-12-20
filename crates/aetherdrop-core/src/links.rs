use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use parking_lot::RwLock;

static CAPTURE_FOLDER: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Tracks temporary clipboard image captures (`%LOCALAPPDATA%\AetherDrop\Clipboard`).
pub struct ClipboardCaptures;

impl ClipboardCaptures {
    pub fn set_folder(folder: Option<PathBuf>) {
        *CAPTURE_FOLDER.write() = folder;
    }

    pub fn folder() -> Option<PathBuf> {
        CAPTURE_FOLDER.read().clone()
    }

    pub fn is_capture(path: &Path) -> bool {
        let Some(folder) = Self::folder() else {
            return false;
        };
        let p = path.to_string_lossy().to_lowercase();
        let f = folder.to_string_lossy().to_lowercase();
        p.starts_with(&f)
    }
}

/// Utilities for `.url` Internet Shortcut files and HTTP(S) links.
pub struct WebLink;

impl WebLink {
    pub fn folder() -> PathBuf {
        std::env::temp_dir().join("AetherDrop").join("Links")
    }

    /// Parses and validates an `http://` or `https://` URL string.
    pub fn parse(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') || trimmed.contains(' ') {
            return None;
        }
        let lower = trimmed.to_lowercase();
        if (lower.starts_with("http://") || lower.starts_with("https://")) && trimmed.len() > 10 {
            Some(trimmed.to_string())
        } else {
            None
        }
    }

    /// Reads the `URL=` line from a Windows `.url` Internet Shortcut file.
    pub fn read(path: &Path) -> Option<String> {
        let ext = path.extension()?.to_str()?.to_lowercase();
        if ext != "url" {
            return None;
        }
        let text = fs::read_to_string(path).ok()?;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed
                .strip_prefix("URL=")
                .or_else(|| trimmed.strip_prefix("url="))
            {
                if let Some(valid) = Self::parse(rest) {
                    return Some(valid);
                }
            }
        }
        None
    }

    /// Extracts a human-friendly host name (without leading `www.`).
    pub fn site(url: &str) -> String {
        let host = Self::host(url).unwrap_or_default();
        host.strip_prefix("www.").unwrap_or(&host).to_string()
    }

    /// Extracts the normalized lowercase hostname (without credentials or port) from an HTTP(S) URL.
    pub fn host(url: &str) -> Option<String> {
        let trimmed = url.trim();
        let after_scheme = trimmed
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(trimmed);
        let authority = after_scheme
            .split(&['/', '?', '#'][..])
            .next()
            .unwrap_or("")
            .trim();
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority);
        let host = host_port
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port)
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if host.is_empty() {
            None
        } else {
            Some(host)
        }
    }

    /// Returns the supported video platform name ONLY if `url` points to an actual
    /// video/post item on one of the allowlisted yt-dlp sites (`YouTube`, `Instagram`,
    /// `Facebook`, `X`, `TikTok`). Homepages, profiles, feeds, search pages, and
    /// non-video URLs return `None`.
    pub fn ytdlp_platform(url: &str) -> Option<&'static str> {
        let valid = Self::parse(url)?;
        let parts = parse_url_parts(&valid)?;
        let host = parts.host.as_str();

        if is_youtube_video_url(host, &parts.segments, parts.query) {
            Some("YouTube")
        } else if is_instagram_video_url(host, &parts.segments) {
            Some("Instagram")
        } else if is_facebook_video_url(host, &parts.segments, parts.query) {
            Some("Facebook")
        } else if is_x_video_url(host, &parts.segments) {
            Some("X")
        } else if is_tiktok_video_url(host, &parts.segments) {
            Some("TikTok")
        } else {
            None
        }
    }

    /// Returns `true` when `url` is a valid video/post URL from a supported yt-dlp platform.
    pub fn is_ytdlp_supported(url: &str) -> bool {
        Self::ytdlp_platform(url).is_some()
    }

    /// Returns `true` when `path` is a temporary `.url` shortcut created by AetherDrop
    /// for a dragged browser link or clipboard URL (inside `%TEMP%\AetherDrop\Links`).
    pub fn is_temp_shortcut(path: &Path) -> bool {
        if Self::read(path).is_none() {
            return false;
        }
        let folder = Self::folder().to_string_lossy().to_lowercase();
        let p = path.to_string_lossy().to_lowercase();
        p.starts_with(&folder)
    }

    /// Builds a filesystem-safe stem for a web link.
    pub fn name_for(url: &str, title: Option<&str>) -> String {
        let raw = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| Self::site(url));
        let cleaned: String = raw
            .chars()
            .map(|c| match c {
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        let trimmed = cleaned.trim().trim_matches('.');
        if trimmed.is_empty() {
            "webpage".to_string()
        } else {
            trimmed.chars().take(80).collect()
        }
    }

    /// Creates a temporary `.url` shortcut file for `url`.
    pub fn shortcut(url: &str, title: Option<&str>) -> io::Result<PathBuf> {
        let dir = Self::folder();
        fs::create_dir_all(&dir)?;
        let stem = Self::name_for(url, title);
        let path = crate::safe_output::SafeOutput::free_path(&dir, &stem, ".url");
        let content = format!("[InternetShortcut]\r\nURL={url}\r\n");
        fs::write(&path, content)?;
        Ok(path)
    }
}

struct UrlParts<'a> {
    host: String,
    segments: Vec<&'a str>,
    query: Option<&'a str>,
}

fn parse_url_parts(url: &str) -> Option<UrlParts<'_>> {
    let trimmed = url.trim();
    let (_, after_scheme) = trimmed.split_once("://")?;
    let without_fragment = after_scheme.split('#').next().unwrap_or("");
    let (authority_and_path, query) = match without_fragment.split_once('?') {
        Some((before, q)) => (before, Some(q)),
        None => (without_fragment, None),
    };
    let (authority, raw_path) = match authority_and_path.split_once('/') {
        Some((a, p)) => (a, p),
        None => (authority_and_path, ""),
    };
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let host = host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port)
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let segments = raw_path
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    Some(UrlParts {
        host,
        segments,
        query,
    })
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

fn matches_any_ci(value: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| value.eq_ignore_ascii_case(c))
}

fn is_url_token(s: &str, min_len: usize, max_len: usize) -> bool {
    (min_len..=max_len).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_numeric_id(s: &str, min_len: usize) -> bool {
    (min_len..=30).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates YouTube video URLs:
/// - `youtube.com/watch?v=<11-char-id>` (plus `www.`, `m.`, `music.`, `gaming.`)
/// - `youtu.be/<11-char-id>`
/// - `youtube.com/(shorts|live|embed|v|e)/<11-char-id>`
/// - `youtube-nocookie.com/embed/<11-char-id>`
/// - `youtube.com/clip/<clip-id>`
fn is_youtube_video_url(host: &str, segments: &[&str], query: Option<&str>) -> bool {
    if matches!(host, "youtu.be" | "www.youtu.be") {
        return segments.len() == 1 && is_youtube_id(segments[0]);
    }
    if matches!(host, "youtube-nocookie.com" | "www.youtube-nocookie.com") {
        return segments.len() == 2
            && segments[0].eq_ignore_ascii_case("embed")
            && is_youtube_id(segments[1]);
    }
    if !matches!(
        host,
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "gaming.youtube.com"
    ) {
        return false;
    }

    match segments {
        [seg0] if seg0.eq_ignore_ascii_case("watch") => query
            .and_then(|q| query_param(q, "v"))
            .is_some_and(is_youtube_id),
        [seg0, id]
            if matches_any_ci(seg0, &["shorts", "live", "embed", "v", "e"]) =>
        {
            is_youtube_id(id)
        }
        [seg0, clip_id] if seg0.eq_ignore_ascii_case("clip") => is_url_token(clip_id, 10, 80),
        _ => false,
    }
}

/// Validates Instagram video/media post URLs:
/// - `instagram.com/(reel|reels|p|tv)/<shortcode>`
/// - `instagram.com/<user>/(reel|reels|p|tv)/<shortcode>`
/// - `instagram.com/share/(reel|p|tv)/<id>` or `instagram.com/share/<id>`
/// - `instagram.com/stories/<user>/<numeric-id>`
fn is_instagram_video_url(host: &str, segments: &[&str]) -> bool {
    if !matches!(host, "instagram.com" | "www.instagram.com" | "m.instagram.com") {
        return false;
    }
    const RESERVED_USERS: &[&str] = &[
        "accounts",
        "explore",
        "direct",
        "about",
        "legal",
        "developer",
        "developers",
        "api",
        "static",
        "graphql",
        "challenge",
    ];
    match segments {
        [kind, id] if matches_any_ci(kind, &["reel", "reels", "p", "tv"]) => {
            is_url_token(id, 5, 64)
        }
        [user, kind, id]
            if matches_any_ci(kind, &["reel", "reels", "p", "tv"])
                && !matches_any_ci(user, RESERVED_USERS) =>
        {
            is_url_token(id, 5, 64)
        }
        [share, kind, id]
            if share.eq_ignore_ascii_case("share")
                && matches_any_ci(kind, &["reel", "reels", "p", "tv"]) =>
        {
            is_url_token(id, 5, 64)
        }
        [share, id] if share.eq_ignore_ascii_case("share") => is_url_token(id, 5, 64),
        [stories, user, id]
            if stories.eq_ignore_ascii_case("stories")
                && !user.is_empty()
                && !matches_any_ci(user, RESERVED_USERS) =>
        {
            is_numeric_id(id, 10)
        }
        _ => false,
    }
}

fn is_facebook_id(id: &str) -> bool {
    is_numeric_id(id, 6)
        || (id.len() >= 12
            && id.len() <= 128
            && id.to_ascii_lowercase().starts_with("pfbid")
            && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Validates Facebook video & reel URLs:
/// - `fb.watch/<short-code>`
/// - `facebook.com/watch/?v=<id>` and `facebook.com/watch/live/?v=<id>`
/// - `facebook.com/(reel|reels)/<id>`
/// - `facebook.com/<page>/videos/<id>` and `facebook.com/<page>/videos/<slug>/<id>`
/// - `facebook.com/videos/<id>`
/// - `facebook.com/groups/<group>/videos/<id>`
/// - `facebook.com/share/(v|r)/<short-code>`
/// - `facebook.com/video.php?v=<id>`, `facebook.com/video/video.php?v=<id>`
/// - `facebook.com/video/embed?video_id=<id>`, `facebook.com/plugins/video.php?href=...`
/// - `facebook.com/watchparty/<id>`
fn is_facebook_video_url(host: &str, segments: &[&str], query: Option<&str>) -> bool {
    if matches!(host, "fb.watch" | "www.fb.watch") {
        return segments.len() == 1 && is_url_token(segments[0], 4, 64);
    }
    if !matches!(
        host,
        "facebook.com"
            | "www.facebook.com"
            | "m.facebook.com"
            | "web.facebook.com"
            | "mbasic.facebook.com"
            | "touch.facebook.com"
            | "fb.com"
            | "www.fb.com"
    ) {
        return false;
    }

    match segments {
        [seg0] if seg0.eq_ignore_ascii_case("watch") => query
            .and_then(|q| query_param(q, "v"))
            .is_some_and(is_facebook_id),
        [seg0, seg1]
            if seg0.eq_ignore_ascii_case("watch") && seg1.eq_ignore_ascii_case("live") =>
        {
            query
                .and_then(|q| query_param(q, "v"))
                .is_some_and(is_facebook_id)
        }
        [kind, id] if matches_any_ci(kind, &["reel", "reels", "videos", "watchparty"]) => {
            is_facebook_id(id)
        }
        [share, kind, code]
            if share.eq_ignore_ascii_case("share") && matches_any_ci(kind, &["v", "r"]) =>
        {
            is_url_token(code, 4, 64)
        }
        [seg0] if seg0.eq_ignore_ascii_case("video.php") => query
            .and_then(|q| query_param(q, "v").or_else(|| query_param(q, "id")))
            .is_some_and(is_facebook_id),
        [seg0, seg1]
            if seg0.eq_ignore_ascii_case("video") && seg1.eq_ignore_ascii_case("video.php") =>
        {
            query
                .and_then(|q| query_param(q, "v").or_else(|| query_param(q, "id")))
                .is_some_and(is_facebook_id)
        }
        [seg0, seg1]
            if seg0.eq_ignore_ascii_case("video") && seg1.eq_ignore_ascii_case("embed") =>
        {
            query
                .and_then(|q| query_param(q, "video_id").or_else(|| query_param(q, "v")))
                .is_some_and(is_facebook_id)
        }
        [seg0, seg1]
            if seg0.eq_ignore_ascii_case("plugins") && seg1.eq_ignore_ascii_case("video.php") =>
        {
            query.and_then(|q| query_param(q, "href")).is_some()
        }
        [page, videos, id]
            if !page.is_empty() && videos.eq_ignore_ascii_case("videos") =>
        {
            is_facebook_id(id)
        }
        [groups, group_id, videos, id]
            if groups.eq_ignore_ascii_case("groups")
                && !group_id.is_empty()
                && videos.eq_ignore_ascii_case("videos") =>
        {
            is_facebook_id(id)
        }
        [page, videos, _slug, id]
            if !page.is_empty() && videos.eq_ignore_ascii_case("videos") =>
        {
            is_facebook_id(id)
        }
        _ => false,
    }
}

/// Validates X / Twitter post & video URLs:
/// - `(x|twitter).com/<user>/(status|statuses)/<numeric-id>` (optional `/video/<n>`)
/// - `(x|twitter).com/i/web/status/<numeric-id>` (optional `/video/<n>`)
/// - `(x|twitter).com/i/broadcasts/<broadcast-id>`
/// Explicitly excludes `/photo/<n>` lightboxes, home feeds, profiles, and search pages.
fn is_x_video_url(host: &str, segments: &[&str]) -> bool {
    if !matches!(
        host,
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "m.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
            | "m.twitter.com"
    ) {
        return false;
    }
    match segments {
        [user, kind, id]
            if !user.is_empty() && matches_any_ci(kind, &["status", "statuses"]) =>
        {
            is_numeric_id(id, 5)
        }
        [user, kind, id, media, idx]
            if !user.is_empty()
                && matches_any_ci(kind, &["status", "statuses"])
                && media.eq_ignore_ascii_case("video") =>
        {
            is_numeric_id(id, 5) && !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit())
        }
        [i_seg, web, kind, id]
            if i_seg.eq_ignore_ascii_case("i")
                && web.eq_ignore_ascii_case("web")
                && matches_any_ci(kind, &["status", "statuses"]) =>
        {
            is_numeric_id(id, 5)
        }
        [i_seg, web, kind, id, media, idx]
            if i_seg.eq_ignore_ascii_case("i")
                && web.eq_ignore_ascii_case("web")
                && matches_any_ci(kind, &["status", "statuses"])
                && media.eq_ignore_ascii_case("video") =>
        {
            is_numeric_id(id, 5) && !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit())
        }
        [i_seg, broadcasts, id]
            if i_seg.eq_ignore_ascii_case("i")
                && broadcasts.eq_ignore_ascii_case("broadcasts") =>
        {
            is_url_token(id, 6, 64)
        }
        _ => false,
    }
}

/// Validates TikTok video URLs:
/// - `tiktok.com/@<user>/video/<numeric-id>`
/// - `tiktok.com/t/<short-id>`
/// - `(m.)tiktok.com/v/<numeric-id>[.html]`
/// - `tiktok.com/embed/<numeric-id>`, `tiktok.com/embed/v2/<numeric-id>`, `tiktok.com/player/v1/<numeric-id>`
/// - `(vm|vt).tiktok.com/<short-id>`
fn is_tiktok_video_url(host: &str, segments: &[&str]) -> bool {
    if matches!(host, "vm.tiktok.com" | "vt.tiktok.com") {
        return segments.len() == 1 && is_url_token(segments[0], 5, 32);
    }
    if !matches!(host, "tiktok.com" | "www.tiktok.com" | "m.tiktok.com") {
        return false;
    }
    match segments {
        [user, kind, id] if user.starts_with('@') && kind.eq_ignore_ascii_case("video") => {
            is_numeric_id(id, 6)
        }
        [t_seg, short_id] if t_seg.eq_ignore_ascii_case("t") => is_url_token(short_id, 5, 32),
        [v_seg, raw_id] if v_seg.eq_ignore_ascii_case("v") => {
            let id = raw_id
                .strip_suffix(".html")
                .or_else(|| raw_id.strip_suffix(".HTML"))
                .unwrap_or(raw_id);
            is_numeric_id(id, 6)
        }
        [embed, id] if embed.eq_ignore_ascii_case("embed") => is_numeric_id(id, 6),
        [prefix, _ver, id]
            if prefix.eq_ignore_ascii_case("embed") || prefix.eq_ignore_ascii_case("player") =>
        {
            is_numeric_id(id, 6)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_allowlisted_ytdlp_video_urls_only() {
        // Valid YouTube video URLs
        assert_eq!(
            WebLink::ytdlp_platform("https://www.youtube.com/watch?v=OQ3tKHVUmm0"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.youtube.com/watch?list=PL123&v=dQw4w9WgXcQ&t=42s#top"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://music.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://youtu.be/dQw4w9WgXcQ?si=share123"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://m.youtube.com/shorts/OQ3tKHVUmm0/"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.youtube.com/live/OQ3tKHVUmm0"),
            Some("YouTube")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.youtube.com/embed/OQ3tKHVUmm0"),
            Some("YouTube")
        );

        // Rejected non-video YouTube URLs
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/watch"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/watch?v="), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/watch?v=short"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/watch?list=PL12345"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/@MrBeast"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/shorts/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/results?search_query=watch"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/feed/subscriptions"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.youtube.com/playlist?list=PL123456"), None);
        assert_eq!(WebLink::ytdlp_platform("https://youtu.be/"), None);

        // Valid Instagram video/post URLs
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/reel/Cx123AbC456/"),
            Some("Instagram")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/reels/Cx123AbC456/?igsh=abc"),
            Some("Instagram")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/p/Cx123AbC456/"),
            Some("Instagram")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/tv/Cx123AbC456/"),
            Some("Instagram")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/natgeo/reel/Cx123AbC456/"),
            Some("Instagram")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.instagram.com/share/reel/BAJ123abc45/"),
            Some("Instagram")
        );

        // Rejected non-video Instagram URLs
        assert_eq!(WebLink::ytdlp_platform("https://www.instagram.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.instagram.com/reels/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.instagram.com/explore/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.instagram.com/natgeo/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.instagram.com/natgeo/reels/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://l.instagram.com/?u=https://example.com"), None);

        // Valid Facebook video & reel URLs
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/watch/?v=10153231379946729"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/watch/live/?v=10153231379946729"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/reel/24764874476541281"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://m.facebook.com/natgeo/videos/10153231379946729/"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/natgeo/videos/earth-clip/10153231379946729/"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/share/v/1A2b3C4d5E/"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/share/r/1A2b3C4d5E/"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://fb.watch/abc123XYZ_/"),
            Some("Facebook")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.facebook.com/video.php?v=10153231379946729"),
            Some("Facebook")
        );

        // Rejected non-video Facebook URLs
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/watch/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/reel/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/natgeo/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/natgeo/videos/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/marketplace/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.facebook.com/photo/?fbid=10153231379946729"), None);
        assert_eq!(WebLink::ytdlp_platform("https://l.facebook.com/l.php?u=https://example.com"), None);
        assert_eq!(WebLink::ytdlp_platform("https://fb.watch/"), None);

        // Valid X / Twitter post & video URLs
        assert_eq!(
            WebLink::ytdlp_platform("https://x.com/user/status/1847291047192837123"),
            Some("X")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://x.com/user/status/1847291047192837123/video/1"),
            Some("X")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://mobile.twitter.com/user/status/1847291047192837123"),
            Some("X")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://x.com/i/web/status/1847291047192837123"),
            Some("X")
        );

        // Rejected non-video X / Twitter URLs
        assert_eq!(WebLink::ytdlp_platform("https://x.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://x.com/home"), None);
        assert_eq!(WebLink::ytdlp_platform("https://x.com/elonmusk"), None);
        assert_eq!(WebLink::ytdlp_platform("https://x.com/user/status/1847291047192837123/photo/1"), None);
        assert_eq!(WebLink::ytdlp_platform("https://x.com/user/status/notnumeric"), None);
        assert_eq!(WebLink::ytdlp_platform("https://x.com/search?q=video"), None);

        // Valid TikTok video URLs
        assert_eq!(
            WebLink::ytdlp_platform("https://www.tiktok.com/@scout2015/video/6718335390845095173"),
            Some("TikTok")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://vm.tiktok.com/ZM8abc123/"),
            Some("TikTok")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://vt.tiktok.com/ZSF123abc/"),
            Some("TikTok")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://www.tiktok.com/t/ZT8abc123/"),
            Some("TikTok")
        );
        assert_eq!(
            WebLink::ytdlp_platform("https://m.tiktok.com/v/6718335390845095173.html"),
            Some("TikTok")
        );

        // Rejected non-video TikTok URLs
        assert_eq!(WebLink::ytdlp_platform("https://www.tiktok.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.tiktok.com/@scout2015"), None);
        assert_eq!(
            WebLink::ytdlp_platform("https://www.tiktok.com/@scout2015/photo/6718335390845095173"),
            None
        );
        assert_eq!(WebLink::ytdlp_platform("https://www.tiktok.com/foryou"), None);
        assert_eq!(WebLink::ytdlp_platform("https://vm.tiktok.com/"), None);
        assert_eq!(WebLink::ytdlp_platform("https://www.tiktok.com/t/"), None);

        // Non-allowlisted or spoofing domains must be rejected
        assert_eq!(WebLink::ytdlp_platform("https://notyoutube.com/watch?v=OQ3tKHVUmm0"), None);
        assert_eq!(WebLink::ytdlp_platform("https://google.com"), None);
        assert_eq!(WebLink::ytdlp_platform("https://github.com/yt-dlp/yt-dlp"), None);
    }
}
