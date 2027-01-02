use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::sii_parser::parse_profile_sii;
use crate::types::{AppSettings, GameId, ProfileInfo};

#[derive(Debug, Clone)]
pub struct DiscoveredPaths {
    pub active_game: GameId,
    pub ets2_docs_dir: Option<PathBuf>,
    pub local_mod_dir: Option<PathBuf>,
    pub steam_workshop_dir: Option<PathBuf>,
    pub steam_userdata_dir: Option<PathBuf>,
    pub ets2_version: Option<String>,
}

pub fn hidden_command(program: &str) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(windows)]
fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    let mut start = 0;
    while let Some(open_rel) = out[start..].find('%') {
        let open = start + open_rel;
        let Some(close_rel) = out[open + 1..].find('%') else {
            break;
        };
        let close = open + 1 + close_rel;
        let var_name = &out[open + 1..close];
        if !var_name.is_empty() {
            let val = std::env::vars()
                .find(|(k, _)| k.eq_ignore_ascii_case(var_name))
                .map(|(_, v)| v);
            if let Some(v) = val {
                let v_len = v.len();
                out.replace_range(open..=close, &v);
                start = open + v_len;
                continue;
            }
        }
        start = close + 1;
    }
    out
}

fn query_reg_value(key_path: &str, value_name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let out = hidden_command("reg")
            .args(["query", key_path, "/v", value_name])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed
                .to_lowercase()
                .starts_with(&value_name.to_lowercase())
            {
                if let Some(pos) = trimmed.find("REG_") {
                    let after_reg = &trimmed[pos..];
                    if let Some((_, val)) = after_reg.split_once(char::is_whitespace) {
                        return Some(expand_env_vars(val.trim()));
                    }
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = (key_path, value_name);
        None
    }
}

pub fn decode_hex_profile_name(hex_name: &str) -> String {
    if !hex_name.is_empty()
        && hex_name.len().is_multiple_of(2)
        && hex_name.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let mut bytes = Vec::with_capacity(hex_name.len() / 2);
        let mut ok = true;
        for i in (0..hex_name.len()).step_by(2) {
            if let Ok(b) = u8::from_str_radix(&hex_name[i..i + 2], 16) {
                bytes.push(b);
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            if let Ok(s) = String::from_utf8(bytes) {
                if !s.is_empty() && !s.chars().any(|c| c.is_control()) {
                    return s;
                }
            }
        }
    }
    hex_name.to_string()
}

fn find_steam_install_dirs() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(reg_steam) = query_reg_value("HKCU\\Software\\Valve\\Steam", "SteamPath") {
        candidates.push(PathBuf::from(reg_steam.replace('/', "\\")));
    }
    if let Some(reg_hklm) =
        query_reg_value("HKLM\\SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath")
    {
        let pb = PathBuf::from(reg_hklm.replace('/', "\\"));
        if !candidates.contains(&pb) {
            candidates.push(pb);
        }
    }
    #[cfg(windows)]
    for p in [
        "C:\\Program Files (x86)\\Steam",
        "C:\\Program Files\\Steam",
        "D:\\Steam",
        "E:\\Steam",
    ] {
        let pb = PathBuf::from(p);
        if !candidates.contains(&pb) {
            candidates.push(pb);
        }
    }
    #[cfg(not(windows))]
    if let Some(home) = dirs::home_dir() {
        for rel in [
            ".local/share/Steam",
            ".steam/steam",
            ".steam/root",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ] {
            let pb = home.join(rel);
            if !candidates.contains(&pb) {
                candidates.push(pb);
            }
        }
    }
    let mut deduped = Vec::new();
    let mut seen_canon = std::collections::HashSet::new();
    for p in candidates {
        if !p.exists() {
            continue;
        }
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen_canon.insert(key) {
            deduped.push(p);
        }
    }
    deduped
}

fn dir_has_any_entry(dir: &Path) -> bool {
    fs::read_dir(dir)
        .ok()
        .and_then(|mut rd| rd.next())
        .is_some()
}

fn docs_dir_has_game_data(docs: &Path) -> bool {
    docs.join("game.log.txt").is_file()
        || dir_has_any_entry(&docs.join("profiles"))
        || dir_has_any_entry(&docs.join("mod"))
}

fn steam_userdata_has_game_profiles(userdata: &Path, app_id: &str) -> bool {
    let Ok(users) = fs::read_dir(userdata) else {
        return false;
    };
    for ent in users.flatten() {
        let remote_profs = ent.path().join(app_id).join("remote").join("profiles");
        if dir_has_any_entry(&remote_profs) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
struct SteamInstall {
    root: PathBuf,
    /// `root` itself followed by deduplicated existing library roots from
    /// `<root>/steamapps/libraryfolders.vdf`.
    libraries: Vec<PathBuf>,
}

fn collect_steam_installs(roots: Vec<PathBuf>) -> Vec<SteamInstall> {
    let mut installs = Vec::with_capacity(roots.len());
    for root in roots {
        let mut libraries = Vec::new();
        let mut seen_libs = std::collections::HashSet::new();
        let root_key = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        seen_libs.insert(root_key);
        libraries.push(root.clone());

        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if vdf.exists() {
            for lib in parse_library_folders_vdf(&vdf) {
                let key = fs::canonicalize(&lib).unwrap_or_else(|_| lib.clone());
                if seen_libs.insert(key) {
                    libraries.push(lib);
                }
            }
        }
        installs.push(SteamInstall { root, libraries });
    }
    installs
}

fn steam_install_game_score(install: &SteamInstall, app_id: &str, folder_name: &str) -> u8 {
    let mut score = 0u8;
    let ud = install.root.join("userdata");
    if ud.is_dir() {
        score += 1;
        if steam_userdata_has_game_profiles(&ud, app_id) {
            score += 4;
        }
    }
    let has_workshop = install.libraries.iter().any(|lib| {
        let ws = lib
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join(app_id);
        dir_has_workshop_item(&ws)
    });
    if has_workshop {
        score += 2;
    }
    let has_proton_docs = install.libraries.iter().any(|lib| {
        let proton_docs = lib
            .join("steamapps")
            .join("compatdata")
            .join(app_id)
            .join("pfx")
            .join("drive_c")
            .join("users")
            .join("steamuser")
            .join("Documents")
            .join(folder_name);
        docs_dir_has_game_data(&proton_docs)
    });
    if has_proton_docs {
        score += 2;
    }
    score
}

fn rank_steam_installs(
    mut installs: Vec<SteamInstall>,
    app_id: &str,
    folder_name: &str,
) -> Vec<SteamInstall> {
    installs.sort_by(|a, b| {
        steam_install_game_score(b, app_id, folder_name).cmp(&steam_install_game_score(
            a,
            app_id,
            folder_name,
        ))
    });
    installs
}

fn parse_library_folders_vdf(vdf_path: &Path) -> Vec<PathBuf> {
    let Ok(content) = fs::read_to_string(vdf_path) else {
        return Vec::new();
    };
    let mut libs = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if lower.starts_with("\"path\"") {
            let rest = &trimmed["\"path\"".len()..];
            let val = rest.trim().trim_matches('"').replace("\\\\", "\\");
            let pb = PathBuf::from(val);
            if pb.exists() {
                libs.push(pb);
            }
        }
    }
    libs
}

fn read_head_lossy_utf8(path: &Path, max_bytes: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn dir_has_workshop_item(ws_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(ws_dir) else {
        return false;
    };
    for ent in entries.flatten() {
        let name = ent.file_name();
        let s = name.to_string_lossy();
        if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && ent.path().is_dir() {
            return true;
        }
    }
    false
}

pub(crate) fn parse_numeric_version_key(ver: &str) -> Vec<u64> {
    ver.split('.')
        .map(|seg| {
            let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedVersionSource {
    GameLog,
    ProfileBackup,
}

pub fn detect_ets2_version_with_source(
    ets2_docs_dir: Option<&Path>,
    game: GameId,
) -> Option<(String, DetectedVersionSource)> {
    let docs = ets2_docs_dir?;
    if !docs.exists() {
        return None;
    }

    let log_path = docs.join("game.log.txt");
    if log_path.exists() {
        if let Some(head) = read_head_lossy_utf8(&log_path, 256 * 1024) {
            let prefix = game.log_init_prefix();
            if let Some(idx) = head.find(prefix) {
                let after = &head[idx + prefix.len()..];
                let ver: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                if !ver.is_empty() {
                    return Some((ver, DetectedVersionSource::GameLog));
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir(docs) {
        let mut versions = Vec::new();
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix("steam_profiles(") {
                if let Some((ver, _)) = rest.split_once(").bak") {
                    versions.push(ver.to_string());
                }
            }
        }
        versions.sort_by_key(|v| parse_numeric_version_key(v));
        if let Some(last) = versions.pop() {
            return Some((last, DetectedVersionSource::ProfileBackup));
        }
    }

    None
}

pub fn detect_ets2_version(ets2_docs_dir: Option<&Path>, game: GameId) -> Option<String> {
    detect_ets2_version_with_source(ets2_docs_dir, game).map(|(v, _)| v)
}

pub fn discover_ets2_paths(settings: &AppSettings) -> DiscoveredPaths {
    let game = settings.active_game;
    let folder_name = game.docs_folder_name();

    let mut docs_candidates = Vec::new();
    if let Some(reg_docs) = query_reg_value(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders",
        "Personal",
    ) {
        docs_candidates.push(PathBuf::from(reg_docs).join(folder_name));
    }
    if let Some(doc) = dirs::document_dir() {
        docs_candidates.push(doc.join(folder_name));
    }
    if let Some(home) = dirs::home_dir() {
        docs_candidates.push(home.join("Documents").join(folder_name));
        docs_candidates.push(home.join("OneDrive").join("Documents").join(folder_name));
        docs_candidates.push(home.join(".local").join("share").join(folder_name));
    }

    discover_ets2_paths_with_roots(
        settings,
        docs_candidates,
        find_steam_install_dirs(),
        cfg!(not(windows)),
    )
}

fn discover_ets2_paths_with_roots(
    settings: &AppSettings,
    mut docs_candidates: Vec<PathBuf>,
    steam_roots: Vec<PathBuf>,
    include_proton: bool,
) -> DiscoveredPaths {
    let game = settings.active_game;
    let folder_name = game.docs_folder_name();
    let app_id = game.steam_app_id();
    let game_overrides = match game {
        GameId::Ets2 => &settings.ets2_paths,
        GameId::Ats => &settings.ats_paths,
    };

    let ranked_installs =
        rank_steam_installs(collect_steam_installs(steam_roots), app_id, folder_name);
    let mut proton_docs_origins: Vec<(PathBuf, usize)> = Vec::new();
    if include_proton {
        // Steam Deck / Linux Proton fallback: Windows ETS2/ATS running under Proton stores
        // Documents inside steamapps/compatdata/<app_id>/pfx/drive_c/users/steamuser/Documents/.
        for (install_idx, install) in ranked_installs.iter().enumerate() {
            for lib in &install.libraries {
                let proton_docs = lib
                    .join("steamapps")
                    .join("compatdata")
                    .join(app_id)
                    .join("pfx")
                    .join("drive_c")
                    .join("users")
                    .join("steamuser")
                    .join("Documents")
                    .join(folder_name);
                let canon_or_raw =
                    fs::canonicalize(&proton_docs).unwrap_or_else(|_| proton_docs.clone());
                let already_present = docs_candidates.iter().any(|existing| {
                    fs::canonicalize(existing).unwrap_or_else(|_| existing.clone()) == canon_or_raw
                });
                if !already_present {
                    docs_candidates.push(proton_docs.clone());
                }
                if !proton_docs_origins
                    .iter()
                    .any(|(p, _)| fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == canon_or_raw)
                {
                    proton_docs_origins.push((proton_docs, install_idx));
                }
            }
        }
    }

    let legacy_docs = if game == GameId::Ets2 {
        settings.ets2_docs_dir.as_deref()
    } else {
        None
    };
    let ets2_docs_dir = game_overrides
        .docs_dir
        .as_deref()
        .or(legacy_docs)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| {
            // Prefer an existing candidate that actually holds game profiles, mods, or logs so
            // an empty native directory does not shadow a populated Steam Deck Proton prefix.
            docs_candidates
                .iter()
                .find(|p| p.exists() && docs_dir_has_game_data(p))
                .cloned()
                .or_else(|| docs_candidates.into_iter().find(|p| p.exists()))
        });

    let legacy_local_mod = if game == GameId::Ets2 {
        settings.local_mod_dir.as_deref()
    } else {
        None
    };
    let default_local_mod = ets2_docs_dir.as_ref().map(|d| d.join("mod"));
    let local_mod_dir = game_overrides
        .local_mod_dir
        .as_deref()
        .or(legacy_local_mod)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or(default_local_mod);

    let legacy_ws = if game == GameId::Ets2 {
        settings.steam_workshop_dir.as_deref()
    } else {
        None
    };
    let mut steam_workshop_dir = game_overrides
        .steam_workshop_dir
        .as_deref()
        .or(legacy_ws)
        .map(PathBuf::from)
        .filter(|p| p.exists());

    let mut steam_userdata_dir = settings
        .steam_userdata_dir
        .as_deref()
        .map(PathBuf::from)
        .filter(|p| p.exists());

    // If the selected documents folder belongs to a specific Steam installation's Proton prefix,
    // prioritize that originating installation's userdata AND libraries (Workshop) before any
    // other Steam installation so profiles and Workshop mods stay aligned to the same install.
    let proton_origin_idx = ets2_docs_dir.as_ref().and_then(|chosen_docs| {
        let chosen_key = fs::canonicalize(chosen_docs).unwrap_or_else(|_| chosen_docs.clone());
        proton_docs_origins
            .iter()
            .find(|(p, _)| fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == chosen_key)
            .map(|(_, idx)| *idx)
    });
    let mut ordered_install_indices: Vec<usize> = Vec::with_capacity(ranked_installs.len());
    if let Some(origin_idx) = proton_origin_idx {
        ordered_install_indices.push(origin_idx);
    }
    for idx in 0..ranked_installs.len() {
        if Some(idx) != proton_origin_idx {
            ordered_install_indices.push(idx);
        }
    }

    let mut empty_ws_fallback: Option<PathBuf> = None;
    for idx in ordered_install_indices {
        let install = &ranked_installs[idx];
        if steam_userdata_dir.is_none() {
            let ud = install.root.join("userdata");
            if ud.exists() {
                steam_userdata_dir = Some(ud);
            }
        }
        if steam_workshop_dir.is_none() {
            for lib in &install.libraries {
                let ws = lib
                    .join("steamapps")
                    .join("workshop")
                    .join("content")
                    .join(app_id);
                if ws.exists() {
                    if dir_has_workshop_item(&ws) {
                        steam_workshop_dir = Some(ws);
                        break;
                    } else if empty_ws_fallback.is_none() {
                        empty_ws_fallback = Some(ws);
                    }
                }
            }
        }
    }
    if steam_workshop_dir.is_none() {
        steam_workshop_dir = empty_ws_fallback;
    }

    let ets2_version = detect_ets2_version(ets2_docs_dir.as_deref(), game);

    DiscoveredPaths {
        active_game: game,
        ets2_docs_dir,
        local_mod_dir,
        steam_workshop_dir,
        steam_userdata_dir,
        ets2_version,
    }
}

fn read_profile_dir(
    game: GameId,
    profiles_dir: &Path,
    storage_type: &str,
    id_prefix: &str,
    out: &mut Vec<ProfileInfo>,
) {
    let game_tag = game.short_name().to_lowercase();
    let Ok(entries) = fs::read_dir(profiles_dir) else {
        return;
    };
    for ent in entries.flatten() {
        let hex_name = ent.file_name().to_string_lossy().into_owned();
        let sii_path = ent.path().join("profile.sii");
        if !sii_path.is_file() {
            continue;
        }
        let decoded_name = decode_hex_profile_name(&hex_name);
        let last_modified = fs::metadata(&sii_path)
            .and_then(|m| m.modified())
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
            .unwrap_or_default();

        let read_res = match fs::read(&sii_path) {
            Ok(bytes) => decrypt_sii_bytes(&bytes)
                .map(|dec| parse_profile_sii(&dec.text))
                .map_err(|e| {
                    if e.contains("BSII") {
                        ("Binary BSII".to_string(), e)
                    } else {
                        ("Corrupted".to_string(), e)
                    }
                }),
            Err(io_err) => {
                let is_locked = io_err.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(io_err.raw_os_error(), Some(32) | Some(33));
                let tag = if is_locked { "Locked" } else { "Unreadable" };
                Err((tag.to_string(), io_err.to_string()))
            }
        };

        match read_res {
            Ok(parsed) => {
                out.push(ProfileInfo {
                    id: format!("{game_tag}:{id_prefix}:{hex_name}"),
                    hex_name,
                    decoded_name: decoded_name.clone(),
                    profile_name: if parsed.profile_name.is_empty() {
                        decoded_name
                    } else {
                        parsed.profile_name
                    },
                    company_name: parsed.company_name,
                    storage_type: storage_type.to_string(),
                    profile_sii_path: sii_path.to_string_lossy().into_owned(),
                    mod_count: parsed.active_mods.len(),
                    active_mods: parsed.active_mods,
                    last_modified,
                    is_corrupted: false,
                    unreadable_reason: None,
                });
            }
            Err((tag, reason)) => {
                out.push(ProfileInfo {
                    id: format!("{game_tag}:{id_prefix}:{hex_name}"),
                    hex_name,
                    decoded_name: decoded_name.clone(),
                    profile_name: format!("{decoded_name} ({tag})"),
                    company_name: String::new(),
                    storage_type: storage_type.to_string(),
                    profile_sii_path: sii_path.to_string_lossy().into_owned(),
                    mod_count: 0,
                    active_mods: Vec::new(),
                    last_modified,
                    is_corrupted: true,
                    unreadable_reason: Some(reason),
                });
            }
        }
    }
}

pub fn discover_profiles(paths: &DiscoveredPaths) -> Vec<ProfileInfo> {
    let mut profiles = Vec::new();

    if let Some(ref docs) = paths.ets2_docs_dir {
        let local_profiles = docs.join("profiles");
        if local_profiles.exists() {
            read_profile_dir(
                paths.active_game,
                &local_profiles,
                "local",
                "local",
                &mut profiles,
            );
        }
    }

    if let Some(ref userdata) = paths.steam_userdata_dir {
        if let Ok(users) = fs::read_dir(userdata) {
            for user_ent in users.flatten() {
                let steam_user_id = user_ent.file_name().to_string_lossy().into_owned();
                let remote_profiles = user_ent
                    .path()
                    .join(paths.active_game.steam_app_id())
                    .join("remote")
                    .join("profiles");
                if remote_profiles.exists() {
                    read_profile_dir(
                        paths.active_game,
                        &remote_profiles,
                        "steam_cloud",
                        &format!("steam:{steam_user_id}"),
                        &mut profiles,
                    );
                }
            }
        }
    }

    profiles
}

pub fn collect_known_workshop_titles(paths: &DiscoveredPaths) -> HashMap<String, String> {
    let mut titles = HashMap::new();

    for prof in discover_profiles(paths) {
        for m in prof.active_mods {
            if !m.display_name.is_empty() && m.display_name != m.package_id {
                titles.entry(m.package_id).or_insert(m.display_name);
            }
        }
    }

    if let Some(ref docs) = paths.ets2_docs_dir {
        if let Ok(entries) = fs::read_dir(docs) {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if name.starts_with("steam_profiles(")
                    && name.ends_with(").bak")
                    && ent.path().is_dir()
                {
                    let mut bak_profiles = Vec::new();
                    read_profile_dir(
                        paths.active_game,
                        &ent.path(),
                        "steam_cloud",
                        "bak",
                        &mut bak_profiles,
                    );
                    for prof in bak_profiles {
                        for m in prof.active_mods {
                            if !m.display_name.is_empty() && m.display_name != m.package_id {
                                titles.entry(m.package_id).or_insert(m.display_name);
                            }
                        }
                    }
                }
            }
        }

        let log_path = docs.join("game.log.txt");
        if let Ok(file) = File::open(&log_path) {
            let mut reader = BufReader::with_capacity(65_536, file);
            let mut raw_line = Vec::with_capacity(512);
            loop {
                raw_line.clear();
                let Ok(n) = reader.read_until(b'\n', &mut raw_line) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                let line = String::from_utf8_lossy(&raw_line);
                if let Some(idx) = line.find("[mods] Active workshop mod ID ") {
                    let rest = &line[idx + "[mods] Active workshop mod ID ".len()..];
                    let id_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(id_num) = id_str.parse::<u64>() {
                        if let Some(name_start) = rest.find("(name: ") {
                            let after_name = &rest[name_start + "(name: ".len()..];
                            if let Some(name_end) = after_name.find(", version:") {
                                let name = after_name[..name_end].trim();
                                if !name.is_empty() && !name.contains('\u{FFFD}') {
                                    let pkg_id = format!("mod_workshop_package.{id_num:016X}");
                                    titles.entry(pkg_id).or_insert_with(|| name.to_string());
                                }
                            }
                        }
                    }
                }
                if let Some(idx) = line.find("[mod_package_manager] Mod \"") {
                    let after_q = &line[idx + "[mod_package_manager] Mod \"".len()..];
                    if let Some(end_q) = after_q.find("\" has been mounted.") {
                        let name = after_q[..end_q].trim();
                        if !name.is_empty() {
                            if let Some(pkg_start) = after_q.find("mod_workshop_package.") {
                                let hex: String = after_q
                                    [pkg_start + "mod_workshop_package.".len()..]
                                    .chars()
                                    .take(16)
                                    .collect();
                                if hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                                    let pkg_id =
                                        format!("mod_workshop_package.{}", hex.to_uppercase());
                                    titles.entry(pkg_id).or_insert_with(|| name.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    titles
}

/// Finds the exact `argv` index of the script path executed by a CPython interpreter
/// (`python3 [options] <script> [script_args...]`), rejecting `-c`, `-m`, `-`, and unknown
/// flags so data arguments such as `python3 inspect.py /tmp/proton ...` are never misidentified.
#[cfg(any(target_os = "linux", test))]
fn find_python_script_index(args: &[String]) -> Option<usize> {
    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-" || arg == "--" {
            return None;
        }
        if !arg.starts_with('-') {
            return Some(i);
        }
        if arg == "-W" || arg == "-X" || arg == "--check-hash-based-pycs" {
            i += 2;
            continue;
        }
        if arg.starts_with("-W")
            || arg.starts_with("-X")
            || arg.starts_with("--check-hash-based-pycs=")
        {
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            return None;
        }
        // Short flag cluster (e.g. `-u`, `-uB`, `-OO`, `-uW`, `-uWignore`, `-c`, `-m`).
        let bytes = &arg.as_bytes()[1..];
        let mut idx = 0usize;
        let mut consumed_arg = false;
        while idx < bytes.len() {
            match bytes[idx] {
                b'b' | b'B' | b'd' | b'E' | b'i' | b'I' | b'O' | b'P' | b'q' | b'R' | b's'
                | b'S' | b'u' | b'v' | b'x' => {
                    idx += 1;
                }
                b'W' | b'X' => {
                    // Remainder of this token is the value, or if at end of token the next argv is.
                    if idx + 1 == bytes.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    consumed_arg = true;
                    break;
                }
                b'c' | b'm' => return None,
                _ => return None,
            }
        }
        if !consumed_arg {
            i += 1;
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn linux_process_matches_game(comm: Option<&str>, cmdline: Option<&[u8]>, game: GameId) -> bool {
    let exe_name = game.exe_name(); // e.g. "eurotrucks2.exe" or "amtrucks.exe"
    let native_name = exe_name.strip_suffix(".exe").unwrap_or(exe_name);
    let basename_lower = |raw: &str| {
        raw.rsplit(['/', '\\'])
            .next()
            .unwrap_or(raw)
            .trim()
            .to_ascii_lowercase()
    };
    let is_target_bin = |base: &str| base == native_name || base == exe_name;
    let is_server_bin = |base: &str| {
        base.starts_with("eurotrucks2_ser")
            || base.starts_with("amtrucks_ser")
            || base.contains("_server")
    };
    let is_wine_or_steam_launcher = |base: &str| {
        matches!(
            base,
            "wine"
                | "wine64"
                | "wine-preloader"
                | "wine64-preloader"
                | "proton"
                | "reaper"
                | "steam-launch-wrapper"
                | "pressure-vessel-wrap"
                | "pressure-vessel-adverb"
                | "srt-bwrap"
                | "bwrap"
        )
    };

    let comm_base = comm.map(basename_lower);
    if let Some(ref cb) = comm_base {
        if is_server_bin(cb) {
            return false;
        }
        if is_target_bin(cb) {
            return true;
        }
    }

    let Some(bytes) = cmdline else {
        return false;
    };
    let args: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let Some(argv0) = args.first() else {
        return false;
    };
    let argv0_base = basename_lower(argv0);
    if is_server_bin(&argv0_base) {
        return false;
    }
    if is_target_bin(&argv0_base) {
        return true;
    }

    // Only inspect launcher arguments when the process itself is a recognized Wine/Proton/Steam
    // launcher or Python directly executing Proton's `proton` script, preventing false positives
    // from editors, debuggers, or arbitrary Python scripts taking `/tmp/proton` as data args.
    let scan_start = if is_wine_or_steam_launcher(&argv0_base)
        || comm_base
            .as_deref()
            .map(is_wine_or_steam_launcher)
            .unwrap_or(false)
    {
        1usize
    } else if argv0_base.starts_with("python")
        || comm_base
            .as_deref()
            .map(|c| c.starts_with("python"))
            .unwrap_or(false)
    {
        match find_python_script_index(&args) {
            Some(script_idx) if basename_lower(&args[script_idx]) == "proton" => script_idx + 1,
            _ => return false,
        }
    } else {
        return false;
    };

    for arg in args.iter().skip(scan_start) {
        let base = basename_lower(arg);
        if is_server_bin(&base) {
            return false;
        }
        if is_target_bin(&base) {
            return true;
        }
    }
    false
}

pub fn is_ets2_running(game: GameId) -> bool {
    #[cfg(windows)]
    {
        let exe = game.exe_name();
        if let Ok(out) = hidden_command("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {exe}"), "/NH"])
            .output()
        {
            let stdout = String::from_utf8_lossy(&out.stdout).to_lowercase();
            return stdout.contains(exe);
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = fs::read_dir("/proc") else {
            return false;
        };
        for ent in entries.flatten() {
            let name = ent.file_name();
            let s = name.to_string_lossy();
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let p = ent.path();
            let comm = fs::read_to_string(p.join("comm")).ok();
            let cmdline = fs::read(p.join("cmdline")).ok();
            if linux_process_matches_game(comm.as_deref(), cmdline.as_deref(), game) {
                return true;
            }
        }
        false
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = game;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_workshop_titles_from_non_utf8_game_log() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bytes = b"00:00:01.000 : Euro Truck Simulator 2 init ver.1.58.1.4s\n".to_vec();
        bytes.push(0xd8); // invalid UTF-8 byte
        bytes.extend_from_slice(
            b"\n00:15:53.814 : [mods] Active workshop mod ID 2950904973 (name: Waze Navigation, version: 3.1, author: StonesRP99)\n",
        );
        fs::write(tmp.path().join("game.log.txt"), bytes).unwrap();

        let paths = DiscoveredPaths {
            active_game: GameId::Ets2,
            ets2_docs_dir: Some(tmp.path().to_path_buf()),
            local_mod_dir: None,
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: None,
        };
        let titles = collect_known_workshop_titles(&paths);
        assert_eq!(
            titles
                .get("mod_workshop_package.00000000AFE33C8D")
                .map(String::as_str),
            Some("Waze Navigation")
        );
    }

    #[test]
    fn ats_mode_ignores_ets2_manual_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let ets2_docs = tmp.path().join("ets2_docs");
        fs::create_dir_all(&ets2_docs).unwrap();
        let settings = AppSettings {
            active_game: GameId::Ats,
            ets2_docs_dir: Some(ets2_docs.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let discovered = discover_ets2_paths(&settings);
        assert_ne!(
            discovered.ets2_docs_dir.as_deref(),
            Some(ets2_docs.as_path())
        );
    }

    #[test]
    fn sorts_steam_profile_bak_versions_numerically() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("steam_profiles(1.9.1).bak")).unwrap();
        fs::create_dir_all(tmp.path().join("steam_profiles(1.58.1.4s).bak")).unwrap();
        fs::create_dir_all(tmp.path().join("steam_profiles(1.50.0).bak")).unwrap();
        assert_eq!(
            detect_ets2_version(Some(tmp.path()), GameId::Ets2),
            Some("1.58.1.4s".into())
        );
    }

    #[test]
    fn distinguishes_bsii_profile_from_corrupted() {
        let tmp = tempfile::tempdir().unwrap();
        let prof_dir = tmp.path().join("profiles").join("54657374");
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(prof_dir.join("profile.sii"), b"BSII\x01\x00\x00\x00dummy").unwrap();

        let paths = DiscoveredPaths {
            active_game: GameId::Ets2,
            ets2_docs_dir: Some(tmp.path().to_path_buf()),
            local_mod_dir: None,
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: None,
        };
        let profiles = discover_profiles(&paths);
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0].is_corrupted);
        assert!(profiles[0].profile_name.contains("Binary BSII"));
        assert!(profiles[0].unreadable_reason.is_some());
    }

    #[test]
    fn linux_process_matcher_detects_native_and_proton_without_server_false_positive() {
        assert!(linux_process_matches_game(
            Some("eurotrucks2\n"),
            None,
            GameId::Ets2
        ));
        assert!(linux_process_matches_game(
            Some("eurotrucks2.exe\n"),
            None,
            GameId::Ets2
        ));
        assert!(linux_process_matches_game(
            Some("wine64-preloader"),
            Some(b"Z:\\home\\deck\\.local\\share\\Steam\\steamapps\\common\\Euro Truck Simulator 2\\bin\\win_x64\\eurotrucks2.exe\0-nointro\0"),
            GameId::Ets2
        ));
        assert!(linux_process_matches_game(
            Some("amtrucks\n"),
            None,
            GameId::Ats
        ));
        assert!(!linux_process_matches_game(
            Some("eurotrucks2_ser\n"),
            Some(b"/opt/ets2/bin/linux_x64/eurotrucks2_server\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("eurotrucks2\n"),
            None,
            GameId::Ats
        ));
        // P2-8: Editors, debuggers, arbitrary python scripts, and dedicated servers passing
        // client executable names as arguments must NOT be mistaken for the running game.
        assert!(!linux_process_matches_game(
            Some("vim\n"),
            Some(b"vim\0/tmp/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0inspect.py\0/tmp/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0inspect.py\0/tmp/proton\0/tmp/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0-W\0proton\0inspect.py\0/tmp/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0-c\0print('proton')\0/tmp/proton\0/tmp/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(!linux_process_matches_game(
            Some("eurotrucks2_ser\n"),
            Some(b"/opt/ets2/eurotrucks2_server\0--client\0eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        // Positive Steam Deck Proton python launcher cases (with and without interpreter flags)
        assert!(linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0/home/deck/.local/share/Steam/steamapps/common/Proton 9.0/proton\0waitforexitandrun\0/home/deck/.local/share/Steam/steamapps/common/Euro Truck Simulator 2/bin/win_x64/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
        assert!(linux_process_matches_game(
            Some("python3\n"),
            Some(b"python3\0-u\0-X\0utf8\0/home/deck/.local/share/Steam/steamapps/common/Proton 9.0/proton\0waitforexitandrun\0/home/deck/.local/share/Steam/steamapps/common/Euro Truck Simulator 2/bin/win_x64/eurotrucks2.exe\0"),
            GameId::Ets2
        ));
    }

    #[test]
    fn ranks_populated_steam_root_above_abandoned_native_root() {
        let tmp = tempfile::tempdir().unwrap();
        let stale_native = tmp.path().join("native_steam");
        let active_flatpak = tmp.path().join("flatpak_steam");
        fs::create_dir_all(stale_native.join("userdata")).unwrap();
        fs::create_dir_all(
            active_flatpak
                .join("userdata")
                .join("12345")
                .join("227300")
                .join("remote")
                .join("profiles")
                .join("4d61696e"),
        )
        .unwrap();
        let ranked = rank_steam_installs(
            collect_steam_installs(vec![stale_native.clone(), active_flatpak.clone()]),
            "227300",
            "Euro Truck Simulator 2",
        );
        assert_eq!(ranked[0].root, active_flatpak);
    }

    #[test]
    fn proton_origin_keeps_secondary_library_workshop_and_userdata_aligned_and_preserves_overrides()
    {
        let tmp = tempfile::tempdir().unwrap();
        let empty_native_docs = tmp.path().join("empty_native_docs");
        fs::create_dir_all(&empty_native_docs).unwrap();

        // Installation 1 (native Steam): old cloud profiles + direct stale Workshop content (score = 1 + 4 + 2 = 7)
        let native_steam = tmp.path().join("native_steam");
        let native_ud = native_steam.join("userdata");
        fs::create_dir_all(
            native_ud
                .join("11111")
                .join("227300")
                .join("remote")
                .join("profiles")
                .join("4f6c64"),
        )
        .unwrap();
        let native_ws = native_steam
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("227300");
        fs::create_dir_all(native_ws.join("100001")).unwrap();

        // Installation 2 (Flatpak Steam): userdata + secondary SD-card VDF library holding BOTH
        // the populated Proton prefix and current Workshop content (score = 1 + 2 + 2 = 5 < 7)
        let flatpak_steam = tmp.path().join("flatpak_steam");
        let flatpak_ud = flatpak_steam.join("userdata");
        fs::create_dir_all(&flatpak_ud).unwrap();
        fs::create_dir_all(flatpak_steam.join("steamapps")).unwrap();

        let sd_library = tmp.path().join("sd_card_library");
        let sd_proton_docs = sd_library
            .join("steamapps")
            .join("compatdata")
            .join("227300")
            .join("pfx")
            .join("drive_c")
            .join("users")
            .join("steamuser")
            .join("Documents")
            .join("Euro Truck Simulator 2");
        fs::create_dir_all(sd_proton_docs.join("profiles").join("4465636b")).unwrap();
        let sd_ws = sd_library
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("227300");
        fs::create_dir_all(sd_ws.join("2950904973")).unwrap();

        let vdf_path = flatpak_steam.join("steamapps").join("libraryfolders.vdf");
        let escaped_sd = sd_library.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            &vdf_path,
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{escaped_sd}\"\n\t}}\n}}\n"),
        )
        .unwrap();

        // Auto-discovery picks Flatpak's populated Proton docs and MUST align BOTH userdata AND
        // Workshop to Flatpak's installation (secondary SD library) rather than native_steam's stale WS.
        let discovered = discover_ets2_paths_with_roots(
            &AppSettings::default(),
            vec![empty_native_docs.clone()],
            vec![native_steam.clone(), flatpak_steam.clone()],
            true,
        );
        assert_eq!(
            discovered.ets2_docs_dir.as_deref(),
            Some(sd_proton_docs.as_path())
        );
        assert_eq!(
            discovered.steam_userdata_dir.as_deref(),
            Some(flatpak_ud.as_path())
        );
        assert_eq!(
            discovered.steam_workshop_dir.as_deref(),
            Some(sd_ws.as_path())
        );

        // Secondary-library evidence also raises Flatpak's rank above native when Flatpak has cloud profiles too
        fs::create_dir_all(
            flatpak_ud
                .join("22222")
                .join("227300")
                .join("remote")
                .join("profiles")
                .join("436c6f7564"),
        )
        .unwrap();
        let ranked = rank_steam_installs(
            collect_steam_installs(vec![native_steam.clone(), flatpak_steam.clone()]),
            "227300",
            "Euro Truck Simulator 2",
        );
        assert_eq!(ranked[0].root, flatpak_steam);

        // Manual overrides must always win over auto-discovered Proton-origin paths
        let manual_ws = tmp.path().join("manual_ws");
        fs::create_dir_all(&manual_ws).unwrap();
        let mut manual_settings = AppSettings::default();
        manual_settings.ets2_paths.steam_workshop_dir =
            Some(manual_ws.to_string_lossy().into_owned());
        manual_settings.steam_userdata_dir = Some(native_ud.to_string_lossy().into_owned());
        let overridden = discover_ets2_paths_with_roots(
            &manual_settings,
            vec![empty_native_docs],
            vec![native_steam, flatpak_steam],
            true,
        );
        assert_eq!(
            overridden.steam_workshop_dir.as_deref(),
            Some(manual_ws.as_path())
        );
        assert_eq!(
            overridden.steam_userdata_dir.as_deref(),
            Some(native_ud.as_path())
        );
    }
}
