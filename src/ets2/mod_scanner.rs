use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use zip::ZipArchive;

use crate::ets2::discovery::DiscoveredPaths;
use crate::ets2::hashfs::{compute_dir_fingerprint, compute_file_fingerprint, HashFsArchive};
use crate::ets2::sii_parser::{
    parse_manifest_sii, parse_versions_sii, select_workshop_version_entry,
};
use crate::types::{ArchiveType, ModInfo, ModSource};

#[derive(Debug, Clone)]
pub struct CachedMod {
    pub mtime_secs: u64,
    pub size_bytes: u64,
    pub info: ModInfo,
    pub icon_rel_path: Option<String>,
    pub internal_paths: Vec<String>,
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

fn walk_dir_relative(root_dir: &Path, max_files: usize) -> Vec<String> {
    let mut results = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        if results.len() >= max_files {
            break;
        }
        let abs = if rel.is_empty() {
            root_dir.to_path_buf()
        } else {
            root_dir.join(&rel)
        };
        let Ok(entries) = fs::read_dir(&abs) else {
            continue;
        };
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if let Ok(ft) = ent.file_type() {
                if ft.is_dir() {
                    stack.push(child_rel);
                } else if ft.is_file() {
                    results.push(child_rel);
                    if results.len() >= max_files {
                        break;
                    }
                }
            }
        }
    }
    results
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

    if &magic == b"SCS#" {
        archive_type = ArchiveType::Hashfs;
        if let Ok(mut arc) = HashFsArchive::open(file_path) {
            internal_paths = arc.list_all_paths(5000);
            let manifest_path = internal_paths
                .iter()
                .find(|p| p.eq_ignore_ascii_case("manifest.sii"))
                .cloned()
                .unwrap_or_else(|| "manifest.sii".to_string());
            if let Some(mf_bytes) = arc.read_entry(&manifest_path, 512 * 1024) {
                manifest_text = String::from_utf8_lossy(&mf_bytes).into_owned();
            }
        }
    } else if magic[0] == 0x50 && magic[1] == 0x4B {
        archive_type = ArchiveType::Zip;
        if let Ok(file) = File::open(file_path) {
            if let Ok(mut archive) = ZipArchive::new(file) {
                let mut manifest_idx: Option<usize> = None;
                for i in 0..archive.len() {
                    if let Ok(entry) = archive.by_index_raw(i) {
                        let name = entry.name().replace('\\', "/");
                        if !name.ends_with('/') {
                            if name.eq_ignore_ascii_case("manifest.sii") {
                                manifest_idx = Some(i);
                            }
                            if internal_paths.len() < 5000 {
                                internal_paths.push(name);
                            }
                        }
                    }
                }
                if let Some(idx) = manifest_idx {
                    if let Ok(mf) = archive.by_index(idx) {
                        let _ = mf.take(512 * 1024).read_to_string(&mut manifest_text);
                    }
                }
            }
        }
    }

    let parsed = if manifest_text.is_empty() {
        Default::default()
    } else {
        parse_manifest_sii(&manifest_text)
    };

    if archive_type == ArchiveType::Zip {
        if let Some(ref desc_file) = parsed.description_file {
            let clean = desc_file.replace('\\', "/");
            let clean = clean.trim_start_matches('/');
            if !clean.contains("..") {
                if let Ok(file) = File::open(file_path) {
                    if let Ok(mut archive) = ZipArchive::new(file) {
                        for i in 0..archive.len() {
                            let matched = archive
                                .by_index_raw(i)
                                .ok()
                                .map(|e| e.name().replace('\\', "/").eq_ignore_ascii_case(clean))
                                .unwrap_or(false);
                            if matched {
                                if let Ok(df) = archive.by_index(i) {
                                    let _ =
                                        df.take(64 * 1024).read_to_string(&mut description_text);
                                }
                                break;
                            }
                        }
                    }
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
    } else if archive_type == ArchiveType::Hashfs {
        if let Ok(mut arc) = HashFsArchive::open(file_path) {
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
    };

    CachedMod {
        mtime_secs,
        size_bytes,
        info,
        icon_rel_path,
        internal_paths,
    }
}

fn read_directory_mod(
    dir_path: &Path,
    package_id: String,
    source: ModSource,
    workshop_id: Option<String>,
    known_titles: &HashMap<String, String>,
) -> CachedMod {
    let (mtime_secs, size_bytes, modified_at) = file_mtime_and_size(dir_path);
    let manifest_path = dir_path.join("manifest.sii");
    let manifest_text = fs::read_to_string(&manifest_path).unwrap_or_default();
    let parsed = if manifest_text.is_empty() {
        Default::default()
    } else {
        parse_manifest_sii(&manifest_text)
    };

    let mut description_text = String::new();
    if let Some(ref desc_file) = parsed.description_file {
        if let Some(desc_path) = safe_resolve_under(dir_path, desc_file) {
            if let Ok(txt) = fs::read_to_string(&desc_path) {
                description_text = txt.chars().take(65536).collect();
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

    let internal_paths = walk_dir_relative(dir_path, 5000);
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
    };

    CachedMod {
        mtime_secs,
        size_bytes,
        info,
        icon_rel_path,
        internal_paths,
    }
}

pub fn scan_all_mods(
    paths: &DiscoveredPaths,
    known_titles: &HashMap<String, String>,
    cache: &mut HashMap<String, CachedMod>,
) -> (Vec<ModInfo>, HashMap<String, Vec<String>>) {
    let mut mods = Vec::new();
    let mut internal_paths_by_pkg = HashMap::new();

    if let Some(ref local_dir) = paths.local_mod_dir {
        if let Ok(entries) = fs::read_dir(local_dir) {
            for ent in entries.flatten() {
                let full_path = ent.path();
                let key = full_path.to_string_lossy().into_owned();
                if full_path.is_dir() {
                    let pkg_id = ent.file_name().to_string_lossy().into_owned();
                    let cached = read_directory_mod(
                        &full_path,
                        pkg_id.clone(),
                        ModSource::Local,
                        None,
                        known_titles,
                    );
                    internal_paths_by_pkg.insert(pkg_id, cached.internal_paths.clone());
                    mods.push(cached.info.clone());
                    cache.insert(key, cached);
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
                        internal_paths_by_pkg.insert(pkg_id, cached.internal_paths.clone());
                        mods.push(cached.info);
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
                    if let Ok(txt) = fs::read_to_string(&versions_path) {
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
                    if let Ok(children) = fs::read_dir(&ws_dir) {
                        for child in children.flatten() {
                            if child.file_name().to_string_lossy() != "versions.sii" {
                                target_path = Some(child.path());
                                break;
                            }
                        }
                    }
                }

                let Some(target) = target_path else {
                    continue;
                };
                if !target.exists() {
                    continue;
                }

                let key = target.to_string_lossy().into_owned();
                let (mtime_secs, size_bytes, _) = file_mtime_and_size(&target);
                let cached = match cache.get(&key) {
                    Some(c) if c.mtime_secs == mtime_secs && c.size_bytes == size_bytes => {
                        c.clone()
                    }
                    _ => {
                        let c = if target.is_dir() {
                            read_directory_mod(
                                &target,
                                package_id.clone(),
                                ModSource::Workshop,
                                Some(workshop_id.clone()),
                                known_titles,
                            )
                        } else {
                            read_zip_mod(
                                &target,
                                package_id.clone(),
                                ModSource::Workshop,
                                Some(workshop_id.clone()),
                                known_titles,
                            )
                        };
                        cache.insert(key, c.clone());
                        c
                    }
                };
                internal_paths_by_pkg.insert(package_id, cached.internal_paths.clone());
                mods.push(cached.info);
            }
        }
    }

    mods.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    (mods, internal_paths_by_pkg)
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
                    .map(|e| e.name().replace('\\', "/").eq_ignore_ascii_case(&target))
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
