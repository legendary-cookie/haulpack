use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ets2::downloads::{
    classify_download_path, install_download_candidate_cancellable, is_reserved_or_hidden_mod_name,
    planned_destination_names, staging_root_for_local_mod_dir, validate_scs_archive_file,
};
use crate::types::{GameId, ModInfo};

pub const MAX_DIRECT_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone)]
pub struct ModSourceSite {
    pub name: &'static str,
    pub badge: &'static str,
    pub description: &'static str,
    pub url: &'static str,
    pub note: &'static str,
}

pub fn curated_mod_sources(game: GameId) -> Vec<ModSourceSite> {
    match game {
        GameId::Ets2 => vec![
            ModSourceSite {
                name: "Steam Workshop (ETS2)",
                badge: "1-Click Subscribe",
                description: "Official Valve workshop for Euro Truck Simulator 2. Subscribed mods auto-update and sync directly into ALL TS Mod Manager.",
                url: "https://steamcommunity.com/app/227300/workshop/",
                note: "Auto-synced by Steam",
            },
            ModSourceSite {
                name: "TruckyMods (ETS2)",
                badge: "Curated Hub",
                description: "Author-verified ETS2 trucks, maps, skins, and utilities with clean download pages and clear game-version compatibility tags.",
                url: "https://truckymods.io/euro-truck-simulator-2",
                note: "Auto-detected in Downloads",
            },
            ModSourceSite {
                name: "SCS Official Mod Forums",
                badge: "Author Releases",
                description: "Official SCS Software community forum where ETS2 mod authors publish direct releases, changelogs, and load orders.",
                url: "https://forum.scssoft.com/viewforum.php?f=24",
                note: "Direct from mod authors",
            },
            ModSourceSite {
                name: "ProMods",
                badge: "Map Expansion",
                description: "ProMods Europe, Middle East, and The Great Steppe map expansions. Download archives in your browser, then install via Downloads or drag-and-drop.",
                url: "https://www.promods.net/",
                note: "Browser download required",
            },
            ModSourceSite {
                name: "Grimes Weather Mods",
                badge: "Environment",
                description: "Official seasonal weather and lighting packs (Frosty Winter, Early/Late Autumn, Spring, Summer) published directly by Grimes.",
                url: "https://grimesmods.wordpress.com/",
                note: "Author-direct seasonal mods",
            },
            ModSourceSite {
                name: "TruckersMP",
                badge: "Multiplayer",
                description: "Official TruckersMP multiplayer client, server rules, and supported seasonal/community mods for ETS2 multiplayer.",
                url: "https://truckersmp.com/",
                note: "Supported MP mods",
            },
        ],
        GameId::Ats => vec![
            ModSourceSite {
                name: "Steam Workshop (ATS)",
                badge: "1-Click Subscribe",
                description: "Official Valve workshop for American Truck Simulator. Subscribed mods auto-update and sync directly into ALL TS Mod Manager.",
                url: "https://steamcommunity.com/app/270880/workshop/",
                note: "Auto-synced by Steam",
            },
            ModSourceSite {
                name: "TruckyMods (ATS)",
                badge: "Curated Hub",
                description: "Author-verified ATS trucks, maps, trailers, and sound packs with clean download pages and game-version tags.",
                url: "https://truckymods.io/american-truck-simulator",
                note: "Auto-detected in Downloads",
            },
            ModSourceSite {
                name: "SCS Official Mod Forums",
                badge: "Author Releases",
                description: "Official SCS Software community forum where ATS mod authors publish direct releases, fixes, and compatibility notes.",
                url: "https://forum.scssoft.com/viewforum.php?f=183",
                note: "Direct from mod authors",
            },
            ModSourceSite {
                name: "ProMods Canada",
                badge: "Map Expansion",
                description: "ProMods Canada map expansion for ATS. Download archives in your browser, then install via Downloads or drag-and-drop.",
                url: "https://www.promods.net/",
                note: "Browser download required",
            },
            ModSourceSite {
                name: "Grimes Weather Mods",
                badge: "Environment",
                description: "Official seasonal weather and environment packs for American Truck Simulator published directly by Grimes.",
                url: "https://grimesmods.wordpress.com/",
                note: "Author-direct seasonal mods",
            },
            ModSourceSite {
                name: "TruckersMP",
                badge: "Multiplayer",
                description: "Official TruckersMP multiplayer client and supported seasonal/community mods for ATS multiplayer.",
                url: "https://truckersmp.com/",
                note: "Supported MP mods",
            },
        ],
    }
}

pub fn percent_encode_query(input: &str) -> String {
    let trimmed: String = input
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    let mut out = String::with_capacity(trimmed.len() * 2);
    for b in trimmed.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn build_workshop_search_url(game: GameId, query: &str) -> String {
    let app_id = game.steam_app_id();
    let encoded = percent_encode_query(query);
    if encoded.is_empty() {
        format!("https://steamcommunity.com/app/{app_id}/workshop/")
    } else {
        format!("https://steamcommunity.com/workshop/browse/?appid={app_id}&searchtext={encoded}")
    }
}

pub fn build_scs_forum_search_url(game: GameId, query: &str) -> String {
    let encoded = percent_encode_query(query);
    if encoded.is_empty() {
        match game {
            GameId::Ets2 => "https://forum.scssoft.com/viewforum.php?f=24".to_string(),
            GameId::Ats => "https://forum.scssoft.com/viewforum.php?f=183".to_string(),
        }
    } else {
        format!("https://forum.scssoft.com/search.php?keywords={encoded}")
    }
}

fn is_safe_percent_encoded_value(s: &str) -> bool {
    if s.is_empty() || s.len() > 300 || s.contains("..") {
        return false;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Strict allowlist of curated mod-source URLs (homepages + safe search URLs)
/// accepted by `engine::validate_external_url`.
pub fn validate_curated_external_url(url: &str) -> bool {
    if matches!(
        url,
        "https://steamcommunity.com/app/227300/workshop/"
            | "https://steamcommunity.com/app/270880/workshop/"
            | "https://truckymods.io/euro-truck-simulator-2"
            | "https://truckymods.io/american-truck-simulator"
            | "https://forum.scssoft.com/viewforum.php?f=24"
            | "https://forum.scssoft.com/viewforum.php?f=183"
            | "https://www.promods.net/"
            | "https://grimesmods.wordpress.com/"
            | "https://truckersmp.com/"
    ) {
        return true;
    }
    if let Some(q) = url
        .strip_prefix("https://steamcommunity.com/workshop/browse/?appid=227300&searchtext=")
        .or_else(|| {
            url.strip_prefix("https://steamcommunity.com/workshop/browse/?appid=270880&searchtext=")
        })
    {
        return is_safe_percent_encoded_value(q);
    }
    if let Some(q) = url.strip_prefix("https://forum.scssoft.com/search.php?keywords=") {
        return is_safe_percent_encoded_value(q);
    }
    false
}

/// Returns true ONLY for globally routable public IPs (rejecting loopback, RFC1918,
/// link-local/cloud-metadata, CGNAT, multicast, broadcast, doc, ULA, and IPv4-mapped non-public).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    if a == 0 {
        return false;
    }
    if a == 10 {
        return false;
    }
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    if a == 127 {
        return false;
    }
    if a == 169 && b == 254 {
        return false;
    }
    if a == 172 && (16..=31).contains(&b) {
        return false;
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    if a == 192 && b == 168 {
        return false;
    }
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    if a == 198 && b == 51 && c == 100 {
        return false;
    }
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    if a >= 224 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let segs = ip.segments();
    if (segs[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    if (segs[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    if (segs[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return false;
    }
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        return false;
    }
    (segs[0] & 0xe000) == 0x2000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedHttpsUrl {
    pub full_url: String,
    pub origin: String,
    pub host: String,
    pub path: String,
}

pub fn validate_direct_download_url(raw: &str) -> Result<ValidatedHttpsUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an HTTPS download URL first.".into());
    }
    if trimmed.len() > 2048 {
        return Err("Download URL is too long (max 2048 characters).".into());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '#')
    {
        return Err(
            "Download URL contains disallowed whitespace, control, or fragment characters.".into(),
        );
    }
    let Some(after_scheme) = trimmed.strip_prefix("https://") else {
        return Err("Only direct https:// URLs are supported for security.".into());
    };
    let (authority, path_and_query) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("Invalid download URL host (credentials in URLs are not allowed).".into());
    }
    let (host, port_opt) = if authority.starts_with('[') {
        let Some(end_bracket) = authority.find(']') else {
            return Err("Malformed IPv6 host in URL.".into());
        };
        let host_part = &authority[1..end_bracket];
        let rest = &authority[end_bracket + 1..];
        let port = if rest.is_empty() {
            None
        } else if let Some(p_str) = rest.strip_prefix(':') {
            let p: u16 = p_str.parse().map_err(|_| "Invalid port in URL.")?;
            Some(p)
        } else {
            return Err("Malformed IPv6 authority in URL.".into());
        };
        (host_part, port)
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        let p: u16 = p_str.parse().map_err(|_| "Invalid port in URL.")?;
        (h, Some(p))
    } else {
        (authority, None)
    };

    if let Some(port) = port_opt {
        if port != 443 {
            return Err("Only standard HTTPS port 443 is allowed for direct mod downloads.".into());
        }
    }
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    if host_lower.is_empty()
        || host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || host_lower.contains("..")
    {
        return Err("Blocked local or non-public hostname in download URL.".into());
    }
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("Blocked non-public IP address in download URL.".into());
        }
    } else if !host_lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return Err("Download URL contains invalid hostname characters.".into());
    }

    let path_only = path_and_query.split('?').next().unwrap_or("/");
    let origin = format!("https://{authority}");
    Ok(ValidatedHttpsUrl {
        full_url: trimmed.to_string(),
        origin,
        host: host_lower,
        path: path_only.to_string(),
    })
}

fn resolve_public_socket_addrs(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "Host resolved to no IP addresses.",
        ));
    }
    for addr in &addrs {
        if !is_public_ip(addr.ip()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Blocked connection to non-public IP address ({}).",
                    addr.ip()
                ),
            ));
        }
    }
    Ok(addrs)
}

fn resolve_redirect_url(current: &ValidatedHttpsUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("Server returned an empty redirect Location header.".into());
    }
    if loc.starts_with("https://") {
        Ok(loc.to_string())
    } else if loc.starts_with("http://") {
        Err("Refused insecure downgrade redirect from https:// to http://.".into())
    } else if loc.starts_with("//") {
        Ok(format!("https:{loc}"))
    } else if loc.starts_with('/') {
        Ok(format!("{}{loc}", current.origin))
    } else {
        let base_dir = match current.path.rfind('/') {
            Some(pos) => &current.path[..=pos],
            None => "/",
        };
        Ok(format!("{}{base_dir}{loc}", current.origin))
    }
}

fn sanitize_download_filename(raw: &str) -> Option<String> {
    let cleaned = raw.trim().trim_matches('"').trim_matches('\'');
    let base = cleaned.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." || base.contains("..") {
        return None;
    }
    let safe: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ' | '(' | ')') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_string();
    if safe.is_empty() || safe.len() > 180 || is_reserved_or_hidden_mod_name(&safe) {
        return None;
    }
    Some(safe)
}

fn extract_filename_from_content_disposition(header: &str) -> Option<String> {
    for part in header.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("filename=") {
            let raw_val = &p[p.len() - rest.len()..];
            if let Some(name) = sanitize_download_filename(raw_val) {
                return Some(name);
            }
        }
    }
    None
}

fn has_supported_archive_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".scs")
        || lower.ends_with(".zip")
        || lower.ends_with(".7z")
        || lower.ends_with(".rar")
}

pub(crate) fn detect_archive_ext_from_magic(prefix: &[u8]) -> Option<&'static str> {
    if prefix.len() >= 4 && &prefix[0..4] == b"SCS#" {
        Some(".scs")
    } else if prefix.len() >= 4
        && (&prefix[0..4] == b"PK\x03\x04" || &prefix[0..4] == b"PK\x05\x06")
    {
        Some(".zip")
    } else if prefix.len() >= 6 && &prefix[0..6] == b"7z\xbc\xaf\x27\x1c" {
        Some(".7z")
    } else if (prefix.len() >= 7 && &prefix[0..7] == b"Rar!\x1a\x07\x00")
        || (prefix.len() >= 8 && &prefix[0..8] == b"Rar!\x1a\x07\x01\x00")
    {
        Some(".rar")
    } else {
        None
    }
}

pub(crate) fn validate_archive_magic_for_name(
    file_name: &str,
    prefix: &[u8],
) -> Result<(), String> {
    let magic_ext = detect_archive_ext_from_magic(prefix).ok_or_else(|| {
        format!(
            "Downloaded payload '{file_name}' is not a valid mod archive container (unrecognized file signature)."
        )
    })?;
    let lower = file_name.to_ascii_lowercase();
    let matches = if lower.ends_with(".scs") {
        // SCS mods can be either SCS# HashFS containers or ZIP archives renamed to .scs
        magic_ext == ".scs" || magic_ext == ".zip"
    } else if lower.ends_with(".zip") {
        magic_ext == ".zip"
    } else if lower.ends_with(".7z") {
        magic_ext == ".7z"
    } else if lower.ends_with(".rar") {
        magic_ext == ".rar"
    } else {
        false
    };
    if !matches {
        return Err(format!(
            "Downloaded file '{file_name}' content signature ({magic_ext}) does not match its filename extension."
        ));
    }
    Ok(())
}

pub(crate) fn validate_http_download_status(status: u16) -> Result<(), String> {
    if status == 200 {
        Ok(())
    } else if status == 206 {
        Err("Server returned an unsolicited partial response (HTTP 206); refusing incomplete mod download.".into())
    } else {
        Err(format!(
            "Server returned unexpected HTTP {status} (expected HTTP 200 OK)."
        ))
    }
}

pub(crate) fn looks_like_html_or_webpage(prefix: &[u8]) -> bool {
    let trimmed = prefix
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace() || *b == 0xEF || *b == 0xBB || *b == 0xBF)
        .take(64)
        .collect::<Vec<u8>>();
    let lower = String::from_utf8_lossy(&trimmed).to_ascii_lowercase();
    lower.starts_with("<!doctype html")
        || lower.starts_with("<html")
        || lower.starts_with("<head")
        || lower.starts_with("<script")
        || lower.starts_with("<?xml")
}

struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
pub struct DirectDownloadOutcome {
    pub installed_stems: Vec<String>,
    pub file_name: String,
    pub bytes_downloaded: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectDownloadError {
    Cancelled,
    Collision {
        existing_files: Vec<String>,
        file_name: String,
    },
    Failed(String),
}

#[cfg(test)]
impl DirectDownloadError {
    #[allow(dead_code)]
    pub fn into_message(self) -> String {
        match self {
            DirectDownloadError::Cancelled => "Download cancelled.".into(),
            DirectDownloadError::Collision {
                existing_files,
                file_name,
            } => format!(
                "Remote archive '{file_name}' would overwrite existing installed mod(s): {}. Enable 'Overwrite existing mods' and retry if you intend to replace them.",
                existing_files.join(", ")
            ),
            DirectDownloadError::Failed(msg) => msg,
        }
    }
}

/// Validates and installs a locally staged downloaded payload (`staged_file`) into `local_mod_dir`.
/// Shared by `download_mod_from_url_cancellable` and deterministic offline unit tests.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finalize_downloaded_mod_payload(
    staged_file: &Path,
    file_name: &str,
    prefix: &[u8],
    bytes_downloaded: u64,
    local_mod_dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
    allow_overwrite: bool,
    cancel: &AtomicBool,
    committing: &AtomicBool,
) -> Result<DirectDownloadOutcome, DirectDownloadError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(DirectDownloadError::Cancelled);
    }
    if bytes_downloaded == 0 {
        return Err(DirectDownloadError::Failed(
            "Downloaded file was empty (0 bytes).".into(),
        ));
    }
    if looks_like_html_or_webpage(prefix) {
        return Err(DirectDownloadError::Failed(
            "This URL returned an HTML webpage instead of a mod archive. Download it in your browser instead."
                .into(),
        ));
    }
    validate_archive_magic_for_name(file_name, prefix).map_err(DirectDownloadError::Failed)?;
    if file_name.to_ascii_lowercase().ends_with(".scs") {
        validate_scs_archive_file(staged_file).map_err(DirectDownloadError::Failed)?;
    }

    if cancel.load(Ordering::SeqCst) {
        return Err(DirectDownloadError::Cancelled);
    }

    let cand =
        classify_download_path(staged_file, existing_mods).map_err(DirectDownloadError::Failed)?;
    let planned_names = planned_destination_names(&cand).map_err(DirectDownloadError::Failed)?;
    if !allow_overwrite {
        let collisions: Vec<String> = planned_names
            .iter()
            .filter(|name| fs::symlink_metadata(local_mod_dir.join(name)).is_ok())
            .cloned()
            .collect();
        if !collisions.is_empty() {
            return Err(DirectDownloadError::Collision {
                existing_files: collisions,
                file_name: file_name.to_string(),
            });
        }
    }

    match install_download_candidate_cancellable(
        &cand,
        local_mod_dir,
        allow_overwrite,
        Some(cancel),
        Some(committing),
    ) {
        Ok(installed_stems) => Ok(DirectDownloadOutcome {
            installed_stems,
            file_name: file_name.to_string(),
            bytes_downloaded,
        }),
        Err(e) if e.contains("cancelled") || e.contains("Cancelled") => {
            Err(DirectDownloadError::Cancelled)
        }
        Err(e) if e.starts_with("OVERWRITE_COLLISION:") => {
            let existing_files = e
                .trim_start_matches("OVERWRITE_COLLISION:")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            Err(DirectDownloadError::Collision {
                existing_files,
                file_name: file_name.to_string(),
            })
        }
        Err(e) => Err(DirectDownloadError::Failed(e)),
    }
}

/// Downloads a direct HTTPS mod archive (`.scs`, `.zip`, `.7z`, `.rar`), validates HTTP 200,
/// Content-Length completion, container magic & structure, and installs it transactionally into
/// `local_mod_dir` with end-to-end cancellation and collision protection.
#[allow(clippy::too_many_arguments)]
pub fn download_mod_from_url_cancellable(
    url: &str,
    local_mod_dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
    allow_overwrite: bool,
    downloaded_bytes: &AtomicU64,
    total_bytes: &AtomicU64,
    cancel: &AtomicBool,
    committing: &AtomicBool,
) -> Result<DirectDownloadOutcome, DirectDownloadError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(DirectDownloadError::Cancelled);
    }
    let mut current = validate_direct_download_url(url).map_err(DirectDownloadError::Failed)?;

    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .user_agent(concat!("ALL-TS-Mod-Manager/", env!("CARGO_PKG_VERSION")))
        .resolver(resolve_public_socket_addrs)
        .build();

    let mut resp = None;
    for hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::SeqCst) {
            return Err(DirectDownloadError::Cancelled);
        }
        let call = agent.get(&current.full_url).call();
        match call {
            Ok(r) => {
                let status = r.status();
                if matches!(status, 301 | 302 | 303 | 307 | 308) {
                    if hop == MAX_REDIRECTS {
                        return Err(DirectDownloadError::Failed(
                            "Too many HTTP redirects (max 5).".into(),
                        ));
                    }
                    let Some(loc) = r.header("Location") else {
                        return Err(DirectDownloadError::Failed(format!(
                            "Redirect HTTP {status} missing Location header."
                        )));
                    };
                    let next_raw =
                        resolve_redirect_url(&current, loc).map_err(DirectDownloadError::Failed)?;
                    current = validate_direct_download_url(&next_raw)
                        .map_err(DirectDownloadError::Failed)?;
                    continue;
                }
                validate_http_download_status(status).map_err(DirectDownloadError::Failed)?;
                resp = Some(r);
                break;
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(DirectDownloadError::Failed(format!(
                    "Server returned HTTP {code}. If this host requires a browser login or countdown timer, open it in your browser — ALL TS Mod Manager will detect the file in Downloads automatically."
                )));
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(DirectDownloadError::Failed(format!("Download failed: {t}")));
            }
        }
    }

    let resp = resp
        .ok_or_else(|| DirectDownloadError::Failed("Download failed without a response.".into()))?;
    if let Some(ct) = resp.header("Content-Type") {
        let ct_lower = ct.to_ascii_lowercase();
        if ct_lower.starts_with("text/html") || ct_lower.starts_with("application/xhtml+xml") {
            return Err(DirectDownloadError::Failed(
                "This URL returned a webpage (login, timer, or CAPTCHA) instead of a direct mod file. Open it in your browser — ALL TS Mod Manager will detect the file in your Downloads folder automatically."
                    .into(),
            ));
        }
    }

    let content_encoding_identity = resp
        .header("Content-Encoding")
        .map(|v| v.trim().is_empty() || v.trim().eq_ignore_ascii_case("identity"))
        .unwrap_or(true);

    let mut expected_exact_len: Option<u64> = None;
    if let Some(cl_str) = resp.header("Content-Length") {
        if let Ok(cl) = cl_str.trim().parse::<u64>() {
            if cl > MAX_DIRECT_DOWNLOAD_BYTES {
                return Err(DirectDownloadError::Failed(format!(
                    "Remote file ({:.1} GB) exceeds the 2.0 GB direct download limit.",
                    cl as f64 / (1024.0 * 1024.0 * 1024.0)
                )));
            }
            total_bytes.store(cl, Ordering::Relaxed);
            if content_encoding_identity {
                expected_exact_len = Some(cl);
            }
        }
    }

    let header_name = resp
        .header("Content-Disposition")
        .and_then(extract_filename_from_content_disposition);
    let url_name = current
        .path
        .rsplit('/')
        .next()
        .and_then(sanitize_download_filename);
    let mut candidate_name = header_name
        .or(url_name)
        .unwrap_or_else(|| "downloaded_mod".to_string());

    fs::create_dir_all(local_mod_dir).map_err(|e| DirectDownloadError::Failed(e.to_string()))?;
    let staging_parent = staging_root_for_local_mod_dir(local_mod_dir);
    let staging_dir = staging_parent.join(format!(".hp_url_dl_{}", Uuid::new_v4()));
    fs::create_dir_all(&staging_dir).map_err(|e| DirectDownloadError::Failed(e.to_string()))?;
    let _guard = StagingDirGuard(staging_dir.clone());

    let raw_tmp = staging_dir.join("payload.part");
    let mut out = File::create(&raw_tmp).map_err(|e| DirectDownloadError::Failed(e.to_string()))?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut written: u64 = 0;
    let mut first_prefix = Vec::with_capacity(512);

    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(DirectDownloadError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|e| {
            DirectDownloadError::Failed(format!("Network read error during download: {e}"))
        })?;
        if n == 0 {
            break;
        }
        if first_prefix.len() < 512 {
            let take = (512 - first_prefix.len()).min(n);
            first_prefix.extend_from_slice(&buf[..take]);
            if first_prefix.len() >= 16 && looks_like_html_or_webpage(&first_prefix) {
                return Err(DirectDownloadError::Failed(
                    "This URL returned an HTML webpage instead of a mod archive. Download it in your browser and ALL TS Mod Manager will detect it in Downloads automatically."
                        .into(),
                ));
            }
        }
        written = written.saturating_add(n as u64);
        if written > MAX_DIRECT_DOWNLOAD_BYTES {
            return Err(DirectDownloadError::Failed(
                "Downloaded data exceeded the 2.0 GB direct download limit.".into(),
            ));
        }
        out.write_all(&buf[..n]).map_err(|e| {
            DirectDownloadError::Failed(format!("Failed writing downloaded mod to disk: {e}"))
        })?;
        downloaded_bytes.store(written, Ordering::Relaxed);
    }
    out.flush()
        .map_err(|e| DirectDownloadError::Failed(e.to_string()))?;
    drop(out);

    if cancel.load(Ordering::SeqCst) {
        return Err(DirectDownloadError::Cancelled);
    }
    if let Some(expected) = expected_exact_len {
        if written != expected {
            return Err(DirectDownloadError::Failed(format!(
                "Incomplete download: received {written} of {expected} bytes from server."
            )));
        }
    }

    if !has_supported_archive_ext(&candidate_name) {
        if let Some(ext) = detect_archive_ext_from_magic(&first_prefix) {
            candidate_name.push_str(ext);
        } else {
            return Err(DirectDownloadError::Failed(
                "Downloaded file is not a recognized ETS2/ATS mod archive (.scs, .zip, .7z, or .rar)."
                    .into(),
            ));
        }
    }

    let final_staged = staging_dir.join(&candidate_name);
    fs::rename(&raw_tmp, &final_staged).map_err(|e| DirectDownloadError::Failed(e.to_string()))?;

    finalize_downloaded_mod_payload(
        &final_staged,
        &candidate_name,
        &first_prefix,
        written,
        local_mod_dir,
        existing_mods,
        allow_overwrite,
        cancel,
        committing,
    )
}

/// Checks if a path is a symlink or Windows reparse point (junction) without following it.
pub fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Returns the same-volume recoverable Mod Trash quarantine folder positioned as a sibling of
/// `local_mod_dir` (outside `mod/`, so ETS2/ATS and `mod_scanner` never mount or list it).
pub fn quarantine_dir_for_local_mod_dir(local_mod_dir: &Path) -> Result<PathBuf, String> {
    let canon = fs::canonicalize(local_mod_dir)
        .map_err(|e| format!("Cannot resolve local mod directory: {e}"))?;
    let parent = canon.parent().ok_or_else(|| {
        "Local mod directory has no parent folder for recoverable Mod Trash.".to_string()
    })?;
    Ok(parent.join(".haulpack_trash"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineEntryMeta {
    pub id: String,
    pub game: GameId,
    pub package_id: String,
    pub display_name: String,
    pub original_path: String,
    pub quarantined_path: String,
    pub deleted_at: String,
}

#[derive(Debug, Clone)]
pub struct QuarantinedMod {
    pub entry_dir: PathBuf,
    pub original_path: PathBuf,
    pub quarantined_path: PathBuf,
    pub meta_path: PathBuf,
}

/// Atomically moves a local mod file or directory into same-volume recoverable Mod Trash
/// (`.haulpack_trash/<uuid>/<orig_name>` + `<uuid>.json` metadata). Never permanently deletes,
/// never relies on per-volume Windows Recycle Bin policies, and supports O(1) compensating rollback.
pub fn move_mod_to_quarantine(
    mod_path: &Path,
    local_mod_dir: &Path,
    package_id: &str,
    display_name: &str,
    game: GameId,
) -> Result<QuarantinedMod, String> {
    let meta = fs::symlink_metadata(mod_path)
        .map_err(|e| format!("Cannot inspect mod path {}: {e}", mod_path.display()))?;
    if is_symlink_or_reparse_point(&meta) {
        return Err(
            "Refused to delete symlink or NTFS junction. Remove links manually from the mod folder."
                .into(),
        );
    }
    let file_name = mod_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid mod filename.".to_string())?;

    let trash_root = quarantine_dir_for_local_mod_dir(local_mod_dir)?;
    if let Ok(tr_meta) = fs::symlink_metadata(&trash_root) {
        if is_symlink_or_reparse_point(&tr_meta) || !tr_meta.is_dir() {
            return Err(
                "Recoverable Mod Trash path is a symlink or non-directory; aborting safely.".into(),
            );
        }
    }
    fs::create_dir_all(&trash_root)
        .map_err(|e| format!("Cannot create recoverable Mod Trash directory: {e}"))?;

    let id = Uuid::new_v4().to_string();
    let entry_dir = trash_root.join(&id);
    fs::create_dir(&entry_dir)
        .map_err(|e| format!("Cannot create Mod Trash entry directory: {e}"))?;
    let quarantined_path = entry_dir.join(file_name);
    let meta_path = entry_dir.join("trash_meta.json");

    let record = QuarantineEntryMeta {
        id,
        game,
        package_id: package_id.to_string(),
        display_name: display_name.to_string(),
        original_path: mod_path.to_string_lossy().into_owned(),
        quarantined_path: quarantined_path.to_string_lossy().into_owned(),
        deleted_at: chrono::Utc::now().to_rfc3339(),
    };
    let json = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
    if let Err(e) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&meta_path)
        .and_then(|mut f| {
            f.write_all(json.as_bytes())?;
            f.sync_all()
        })
    {
        let _ = fs::remove_dir_all(&entry_dir);
        return Err(format!("Failed writing Mod Trash metadata: {e}"));
    }

    if let Err(e) = fs::rename(mod_path, &quarantined_path) {
        let _ = fs::remove_dir_all(&entry_dir);
        return Err(format!(
            "Failed moving mod to recoverable Mod Trash (original file untouched): {e}"
        ));
    }

    Ok(QuarantinedMod {
        entry_dir,
        original_path: mod_path.to_path_buf(),
        quarantined_path,
        meta_path,
    })
}

/// Compensating rollback that restores a quarantined mod back to its exact original path
/// (used when subsequent atomic pack-store cleanup fails).
pub fn rollback_quarantined_mod(q: &QuarantinedMod) -> Result<(), String> {
    if q.original_path.exists() {
        return Err(format!(
            "Cannot roll back quarantined mod because '{}' already exists.",
            q.original_path.display()
        ));
    }
    fs::rename(&q.quarantined_path, &q.original_path)
        .map_err(|e| format!("Rollback rename failed: {e}"))?;
    let _ = fs::remove_file(&q.meta_path);
    let _ = fs::remove_dir_all(&q.entry_dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_url_allowlist_and_search_encoding_are_strict() {
        assert!(validate_curated_external_url(
            "https://steamcommunity.com/app/227300/workshop/"
        ));
        assert!(validate_curated_external_url(
            "https://truckymods.io/euro-truck-simulator-2"
        ));
        assert!(validate_curated_external_url(
            "https://forum.scssoft.com/viewforum.php?f=183"
        ));
        assert!(validate_curated_external_url("https://www.promods.net/"));
        assert!(validate_curated_external_url(
            "https://grimesmods.wordpress.com/"
        ));
        assert!(validate_curated_external_url("https://truckersmp.com/"));

        let ws_search = build_workshop_search_url(GameId::Ets2, "ProMods & Scania;calc");
        assert!(validate_curated_external_url(&ws_search));
        assert!(!ws_search.contains(';'));

        let forum_search = build_scs_forum_search_url(GameId::Ats, "Peterbilt 389");
        assert!(validate_curated_external_url(&forum_search));

        assert!(!validate_curated_external_url(
            "https://steamcommunity.com/workshop/browse/?appid=227300&searchtext=a&evil=1"
        ));
        assert!(!validate_curated_external_url(
            "https://evil.example.com/mod.scs"
        ));
        assert!(!validate_curated_external_url(
            "http://truckymods.io/euro-truck-simulator-2"
        ));
    }

    #[test]
    fn direct_download_url_blocks_ssrf_private_ips_and_non_https() {
        assert!(validate_direct_download_url(
            "https://github.com/org/repo/releases/download/v1/mod.scs"
        )
        .is_ok());

        for blocked in [
            "http://example.com/mod.scs",
            "file:///C:/Windows/win.ini",
            "https://localhost/mod.scs",
            "https://sub.localhost/mod.scs",
            "https://127.0.0.1/mod.scs",
            "https://10.0.0.1/mod.scs",
            "https://172.16.0.5/mod.scs",
            "https://192.168.1.1/mod.scs",
            "https://169.254.169.254/latest/meta-data/",
            "https://100.64.0.1/mod.scs",
            "https://[::1]/mod.scs",
            "https://[::ffff:127.0.0.1]/mod.scs",
            "https://[fe80::1]/mod.scs",
            "https://[fc00::1]/mod.scs",
            "https://user:pass@example.com/mod.scs",
            "https://example.com:8443/mod.scs",
            "https://example.com/mod.scs#frag",
            "https://example.com/mod with spaces.scs",
        ] {
            assert!(
                validate_direct_download_url(blocked).is_err(),
                "Expected SSRF/invalid URL to be rejected: {blocked}"
            );
        }
    }

    #[test]
    fn http_status_magic_validation_and_remote_collision_checks_fail_closed() {
        assert!(validate_http_download_status(200).is_ok());
        assert!(validate_http_download_status(206).is_err());
        assert!(validate_http_download_status(204).is_err());
        assert!(validate_http_download_status(304).is_err());

        assert!(looks_like_html_or_webpage(b"<!DOCTYPE html><html>"));
        assert!(looks_like_html_or_webpage(b"  \n<html><head>"));
        assert!(!looks_like_html_or_webpage(b"SCS#\x01\x00\x00\x00"));
        assert!(validate_archive_magic_for_name("mod.scs", b"SCS#\x01\x00").is_ok());
        assert!(validate_archive_magic_for_name("mod.scs", b"PK\x03\x04rest").is_ok());
        assert!(validate_archive_magic_for_name("mod.scs", b"{\"error\":\"nope\"}").is_err());
        assert!(validate_archive_magic_for_name("mod.zip", b"SCS#\x01\x00").is_err());

        // Invalid .scs payload and remote filename collision must never silently overwrite existing mod
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mod");
        let stage = tmp.path().join("stage");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&stage).unwrap();

        let existing = mod_dir.join("truck.scs");
        fs::write(&existing, b"ORIGINAL_MOD_BYTES").unwrap();

        let bad_payload = stage.join("truck.scs");
        fs::write(&bad_payload, b"NOT_AN_ARCHIVE_ERROR_TEXT").unwrap();
        let cancel = AtomicBool::new(false);
        let committing = AtomicBool::new(false);
        let err_bad = finalize_downloaded_mod_payload(
            &bad_payload,
            "truck.scs",
            b"NOT_AN_ARCHIVE_ERROR_TEXT",
            25,
            &mod_dir,
            &HashMap::new(),
            false,
            &cancel,
            &committing,
        )
        .unwrap_err();
        assert!(matches!(err_bad, DirectDownloadError::Failed(_)));
        assert_eq!(fs::read(&existing).unwrap(), b"ORIGINAL_MOD_BYTES");

        // Valid ZIP .scs colliding with existing truck.scs must return Collision when allow_overwrite == false
        let valid_scs = stage.join("truck_new.scs");
        {
            let f = File::create(&valid_scs).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SiiNunit\n{\nmod_package : .m {\n display_name: \"New\"\n}\n}\n")
                .unwrap();
            zw.finish().unwrap();
        }
        let valid_bytes = fs::read(&valid_scs).unwrap();
        let collision_path = stage.join("truck.scs");
        fs::write(&collision_path, &valid_bytes).unwrap();
        let err_col = finalize_downloaded_mod_payload(
            &collision_path,
            "truck.scs",
            &valid_bytes[..valid_bytes.len().min(64)],
            valid_bytes.len() as u64,
            &mod_dir,
            &HashMap::new(),
            false,
            &cancel,
            &committing,
        )
        .unwrap_err();
        assert!(matches!(
            err_col,
            DirectDownloadError::Collision {
                ref existing_files,
                ..
            } if existing_files == &vec!["truck.scs".to_string()]
        ));
        assert_eq!(fs::read(&existing).unwrap(), b"ORIGINAL_MOD_BYTES");

        // Cancellation right after download EOF prevents installation
        cancel.store(true, Ordering::SeqCst);
        let err_cancel = finalize_downloaded_mod_payload(
            &collision_path,
            "truck.scs",
            &valid_bytes[..valid_bytes.len().min(64)],
            valid_bytes.len() as u64,
            &mod_dir,
            &HashMap::new(),
            true,
            &cancel,
            &committing,
        )
        .unwrap_err();
        assert_eq!(err_cancel, DirectDownloadError::Cancelled);
        assert_eq!(fs::read(&existing).unwrap(), b"ORIGINAL_MOD_BYTES");
    }

    #[test]
    fn quarantine_moves_atomically_and_rolls_back_losslessly() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mod");
        fs::create_dir_all(&mod_dir).unwrap();
        let mod_file = mod_dir.join("big_map.scs");
        fs::write(&mod_file, b"MAP_DATA_12345").unwrap();

        let q = move_mod_to_quarantine(&mod_file, &mod_dir, "big_map", "Big Map", GameId::Ets2)
            .unwrap();
        assert!(!mod_file.exists());
        assert_eq!(fs::read(&q.quarantined_path).unwrap(), b"MAP_DATA_12345");
        assert!(q.meta_path.is_file());

        // Rollback restores exact bytes and removes quarantine dir
        rollback_quarantined_mod(&q).unwrap();
        assert_eq!(fs::read(&mod_file).unwrap(), b"MAP_DATA_12345");
        assert!(!q.entry_dir.exists());
    }
}
