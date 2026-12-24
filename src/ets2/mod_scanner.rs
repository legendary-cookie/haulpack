use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use zip::ZipArchive;

use crate::ets2::discovery::DiscoveredPaths;
use crate::ets2::hashfs::{
    cityhash64, compute_dir_fingerprint, compute_file_fingerprint, HashFsArchive,
};
use crate::ets2::sii_parser::{
    parse_manifest_sii, parse_versions_sii, select_workshop_version_entry,
};
use crate::types::{ArchiveType, ModInfo, ModSource};

const MAX_INTERNAL_PATHS: usize = 50_000;

#[derive(Debug, Clone)]
pub struct CachedMod {
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub file_count: u64,
    pub paths_hash: u64,
    pub info: ModInfo,
    pub icon_rel_path: Option<String>,
    pub internal_paths: Vec<String>,
    #[allow(dead_code)]
    pub paths_truncated: bool,
}

pub fn workshop_id_to_package_id(workshop_id: &str) -> Option<String> {
    let id: u64 = workshop_id.parse().ok()?;
    Some(format!("mod_workshop_package.{id:016X}"))
}

pub fn safe_resolve_under(root_dir: &Path, rel_path: &str) -> Option<PathBuf> {
    let cleaned = rel_path.replace('\\', "/");
    let cleaned = cleaned.trim_start_matches('/');
    if cleaned.is_empty() || cleaned.contains("..") {
        return None;
    }
    let resolved = root_dir.join(cleaned);
    let root_canon = fs::canonicalize(root_dir).ok()?;
    if resolved.exists() {
        let res_canon = fs::canonicalize(&resolved).ok()?;
        if !res_canon.starts_with(&root_canon) {
            return None;
        }
        return Some(res_canon);
    }
    Some(resolved)
}

pub struct DirScanResult {
    pub mtime_secs: u64,
    pub total_bytes: u64,
    pub file_count: u64,
    pub paths_hash: u64,
    pub modified_at: String,
    pub internal_paths: Vec<String>,
    pub paths_truncated: bool,
}

pub fn scan_dir_once(dir_path: &Path, max_files: usize) -> DirScanResult {
    let mut max_mtime = 0u64;
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;
    let mut latest_time = None;
    let mut rel_paths: Vec<String> = Vec::new();
    let mut internal_paths: Vec<String> = Vec::new();
    let mut paths_truncated = false;
    let mut stack = vec![String::new()];

    while let Some(rel) = stack.pop() {
        let cur = if rel.is_empty() {
            dir_path.to_path_buf()
        } else {
            dir_path.join(&rel)
        };
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for ent in entries.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let path = ent.path();
            if ft.is_dir() {
                stack.push(child_rel);
            } else if ft.is_file() {
                file_count += 1;
                if internal_paths.len() < max_files {
                    internal_paths.push(child_rel.clone());
                } else {
                    paths_truncated = true;
                }
                rel_paths.push(child_rel);
                if let Ok(meta) = fs::metadata(&path) {
                    total_bytes = total_bytes.saturating_add(meta.len());
                    if let Ok(mod_t) = meta.modified() {
                        if let Ok(dur) = mod_t.duration_since(UNIX_EPOCH) {
                            let secs = dur.as_secs();
                            if secs > max_mtime {
                                max_mtime = secs;
                                latest_time = Some(mod_t);
                            }
                        }
                    }
                }
            }
        }
    }

    rel_paths.sort_unstable();
    let mut buf = Vec::with_capacity(rel_paths.len() * 24 + 8);
    buf.extend_from_slice(&(rel_paths.len() as u64).to_le_bytes());
    for p in &rel_paths {
        buf.extend_from_slice(p.as_bytes());
        buf.push(0);
    }
    let paths_hash = cityhash64(&buf);

    let (mtime_secs, fallback_bytes, modified_at) = if max_mtime == 0 {
        let (m, s, fmt) = file_mtime_and_size(dir_path);
        (m, s, fmt)
    } else {
        let modified_at = latest_time
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
            .unwrap_or_default();
        (max_mtime, total_bytes, modified_at)
    };

    DirScanResult {
        mtime_secs,
        total_bytes: if max_mtime == 0 {
            fallback_bytes
        } else {
            total_bytes
        },
        file_count,
        paths_hash,
        modified_at,
        internal_paths,
        paths_truncated,
    }
}

pub fn dir_stats(dir_path: &Path) -> (u64, u64, u64, u64, String) {
    let r = scan_dir_once(dir_path, 0);
    (
        r.mtime_secs,
        r.total_bytes,
        r.file_count,
        r.paths_hash,
        r.modified_at,
    )
}

fn read_file_lossy_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn file_mtime_and_size(path: &Path) -> (u64, u64, String) {
    match fs::metadata(path) {
        Ok(meta) => {
            let mtime_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let modified_at = meta
                .modified()
                .ok()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            (mtime_secs, meta.len(), modified_at)
        }
        Err(_) => (0, 0, String::new()),
    }
}

fn resolve_display_name(
    manifest_name: Option<String>,
    package_id: &str,
    workshop_id: Option<&str>,
    description: &str,
    fallback_stem: &str,
    known_titles: &HashMap<String, String>,
) -> String {
    if let Some(n) = manifest_name.filter(|s| !s.trim().is_empty()) {
        return n;
    }
    if let Some(known) = known_titles.get(package_id) {
        if !known.trim().is_empty() {
            return known.clone();
        }
    }
    if let Some(ws_id) = workshop_id {
        if let Some(first_line) = description.lines().map(|l| l.trim()).find(|l| {
            !l.is_empty() && l.len() <= 64 && !l.starts_with('[') && !l.starts_with("http")
        }) {
            return first_line.to_string();
        }
        return format!("Workshop Mod #{ws_id}");
    }
    fallback_stem.to_string()
}

fn read_zip_mod(
    file_path: &Path,
    package_id: String,
    source: ModSource,
    workshop_id: Option<String>,
    known_titles: &HashMap<String, String>,
) -> CachedMod {
    let (mtime_secs, size_bytes, modified_at) = file_mtime_and_size(file_path);

    let mut magic = [0u8; 4];
    if let Ok(mut f) = File::open(file_path) {
        let _ = f.read(&mut magic);
    }

    let mut archive_type = ArchiveType::Zip;
    let mut manifest_text = String::new();
    let mut description_text = String::new();
    let mut icon_rel_path: Option<String> = None;
    let mut internal_paths = Vec::new();
    let mut paths_truncated = false;
    let mut parsed = crate::ets2::sii_parser::ParsedManifestSii::default();

    if &magic == b"SCS#" {
        archive_type = ArchiveType::Hashfs;
        if let Ok(mut arc) = HashFsArchive::open(file_path) {
            internal_paths = arc.list_all_paths(MAX_INTERNAL_PATHS);
            paths_truncated = internal_paths.len() >= MAX_INTERNAL_PATHS;
            let manifest_path = internal_paths
                .iter()
                .find(|p| p.eq_ignore_ascii_case("manifest.sii"))
                .cloned()
                .unwrap_or_else(|| "manifest.sii".to_string());
            if let Some(mf_bytes) = arc.read_entry(&manifest_path, 512 * 1024) {
                manifest_text = String::from_utf8_lossy(&mf_bytes).into_owned();
            }
            if !manifest_text.is_empty() {
                parsed = parse_manifest_sii(&manifest_text);
            }
            if let Some(ref desc_file) = parsed.description_file {
                let clean = desc_file.replace('\\', "/");
                let clean = clean.trim_start_matches('/');
                if !clean.contains("..") {
                    let target = internal_paths
                        .iter()
                        .find(|p| p.eq_ignore_ascii_case(clean))
                        .map(String::as_str)
                        .unwrap_or(clean);
                    if let Some(bytes) = arc.read_entry(target, 64 * 1024) {
                        description_text = String::from_utf8_lossy(&bytes).into_owned();
                    }
                }
            }
            if let Some(ref icon_file) = parsed.icon {
                let clean = icon_file.replace('\\', "/");
                let clean = clean.trim_start_matches('/');
                if !clean.contains("..") {
                    icon_rel_path = internal_paths
                        .iter()
                        .find(|p| p.eq_ignore_ascii_case(clean))
                        .cloned();
                }
            }
        }
    } else if magic[0] == 0x50 && magic[1] == 0x4B {
        archive_type = ArchiveType::Zip;
        if let Ok(file) = File::open(file_path) {
            if let Ok(mut archive) = ZipArchive::new(file) {
                let mut manifest_idx: Option<usize> = None;
                let mut path_to_idx: HashMap<String, usize> = HashMap::new();
                for i in 0..archive.len() {
                    if let Ok(entry) = archive.by_index_raw(i) {
                        let Ok(raw_name) = entry.name() else {
                            continue;
                        };
                        let name = raw_name.replace('\\', "/");
                        if !name.ends_with('/') {
                            if name.eq_ignore_ascii_case("manifest.sii") {
                                manifest_idx = Some(i);
                            }
                            path_to_idx.entry(name.to_lowercase()).or_insert(i);
                            if internal_paths.len() < MAX_INTERNAL_PATHS {
                                internal_paths.push(name);
                            } else {
                                paths_truncated = true;
                            }
                        }
                    }
                }
                if let Some(idx) = manifest_idx {
                    if let Ok(mf) = archive.by_index(idx) {
                        let mut buf = Vec::new();
                        if mf.take(512 * 1024).read_to_end(&mut buf).is_ok() {
                            manifest_text = String::from_utf8_lossy(&buf).into_owned();
                        }
                    }
                }
                if !manifest_text.is_empty() {
                    parsed = parse_manifest_sii(&manifest_text);
                }
                if let Some(ref desc_file) = parsed.description_file {
                    let clean = desc_file.replace('\\', "/");
                    let clean = clean.trim_start_matches('/');
                    if !clean.contains("..") {
                        if let Some(&d_idx) = path_to_idx.get(&clean.to_lowercase()) {
                            if let Ok(df) = archive.by_index(d_idx) {
                                let mut buf = Vec::new();
                                if df.take(64 * 1024).read_to_end(&mut buf).is_ok() {
                                    description_text = String::from_utf8_lossy(&buf).into_owned();
                                }
                            }
                        }
                    }
                }
                if let Some(ref icon_file) = parsed.icon {
                    let clean = icon_file.replace('\\', "/");
                    let clean = clean.trim_start_matches('/');
                    if !clean.contains("..") && path_to_idx.contains_key(&clean.to_lowercase()) {
                        icon_rel_path = Some(clean.to_string());
                    }
                }
            }
        }
    }

    let fallback_name = file_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| package_id.clone());
    let display_name = resolve_display_name(
        parsed.display_name,
        &package_id,
        workshop_id.as_deref(),
        &description_text,
        &fallback_name,
        known_titles,
    );

    let info = ModInfo {
        package_id,
        display_name,
        author: parsed.author.unwrap_or_else(|| "Unknown".into()),
        version: parsed.package_version.unwrap_or_default(),
        categories: parsed.categories,
        compatible_versions: parsed.compatible_versions,
        description: description_text,
        source,
        workshop_url: workshop_id
            .as_ref()
            .map(|id| format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")),
        workshop_id,
        file_path: file_path.to_string_lossy().into_owned(),
        has_icon: icon_rel_path.is_some(),
        archive_type,
        size_bytes,
        modified_at,
        local_mtime_secs: mtime_secs,
        mp_optional: parsed.mp_optional,
        workshop_updated_at: None,
        content_fingerprint: compute_file_fingerprint(file_path),
        dlc_dependencies: parsed.dlc_dependencies,
    };

    CachedMod {
        mtime_secs,
        size_bytes,
        file_count: 1,
        paths_hash: 0,
        info,
        icon_rel_path,
        internal_paths,
        paths_truncated,
    }
}

fn read_directory_mod(
    dir_path: &Path,
    package_id: String,
    source: ModSource,
    workshop_id: Option<String>,
    known_titles: &HashMap<String, String>,
    precomputed: DirScanResult,
) -> CachedMod {
    let DirScanResult {
        mtime_secs,
        total_bytes: size_bytes,
        file_count,
        paths_hash,
        modified_at,
        internal_paths,
        paths_truncated,
    } = precomputed;
    let manifest_path = dir_path.join("manifest.sii");
    let manifest_text = read_file_lossy_capped(&manifest_path, 512 * 1024).unwrap_or_default();
    let parsed = if manifest_text.is_empty() {
        Default::default()
    } else {
        parse_manifest_sii(&manifest_text)
    };

    let mut description_text = String::new();
    if let Some(ref desc_file) = parsed.description_file {
        if let Some(desc_path) = safe_resolve_under(dir_path, desc_file) {
            if let Some(txt) = read_file_lossy_capped(&desc_path, 64 * 1024) {
                description_text = txt;
            }
        }
    }

    let mut icon_rel_path = None;
    if let Some(ref icon_file) = parsed.icon {
        if let Some(icon_path) = safe_resolve_under(dir_path, icon_file) {
            if icon_path.is_file() {
                icon_rel_path = Some(icon_file.clone());
            }
        }
    }

    let fallback_name = dir_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| package_id.clone());
    let display_name = resolve_display_name(
        parsed.display_name,
        &package_id,
        workshop_id.as_deref(),
        &description_text,
        &fallback_name,
        known_titles,
    );

    let content_fingerprint = Some(compute_dir_fingerprint(&internal_paths, size_bytes));
    let info = ModInfo {
        package_id,
        display_name,
        author: parsed.author.unwrap_or_else(|| "Unknown".into()),
        version: parsed.package_version.unwrap_or_default(),
        categories: parsed.categories,
        compatible_versions: parsed.compatible_versions,
        description: description_text,
        source,
        workshop_url: workshop_id
            .as_ref()
            .map(|id| format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")),
        workshop_id,
        file_path: dir_path.to_string_lossy().into_owned(),
        has_icon: icon_rel_path.is_some(),
        archive_type: ArchiveType::Directory,
        size_bytes,
        modified_at,
        local_mtime_secs: mtime_secs,
        mp_optional: parsed.mp_optional,
        workshop_updated_at: None,
        content_fingerprint,
        dlc_dependencies: parsed.dlc_dependencies,
    };

    CachedMod {
        mtime_secs,
        size_bytes,
        file_count,
        paths_hash,
        info,
        icon_rel_path,
        internal_paths,
        paths_truncated,
    }
}

fn mod_entry_precedence(info: &ModInfo) -> u8 {
    let lower = info.file_path.to_lowercase();
    if lower.ends_with(".scs") {
        3
    } else if lower.ends_with(".zip") {
        2
    } else {
        1
    }
}

fn insert_dedup_mod(
    by_pkg: &mut HashMap<String, (ModInfo, Vec<String>)>,
    warnings: &mut Vec<String>,
    info: ModInfo,
    internal_paths: Vec<String>,
) {
    let pkg = info.package_id.clone();
    if let Some((existing, _)) = by_pkg.get(&pkg) {
        let new_prec = mod_entry_precedence(&info);
        let old_prec = mod_entry_precedence(existing);
        if new_prec > old_prec {
            warnings.push(format!(
                "Duplicate mod package_id '{pkg}': preferring '{}' over '{}'.",
                info.file_path, existing.file_path
            ));
            by_pkg.insert(pkg, (info, internal_paths));
        } else {
            warnings.push(format!(
                "Duplicate mod package_id '{pkg}': keeping '{}' and ignoring '{}'.",
                existing.file_path, info.file_path
            ));
        }
    } else {
        by_pkg.insert(pkg, (info, internal_paths));
    }
}

pub fn scan_all_mods(
    paths: &DiscoveredPaths,
    known_titles: &HashMap<String, String>,
    cache: &mut HashMap<String, CachedMod>,
) -> (Vec<ModInfo>, HashMap<String, Vec<String>>, Vec<String>) {
    let mut by_pkg: HashMap<String, (ModInfo, Vec<String>)> = HashMap::new();
    let mut warnings = Vec::new();

    if let Some(ref local_dir) = paths.local_mod_dir {
        if let Ok(entries) = fs::read_dir(local_dir) {
            let mut sorted_paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            sorted_paths.sort();
            for full_path in sorted_paths {
                let key = full_path.to_string_lossy().into_owned();
                if full_path.is_dir() {
                    let pkg_id = full_path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let scan = scan_dir_once(&full_path, MAX_INTERNAL_PATHS);
                    let cached = match cache.get(&key) {
                        Some(c)
                            if c.mtime_secs == scan.mtime_secs
                                && c.size_bytes == scan.total_bytes
                                && c.file_count == scan.file_count
                                && c.paths_hash == scan.paths_hash =>
                        {
                            c.clone()
                        }
                        _ => {
                            let c = read_directory_mod(
                                &full_path,
                                pkg_id.clone(),
                                ModSource::Local,
                                None,
                                known_titles,
                                scan,
                            );
                            cache.insert(key, c.clone());
                            c
                        }
                    };
                    insert_dedup_mod(
                        &mut by_pkg,
                        &mut warnings,
                        cached.info,
                        cached.internal_paths,
                    );
                } else if full_path.is_file() {
                    let ext = full_path
                        .extension()
                        .map(|e| e.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if ext == "scs" || ext == "zip" {
                        let pkg_id = full_path
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let (mtime_secs, size_bytes, _) = file_mtime_and_size(&full_path);
                        let cached = match cache.get(&key) {
                            Some(c) if c.mtime_secs == mtime_secs && c.size_bytes == size_bytes => {
                                c.clone()
                            }
                            _ => {
                                let c = read_zip_mod(
                                    &full_path,
                                    pkg_id.clone(),
                                    ModSource::Local,
                                    None,
                                    known_titles,
                                );
                                cache.insert(key, c.clone());
                                c
                            }
                        };
                        insert_dedup_mod(
                            &mut by_pkg,
                            &mut warnings,
                            cached.info,
                            cached.internal_paths,
                        );
                    }
                }
            }
        }
    }

    if let Some(ref ws_root) = paths.steam_workshop_dir {
        if let Ok(entries) = fs::read_dir(ws_root) {
            for ent in entries.flatten() {
                let workshop_id = ent.file_name().to_string_lossy().into_owned();
                if workshop_id.is_empty() || !workshop_id.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let ws_dir = ent.path();
                if !ws_dir.is_dir() {
                    continue;
                }
                let Some(package_id) = workshop_id_to_package_id(&workshop_id) else {
                    continue;
                };

                let mut target_path: Option<PathBuf> = None;
                let versions_path = ws_dir.join("versions.sii");
                if versions_path.is_file() {
                    if let Some(txt) = read_file_lossy_capped(&versions_path, 512 * 1024) {
                        let entries = parse_versions_sii(&txt);
                        if let Some(chosen) =
                            select_workshop_version_entry(&entries, paths.ets2_version.as_deref())
                        {
                            if let Some(dir_cand) =
                                safe_resolve_under(&ws_dir, &chosen.package_name)
                            {
                                if dir_cand.is_dir() {
                                    target_path = Some(dir_cand);
                                }
                            }
                            if target_path.is_none() {
                                if let Some(zip_cand) = safe_resolve_under(
                                    &ws_dir,
                                    &format!("{}.zip", chosen.package_name),
                                ) {
                                    if zip_cand.is_file() {
                                        target_path = Some(zip_cand);
                                    }
                                }
                            }
                        }
                    }
                }

                if target_path.is_none() {
                    if ws_dir.join("manifest.sii").is_file() {
                        target_path = Some(ws_dir.clone());
                    } else if let Ok(children) = fs::read_dir(&ws_dir) {
                        let mut archive_cand: Option<PathBuf> = None;
                        let mut dir_manifest_cand: Option<PathBuf> = None;
                        for child in children.flatten() {
                            let name = child.file_name().to_string_lossy().to_lowercase();
                            if name == "versions.sii" {
                                continue;
                            }
                            let cp = child.path();
                            if cp.is_file() && (name.ends_with(".scs") || name.ends_with(".zip")) {
                                if archive_cand.is_none() {
                                    archive_cand = Some(cp);
                                }
                            } else if cp.is_dir()
                                && cp.join("manifest.sii").is_file()
                                && dir_manifest_cand.is_none()
                            {
                                dir_manifest_cand = Some(cp);
                            }
                        }
                        target_path = archive_cand.or(dir_manifest_cand);
                    }
                }

                let Some(target) = target_path else {
                    continue;
                };
                if !target.exists() {
                    continue;
                }

                let key = target.to_string_lossy().into_owned();
                let cached = if target.is_dir() {
                    let scan = scan_dir_once(&target, MAX_INTERNAL_PATHS);
                    match cache.get(&key) {
                        Some(c)
                            if c.mtime_secs == scan.mtime_secs
                                && c.size_bytes == scan.total_bytes
                                && c.file_count == scan.file_count
                                && c.paths_hash == scan.paths_hash =>
                        {
                            c.clone()
                        }
                        _ => {
                            let c = read_directory_mod(
                                &target,
                                package_id.clone(),
                                ModSource::Workshop,
                                Some(workshop_id.clone()),
                                known_titles,
                                scan,
                            );
                            cache.insert(key, c.clone());
                            c
                        }
                    }
                } else {
                    let (mtime_secs, size_bytes, _) = file_mtime_and_size(&target);
                    match cache.get(&key) {
                        Some(c) if c.mtime_secs == mtime_secs && c.size_bytes == size_bytes => {
                            c.clone()
                        }
                        _ => {
                            let c = read_zip_mod(
                                &target,
                                package_id.clone(),
                                ModSource::Workshop,
                                Some(workshop_id.clone()),
                                known_titles,
                            );
                            cache.insert(key, c.clone());
                            c
                        }
                    }
                };
                insert_dedup_mod(
                    &mut by_pkg,
                    &mut warnings,
                    cached.info,
                    cached.internal_paths,
                );
            }
        }
    }

    let mut mods = Vec::with_capacity(by_pkg.len());
    let mut internal_paths_by_pkg = HashMap::with_capacity(by_pkg.len());
    for (pkg_id, (info, paths)) in by_pkg {
        internal_paths_by_pkg.insert(pkg_id, paths);
        mods.push(info);
    }

    mods.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    (mods, internal_paths_by_pkg, warnings)
}

pub fn get_mod_icon_bytes(mod_info: &ModInfo, icon_rel_path: &str) -> Option<Vec<u8>> {
    let bytes = match mod_info.archive_type {
        ArchiveType::Directory => {
            let abs = safe_resolve_under(Path::new(&mod_info.file_path), icon_rel_path)?;
            fs::read(abs).ok()?
        }
        ArchiveType::Zip => {
            let file = File::open(&mod_info.file_path).ok()?;
            let mut archive = ZipArchive::new(file).ok()?;
            let target = icon_rel_path.replace('\\', "/");
            let mut found_bytes = None;
            for i in 0..archive.len() {
                let matched = archive
                    .by_index_raw(i)
                    .ok()
                    .and_then(|e| e.name().ok().map(|n| n.replace('\\', "/")))
                    .map(|n| n.eq_ignore_ascii_case(&target))
                    .unwrap_or(false);
                if matched {
                    if let Ok(entry) = archive.by_index(i) {
                        let mut buf = Vec::new();
                        if entry.take(5 * 1024 * 1024).read_to_end(&mut buf).is_ok() {
                            found_bytes = Some(buf);
                        }
                    }
                    break;
                }
            }
            found_bytes?
        }
        ArchiveType::Hashfs => {
            let mut arc = HashFsArchive::open(Path::new(&mod_info.file_path)).ok()?;
            arc.read_entry(icon_rel_path, 5 * 1024 * 1024)?
        }
    };

    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workshop_root_manifest_fallback_and_ignores_readme_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("ws");
        let item_dir = ws_root.join("1234567890");
        fs::create_dir_all(&item_dir).unwrap();
        fs::write(item_dir.join("preview.jpg"), b"fakejpg").unwrap();
        fs::write(item_dir.join("readme.txt"), b"hello").unwrap();
        fs::write(
            item_dir.join("manifest.sii"),
            "SiiNunit {\n mod_package : .p {\n display_name: \"Unpacked Root Mod\"\n dlc_dependencies[]: \"dlc_east\"\n }\n}\n",
        )
        .unwrap();

        let paths = DiscoveredPaths {
            active_game: crate::types::GameId::Ets2,
            ets2_docs_dir: None,
            local_mod_dir: None,
            steam_workshop_dir: Some(ws_root),
            steam_userdata_dir: None,
            ets2_version: Some("1.58".into()),
        };
        let mut cache = HashMap::new();
        let (mods, internal_paths, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].display_name, "Unpacked Root Mod");
        assert_eq!(mods[0].dlc_dependencies, vec!["dlc_east".to_string()]);
        assert_eq!(mods[0].archive_type, ArchiveType::Directory);
        let ip = internal_paths.get(&mods[0].package_id).unwrap();
        assert!(ip.iter().any(|p| p == "manifest.sii"));
    }
}
