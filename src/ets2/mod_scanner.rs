use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use flate2::read::DeflateDecoder;
use zip::ZipArchive;

use crate::ets2::discovery::DiscoveredPaths;
#[cfg(unix)]
use crate::ets2::hashfs::is_valid_unix_ctime;
use crate::ets2::hashfs::{
    cityhash64, compute_dir_fingerprint, compute_file_fingerprint, is_symlink_or_reparse_meta,
    probe_file_identity, DiskProbe, FileIdentity, HashFsArchive,
};
use crate::ets2::sii_crypto::decrypt_sii_bytes_with_limit;
use crate::ets2::sii_parser::{parse_manifest_sii, parse_versions_sii, select_workshop_version};
use crate::types::{ArchiveType, ModInfo, ModSource};

const MAX_INTERNAL_PATHS: usize = 50_000;
const MAX_PERMISSIVE_ZIP_EOCD_SCAN: u64 = 65_557;
const MAX_PERMISSIVE_ZIP_EOCD_CANDIDATES: usize = 16;
const MAX_PERMISSIVE_ZIP_CD_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PERMISSIVE_ZIP_ENTRIES: usize = 250_000;

#[derive(Debug, Clone)]
pub(crate) struct PermissiveZipEntry {
    pub name: String,
    pub compression_method: u16,
    pub comp_size: u64,
    pub uncomp_size: u64,
    pub local_header_offset: u64,
}

/// Permissive ZIP Central Directory reader for SCS/ETS2 "mod-locked" `.scs`/`.zip` archives
/// that intentionally spoof EOCD `disk_number`, `cd_size`, or CRC32 fields while keeping
/// valid `PK\x01\x02` central directory entries and `PK\x03\x04` local file headers.
pub(crate) fn parse_permissive_zip_central_dir(file: &mut File) -> Option<Vec<PermissiveZipEntry>> {
    let file_len = file.metadata().ok()?.len();
    if file_len < 22 {
        return None;
    }
    let tail_start = file_len.saturating_sub(MAX_PERMISSIVE_ZIP_EOCD_SCAN);
    let tail_len = (file_len - tail_start) as usize;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).ok()?;

    let mut pos = tail.len().checked_sub(22)?;
    let mut candidates_checked = 0usize;
    let mut total_cd_bytes_read = 0u64;
    loop {
        if &tail[pos..pos + 4] == b"PK\x05\x06" {
            candidates_checked += 1;
            if candidates_checked > MAX_PERMISSIVE_ZIP_EOCD_CANDIDATES {
                break;
            }
            let declared_cd_size = u32::from_le_bytes([
                tail[pos + 12],
                tail[pos + 13],
                tail[pos + 14],
                tail[pos + 15],
            ]) as u64;
            let cd_offset = u32::from_le_bytes([
                tail[pos + 16],
                tail[pos + 17],
                tail[pos + 18],
                tail[pos + 19],
            ]) as u64;
            let eocd_pos = tail_start + pos as u64;
            if cd_offset < eocd_pos {
                let avail_cd = eocd_pos - cd_offset;
                let cd_len_u64 = if declared_cd_size >= 46 && declared_cd_size <= avail_cd {
                    declared_cd_size
                } else {
                    avail_cd
                };
                if (46..=MAX_PERMISSIVE_ZIP_CD_BYTES).contains(&cd_len_u64)
                    && total_cd_bytes_read.saturating_add(cd_len_u64) <= MAX_PERMISSIVE_ZIP_CD_BYTES
                    && file.seek(SeekFrom::Start(cd_offset)).is_ok()
                {
                    // Probe the 4-byte Central Directory signature BEFORE allocating the CD buffer
                    // and enforce a cumulative 32 MiB budget across all EOCD candidates.
                    let mut cd_sig = [0u8; 4];
                    if file.read_exact(&mut cd_sig).is_ok()
                        && &cd_sig == b"PK\x01\x02"
                        && file.seek(SeekFrom::Start(cd_offset)).is_ok()
                    {
                        total_cd_bytes_read = total_cd_bytes_read.saturating_add(cd_len_u64);
                        let cd_len = cd_len_u64 as usize;
                        let mut cd = vec![0u8; cd_len];
                        if file.read_exact(&mut cd).is_ok() {
                            let mut entries = Vec::new();
                            let mut cursor = 0usize;
                            while cursor + 46 <= cd.len()
                                && &cd[cursor..cursor + 4] == b"PK\x01\x02"
                                && entries.len() < MAX_PERMISSIVE_ZIP_ENTRIES
                            {
                                let compression_method =
                                    u16::from_le_bytes([cd[cursor + 10], cd[cursor + 11]]);
                                let comp_size = u32::from_le_bytes([
                                    cd[cursor + 20],
                                    cd[cursor + 21],
                                    cd[cursor + 22],
                                    cd[cursor + 23],
                                ]) as u64;
                                let uncomp_size = u32::from_le_bytes([
                                    cd[cursor + 24],
                                    cd[cursor + 25],
                                    cd[cursor + 26],
                                    cd[cursor + 27],
                                ]) as u64;
                                let name_len =
                                    u16::from_le_bytes([cd[cursor + 28], cd[cursor + 29]]) as usize;
                                let extra_len =
                                    u16::from_le_bytes([cd[cursor + 30], cd[cursor + 31]]) as usize;
                                let comment_len =
                                    u16::from_le_bytes([cd[cursor + 32], cd[cursor + 33]]) as usize;
                                let local_header_offset = u32::from_le_bytes([
                                    cd[cursor + 42],
                                    cd[cursor + 43],
                                    cd[cursor + 44],
                                    cd[cursor + 45],
                                ]) as u64;
                                let Some(name_end) =
                                    cursor.checked_add(46).and_then(|v| v.checked_add(name_len))
                                else {
                                    break;
                                };
                                let Some(next) = name_end
                                    .checked_add(extra_len)
                                    .and_then(|v| v.checked_add(comment_len))
                                else {
                                    break;
                                };
                                if next > cd.len() {
                                    break;
                                }
                                let name = String::from_utf8_lossy(&cd[cursor + 46..name_end])
                                    .replace('\\', "/");
                                entries.push(PermissiveZipEntry {
                                    name,
                                    compression_method,
                                    comp_size,
                                    uncomp_size,
                                    local_header_offset,
                                });
                                cursor = next;
                            }
                            if !entries.is_empty() {
                                return Some(entries);
                            }
                        }
                    }
                }
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }
    None
}

/// Extracts up to `max_bytes` from a `PermissiveZipEntry`, supporting Stored (0) and
/// Deflate (8) without rejecting spoofed CRC32 / disk_number metadata.
pub(crate) fn read_permissive_zip_entry(
    file: &mut File,
    entry: &PermissiveZipEntry,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let file_len = file.metadata().ok()?.len();
    if entry.local_header_offset.checked_add(30)? > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(entry.local_header_offset)).ok()?;
    let mut lh = [0u8; 30];
    file.read_exact(&mut lh).ok()?;
    if &lh[0..4] != b"PK\x03\x04" {
        return None;
    }
    let lh_comp_size = u32::from_le_bytes([lh[18], lh[19], lh[20], lh[21]]) as u64;
    let lh_uncomp_size = u32::from_le_bytes([lh[22], lh[23], lh[24], lh[25]]) as u64;
    let lnlen = u16::from_le_bytes([lh[26], lh[27]]) as u64;
    let lelen = u16::from_le_bytes([lh[28], lh[29]]) as u64;
    let data_offset = entry
        .local_header_offset
        .checked_add(30)?
        .checked_add(lnlen)?
        .checked_add(lelen)?;
    if data_offset > file_len {
        return None;
    }
    let avail = file_len - data_offset;
    let effective_comp_size = if entry.comp_size > 0 && entry.comp_size <= avail {
        entry.comp_size
    } else if entry.compression_method == 0 {
        // Stored entries in SCS-locked archives may spoof CD comp_size=0; fall back to
        // uncomp_size or local-header size fields before treating the entry as empty.
        [entry.uncomp_size, lh_comp_size, lh_uncomp_size]
            .into_iter()
            .find(|&sz| sz > 0 && sz <= avail)
            .unwrap_or(0)
    } else if entry.comp_size == 0 {
        if lh_comp_size > 0 && lh_comp_size <= avail {
            lh_comp_size
        } else {
            avail.min((max_bytes as u64).saturating_add(1024 * 1024))
        }
    } else {
        return None;
    };
    file.seek(SeekFrom::Start(data_offset)).ok()?;

    let mut out = Vec::new();
    match entry.compression_method {
        0 => {
            let cap = effective_comp_size.min(max_bytes as u64);
            file.take(cap).read_to_end(&mut out).ok()?;
            Some(out)
        }
        8 => {
            let bounded_comp = file.take(effective_comp_size);
            let dec = DeflateDecoder::new(bounded_comp);
            dec.take(max_bytes as u64).read_to_end(&mut out).ok()?;
            Some(out)
        }
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct CachedMod {
    pub identity: FileIdentity,
    pub info: ModInfo,
    pub icon_rel_path: Option<String>,
    pub locked_zip_icon_entry: Option<PermissiveZipEntry>,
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
    pub identity: FileIdentity,
    pub modified_at: String,
    pub internal_paths: Vec<String>,
    pub paths_truncated: bool,
    #[allow(dead_code)]
    pub read_error: Option<String>,
}

fn meta_platform_identity_words(meta: &fs::Metadata) -> (u64, u64, i64, i64, u64) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (
            meta.file_attributes() as u64,
            0,
            meta.last_write_time() as i64,
            meta.creation_time() as i64,
            meta.last_write_time(),
        )
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec(), 0)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = meta;
        (0, 0, 0, 0, 0)
    }
}

struct DirFileRecord {
    rel: String,
    size: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    w0: u64,
    w1: u64,
    w2: i64,
    w3: i64,
    w4: u64,
}

pub fn scan_dir_once(dir_path: &Path, max_files: usize) -> DirScanResult {
    let mut max_mtime: (u64, u32) = (0, 0);
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;
    let mut latest_time = None;
    let mut all_mtimes_ok = true;
    let mut read_error: Option<String> = None;
    let mut file_records: Vec<DirFileRecord> = Vec::new();
    let mut internal_paths: Vec<String> = Vec::new();
    let mut paths_truncated = false;
    let mut stack = vec![String::new()];

    let root_meta = match fs::metadata(dir_path) {
        Ok(m) => Some(m),
        Err(e) => {
            read_error = Some(e.to_string());
            None
        }
    };

    while let Some(rel) = stack.pop() {
        let cur = if rel.is_empty() {
            dir_path.to_path_buf()
        } else {
            dir_path.join(&rel)
        };
        let entries = match fs::read_dir(&cur) {
            Ok(rd) => rd,
            Err(e) => {
                if read_error.is_none() {
                    read_error = Some(e.to_string());
                }
                continue;
            }
        };
        for ent_res in entries {
            let ent = match ent_res {
                Ok(e) => e,
                Err(e) => {
                    if read_error.is_none() {
                        read_error = Some(e.to_string());
                    }
                    continue;
                }
            };
            let ft = match ent.file_type() {
                Ok(ft) => ft,
                Err(e) => {
                    if read_error.is_none() {
                        read_error = Some(e.to_string());
                    }
                    continue;
                }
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
                match fs::metadata(&path) {
                    Ok(meta) => {
                        let sz = meta.len();
                        total_bytes = total_bytes.saturating_add(sz);
                        let (secs, nanos, ok) = meta
                            .modified()
                            .ok()
                            .and_then(|t| {
                                t.duration_since(UNIX_EPOCH)
                                    .ok()
                                    .map(|d| (d.as_secs(), d.subsec_nanos(), t))
                            })
                            .map(|(s, ns, t)| {
                                if (s, ns) > max_mtime {
                                    max_mtime = (s, ns);
                                    latest_time = Some(t);
                                }
                                (s, ns, true)
                            })
                            .unwrap_or((0, 0, false));
                        if !ok {
                            all_mtimes_ok = false;
                        }
                        let (w0, w1, w2, w3, w4) = meta_platform_identity_words(&meta);
                        file_records.push(DirFileRecord {
                            rel: child_rel,
                            size: sz,
                            mtime_secs: secs,
                            mtime_nanos: nanos,
                            w0,
                            w1,
                            w2,
                            w3,
                            w4,
                        });
                    }
                    Err(e) => {
                        if read_error.is_none() {
                            read_error = Some(e.to_string());
                        }
                        all_mtimes_ok = false;
                        file_records.push(DirFileRecord {
                            rel: child_rel,
                            size: 0,
                            mtime_secs: 0,
                            mtime_nanos: 0,
                            w0: 0,
                            w1: 0,
                            w2: 0,
                            w3: 0,
                            w4: 0,
                        });
                    }
                }
            }
        }
    }

    file_records.sort_unstable_by(|a, b| a.rel.cmp(&b.rel));

    let mut paths_buf = Vec::with_capacity(file_records.len() * 24 + 8);
    paths_buf.extend_from_slice(&(file_records.len() as u64).to_le_bytes());
    let mut id_buf = Vec::with_capacity(file_records.len() * 64 + 16);
    id_buf.extend_from_slice(&(file_records.len() as u64).to_le_bytes());
    for rec in &file_records {
        paths_buf.extend_from_slice(rec.rel.as_bytes());
        paths_buf.push(0);

        id_buf.extend_from_slice(rec.rel.as_bytes());
        id_buf.push(0);
        id_buf.extend_from_slice(&rec.size.to_le_bytes());
        id_buf.extend_from_slice(&rec.mtime_secs.to_le_bytes());
        id_buf.extend_from_slice(&rec.mtime_nanos.to_le_bytes());
        id_buf.extend_from_slice(&rec.w0.to_le_bytes());
        id_buf.extend_from_slice(&rec.w1.to_le_bytes());
        id_buf.extend_from_slice(&rec.w2.to_le_bytes());
        id_buf.extend_from_slice(&rec.w3.to_le_bytes());
        id_buf.extend_from_slice(&rec.w4.to_le_bytes());
    }
    let paths_hash = cityhash64(&paths_buf);

    let (root_w0, root_w1, root_w2, root_w3, root_w4, root_mtime_ok, root_mtime, root_fmt) =
        match root_meta {
            Some(ref rm) => {
                let (w0, w1, w2, w3, w4) = meta_platform_identity_words(rm);
                let (s, ns, ok, fmt) = rm
                    .modified()
                    .ok()
                    .and_then(|t| {
                        t.duration_since(UNIX_EPOCH).ok().map(|d| {
                            (
                                d.as_secs(),
                                d.subsec_nanos(),
                                true,
                                chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339(),
                            )
                        })
                    })
                    .unwrap_or((0, 0, false, String::new()));
                (w0, w1, w2, w3, w4, ok, (s, ns), fmt)
            }
            None => (0, 0, 0, 0, 0, false, (0, 0), String::new()),
        };

    let ((mtime_secs, mtime_nanos), modified_at) = if max_mtime == (0, 0) {
        (root_mtime, root_fmt)
    } else {
        let modified_at = latest_time
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
            .unwrap_or_default();
        (max_mtime, modified_at)
    };

    let identity_certain = read_error.is_none()
        && all_mtimes_ok
        && (file_count > 0 || root_mtime_ok)
        && (mtime_secs > 0 || mtime_nanos > 0);

    #[cfg(unix)]
    let (change_time_hi, change_time_lo, dir_identity_hash, unix_ctimes_valid) = {
        let mut all_valid = is_valid_unix_ctime(root_w2, root_w3);
        let mut max_ctime = (root_w2, root_w3);
        for rec in &file_records {
            if !is_valid_unix_ctime(rec.w2, rec.w3) {
                all_valid = false;
            }
            let child_ctime = (rec.w2, rec.w3);
            if child_ctime > max_ctime {
                max_ctime = child_ctime;
            }
        }
        id_buf.extend_from_slice(&root_w2.to_le_bytes());
        id_buf.extend_from_slice(&root_w3.to_le_bytes());
        (max_ctime.0, max_ctime.1, cityhash64(&id_buf), all_valid)
    };
    #[cfg(not(unix))]
    let (change_time_hi, change_time_lo, dir_identity_hash, unix_ctimes_valid) =
        (root_w2, root_w3, cityhash64(&id_buf), true);

    let identity = FileIdentity {
        is_dir: true,
        mtime_secs,
        mtime_nanos,
        size_bytes: total_bytes,
        file_count,
        paths_hash,
        dir_identity_hash,
        volume_or_dev: root_w0,
        file_id_or_ino: root_w1,
        change_time_hi,
        change_time_lo,
        raw_write_time: root_w4,
        identity_certain: identity_certain && unix_ctimes_valid,
    };

    DirScanResult {
        identity,
        modified_at,
        internal_paths,
        paths_truncated,
        read_error,
    }
}

pub fn probe_dir_identity(dir_path: &Path) -> DiskProbe {
    let root_meta = match fs::symlink_metadata(dir_path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return DiskProbe::Missing,
        Err(e) => return DiskProbe::Unreadable(e.to_string()),
    };
    if is_symlink_or_reparse_meta(&root_meta) {
        return DiskProbe::Unreadable("Mod directory is a symlink or reparse point".into());
    }
    if !root_meta.file_type().is_dir() {
        return DiskProbe::Missing;
    }

    let mut max_mtime: (u64, u32) = (0, 0);
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;
    let mut all_certain = true;
    let mut file_records: Vec<(String, FileIdentity)> = Vec::new();
    let mut stack = vec![String::new()];

    while let Some(rel) = stack.pop() {
        let cur = if rel.is_empty() {
            dir_path.to_path_buf()
        } else {
            dir_path.join(&rel)
        };
        let entries = match fs::read_dir(&cur) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return if rel.is_empty() {
                    DiskProbe::Missing
                } else {
                    DiskProbe::Unreadable(e.to_string())
                };
            }
            Err(e) => return DiskProbe::Unreadable(e.to_string()),
        };
        for ent_res in entries {
            let ent = match ent_res {
                Ok(e) => e,
                Err(e) => return DiskProbe::Unreadable(e.to_string()),
            };
            let path = ent.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => return DiskProbe::Unreadable(e.to_string()),
            };
            if is_symlink_or_reparse_meta(&meta) {
                return DiskProbe::Unreadable(format!(
                    "Symlink or reparse point inside directory mod: {}",
                    path.display()
                ));
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if meta.file_type().is_dir() {
                stack.push(child_rel);
            } else if meta.file_type().is_file() {
                match probe_file_identity(&path) {
                    DiskProbe::Present(fid) => {
                        file_count += 1;
                        total_bytes = total_bytes.saturating_add(fid.size_bytes);
                        if (fid.mtime_secs, fid.mtime_nanos) > max_mtime {
                            max_mtime = (fid.mtime_secs, fid.mtime_nanos);
                        }
                        all_certain &= fid.identity_certain;
                        file_records.push((child_rel, fid));
                    }
                    DiskProbe::Missing => {
                        return DiskProbe::Unreadable(format!(
                            "File vanished while probing directory mod: {}",
                            path.display()
                        ));
                    }
                    DiskProbe::Unreadable(reason) => return DiskProbe::Unreadable(reason),
                }
            }
        }
    }

    file_records.sort_unstable_by(|a, b| a.0.cmp(&b.0));

    let mut paths_buf = Vec::with_capacity(file_records.len() * 24 + 8);
    paths_buf.extend_from_slice(&(file_records.len() as u64).to_le_bytes());
    let mut id_buf = Vec::with_capacity(file_records.len() * 80 + 16);
    id_buf.extend_from_slice(&(file_records.len() as u64).to_le_bytes());
    for (p, fid) in &file_records {
        paths_buf.extend_from_slice(p.as_bytes());
        paths_buf.push(0);

        id_buf.extend_from_slice(p.as_bytes());
        id_buf.push(0);
        id_buf.extend_from_slice(&fid.size_bytes.to_le_bytes());
        id_buf.extend_from_slice(&fid.mtime_secs.to_le_bytes());
        id_buf.extend_from_slice(&fid.mtime_nanos.to_le_bytes());
        id_buf.extend_from_slice(&fid.volume_or_dev.to_le_bytes());
        id_buf.extend_from_slice(&fid.file_id_or_ino.to_le_bytes());
        id_buf.extend_from_slice(&fid.change_time_hi.to_le_bytes());
        id_buf.extend_from_slice(&fid.change_time_lo.to_le_bytes());
        id_buf.extend_from_slice(&fid.raw_write_time.to_le_bytes());
    }
    let paths_hash = cityhash64(&paths_buf);

    let (root_w0, root_w1, root_w2, root_w3, root_w4) = meta_platform_identity_words(&root_meta);
    let (root_mtime, root_mtime_ok) = root_meta
        .modified()
        .ok()
        .and_then(|t| {
            t.duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| ((d.as_secs(), d.subsec_nanos()), true))
        })
        .unwrap_or(((0, 0), false));
    let (mtime_secs, mtime_nanos) = if max_mtime == (0, 0) {
        root_mtime
    } else {
        max_mtime
    };

    let identity_certain = if file_count > 0 {
        all_certain
    } else {
        root_mtime_ok && (root_w2 != 0 || root_w4 != 0)
    };

    #[cfg(unix)]
    let (change_time_hi, change_time_lo, dir_identity_hash, unix_ctimes_valid) = {
        let mut all_valid = is_valid_unix_ctime(root_w2, root_w3);
        let mut max_ctime = (root_w2, root_w3);
        for (_, fid) in &file_records {
            if !is_valid_unix_ctime(fid.change_time_hi, fid.change_time_lo) {
                all_valid = false;
            }
            let child_ctime = (fid.change_time_hi, fid.change_time_lo);
            if child_ctime > max_ctime {
                max_ctime = child_ctime;
            }
        }
        id_buf.extend_from_slice(&root_w2.to_le_bytes());
        id_buf.extend_from_slice(&root_w3.to_le_bytes());
        (max_ctime.0, max_ctime.1, cityhash64(&id_buf), all_valid)
    };
    #[cfg(not(unix))]
    let (change_time_hi, change_time_lo, dir_identity_hash, unix_ctimes_valid) =
        (root_w2, root_w3, cityhash64(&id_buf), true);

    DiskProbe::Present(FileIdentity {
        is_dir: true,
        mtime_secs,
        mtime_nanos,
        size_bytes: total_bytes,
        file_count,
        paths_hash,
        dir_identity_hash,
        volume_or_dev: root_w0,
        file_id_or_ino: root_w1,
        change_time_hi,
        change_time_lo,
        raw_write_time: root_w4,
        identity_certain: identity_certain && unix_ctimes_valid,
    })
}

pub fn probe_mod_disk_state(path: &Path, is_dir: bool) -> DiskProbe {
    if is_dir {
        probe_dir_identity(path)
    } else {
        probe_file_identity(path)
    }
}

fn decode_sii_bytes_lossy(bytes: &[u8]) -> String {
    if bytes.starts_with(b"ScsC") {
        // Never feed undecryptable ScsC ciphertext (or encrypted BSII) into text SII parsing.
        return decrypt_sii_bytes_with_limit(bytes, 512 * 1024)
            .map(|dec| dec.text)
            .unwrap_or_default();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn read_sii_text_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(decode_sii_bytes_lossy(&buf))
}

fn read_file_lossy_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let f = File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn file_modified_rfc3339(path: &Path) -> String {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
        .unwrap_or_default()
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
    pre_identity: Option<FileIdentity>,
) -> CachedMod {
    let identity = pre_identity.unwrap_or_else(|| match probe_file_identity(file_path) {
        DiskProbe::Present(id) => id,
        DiskProbe::Missing | DiskProbe::Unreadable(_) => FileIdentity::default(),
    });
    let mtime_secs = identity.mtime_secs;
    let size_bytes = identity.size_bytes;
    let modified_at = file_modified_rfc3339(file_path);

    let mut magic = [0u8; 4];
    if let Ok(mut f) = File::open(file_path) {
        let _ = f.read(&mut magic);
    }

    let mut archive_type = ArchiveType::Zip;
    let mut manifest_text = String::new();
    let mut description_text = String::new();
    let mut icon_rel_path: Option<String> = None;
    let mut locked_zip_icon_entry: Option<PermissiveZipEntry> = None;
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
                .find(|p| {
                    p.trim_start_matches("./")
                        .trim_start_matches('/')
                        .eq_ignore_ascii_case("manifest.sii")
                })
                .cloned()
                .unwrap_or_else(|| "manifest.sii".to_string());
            if let Some(mf_bytes) = arc.read_entry(&manifest_path, 512 * 1024) {
                manifest_text = decode_sii_bytes_lossy(&mf_bytes);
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
                            if name
                                .trim_start_matches("./")
                                .trim_start_matches('/')
                                .eq_ignore_ascii_case("manifest.sii")
                            {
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
                            manifest_text = decode_sii_bytes_lossy(&buf);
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
            } else if let Ok(mut fallback_file) = File::open(file_path) {
                if let Some(entries) = parse_permissive_zip_central_dir(&mut fallback_file) {
                    let mut manifest_idx: Option<usize> = None;
                    let mut path_to_idx: HashMap<String, usize> = HashMap::new();
                    for (i, entry) in entries.iter().enumerate() {
                        if !entry.name.ends_with('/') {
                            if entry
                                .name
                                .trim_start_matches("./")
                                .trim_start_matches('/')
                                .eq_ignore_ascii_case("manifest.sii")
                            {
                                manifest_idx = Some(i);
                            }
                            path_to_idx.entry(entry.name.to_lowercase()).or_insert(i);
                            if internal_paths.len() < MAX_INTERNAL_PATHS {
                                internal_paths.push(entry.name.clone());
                            } else {
                                paths_truncated = true;
                            }
                        }
                    }
                    if let Some(idx) = manifest_idx {
                        if let Some(buf) =
                            read_permissive_zip_entry(&mut fallback_file, &entries[idx], 512 * 1024)
                        {
                            manifest_text = decode_sii_bytes_lossy(&buf);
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
                                if let Some(buf) = read_permissive_zip_entry(
                                    &mut fallback_file,
                                    &entries[d_idx],
                                    64 * 1024,
                                ) {
                                    description_text = String::from_utf8_lossy(&buf).into_owned();
                                }
                            }
                        }
                    }
                    if let Some(ref icon_file) = parsed.icon {
                        let clean = icon_file.replace('\\', "/");
                        let clean = clean.trim_start_matches('/');
                        if !clean.contains("..") {
                            if let Some(&i_idx) = path_to_idx.get(&clean.to_lowercase()) {
                                icon_rel_path = Some(clean.to_string());
                                locked_zip_icon_entry = Some(entries[i_idx].clone());
                            }
                        }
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
        icon_rel_path: icon_rel_path.clone(),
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
        identity,
        info,
        icon_rel_path,
        locked_zip_icon_entry,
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
        identity,
        modified_at,
        internal_paths,
        paths_truncated,
        read_error: _,
    } = precomputed;
    let mtime_secs = identity.mtime_secs;
    let size_bytes = identity.size_bytes;
    let manifest_path = dir_path.join("manifest.sii");
    let manifest_text = read_sii_text_capped(&manifest_path, 512 * 1024).unwrap_or_default();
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
        icon_rel_path: icon_rel_path.clone(),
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
        identity,
        info,
        icon_rel_path,
        locked_zip_icon_entry: None,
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

fn has_rollback_uuid_suffix(lower: &str) -> bool {
    let Some((_, tail)) = lower.rsplit_once(".rollback.") else {
        return false;
    };
    tail.len() == 36 && tail.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

pub(crate) fn is_internal_staging_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(".hp_")
        || lower.starts_with(".haulpack_")
        || (lower.starts_with('.') && lower.ends_with(".tmp"))
        || has_rollback_uuid_suffix(&lower)
}

/// Resolves a `versions.sii` `package_name` under `ws_dir`, supporting unpacked directories,
/// exact filenames, `.scs` archives, and `.zip` archives, with a case-insensitive direct-child
/// fallback for case-sensitive Linux filesystems while enforcing `safe_resolve_under`.
fn resolve_workshop_package_candidate(ws_dir: &Path, pkg_name: &str) -> Option<PathBuf> {
    if let Some(exact_cand) = safe_resolve_under(ws_dir, pkg_name) {
        if exact_cand.is_dir() || exact_cand.is_file() {
            return Some(exact_cand);
        }
    }
    if let Some(scs_cand) = safe_resolve_under(ws_dir, &format!("{pkg_name}.scs")) {
        if scs_cand.is_file() {
            return Some(scs_cand);
        }
    }
    if let Some(zip_cand) = safe_resolve_under(ws_dir, &format!("{pkg_name}.zip")) {
        if zip_cand.is_file() {
            return Some(zip_cand);
        }
    }

    let cleaned = pkg_name
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string();
    if cleaned.is_empty() || cleaned.contains('/') || cleaned.contains("..") {
        return None;
    }
    let want_exact = cleaned.to_ascii_lowercase();
    let want_scs = format!("{want_exact}.scs");
    let want_zip = format!("{want_exact}.zip");
    let mut children: Vec<PathBuf> = fs::read_dir(ws_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    children.sort();

    let mut scs_match: Option<PathBuf> = None;
    let mut zip_match: Option<PathBuf> = None;
    for child in children {
        let Some(name) = child.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if lower == want_exact && (child.is_dir() || child.is_file()) {
            if let Some(safe) = safe_resolve_under(ws_dir, name) {
                return Some(safe);
            }
        } else if lower == want_scs && child.is_file() && scs_match.is_none() {
            scs_match = safe_resolve_under(ws_dir, name);
        } else if lower == want_zip && child.is_file() && zip_match.is_none() {
            zip_match = safe_resolve_under(ws_dir, name);
        }
    }
    scs_match.or(zip_match)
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
                let entry_name = full_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if is_internal_staging_name(&entry_name) {
                    continue;
                }
                let key = full_path.to_string_lossy().into_owned();
                if full_path.is_dir() {
                    let pkg_id = full_path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let scan = scan_dir_once(&full_path, MAX_INTERNAL_PATHS);
                    let cacheable_at_scan = scan.identity.is_cacheable_now();
                    let cached = match cache.get(&key) {
                        Some(c)
                            if cacheable_at_scan
                                && c.identity.is_cacheable_now()
                                && c.identity == scan.identity =>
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
                            if cacheable_at_scan {
                                cache.insert(key, c.clone());
                            } else {
                                cache.remove(&key);
                            }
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
                        let probe = probe_file_identity(&full_path);
                        let live_id = match probe {
                            DiskProbe::Missing => {
                                cache.remove(&key);
                                continue;
                            }
                            DiskProbe::Present(id) => Some(id),
                            DiskProbe::Unreadable(_) => None,
                        };
                        let cacheable_at_scan = live_id
                            .as_ref()
                            .map(|id| id.is_cacheable_now())
                            .unwrap_or(false);
                        let cached = match (cache.get(&key), live_id.as_ref()) {
                            (Some(c), Some(id))
                                if cacheable_at_scan
                                    && c.identity.is_cacheable_now()
                                    && c.identity == *id =>
                            {
                                c.clone()
                            }
                            _ => {
                                let c = read_zip_mod(
                                    &full_path,
                                    pkg_id.clone(),
                                    ModSource::Local,
                                    None,
                                    known_titles,
                                    live_id,
                                );
                                if cacheable_at_scan {
                                    cache.insert(key, c.clone());
                                } else {
                                    cache.remove(&key);
                                }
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
                let mut versions_sii_compat: Option<Vec<String>> = None;
                let versions_path = ws_dir.join("versions.sii");
                if versions_path.is_file() {
                    if let Some(txt) = read_sii_text_capped(&versions_path, 512 * 1024) {
                        let entries = parse_versions_sii(&txt);
                        if let Some(selection) =
                            select_workshop_version(&entries, paths.ets2_version.as_deref())
                        {
                            if let Some(resolved) = resolve_workshop_package_candidate(
                                &ws_dir,
                                &selection.entry.package_name,
                            ) {
                                target_path = Some(resolved);
                                versions_sii_compat = selection.versions_sii_compat;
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
                    let cacheable_at_scan = scan.identity.is_cacheable_now();
                    match cache.get(&key) {
                        Some(c)
                            if cacheable_at_scan
                                && c.identity.is_cacheable_now()
                                && c.identity == scan.identity =>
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
                            if cacheable_at_scan {
                                cache.insert(key, c.clone());
                            } else {
                                cache.remove(&key);
                            }
                            c
                        }
                    }
                } else {
                    let probe = probe_file_identity(&target);
                    let live_id = match probe {
                        DiskProbe::Missing => {
                            cache.remove(&key);
                            continue;
                        }
                        DiskProbe::Present(id) => Some(id),
                        DiskProbe::Unreadable(_) => None,
                    };
                    let cacheable_at_scan = live_id
                        .as_ref()
                        .map(|id| id.is_cacheable_now())
                        .unwrap_or(false);
                    match (cache.get(&key), live_id.as_ref()) {
                        (Some(c), Some(id))
                            if cacheable_at_scan
                                && c.identity.is_cacheable_now()
                                && c.identity == *id =>
                        {
                            c.clone()
                        }
                        _ => {
                            let c = read_zip_mod(
                                &target,
                                package_id.clone(),
                                ModSource::Workshop,
                                Some(workshop_id.clone()),
                                known_titles,
                                live_id,
                            );
                            if cacheable_at_scan {
                                cache.insert(key, c.clone());
                            } else {
                                cache.remove(&key);
                            }
                            c
                        }
                    }
                };
                let mut mod_info = cached.info;
                if let Some(ws_compat) = versions_sii_compat {
                    mod_info.compatible_versions = ws_compat;
                }
                insert_dedup_mod(&mut by_pkg, &mut warnings, mod_info, cached.internal_paths);
            }
        }
    }

    let seen_paths: HashSet<String> = by_pkg
        .values()
        .map(|(info, _)| info.file_path.clone())
        .collect();
    cache.retain(|k, _| seen_paths.contains(k));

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

#[cfg_attr(not(test), allow(dead_code))]
pub fn get_mod_icon_bytes(mod_info: &ModInfo, icon_rel_path: &str) -> Option<Vec<u8>> {
    get_mod_icon_bytes_with_hint(mod_info, icon_rel_path, None)
}

pub(crate) fn get_mod_icon_bytes_with_hint(
    mod_info: &ModInfo,
    icon_rel_path: &str,
    locked_zip_hint: Option<&PermissiveZipEntry>,
) -> Option<Vec<u8>> {
    let bytes = match mod_info.archive_type {
        ArchiveType::Directory => {
            let abs = safe_resolve_under(Path::new(&mod_info.file_path), icon_rel_path)?;
            fs::read(abs).ok()?
        }
        ArchiveType::Zip => {
            let target = icon_rel_path.replace('\\', "/");
            if let Some(hint) = locked_zip_hint {
                if hint.name.eq_ignore_ascii_case(&target) {
                    if let Ok(mut direct) = File::open(&mod_info.file_path) {
                        if let Some(buf) =
                            read_permissive_zip_entry(&mut direct, hint, 5 * 1024 * 1024)
                        {
                            return Some(buf);
                        }
                    }
                }
            }
            let file = File::open(&mod_info.file_path).ok()?;
            if let Ok(mut archive) = ZipArchive::new(file) {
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
            } else {
                let mut fallback = File::open(&mod_info.file_path).ok()?;
                let entries = parse_permissive_zip_central_dir(&mut fallback)?;
                let entry = entries
                    .iter()
                    .find(|e| e.name.eq_ignore_ascii_case(&target))?;
                read_permissive_zip_entry(&mut fallback, entry, 5 * 1024 * 1024)?
            }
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

    #[test]
    fn retains_icon_rel_path_on_mod_info_even_without_scan_cache_hit() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods");
        let unpacked = mod_dir.join("fresh_icon_mod");
        fs::create_dir_all(&unpacked).unwrap();
        fs::write(
            unpacked.join("manifest.sii"),
            "SiiNunit {\n mod_package : .p {\n display_name: \"Fresh Icon Mod\"\n icon: \"mod_icon.jpg\"\n }\n}\n",
        )
        .unwrap();
        fs::write(unpacked.join("mod_icon.jpg"), b"FAKEJPGDATA").unwrap();

        let paths = DiscoveredPaths {
            active_game: crate::types::GameId::Ets2,
            ets2_docs_dir: None,
            local_mod_dir: Some(mod_dir),
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: Some("1.62".into()),
        };
        let mut cache = HashMap::new();
        let (mods, _, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);
        assert_eq!(mods.len(), 1);
        assert!(mods[0].has_icon);
        assert_eq!(mods[0].icon_rel_path.as_deref(), Some("mod_icon.jpg"));
        // Even if the scan_cache did not retain a racy entry, icon bytes remain loadable directly from ModInfo
        let bytes = get_mod_icon_bytes(&mods[0], mods[0].icon_rel_path.as_deref().unwrap())
            .expect("icon bytes should load directly from current scan metadata");
        assert_eq!(bytes, b"FAKEJPGDATA");
    }

    #[test]
    fn workshop_versions_sii_resolves_scs_propagates_compat_and_flags_informational_outdated() {
        use crate::types::{evaluate_mod_compatibility, ModCompatStatus};
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("ws");

        // Mod 1: .scs-packaged Workshop mod (`sound.scs` for 1.62.*, `161_content.scs` for 1.61.*)
        // with NO compatible_versions inside manifest.sii — versions.sii MUST govern!
        let sound_ws = ws_root.join("648591060");
        fs::create_dir_all(&sound_ws).unwrap();
        fs::write(
            sound_ws.join("versions.sii"),
            "SiiNunit\n{\npackage_version_info : .sound {\n package_name: \"sound\"\n compatible_versions[]: \"1.62.*\"\n}\npackage_version_info : .161_content {\n package_name: \"161_content\"\n compatible_versions[]: \"1.61.*\"\n}\n}\n",
        )
        .unwrap();
        for (fname, title) in [
            ("161_content.scs", "Sound Fixes Old 1.61"),
            ("sound.scs", "Sound Fixes Pack 1.62"),
        ] {
            let f = File::create(sound_ws.join(fname)).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                format!("SiiNunit {{\n mod_package : .m {{\n display_name: \"{title}\"\n }}\n}}\n")
                    .as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }

        // Mod 2: Outdated Workshop mod (only supports 1.60.*, plus `informational: true` universal)
        let rain_ws = ws_root.join("1787041596");
        fs::create_dir_all(rain_ws.join("universal")).unwrap();
        fs::create_dir_all(rain_ws.join("160_content")).unwrap();
        fs::write(
            rain_ws.join("versions.sii"),
            "SiiNunit\n{\npackage_version_info : .universal {\n package_name: \"universal\"\n informational: true\n}\npackage_version_info : .160_content {\n package_name: \"160_content\"\n compatible_versions[]: \"1.60.*\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            rain_ws.join("universal/manifest.sii"),
            "SiiNunit {\n mod_package : .m {\n display_name: \"Realistic Rain\"\n }\n}\n",
        )
        .unwrap();
        fs::write(
            rain_ws.join("160_content/manifest.sii"),
            "SiiNunit {\n mod_package : .m {\n display_name: \"Realistic Rain\"\n }\n}\n",
        )
        .unwrap();

        let paths = DiscoveredPaths {
            active_game: crate::types::GameId::Ets2,
            ets2_docs_dir: None,
            local_mod_dir: None,
            steam_workshop_dir: Some(ws_root),
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
        };
        let mut cache = HashMap::new();
        let (mods, _, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);
        assert_eq!(mods.len(), 2);

        let sound = mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some("648591060"))
            .unwrap();
        assert!(
            sound.file_path.ends_with("sound.scs"),
            "must resolve .scs package_name from versions.sii, got {}",
            sound.file_path
        );
        assert_eq!(sound.display_name, "Sound Fixes Pack 1.62");
        assert_eq!(sound.compatible_versions, vec!["1.62.*"]);
        assert_eq!(
            evaluate_mod_compatibility(&sound.compatible_versions, Some("1.62.4.2")),
            ModCompatStatus::Compatible
        );

        let rain = mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some("1787041596"))
            .unwrap();
        assert_eq!(rain.compatible_versions, vec!["1.60.*"]);
        assert_eq!(
            evaluate_mod_compatibility(&rain.compatible_versions, Some("1.62.4.2")),
            ModCompatStatus::Outdated
        );

        // Updating versions.sii to add 1.62.* MUST refresh compatibility immediately even if target dir is cached
        fs::write(
            rain_ws.join("versions.sii"),
            "SiiNunit\n{\npackage_version_info : .universal {\n package_name: \"universal\"\n informational: true\n}\npackage_version_info : .160_content {\n package_name: \"160_content\"\n compatible_versions[]: \"1.60.*\"\n compatible_versions[]: \"1.62.*\"\n}\n}\n",
        )
        .unwrap();
        let (mods2, _, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);
        let rain2 = mods2
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some("1787041596"))
            .unwrap();
        assert_eq!(
            evaluate_mod_compatibility(&rain2.compatible_versions, Some("1.62.4.2")),
            ModCompatStatus::Compatible
        );
    }

    #[test]
    fn permissive_zip_fallback_reads_scs_locked_archive_manifest_and_icon() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods");
        fs::create_dir_all(&mod_dir).unwrap();
        let locked_path = mod_dir.join("locked_truck.scs");

        {
            let f = File::create(&locked_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("manifest.sii", opts).unwrap();
            zw.write_all(
                b"SiiNunit {\n mod_package : .m {\n display_name: \"Locked Truck Mod\"\n author: \"Modder\"\n icon: \"icon.jpg\"\n compatible_versions[]: \"1.50.*\"\n }\n}\n",
            )
            .unwrap();
            zw.start_file("icon.jpg", opts).unwrap();
            zw.write_all(b"LOCKEDICONBYTES").unwrap();
            zw.finish().unwrap();
        }

        // Spoof EOCD disk_number and cd_size like SCS mod-locked ZIPs so standard ZipArchive fails
        let mut raw = fs::read(&locked_path).unwrap();
        let eocd = raw
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .expect("EOCD present");
        raw[eocd + 4] = 0x00;
        raw[eocd + 5] = 0x01; // disk_number = 256
        raw[eocd + 14] = 0x05;
        raw[eocd + 15] = 0x05; // corrupted upper bytes of cd_size
        fs::write(&locked_path, &raw).unwrap();

        // Confirm standard zip::ZipArchive rejects this locked file
        assert!(ZipArchive::new(File::open(&locked_path).unwrap()).is_err());

        let paths = DiscoveredPaths {
            active_game: crate::types::GameId::Ets2,
            ets2_docs_dir: None,
            local_mod_dir: Some(mod_dir),
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
        };
        let mut cache = HashMap::new();
        let (mods, internal_paths, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].display_name, "Locked Truck Mod");
        assert_eq!(mods[0].author, "Modder");
        assert_eq!(mods[0].compatible_versions, vec!["1.50.*"]);
        assert_eq!(
            crate::types::evaluate_mod_compatibility(
                &mods[0].compatible_versions,
                Some("1.62.4.2")
            ),
            crate::types::ModCompatStatus::Outdated
        );
        assert!(internal_paths
            .get(&mods[0].package_id)
            .unwrap()
            .iter()
            .any(|p| p == "manifest.sii"));
        assert_eq!(
            get_mod_icon_bytes(&mods[0], "icon.jpg").as_deref(),
            Some(&b"LOCKEDICONBYTES"[..])
        );
    }

    #[test]
    fn permissive_zip_handles_fake_eocd_flood_and_spoofed_zero_stored_size() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();

        // 1. Crafted non-ZIP with thousands of fake PK\x05\x06 markers pointing back
        // must bail out almost instantaneously without allocating 32 MiB per marker.
        let dos_path = tmp.path().join("crafted_eocd_flood.scs");
        {
            let mut f = File::create(&dos_path).unwrap();
            f.write_all(b"PK\x03\x04").unwrap();
            let pad = vec![0u8; 64 * 1024];
            f.write_all(&pad).unwrap();
            let mut fake_tail = Vec::with_capacity(64 * 1024);
            while fake_tail.len() + 22 <= 64 * 1024 {
                let mut eocd = [0u8; 22];
                eocd[0..4].copy_from_slice(b"PK\x05\x06");
                eocd[16..20].copy_from_slice(&4u32.to_le_bytes());
                fake_tail.extend_from_slice(&eocd);
            }
            f.write_all(&fake_tail).unwrap();
        }
        let mut f = File::open(&dos_path).unwrap();
        assert!(parse_permissive_zip_central_dir(&mut f).is_none());

        // 2. Stored entry with spoofed CD comp_size=0 still reads via uncomp_size / local header
        let stored_path = tmp.path().join("stored_spoof.scs");
        {
            let f = File::create(&stored_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            zw.start_file("manifest.sii", opts).unwrap();
            zw.write_all(b"SiiNunit { mod_package : .m { display_name: \"Stored Mod\" } }")
                .unwrap();
            zw.finish().unwrap();
        }
        let mut raw = fs::read(&stored_path).unwrap();
        let cd = raw
            .windows(4)
            .position(|w| w == b"PK\x01\x02")
            .expect("CD present");
        raw[cd + 20..cd + 24].copy_from_slice(&0u32.to_le_bytes());
        let eocd = raw
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .expect("EOCD present");
        raw[eocd + 4] = 0x00;
        raw[eocd + 5] = 0x01;
        fs::write(&stored_path, &raw).unwrap();

        let mut sf = File::open(&stored_path).unwrap();
        let entries = parse_permissive_zip_central_dir(&mut sf).expect("parsed CD");
        let mf = entries.iter().find(|e| e.name == "manifest.sii").unwrap();
        let bytes = read_permissive_zip_entry(&mut sf, mf, 64 * 1024).expect("read stored");
        assert!(String::from_utf8_lossy(&bytes).contains("Stored Mod"));
    }

    #[test]
    fn workshop_case_insensitive_resolution_and_missing_target_does_not_leak_compat() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("ws");

        // Mod A: versions.sii asks for "sound", disk has "Sound.scs" (case difference on Linux)
        let mod_a = ws_root.join("700001");
        fs::create_dir_all(&mod_a).unwrap();
        fs::write(
            mod_a.join("versions.sii"),
            "SiiNunit {\n package_version_info : .s {\n package_name: \"sound\"\n compatible_versions[]: \"1.62.*\"\n }\n}\n",
        )
        .unwrap();
        {
            let f = File::create(mod_a.join("Sound.scs")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                b"SiiNunit {\n mod_package : .m {\n display_name: \"Case Sound\"\n }\n}\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }

        // Mod B: versions.sii selects missing "sound_162" (1.62.*), only old "old_160.scs" exists
        let mod_b = ws_root.join("700002");
        fs::create_dir_all(&mod_b).unwrap();
        fs::write(
            mod_b.join("versions.sii"),
            "SiiNunit {\n package_version_info : .s {\n package_name: \"sound_162\"\n compatible_versions[]: \"1.62.*\"\n }\n}\n",
        )
        .unwrap();
        {
            let f = File::create(mod_b.join("old_160.scs")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.sii", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                b"SiiNunit {\n mod_package : .m {\n display_name: \"Old 160\"\n compatible_versions[]: \"1.60.*\"\n }\n}\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }

        let paths = DiscoveredPaths {
            active_game: crate::types::GameId::Ets2,
            ets2_docs_dir: None,
            local_mod_dir: None,
            steam_workshop_dir: Some(ws_root),
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
        };
        let mut cache = HashMap::new();
        let (mods, _, _) = scan_all_mods(&paths, &HashMap::new(), &mut cache);

        let a = mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some("700001"))
            .unwrap();
        assert_eq!(a.display_name, "Case Sound");
        assert_eq!(a.compatible_versions, vec!["1.62.*"]);

        let b = mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some("700002"))
            .unwrap();
        assert_eq!(b.display_name, "Old 160");
        assert_eq!(
            b.compatible_versions,
            vec!["1.60.*"],
            "fallback archive MUST NOT inherit versions.sii compatibility from an unresolved package_name"
        );
    }
}
