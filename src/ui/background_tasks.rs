use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;

use crate::ets2::downloads::{scan_downloads_dir_cancellable, DownloadCandidate};
use crate::ets2::engine::{
    install_downloads_batch_into_dir, install_dropped_paths_into_dir, run_hash_jobs,
    BackgroundRescanOutput, Engine, HashJobResult, RawBatchInstallReport, UpdateCheckResult,
};
use crate::ets2::hashfs::{DiskProbe, FileIdentity};
use crate::ets2::mod_scanner::probe_mod_disk_state;
use crate::ets2::mod_sources::{
    download_mod_from_url_cancellable, DirectDownloadError, DirectDownloadOutcome,
};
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

pub(crate) struct DownloadsScanTask {
    pub rx: Receiver<Option<Vec<DownloadCandidate>>>,
    pub cancel: Arc<AtomicBool>,
    pub gen: u64,
}

pub(crate) struct LibraryRescanTask {
    pub rx: Receiver<BackgroundRescanOutput>,
    pub game: GameId,
    pub settings_gen: u64,
    pub gen: u64,
    pub notify_on_complete: bool,
}

pub(crate) struct DownloadUrlTask {
    pub rx: Receiver<Result<DirectDownloadOutcome, DirectDownloadError>>,
    pub downloaded_bytes: Arc<AtomicU64>,
    pub total_bytes: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub committing: Arc<AtomicBool>,
    pub game: GameId,
    pub settings_gen: u64,
    pub canonical_mod_dir: PathBuf,
    pub target_pack_id: Option<String>,
    pub url: String,
    pub gen: u64,
}

pub(crate) struct LocalInstallTask {
    pub rx: Receiver<Result<RawBatchInstallReport, String>>,
    pub cancel: Arc<AtomicBool>,
    pub committing: Arc<AtomicBool>,
    pub game: GameId,
    pub settings_gen: u64,
    pub canonical_mod_dir: PathBuf,
    pub target_pack_id: Option<String>,
    pub add_to_pack: bool,
    pub label: String,
    pub gen: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct PasteEphemeralEntry {
    pub identity: FileIdentity,
    /// True when the file had a reliable identity (`identity_certain == true`) but was hashed
    /// inside the Unix coarse-clock race window; schedules one post-window background rehash
    /// once the race window elapses so same-tick edits are caught and clean archives promote.
    pub needs_post_window_rehash: bool,
    pub recorded_at: Instant,
}

/// Centralized coordinator owning all background task handles, generation counters,
/// modal focus tracking, and Paste verification lifecycle state.
pub(crate) struct AsyncCoordinator {
    pub downloads_scan_task: Option<DownloadsScanTask>,
    pub library_rescan_task: Option<LibraryRescanTask>,
    pub workshop_rx: Option<Receiver<HashMap<String, WorkshopMeta>>>,
    pub collection_rx: Option<Receiver<CollectionResult>>,
    pub update_check_rx: Option<Receiver<Result<UpdateCheckResult, String>>>,
    pub share_hash_task: Option<BackgroundHashTask>,
    pub paste_hash_task: Option<BackgroundHashTask>,
    pub server_bundle_task: Option<ServerBundleTask>,
    pub clone_task: Option<CloneTask>,
    pub download_url_task: Option<DownloadUrlTask>,
    pub local_install_task: Option<LocalInstallTask>,
    pub downloads_scan_gen: u64,
    pub library_rescan_gen: u64,
    pub share_export_gen: u64,
    pub server_export_gen: u64,
    pub paste_verify_gen: u64,
    pub clone_gen: u64,
    pub url_download_gen: u64,
    pub local_install_gen: u64,
    pub settings_gen: u64,
    pub paste_phase: VerifyPhase,
    pub paste_dismissed_input: String,
    pub paste_checked_input: String,
    pub paste_reverify_pending: bool,
    pub share_reverify_pending: bool,
    pub was_focused: bool,
    pub was_focused_downloads: bool,
    pub last_modal_disk_check: Instant,
    pub last_downloads_watch_check: Instant,
    pub last_downloads_dir_mtime: Option<SystemTime>,
    pub seen_download_paths: HashSet<PathBuf>,
    pub downloads_baseline_ready: bool,
    /// Ephemeral file identities for the active Paste verification generation ONLY (kept strictly
    /// separate from the persistent SHA-256 cache).
    pub paste_ephemeral_identities: HashMap<String, PasteEphemeralEntry>,
    /// Tracks identities that already completed their single post-window rehash for the active
    /// Paste input so future-clock / skewed-timestamp files cannot spin in a rehash loop.
    pub paste_ephemeral_retried: HashMap<String, FileIdentity>,
}

impl AsyncCoordinator {
    pub(crate) fn new(
        downloads_scan_task: Option<DownloadsScanTask>,
        workshop_rx: Option<Receiver<HashMap<String, WorkshopMeta>>>,
    ) -> Self {
        Self {
            downloads_scan_task,
            library_rescan_task: None,
            workshop_rx,
            collection_rx: None,
            update_check_rx: None,
            share_hash_task: None,
            paste_hash_task: None,
            server_bundle_task: None,
            clone_task: None,
            download_url_task: None,
            local_install_task: None,
            downloads_scan_gen: 0,
            library_rescan_gen: 0,
            share_export_gen: 0,
            server_export_gen: 0,
            paste_verify_gen: 0,
            clone_gen: 0,
            url_download_gen: 0,
            local_install_gen: 0,
            settings_gen: 0,
            paste_phase: VerifyPhase::Idle,
            paste_dismissed_input: String::new(),
            paste_checked_input: String::new(),
            paste_reverify_pending: false,
            share_reverify_pending: false,
            was_focused: true,
            was_focused_downloads: true,
            last_modal_disk_check: Instant::now(),
            last_downloads_watch_check: Instant::now(),
            last_downloads_dir_mtime: dirs::download_dir()
                .and_then(|d| std::fs::metadata(d).ok())
                .and_then(|m| m.modified().ok()),
            seen_download_paths: HashSet::new(),
            downloads_baseline_ready: false,
            paste_ephemeral_identities: HashMap::new(),
            paste_ephemeral_retried: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn default_idle() -> Self {
        let mut s = Self::new(None, None);
        s.downloads_baseline_ready = true;
        s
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
        self.paste_ephemeral_identities.clear();
        self.paste_ephemeral_retried.clear();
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
        self.paste_ephemeral_identities.clear();
        self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
        self.paste_verify_gen
    }

    pub(crate) fn bump_clone(&mut self) -> u64 {
        self.clone_gen = self.clone_gen.wrapping_add(1);
        self.clone_gen
    }

    pub(crate) fn bump_url_download(&mut self) -> u64 {
        self.url_download_gen = self.url_download_gen.wrapping_add(1);
        self.url_download_gen
    }

    pub(crate) fn bump_local_install(&mut self) -> u64 {
        self.local_install_gen = self.local_install_gen.wrapping_add(1);
        self.local_install_gen
    }

    pub(crate) fn invalidate_library_rescan(&mut self) {
        self.library_rescan_gen = self.library_rescan_gen.wrapping_add(1);
        self.library_rescan_task = None;
    }

    pub(crate) fn bump_settings(&mut self) -> u64 {
        self.settings_gen = self.settings_gen.wrapping_add(1);
        self.invalidate_library_rescan();
        self.settings_gen
    }

    pub(crate) fn has_active_mod_mutation(&self) -> bool {
        self.download_url_task.is_some() || self.local_install_task.is_some()
    }

    pub(crate) fn is_cloning(&self) -> Option<&str> {
        self.clone_task.as_ref().map(|t| t.target_name.as_str())
    }

    pub(crate) fn cancel_all_for_game_switch(&mut self) {
        let _ = self.cancel_share();
        self.cancel_paste(None);
        self.bump_server();
        self.bump_clone();
        self.bump_url_download();
        self.bump_local_install();
        self.server_bundle_task = None;
        if let Some(task) = self.clone_task.take() {
            task.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(task) = self.download_url_task.take() {
            task.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(task) = self.local_install_task.take() {
            task.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(task) = self.downloads_scan_task.take() {
            task.cancel.store(true, Ordering::SeqCst);
        }
        self.downloads_scan_gen = self.downloads_scan_gen.wrapping_add(1);
        self.invalidate_library_rescan();
        self.workshop_rx = None;
        self.collection_rx = None;
    }
}

impl HaulPackApp {
    pub(crate) fn spawn_library_rescan(&mut self, ctx: &egui::Context, notify_on_complete: bool) {
        self.tasks.library_rescan_gen = self.tasks.library_rescan_gen.wrapping_add(1);
        let gen = self.tasks.library_rescan_gen;
        let game = self.engine.paths.active_game;
        let settings_gen = self.tasks.settings_gen;
        let (data_dir, settings, scan_cache) = self.engine.prepare_background_rescan();
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        self.rescanning_library = true;
        std::thread::spawn(move || {
            let out = Engine::run_background_rescan(data_dir, settings, scan_cache);
            let _ = tx.send(out);
            ctx_wake.request_repaint();
        });
        self.tasks.library_rescan_task = Some(LibraryRescanTask {
            rx,
            game,
            settings_gen,
            gen,
            notify_on_complete,
        });
    }

    pub(crate) fn spawn_downloads_scan(&mut self, ctx: &egui::Context) {
        if let Some(dl_dir) = dirs::download_dir() {
            self.spawn_downloads_scan_in_dir(ctx, dl_dir);
        } else {
            self.scanning_downloads = false;
        }
    }

    pub(crate) fn spawn_downloads_scan_in_dir(&mut self, ctx: &egui::Context, dl_dir: PathBuf) {
        if let Some(prev) = self.tasks.downloads_scan_task.take() {
            prev.cancel.store(true, Ordering::SeqCst);
        }
        self.tasks.downloads_scan_gen = self.tasks.downloads_scan_gen.wrapping_add(1);
        let gen = self.tasks.downloads_scan_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        self.tasks.last_downloads_dir_mtime = std::fs::metadata(&dl_dir)
            .ok()
            .and_then(|m| m.modified().ok());
        let mods_snapshot = self.engine.mods_by_id.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        self.scanning_downloads = true;
        std::thread::spawn(move || {
            let _ = tx.send(scan_downloads_dir_cancellable(
                &dl_dir,
                &mods_snapshot,
                Some(&cancel_bg),
            ));
            ctx_wake.request_repaint();
        });
        self.tasks.downloads_scan_task = Some(DownloadsScanTask { rx, cancel, gen });
    }

    /// Independent automatic Downloads folder watcher running across ALL tabs (including Get Mods
    /// and Mod Library when zero modals are open), triggered on window focus return or every 3s
    /// while focused.
    pub(crate) fn check_downloads_folder_watch(&mut self, ctx: &egui::Context) {
        if self.screenshot_out.is_some() {
            return;
        }
        let Some(dl_dir) = dirs::download_dir() else {
            return;
        };
        self.check_downloads_folder_watch_dir(ctx, &dl_dir);
    }

    pub(crate) fn check_downloads_folder_watch_dir(&mut self, ctx: &egui::Context, dl_dir: &Path) {
        let focused = ctx.input(|i| i.focused);
        let regained_focus = focused && !self.tasks.was_focused_downloads;
        self.tasks.was_focused_downloads = focused;

        if focused && self.tasks.downloads_scan_task.is_none() {
            ctx.request_repaint_after(Duration::from_secs(3));
        }

        if self.tasks.downloads_scan_task.is_some() {
            return;
        }
        let periodic_due =
            focused && self.tasks.last_downloads_watch_check.elapsed() >= Duration::from_secs(3);
        if !regained_focus && !periodic_due {
            return;
        }
        self.tasks.last_downloads_watch_check = Instant::now();
        let cur_mtime = std::fs::metadata(dl_dir)
            .ok()
            .and_then(|m| m.modified().ok());
        if cur_mtime.is_some() && cur_mtime != self.tasks.last_downloads_dir_mtime {
            self.tasks.last_downloads_dir_mtime = cur_mtime;
            self.spawn_downloads_scan_in_dir(ctx, dl_dir.to_path_buf());
        }
    }

    pub(crate) fn start_direct_url_download(
        &mut self,
        ctx: &egui::Context,
        url: String,
        allow_overwrite: bool,
    ) {
        if self.tasks.has_active_mod_mutation() {
            self.notify(
                "Wait for the current mod download or installation to finish first.",
                true,
            );
            return;
        }
        let Some(local_dir) = self.engine.paths.local_mod_dir.clone() else {
            self.get_mods_state.direct_error =
                Some("Local mod directory is not configured. Check Settings.".into());
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&local_dir) {
            self.get_mods_state.direct_error =
                Some(format!("Cannot access local mod directory: {e}"));
            return;
        }
        let canonical_mod_dir = match std::fs::canonicalize(&local_dir) {
            Ok(c) => c,
            Err(e) => {
                self.get_mods_state.direct_error =
                    Some(format!("Cannot resolve local mod directory: {e}"));
                return;
            }
        };

        let existing_mods = self.engine.mods_by_id.clone();
        let game = self.engine.paths.active_game;
        let settings_gen = self.tasks.settings_gen;
        let target_pack_id = self.selected_pack_id.clone();
        let gen = self.tasks.bump_url_download();
        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let committing = Arc::new(AtomicBool::new(false));
        let dl_bg = Arc::clone(&downloaded_bytes);
        let tot_bg = Arc::clone(&total_bytes);
        let cancel_bg = Arc::clone(&cancel);
        let commit_bg = Arc::clone(&committing);
        let url_bg = url.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();

        std::thread::spawn(move || {
            let res = download_mod_from_url_cancellable(
                &url_bg,
                &local_dir,
                &existing_mods,
                allow_overwrite,
                &dl_bg,
                &tot_bg,
                &cancel_bg,
                &commit_bg,
            );
            let _ = tx.send(res);
            ctx_wake.request_repaint();
        });

        self.get_mods_state.direct_error = None;
        self.get_mods_state.collision_url = None;
        self.get_mods_state.collision_files.clear();
        self.get_mods_state.downloading_url = true;
        self.get_mods_state.cancelling = false;
        self.get_mods_state.committing = false;
        self.get_mods_state.download_bytes = 0;
        self.get_mods_state.download_total = 0;
        self.tasks.download_url_task = Some(DownloadUrlTask {
            rx,
            downloaded_bytes,
            total_bytes,
            cancel,
            committing,
            game,
            settings_gen,
            canonical_mod_dir,
            target_pack_id,
            url,
            gen,
        });
    }

    pub(crate) fn cancel_direct_url_download(&mut self) {
        if let Some(ref task) = self.tasks.download_url_task {
            if task.committing.load(Ordering::SeqCst) {
                self.get_mods_state.committing = true;
                self.notify(
                    "Mod installation is finalizing and can no longer be cancelled.",
                    false,
                );
                return;
            }
            task.cancel.store(true, Ordering::SeqCst);
            self.get_mods_state.cancelling = true;
        }
    }

    pub(crate) fn start_dropped_paths_install(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        add_to_pack: bool,
        allow_folder_overwrite: bool,
    ) {
        if paths.is_empty() {
            return;
        }
        if self.tasks.has_active_mod_mutation() {
            self.notify(
                "Wait for the current mod download or installation to finish first.",
                true,
            );
            return;
        }
        let Some(local_dir) = self.engine.paths.local_mod_dir.clone() else {
            self.notify("Local mod directory is not configured.", true);
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&local_dir) {
            self.notify(format!("Cannot access local mod directory: {e}"), true);
            return;
        }
        let canonical_mod_dir = match std::fs::canonicalize(&local_dir) {
            Ok(c) => c,
            Err(e) => {
                self.notify(format!("Cannot resolve local mod directory: {e}"), true);
                return;
            }
        };

        let label = if paths.len() == 1 {
            paths[0]
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "1 mod item".into())
        } else {
            format!("{} mod item(s)", paths.len())
        };
        let existing_mods = self.engine.mods_by_id.clone();
        let game = self.engine.paths.active_game;
        let settings_gen = self.tasks.settings_gen;
        let target_pack_id = self.selected_pack_id.clone();
        let gen = self.tasks.bump_local_install();
        let cancel = Arc::new(AtomicBool::new(false));
        let committing = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let commit_bg = Arc::clone(&committing);
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();

        std::thread::spawn(move || {
            let res = install_dropped_paths_into_dir(
                &local_dir,
                &existing_mods,
                paths,
                allow_folder_overwrite,
                Some(&cancel_bg),
                Some(&commit_bg),
            );
            let _ = tx.send(res);
            ctx_wake.request_repaint();
        });

        self.tasks.local_install_task = Some(LocalInstallTask {
            rx,
            cancel,
            committing,
            game,
            settings_gen,
            canonical_mod_dir,
            target_pack_id,
            add_to_pack,
            label,
            gen,
        });
    }

    pub(crate) fn start_downloads_batch_install(
        &mut self,
        ctx: &egui::Context,
        cands: Vec<DownloadCandidate>,
        add_to_pack: bool,
    ) {
        if cands.is_empty() {
            return;
        }
        if self.tasks.has_active_mod_mutation() {
            self.notify(
                "Wait for the current mod download or installation to finish first.",
                true,
            );
            return;
        }
        let Some(local_dir) = self.engine.paths.local_mod_dir.clone() else {
            self.notify("Local mod directory is not configured.", true);
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&local_dir) {
            self.notify(format!("Cannot access local mod directory: {e}"), true);
            return;
        }
        let canonical_mod_dir = match std::fs::canonicalize(&local_dir) {
            Ok(c) => c,
            Err(e) => {
                self.notify(format!("Cannot resolve local mod directory: {e}"), true);
                return;
            }
        };

        let label = if cands.len() == 1 {
            cands[0].file_name.clone()
        } else {
            format!("{} Downloads archive(s)", cands.len())
        };
        let game = self.engine.paths.active_game;
        let settings_gen = self.tasks.settings_gen;
        let target_pack_id = self.selected_pack_id.clone();
        let gen = self.tasks.bump_local_install();
        let cancel = Arc::new(AtomicBool::new(false));
        let committing = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let commit_bg = Arc::clone(&committing);
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();

        std::thread::spawn(move || {
            let res = install_downloads_batch_into_dir(
                &local_dir,
                &cands,
                false,
                Some(&cancel_bg),
                Some(&commit_bg),
            );
            let _ = tx.send(res);
            ctx_wake.request_repaint();
        });

        self.tasks.local_install_task = Some(LocalInstallTask {
            rx,
            cancel,
            committing,
            game,
            settings_gen,
            canonical_mod_dir,
            target_pack_id,
            add_to_pack,
            label,
            gen,
        });
    }

    pub(crate) fn cancel_local_install(&mut self) {
        if let Some(ref task) = self.tasks.local_install_task {
            if task.committing.load(Ordering::SeqCst) {
                self.notify(
                    "Mod installation is finalizing and can no longer be cancelled.",
                    false,
                );
                return;
            }
            task.cancel.store(true, Ordering::SeqCst);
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

        let has_pending_ephemeral_rehash = focused
            && self.paste_modal.open
            && self.tasks.paste_hash_task.is_none()
            && self
                .tasks
                .paste_ephemeral_identities
                .values()
                .any(|e| e.needs_post_window_rehash);

        // Schedule a future repaint while open & focused so idle disk mutations trigger automatically
        // even without user pointer/keyboard events, and wake promptly after a Unix 25 ms race window.
        if focused && self.tasks.paste_hash_task.is_none() && self.tasks.share_hash_task.is_none() {
            if has_pending_ephemeral_rehash
                && self.tasks.paste_ephemeral_identities.values().any(|e| {
                    e.needs_post_window_rehash
                        && e.recorded_at.elapsed() < Duration::from_millis(250)
                })
            {
                ctx.request_repaint_after(Duration::from_millis(35));
            } else {
                ctx.request_repaint_after(Duration::from_secs(2));
            }
        }

        // Returning focus clears a prior cancellation dismissal so disk changes are always re-checked.
        // If a Paste or Share worker is ALREADY running when focus returns, immediately invalidate
        // the in-flight generation and record a pending re-verification so earlier jobs computed
        // before the user switched away can NEVER publish a stale `Convoy Ready` result.
        if regained_focus {
            self.tasks.paste_dismissed_input.clear();
            self.tasks.paste_ephemeral_retried.clear();
            if self.tasks.paste_phase == VerifyPhase::Cancelled {
                self.tasks.paste_phase = VerifyPhase::Idle;
            }
            if self.paste_modal.open {
                if let Some(ref mut preview) = self.paste_modal.preview {
                    let has_required_to_verify = !preview.game_mismatch
                        && preview.duplicate_conflicts.is_empty()
                        && preview.identity_conflicts.is_empty()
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
        let ephemeral_rehash_due = has_pending_ephemeral_rehash
            && self.tasks.last_modal_disk_check.elapsed() >= Duration::from_millis(30)
            && self.tasks.paste_ephemeral_identities.values().any(|e| {
                e.needs_post_window_rehash && e.recorded_at.elapsed() >= Duration::from_millis(30)
            });
        let pending_reverify =
            focused && (self.tasks.paste_reverify_pending || self.tasks.share_reverify_pending);
        if !regained_focus && !periodic_due && !pending_reverify && !ephemeral_rehash_due {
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
                if !prev.game_mismatch
                    && prev.duplicate_conflicts.is_empty()
                    && prev.identity_conflicts.is_empty()
                {
                    let mut seen_ids = std::collections::HashSet::new();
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
                        .filter(|id| seen_ids.insert(id.clone()))
                        .collect();

                    if !check_ids.is_empty() {
                        let must_reverify = regained_focus || self.tasks.paste_reverify_pending;
                        let mut expired_post_window_keys: Vec<String> = Vec::new();
                        let mut retried_ephemeral: Vec<(String, FileIdentity)> = Vec::new();
                        // Cheap per-file metadata/identity check (zero recursive directory walks,
                        // zero cache file reloads, and zero worker spawns when nothing changed).
                        // Periodic focused ticks catch single-file archive edits (including same-size
                        // edits against both persistent and active-generation ephemeral identities)
                        // and schedule one post-window rehash once a Unix coarse-clock window elapses.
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
                                    if let Some(eph) =
                                        self.tasks.paste_ephemeral_identities.get(&m.file_path)
                                    {
                                        if !p.is_dir() {
                                            return true;
                                        }
                                        if eph.needs_post_window_rehash
                                            && eph.recorded_at.elapsed()
                                                >= Duration::from_millis(30)
                                        {
                                            retried_ephemeral
                                                .push((m.file_path.clone(), eph.identity.clone()));
                                            return true;
                                        }
                                        return false;
                                    }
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
                                } else if let Some(eph) =
                                    self.tasks.paste_ephemeral_identities.get(&m.file_path)
                                {
                                    match probe_mod_disk_state(p, false) {
                                        DiskProbe::Present(live_id) => {
                                            if live_id.size_bytes == 0 || live_id != eph.identity {
                                                true
                                            } else if eph.needs_post_window_rehash {
                                                if live_id.is_cacheable_now() {
                                                    retried_ephemeral.push((
                                                        m.file_path.clone(),
                                                        eph.identity.clone(),
                                                    ));
                                                    true
                                                } else {
                                                    if eph.recorded_at.elapsed()
                                                        >= Duration::from_millis(250)
                                                    {
                                                        expired_post_window_keys
                                                            .push(m.file_path.clone());
                                                    }
                                                    false
                                                }
                                            } else {
                                                false
                                            }
                                        }
                                        DiskProbe::Missing | DiskProbe::Unreadable(_) => true,
                                    }
                                } else if !it.unverified && !it.fingerprint_mismatch {
                                    // Fallback when neither persistent nor ephemeral FileIdentity exists.
                                    match std::fs::metadata(p) {
                                        Ok(meta) => meta.len() == 0 || meta.len() != m.size_bytes,
                                        Err(_) => true,
                                    }
                                } else {
                                    false
                                }
                            });
                        for k in expired_post_window_keys {
                            if let Some(eph) = self.tasks.paste_ephemeral_identities.get_mut(&k) {
                                eph.needs_post_window_rehash = false;
                            }
                        }
                        if must_reverify || cheap_changed {
                            for (fp, id) in retried_ephemeral {
                                self.tasks.paste_ephemeral_retried.insert(fp, id);
                            }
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
        if let Some(ref task) = self.tasks.library_rescan_task {
            match task.rx.try_recv() {
                Ok(out) => {
                    let finished = self.tasks.library_rescan_task.take();
                    self.rescanning_library = false;
                    if let Some(t) = finished {
                        if t.gen == self.tasks.library_rescan_gen
                            && t.game == self.engine.paths.active_game
                            && t.settings_gen == self.tasks.settings_gen
                        {
                            self.engine.apply_background_rescan(out);
                            self.textures.clear();
                            self.sync_ui_from_engine(Some(ctx), true);
                            self.spawn_workshop_fetch(ctx);
                            if t.notify_on_complete {
                                self.notify("Rescanned mods", false);
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.library_rescan_task = None;
                    self.rescanning_library = false;
                    self.notify("Library rescan worker exited unexpectedly.", true);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
            }
        }

        if let Some(ref scan) = self.tasks.downloads_scan_task {
            match scan.rx.try_recv() {
                Ok(maybe_cands) => {
                    let finished = self.tasks.downloads_scan_task.take();
                    self.scanning_downloads = false;
                    if let (Some(t), Some(cands)) = (finished, maybe_cands) {
                        if t.gen == self.tasks.downloads_scan_gen {
                            if !self.tasks.downloads_baseline_ready {
                                for d in &cands {
                                    self.tasks.seen_download_paths.insert(d.file_path.clone());
                                }
                                self.tasks.downloads_baseline_ready = true;
                            } else {
                                let mut new_count = 0usize;
                                for d in &cands {
                                    if self.tasks.seen_download_paths.insert(d.file_path.clone()) {
                                        new_count += 1;
                                    }
                                }
                                if new_count > 0 {
                                    self.notify(
                                        format!(
                                            "Detected {new_count} new mod archive(s) in Downloads — open Get Mods or Downloads to install."
                                        ),
                                        false,
                                    );
                                }
                            }
                            self.downloads = cands;
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.downloads_scan_task = None;
                    self.scanning_downloads = false;
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.tasks.download_url_task {
            self.get_mods_state.download_bytes = task.downloaded_bytes.load(Ordering::Relaxed);
            self.get_mods_state.download_total = task.total_bytes.load(Ordering::Relaxed);
            self.get_mods_state.committing = task.committing.load(Ordering::SeqCst);
            match task.rx.try_recv() {
                Ok(res) => {
                    let finished = self.tasks.download_url_task.take();
                    let was_cancelling = self.get_mods_state.cancelling;
                    self.get_mods_state.downloading_url = false;
                    self.get_mods_state.cancelling = false;
                    self.get_mods_state.committing = false;
                    self.get_mods_state.download_bytes = 0;
                    self.get_mods_state.download_total = 0;
                    if let Some(t) = finished {
                        let cur_canon = self
                            .engine
                            .paths
                            .local_mod_dir
                            .as_deref()
                            .and_then(|d| std::fs::canonicalize(d).ok());
                        let same_game_and_dir = t.gen == self.tasks.url_download_gen
                            && t.game == self.engine.paths.active_game
                            && cur_canon.as_ref() == Some(&t.canonical_mod_dir);
                        let same_settings = t.settings_gen == self.tasks.settings_gen;
                        match res {
                            Ok(outcome) => {
                                if same_game_and_dir {
                                    self.engine.refresh();
                                    let installed_mods: Vec<crate::types::ModInfo> = outcome
                                        .installed_stems
                                        .iter()
                                        .filter_map(|id| self.engine.mods_by_id.get(id).cloned())
                                        .collect();
                                    let count = installed_mods.len();
                                    if same_settings {
                                        if let Some(ref pid) = t.target_pack_id {
                                            self.add_mods_to_pack_by_id(pid, installed_mods);
                                        }
                                    }
                                    self.sync_ui_from_engine(Some(ctx), false);
                                    self.get_mods_state.direct_url.clear();
                                    self.get_mods_state.direct_error = None;
                                    self.get_mods_state.collision_url = None;
                                    self.get_mods_state.collision_files.clear();
                                    let mb = outcome.bytes_downloaded as f64 / (1024.0 * 1024.0);
                                    let suffix = if was_cancelling {
                                        " (final commit finished before cancel took effect)"
                                    } else {
                                        ""
                                    };
                                    self.notify(
                                        format!(
                                            "Downloaded & installed {} ({mb:.1} MB · {count} mod(s)){suffix}",
                                            outcome.file_name
                                        ),
                                        false,
                                    );
                                }
                            }
                            Err(DirectDownloadError::Cancelled) => {
                                self.get_mods_state.direct_error = None;
                                self.notify("Mod download cancelled.", false);
                            }
                            Err(DirectDownloadError::Collision {
                                existing_files,
                                file_name,
                            }) => {
                                if same_game_and_dir {
                                    self.get_mods_state.collision_url = Some(t.url);
                                    self.get_mods_state.collision_files = existing_files.clone();
                                    self.get_mods_state.direct_error = Some(format!(
                                        "Blocked silent overwrite: '{file_name}' matches existing installed mod(s): {}. Confirm overwrite below if intended.",
                                        existing_files.join(", ")
                                    ));
                                }
                            }
                            Err(DirectDownloadError::Failed(e)) => {
                                if same_game_and_dir {
                                    self.get_mods_state.direct_error = Some(e);
                                }
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = self.tasks.download_url_task.take();
                    self.get_mods_state.downloading_url = false;
                    self.get_mods_state.cancelling = false;
                    self.get_mods_state.committing = false;
                    self.get_mods_state.direct_error =
                        Some("Download worker exited unexpectedly.".into());
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
            }
        }

        if let Some(ref task) = self.tasks.local_install_task {
            match task.rx.try_recv() {
                Ok(res) => {
                    let finished = self.tasks.local_install_task.take();
                    if let Some(t) = finished {
                        let cur_canon = self
                            .engine
                            .paths
                            .local_mod_dir
                            .as_deref()
                            .and_then(|d| std::fs::canonicalize(d).ok());
                        let same_game_and_dir = t.gen == self.tasks.local_install_gen
                            && t.game == self.engine.paths.active_game
                            && cur_canon.as_ref() == Some(&t.canonical_mod_dir);
                        let same_settings = t.settings_gen == self.tasks.settings_gen;
                        if same_game_and_dir {
                            match res {
                                Ok(raw) => {
                                    let installed_stems = raw.installed_stems;
                                    let already_stems = raw.already_stems;
                                    let folder_collisions = raw.folder_collisions;
                                    let errors = raw.errors;
                                    let was_cancelled = raw.cancelled;
                                    let any_committed = raw.any_committed;
                                    if !installed_stems.is_empty() {
                                        self.engine.refresh();
                                    }
                                    let mut seen_inst = HashSet::new();
                                    let installed: Vec<crate::types::ModInfo> = installed_stems
                                        .into_iter()
                                        .filter(|id| seen_inst.insert(id.clone()))
                                        .filter_map(|id| self.engine.mods_by_id.get(&id).cloned())
                                        .collect();
                                    let mut seen_already = HashSet::new();
                                    let already_in_mod_dir: Vec<crate::types::ModInfo> =
                                        already_stems
                                            .into_iter()
                                            .filter(|id| {
                                                !seen_inst.contains(id)
                                                    && seen_already.insert(id.clone())
                                            })
                                            .filter_map(|id| {
                                                self.engine.mods_by_id.get(&id).cloned()
                                            })
                                            .collect();
                                    let installed_count = installed.len();
                                    let already_count = already_in_mod_dir.len();
                                    let err_count = errors.len();

                                    if t.add_to_pack && same_settings {
                                        if let Some(ref pid) = t.target_pack_id {
                                            let mut to_add = installed;
                                            to_add.extend(already_in_mod_dir);
                                            self.add_mods_to_pack_by_id(pid, to_add);
                                        }
                                    }
                                    self.sync_ui_from_engine(Some(ctx), false);

                                    if !folder_collisions.is_empty() {
                                        self.folder_overwrite_modal.open = true;
                                        self.folder_overwrite_modal.collisions = folder_collisions;
                                        self.folder_overwrite_modal.add_to_active_pack =
                                            t.add_to_pack;
                                    }

                                    if was_cancelled && any_committed {
                                        self.notify(
                                            format!(
                                                "Installed {installed_count} mod(s); remaining items cancelled."
                                            ),
                                            false,
                                        );
                                    } else if was_cancelled {
                                        self.notify("Mod installation cancelled.", false);
                                    } else if installed_count > 0 && err_count == 0 {
                                        self.notify(
                                            format!("Installed {installed_count} mod(s)"),
                                            false,
                                        );
                                    } else if installed_count > 0 && err_count > 0 {
                                        self.notify(
                                            format!(
                                                "Installed {installed_count} mod(s); {err_count} skipped ({})",
                                                errors[0]
                                            ),
                                            true,
                                        );
                                    } else if already_count > 0 && err_count == 0 {
                                        self.notify(
                                            format!(
                                                "{already_count} mod(s) already in mod folder{}",
                                                if t.add_to_pack {
                                                    " and added to pack"
                                                } else {
                                                    ""
                                                }
                                            ),
                                            false,
                                        );
                                    } else if let Some(first_err) = errors.first() {
                                        self.notify(first_err.clone(), true);
                                    }
                                }
                                Err(e) => self.notify(e, true),
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = self.tasks.local_install_task.take();
                    self.notify("Mod installation worker exited unexpectedly.", true);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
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
                    let silent = self.startup_update_check_silent;
                    self.startup_update_check_silent = false;
                    if !silent || res.is_ok() {
                        self.settings_draft.update_result = Some(res);
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.tasks.update_check_rx = None;
                    self.settings_draft.checking_updates = false;
                    let silent = self.startup_update_check_silent;
                    self.startup_update_check_silent = false;
                    if !silent {
                        self.settings_draft.update_result =
                            Some(Err("Update check worker exited unexpectedly.".into()));
                    }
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
                            self.tasks.paste_ephemeral_identities.clear();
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
                                        let now = Instant::now();
                                        let mut any_post_window = false;
                                        for eh in ephemeral.values() {
                                            let already_retried_same = self
                                                .tasks
                                                .paste_ephemeral_retried
                                                .get(&eh.file_path)
                                                == Some(&eh.identity);
                                            let needs_rehash = eh.identity.identity_certain
                                                && !already_retried_same;
                                            if needs_rehash {
                                                any_post_window = true;
                                            }
                                            self.tasks.paste_ephemeral_identities.insert(
                                                eh.file_path.clone(),
                                                PasteEphemeralEntry {
                                                    identity: eh.identity.clone(),
                                                    needs_post_window_rehash: needs_rehash,
                                                    recorded_at: now,
                                                },
                                            );
                                        }
                                        if any_post_window {
                                            ctx.request_repaint_after(Duration::from_millis(35));
                                        }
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

    #[test]
    fn apply_modal_refreshes_preview_and_requires_reconfirmation_when_profile_changes_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = make_engine(tmp.path(), "apply_stale");
        let docs = engine.paths.ets2_docs_dir.clone().unwrap();
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        let sii_path = prof_dir.join("profile.sii");
        let initial_sii = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 1\n active_mods[0]: \"live_mod|Live Mod\"\n}\n}\n";
        fs::write(&sii_path, initial_sii).unwrap();

        let pack = Modpack {
            id: "pack_apply".into(),
            game: GameId::Ets2,
            name: "Main Pack".into(),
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

        let mut app = HaulPackApp::new_for_test(engine);
        let initial_diff = app
            .engine
            .diff_profile("ets2:local:4d61696e", &pack)
            .unwrap();
        assert!(initial_diff.removed.is_empty());

        app.apply_modal = crate::ui::modals::ApplyModalState {
            open: true,
            profile_id: "ets2:local:4d61696e".into(),
            pack_id: pack.id.clone(),
            game: GameId::Ets2,
            pack_snapshot: Some(pack.clone()),
            diff: Some(initial_diff),
            error: None,
        };

        // Add Zurich to profile.sii on disk AFTER opening Apply preview
        let with_zurich = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 2\n active_mods[0]: \"live_mod|Live Mod\"\n active_mods[1]: \"zurich|Zurich\"\n}\n}\n";
        fs::write(&sii_path, with_zurich).unwrap();

        // First confirmation MUST refuse overwrite, keep modal open, refresh diff showing - Zurich, and preserve disk file
        app.handle_apply_confirmed_inner("ets2:local:4d61696e", &pack.id, true);
        assert!(
            app.apply_modal.open,
            "Apply modal must stay open after stale-preview rejection so user sees refreshed diff"
        );
        assert!(
            app.apply_modal
                .error
                .as_deref()
                .unwrap_or("")
                .contains("changed on disk"),
            "Expected stale-preview warning banner, got: {:?}",
            app.apply_modal.error
        );
        let refreshed = app.apply_modal.diff.as_ref().unwrap();
        assert_eq!(refreshed.removed.len(), 1);
        assert_eq!(refreshed.removed[0].package_id, "zurich");
        assert_eq!(
            fs::read_to_string(&sii_path).unwrap(),
            with_zurich,
            "Zurich must still be present on disk until user confirms the refreshed preview"
        );

        // Second confirmation AFTER seeing the refreshed diff MUST succeed and close the modal
        app.handle_apply_confirmed_inner("ets2:local:4d61696e", &pack.id, true);
        assert!(!app.apply_modal.open);
        assert!(app.apply_modal.error.is_none());
        let after_sii = fs::read_to_string(&sii_path).unwrap();
        assert!(after_sii.contains("live_mod|Live Mod"));
        assert!(!after_sii.contains("zurich|Zurich"));
    }

    #[test]
    fn apply_recheck_encrypted_scsc_and_unreadable_refresh_preserve_stale_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = make_engine(tmp.path(), "apply_scsc_recheck");
        let docs = engine.paths.ets2_docs_dir.clone().unwrap();
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        let sii_path = prof_dir.join("profile.sii");

        let enc_v1 = crate::ets2::sii_crypto::encrypt_scsc_for_test(
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Encrypted\"\n active_mods: 1\n active_mods[0]: \"live_mod|Live Mod\"\n}\n}\n",
        );
        fs::write(&sii_path, &enc_v1).unwrap();

        let pack = Modpack {
            id: "pack_scsc".into(),
            game: GameId::Ets2,
            name: "Main Pack".into(),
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

        let mut app = HaulPackApp::new_for_test(engine);
        let diff_v1 = app
            .engine
            .diff_profile("ets2:local:4d61696e", &pack)
            .unwrap();
        app.apply_modal = crate::ui::modals::ApplyModalState {
            open: true,
            profile_id: "ets2:local:4d61696e".into(),
            pack_id: pack.id.clone(),
            game: GameId::Ets2,
            pack_snapshot: Some(pack.clone()),
            diff: Some(diff_v1),
            error: None,
        };

        // 1. Replace encrypted profile.sii with a new encrypted ScsC containing Zurich
        let enc_v2 = crate::ets2::sii_crypto::encrypt_scsc_for_test(
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Encrypted\"\n active_mods: 2\n active_mods[0]: \"live_mod|Live Mod\"\n active_mods[1]: \"zurich|Zurich\"\n}\n}\n",
        );
        fs::write(&sii_path, &enc_v2).unwrap();

        // RecheckApplyStatus path must surface a stale-profile warning when digest changed
        app.refresh_apply_preview_preserving_change_warning("ets2:local:4d61696e", &pack, None);
        assert!(
            app.apply_modal
                .error
                .as_deref()
                .unwrap_or("")
                .contains("changed on disk"),
            "RecheckApplyStatus must warn when profile.sii digest changed, got {:?}",
            app.apply_modal.error
        );
        assert_eq!(app.apply_modal.diff.as_ref().unwrap().removed.len(), 1);

        // 2. Another encrypted change during a generic error refresh must retain BOTH messages
        let enc_v3 = crate::ets2::sii_crypto::encrypt_scsc_for_test(
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Encrypted\"\n active_mods: 3\n active_mods[0]: \"live_mod|Live Mod\"\n active_mods[1]: \"zurich|Zurich\"\n active_mods[2]: \"extra|Extra\"\n}\n}\n",
        );
        fs::write(&sii_path, &enc_v3).unwrap();
        app.refresh_apply_preview_preserving_change_warning(
            "ets2:local:4d61696e",
            &pack,
            Some("ETS2 is currently running".into()),
        );
        let err_msg = app.apply_modal.error.as_deref().unwrap_or("");
        assert!(err_msg.contains("ETS2 is currently running"));
        assert!(err_msg.contains("changed on disk"));

        // 3. Re-confirming against enc_v3 succeeds and backs up the exact encrypted ScsC bytes
        app.handle_apply_confirmed_inner("ets2:local:4d61696e", &pack.id, true);
        assert!(!app.apply_modal.open);
        let backups = app.engine.list_backups();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0].file_path).unwrap(), enc_v3);

        // 4. Unreadable/missing profile.sii on refresh clears diff cleanly and reports error
        fs::remove_file(&sii_path).unwrap();
        app.apply_modal.open = true;
        app.refresh_apply_preview_preserving_change_warning("ets2:local:4d61696e", &pack, None);
        assert!(app.apply_modal.diff.is_none());
        assert!(app.apply_modal.error.is_some());
    }

    #[test]
    fn duplicate_share_stays_not_ready_after_background_hashing_and_focus_return() {
        let tmp = tempfile::tempdir().unwrap();
        let mut engine = make_engine(tmp.path(), "dup_bg_hash");
        let pack = Modpack {
            id: "dup_pack".into(),
            game: GameId::Ets2,
            name: "Dup Pack".into(),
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
                    package_id: "LIVE_MOD".into(),
                    display_name: "Live Mod Copy".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: Some("1.0".into()),
                    note: None,
                },
            ],
        };
        engine.compute_full_fingerprints_for_pack(&pack);
        let share_code = engine.export_share(&pack).unwrap().share_code;

        let fresh_engine = make_engine(tmp.path(), "dup_bg_hash");
        let mut app = HaulPackApp::new_for_test(fresh_engine);
        let ctx = egui::Context::default();
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        let initial = app.engine.parse_share(&share_code).unwrap();
        assert_eq!(initial.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(initial.duplicate_conflicts.len(), 1);
        app.paste_modal.preview = Some(initial);

        // Start background hashing and drive to completion
        app.start_paste_hashing(&ctx, &["live_mod".into()], false);
        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(app.tasks.paste_hash_task.is_none());
        let after_hash = app.paste_modal.preview.as_ref().unwrap();
        assert_eq!(
            after_hash.convoy_readiness,
            ConvoyReadiness::NotReady,
            "Background hashing completion must never promote a duplicate share to Ready"
        );
        assert_eq!(after_hash.duplicate_conflicts.len(), 1);

        // Simulate window focus return and periodic tick: blocked duplicate previews must
        // NEVER spawn automatic background verification or periodic probing, and must stay NotReady.
        app.tasks.was_focused = false;
        let raw_focus = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(raw_focus.clone(), |ctx| {
            app.check_open_modal_freshness(ctx);
        });
        assert!(
            app.tasks.paste_hash_task.is_none(),
            "Focus return must NOT launch background verification for a duplicate-blocked preview"
        );
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(5);
        let _ = ctx.run(raw_focus, |ctx| {
            app.check_open_modal_freshness(ctx);
        });
        assert!(
            app.tasks.paste_hash_task.is_none(),
            "Periodic freshness tick must NOT launch background verification for a duplicate-blocked preview"
        );
        let after_focus = app.paste_modal.preview.as_ref().unwrap();
        assert_eq!(after_focus.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(after_focus.duplicate_conflicts.len(), 1);
    }

    #[test]
    fn compare_merge_modal_normalizes_aliases_and_blocks_duplicate_enabled_merges() {
        let active_pack = Modpack {
            id: "a".into(),
            game: GameId::Ets2,
            name: "Active".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "base_mod".into(),
                display_name: "Base Mod".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: None,
                note: None,
            }],
        };
        let other_with_dups = Modpack {
            id: "b".into(),
            game: GameId::Ets2,
            name: "Legacy With Dups".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                // Case-insensitive match of base_mod -> should NOT appear as missing
                ModpackItem {
                    package_id: "BASE_MOD".into(),
                    display_name: "Base Mod Upper".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                },
                // Duplicate enabled external mods -> must block Merge & Prepend
                ModpackItem {
                    package_id: "dup_ext".into(),
                    display_name: "Dup Ext".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                },
                ModpackItem {
                    package_id: "DUP_EXT".into(),
                    display_name: "Dup Ext Copy".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                },
            ],
        };
        let all_packs = vec![active_pack.clone(), other_with_dups];
        let mods_by_id = HashMap::new();
        let mods_by_norm_key = HashMap::new();
        let mut state = crate::ui::modals::CompareMergeModalState {
            open: true,
            other_pack_id: Some("b".into()),
        };

        let ctx = egui::Context::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };

        fn find_text_center(shape: &egui::epaint::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == needle => {
                    Some(t.visual_bounding_rect().center())
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| find_text_center(s, needle)),
                _ => None,
            }
        }

        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut state,
                &active_pack,
                &all_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });
        raw.time = Some(0.1);
        let out = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut state,
                &active_pack,
                &all_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });

        let merge_pt = out
            .shapes
            .iter()
            .find_map(|cs| find_text_center(&cs.shape, "Merge Missing Mods (Append to Bottom)"))
            .expect("Merge button should be rendered");
        let mut act = None;
        raw.time = Some(0.2);
        raw.events = vec![
            egui::Event::PointerMoved(merge_pt),
            egui::Event::PointerButton {
                pos: merge_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: merge_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(raw, |ctx| {
            act = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut state,
                &active_pack,
                &all_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });
        assert!(
            act.is_none(),
            "Disabled Merge button must not fire when resulting pack has duplicate enabled mods"
        );

        // P3-3: Contradictory metadata in selected pack (different_package + workshopId 42)
        // must be surfaced and block merging even when active pack holds workshopId 42.
        let active_ws = Modpack {
            id: "a_ws".into(),
            game: GameId::Ets2,
            name: "Active WS".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "mod_workshop_package.000000000000002A".into(),
                display_name: "WS 42".into(),
                enabled: true,
                source: Some(ModSource::Workshop),
                workshop_id: Some("42".into()),
                version: None,
                note: None,
            }],
        };
        let other_contra = Modpack {
            id: "b_contra".into(),
            game: GameId::Ets2,
            name: "Bad Source".into(),
            description: String::new(),
            game_version: None,
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                ModpackItem {
                    package_id: "different_package".into(),
                    display_name: "Contradictory".into(),
                    enabled: true,
                    source: Some(ModSource::Workshop),
                    workshop_id: Some("42".into()),
                    version: None,
                    note: None,
                },
                ModpackItem {
                    package_id: "unrelated_ok".into(),
                    display_name: "Unrelated OK".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                },
            ],
        };
        let ws_packs = vec![active_ws.clone(), other_contra];
        let mut ws_state = crate::ui::modals::CompareMergeModalState {
            open: true,
            other_pack_id: Some("b_contra".into()),
        };
        let raw_ws = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(raw_ws.clone(), |ctx| {
            let _ = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut ws_state,
                &active_ws,
                &ws_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });
        let out_ws = ctx.run(raw_ws.clone(), |ctx| {
            let _ = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut ws_state,
                &active_ws,
                &ws_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });
        fn collect_texts(shape: &egui::epaint::Shape, dst: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => dst.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, dst);
                    }
                }
                _ => {}
            }
        }
        let mut ws_texts = Vec::new();
        for cs in &out_ws.shapes {
            collect_texts(&cs.shape, &mut ws_texts);
        }
        assert!(
            ws_texts
                .iter()
                .any(|t| t.contains("Selected pack \"Bad Source\" row #1")),
            "Contradictory source metadata must be surfaced in Compare & Merge, got: {ws_texts:?}"
        );
        let merge_pt_ws = out_ws
            .shapes
            .iter()
            .find_map(|cs| find_text_center(&cs.shape, "Merge Missing Mods (Append to Bottom)"))
            .expect("Merge button should be rendered");
        let mut ws_act = None;
        let mut click_ws = raw_ws;
        click_ws.time = Some(0.5);
        click_ws.events = vec![
            egui::Event::PointerMoved(merge_pt_ws),
            egui::Event::PointerButton {
                pos: merge_pt_ws,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: merge_pt_ws,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(click_ws, |ctx| {
            ws_act = crate::ui::modals::render_compare_merge_modal(
                ctx,
                &mut ws_state,
                &active_ws,
                &ws_packs,
                &mods_by_id,
                &mods_by_norm_key,
            );
        });
        assert!(
            ws_act.is_none(),
            "Disabled Merge button must not fire when selected source pack has contradictory metadata"
        );
    }

    #[test]
    fn open_paste_modal_detects_same_size_edit_on_ephemeral_identity_while_focused() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "eph_host");
        let peer = make_engine(tmp.path(), "eph_peer");

        let pack = Modpack {
            id: "p_eph".into(),
            game: GameId::Ets2,
            name: "Ephemeral Convoy".into(),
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
        let mod_path = PathBuf::from(&app.engine.mods_by_id.get("live_mod").unwrap().file_path);

        // Drive focused Paste verification to Convoy Ready
        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        let focused_input = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(focused_input.clone(), |ctx| {
            app.paste_modal.preview = Some(app.engine.parse_share(&app.paste_modal.input).unwrap());
            app.start_paste_hashing(ctx, &["live_mod".into()], false);
        });
        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );

        // Simulate an ephemeral (non-persisted) verification snapshot for this active generation:
        // remove from persistent verified_identities and track only in paste_ephemeral_identities.
        let key = mod_path.to_string_lossy().into_owned();
        let live_id = match probe_mod_disk_state(&mod_path, false) {
            DiskProbe::Present(id) => id,
            other => panic!("expected present archive, got {other:?}"),
        };
        app.engine.verified_identities.remove(&key);
        app.tasks.paste_ephemeral_identities.insert(
            key.clone(),
            PasteEphemeralEntry {
                identity: live_id,
                needs_post_window_rehash: false,
                recorded_at: Instant::now(),
            },
        );

        // When disk file is untouched, periodic focused check must NOT spawn an idle rehash loop
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(3);
        let _ = ctx.run(focused_input.clone(), |ctx| {
            app.check_open_modal_freshness(ctx);
        });
        assert!(
            app.tasks.paste_hash_task.is_none(),
            "Unchanged ephemeral archive must not trigger an idle rehash loop"
        );

        // Overwrite with DIFFERENT content of IDENTICAL length (same byte size!) and distinct mtime
        let orig_len = fs::metadata(&mod_path).unwrap().len();
        make_zip_mod(&mod_path, "test.sii", b"MUTATED_99999");
        assert_eq!(fs::metadata(&mod_path).unwrap().len(), orig_len);
        let f = fs::OpenOptions::new().write(true).open(&mod_path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_555))
            .unwrap();
        drop(f);

        // Focused periodic freshness check MUST detect the ephemeral FileIdentity change despite identical size
        app.tasks.last_modal_disk_check = Instant::now() - Duration::from_secs(3);
        let _ = ctx.run(focused_input.clone(), |ctx| {
            app.check_open_modal_freshness(ctx);
        });
        assert!(
            app.tasks.paste_hash_task.is_some(),
            "Same-size overwrite on an ephemeral-verified archive must trigger focused rehash"
        );
        assert_ne!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready,
            "Convoy Ready must be downgraded immediately when ephemeral rehash starts"
        );

        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let final_prev = app.paste_modal.preview.as_ref().unwrap();
        assert_eq!(final_prev.convoy_readiness, ConvoyReadiness::NotReady);
        assert!(final_prev.items[0].fingerprint_mismatch);
    }

    #[cfg(unix)]
    #[test]
    fn open_paste_modal_rehashes_unix_racy_ephemeral_archive_after_window() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = make_engine(tmp.path(), "racy_host");
        let peer = make_engine(tmp.path(), "racy_peer");

        let pack = Modpack {
            id: "p_racy".into(),
            game: GameId::Ets2,
            name: "Unix Racy Convoy".into(),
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
        let mod_path = PathBuf::from(&app.engine.mods_by_id.get("live_mod").unwrap().file_path);
        let key = mod_path.to_string_lossy().into_owned();

        // Rewrite freshly right before verification so ctime is inside the Unix 25 ms race window
        make_zip_mod(&mod_path, "test.sii", b"payload_12345");
        let fixed_mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_111);
        fs::OpenOptions::new()
            .write(true)
            .open(&mod_path)
            .unwrap()
            .set_modified(fixed_mtime)
            .unwrap();

        app.paste_modal.open = true;
        app.paste_modal.input = share_code.clone();
        app.paste_modal.last_parsed_input = share_code.clone();
        let focused_input = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        let _ = ctx.run(focused_input.clone(), |ctx| {
            app.paste_modal.preview = Some(app.engine.parse_share(&app.paste_modal.input).unwrap());
            app.start_paste_hashing(ctx, &["live_mod".into()], false);
        });
        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // Fresh archive inside 25 ms window must NOT be persisted into verified_identities;
        // it must be tracked ephemerally with needs_post_window_rehash = true.
        assert_eq!(
            app.paste_modal.preview.as_ref().unwrap().convoy_readiness,
            ConvoyReadiness::Ready
        );
        assert!(
            !app.engine.verified_identities.contains_key(&key),
            "Racy archive must stay out of persistent verified_identities"
        );
        assert!(
            app.tasks
                .paste_ephemeral_identities
                .get(&key)
                .is_some_and(|e| e.needs_post_window_rehash),
            "Racy archive must be scheduled for one post-window rehash"
        );

        // Immediately overwrite with same-length different content and restored mtime
        make_zip_mod(&mod_path, "test.sii", b"TAMPERED_9999");
        fs::OpenOptions::new()
            .write(true)
            .open(&mod_path)
            .unwrap()
            .set_modified(fixed_mtime)
            .unwrap();

        // Wait past the 25 ms coarse-clock race window and tick focused freshness (NO focus loss)
        std::thread::sleep(Duration::from_millis(40));
        let _ = ctx.run(focused_input.clone(), |ctx| {
            app.check_open_modal_freshness(ctx);
        });
        assert!(
            app.tasks.paste_hash_task.is_some(),
            "Post-window focused check must trigger background rehash for initially racy archive"
        );

        for _ in 0..80 {
            app.poll_background_tasks(&ctx);
            if app.tasks.paste_hash_task.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let final_prev = app.paste_modal.preview.as_ref().unwrap();
        assert_eq!(final_prev.convoy_readiness, ConvoyReadiness::NotReady);
        assert!(final_prev.items[0].fingerprint_mismatch);
    }

    #[test]
    fn apply_modal_renders_label_changes_unrelated_journal_warning_and_disables_noop_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = make_engine(tmp.path(), "apply_ui_v133");
        let docs = engine.paths.ets2_docs_dir.clone().unwrap();
        let prof_dir = docs.join("profiles").join("4d61696e");
        fs::create_dir_all(&prof_dir).unwrap();
        let sii_path = prof_dir.join("profile.sii");
        fs::write(
            &sii_path,
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Main\"\n active_mods: 1\n active_mods[0]: \"live_mod|Old Label\"\n}\n}\n",
        )
        .unwrap();

        // Plant an unrelated malformed recovery journal in pending_applies/other.json
        let pending_dir = engine.store.data_dir.join("pending_applies");
        fs::create_dir_all(&pending_dir).unwrap();
        fs::write(pending_dir.join("other.json"), "{").unwrap();

        let pack = Modpack {
            id: "pack_lbl".into(),
            game: GameId::Ets2,
            name: "Label Pack".into(),
            description: String::new(),
            game_version: Some("1.62.4.2".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "live_mod".into(),
                display_name: "New Label".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: Some("1.0".into()),
                note: None,
            }],
        };

        let mut app = HaulPackApp::new_for_test(engine);
        let diff_lbl = app
            .engine
            .diff_profile("ets2:local:4d61696e", &pack)
            .expect("Unrelated damaged journal must not block Apply modal preview");
        assert!(diff_lbl.has_changes);
        assert_eq!(diff_lbl.label_changes.len(), 1);
        assert!(!diff_lbl.recovery_warnings.is_empty());

        app.apply_modal = crate::ui::modals::ApplyModalState {
            open: true,
            profile_id: "ets2:local:4d61696e".into(),
            pack_id: pack.id.clone(),
            game: GameId::Ets2,
            pack_snapshot: Some(pack.clone()),
            diff: Some(diff_lbl),
            error: None,
        };

        fn collect_texts(shape: &egui::epaint::Shape, dst: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => dst.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, dst);
                    }
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let out_lbl = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let mut texts = Vec::new();
        for cs in &out_lbl.shapes {
            collect_texts(&cs.shape, &mut texts);
        }
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Old Label") && t.contains("New Label")),
            "Apply modal must disclose display-name label updates, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("other.json")),
            "Apply modal must keep unrelated damaged journal warning visible, got: {texts:?}"
        );

        // Apply disclosed label change via real confirmation handler
        app.handle_apply_confirmed_inner("ets2:local:4d61696e", &pack.id, true);
        assert!(!app.apply_modal.open);
        let after_bytes = fs::read(&sii_path).unwrap();
        let backups_after = app.engine.list_backups().len();

        // Re-open Apply modal now that load order & labels match: button shows "Already Up to Date" and is disabled
        let diff_noop = app
            .engine
            .diff_profile("ets2:local:4d61696e", &pack)
            .unwrap();
        assert!(!diff_noop.has_changes);
        app.apply_modal = crate::ui::modals::ApplyModalState {
            open: true,
            profile_id: "ets2:local:4d61696e".into(),
            pack_id: pack.id.clone(),
            game: GameId::Ets2,
            pack_snapshot: Some(pack.clone()),
            diff: Some(diff_noop),
            error: None,
        };
        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let out_noop = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let mut noop_texts = Vec::new();
        for cs in &out_noop.shapes {
            collect_texts(&cs.shape, &mut noop_texts);
        }
        assert!(
            noop_texts.iter().any(|t| t.contains("Already Up to Date")),
            "Zero-change Apply modal must show 'Already Up to Date', got: {noop_texts:?}"
        );

        // Even if invoked programmatically, zero-change Apply writes 0 bytes and creates 0 backups
        app.handle_apply_confirmed_inner("ets2:local:4d61696e", &pack.id, true);
        assert_eq!(fs::read(&sii_path).unwrap(), after_bytes);
        assert_eq!(app.engine.list_backups().len(), backups_after);
    }

    #[test]
    fn v140_ui_drag_drop_delete_modal_compat_filter_get_mods_and_apply_outdated_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let ws_dir = docs.join("ws");
        let prof_dir = docs.join("profiles").join("4d61696e");
        let drop_dir = tmp.path().join("drop");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();
        fs::create_dir_all(&drop_dir).unwrap();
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

        let old_dir = mod_dir.join("legacy_truck");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(
            old_dir.join("manifest.sii"),
            "SiiNunit\n{\nmod_package : .m {\n display_name: \"Legacy Truck\"\n compatible_versions[]: \"1.50.*\"\n}\n}\n",
        )
        .unwrap();

        let ok_dir = mod_dir.join("fresh_truck");
        fs::create_dir_all(&ok_dir).unwrap();
        fs::write(
            ok_dir.join("manifest.sii"),
            "SiiNunit\n{\nmod_package : .m {\n display_name: \"Fresh Truck\"\n compatible_versions[]: \"1.62.*\"\n}\n}\n",
        )
        .unwrap();

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(ws_dir.to_string_lossy().into_owned()),
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();
        let pack = store
            .create_pack(
                GameId::Ets2,
                "Test Pack".into(),
                String::new(),
                None,
                None,
                vec![ModpackItem {
                    package_id: "legacy_truck".into(),
                    display_name: "Legacy Truck".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                }],
            )
            .unwrap();

        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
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

        let mut app = HaulPackApp::new_for_test(engine);
        app.packs = vec![pack.clone()];
        app.selected_pack_id = Some(pack.id.clone());

        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 860.0),
            )),
            ..Default::default()
        };

        // 1. OS drag-and-drop nested .zip bundle installs inner .scs and adds it to active pack
        let inner_scs = drop_dir.join("dropped_inner.scs");
        make_zip_mod(&inner_scs, "data.sii", b"hello");
        let inner_bytes = fs::read(&inner_scs).unwrap();
        let bundle_zip = drop_dir.join("bundle_drop.zip");
        {
            let f = fs::File::create(&bundle_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("pkg/dropped_inner.scs", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&inner_bytes).unwrap();
            zw.finish().unwrap();
        }
        let mut raw_drop = raw.clone();
        raw_drop.dropped_files = vec![egui::DroppedFile {
            path: Some(bundle_zip),
            ..Default::default()
        }];
        let _ = ctx.run(raw_drop, |ctx| {
            app.render_modals(ctx);
        });
        assert!(app.tasks.local_install_task.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.tasks.local_install_task.is_some() && Instant::now() < deadline {
            app.poll_background_tasks(&ctx);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(app.tasks.local_install_task.is_none());
        assert!(app.engine.mods_by_id.contains_key("dropped_inner"));
        assert!(app
            .active_pack()
            .unwrap()
            .items
            .iter()
            .any(|i| i.package_id == "dropped_inner"));

        // 2. Library view compatibility filter distinguishes Outdated, Universal, and Unknown (P3-02)
        app.library_state.compat_filter = crate::ui::views::CompatFilterTab::Outdated;
        let counts_162 =
            crate::types::CachedLibraryCompatCounts::compute(&app.engine.mods, Some("1.62.4.2"));
        let out_lib = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_library_view(
                    ui,
                    &mut app.library_state,
                    &app.engine.mods,
                    &app.textures,
                    true,
                    &HashSet::new(),
                    &counts_162,
                    false,
                    0,
                    "ETS2",
                    Some("1.62.4.2"),
                );
            });
        });
        let mut lib_texts = Vec::new();
        for cs in &out_lib.shapes {
            collect_texts(&cs.shape, &mut lib_texts);
        }
        assert!(lib_texts.iter().any(|t| t.contains("Legacy Truck")));
        assert!(!lib_texts.iter().any(|t| t.contains("Fresh Truck")));

        // P3-02: When game_version is None, a version-restricted mod MUST appear under Unknown, NOT Universal
        let counts_none = crate::types::CachedLibraryCompatCounts::compute(&app.engine.mods, None);
        app.library_state.compat_filter = crate::ui::views::CompatFilterTab::Universal;
        let out_univ = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_library_view(
                    ui,
                    &mut app.library_state,
                    &app.engine.mods,
                    &app.textures,
                    true,
                    &HashSet::new(),
                    &counts_none,
                    false,
                    0,
                    "ETS2",
                    None,
                );
            });
        });
        let mut univ_texts = Vec::new();
        for cs in &out_univ.shapes {
            collect_texts(&cs.shape, &mut univ_texts);
        }
        assert!(
            !univ_texts.iter().any(|t| t.contains("Legacy Truck")),
            "version-restricted mod must not appear under Universal when game version is unknown"
        );
        app.library_state.compat_filter = crate::ui::views::CompatFilterTab::Unknown;
        let out_unk = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_library_view(
                    ui,
                    &mut app.library_state,
                    &app.engine.mods,
                    &app.textures,
                    true,
                    &HashSet::new(),
                    &counts_none,
                    false,
                    0,
                    "ETS2",
                    None,
                );
            });
        });
        let mut unk_texts = Vec::new();
        for cs in &out_unk.shapes {
            collect_texts(&cs.shape, &mut unk_texts);
        }
        assert!(unk_texts.iter().any(|t| t.contains("Legacy Truck")));

        // 3. Delete modal opens with pack references and honest recoverable Mod Trash text
        app.open_delete_mod_modal("legacy_truck");
        assert!(app.delete_mod_modal.open);
        assert_eq!(app.delete_mod_modal.referenced_packs.len(), 1);
        let _ = ctx.run(raw.clone(), |ctx| {
            let _ =
                crate::ui::modals::render_delete_mod_modal(ctx, &mut app.delete_mod_modal, "ETS2");
        });
        let out_del = ctx.run(raw.clone(), |ctx| {
            let _ =
                crate::ui::modals::render_delete_mod_modal(ctx, &mut app.delete_mod_modal, "ETS2");
        });
        let mut del_texts = Vec::new();
        for cs in &out_del.shapes {
            collect_texts(&cs.shape, &mut del_texts);
        }
        assert!(del_texts.iter().any(|t| t.contains("Legacy Truck")));
        assert!(del_texts.iter().any(|t| t.contains("Test Pack")));
        assert!(del_texts.iter().any(|t| t.contains("Mod Trash")));

        // 4. Get Mods tab renders all 6 curated ETS2 sources & direct download section
        let out_gm = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::get_mods_view::render_get_mods_view(
                    ui,
                    &mut app.get_mods_state,
                    GameId::Ets2,
                    &app.downloads,
                    false,
                    false,
                );
            });
        });
        let mut gm_texts = Vec::new();
        for cs in &out_gm.shapes {
            collect_texts(&cs.shape, &mut gm_texts);
        }
        assert!(gm_texts.iter().any(|t| t.contains("Steam Workshop (ETS2)")));
        assert!(gm_texts.iter().any(|t| t.contains("TruckyMods (ETS2)")));
        assert!(gm_texts.iter().any(|t| t.contains("ProMods")));
        assert!(gm_texts.iter().any(|t| t.contains("Grimes Weather Mods")));
        assert!(gm_texts
            .iter()
            .any(|t| t.contains("Direct Download from HTTPS Archive URL")));

        // 5. Apply modal renders non-blocking outdated mod warning
        let diff = app
            .engine
            .diff_profile("ets2:local:4d61696e", app.active_pack().unwrap())
            .unwrap();
        assert_eq!(diff.outdated_enabled.len(), 1);
        app.apply_modal = crate::ui::modals::ApplyModalState {
            open: true,
            profile_id: "ets2:local:4d61696e".into(),
            pack_id: pack.id.clone(),
            game: GameId::Ets2,
            pack_snapshot: app.active_pack().cloned(),
            diff: Some(diff),
            error: None,
        };
        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let out_apply = ctx.run(raw, |ctx| {
            let _ = crate::ui::modals::render_apply_modal(ctx, &mut app.apply_modal, "ETS2");
        });
        let mut apply_texts = Vec::new();
        for cs in &out_apply.shapes {
            collect_texts(&cs.shape, &mut apply_texts);
        }
        assert!(
            apply_texts
                .iter()
                .any(|t| t.contains("Version warning (non-blocking)") && t.contains("1.62.4.2")),
            "Apply modal must display outdated version warning, got: {apply_texts:?}"
        );
    }

    #[test]
    fn round1_ui_regressions_downloads_watch_game_switch_undo_cancel_and_pack_binding() {
        use crate::ets2::discovery::discover_ets2_paths;
        use crate::ets2::mod_scanner::scan_all_mods;
        use crate::store::PackStore;
        use crate::types::{AppSettings, GamePathOverrides, ModSource, ModpackItem};
        use crate::ui::app::ActiveTab;

        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let ws_dir = docs.join("ws");
        let dl_dir = tmp.path().join("downloads");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::create_dir_all(&dl_dir).unwrap();
        fs::write(
            docs.join("game.log.txt"),
            "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2\n",
        )
        .unwrap();

        let mod_a = mod_dir.join("alpha_truck.scs");
        make_zip_mod(&mod_a, "data_a.sii", b"alpha");
        let mod_b = mod_dir.join("beta_truck.scs");
        make_zip_mod(&mod_b, "data_b.sii", b"beta");

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(ws_dir.to_string_lossy().into_owned()),
            },
            ..Default::default()
        };
        store.save_settings(settings.clone()).unwrap();

        let pack_a = store
            .create_pack(
                GameId::Ets2,
                "Pack A".into(),
                String::new(),
                None,
                None,
                vec![ModpackItem {
                    package_id: "alpha_truck".into(),
                    display_name: "Alpha".into(),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                }],
            )
            .unwrap();
        let pack_b = store
            .create_pack(
                GameId::Ets2,
                "Pack B".into(),
                String::new(),
                None,
                None,
                vec![],
            )
            .unwrap();

        let paths = discover_ets2_paths(&settings);
        let mut scan_cache = HashMap::new();
        let (mods, internal_paths_by_pkg, scan_warnings) =
            scan_all_mods(&paths, &HashMap::new(), &mut scan_cache);
        let mods_by_id = mods
            .iter()
            .map(|m| (m.package_id.clone(), m.clone()))
            .collect();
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

        let mut app = HaulPackApp::new_for_test(engine);
        app.packs = vec![pack_a.clone(), pack_b.clone()];
        app.selected_pack_id = Some(pack_a.id.clone());
        app.active_tab = ActiveTab::GetMods;
        assert!(!app.paste_modal.open && !app.share_modal.open);

        let ctx = egui::Context::default();
        let raw_focused = egui::RawInput {
            focused: true,
            ..Default::default()
        };

        // 1. P2-01: Downloads watcher fires on ActiveTab::GetMods with NO modal open
        app.tasks.downloads_baseline_ready = false;
        app.tasks.last_downloads_dir_mtime = None;
        app.tasks.was_focused_downloads = false;
        let dl_mod1 = dl_dir.join("browser_dl.scs");
        make_zip_mod(&dl_mod1, "data_dl.sii", b"dl");
        let _ = ctx.run(raw_focused.clone(), |ctx| {
            app.check_downloads_folder_watch_dir(ctx, &dl_dir);
        });
        assert!(
            app.tasks.downloads_scan_task.is_some(),
            "Downloads watcher must trigger scan on GetMods with no modal open"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.tasks.downloads_scan_task.is_some() && Instant::now() < deadline {
            app.poll_background_tasks(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(app.downloads.len(), 1);
        assert!(app.toast.is_none(), "initial baseline scan must not toast");

        // 2. P3-01: Switching games and rescanning the same Downloads must NOT falsely toast
        assert!(app.switch_active_game(&ctx, GameId::Ats, false));
        app.toast = None;
        app.spawn_downloads_scan_in_dir(&ctx, dl_dir.clone());
        let deadline2 = Instant::now() + Duration::from_secs(3);
        while app.tasks.downloads_scan_task.is_some() && Instant::now() < deadline2 {
            app.poll_background_tasks(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            app.toast.is_none(),
            "game switch must NOT falsely re-announce previously seen downloads, got: {:?}",
            app.toast
        );
        assert!(app.switch_active_game(&ctx, GameId::Ets2, false));
        app.select_pack(Some(pack_a.id.clone()), false);

        // 3. P2-02: Direct download completion adds to initiating Pack A even after switching to Pack B
        let canon_mod_dir = fs::canonicalize(&mod_dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let dl_gen = app.tasks.bump_url_download();
        app.tasks.download_url_task = Some(DownloadUrlTask {
            rx,
            downloaded_bytes: Arc::new(AtomicU64::new(100)),
            total_bytes: Arc::new(AtomicU64::new(100)),
            cancel: Arc::new(AtomicBool::new(false)),
            committing: Arc::new(AtomicBool::new(false)),
            game: GameId::Ets2,
            settings_gen: app.tasks.settings_gen,
            canonical_mod_dir: canon_mod_dir.clone(),
            target_pack_id: Some(pack_a.id.clone()),
            url: "https://example.com/beta_truck.scs".into(),
            gen: dl_gen,
        });
        app.get_mods_state.downloading_url = true;
        // User switches active pack to Pack B while download is in flight
        app.select_pack(Some(pack_b.id.clone()), false);
        tx.send(Ok(DirectDownloadOutcome {
            installed_stems: vec!["beta_truck".into()],
            file_name: "beta_truck.scs".into(),
            bytes_downloaded: 100,
        }))
        .unwrap();
        app.poll_background_tasks(&ctx);
        assert!(app
            .engine
            .store
            .get_pack(&pack_a.id)
            .unwrap()
            .items
            .iter()
            .any(|i| i.package_id == "beta_truck"));
        assert!(
            !app.engine
                .store
                .get_pack(&pack_b.id)
                .unwrap()
                .items
                .iter()
                .any(|i| i.package_id == "beta_truck"),
            "Pack B must NOT receive a download initiated from Pack A"
        );

        // 4. P1-02: Cancel retains DownloadUrlTask until worker acknowledges and blocks game switch
        let (tx_c, rx_c) = mpsc::channel();
        let dl_gen2 = app.tasks.bump_url_download();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        app.tasks.download_url_task = Some(DownloadUrlTask {
            rx: rx_c,
            downloaded_bytes: Arc::new(AtomicU64::new(50)),
            total_bytes: Arc::new(AtomicU64::new(100)),
            cancel: Arc::clone(&cancel_flag),
            committing: Arc::new(AtomicBool::new(false)),
            game: GameId::Ets2,
            settings_gen: app.tasks.settings_gen,
            canonical_mod_dir: canon_mod_dir,
            target_pack_id: Some(pack_a.id.clone()),
            url: "https://example.com/slow.scs".into(),
            gen: dl_gen2,
        });
        app.get_mods_state.downloading_url = true;
        app.cancel_direct_url_download();
        assert!(cancel_flag.load(Ordering::SeqCst));
        assert!(app.get_mods_state.cancelling);
        assert!(
            app.tasks.download_url_task.is_some(),
            "task must remain tracked until worker finishes cleanup"
        );
        assert!(
            !app.switch_active_game(&ctx, GameId::Ats, false),
            "game switch must stay blocked while cancel is pending"
        );
        tx_c.send(Err(DirectDownloadError::Cancelled)).unwrap();
        app.poll_background_tasks(&ctx);
        assert!(app.tasks.download_url_task.is_none());
        assert!(!app.get_mods_state.downloading_url);
        assert!(!app.get_mods_state.cancelling);

        // 5. P2-06: Undo/redo after uninstall + cleanup NEVER resurrects deleted mod
        app.select_pack(Some(pack_a.id.clone()), false);
        // Push an edit so Pack A has both undo and redo history containing alpha_truck
        let mut edited = app.active_pack().unwrap().clone();
        edited.items.reverse();
        assert!(app.save_pack_update(edited, true));
        assert!(app.can_undo());
        let del_res = app.engine.delete_local_mod("alpha_truck", true).unwrap();
        app.sync_ui_from_engine(None, false);
        app.reconcile_history_after_mod_delete(&del_res.affected_pack_ids, &del_res.package_id);
        app.perform_undo();
        assert!(
            !app.active_pack()
                .unwrap()
                .items
                .iter()
                .any(|i| i.package_id == "alpha_truck"),
            "Ctrl+Z after uninstall cleanup must NEVER resurrect deleted mod"
        );
        app.perform_redo();
        assert!(
            !app.active_pack()
                .unwrap()
                .items
                .iter()
                .any(|i| i.package_id == "alpha_truck"),
            "Ctrl+Y after uninstall cleanup must NEVER resurrect deleted mod"
        );

        // 6. N-1: Spawning a new Downloads scan cancels the previous scan's cancel token
        let (_tx_old, rx_old) = mpsc::channel();
        let old_cancel = Arc::new(AtomicBool::new(false));
        app.tasks.downloads_scan_task = Some(DownloadsScanTask {
            rx: rx_old,
            cancel: Arc::clone(&old_cancel),
            gen: app.tasks.downloads_scan_gen,
        });
        app.spawn_downloads_scan_in_dir(&ctx, dl_dir.clone());
        assert!(
            old_cancel.load(Ordering::SeqCst),
            "spawning a replacement Downloads scan must cancel the prior in-flight scan"
        );
        let deadline3 = Instant::now() + Duration::from_secs(3);
        while app.tasks.downloads_scan_task.is_some() && Instant::now() < deadline3 {
            app.poll_background_tasks(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }

        // 7. N-3: Committing flag resets to false after each item in a batch so subsequent items stay cancellable
        let batch_commit_flag = Arc::new(AtomicBool::new(false));
        let item_scs = dl_dir.join("batch_one.scs");
        make_zip_mod(&item_scs, "b1.sii", b"one");
        let batch_report = crate::ets2::engine::install_dropped_paths_into_dir(
            &mod_dir,
            &app.engine.mods_by_id,
            vec![item_scs],
            false,
            None,
            Some(&batch_commit_flag),
        )
        .unwrap();
        assert!(batch_report.any_committed);
        assert!(
            !batch_commit_flag.load(Ordering::SeqCst),
            "committing flag must reset to false after item commit completes"
        );
    }

    #[test]
    fn crash_log_clear_ui_and_workshop_compat_badges_work_end_to_end() {
        use crate::ets2::discovery::discover_ets2_paths;
        use crate::ets2::mod_scanner::scan_all_mods;
        use crate::store::PackStore;
        use crate::types::{AppSettings, ClearCrashLogMode, GamePathOverrides};

        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let ws_dir = docs.join("ws");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(
            docs.join("game.log.txt"),
            "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2s\n00:00:05.000 : <ERROR> broken mod\n",
        )
        .unwrap();
        fs::write(
            docs.join("game.crash.txt"),
            "Crash log created on: Fri Dec 25 2026\nException code: C0000005\n",
        )
        .unwrap();

        // Outdated Workshop mod with `informational: true` universal placeholder
        let outdated_ws = ws_dir.join("1787041596");
        fs::create_dir_all(outdated_ws.join("universal")).unwrap();
        fs::create_dir_all(outdated_ws.join("160_content")).unwrap();
        fs::write(
            outdated_ws.join("versions.sii"),
            "SiiNunit {\npackage_version_info : .universal {\n package_name: \"universal\"\n informational: true\n}\npackage_version_info : .160_content {\n package_name: \"160_content\"\n compatible_versions[]: \"1.60.*\"\n}\n}\n",
        )
        .unwrap();
        fs::write(
            outdated_ws.join("universal/manifest.sii"),
            "SiiNunit {\n mod_package : .m {\n display_name: \"Old Rain\"\n }\n}\n",
        )
        .unwrap();
        fs::write(
            outdated_ws.join("160_content/manifest.sii"),
            "SiiNunit {\n mod_package : .m {\n display_name: \"Old Rain\"\n }\n}\n",
        )
        .unwrap();

        // Compatible .scs-packaged Workshop mod
        let compat_ws = ws_dir.join("648591060");
        fs::create_dir_all(&compat_ws).unwrap();
        fs::write(
            compat_ws.join("versions.sii"),
            "SiiNunit {\npackage_version_info : .sound {\n package_name: \"sound\"\n compatible_versions[]: \"1.62.*\"\n}\n}\n",
        )
        .unwrap();
        make_zip_mod(&compat_ws.join("sound.scs"), "sound.sii", b"sound");

        let store = PackStore::new(Some(tmp.path().join("data")));
        let settings = AppSettings {
            active_game: GameId::Ets2,
            ets2_paths: GamePathOverrides {
                docs_dir: Some(docs.to_string_lossy().into_owned()),
                local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                steam_workshop_dir: Some(ws_dir.to_string_lossy().into_owned()),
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
        let mut app = HaulPackApp::new_for_test(engine);

        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.job.text.clone()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 860.0),
            )),
            ..Default::default()
        };

        // 1. Crash Log view shows Clear Logs initially and expands to Clear Crash Only + Clear All Logs on confirm
        let out1 = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_crash_log_view(
                    ui,
                    &mut app.crash_log_state,
                    &app.crash_log,
                    false,
                    false,
                );
            });
        });
        let mut t1 = Vec::new();
        for cs in &out1.shapes {
            collect_texts(&cs.shape, &mut t1);
        }
        assert!(t1.iter().any(|t| t.contains("Clear Logs")));

        app.crash_log_state.confirm_clear_logs = true;
        let out2 = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_crash_log_view(
                    ui,
                    &mut app.crash_log_state,
                    &app.crash_log,
                    false,
                    false,
                );
            });
        });
        let mut t2 = Vec::new();
        for cs in &out2.shapes {
            collect_texts(&cs.shape, &mut t2);
        }
        assert!(t2.iter().any(|t| t.contains("Clear Crash Only")));
        assert!(t2.iter().any(|t| t.contains("Clear All Logs")));

        // 2. Clearing all logs empties crash report while preserving 1.62.4.2 compatibility badges!
        app.engine
            .clear_crash_logs_checked(ClearCrashLogMode::AllLogs, false)
            .unwrap();
        app.sync_ui_from_engine(None, true);
        assert_eq!(app.crash_log.error_count, 0);
        assert!(!app.crash_log.crash_file_exists);
        assert_eq!(app.status.ets2_version.as_deref(), Some("1.62.4.2"));
        assert_eq!(app.incompatible_mod_ids.len(), 1);

        let out_lib = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_library_view(
                    ui,
                    &mut app.library_state,
                    &app.engine.mods,
                    &app.textures,
                    false,
                    &HashSet::new(),
                    &app.library_compat_counts,
                    app.rescanning_library,
                    0,
                    "ETS2",
                    app.status.ets2_version.as_deref(),
                );
            });
        });
        let mut lib_texts = Vec::new();
        for cs in &out_lib.shapes {
            collect_texts(&cs.shape, &mut lib_texts);
        }
        assert!(
            lib_texts.iter().any(|t| {
                t.contains("1 outdated")
                    && t.contains("1 version-verified")
                    && t.contains("ETS2 1.62.4.2")
            }),
            "Library summary must flag outdated Workshop mod even after clearing game.log.txt, got: {lib_texts:?}"
        );
        assert!(lib_texts.iter().any(|t| t == "Compatible (1)"));
        assert!(lib_texts.iter().any(|t| t == "Outdated (1)"));
    }

    #[test]
    fn async_library_rescan_cached_counts_diagnostics_and_update_banner_work() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("ets2_docs");
        let mod_dir = docs.join("mod");
        let ws_dir = docs.join("ws");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(
            docs.join("game.log.txt"),
            "00:00:01.000 : Euro Truck Simulator 2 init ver.1.62.4.2s\n",
        )
        .unwrap();

        let data_dir = tmp.path().join("data");
        let store = crate::store::PackStore::new(Some(data_dir.clone()));
        store
            .save_settings(crate::types::AppSettings {
                active_game: GameId::Ets2,
                ets2_paths: crate::types::GamePathOverrides {
                    docs_dir: Some(docs.to_string_lossy().into_owned()),
                    local_mod_dir: Some(mod_dir.to_string_lossy().into_owned()),
                    steam_workshop_dir: Some(ws_dir.to_string_lossy().into_owned()),
                },
                ..Default::default()
            })
            .unwrap();
        let mut engine = Engine::new_empty_in(data_dir.clone());
        engine.refresh();
        let mut app = HaulPackApp::new_for_test(engine);
        assert_eq!(app.engine.mods.len(), 0);
        assert_eq!(app.library_compat_counts.all.compatible, 0);

        // Add a new local mod on disk and rescan asynchronously off the UI thread
        let mod_a = mod_dir.join("new_async_mod");
        fs::create_dir_all(&mod_a).unwrap();
        fs::write(
            mod_a.join("manifest.sii"),
            "SiiNunit {\n mod_package : .m {\n display_name: \"Async Scanned Mod\"\n compatible_versions[]: \"1.62.*\"\n }\n}\n",
        )
        .unwrap();

        let ctx = egui::Context::default();
        app.spawn_library_rescan(&ctx, true);
        assert!(app.rescanning_library);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.rescanning_library && Instant::now() < deadline {
            app.poll_background_tasks(&ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!app.rescanning_library, "async rescan must complete");
        assert_eq!(app.engine.mods.len(), 1);
        assert_eq!(app.library_compat_counts.all.compatible, 1);
        assert_eq!(app.library_compat_counts.local.compatible, 1);

        // Silent startup update failure must not populate an error in Settings
        app.startup_update_check_silent = true;
        let (tx_err, rx_err) = mpsc::channel();
        app.tasks.update_check_rx = Some(rx_err);
        tx_err.send(Err("offline".into())).unwrap();
        app.poll_background_tasks(&ctx);
        assert!(app.settings_draft.update_result.is_none());

        // Settings view renders Diagnostics & Support card + startup update toggle cleanly
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        let cur = app.engine.store.get_settings();
        let out_set = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = crate::ui::views::render_settings_view(
                    ui,
                    &mut app.settings_draft,
                    &cur,
                    &app.status,
                    &app.game_config,
                    &app.engine.store.data_dir,
                    true,
                );
            });
        });
        fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut set_texts = Vec::new();
        for cs in &out_set.shapes {
            collect_texts(&cs.shape, &mut set_texts);
        }
        assert!(set_texts
            .iter()
            .any(|t| t.contains("Diagnostics & Support Logs")));
        assert!(set_texts
            .iter()
            .any(|t| t.contains("Previous app panic recorded")));
        assert!(set_texts
            .iter()
            .any(|t| t.contains("Check GitHub Releases for updates automatically")));

        // P1-1 regression: an intervening synchronous refresh/delete MUST invalidate an in-flight
        // background rescan so stale snapshots can never resurrect deleted mods.
        let (stale_tx, stale_rx) = mpsc::channel();
        let stale_gen = app.tasks.library_rescan_gen;
        let stale_snapshot = Engine::run_background_rescan(
            data_dir.clone(),
            app.engine.store.get_settings(),
            app.engine.scan_cache.clone(),
        );
        assert_eq!(stale_snapshot.mods.len(), 1);
        app.tasks.library_rescan_task = Some(LibraryRescanTask {
            rx: stale_rx,
            game: GameId::Ets2,
            settings_gen: app.tasks.settings_gen,
            gen: stale_gen,
            notify_on_complete: true,
        });
        app.rescanning_library = true;

        // Delete the mod on disk and run a synchronous refresh + sync_ui_from_engine while stale rescan is in flight
        fs::remove_dir_all(&mod_a).unwrap();
        app.refresh_all();
        assert_eq!(app.engine.mods.len(), 0);
        assert!(!app.rescanning_library);

        // Even when the stale background worker delivers its older 1-mod snapshot, it MUST be ignored
        let _ = stale_tx.send(stale_snapshot);
        app.poll_background_tasks(&ctx);
        assert_eq!(
            app.engine.mods.len(),
            0,
            "stale in-flight rescan must never resurrect a deleted mod"
        );
    }
}
