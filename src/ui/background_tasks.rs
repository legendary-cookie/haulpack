use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::ets2::downloads::{scan_downloads_dir, DownloadCandidate};
use crate::ets2::engine::{run_hash_jobs, HashJobResult, UpdateCheckResult};
use crate::ets2::hashfs::DiskProbe;
use crate::ets2::mod_scanner::probe_mod_disk_state;
use crate::ets2::profile_clone::clone_profile_from_paths_cancellable;
use crate::ets2::server_packages::{package_validated_server_bundle, ServerExportValidation};
use crate::ets2::steam_api::{fetch_workshop_metadata, WorkshopMeta};
use crate::types::{ConvoyReadiness, GameId, Modpack, ProfileInfo};
use crate::ui::app::{CollectionResult, HaulPackApp};
use crate::ui::modals::ShareTab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VerifyPhase {
    Idle,
    Running,
    Cancelled,
}

pub(crate) struct BackgroundHashTask {
    pub rx: Receiver<HashJobResult>,
    pub progress: Arc<AtomicUsize>,
    pub total: usize,
    pub cancel: Arc<AtomicBool>,
    pub export_pack: Option<Modpack>,
    pub game: GameId,
    pub gen: u64,
}

pub(crate) type ServerBundleOutcome =
    Result<(ServerExportValidation, PathBuf), (Option<ServerExportValidation>, String)>;

pub(crate) struct ServerBundleTask {
    pub rx: Receiver<ServerBundleOutcome>,
    pub game: GameId,
    pub gen: u64,
}

pub(crate) struct CloneTask {
    pub rx: Receiver<Result<ProfileInfo, String>>,
    pub cancel: Arc<AtomicBool>,
    pub game: GameId,
    pub gen: u64,
    pub target_name: String,
}

/// Centralized coordinator owning all background task handles, generation counters,
/// modal focus tracking, and Paste verification lifecycle state.
pub(crate) struct AsyncCoordinator {
    pub downloads_rx: Option<Receiver<Vec<DownloadCandidate>>>,
    pub workshop_rx: Option<Receiver<HashMap<String, WorkshopMeta>>>,
    pub collection_rx: Option<Receiver<CollectionResult>>,
    pub update_check_rx: Option<Receiver<Result<UpdateCheckResult, String>>>,
    pub share_hash_task: Option<BackgroundHashTask>,
    pub paste_hash_task: Option<BackgroundHashTask>,
    pub server_bundle_task: Option<ServerBundleTask>,
    pub clone_task: Option<CloneTask>,
    pub share_export_gen: u64,
    pub server_export_gen: u64,
    pub paste_verify_gen: u64,
    pub clone_gen: u64,
    pub paste_phase: VerifyPhase,
    pub paste_dismissed_input: String,
    pub paste_checked_input: String,
    pub paste_reverify_pending: bool,
    pub share_reverify_pending: bool,
    pub was_focused: bool,
    pub last_modal_disk_check: Instant,
}

impl AsyncCoordinator {
    pub(crate) fn new(
        downloads_rx: Option<Receiver<Vec<DownloadCandidate>>>,
        workshop_rx: Option<Receiver<HashMap<String, WorkshopMeta>>>,
    ) -> Self {
        Self {
            downloads_rx,
            workshop_rx,
            collection_rx: None,
            update_check_rx: None,
            share_hash_task: None,
            paste_hash_task: None,
            server_bundle_task: None,
            clone_task: None,
            share_export_gen: 0,
            server_export_gen: 0,
            paste_verify_gen: 0,
            clone_gen: 0,
            paste_phase: VerifyPhase::Idle,
            paste_dismissed_input: String::new(),
            paste_checked_input: String::new(),
            paste_reverify_pending: false,
            share_reverify_pending: false,
            was_focused: true,
            last_modal_disk_check: Instant::now(),
        }
    }

    #[cfg(test)]
    pub(crate) fn default_idle() -> Self {
        Self::new(None, None)
    }

    pub(crate) fn cancel_share(&mut self) -> Option<BackgroundHashTask> {
        self.share_export_gen = self.share_export_gen.wrapping_add(1);
        self.share_reverify_pending = false;
        let task = self.share_hash_task.take();
        if let Some(ref t) = task {
            t.cancel.store(true, Ordering::Relaxed);
        }
        task
    }

    pub(crate) fn cancel_paste(&mut self, dismissed_input: Option<String>) {
        if let Some(task) = self.paste_hash_task.take() {
            task.cancel.store(true, Ordering::Relaxed);
        }
        self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
        self.paste_reverify_pending = false;
        match dismissed_input {
            Some(input) => {
                self.paste_dismissed_input = input;
                self.paste_phase = VerifyPhase::Cancelled;
            }
            None => {
                self.paste_dismissed_input.clear();
                self.paste_checked_input.clear();
                self.paste_phase = VerifyPhase::Idle;
            }
        }
    }

    pub(crate) fn bump_share_and_server(&mut self) -> u64 {
        self.share_export_gen = self.share_export_gen.wrapping_add(1);
        self.server_export_gen = self.server_export_gen.wrapping_add(1);
        self.share_export_gen
    }

    pub(crate) fn bump_server(&mut self) -> u64 {
        self.server_export_gen = self.server_export_gen.wrapping_add(1);
        self.server_export_gen
    }

    pub(crate) fn bump_paste(&mut self) -> u64 {
        self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
        self.paste_verify_gen
    }

    pub(crate) fn bump_clone(&mut self) -> u64 {
        self.clone_gen = self.clone_gen.wrapping_add(1);
        self.clone_gen
    }

    pub(crate) fn is_cloning(&self) -> Option<&str> {
        self.clone_task.as_ref().map(|t| t.target_name.as_str())
    }

    pub(crate) fn cancel_all_for_game_switch(&mut self) {
        let _ = self.cancel_share();
        self.cancel_paste(None);
        self.bump_server();
        self.bump_clone();
        self.server_bundle_task = None;
        if let Some(task) = self.clone_task.take() {
            task.cancel.store(true, Ordering::Relaxed);
        }
        self.downloads_rx = None;
        self.workshop_rx = None;
        self.collection_rx = None;
    }
}

impl HaulPackApp {
    pub(crate) fn spawn_downloads_scan(&mut self, ctx: &egui::Context) {
        if let Some(dl_dir) = dirs::download_dir() {
            let mods_snapshot = self.engine.mods_by_id.clone();
            let (tx, rx) = mpsc::channel();
            let ctx_wake = ctx.clone();
            self.scanning_downloads = true;
            std::thread::spawn(move || {
                let _ = tx.send(scan_downloads_dir(&dl_dir, &mods_snapshot));
                ctx_wake.request_repaint();
            });
            self.tasks.downloads_rx = Some(rx);
        } else {
            self.scanning_downloads = false;
        }
    }

    pub(crate) fn spawn_workshop_fetch(&mut self, ctx: &egui::Context) {
        if self.screenshot_out.is_some() {
            return;
        }
        let stale = self.engine.collect_stale_workshop_ids();
        if stale.is_empty() {
            self.tasks.workshop_rx = None;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_workshop_metadata(&stale));
            ctx_wake.request_repaint();
        });
        self.tasks.workshop_rx = Some(rx);
    }

    pub(crate) fn start_profile_clone(
        &mut self,
        ctx: &egui::Context,
        profile_id: String,
        new_name: String,
    ) {
        if let Some(active) = self.tasks.is_cloning() {
            self.notify(
                format!("Already cloning profile \"{active}\"; wait for it to finish."),
                true,
            );
            return;
        }
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            self.notify("New profile name cannot be empty.", true);
            return;
        }
        let paths = self.engine.paths.clone();
        let game = paths.active_game;
        let gen = self.tasks.bump_clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        let name_bg = trimmed.clone();
        std::thread::spawn(move || {
            let res = clone_profile_from_paths_cancellable(
                &paths,
                &profile_id,
                &name_bg,
                Some(&cancel_bg),
            );
            let _ = tx.send(res);
            ctx_wake.request_repaint();
        });
        self.profiles_state.cloning_name = Some(trimmed.clone());
        self.tasks.clone_task = Some(CloneTask {
            rx,
            cancel,
            game,
            gen,
            target_name: trimmed,
        });
    }

    pub(crate) fn start_share_hashing(&mut self, ctx: &egui::Context, pack: Modpack, force: bool) {
        let _ = self.tasks.cancel_share();
        if force {
            self.engine.refresh();
            self.sync_ui_from_engine(None, false);
        }
        let ids: Vec<String> = pack
            .items
            .iter()
            .filter(|i| i.enabled)
            .map(|i| i.package_id.clone())
            .collect();
        if force {
            self.engine.invalidate_all_fingerprints_for_ids(&ids);
        }
        // Build jobs purely from in-memory metadata; disk probing & hashing run off the UI thread.
        let jobs = self.engine.collect_async_verification_jobs(&ids, force);

        let export_dir = self
            .share_modal
            .server_export_dir
            .clone()
            .or_else(|| self.engine.paths.ets2_docs_dir.clone());
        self.share_modal.server_export_dir = export_dir.clone();
        self.share_modal.server_validation = export_dir
            .as_deref()
            .map(|d| self.engine.validate_server_export(d, &pack));
        self.share_modal.pack = Some(pack.clone());
        self.share_modal.pack_name = pack.name.clone();
        self.share_modal.open = true;

        // Always clear previous pack's export data unconditionally before starting a new export
        // so opening Share for Pack B can NEVER display or copy stale Pack A data while hashing.
        let share_gen = self.tasks.bump_share_and_server();
        self.share_modal.export_data = None;

        if jobs.is_empty() {
            self.share_modal.hashing_progress = None;
            match self.engine.export_share(&pack) {
                Ok(exp) => self.share_modal.export_data = Some(exp),
                Err(e) => self.notify(e, true),
            }
        } else {
            let total = jobs.len();
            let progress = Arc::new(AtomicUsize::new(0));
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let p_bg = Arc::clone(&progress);
            let c_bg = Arc::clone(&cancel);
            let ctx_wake = ctx.clone();
            std::thread::spawn(move || {
                let res = run_hash_jobs(&jobs, Some(&p_bg), Some(&c_bg));
                let _ = tx.send(res);
                ctx_wake.request_repaint();
            });
            self.share_modal.hashing_progress = Some((0, total));
            self.tasks.share_hash_task = Some(BackgroundHashTask {
                rx,
                progress,
                total,
                cancel,
                export_pack: Some(pack),
                game: self.engine.paths.active_game,
                gen: share_gen,
            });
        }
    }

    pub(crate) fn start_paste_hashing(
        &mut self,
        ctx: &egui::Context,
        need_ids: &[String],
        force: bool,
    ) {
        if let Some(task) = self.tasks.paste_hash_task.take() {
            task.cancel.store(true, Ordering::Relaxed);
        }
        // Build jobs purely from in-memory metadata; disk probing & hashing run off the UI thread.
        let jobs = self.engine.collect_async_verification_jobs(need_ids, force);
        if jobs.is_empty() {
            self.paste_modal.verifying_progress = None;
            self.tasks.paste_phase = VerifyPhase::Idle;
            return;
        }
        let total = jobs.len();
        let progress = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let p_bg = Arc::clone(&progress);
        let c_bg = Arc::clone(&cancel);
        let ctx_wake = ctx.clone();
        std::thread::spawn(move || {
            let res = run_hash_jobs(&jobs, Some(&p_bg), Some(&c_bg));
            let _ = tx.send(res);
            ctx_wake.request_repaint();
        });
        let gen = self.tasks.bump_paste();
        self.tasks.paste_phase = VerifyPhase::Running;
        self.paste_modal.verifying_progress = Some((0, total));
        self.tasks.paste_hash_task = Some(BackgroundHashTask {
            rx,
            progress,
            total,
            cancel,
            export_pack: None,
            game: self.engine.paths.active_game,
            gen,
        });
    }

    pub(crate) fn start_server_bundle_packaging(
        &mut self,
        ctx: &egui::Context,
        dir: PathBuf,
        pack: Modpack,
        dest: PathBuf,
    ) {
        if self.tasks.server_bundle_task.is_some() {
            return;
        }
        let mods_snapshot = self.engine.mods_by_id.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        self.share_modal.packaging_server_bundle = true;
        std::thread::spawn(move || {
            let out = match package_validated_server_bundle(&dir, &pack, &mods_snapshot, &dest) {
                Ok(val) => Ok((val, dest)),
                Err(e) => {
                    let reval = crate::ets2::server_packages::validate_server_packages_dir(
                        &dir,
                        &pack,
                        &mods_snapshot,
                    );
                    Err((Some(reval), e))
                }
            };
            let _ = tx.send(out);
            ctx_wake.request_repaint();
        });
        let gen = self.tasks.server_export_gen;
        self.tasks.server_bundle_task = Some(ServerBundleTask {
            rx,
            game: self.engine.paths.active_game,
            gen,
        });
    }

    pub(crate) fn cancel_paste_verify(&mut self) {
        self.tasks
            .cancel_paste(Some(self.paste_modal.input.clone()));
        self.paste_modal.verifying_progress = None;
        if let Some(ref mut prev) = self.paste_modal.preview {
            if prev.convoy_readiness == ConvoyReadiness::Ready {
                prev.convoy_readiness = ConvoyReadiness::PartiallyVerified;
            }
        }
    }

    /// Revalidates open Paste & Share modals automatically when the window regains focus
    /// or when a cheap per-file disk check detects a change while focused, preventing stale
    /// `Convoy Ready` badges without idle polling loops or banner flicker.
    pub(crate) fn check_open_modal_freshness(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        let regained_focus = focused && !self.tasks.was_focused;
        self.tasks.was_focused = focused;

        if !self.paste_modal.open && !self.share_modal.open {
            return;
        }

        // Schedule a future repaint while open & focused so idle disk mutations trigger automatically
        // even without user pointer/keyboard events.
        if focused && self.tasks.paste_hash_task.is_none() && self.tasks.share_hash_task.is_none() {
            ctx.request_repaint_after(Duration::from_secs(2));
        }

        // Returning focus clears a prior cancellation dismissal so disk changes are always re-checked.
        // If a Paste or Share worker is ALREADY running when focus returns, immediately invalidate
        // the in-flight generation and record a pending re-verification so earlier jobs computed
        // before the user switched away can NEVER publish a stale `Convoy Ready` result.
        if regained_focus {
            self.tasks.paste_dismissed_input.clear();
            if self.tasks.paste_phase == VerifyPhase::Cancelled {
                self.tasks.paste_phase = VerifyPhase::Idle;
            }
            if self.paste_modal.open {
                if let Some(ref mut preview) = self.paste_modal.preview {
                    let has_required_to_verify = !preview.game_mismatch
                        && preview
                            .items
                            .iter()
                            .any(|it| it.enabled && it.mp_optional != Some(true));
                    if has_required_to_verify && preview.convoy_readiness == ConvoyReadiness::Ready
                    {
                        preview.convoy_readiness = ConvoyReadiness::PartiallyVerified;
                    }
                }
                if let Some(old_task) = self.tasks.paste_hash_task.take() {
                    old_task.cancel.store(true, Ordering::Relaxed);
                    self.tasks.bump_paste();
                    self.paste_modal.verifying_progress = None;
                    self.tasks.paste_phase = VerifyPhase::Idle;
                    self.tasks.paste_reverify_pending = true;
                }
            }
            if self.share_modal.open && self.tasks.share_hash_task.is_some() {
                let _ = self.tasks.cancel_share();
                self.share_modal.hashing_progress = None;
                self.share_modal.export_data = None;
                self.tasks.share_reverify_pending = true;
            }
        }

        let periodic_due =
            focused && self.tasks.last_modal_disk_check.elapsed() >= Duration::from_secs(2);
        let pending_reverify =
            focused && (self.tasks.paste_reverify_pending || self.tasks.share_reverify_pending);
        if !regained_focus && !periodic_due && !pending_reverify {
            return;
        }
        self.tasks.last_modal_disk_check = Instant::now();

        // 1. Open Paste modal freshness check
        if self.paste_modal.open
            && self.tasks.paste_hash_task.is_none()
            && self.paste_modal.last_parsed_input == self.paste_modal.input
            && self.tasks.paste_dismissed_input != self.paste_modal.input
            && !self.paste_modal.input.trim().is_empty()
        {
            if let Some(ref prev) = self.paste_modal.preview {
                if !prev.game_mismatch {
                    let check_ids: Vec<String> = prev
                        .items
                        .iter()
                        .filter(|it| it.enabled && it.mp_optional != Some(true))
                        .filter_map(|it| {
                            it.matched_mod
                                .as_ref()
                                .map(|m| m.package_id.clone())
                                .or_else(|| it.package_id.clone())
                        })
                        .collect();

                    if !check_ids.is_empty() {
                        let must_reverify = regained_focus || self.tasks.paste_reverify_pending;
                        // Cheap per-file metadata/identity check (zero recursive directory walks,
                        // zero cache file reloads, and zero worker spawns when nothing changed).
                        // Periodic focused ticks catch single-file archive edits (including same-size
                        // sub-second edits via handle identity) and directory removal; nested edits
                        // inside unpacked directory mods are caught on window focus return or Force
                        // Full Verification.
                        let cheap_changed = !must_reverify
                            && prev.items.iter().any(|it| {
                                if !it.enabled
                                    || it.mp_optional == Some(true)
                                    || it.status != "matched"
                                {
                                    return false;
                                }
                                let Some(m) = it.matched_mod.as_ref() else {
                                    return false;
                                };
                                let p = Path::new(&m.file_path);
                                if m.archive_type == crate::types::ArchiveType::Directory {
                                    let has_verified =
                                        self.engine.verified_identities.contains_key(&m.file_path)
                                            || (!it.unverified && !it.fingerprint_mismatch);
                                    has_verified && !p.is_dir()
                                } else if let Some(prev_id) =
                                    self.engine.verified_identities.get(&m.file_path)
                                {
                                    match probe_mod_disk_state(p, false) {
                                        DiskProbe::Present(live_id) => {
                                            live_id.size_bytes == 0 || live_id != *prev_id
                                        }
                                        DiskProbe::Missing | DiskProbe::Unreadable(_) => true,
                                    }
                                } else if !it.unverified && !it.fingerprint_mismatch {
                                    // Verified via ephemeral/uncertain identity (no cached FileIdentity):
                                    // only re-trigger on missing/0-byte/size change to avoid idle loops.
                                    match std::fs::metadata(p) {
                                        Ok(meta) => meta.len() == 0 || meta.len() != m.size_bytes,
                                        Err(_) => true,
                                    }
                                } else {
                                    false
                                }
                            });
                        if must_reverify || cheap_changed {
                            // Immediately downgrade stale Convoy Ready so a green badge NEVER lingers
                            // while background revalidation runs or if the user cancels it.
                            if let Some(ref mut preview) = self.paste_modal.preview {
                                if preview.convoy_readiness == ConvoyReadiness::Ready {
                                    preview.convoy_readiness = ConvoyReadiness::PartiallyVerified;
                                }
                            }
                            self.tasks.paste_reverify_pending = false;
                            self.start_paste_hashing(ctx, &check_ids, false);
                        }
                    } else {
                        self.tasks.paste_reverify_pending = false;
                    }
                } else {
                    self.tasks.paste_reverify_pending = false;
                }
            }
        }

        // 2. Open Share modal freshness check (on focus return or pending focus reverify)
        if (regained_focus || self.tasks.share_reverify_pending)
            && self.share_modal.open
            && self.tasks.share_hash_task.is_none()
        {
            self.tasks.share_reverify_pending = false;
            if let Some(pack) = self
                .share_modal
                .pack
                .clone()
                .or_else(|| self.active_pack().cloned())
            {
                if self.share_modal.tab == ShareTab::ConvoyServer {
                    if let Some(ref dir) = self.share_modal.server_export_dir {
                        self.share_modal.server_validation =
                            Some(self.engine.validate_server_export(dir, &pack));
                    }
                }
                self.start_share_hashing(ctx, pack, false);
            }
        }
    }

    pub(crate) fn poll_background_tasks(&mut self, ctx: &egui::Context) {
        if let Some(ref rx) = self.tasks.downloads_rx {
            match rx.try_recv() {
                Ok(cands) => {
                    self.tasks.downloads_rx = None;
                    self.scanning_downloads = false;
                    self.downloads = cands;
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.downloads_rx = None;
                    self.scanning_downloads = false;
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.tasks.workshop_rx {
            match rx.try_recv() {
                Ok(meta) => {
                    self.tasks.workshop_rx = None;
                    if !meta.is_empty() {
                        self.engine.apply_fetched_workshop_meta(meta);
                        self.crash_log = self.engine.analyze_crash_log();
                        self.conflicts = self
                            .active_pack()
                            .map(|pk| self.engine.analyze_conflicts(pk));
                        ctx.request_repaint();
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.workshop_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.tasks.collection_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.tasks.collection_rx = None;
                    self.paste_modal.fetching_collection = false;
                    match res {
                        Ok((title, items)) => {
                            let text_lines: Vec<String> = items
                                .iter()
                                .enumerate()
                                .map(|(i, (id, name))| {
                                    format!(
                                        "#{} {} (https://steamcommunity.com/sharedfiles/filedetails/?id={})",
                                        i + 1,
                                        name,
                                        id
                                    )
                                })
                                .collect();
                            self.paste_modal.input = text_lines.join("\n");
                            self.paste_modal.last_parsed_input.clear();
                            self.paste_modal.new_name =
                                crate::ets2::share_codec::sanitize_single_line(&title);
                            self.notify(
                                format!("Fetched collection \"{title}\" ({} mods)", items.len()),
                                false,
                            );
                        }
                        Err(e) => {
                            self.paste_modal.parse_error = Some(e);
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.collection_rx = None;
                    self.paste_modal.fetching_collection = false;
                    self.paste_modal.parse_error =
                        Some("Steam Workshop fetch worker exited unexpectedly.".into());
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.tasks.update_check_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.tasks.update_check_rx = None;
                    self.settings_draft.checking_updates = false;
                    self.settings_draft.update_result = Some(res);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.update_check_rx = None;
                    self.settings_draft.checking_updates = false;
                    self.settings_draft.update_result =
                        Some(Err("Update check worker exited unexpectedly.".into()));
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.tasks.clone_task {
            match task.rx.try_recv() {
                Ok(res) => {
                    let finished = self.tasks.clone_task.take();
                    self.profiles_state.cloning_name = None;
                    if let Some(task) = finished {
                        if task.gen == self.tasks.clone_gen
                            && task.game == self.engine.paths.active_game
                        {
                            match res {
                                Ok(cloned) => {
                                    // Refresh only profiles & status (avoid unnecessary full mod rescan on UI thread)
                                    self.profiles = self.engine.profiles();
                                    self.status = self.engine.status();
                                    self.notify(
                                        format!("Cloned profile \"{}\"", cloned.profile_name),
                                        false,
                                    );
                                }
                                Err(e) => self.notify(e, true),
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.clone_task = None;
                    self.profiles_state.cloning_name = None;
                    self.notify("Profile clone worker exited unexpectedly.", true);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.tasks.server_bundle_task {
            match task.rx.try_recv() {
                Ok(res) => {
                    let finished = self.tasks.server_bundle_task.take();
                    self.share_modal.packaging_server_bundle = false;
                    if let Some(task) = finished {
                        if task.game == self.engine.paths.active_game {
                            let is_current_dir = task.gen == self.tasks.server_export_gen;
                            match res {
                                Ok((val, dest)) => {
                                    if is_current_dir {
                                        self.share_modal.server_validation = Some(val);
                                    }
                                    self.notify(
                                        format!("Packaged server bundle to {}", dest.display()),
                                        false,
                                    );
                                }
                                Err((reval, e)) => {
                                    if is_current_dir {
                                        if let Some(v) = reval {
                                            self.share_modal.server_validation = Some(v);
                                        }
                                    }
                                    self.notify(e, true);
                                }
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.server_bundle_task = None;
                    self.share_modal.packaging_server_bundle = false;
                    self.notify("Server bundle packaging worker exited unexpectedly.", true);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.tasks.share_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.share_modal.hashing_progress = Some((done, task.total));
            match task.rx.try_recv() {
                Ok(computed) => {
                    let finished = self.tasks.share_hash_task.take();
                    self.share_modal.hashing_progress = None;
                    if let Some(task) = finished {
                        if task.gen == self.tasks.share_export_gen
                            && task.game == self.engine.paths.active_game
                        {
                            let ephemeral = self.engine.apply_computed_hashes(computed);
                            if let Some(pack) = task.export_pack {
                                match self
                                    .engine
                                    .export_share_after_worker(&pack, Some(&ephemeral))
                                {
                                    Ok(exp) => {
                                        self.share_modal.export_data = Some(exp);
                                        self.share_modal.pack_name = pack.name;
                                    }
                                    Err(e) => self.notify(e, true),
                                }
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let finished = self.tasks.share_hash_task.take();
                    self.share_modal.hashing_progress = None;
                    if let Some(task) = finished {
                        if task.gen == self.tasks.share_export_gen
                            && task.game == self.engine.paths.active_game
                        {
                            if let Some(pack) = task.export_pack {
                                if let Ok(exp) = self.engine.export_share(&pack) {
                                    self.share_modal.export_data = Some(exp);
                                }
                            }
                            self.notify("Hashing worker exited unexpectedly.", true);
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.tasks.paste_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.paste_modal.verifying_progress = Some((done, task.total));
            match task.rx.try_recv() {
                Ok(computed) => {
                    let finished = self.tasks.paste_hash_task.take();
                    self.paste_modal.verifying_progress = None;
                    self.tasks.paste_phase = VerifyPhase::Idle;
                    if let Some(task) = finished {
                        if task.gen == self.tasks.paste_verify_gen
                            && task.game == self.engine.paths.active_game
                        {
                            let ephemeral = self.engine.apply_computed_hashes(computed);
                            self.paste_modal.last_parsed_input = self.paste_modal.input.clone();
                            if self.paste_modal.input.trim().is_empty() {
                                self.paste_modal.preview = None;
                                self.paste_modal.parse_error = None;
                            } else {
                                match self.engine.parse_share_after_worker(
                                    &self.paste_modal.input,
                                    Some(&ephemeral),
                                ) {
                                    Ok(prev) => {
                                        self.paste_modal.preview = Some(prev);
                                        self.paste_modal.parse_error = None;
                                    }
                                    Err(e) => {
                                        self.paste_modal.preview = None;
                                        self.paste_modal.parse_error = Some(e);
                                    }
                                }
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let finished = self.tasks.paste_hash_task.take();
                    self.paste_modal.verifying_progress = None;
                    self.tasks.paste_phase = VerifyPhase::Idle;
                    if let Some(task) = finished {
                        if task.gen == self.tasks.paste_verify_gen
                            && task.game == self.engine.paths.active_game
                        {
                            self.notify("Verification worker exited unexpectedly.", true);
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::io::Write;
    use std::time::{Duration, UNIX_EPOCH};

    use zip::write::SimpleFileOptions;

    use crate::ets2::discovery::discover_ets2_paths;
    use crate::ets2::engine::Engine;
    use crate::ets2::mod_scanner::scan_all_mods;
    use crate::store::PackStore;
    use crate::types::{AppSettings, GamePathOverrides, ModSource, ModpackItem};

    fn make_zip_mod(path: &Path, entry_name: &str, body: &[u8]) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .last_modified_time(zip::DateTime::default());
        zw.start_file("manifest.sii", opts).unwrap();
        zw.write_all(
            b"SiiNunit\n{\nmod_package : .p {\n display_name: \"Live Mod\"\n package_version: \"1.0\"\n}\n}\n",
        )
        .unwrap();
        zw.start_file(entry_name, opts).unwrap();
        zw.write_all(body).unwrap();
        zw.finish().unwrap();
    }

    fn make_engine(tmp: &Path, label: &str) -> Engine {
        let docs = tmp.join(format!("{label}_docs"));
        let mod_dir = docs.join("mod");
        let empty_ws = docs.join("ws");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&empty_ws).unwrap();
        fs::write(
            docs.join("game.log.txt"),
            "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2\n",
        )
        .unwrap();
        make_zip_mod(&mod_dir.join("live_mod.scs"), "test.sii", b"payload_12345");

        let store = PackStore::new(Some(tmp.join(format!("{label}_data"))));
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
        Engine {
            store,
            paths,
            mods,
            mods_by_id,
            internal_paths_by_pkg,
            scan_cache,
            verified_identities: HashMap::new(),
            scan_warnings,
        }
    }

    #[test]
    fn open_paste_modal_downgrades_convoy_ready_on_focus_return_after_disk_change() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "host");
        let peer = make_engine(tmp.path(), "peer");

        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Live Convoy".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "live_mod".into(),
                display_name: "Live Mod".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };
        host.compute_full_fingerprints_for_pack(&pack);
        let share_code = host.export_share(&pack).unwrap().share_code;

        let mut app = HaulPackApp::new_for_test(peer);
        let ctx = egui::Context::default();

        // Open Paste modal and let initial verification reach Convoy Ready
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        app.tasks.paste_checked_input = share_code.clone();
        app.paste_modal.preview = Some(app.engine.parse_share_verified(&share_code).unwrap());
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        let peer_mod_path = PathBuf::from(&app.engine.mods_by_id["live_mod"].file_path);

        // Scenario A: User edits file (same size, same second) externally while Paste modal stays open!
        let base_sec = 1_790_000_000u64;
        fs::OpenOptions::new()
            .write(true)
            .open(&peer_mod_path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::new(base_sec, 100_000_000))
            .unwrap();
        app.engine.refresh();
        app.paste_modal.preview = Some(app.engine.parse_share_verified(&share_code).unwrap());
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        make_zip_mod(&peer_mod_path, "best.sii", b"payload_12345");
        fs::OpenOptions::new()
            .write(true)
            .open(&peer_mod_path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::new(base_sec, 850_000_000))
            .unwrap();

        // Simulate window focus loss -> focus regain WITHOUT editing paste_modal.input
        let raw_blur = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let _ = ctx.run(raw_blur, |ctx| app.check_open_modal_freshness(ctx));

        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(raw_focus.clone(), |ctx| app.check_open_modal_freshness(ctx));

        // Pump background worker completion
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady,
            "Open Paste modal MUST automatically downgrade Ready -> NotReady on focus return after same-second edit"
        );

        // Scenario B: Restore identical mod, reach Ready again, then DELETE archive while Paste modal stays open
        make_zip_mod(&peer_mod_path, "test.sii", b"payload_12345");
        app.engine.refresh();
        app.paste_modal.preview = Some(app.engine.parse_share_verified(&share_code).unwrap());
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        fs::remove_file(&peer_mod_path).unwrap();

        let raw_blur2 = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let _ = ctx.run(raw_blur2, |ctx| app.check_open_modal_freshness(ctx));
        let _ = ctx.run(raw_focus, |ctx| app.check_open_modal_freshness(ctx));

        // Even BEFORE worker finishes, missing archive must IMMEDIATELY downgrade Ready!
        assert_ne!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady,
            "Open Paste modal MUST automatically downgrade Ready -> NotReady on focus return after archive removal"
        );
    }

    #[test]
    fn share_modal_clears_previous_pack_export_and_cancellation_downgrades_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "share_host");
        // Add a second distinct mod (`mod_b.scs`) so Pack A and Pack B have completely different content
        let mod_b_path =
            PathBuf::from(host.paths.local_mod_dir.as_ref().unwrap()).join("mod_b.scs");
        make_zip_mod(&mod_b_path, "b_only.sii", b"pack_b_payload");
        host.refresh();

        let mut app = HaulPackApp::new_for_test(host);
        let ctx = egui::Context::default();

        let pack_a = Modpack {
            id: "pack_a".into(),
            game: GameId::Ets2,
            name: "Pack A".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "live_mod".into(),
                display_name: "Live Mod".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };

        // Export Pack A completely
        app.start_share_hashing(&ctx, pack_a.clone(), false);
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.share_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let exp_a = app.share_modal.export_data.as_ref().unwrap();
        assert_eq!(app.share_modal.pack_name, "Pack A");
        assert!(exp_a.text_list.contains("Live Mod"));
        assert!(!exp_a.text_list.contains("Mod B"));

        // Now open Share for Pack B (distinct mod_b!) with force = false -> Pack A export MUST clear immediately
        let pack_b = Modpack {
            id: "pack_b".into(),
            game: GameId::Ets2,
            name: "Pack B".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "mod_b".into(),
                display_name: "Mod B".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("2.0".into()),
                note: None,
            }],
        };
        app.start_share_hashing(&ctx, pack_b, false);
        assert_eq!(app.share_modal.pack_name, "Pack B");
        assert!(
            app.share_modal.export_data.is_none(),
            "Previous Pack A export_data MUST be cleared while Pack B hashes"
        );
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.share_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let exp_b = app.share_modal.export_data.as_ref().unwrap();
        assert!(exp_b.text_list.contains("Pack B"));
        assert!(exp_b.text_list.contains("Mod B"));
        assert!(!exp_b.text_list.contains("Live Mod"));

        // Verify cancelling Paste verification via real `cancel_paste_verify()` handler downgrades Convoy Ready
        let share_code = exp_b.share_code.clone();
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        app.tasks.paste_checked_input = share_code.clone();
        app.paste_modal.preview = Some(app.engine.parse_share_verified(&share_code).unwrap());
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // Even while Ready (before focus change), cancelling verification via real handler MUST downgrade Ready
        app.cancel_paste_verify();
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::PartiallyVerified,
            "Real CancelPasteVerify handler must immediately downgrade Convoy Ready"
        );

        // Modify mod_b on disk; next focus loss + return MUST clear dismissal and re-verify to NotReady
        let mod_path = PathBuf::from(&app.engine.mods_by_id["mod_b"].file_path);
        make_zip_mod(&mod_path, "changed.sii", b"changed_data!");
        let raw_blur = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(raw_blur, |ctx| app.check_open_modal_freshness(ctx));
        let _ = ctx.run(raw_focus, |ctx| app.check_open_modal_freshness(ctx));
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady
        );
    }

    #[test]
    fn open_paste_modal_stays_idle_without_disk_changes_and_detects_in_place_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "idle_host");
        let mut peer = make_engine(tmp.path(), "idle_peer");
        // Add an optional cosmetic/sound archive mod (`opt_sound.scs`) on both sides so we prove
        // unhashed `mp_optional` mods do NOT trigger a 2s worker loop or Ready badge flicker.
        for eng in [&mut host, &mut peer] {
            let opt_path =
                PathBuf::from(eng.paths.local_mod_dir.as_ref().unwrap()).join("opt_sound.scs");
            make_zip_mod(&opt_path, "sound.sii", b"optional_sound_payload");
            eng.refresh();
            if let Some(m) = eng.mods_by_id.get_mut("opt_sound") {
                m.mp_optional = Some(true);
            }
            if let Some(m) = eng.mods.iter_mut().find(|m| m.package_id == "opt_sound") {
                m.mp_optional = Some(true);
            }
        }
        let pack = Modpack {
            id: "p_idle".into(),
            game: GameId::Ets2,
            name: "Idle Convoy".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                ModpackItem {
                    package_id: "live_mod".into(),
                    display_name: "Live Mod".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: Some("1.0".into()),
                    note: None,
                },
                ModpackItem {
                    package_id: "opt_sound".into(),
                    display_name: "Optional Sound".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: Some("1.0".into()),
                    note: None,
                },
            ],
        };
        host.compute_full_fingerprints_for_pack(&pack);
        let share_code = host.export_share(&pack).unwrap().share_code;

        let mut app = HaulPackApp::new_for_test(peer);
        let ctx = egui::Context::default();
        app.tasks.was_focused = true;
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        app.tasks.paste_checked_input = share_code.clone();
        // Hash ONLY the required mod (`live_mod`) — `opt_sound` stays unhashed (no verified_identities entry)
        let req_ids = vec!["live_mod".to_string()];
        let jobs = app.engine.collect_async_verification_jobs(&req_ids, false);
        let res = run_hash_jobs(&jobs, None, None);
        let eph = app.engine.apply_computed_hashes(res);
        app.paste_modal.preview = Some(
            app.engine
                .parse_share_after_worker(&share_code, Some(&eph))
                .unwrap(),
        );
        assert!(
            !app.engine
                .verified_identities
                .contains_key(&app.engine.mods_by_id["opt_sound"].file_path),
            "Optional mod should remain unhashed in verified_identities"
        );
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // 1. Periodic 2s tick while focused with NO disk change MUST NOT spawn a worker or flicker!
        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(5);
        let _ = ctx.run(raw_focus.clone(), |ctx| app.check_open_modal_freshness(ctx));
        assert!(
            app.tasks.paste_hash_task.is_none(),
            "Idle Paste modal must NOT spawn a background hashing worker when disk files are unchanged"
        );
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // 2. Edit archive on disk (size change) while remaining focused -> next 2s tick MUST detect & downgrade!
        let peer_mod_path = PathBuf::from(&app.engine.mods_by_id["live_mod"].file_path);
        make_zip_mod(&peer_mod_path, "edited.sii", b"longer_edited_payload_xyz");
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(5);
        let _ = ctx.run(raw_focus.clone(), |ctx| app.check_open_modal_freshness(ctx));
        assert!(
            app.tasks.paste_hash_task.is_some(),
            "Changed archive while focused must trigger background re-verification"
        );
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::PartiallyVerified
        );
        for _ in 0..50 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady
        );

        // 3. Subsequent 2s tick after settling on NotReady MUST stay quiet (zero looping!)
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(5);
        let _ = ctx.run(raw_focus, |ctx| app.check_open_modal_freshness(ctx));
        assert!(
            app.tasks.paste_hash_task.is_none(),
            "Settled NotReady modal must NOT loop workers on subsequent 2s ticks"
        );
    }

    #[test]
    fn unpacked_directory_mod_nested_edit_caught_on_focus_return() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "dir_host");
        let mut peer = make_engine(tmp.path(), "dir_peer");
        for eng in [&mut host, &mut peer] {
            let dir_mod =
                PathBuf::from(eng.paths.local_mod_dir.as_ref().unwrap()).join("unpacked_truck");
            fs::create_dir_all(dir_mod.join("def").join("vehicle")).unwrap();
            fs::write(
                dir_mod.join("manifest.sii"),
                "SiiNunit\n{\nmod_package : .p {\n display_name: \"Unpacked Truck\"\n package_version: \"1.0\"\n}\n}\n",
            )
            .unwrap();
            fs::write(
                dir_mod.join("def").join("vehicle").join("truck.sii"),
                "SiiNunit { a: 1 }\n",
            )
            .unwrap();
            eng.refresh();
        }
        let pack = Modpack {
            id: "p_dir".into(),
            game: GameId::Ets2,
            name: "Dir Convoy".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "unpacked_truck".into(),
                display_name: "Unpacked Truck".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };
        host.compute_full_fingerprints_for_pack(&pack);
        let share_code = host.export_share(&pack).unwrap().share_code;

        let mut app = HaulPackApp::new_for_test(peer);
        let ctx = egui::Context::default();
        app.tasks.was_focused = true;
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        app.tasks.paste_checked_input = share_code.clone();
        app.paste_modal.preview = Some(app.engine.parse_share_verified(&share_code).unwrap());
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // Edit a nested file inside the unpacked directory mod while staying focused:
        // periodic 2s tick intentionally avoids synchronous recursive UI-thread walks.
        let nested_file = PathBuf::from(&app.engine.mods_by_id["unpacked_truck"].file_path)
            .join("def")
            .join("vehicle")
            .join("truck.sii");
        fs::write(&nested_file, "SiiNunit { a: 999_tampered }\n").unwrap();
        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(5);
        let _ = ctx.run(raw_focus.clone(), |ctx| app.check_open_modal_freshness(ctx));
        assert!(app.tasks.paste_hash_task.is_none());

        // When focus leaves and returns, background re-verification MUST catch the nested edit!
        let raw_blur = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let _ = ctx.run(raw_blur, |ctx| app.check_open_modal_freshness(ctx));
        let _ = ctx.run(raw_focus, |ctx| app.check_open_modal_freshness(ctx));
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::PartiallyVerified
        );
        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady,
            "Nested file edit inside unpacked directory mod must downgrade to NotReady on focus return"
        );
    }

    #[test]
    fn async_profile_clone_completes_in_background_and_updates_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = make_engine(tmp.path(), "bg_clone");
        let docs = engine.paths.ets2_docs_dir.clone().unwrap();
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            prof_dir.join("profile.sii"),
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 0\n}\n}\n",
        )
        .unwrap();

        let mut app = HaulPackApp::new_for_test(engine);
        let ctx = egui::Context::default();
        assert!(!app.profiles.iter().any(|p| p.profile_name == "Async Copy"));
        assert!(app.profiles.iter().any(|p| p.id == "ets2:local:4d61696e"));

        app.start_profile_clone(&ctx, "ets2:local:4d61696e".into(), "Async Copy".into());
        assert_eq!(app.tasks.is_cloning(), Some("Async Copy"));
        assert_eq!(
            app.profiles_state.cloning_name.as_deref(),
            Some("Async Copy")
        );

        for _ in 0..100 {
            app.poll_background_tasks(&ctx);
            if app.tasks.clone_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.tasks.clone_task.is_none());
        assert!(app.profiles_state.cloning_name.is_none());
        assert!(
            app.profiles.iter().any(|p| p.profile_name == "Async Copy"),
            "Completed background clone must appear in refreshed profiles"
        );
    }

    #[test]
    fn async_coordinator_game_switch_cancels_all_tasks_and_bumps_generations() {
        let mut coord = AsyncCoordinator::default_idle();
        let share_cancel = Arc::new(AtomicBool::new(false));
        let paste_cancel = Arc::new(AtomicBool::new(false));
        let (_stx, srx) = mpsc::channel();
        let (_ptx, prx) = mpsc::channel();
        let (_btx, brx) = mpsc::channel();
        let (_ctx_tx, crx) = mpsc::channel();
        coord.share_hash_task = Some(BackgroundHashTask {
            rx: srx,
            progress: Arc::new(AtomicUsize::new(0)),
            total: 1,
            cancel: Arc::clone(&share_cancel),
            export_pack: None,
            game: GameId::Ets2,
            gen: 0,
        });
        coord.paste_hash_task = Some(BackgroundHashTask {
            rx: prx,
            progress: Arc::new(AtomicUsize::new(0)),
            total: 1,
            cancel: Arc::clone(&paste_cancel),
            export_pack: None,
            game: GameId::Ets2,
            gen: 0,
        });
        coord.server_bundle_task = Some(ServerBundleTask {
            rx: brx,
            game: GameId::Ets2,
            gen: 0,
        });
        let clone_cancel = Arc::new(AtomicBool::new(false));
        coord.clone_task = Some(CloneTask {
            rx: crx,
            cancel: Arc::clone(&clone_cancel),
            game: GameId::Ets2,
            gen: 0,
            target_name: "Clone".into(),
        });
        coord.paste_phase = VerifyPhase::Running;
        coord.paste_checked_input = "HAULPACK1:abc".into();
        coord.paste_dismissed_input = "HAULPACK1:abc".into();

        coord.cancel_all_for_game_switch();

        assert!(share_cancel.load(Ordering::Relaxed));
        assert!(paste_cancel.load(Ordering::Relaxed));
        assert!(clone_cancel.load(Ordering::Relaxed));
        assert!(coord.share_hash_task.is_none());
        assert!(coord.paste_hash_task.is_none());
        assert!(coord.server_bundle_task.is_none());
        assert!(coord.clone_task.is_none());
        assert_eq!(coord.share_export_gen, 1);
        assert_eq!(coord.server_export_gen, 1);
        assert_eq!(coord.paste_verify_gen, 1);
        assert_eq!(coord.clone_gen, 1);
        assert_eq!(coord.paste_phase, VerifyPhase::Idle);
        assert!(coord.paste_checked_input.is_empty());
        assert!(coord.paste_dismissed_input.is_empty());
    }

    #[test]
    fn focus_return_during_inflight_paste_worker_catches_earlier_dir_mod_edit() {
        use std::sync::Barrier;

        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "race_host");
        let mut peer = make_engine(tmp.path(), "race_peer");
        for eng in [&mut host, &mut peer] {
            let dir_mod = PathBuf::from(eng.paths.local_mod_dir.as_ref().unwrap()).join("dir_a");
            fs::create_dir_all(dir_mod.join("def")).unwrap();
            fs::write(
                dir_mod.join("manifest.sii"),
                "SiiNunit\n{\nmod_package : .p {\n display_name: \"Dir A\"\n package_version: \"1.0\"\n}\n}\n",
            )
            .unwrap();
            fs::write(dir_mod.join("def").join("cfg.sii"), "SiiNunit { v: 1 }\n").unwrap();
            eng.refresh();
        }
        let pack = Modpack {
            id: "p_race".into(),
            game: GameId::Ets2,
            name: "Race Convoy".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                ModpackItem {
                    package_id: "dir_a".into(),
                    display_name: "Dir A".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: Some("1.0".into()),
                    note: None,
                },
                ModpackItem {
                    package_id: "live_mod".into(),
                    display_name: "Live Mod".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: Some("1.0".into()),
                    note: None,
                },
            ],
        };
        host.compute_full_fingerprints_for_pack(&pack);
        let share_code = host.export_share(&pack).unwrap().share_code;

        let mut app = HaulPackApp::new_for_test(peer);
        let ctx = egui::Context::default();
        app.tasks.was_focused = true;
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        app.tasks.paste_checked_input = share_code.clone();
        app.paste_modal.preview = Some(app.engine.parse_share(&share_code).unwrap());

        // Simulate an in-flight worker that ALREADY hashed dir_a with its OLD content, then pauses
        // on a barrier before finishing live_mod (exact P2-R5-02 failure sequence!).
        let jobs = app
            .engine
            .collect_async_verification_jobs(&["dir_a".into(), "live_mod".into()], true);
        let job_a = jobs
            .iter()
            .find(|j| j.package_id == "dir_a")
            .unwrap()
            .clone();
        let job_b = jobs
            .iter()
            .find(|j| j.package_id == "live_mod")
            .unwrap()
            .clone();

        let after_a = Arc::new(Barrier::new(2));
        let release_b = Arc::new(Barrier::new(2));
        let after_a_bg = Arc::clone(&after_a);
        let release_b_bg = Arc::clone(&release_b);
        let old_cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let old_gen = app.tasks.bump_paste();
        std::thread::spawn(move || {
            let mut out = run_hash_jobs(&[job_a], None, None);
            after_a_bg.wait();
            release_b_bg.wait();
            out.extend(run_hash_jobs(&[job_b], None, None));
            let _ = tx.send(out);
        });
        app.tasks.paste_hash_task = Some(BackgroundHashTask {
            rx,
            progress: Arc::new(AtomicUsize::new(1)),
            total: 2,
            cancel: Arc::clone(&old_cancel),
            export_pack: None,
            game: GameId::Ets2,
            gen: old_gen,
        });

        // Wait until worker finished hashing dir_a, then edit nested file inside dir_a while blurred
        after_a.wait();
        let nested = PathBuf::from(&app.engine.mods_by_id["dir_a"].file_path)
            .join("def")
            .join("cfg.sii");
        fs::write(&nested, "SiiNunit { v: 999_edited_mid_flight }\n").unwrap();

        let raw_blur = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(raw_blur, |ctx| app.check_open_modal_freshness(ctx));
        // Focus returns WHILE the old worker is still blocked on job_b!
        let _ = ctx.run(raw_focus, |ctx| app.check_open_modal_freshness(ctx));

        assert!(
            old_cancel.load(Ordering::Relaxed),
            "Focus return during active verification must cancel the stale in-flight worker"
        );
        assert!(
            app.tasks.paste_hash_task.is_some(),
            "Focus return must immediately schedule fresh re-verification"
        );
        assert_ne!(
            app.tasks.paste_hash_task.as_ref().unwrap().gen,
            old_gen,
            "Replacement worker must have a newer generation than the cancelled stale worker"
        );

        // Release the old stale worker thread and let the replacement worker finish
        release_b.wait();
        for _ in 0..100 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::NotReady,
            "Mid-flight edit to earlier dir mod MUST NOT produce stale Convoy Ready after focus return"
        );
    }

    #[test]
    fn switch_active_game_blocks_while_clone_or_server_bundle_is_running() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = make_engine(tmp.path(), "switch_guard");
        let mut app = HaulPackApp::new_for_test(engine);
        let ctx = egui::Context::default();
        assert_eq!(app.engine.paths.active_game, GameId::Ets2);

        let (_tx, rx) = mpsc::channel();
        app.tasks.clone_task = Some(CloneTask {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            game: GameId::Ets2,
            gen: 1,
            target_name: "InFlight".into(),
        });
        assert!(
            !app.switch_active_game(&ctx, GameId::Ats, true),
            "Switching games while a clone worker is active must be blocked"
        );
        assert_eq!(app.engine.paths.active_game, GameId::Ets2);
        app.tasks.clone_task = None;

        let (_btx, brx) = mpsc::channel();
        app.tasks.server_bundle_task = Some(ServerBundleTask {
            rx: brx,
            game: GameId::Ets2,
            gen: 1,
        });
        assert!(
            !app.switch_active_game(&ctx, GameId::Ats, true),
            "Switching games while server bundle packaging is active must be blocked"
        );
        assert_eq!(app.engine.paths.active_game, GameId::Ets2);
    }
}
