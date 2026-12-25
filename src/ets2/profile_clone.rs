use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::ets2::discovery::{discover_profiles, DiscoveredPaths};
#[cfg(test)]
use crate::ets2::engine::Engine;
use crate::ets2::engine::{profile_id_matches, write_bytes_atomic};
use crate::ets2::hashfs::is_symlink_or_reparse_meta;
use crate::ets2::sii_crypto::{decrypt_scsc_header_preview, decrypt_sii_bytes};
use crate::ets2::sii_parser::{parse_profile_sii, rewrite_profile_name};
use crate::types::ProfileInfo;

const MIN_BSII_BYTES: usize = 24;
const MAX_BSII_VERSION: u32 = 3;
const SCSC_HEADER_LEN: usize = 56;
const MIN_SCSC_BYTES: usize = SCSC_HEADER_LEN + 16;
const MAX_SAVE_DECRYPT_VERIFY_BYTES: usize = 16 * 1024 * 1024;
const ORPHAN_STAGING_MIN_AGE_SECS: u64 = 60;

static ACTIVE_CLONE_STAGING: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn active_clone_staging_set() -> &'static Mutex<HashSet<PathBuf>> {
    ACTIVE_CLONE_STAGING.get_or_init(|| Mutex::new(HashSet::new()))
}

struct ActiveStagingGuard(PathBuf);

impl ActiveStagingGuard {
    fn register(dir: PathBuf) -> Self {
        if let Ok(mut guard) = active_clone_staging_set().lock() {
            guard.insert(dir.clone());
        }
        Self(dir)
    }
}

impl Drop for ActiveStagingGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = active_clone_staging_set().lock() {
            guard.remove(&self.0);
        }
    }
}

fn is_active_staging_dir(dir: &Path) -> bool {
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    active_clone_staging_set()
        .lock()
        .map(|guard| guard.contains(dir) || guard.contains(&canonical))
        .unwrap_or(false)
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
        return Err("Profile clone cancelled before publication.".into());
    }
    Ok(())
}

/// Removes only abandoned `clone_*` staging directories older than `ORPHAN_STAGING_MIN_AGE_SECS`
/// so concurrent or unrelated files under `.haulpack_clone_staging` are never touched.
pub fn cleanup_orphan_clone_staging(docs_dir: &Path) {
    cleanup_orphan_clone_staging_with_age(
        docs_dir,
        Duration::from_secs(ORPHAN_STAGING_MIN_AGE_SECS),
    );
}

fn cleanup_orphan_clone_staging_with_age(docs_dir: &Path, min_age: Duration) {
    let staging_root = docs_dir.join(".haulpack_clone_staging");
    let Ok(meta) = fs::symlink_metadata(&staging_root) else {
        return;
    };
    if is_symlink_or_reparse_meta(&meta) || !meta.file_type().is_dir() {
        return;
    }
    let now = SystemTime::now();
    if let Ok(entries) = fs::read_dir(&staging_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !name_str.starts_with("clone_") || is_active_staging_dir(&p) {
                continue;
            }
            if let Ok(em) = fs::symlink_metadata(&p) {
                if is_symlink_or_reparse_meta(&em) || !em.file_type().is_dir() {
                    continue;
                }
                let old_enough = min_age.is_zero()
                    || em
                        .modified()
                        .ok()
                        .and_then(|m| now.duration_since(m).ok())
                        .map(|age| age >= min_age)
                        .unwrap_or(false);
                if old_enough {
                    let _ = fs::remove_dir_all(&p);
                }
            }
        }
    }
    let _ = fs::remove_dir(&staging_root);
}

pub fn clone_profile_from_paths_cancellable(
    paths: &DiscoveredPaths,
    profile_id: &str,
    new_name: &str,
    cancel: Option<&AtomicBool>,
) -> Result<ProfileInfo, String> {
    clone_profile_from_paths_with_hook(paths, profile_id, new_name, cancel, |_| Ok(()))
}

#[cfg(test)]
pub fn clone_profile_with_hook<F>(
    engine: &Engine,
    profile_id: &str,
    new_name: &str,
    before_publish: F,
) -> Result<ProfileInfo, String>
where
    F: FnOnce(&Path) -> Result<(), String>,
{
    clone_profile_from_paths_with_hook(&engine.paths, profile_id, new_name, None, before_publish)
}

pub fn clone_profile_from_paths_with_hook<F>(
    paths: &DiscoveredPaths,
    profile_id: &str,
    new_name: &str,
    cancel: Option<&AtomicBool>,
    before_publish: F,
) -> Result<ProfileInfo, String>
where
    F: FnOnce(&Path) -> Result<(), String>,
{
    check_cancelled(cancel)?;
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err("New profile name cannot be empty.".into());
    }
    let source = discover_profiles(paths)
        .into_iter()
        .find(|p| profile_id_matches(&p.id, profile_id, paths.active_game))
        .ok_or_else(|| "Profile not found.".to_string())?;
    if source.storage_type != "local" {
        return Err("Only local profiles can be cloned safely.".into());
    }
    let src_sii = Path::new(&source.profile_sii_path);
    let src_dir = src_sii
        .parent()
        .ok_or_else(|| "Invalid source profile path.".to_string())?;
    let src_dir_meta = fs::symlink_metadata(src_dir).map_err(|e| e.to_string())?;
    if is_symlink_or_reparse_meta(&src_dir_meta) || !src_dir_meta.file_type().is_dir() {
        return Err(
            "Refusing to clone profile whose source directory is a symlink or reparse point."
                .into(),
        );
    }
    let src_sii_meta = fs::symlink_metadata(src_sii).map_err(|e| e.to_string())?;
    if is_symlink_or_reparse_meta(&src_sii_meta) || !src_sii_meta.file_type().is_file() {
        return Err(
            "Refusing to clone profile whose profile.sii is a symlink or reparse point.".into(),
        );
    }
    let profiles_root = src_dir
        .parent()
        .ok_or_else(|| "Invalid profiles directory.".to_string())?;
    let new_hex = hex_encode_lower(trimmed.as_bytes());
    let dest_dir = profiles_root.join(&new_hex);
    if dest_dir.symlink_metadata().is_ok() {
        return Err(format!(
            "A profile folder for \"{trimmed}\" already exists."
        ));
    }

    let raw_sii = fs::read(src_sii).map_err(|e| e.to_string())?;
    let src_sii_hash_before = sha256_bytes(&raw_sii);
    let dec = decrypt_sii_bytes(&raw_sii)?;
    let src_parsed = parse_profile_sii(&dec.text);
    let renamed_sii = rewrite_profile_name(&dec.text, trimmed)?;

    // Stage outside the enumerated `profiles/` directory on the same volume so an
    // interrupted clone can NEVER leave a partial profile visible to ETS2/ATS or ALL TS Mod Manager.
    let docs_root = profiles_root.parent().unwrap_or(profiles_root);
    let staging_root = docs_root.join(".haulpack_clone_staging");
    if let Ok(meta) = fs::symlink_metadata(&staging_root) {
        if is_symlink_or_reparse_meta(&meta) || !meta.file_type().is_dir() {
            return Err(
                "Clone staging directory is a symlink, reparse point, or non-directory; aborting for safety."
                    .into(),
            );
        }
        cleanup_orphan_clone_staging(docs_root);
    }
    fs::create_dir_all(&staging_root).map_err(|e| e.to_string())?;
    let canon_profiles = fs::canonicalize(profiles_root).map_err(|e| e.to_string())?;
    let canon_staging = fs::canonicalize(&staging_root).map_err(|e| e.to_string())?;
    if canon_staging.starts_with(&canon_profiles) {
        return Err("Clone staging directory resolved inside profiles directory; aborting.".into());
    }
    let stage_dir = staging_root.join(format!("clone_{new_hex}_{}", Uuid::new_v4()));
    fs::create_dir(&stage_dir).map_err(|e| e.to_string())?;
    let _active_guard = ActiveStagingGuard::register(
        fs::canonicalize(&stage_dir).unwrap_or_else(|_| stage_dir.clone()),
    );

    let publish_res = (|| -> Result<(), String> {
        let mut src_manifest = BTreeMap::new();
        copy_dir_contents_with_manifest(
            src_dir,
            &stage_dir,
            Path::new(""),
            &mut src_manifest,
            cancel,
        )?;
        check_cancelled(cancel)?;
        write_bytes_atomic(&stage_dir.join("profile.sii"), renamed_sii.as_bytes())?;
        validate_staged_profile_clone(
            &stage_dir,
            trimmed,
            src_parsed.active_mods.len(),
            &src_manifest,
        )?;
        before_publish(&stage_dir)?;
        check_cancelled(cancel)?;
        // Verify full source snapshot immutability (root profile.sii AND every nested file/save)
        // right before atomic publish so concurrent game writes or deletions abort cleanly.
        let src_sii_hash_after = sha256_file(src_sii)?;
        if src_sii_hash_after != src_sii_hash_before {
            return Err(
                "Source profile.sii changed while cloning was in progress; aborting to avoid inconsistent snapshot."
                    .into(),
            );
        }
        let mut live_src_manifest = BTreeMap::new();
        collect_tree_manifest(src_dir, Path::new(""), &mut live_src_manifest)?;
        if live_src_manifest != src_manifest {
            return Err(
                "Source profile files or nested saves changed while cloning was in progress; aborting to avoid inconsistent snapshot."
                    .into(),
            );
        }
        check_cancelled(cancel)?;
        fs::create_dir_all(profiles_root).map_err(|e| e.to_string())?;
        rename_dir_no_replace(&stage_dir, &dest_dir, trimmed)?;
        Ok(())
    })();

    if let Err(err) = publish_res {
        let _ = fs::remove_dir_all(&stage_dir);
        let _ = fs::remove_dir(&staging_root);
        return Err(err);
    }
    let _ = fs::remove_dir(&staging_root);

    discover_profiles(paths)
        .into_iter()
        .find(|p| p.hex_name.eq_ignore_ascii_case(&new_hex))
        .ok_or_else(|| "Cloned profile created, but could not reload it.".into())
}

pub(crate) fn hex_encode_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn sha256_file(path: &Path) -> Result<[u8; 32], String> {
    let mut f = File::open(path)
        .map_err(|e| format!("Failed opening {} for hash check: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("Failed reading {} for hash check: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn is_root_profile_sii(rel: &Path) -> bool {
    rel.parent()
        .map(|p| p.as_os_str().is_empty())
        .unwrap_or(true)
        && rel
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("profile.sii"))
            .unwrap_or(false)
}

/// Copies a file in a single streaming pass while computing its SHA-256 digest inline,
/// eliminating a redundant read pass and ensuring the recorded manifest hash matches the exact
/// bytes written to staging.
fn copy_file_with_sha256(
    src: &Path,
    dst: &Path,
    expected_len: u64,
    cancel: Option<&AtomicBool>,
) -> Result<[u8; 32], String> {
    let mut reader = File::open(src)
        .map_err(|e| format!("Failed opening {} for clone copy: {e}", src.display()))?;
    let mut writer = File::create(dst)
        .map_err(|e| format!("Failed creating staged file {}: {e}", dst.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut copied: u64 = 0;
    loop {
        check_cancelled(cancel)?;
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Failed reading {} during clone copy: {e}", src.display()))?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Failed writing staged file {}: {e}", dst.display()))?;
        hasher.update(&buf[..n]);
        copied += n as u64;
    }
    writer
        .sync_all()
        .map_err(|e| format!("Failed syncing staged file {}: {e}", dst.display()))?;
    if copied != expected_len {
        return Err(format!(
            "Incomplete copy for {} (expected {expected_len} bytes, copied {copied} bytes).",
            src.display()
        ));
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

fn copy_dir_contents_with_manifest(
    src: &Path,
    dst: &Path,
    rel_prefix: &Path,
    manifest: &mut BTreeMap<PathBuf, [u8; 32]>,
    cancel: Option<&AtomicBool>,
) -> Result<(), String> {
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        check_cancelled(cancel)?;
        let entry = entry.map_err(|e| e.to_string())?;
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| format!("Failed reading metadata for {}: {e}", src_path.display()))?;
        if is_symlink_or_reparse_meta(&meta) {
            return Err(format!(
                "Refusing to clone profile containing symlink or reparse point: {}",
                src_path.display()
            ));
        }
        let rel = rel_prefix.join(entry.file_name());
        let target = dst.join(entry.file_name());
        if meta.file_type().is_dir() {
            fs::create_dir(&target).map_err(|e| e.to_string())?;
            copy_dir_contents_with_manifest(&src_path, &target, &rel, manifest, cancel)?;
        } else if meta.file_type().is_file() {
            let hash = copy_file_with_sha256(&src_path, &target, meta.len(), cancel)?;
            if !is_root_profile_sii(&rel) {
                manifest.insert(rel, hash);
            }
        }
    }
    Ok(())
}

fn collect_tree_manifest(
    root: &Path,
    rel_prefix: &Path,
    manifest: &mut BTreeMap<PathBuf, [u8; 32]>,
) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if is_symlink_or_reparse_meta(&meta) {
            return Err(format!(
                "Refusing to clone profile containing symlink or reparse point: {}",
                path.display()
            ));
        }
        let rel = rel_prefix.join(entry.file_name());
        if meta.file_type().is_dir() {
            collect_tree_manifest(&path, &rel, manifest)?;
        } else if meta.file_type().is_file() && !is_root_profile_sii(&rel) {
            let hash = sha256_file(&path)?;
            manifest.insert(rel, hash);
        }
    }
    Ok(())
}

fn validate_plaintext_sii_structure(path: &Path, text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if !trimmed.contains("SiiNunit")
        || !trimmed.contains('{')
        || !trimmed.contains('}')
        || !trimmed.contains(':')
    {
        return Err(format!(
            "Staged clone validation failed: malformed or truncated plaintext SII structure in {}",
            path.display()
        ));
    }
    Ok(())
}

fn validate_bsii_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < MIN_BSII_BYTES {
        return Err(format!(
            "Staged clone validation failed: truncated BSII save {} ({} bytes < {MIN_BSII_BYTES})",
            path.display(),
            bytes.len()
        ));
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version == 0 || version > MAX_BSII_VERSION {
        return Err(format!(
            "Staged clone validation failed: unsupported BSII version {version} in {}",
            path.display()
        ));
    }
    let payload_has_data = bytes[8..].iter().any(|&b| b != 0);
    if !payload_has_data {
        return Err(format!(
            "Staged clone validation failed: empty/zeroed BSII body in {}",
            path.display()
        ));
    }
    Ok(())
}

fn validate_scs_save_sii(path: &Path, is_info_sii: bool) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let len = meta.len();
    if len == 0 {
        return Err(format!(
            "Staged clone validation failed: empty nested save {}",
            path.display()
        ));
    }
    if len as usize > MAX_SAVE_DECRYPT_VERIFY_BYTES {
        let mut f = File::open(path).map_err(|e| e.to_string())?;
        let mut head = [0u8; 512];
        let n = f.read(&mut head).map_err(|e| e.to_string())?;
        let slice = &head[..n];
        if slice.starts_with(b"BSII") {
            return validate_bsii_bytes(path, slice);
        }
        if slice.starts_with(b"ScsC") {
            if len < MIN_SCSC_BYTES as u64 || !(len - SCSC_HEADER_LEN as u64).is_multiple_of(16) {
                return Err(format!(
                    "Staged clone validation failed: malformed ScsC save {}",
                    path.display()
                ));
            }
            return Ok(());
        }
        let text =
            String::from_utf8_lossy(slice.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(slice));
        if !text.contains("SiiNunit") || !text.contains('{') {
            return Err(format!(
                "Staged clone validation failed: unrecognized large save header in {}",
                path.display()
            ));
        }
        return Ok(());
    }

    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.starts_with(b"BSII") {
        validate_bsii_bytes(path, &bytes)
    } else if bytes.starts_with(b"ScsC") {
        if bytes.len() < MIN_SCSC_BYTES || !(bytes.len() - SCSC_HEADER_LEN).is_multiple_of(16) {
            return Err(format!(
                "Staged clone validation failed: malformed or header-only ScsC save {}",
                path.display()
            ));
        }
        // ETS2/ATS default g_save_format "0" writes ScsC-encrypted BSII binary saves (game.sii)
        // as well as ScsC-encrypted plaintext SiiNunit saves (info.sii / g_save_format "1").
        // Use bounded header preview inflation (4 KiB) so large >32 MiB uncompressed BSII saves
        // validate cleanly without tripping the 32 MiB text-editing safety cap.
        let (preview, _declared_size, reached_eof) = decrypt_scsc_header_preview(&bytes, 4096)
            .map_err(|e| {
                format!(
                    "Staged clone validation failed decrypting nested save {}: {e}",
                    path.display()
                )
            })?;
        if preview.starts_with(b"BSII") {
            validate_bsii_bytes(path, &preview)
        } else {
            let trimmed = preview
                .strip_prefix(&[0xEF, 0xBB, 0xBF])
                .unwrap_or(&preview);
            let text = String::from_utf8_lossy(trimmed);
            if reached_eof {
                if is_info_sii || !text.trim().is_empty() {
                    validate_plaintext_sii_structure(path, &text)
                } else {
                    Err(format!(
                        "Staged clone validation failed: empty decrypted ScsC save {}",
                        path.display()
                    ))
                }
            } else {
                let t = text.trim();
                if !t.contains("SiiNunit") || !t.contains('{') || !t.contains(':') {
                    return Err(format!(
                        "Staged clone validation failed: malformed large plaintext ScsC save {}",
                        path.display()
                    ));
                }
                Ok(())
            }
        }
    } else {
        let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        let text = String::from_utf8_lossy(trimmed);
        validate_plaintext_sii_structure(path, &text)
    }
}

fn validate_staged_profile_clone(
    stage_dir: &Path,
    expected_name: &str,
    expected_mod_count: usize,
    src_manifest: &BTreeMap<PathBuf, [u8; 32]>,
) -> Result<(), String> {
    let staged_sii = stage_dir.join("profile.sii");
    let raw = fs::read(&staged_sii)
        .map_err(|e| format!("Staged clone validation failed reading profile.sii: {e}"))?;
    let dec = decrypt_sii_bytes(&raw)
        .map_err(|e| format!("Staged clone validation failed decoding profile.sii: {e}"))?;
    let parsed = parse_profile_sii(&dec.text);
    if parsed.profile_name != expected_name {
        return Err(format!(
            "Staged clone validation failed: profile_name mismatch (got {:?}, expected {:?}).",
            parsed.profile_name, expected_name
        ));
    }
    if parsed.active_mods.len() != expected_mod_count {
        return Err(format!(
            "Staged clone validation failed: active_mods count mismatch (got {}, expected {}).",
            parsed.active_mods.len(),
            expected_mod_count
        ));
    }

    // Verify 1-to-1 file set and SHA-256 copy integrity between source and staging trees.
    let mut staged_manifest = BTreeMap::new();
    collect_tree_manifest(stage_dir, Path::new(""), &mut staged_manifest)?;
    if staged_manifest != *src_manifest {
        return Err(
            "Staged clone validation failed: copied file manifest/SHA-256 differs from source."
                .into(),
        );
    }

    // Validate every nested save's info.sii and game.sii structure.
    for rel in staged_manifest.keys() {
        let mut comps = rel.components();
        let in_save = comps
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .map(|s| s.eq_ignore_ascii_case("save"))
            .unwrap_or(false);
        if !in_save {
            continue;
        }
        let Some(fname) = rel.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if fname.eq_ignore_ascii_case("info.sii") {
            validate_scs_save_sii(&stage_dir.join(rel), true)?;
        } else if fname.eq_ignore_ascii_case("game.sii") {
            validate_scs_save_sii(&stage_dir.join(rel), false)?;
        }
    }
    Ok(())
}

fn rename_dir_no_replace(src: &Path, dst: &Path, profile_label: &str) -> Result<(), String> {
    if dst.symlink_metadata().is_ok() {
        return Err(format!(
            "A profile folder for \"{profile_label}\" already exists."
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }

        let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } != 0;
        if !ok {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(80) | Some(183))
                || err.kind() == io::ErrorKind::AlreadyExists
                || dst.symlink_metadata().is_ok()
            {
                return Err(format!(
                    "A profile folder for \"{profile_label}\" already exists."
                ));
            }
            return Err(format!("Failed to publish cloned profile: {err}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists || dst.symlink_metadata().is_ok() {
                format!("A profile folder for \"{profile_label}\" already exists.")
            } else {
                format!("Failed to publish cloned profile: {e}")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use crate::ets2::discovery::discover_ets2_paths;
    use crate::store::PackStore;
    use crate::types::{AppSettings, GameId, GamePathOverrides};

    fn make_clone_test_engine(tmp: &Path) -> (PathBuf, Engine) {
        let docs = tmp.join("ets2_docs");
        fs::create_dir_all(docs.join("mod")).unwrap();
        fs::create_dir_all(docs.join("ws")).unwrap();
        let store = PackStore::new(Some(tmp.join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(docs.join("mod").to_string_lossy().into_owned()),
                steam_workshop_dir: Some(docs.join("ws").to_string_lossy().into_owned()),
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let engine = Engine {
            store,
            paths,
            mods: Vec::new(),
            mods_by_id: HashMap::new(),
            internal_paths_by_pkg: HashMap::new(),
            scan_cache: HashMap::new(),
            verified_identities: HashMap::new(),
            scan_warnings: Vec::new(),
        };
        (docs, engine)
    }

    #[test]
    fn rejects_malformed_saves_and_mid_clone_nested_save_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let (docs, engine) = make_clone_test_engine(tmp.path());
        let prof_dir = docs.join("profiles").join("4d61696e");
        let save_slot = prof_dir.join("save").join("1");
        fs::create_dir_all(&save_slot).unwrap();
        let valid_profile = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n";
        let valid_game = "SiiNunit\n{\neconomy : _nameless.1 {\n}\n}\n";
        fs::write(prof_dir.join("profile.sii"), valid_profile).unwrap();

        // 1. All-zero 24-byte BSII stub info.sii must be rejected
        let mut zero_bsii = Vec::from(*b"BSII");
        zero_bsii.extend_from_slice(&2u32.to_le_bytes());
        zero_bsii.extend_from_slice(&[0u8; 16]);
        fs::write(save_slot.join("info.sii"), &zero_bsii).unwrap();
        fs::write(save_slot.join("game.sii"), valid_game).unwrap();
        assert!(engine
            .clone_profile("ets2:local:4d61696e", "ZeroBsii")
            .is_err());

        // 2. 56-byte header-only ScsC game.sii must be rejected
        let mut valid_bsii = Vec::from(*b"BSII");
        valid_bsii.extend_from_slice(&2u32.to_le_bytes());
        valid_bsii.extend_from_slice(&[0x11u8; 16]);
        fs::write(save_slot.join("info.sii"), &valid_bsii).unwrap();
        let mut hdr_only_scsc = Vec::from(*b"ScsC");
        hdr_only_scsc.extend_from_slice(&[0x22u8; 52]);
        fs::write(save_slot.join("game.sii"), &hdr_only_scsc).unwrap();
        assert!(engine
            .clone_profile("ets2:local:4d61696e", "HdrOnlyScsc")
            .is_err());

        // 3. Bare "SiiNunit" game.sii must be rejected
        fs::write(save_slot.join("game.sii"), b"SiiNunit").unwrap();
        assert!(engine
            .clone_profile("ets2:local:4d61696e", "BareSii")
            .is_err());

        // 4. Valid BSII info.sii + valid ScsC-wrapped BSII game.sii (real ETS2 default g_save_format 0) succeeds
        let scsc_bsii_game = crate::ets2::sii_crypto::encrypt_scsc_bytes_for_test(&valid_bsii);
        fs::write(save_slot.join("game.sii"), &scsc_bsii_game).unwrap();
        let cloned_scsc = engine
            .clone_profile("ets2:local:4d61696e", "ScscBsiiClone")
            .unwrap();
        assert_eq!(cloned_scsc.profile_name, "ScscBsiiClone");

        // 4b. Valid BSII info.sii + valid plaintext game.sii succeeds
        fs::write(save_slot.join("game.sii"), valid_game).unwrap();
        let cloned = engine
            .clone_profile("ets2:local:4d61696e", "ValidSaveClone")
            .unwrap();
        assert_eq!(cloned.profile_name, "ValidSaveClone");

        // 5. Mid-clone mutation of nested save/1/game.sii (while profile.sii is untouched) MUST abort!
        let res = clone_profile_with_hook(&engine, "ets2:local:4d61696e", "MutatedNested", |_| {
            fs::write(
                save_slot.join("game.sii"),
                "SiiNunit\n{\neconomy : _nameless.9 {\n}\n}\n",
            )
            .unwrap();
            Ok(())
        });
        assert!(
            res.is_err(),
            "Concurrent mutation of nested save/1/game.sii must abort publication"
        );
        assert!(!docs
            .join("profiles")
            .join(hex_encode_lower(b"MutatedNested"))
            .exists());

        // 6. Mid-clone deletion of a source file MUST abort publication!
        let extra = prof_dir.join("controls.sii");
        fs::write(&extra, b"SiiNunit\n{\nconfig : .c {}\n}\n").unwrap();
        let res_del = clone_profile_with_hook(&engine, "ets2:local:4d61696e", "DeletedSrc", |_| {
            fs::remove_file(&extra).unwrap();
            Ok(())
        });
        assert!(
            res_del.is_err(),
            "Deleting a source file mid-clone must abort publication"
        );

        // 7. Orphan cleanup enforces the 60s age gate, only removes clone_* dirs, and leaves unrelated files untouched
        let stage_root = docs.join(".haulpack_clone_staging");
        fs::create_dir_all(stage_root.join("clone_fresh_456")).unwrap();
        fs::write(stage_root.join("unrelated.txt"), b"keep").unwrap();
        cleanup_orphan_clone_staging(&docs);
        assert!(
            stage_root.join("clone_fresh_456").is_dir(),
            "Brand-new staging dir must NOT be deleted before 60s age gate"
        );
        cleanup_orphan_clone_staging_with_age(&docs, Duration::ZERO);
        assert!(!stage_root.join("clone_fresh_456").exists());
        assert!(stage_root.join("unrelated.txt").is_file());
    }

    #[test]
    fn clones_profile_with_large_scsc_bsii_save_over_32mib_inflated() {
        let tmp = tempfile::tempdir().unwrap();
        let (docs, engine) = make_clone_test_engine(tmp.path());
        let prof_dir = docs.join("profiles").join("4d61696e");
        let save_dir = prof_dir.join("save").join("autosave");
        fs::create_dir_all(&save_dir).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();
        fs::write(
            save_dir.join("info.sii"),
            crate::ets2::sii_crypto::encrypt_scsc_for_test(
                "SiiNunit\n{\nsave_container : _nameless.1 {\n name: \"Auto\"\n}\n}\n",
            ),
        )
        .unwrap();

        // Build a valid BSII save > 32 MiB uncompressed (34 MiB, highly compressible so < 50 KiB on disk)
        let mut big_bsii = vec![0x42u8; 34 * 1024 * 1024];
        big_bsii[0..4].copy_from_slice(b"BSII");
        big_bsii[4..8].copy_from_slice(&2u32.to_le_bytes());
        let enc_big_bsii = crate::ets2::sii_crypto::encrypt_scsc_bytes_for_test(&big_bsii);
        assert!(enc_big_bsii.len() < 1024 * 1024);
        fs::write(save_dir.join("game.sii"), enc_big_bsii).unwrap();

        let cloned = engine
            .clone_profile("ets2:local:4d61696e", "LargeSaveClone")
            .expect("Cloning profile with >32 MiB inflated ScsC BSII save must succeed");
        assert_eq!(cloned.profile_name, "LargeSaveClone");
    }

    #[test]
    fn clone_cancellation_aborts_before_publish_and_active_staging_is_protected() {
        use std::sync::{mpsc, Arc};

        let tmp = tempfile::tempdir().unwrap();
        let (docs, engine) = make_clone_test_engine(tmp.path());
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();

        let paths = engine.paths.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let cancel_bg = Arc::clone(&cancel);
        let docs_for_check = docs.clone();

        let handle = std::thread::spawn(move || {
            clone_profile_from_paths_with_hook(
                &paths,
                "ets2:local:4d61696e",
                "CancelledClone",
                Some(&cancel_bg),
                |stage_dir| {
                    let _ = entered_tx.send(());
                    // While paused inside active clone staging, orphan cleanup (even age 0!) MUST NOT delete stage_dir
                    cleanup_orphan_clone_staging_with_age(&docs_for_check, Duration::ZERO);
                    let survived = stage_dir.is_dir();
                    let _ = release_rx.recv_timeout(Duration::from_secs(5));
                    assert!(
                        survived,
                        "Active clone staging dir must be protected from orphan cleanup"
                    );
                    Ok(())
                },
            )
        });

        // Wait (with bounded timeout) until worker is paused right before publish, then cancel
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("Clone worker did not reach before_publish hook in time");
        cancel.store(true, Ordering::Relaxed);
        let _ = release_tx.send(());

        let err = handle.join().unwrap().unwrap_err();
        assert!(
            err.to_lowercase().contains("cancel"),
            "Expected cancellation error, got: {err}"
        );
        assert!(
            !docs
                .join("profiles")
                .join(hex_encode_lower(b"CancelledClone"))
                .exists(),
            "Cancelled clone worker must NEVER publish destination profile"
        );
        let stage_root = docs.join(".haulpack_clone_staging");
        let leftover = fs::read_dir(&stage_root)
            .ok()
            .map(|it| it.count())
            .unwrap_or(0);
        assert_eq!(leftover, 0, "Aborted clone staging dir must be cleaned up");
    }

    #[cfg(windows)]
    #[test]
    fn rejects_real_ntfs_directory_junction_inside_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let (docs, engine) = make_clone_test_engine(tmp.path());
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();
        let outside = tmp.path().join("outside_secret");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"secret").unwrap();
        let junction = prof_dir.join("linked_dir");

        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J should succeed in tempdir");

        let err = engine
            .clone_profile("ets2:local:4d61696e", "JunctionClone")
            .unwrap_err();
        assert!(
            err.to_lowercase().contains("reparse") || err.to_lowercase().contains("symlink"),
            "Expected reparse/symlink rejection, got: {err}"
        );
    }
}
