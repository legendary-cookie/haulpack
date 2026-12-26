use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crate::ets2::engine::Engine;
use crate::ets2::hashfs::{
    compute_full_dir_fingerprint_checked, compute_full_file_fingerprint_checked,
    is_valid_sha256_fingerprint, load_sha256_cache, save_sha256_cache, CachedSha256, DiskProbe,
    FileIdentity,
};
use crate::ets2::mod_scanner::{probe_mod_disk_state, CachedMod};
use crate::ets2::share_codec::{
    evaluate_item_verification, parse_shared_load_order, recompute_preview_readiness,
};
use crate::ets2::steam_api::WorkshopMeta;
use crate::types::{ArchiveType, ModInfo, Modpack, ShareImportPreview};

#[derive(Debug, Clone)]
pub struct HashJob {
    pub package_id: String,
    pub file_path: String,
    pub is_dir: bool,
    /// If `Some`, worker verifies live identity matches cached identity before skipping re-hash.
    pub expected_identity: Option<FileIdentity>,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub enum HashJobOutcome {
    /// Disk identity matches the already-verified cached identity; no re-hash required.
    Unchanged {
        file_path: String,
        identity: FileIdentity,
    },
    Computed {
        file_path: String,
        identity: FileIdentity,
        hash: String,
        /// Snapshotted immediately BEFORE hashing so a file hashed inside a Unix coarse-clock
        /// race window can NEVER be promoted to persistent cache if `apply_computed_hashes` runs
        /// after the 25 ms window expires.
        cacheable_at_start: bool,
    },
    Missing {
        file_path: String,
    },
    Unreadable {
        file_path: String,
        #[allow(dead_code)]
        reason: String,
    },
}

pub type HashJobResult = HashMap<String, HashJobOutcome>;

#[derive(Debug, Clone)]
pub struct EphemeralHash {
    pub file_path: String,
    pub identity: FileIdentity,
    pub hash: String,
}

/// Single authoritative disk availability check used across Apply, Diff, Share, and Paste.
/// For directory mods, requires at least one readable file inside (rejecting emptied directories
/// or directories with unreadable/symlinked descendants). For archive files, requires non-zero size.
pub fn check_mod_availability_on_disk(mod_info: &ModInfo) -> DiskProbe {
    let is_dir = mod_info.archive_type == ArchiveType::Directory;
    match probe_mod_disk_state(Path::new(&mod_info.file_path), is_dir) {
        DiskProbe::Present(id) if is_dir && id.file_count == 0 => DiskProbe::Missing,
        DiskProbe::Present(id) if !is_dir && id.size_bytes == 0 => {
            DiskProbe::Unreadable("Archive file is empty (0 bytes)".into())
        }
        other => other,
    }
}

/// Single shared hydration path called by both `Engine::new` and `Engine::refresh`.
pub fn hydrate_cached_fingerprints(
    data_dir: &Path,
    mods: &mut [ModInfo],
    scan_cache: &HashMap<String, CachedMod>,
    ws_cache: &HashMap<String, WorkshopMeta>,
) -> HashMap<String, FileIdentity> {
    let sha_cache = load_sha256_cache(data_dir);
    let mut verified_identities = HashMap::new();
    for m in mods.iter_mut() {
        if let Some(ref ws_id) = m.workshop_id {
            if let Some(meta) = ws_cache.get(ws_id) {
                if meta.time_updated > 0 {
                    m.workshop_updated_at = Some(meta.time_updated);
                }
            }
        }
        if let Some(cached) = sha_cache.get(&m.file_path) {
            if cached.identity.is_cacheable_now() && is_valid_sha256_fingerprint(&cached.hash) {
                let is_dir = m.archive_type == ArchiveType::Directory;
                let live_id = if is_dir {
                    match check_mod_availability_on_disk(m) {
                        DiskProbe::Present(id) => Some(id),
                        _ => None,
                    }
                } else {
                    scan_cache.get(&m.file_path).map(|c| c.identity.clone())
                };
                if let Some(id) = live_id {
                    if id.is_cacheable_now() && cached.identity == id {
                        m.content_fingerprint = Some(cached.hash.clone());
                        verified_identities.insert(m.file_path.clone(), id);
                    }
                }
            }
        }
    }
    verified_identities
}

/// Runs both disk probing AND (only if missing/stale/forced) full SHA-256 hashing on a worker thread,
/// avoiding expensive recursive directory walks on the UI thread.
pub fn run_hash_jobs(
    jobs: &[HashJob],
    progress: Option<&Arc<AtomicUsize>>,
    cancel: Option<&Arc<AtomicBool>>,
) -> HashJobResult {
    let mut out = HashMap::new();
    for job in jobs {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            break;
        }
        let p = Path::new(&job.file_path);
        let probe = match probe_mod_disk_state(p, job.is_dir) {
            DiskProbe::Present(id) if job.is_dir && id.file_count == 0 => DiskProbe::Missing,
            DiskProbe::Present(id) if !job.is_dir && id.size_bytes == 0 => {
                DiskProbe::Unreadable("Archive file is empty (0 bytes)".into())
            }
            other => other,
        };
        let outcome = match probe {
            DiskProbe::Missing => HashJobOutcome::Missing {
                file_path: job.file_path.clone(),
            },
            DiskProbe::Unreadable(reason) => HashJobOutcome::Unreadable {
                file_path: job.file_path.clone(),
                reason,
            },
            DiskProbe::Present(before_id) => {
                let cacheable_at_start = before_id.is_cacheable_now();
                if !job.force
                    && cacheable_at_start
                    && job.expected_identity.as_ref() == Some(&before_id)
                {
                    HashJobOutcome::Unchanged {
                        file_path: job.file_path.clone(),
                        identity: before_id,
                    }
                } else {
                    let hash_res = if job.is_dir {
                        compute_full_dir_fingerprint_checked(p)
                    } else {
                        compute_full_file_fingerprint_checked(p)
                    };
                    match hash_res {
                        Ok(hash) => match probe_mod_disk_state(p, job.is_dir) {
                            DiskProbe::Missing => HashJobOutcome::Missing {
                                file_path: job.file_path.clone(),
                            },
                            DiskProbe::Unreadable(reason) => HashJobOutcome::Unreadable {
                                file_path: job.file_path.clone(),
                                reason,
                            },
                            DiskProbe::Present(after_id)
                                if after_id == before_id
                                    && (!job.is_dir || after_id.file_count > 0) =>
                            {
                                HashJobOutcome::Computed {
                                    file_path: job.file_path.clone(),
                                    identity: after_id,
                                    hash,
                                    cacheable_at_start,
                                }
                            }
                            DiskProbe::Present(_) => HashJobOutcome::Unreadable {
                                file_path: job.file_path.clone(),
                                reason: "File metadata changed while hashing".into(),
                            },
                        },
                        Err(e) if e.kind() == io::ErrorKind::NotFound => HashJobOutcome::Missing {
                            file_path: job.file_path.clone(),
                        },
                        Err(e) => HashJobOutcome::Unreadable {
                            file_path: job.file_path.clone(),
                            reason: e.to_string(),
                        },
                    }
                }
            }
        };
        out.insert(job.package_id.clone(), outcome);
        if let Some(p_cnt) = progress {
            p_cnt.fetch_add(1, Ordering::Relaxed);
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    static LAST_REVALIDATE_DISK_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn revalidate_share_preview_against_disk(
    engine: &Engine,
    preview: &mut ShareImportPreview,
    ephemeral_fresh: Option<&HashMap<String, EphemeralHash>>,
    trust_worker_dir_state: bool,
) {
    #[cfg(test)]
    LAST_REVALIDATE_DISK_PROBES.with(|c| c.set(0));

    // Previews already blocked by duplicate or identity conflicts skip expensive disk probing
    // so large duplicate shares display their conflict warning immediately without I/O storms.
    if !preview.duplicate_conflicts.is_empty() || !preview.identity_conflicts.is_empty() {
        recompute_preview_readiness(
            preview,
            engine.paths.active_game,
            engine.paths.ets2_version.as_deref(),
        );
        return;
    }

    let mut probe_cache: HashMap<(String, bool), DiskProbe> = HashMap::new();

    for item in &mut preview.items {
        if item.status != "matched" {
            continue;
        }
        let Some(ref mut matched) = item.matched_mod else {
            continue;
        };
        let is_dir = matched.archive_type == ArchiveType::Directory;
        let use_worker_trust = trust_worker_dir_state && is_dir;
        let probe = if use_worker_trust {
            // Avoid redundant recursive directory walks on the UI thread immediately after the
            // background worker already probed enabled required directory mods. Disabled or
            // mp_optional directory mods are never walked on the UI thread either; any stale
            // fingerprint on them is stripped cleanly while readiness ignores them.
            let p = Path::new(&matched.file_path);
            if !p.is_dir() {
                DiskProbe::Missing
            } else if !item.enabled || item.mp_optional == Some(true) {
                DiskProbe::Unreadable(
                    "Disabled or optional directory mod not probed by worker".into(),
                )
            } else if let Some(id) = engine.verified_identities.get(&matched.file_path) {
                DiskProbe::Present(id.clone())
            } else if let Some(eh) = ephemeral_fresh
                .and_then(|map| map.get(&matched.package_id))
                .filter(|eh| eh.file_path == matched.file_path)
            {
                DiskProbe::Present(eh.identity.clone())
            } else {
                DiskProbe::Unreadable("Directory mod not verified by worker".into())
            }
        } else {
            let cache_key = (matched.file_path.clone(), false);
            if let Some(cached) = probe_cache.get(&cache_key) {
                cached.clone()
            } else {
                #[cfg(test)]
                LAST_REVALIDATE_DISK_PROBES.with(|c| c.set(c.get() + 1));
                let live = check_mod_availability_on_disk(matched);
                probe_cache.insert(cache_key, live.clone());
                live
            }
        };
        match probe {
            DiskProbe::Missing => {
                item.status = "missing".into();
                item.matched_mod = None;
                item.version_mismatch = false;
                item.fingerprint_mismatch = false;
                item.unverified = false;
            }
            DiskProbe::Unreadable(_) => {
                matched.content_fingerprint = None;
                let (vm, fm, unv) = evaluate_item_verification(
                    Some(matched),
                    item.expected_version.as_deref(),
                    item.expected_fingerprint.as_deref(),
                    item.enabled,
                    item.mp_optional,
                );
                item.version_mismatch = vm;
                item.fingerprint_mismatch = fm;
                item.unverified = unv;
            }
            DiskProbe::Present(live_id) => {
                let persistent_verified = live_id.is_cacheable_now()
                    && engine.verified_identities.get(&matched.file_path) == Some(&live_id);
                let ephemeral_match = ephemeral_fresh
                    .and_then(|map| map.get(&matched.package_id))
                    .filter(|eh| {
                        eh.file_path == matched.file_path
                            && eh.identity == live_id
                            && is_valid_sha256_fingerprint(&eh.hash)
                    });
                if let Some(eh) = ephemeral_match {
                    matched.content_fingerprint = Some(eh.hash.clone());
                    let (vm, fm, unv) = evaluate_item_verification(
                        Some(matched),
                        item.expected_version.as_deref(),
                        item.expected_fingerprint.as_deref(),
                        item.enabled,
                        item.mp_optional,
                    );
                    item.version_mismatch = vm;
                    item.fingerprint_mismatch = fm;
                    item.unverified = unv;
                } else if !persistent_verified
                    && matched
                        .content_fingerprint
                        .as_deref()
                        .map(is_valid_sha256_fingerprint)
                        .unwrap_or(false)
                {
                    matched.content_fingerprint = None;
                    let (vm, fm, unv) = evaluate_item_verification(
                        Some(matched),
                        item.expected_version.as_deref(),
                        item.expected_fingerprint.as_deref(),
                        item.enabled,
                        item.mp_optional,
                    );
                    item.version_mismatch = vm;
                    item.fingerprint_mismatch = fm;
                    item.unverified = unv;
                }
            }
        }
    }
    recompute_preview_readiness(
        preview,
        engine.paths.active_game,
        engine.paths.ets2_version.as_deref(),
    );
}

pub fn invalidate_all_fingerprints_for_ids(engine: &mut Engine, package_ids: &[String]) {
    if package_ids.is_empty() {
        return;
    }
    let mut sha_cache = load_sha256_cache(&engine.store.data_dir);
    let mut cache_dirty = false;
    let id_set: HashSet<&str> = package_ids.iter().map(String::as_str).collect();
    for pkg_id in &id_set {
        if let Some(m) = engine.mods_by_id.get_mut(*pkg_id) {
            engine.verified_identities.remove(&m.file_path);
            if sha_cache.remove(&m.file_path).is_some() {
                cache_dirty = true;
            }
            m.content_fingerprint = None;
        }
    }
    for m in &mut engine.mods {
        if id_set.contains(m.package_id.as_str()) {
            m.content_fingerprint = None;
        }
    }
    if cache_dirty {
        let _ = save_sha256_cache(&engine.store.data_dir, &sha_cache);
    }
}

pub fn invalidate_unavailable_or_stale_fingerprints(engine: &mut Engine, package_ids: &[String]) {
    if package_ids.is_empty() {
        return;
    }
    let mut sha_cache = load_sha256_cache(&engine.store.data_dir);
    let mut cache_dirty = false;
    let mut invalidated_pkgs: HashSet<String> = HashSet::new();

    for pkg_id in package_ids {
        let Some(m) = engine.mods_by_id.get(pkg_id) else {
            continue;
        };
        let file_path = m.file_path.clone();
        let should_invalidate = match check_mod_availability_on_disk(m) {
            DiskProbe::Missing | DiskProbe::Unreadable(_) => true,
            DiskProbe::Present(live_id) => {
                !live_id.is_cacheable_now()
                    || engine.verified_identities.get(&file_path) != Some(&live_id)
            }
        };
        if should_invalidate {
            invalidated_pkgs.insert(pkg_id.clone());
            engine.verified_identities.remove(&file_path);
            if sha_cache.remove(&file_path).is_some() {
                cache_dirty = true;
            }
            if let Some(sc) = engine.scan_cache.get_mut(&file_path) {
                sc.identity.identity_certain = false;
            }
        }
    }

    if !invalidated_pkgs.is_empty() {
        for pkg_id in &invalidated_pkgs {
            if let Some(m) = engine.mods_by_id.get_mut(pkg_id) {
                m.content_fingerprint = None;
            }
        }
        for m in &mut engine.mods {
            if invalidated_pkgs.contains(&m.package_id) {
                m.content_fingerprint = None;
            }
        }
    }
    if cache_dirty {
        let _ = save_sha256_cache(&engine.store.data_dir, &sha_cache);
    }
}

/// Builds background verification jobs WITHOUT performing recursive directory walks on the UI thread.
/// The worker thread probes disk identity and skips hashing when `expected_identity` matches and `!force`.
pub fn collect_async_verification_jobs(
    engine: &Engine,
    package_ids: &[String],
    force: bool,
) -> Vec<HashJob> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for pkg_id in package_ids {
        if !seen.insert(pkg_id.as_str()) {
            continue;
        }
        let Some(m) = engine.mods_by_id.get(pkg_id) else {
            continue;
        };
        let is_dir = m.archive_type == ArchiveType::Directory;
        let has_full = m
            .content_fingerprint
            .as_deref()
            .map(is_valid_sha256_fingerprint)
            .unwrap_or(false);
        let expected_identity = if !force && has_full {
            engine.verified_identities.get(&m.file_path).cloned()
        } else {
            None
        };
        jobs.push(HashJob {
            package_id: m.package_id.clone(),
            file_path: m.file_path.clone(),
            is_dir,
            expected_identity,
            force,
        });
    }
    jobs
}

pub fn collect_hash_jobs_for_ids_forced(
    engine: &Engine,
    package_ids: &[String],
    force: bool,
) -> Vec<HashJob> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for pkg_id in package_ids {
        if !seen.insert(pkg_id.as_str()) {
            continue;
        }
        let Some(m) = engine.mods_by_id.get(pkg_id) else {
            continue;
        };
        let is_dir = m.archive_type == ArchiveType::Directory;
        let has_full = m
            .content_fingerprint
            .as_deref()
            .map(is_valid_sha256_fingerprint)
            .unwrap_or(false);

        match check_mod_availability_on_disk(m) {
            DiskProbe::Missing | DiskProbe::Unreadable(_) => {
                if force || has_full || engine.verified_identities.contains_key(&m.file_path) {
                    jobs.push(HashJob {
                        package_id: m.package_id.clone(),
                        file_path: m.file_path.clone(),
                        is_dir,
                        expected_identity: None,
                        force: true,
                    });
                }
            }
            DiskProbe::Present(live_id) => {
                let verified_matches = live_id.is_cacheable_now()
                    && engine.verified_identities.get(&m.file_path) == Some(&live_id);
                if !force && has_full && verified_matches {
                    continue;
                }
                jobs.push(HashJob {
                    package_id: m.package_id.clone(),
                    file_path: m.file_path.clone(),
                    is_dir,
                    expected_identity: None,
                    force: true,
                });
            }
        }
    }
    jobs
}

pub fn apply_computed_hashes(
    engine: &mut Engine,
    computed: HashJobResult,
) -> HashMap<String, EphemeralHash> {
    let mut ephemeral_fresh = HashMap::new();
    if computed.is_empty() {
        return ephemeral_fresh;
    }
    let mut sha_cache = load_sha256_cache(&engine.store.data_dir);
    let mut cache_dirty = false;
    let mut updated_mods: HashMap<String, (String, Option<(FileIdentity, String)>)> =
        HashMap::new();

    for (pkg_id, outcome) in computed {
        match outcome {
            HashJobOutcome::Unchanged {
                file_path,
                identity,
            } => {
                // Confirmed unchanged on disk against verified identity; keep existing cached hash.
                if engine.verified_identities.get(&file_path) != Some(&identity) {
                    engine.verified_identities.remove(&file_path);
                    updated_mods.insert(pkg_id, (file_path, None));
                }
            }
            HashJobOutcome::Missing { file_path }
            | HashJobOutcome::Unreadable { file_path, .. } => {
                if sha_cache.remove(&file_path).is_some() {
                    cache_dirty = true;
                }
                engine.verified_identities.remove(&file_path);
                if let Some(sc) = engine.scan_cache.get_mut(&file_path) {
                    sc.identity.identity_certain = false;
                }
                updated_mods.insert(pkg_id, (file_path, None));
            }
            HashJobOutcome::Computed {
                file_path,
                identity,
                hash,
                cacheable_at_start,
            } => {
                // Worker already probed `before_id` -> hashed -> probed `after_id == before_id`
                // off the UI thread. Avoid redundant recursive directory walks on the UI thread:
                // verify regular files in O(1) and trust worker-verified directory identities if root exists.
                let valid_identity = if identity.is_dir {
                    identity.file_count > 0 && Path::new(&file_path).is_dir()
                } else {
                    identity.size_bytes > 0
                        && matches!(
                            probe_mod_disk_state(Path::new(&file_path), false),
                            DiskProbe::Present(ref live_id) if *live_id == identity
                        )
                };
                if valid_identity && is_valid_sha256_fingerprint(&hash) {
                    if cacheable_at_start && identity.is_cacheable_now() {
                        sha_cache.insert(
                            file_path.clone(),
                            CachedSha256 {
                                identity: identity.clone(),
                                hash: hash.clone(),
                            },
                        );
                        cache_dirty = true;
                        engine
                            .verified_identities
                            .insert(file_path.clone(), identity.clone());
                        updated_mods.insert(pkg_id, (file_path, Some((identity, hash))));
                    } else {
                        if sha_cache.remove(&file_path).is_some() {
                            cache_dirty = true;
                        }
                        engine.verified_identities.remove(&file_path);
                        ephemeral_fresh.insert(
                            pkg_id.clone(),
                            EphemeralHash {
                                file_path: file_path.clone(),
                                identity,
                                hash,
                            },
                        );
                        updated_mods.insert(pkg_id, (file_path, None));
                    }
                } else {
                    if sha_cache.remove(&file_path).is_some() {
                        cache_dirty = true;
                    }
                    engine.verified_identities.remove(&file_path);
                    if let Some(sc) = engine.scan_cache.get_mut(&file_path) {
                        sc.identity.identity_certain = false;
                    }
                    updated_mods.insert(pkg_id, (file_path, None));
                }
            }
        }
    }

    for (pkg_id, (expected_path, state)) in &updated_mods {
        if let Some(m) = engine.mods_by_id.get_mut(pkg_id) {
            if m.file_path == *expected_path {
                match state {
                    Some((id, hash)) => {
                        m.content_fingerprint = Some(hash.clone());
                        m.local_mtime_secs = id.mtime_secs;
                        m.size_bytes = id.size_bytes;
                    }
                    None => {
                        m.content_fingerprint = None;
                    }
                }
            }
        }
    }
    for m in &mut engine.mods {
        if let Some((expected_path, state)) = updated_mods.get(&m.package_id) {
            if m.file_path == *expected_path {
                match state {
                    Some((id, hash)) => {
                        m.content_fingerprint = Some(hash.clone());
                        m.local_mtime_secs = id.mtime_secs;
                        m.size_bytes = id.size_bytes;
                    }
                    None => {
                        m.content_fingerprint = None;
                    }
                }
            }
        }
    }
    if cache_dirty {
        let _ = save_sha256_cache(&engine.store.data_dir, &sha_cache);
    }
    ephemeral_fresh
}

#[allow(dead_code)]
pub fn compute_full_fingerprints_for_pack(engine: &mut Engine, pack: &Modpack) {
    let ids: Vec<String> = pack
        .items
        .iter()
        .filter(|i| i.enabled)
        .map(|i| i.package_id.clone())
        .collect();
    invalidate_unavailable_or_stale_fingerprints(engine, &ids);
    let jobs = collect_hash_jobs_for_ids_forced(engine, &ids, false);
    let computed = run_hash_jobs(&jobs, None, None);
    let ephemeral = apply_computed_hashes(engine, computed);
    // On Unix, files created/modified within the current coarse kernel clock tick (<25 ms)
    // remain ephemeral until ctime ages past the racy window so cached hashes cannot miss a
    // same-tick edit. Wait briefly and re-hash once so synchronous pack export callers receive
    // full verified SHA-256 fingerprints on newly-written files.
    #[cfg(unix)]
    if ephemeral.values().any(|eh| eh.identity.identity_certain) {
        std::thread::sleep(std::time::Duration::from_millis(30));
        let retry_jobs = collect_hash_jobs_for_ids_forced(engine, &ids, false);
        if !retry_jobs.is_empty() {
            let retry_computed = run_hash_jobs(&retry_jobs, None, None);
            let _ = apply_computed_hashes(engine, retry_computed);
        }
    }
    #[cfg(not(unix))]
    let _ = ephemeral;
}

#[allow(dead_code)]
pub fn parse_share_verified_forced(
    engine: &mut Engine,
    input: &str,
    force: bool,
) -> Result<ShareImportPreview, String> {
    let raw_preview = parse_shared_load_order(
        input,
        &engine.mods,
        engine.paths.active_game,
        engine.paths.ets2_version.as_deref(),
    )?;
    let referenced_ids: Vec<String> = raw_preview
        .items
        .iter()
        .filter(|it| it.enabled)
        .filter_map(|it| {
            it.matched_mod
                .as_ref()
                .map(|m| m.package_id.clone())
                .or_else(|| it.package_id.clone())
        })
        .collect();
    if force {
        invalidate_all_fingerprints_for_ids(engine, &referenced_ids);
    } else {
        invalidate_unavailable_or_stale_fingerprints(engine, &referenced_ids);
    }

    let initial = engine.parse_share(input)?;
    let need_ids: Vec<String> = initial
        .items
        .iter()
        .filter(|it| {
            it.enabled
                && it.status == "matched"
                && it.mp_optional != Some(true)
                && (force
                    || it
                        .expected_fingerprint
                        .as_deref()
                        .map(is_valid_sha256_fingerprint)
                        .unwrap_or(false))
        })
        .filter_map(|it| {
            it.matched_mod
                .as_ref()
                .map(|m| m.package_id.clone())
                .or_else(|| it.package_id.clone())
        })
        .collect();
    if !need_ids.is_empty() {
        let jobs = collect_hash_jobs_for_ids_forced(engine, &need_ids, force);
        if !jobs.is_empty() {
            let computed = run_hash_jobs(&jobs, None, None);
            let ephemeral = apply_computed_hashes(engine, computed);
            return engine.parse_share_with_ephemeral(input, Some(&ephemeral));
        }
    }
    Ok(initial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    use crate::ets2::discovery::discover_ets2_paths;
    use crate::ets2::hashfs::cityhash64;
    use crate::ets2::mod_scanner::scan_all_mods;
    use crate::store::PackStore;
    use crate::types::{
        AppSettings, ConvoyReadiness, GameId, GamePathOverrides, ModSource, ModpackItem,
    };

    #[test]
    fn unified_empty_directory_mod_fails_both_apply_and_convoy_verification() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let empty_ws = docs.join("ws");
        let unpacked = mod_dir.join("dir_pack");
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&unpacked).unwrap();
        fs::create_dir_all(&empty_ws).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            docs.join("game.log.txt"),
            "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2\n",
        )
        .unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();
        fs::write(
            unpacked.join("manifest.sii"),
            b"SiiNunit\n{\nmod_package : .m {\n display_name: \"Dir Pack\"\n package_version: \"1.0\"\n}\n}\n",
        )
        .unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(empty_ws.to_string_lossy().into_owned()),
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
        let mut engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Dir Pack".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "dir_pack".into(),
                display_name: "Dir Pack".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };

        engine.compute_full_fingerprints_for_pack(&pack);
        let share = engine.export_share(&pack).unwrap().share_code;
        assert!(engine.is_mod_available_on_disk("dir_pack"));
        assert_eq!(
            engine
                .parse_share_verified(&share)
                .unwrap()
                .convoy_readiness,
            ConvoyReadiness::Ready
        );

        // Empty the directory mod on disk (root dir still exists, 0 files inside)
        fs::remove_file(unpacked.join("manifest.sii")).unwrap();
        assert!(
            !engine.is_mod_available_on_disk("dir_pack"),
            "Emptied directory mod MUST fail Apply availability check"
        );
        assert!(
            engine
                .apply_profile("ets2:local:4d61696e", &pack, true)
                .is_err(),
            "Apply must refuse emptied directory mod"
        );
        assert_eq!(
            engine
                .parse_share_verified(&share)
                .unwrap()
                .convoy_readiness,
            ConvoyReadiness::NotReady,
            "Convoy verification must also mark emptied directory mod NotReady"
        );
    }

    fn build_synthetic_hashfs_v1(manifest_body: &[u8]) -> Vec<u8> {
        let root_listing = b"manifest.sii\n";
        let mut entries: Vec<(u64, u32, &[u8])> = vec![
            (cityhash64(b""), 1, root_listing),
            (cityhash64(b"manifest.sii"), 0, manifest_body),
        ];
        entries.sort_by_key(|e| e.0);

        let entry_table_offset = 32u64;
        let data_start = entry_table_offset + (entries.len() as u64 * 32);
        let mut out = Vec::new();
        out.extend_from_slice(b"SCS#");
        out.extend_from_slice(&1u16.to_le_bytes()); // version 1
        out.extend_from_slice(&0u16.to_le_bytes()); // salt
        out.extend_from_slice(b"CITY");
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry_table_offset.to_le_bytes());
        out.extend_from_slice(&[0u8; 8]); // padding

        let mut cursor = data_start;
        for (hash, flags, payload) in &entries {
            out.extend_from_slice(&hash.to_le_bytes());
            out.extend_from_slice(&cursor.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cursor += payload.len() as u64;
        }
        for (_, _, payload) in &entries {
            out.extend_from_slice(payload);
        }
        out
    }

    #[test]
    fn hashfs_archive_convoy_verification_reaches_ready_and_invalidates_on_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let make_env = |name: &str, body: &[u8]| -> (PathBuf, Engine) {
            let docs = tmp.path().join(format!("{name}_docs"));
            let mod_dir = docs.join("mod");
            let ws = docs.join("ws");
            fs::create_dir_all(&mod_dir).unwrap();
            fs::create_dir_all(&ws).unwrap();
            fs::write(
                docs.join("game.log.txt"),
                "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2\n",
            )
            .unwrap();
            let scs_path = mod_dir.join("hfs_truck.scs");
            fs::write(&scs_path, build_synthetic_hashfs_v1(body)).unwrap();

            let store = PackStore::new(Some(tmp.path().join(format!("{name}_data"))));
            let settings = AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                    steam_workshop_dir: Some(ws.to_string_lossy().into_owned()),
                },
                ..Default::default()
            };
            store.save_settings(settings.clone()).unwrap();
            let paths = discover_ets2_paths(&settings);
            let mut scan_cache = HashMap::new();
            let (mods, internal_paths_by_pkg, scan_warnings) =
                scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
            let mods_by_id = mods
                .iter()
                .map(|m| (m.package_id.clone(), m.clone()))
                .collect();
            (
                scs_path,
                Engine {
                    store,
                    paths,
                    mods,
                    mods_by_id,
                    internal_paths_by_pkg,
                    scan_cache,
                    verified_identities: HashMap::new(),
                    scan_warnings,
                },
            )
        };

        let m1 = b"SiiNunit\n{\nmod_package : .m {\n display_name: \"HFS Truck\"\n package_version: \"1.0\"\n}\n}\n";
        let m2 = b"SiiNunit\n{\nmod_package : .m {\n display_name: \"HFS Truck\"\n package_version: \"2.0\"\n}\n}\n";
        let (_, mut host) = make_env("host", m1);
        let (peer_path, mut peer) = make_env("peer", m1);

        let pack = Modpack {
            id: "hp1".into(),
            game: GameId::Ets2,
            name: "HFS Convoy".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "hfs_truck".into(),
                display_name: "HFS Truck".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };

        host.compute_full_fingerprints_for_pack(&pack);
        let code = host.export_share(&pack).unwrap().share_code;
        assert_eq!(
            peer.parse_share_verified(&code).unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // Mutate HashFS archive on peer -> must invalidate and report NotReady
        fs::write(&peer_path, build_synthetic_hashfs_v1(m2)).unwrap();
        peer.refresh();
        assert_eq!(
            peer.parse_share_verified(&code).unwrap().convoy_readiness,
            ConvoyReadiness::NotReady
        );

        // Truncating a scanned .scs archive to 0 bytes must fail BOTH Apply availability and Convoy Ready
        fs::write(&peer_path, b"").unwrap();
        assert!(
            !peer.is_mod_available_on_disk("hfs_truck"),
            "Zero-byte archive must fail Apply disk availability check"
        );
        assert_eq!(
            peer.parse_share_verified(&code).unwrap().convoy_readiness,
            ConvoyReadiness::NotReady
        );
    }

    #[test]
    fn large_duplicate_matched_directory_share_avoids_probe_and_description_amplification() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let mod_root = docs.join("mod").join("heavy_dir_mod");
        fs::create_dir_all(&mod_root).unwrap();
        let big_desc = "D".repeat(64 * 1024);
        fs::write(mod_root.join("description.txt"), &big_desc).unwrap();
        fs::write(
            mod_root.join("manifest.sii"),
            "SiiNunit\n{\nmod_package : .m {\n display_name: \"Heavy Dir\"\n package_version: \"1.0\"\n description_file: \"description.txt\"\n}\n}\n",
        )
        .unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let paths = crate::ets2::discovery::DiscoveredPaths {
            active_game: GameId::Ets2,
            ets2_docs_dir: Some(docs.clone()),
            local_mod_dir: Some(docs.join("mod")),
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
        };
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id: HashMap<String, ModInfo> = mods
            .iter()
            .cloned()
            .map(|m| (m.package_id.clone(), m))
            .collect();
        assert!(
            mods_by_id["heavy_dir_mod"].description.len() >= 1024,
            "Scanned directory mod should have populated description"
        );
        let engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        // 1. 5,000 enabled duplicate references -> 0 synchronous disk probes (blocked) + stripped descriptions
        let dup_items: Vec<&str> = vec![r#"{"packageId":"heavy_dir_mod","enabled":true}"#; 5_000];
        let dup_json = format!(
            r#"{{"game":"ets2","gameVersion":"1.62.4.2","items":[{}]}}"#,
            dup_items.join(",")
        );
        let prev_dup = engine.parse_share(&dup_json).unwrap();
        assert_eq!(prev_dup.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_dup.duplicate_conflicts.len(), 1);
        assert_eq!(prev_dup.duplicate_conflicts[0].rows.len(), 5_000);
        assert_eq!(
            LAST_REVALIDATE_DISK_PROBES.with(|c| c.get()),
            0,
            "Duplicate-blocked shares must skip synchronous disk probing"
        );
        assert!(
            prev_dup
                .items
                .iter()
                .all(|it| it.matched_mod.as_ref().unwrap().description.is_empty()),
            "Preview matched_mod must strip heavy descriptions to prevent memory amplification"
        );

        // 2. 1 enabled + 4,999 disabled copies -> probe_cache ensures AT MOST 1 filesystem probe
        let mut mixed_items = Vec::with_capacity(5_000);
        mixed_items.push(r#"{"packageId":"heavy_dir_mod","enabled":true}"#);
        mixed_items.resize(5_000, r#"{"packageId":"heavy_dir_mod","enabled":false}"#);
        let mixed_json = format!(
            r#"{{"game":"ets2","gameVersion":"1.62.4.2","items":[{}]}}"#,
            mixed_items.join(",")
        );
        let prev_mixed = engine.parse_share(&mixed_json).unwrap();
        assert!(prev_mixed.duplicate_conflicts.is_empty());
        assert_eq!(
            LAST_REVALIDATE_DISK_PROBES.with(|c| c.get()),
            1,
            "Probe cache must probe each distinct matched directory mod at most once per validation pass"
        );
    }

    #[test]
    fn non_cacheable_at_start_hash_never_persists_even_if_applied_after_window() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let mod_dir = docs.join("mod");
        fs::create_dir_all(&mod_dir).unwrap();
        let scs_path = mod_dir.join("racy_mod.scs");
        fs::write(&scs_path, build_synthetic_hashfs_v1(b"SiiNunit\n{\n}\n")).unwrap();
        #[cfg(unix)]
        std::thread::sleep(std::time::Duration::from_millis(35));

        let store = PackStore::new(Some(tmp.path().join("data")));
        let paths = crate::ets2::discovery::DiscoveredPaths {
            active_game: GameId::Ets2,
            ets2_docs_dir: Some(docs.clone()),
            local_mod_dir: Some(mod_dir.clone()),
            steam_workshop_dir: None,
            steam_userdata_dir: None,
            ets2_version: Some("1.62.4.2".into()),
        };
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id: HashMap<String, ModInfo> = mods
            .iter()
            .cloned()
            .map(|m| (m.package_id.clone(), m))
            .collect();
        let mut engine = Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            verified_identities: HashMap::new(),
            scan_warnings,
        };

        let DiskProbe::Present(live_id) = probe_mod_disk_state(&scs_path, false) else {
            panic!("expected present file");
        };
        let fake_hash =
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string();
        let mut res = HashMap::new();
        res.insert(
            "racy_mod".into(),
            HashJobOutcome::Computed {
                file_path: scs_path.to_string_lossy().into_owned(),
                identity: live_id,
                hash: fake_hash.clone(),
                cacheable_at_start: false,
            },
        );
        let ephemeral = apply_computed_hashes(&mut engine, res);
        assert!(
            ephemeral.contains_key("racy_mod"),
            "Non-cacheable-at-start hash must remain ephemeral"
        );
        assert!(
            engine.verified_identities.is_empty(),
            "Non-cacheable-at-start hash must not enter verified_identities"
        );
        assert!(
            load_sha256_cache(&engine.store.data_dir).is_empty(),
            "Non-cacheable-at-start hash must not persist to sha256_cache.json"
        );
    }
}
