use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use uuid::Uuid;
use zip::ZipArchive;

use crate::ets2::discovery::hidden_command;
use crate::types::ModInfo;

const MAX_EXTRACT_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadKind {
    ScsMod,
    ZipMod,
    ZipWithScs(Vec<String>),
    ArchiveWithScs(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct DownloadCandidate {
    pub file_name: String,
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub kind: DownloadKind,
    pub existing_package_ids: Vec<String>,
}

pub fn scan_downloads_dir(
    dir: &Path,
    existing_mods: &HashMap<String, ModInfo>,
) -> Vec<DownloadCandidate> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut files: Vec<(u64, PathBuf, String, u64)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let lower = name.to_lowercase();
        if !lower.ends_with(".scs")
            && !lower.ends_with(".zip")
            && !lower.ends_with(".7z")
            && !lower.ends_with(".rar")
        {
            continue;
        }
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        files.push((mtime, path, name, meta.len()));
    }

    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.truncate(50);

    let mut candidates = Vec::new();
    for (_, path, file_name, size_bytes) in files {
        let lower = file_name.to_lowercase();
        if lower.ends_with(".scs") {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let existing = if existing_mods.contains_key(&stem) {
                vec![stem]
            } else {
                Vec::new()
            };
            candidates.push(DownloadCandidate {
                file_name,
                file_path: path,
                size_bytes,
                kind: DownloadKind::ScsMod,
                existing_package_ids: existing,
            });
        } else if lower.ends_with(".zip") {
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let Ok(mut archive) = ZipArchive::new(file) else {
                continue;
            };
            let mut has_manifest = false;
            let mut inner_scs = Vec::new();
            for i in 0..archive.len() {
                if let Ok(entry) = archive.by_index_raw(i) {
                    let ename = entry.name().replace('\\', "/");
                    if ename.contains("..") || ename.ends_with('/') {
                        continue;
                    }
                    if ename.eq_ignore_ascii_case("manifest.sii") {
                        has_manifest = true;
                        break;
                    }
                    if ename.to_lowercase().ends_with(".scs") {
                        inner_scs.push(ename);
                    }
                }
            }
            if has_manifest {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let existing = if existing_mods.contains_key(&stem) {
                    vec![stem]
                } else {
                    Vec::new()
                };
                candidates.push(DownloadCandidate {
                    file_name,
                    file_path: path,
                    size_bytes,
                    kind: DownloadKind::ZipMod,
                    existing_package_ids: existing,
                });
            } else if !inner_scs.is_empty() {
                let existing = inner_scs
                    .iter()
                    .filter_map(|p| {
                        Path::new(p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                    })
                    .filter(|stem| existing_mods.contains_key(stem))
                    .collect();
                candidates.push(DownloadCandidate {
                    file_name,
                    file_path: path,
                    size_bytes,
                    kind: DownloadKind::ZipWithScs(inner_scs),
                    existing_package_ids: existing,
                });
            }
        } else if lower.ends_with(".7z") || lower.ends_with(".rar") {
            if let Ok(out) = hidden_command("tar").arg("-tf").arg(&path).output() {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let mut inner_scs = Vec::new();
                    for line in stdout.lines() {
                        let ename = line.trim().replace('\\', "/");
                        if ename.is_empty()
                            || ename.contains("..")
                            || ename.contains(':')
                            || ename.starts_with('/')
                            || ename.ends_with('/')
                        {
                            continue;
                        }
                        if ename.to_lowercase().ends_with(".scs") {
                            inner_scs.push(ename);
                        }
                    }
                    if !inner_scs.is_empty() {
                        let existing = inner_scs
                            .iter()
                            .filter_map(|p| {
                                Path::new(p)
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                            })
                            .filter(|stem| existing_mods.contains_key(stem))
                            .collect();
                        candidates.push(DownloadCandidate {
                            file_name,
                            file_path: path,
                            size_bytes,
                            kind: DownloadKind::ArchiveWithScs(inner_scs),
                            existing_package_ids: existing,
                        });
                    }
                }
            }
        }
    }

    candidates
}

pub fn install_download_candidate(
    cand: &DownloadCandidate,
    local_mod_dir: &Path,
) -> Result<Vec<String>, String> {
    fs::create_dir_all(local_mod_dir).map_err(|e| e.to_string())?;
    let mut installed_stems = Vec::new();

    match &cand.kind {
        DownloadKind::ScsMod | DownloadKind::ZipMod => {
            let dest = local_mod_dir.join(&cand.file_name);
            let tmp = local_mod_dir.join(format!("{}.{}.tmp", cand.file_name, Uuid::new_v4()));
            fs::copy(&cand.file_path, &tmp).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
            if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                installed_stems.push(stem.to_string());
            }
        }
        DownloadKind::ZipWithScs(entries) => {
            let file = File::open(&cand.file_path).map_err(|e| e.to_string())?;
            let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
            for entry_path in entries {
                let Some(base_name) = Path::new(entry_path).file_name().and_then(|s| s.to_str())
                else {
                    continue;
                };
                if base_name.is_empty()
                    || base_name.contains("..")
                    || base_name.contains(':')
                    || base_name.contains('\\')
                    || base_name.contains('/')
                {
                    continue;
                }
                let mut zf = archive.by_name(entry_path).map_err(|e| e.to_string())?;
                let dest = local_mod_dir.join(base_name);
                let tmp = local_mod_dir.join(format!("{base_name}.{}.tmp", Uuid::new_v4()));
                let copy_res = (|| -> Result<u64, String> {
                    let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
                    let mut limited = (&mut zf).take(MAX_EXTRACT_BYTES + 1);
                    io::copy(&mut limited, &mut out).map_err(|e| e.to_string())
                })();
                match copy_res {
                    Ok(n) if n <= MAX_EXTRACT_BYTES => {
                        if let Err(e) = fs::rename(&tmp, &dest) {
                            let _ = fs::remove_file(&tmp);
                            return Err(e.to_string());
                        }
                    }
                    Ok(_) => {
                        let _ = fs::remove_file(&tmp);
                        return Err(format!(
                            "Archive entry {base_name} exceeds 4 GiB extraction limit."
                        ));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        return Err(e);
                    }
                }
                if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                    installed_stems.push(stem.to_string());
                }
            }
        }
        DownloadKind::ArchiveWithScs(entries) => {
            let extract_dir = local_mod_dir.join(format!(".hp_extract_{}", Uuid::new_v4()));
            fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
            let out = hidden_command("tar")
                .arg("-xf")
                .arg(&cand.file_path)
                .arg("-C")
                .arg(&extract_dir)
                .arg("--")
                .args(entries)
                .output();

            let res = (|| -> Result<(), String> {
                let out = out.map_err(|e| format!("Failed to run tar.exe: {e}"))?;
                if !out.status.success() {
                    let err = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("Failed to extract archive: {}", err.trim()));
                }
                for entry_path in entries {
                    let Some(base_name) =
                        Path::new(entry_path).file_name().and_then(|s| s.to_str())
                    else {
                        continue;
                    };
                    if base_name.is_empty()
                        || base_name.contains("..")
                        || base_name.contains(':')
                        || base_name.contains('\\')
                        || base_name.contains('/')
                    {
                        continue;
                    }
                    let extracted = extract_dir.join(entry_path.replace('/', "\\"));
                    if !extracted.is_file() {
                        continue;
                    }
                    let size = fs::metadata(&extracted).map(|m| m.len()).unwrap_or(0);
                    if size > MAX_EXTRACT_BYTES {
                        return Err(format!(
                            "Archive entry {base_name} exceeds 4 GiB extraction limit."
                        ));
                    }
                    let dest = local_mod_dir.join(base_name);
                    let tmp = local_mod_dir.join(format!("{base_name}.{}.tmp", Uuid::new_v4()));
                    fs::copy(&extracted, &tmp).map_err(|e| e.to_string())?;
                    if let Err(e) = fs::rename(&tmp, &dest) {
                        let _ = fs::remove_file(&tmp);
                        return Err(e.to_string());
                    }
                    if let Some(stem) = dest.file_stem().and_then(|s| s.to_str()) {
                        installed_stems.push(stem.to_string());
                    }
                }
                Ok(())
            })();

            let _ = fs::remove_dir_all(&extract_dir);
            res?;
        }
    }

    Ok(installed_stems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn detects_scs_zipmod_zipwithscs_and_ignores_unrelated_zips() {
        let dl_dir = tempfile::tempdir().unwrap();
        let mod_dir = tempfile::tempdir().unwrap();

        // 1. Direct .scs
        fs::write(dl_dir.path().join("cool_truck.scs"), b"SCS#dummy").unwrap();

        // 2. ZipMod (manifest.sii at root)
        {
            let f = File::create(dl_dir.path().join("hud_mod.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SiiNunit {}").unwrap();
            zw.finish().unwrap();
        }

        // 3. ZipWithScs (wrapper archive)
        {
            let f = File::create(dl_dir.path().join("promods_bundle.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("nested/promods-def-v270.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"SCS#def").unwrap();
            zw.finish().unwrap();
        }

        // 4. Unrelated zip
        {
            let f = File::create(dl_dir.path().join("random_docs.zip")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("readme.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"hello").unwrap();
            zw.finish().unwrap();
        }

        let cands = scan_downloads_dir(dl_dir.path(), &HashMap::new());
        assert_eq!(cands.len(), 3);
        assert!(cands
            .iter()
            .any(|c| c.file_name == "cool_truck.scs" && c.kind == DownloadKind::ScsMod));
        assert!(cands
            .iter()
            .any(|c| c.file_name == "hud_mod.zip" && c.kind == DownloadKind::ZipMod));
        let bundle = cands
            .iter()
            .find(|c| c.file_name == "promods_bundle.zip")
            .unwrap();
        assert_eq!(
            bundle.kind,
            DownloadKind::ZipWithScs(vec!["nested/promods-def-v270.scs".into()])
        );

        let installed = install_download_candidate(bundle, mod_dir.path()).unwrap();
        assert_eq!(installed, vec!["promods-def-v270".to_string()]);
        assert!(mod_dir.path().join("promods-def-v270.scs").is_file());
    }
}
