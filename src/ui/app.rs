use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::downloads::{scan_downloads_dir_cancellable, DownloadCandidate};
use crate::ets2::engine::{check_for_updates, Engine};
use crate::ets2::game_config::{read_game_config, GameConfigValues};
use crate::ets2::share_codec::build_normalized_mod_index;
use crate::ets2::steam_api::fetch_workshop_metadata;
use crate::types::{
    BackupEntry, CachedLibraryCompatCounts, ConflictReport, CrashLogReport, GameId, Modpack,
    ModpackItem, ProfileInfo, SystemStatus,
};
use crate::ui::background_tasks::{AsyncCoordinator, DownloadsScanTask};
use crate::ui::get_mods_view::GetModsState;
use crate::ui::load_order::LoadOrderState;
use crate::ui::modals::{
    AddModsModalState, ApplyModalState, ArchiveBrowserState, CompareMergeModalState,
    ConflictDiffState, DeleteModModalState, FolderOverwriteModalState, PasteModalState,
    ShareModalState,
};
use crate::ui::theme::{apply_theme, install_fonts, palette};
use crate::ui::views::{CrashLogState, LibraryState, ProfilesState, SettingsDraft};

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum ActiveTab {
    Pack,
    Library,
    GetMods,
    Profiles,
    CrashLog,
    Settings,
}

pub(crate) type CollectionResult = Result<(String, Vec<(String, String)>), String>;

pub struct HaulPackApp {
    pub(crate) engine: Engine,
    pub(crate) status: SystemStatus,
    pub(crate) profiles: Vec<ProfileInfo>,
    pub(crate) backups: Vec<BackupEntry>,
    pub(crate) packs: Vec<Modpack>,
    pub(crate) selected_pack_id: Option<String>,
    pub(crate) active_tab: ActiveTab,
    pub(crate) light_theme: bool,

    pub(crate) draft_name: String,
    pub(crate) pack_filter: String,
    pub(crate) history_by_pack: HashMap<String, Vec<Vec<ModpackItem>>>,
    pub(crate) future_by_pack: HashMap<String, Vec<Vec<ModpackItem>>>,
    pub(crate) conflicts: Option<ConflictReport>,

    pub(crate) load_order_state: LoadOrderState,
    pub(crate) share_modal: ShareModalState,
    pub(crate) paste_modal: PasteModalState,
    pub(crate) apply_modal: ApplyModalState,
    pub(crate) add_mods_modal: AddModsModalState,
    pub(crate) delete_mod_modal: DeleteModModalState,
    pub(crate) folder_overwrite_modal: FolderOverwriteModalState,
    pub(crate) compare_merge_modal: CompareMergeModalState,
    pub(crate) archive_browser: ArchiveBrowserState,
    pub(crate) conflict_diff: Option<ConflictDiffState>,
    pub(crate) show_conflicts: bool,
    pub(crate) inspect_mod_id: Option<String>,
    pub(crate) inspect_note_draft: String,
    pub(crate) inspect_note_loaded_for: Option<String>,
    pub(crate) downloads: Vec<DownloadCandidate>,
    pub(crate) scanning_downloads: bool,
    pub(crate) show_downloads: bool,
    pub(crate) tasks: AsyncCoordinator,
    pub(crate) game_config: GameConfigValues,
    pub(crate) crash_log: CrashLogReport,
    pub(crate) incompatible_mod_ids: HashSet<String>,
    pub(crate) library_compat_counts: CachedLibraryCompatCounts,
    pub(crate) rescanning_library: bool,
    pub(crate) startup_update_check_silent: bool,
    pub(crate) dismissed_update_version: Option<String>,
    pub(crate) has_recorded_panic: bool,
    pub(crate) mods_by_norm_key: HashMap<String, String>,
    pub(crate) confirm_delete_pack_id: Option<String>,
    pub(crate) last_title_game: Option<GameId>,

    pub(crate) library_state: LibraryState,
    pub(crate) get_mods_state: GetModsState,
    pub(crate) profiles_state: ProfilesState,
    pub(crate) crash_log_state: CrashLogState,
    pub(crate) settings_draft: SettingsDraft,

    pub(crate) textures: HashMap<String, Option<egui::TextureHandle>>,
    pub(crate) logo_texture: Option<egui::TextureHandle>,
    pub(crate) toast: Option<(String, bool, Instant)>,

    pub(crate) screenshot_out: Option<PathBuf>,
    pub(crate) frame_count: u32,
    pub(crate) screenshot_requested: bool,
}

impl HaulPackApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        screenshot_out: Option<PathBuf>,
        initial_tab: ActiveTab,
        auto_import_first: bool,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        // Screenshot mode bypasses the single-instance mutex, so skip orphan clone-staging cleanup
        // there too to prevent any theoretical interference with a live GUI clone.
        let engine = if screenshot_out.is_some() {
            Engine::new_for_smoke_test()
        } else {
            Engine::new()
        };
        let light_theme = engine.store.get_settings().light_theme;
        apply_theme(&cc.egui_ctx, light_theme);

        let active_game = engine.paths.active_game;
        let status = engine.status();
        let profiles = engine.profiles();
        let backups: Vec<BackupEntry> = engine
            .list_backups()
            .into_iter()
            .filter(|b| b.game.unwrap_or(GameId::Ets2) == active_game)
            .collect();
        let mut packs: Vec<Modpack> = engine
            .store
            .list_packs()
            .into_iter()
            .filter(|p| p.game == active_game)
            .collect();
        if auto_import_first && packs.is_empty() {
            if let Some(first_prof) = profiles.first() {
                if let Ok(created) = engine.snapshot_profile(&first_prof.id, None) {
                    packs.push(created);
                }
            }
        }
        let selected_pack_id = packs.first().map(|p| p.id.clone());
        let draft_name = packs.first().map(|p| p.name.clone()).unwrap_or_default();
        let conflicts = packs.first().map(|p| engine.analyze_conflicts(p));
        let crash_log = engine.analyze_crash_log();
        let game_config = read_game_config(engine.paths.ets2_docs_dir.as_deref());
        let incompatible_mod_ids = engine.incompatible_mod_ids();
        let library_compat_counts =
            CachedLibraryCompatCounts::compute(&engine.mods, status.ets2_version.as_deref());
        let mods_by_norm_key = build_normalized_mod_index(&engine.mods_by_id);
        let downloads_scan_task = if screenshot_out.is_none() {
            if let Some(dl_dir) = dirs::download_dir() {
                let mods_snapshot = engine.mods_by_id.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let cancel_bg = Arc::clone(&cancel);
                let (tx, rx) = mpsc::channel();
                let ctx_wake = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(scan_downloads_dir_cancellable(
                        &dl_dir,
                        &mods_snapshot,
                        Some(&cancel_bg),
                    ));
                    ctx_wake.request_repaint();
                });
                Some(DownloadsScanTask { rx, cancel, gen: 0 })
            } else {
                None
            }
        } else {
            None
        };
        let workshop_rx = if screenshot_out.is_none() {
            let stale = engine.collect_stale_workshop_ids();
            if stale.is_empty() {
                None
            } else {
                let (tx, rx) = mpsc::channel();
                let ctx_wake = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(fetch_workshop_metadata(&stale));
                    ctx_wake.request_repaint();
                });
                Some(rx)
            }
        } else {
            None
        };

        let logo_texture = image::load_from_memory(include_bytes!("../../assets/icon.png"))
            .ok()
            .map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                cc.egui_ctx
                    .load_texture("haulpack_logo", color_img, egui::TextureOptions::LINEAR)
            });

        let mut tasks = AsyncCoordinator::new(downloads_scan_task, workshop_rx);
        let initial_settings = engine.store.get_settings();
        let dismissed_update_version = initial_settings.dismissed_update_version.clone();
        let has_recorded_panic = crate::diagnostics::has_recorded_panic(&engine.store.data_dir);
        let mut startup_update_check_silent = false;
        if screenshot_out.is_none() && initial_settings.check_updates_on_startup {
            let (tx, rx) = mpsc::channel();
            let ctx_wake = cc.egui_ctx.clone();
            tasks.update_check_rx = Some(rx);
            startup_update_check_silent = true;
            std::thread::spawn(move || {
                let _ = tx.send(check_for_updates());
                ctx_wake.request_repaint();
            });
        }

        let toast = engine
            .store
            .take_warning()
            .map(|w| (w, true, Instant::now()));

        Self {
            engine,
            status,
            profiles,
            backups,
            packs,
            selected_pack_id,
            active_tab: initial_tab,
            light_theme,
            draft_name,
            pack_filter: String::new(),
            history_by_pack: HashMap::new(),
            future_by_pack: HashMap::new(),
            conflicts,
            load_order_state: LoadOrderState::default(),
            share_modal: ShareModalState::default(),
            paste_modal: PasteModalState::default(),
            apply_modal: ApplyModalState::default(),
            add_mods_modal: AddModsModalState::default(),
            delete_mod_modal: DeleteModModalState::default(),
            folder_overwrite_modal: FolderOverwriteModalState::default(),
            compare_merge_modal: CompareMergeModalState::default(),
            archive_browser: ArchiveBrowserState::default(),
            conflict_diff: None,
            show_conflicts: false,
            inspect_mod_id: None,
            inspect_note_draft: String::new(),
            inspect_note_loaded_for: None,
            downloads: Vec::new(),
            scanning_downloads: tasks.downloads_scan_task.is_some(),
            show_downloads: false,
            tasks,
            game_config,
            crash_log,
            incompatible_mod_ids,
            library_compat_counts,
            rescanning_library: false,
            startup_update_check_silent,
            dismissed_update_version,
            has_recorded_panic,
            mods_by_norm_key,
            confirm_delete_pack_id: None,
            last_title_game: None,
            library_state: LibraryState::default(),
            get_mods_state: GetModsState::default(),
            profiles_state: ProfilesState::default(),
            crash_log_state: CrashLogState::default(),
            settings_draft: SettingsDraft::default(),
            textures: HashMap::new(),
            logo_texture,
            toast,
            screenshot_out,
            frame_count: 0,
            screenshot_requested: false,
        }
    }

    pub(crate) fn set_theme(&mut self, ctx: &egui::Context, light: bool) {
        self.light_theme = light;
        apply_theme(ctx, light);
        let mut s = self.engine.store.get_settings();
        if s.light_theme != light {
            s.light_theme = light;
            if let Err(e) = self.engine.store.save_settings(s) {
                self.notify(format!("Failed to save theme preference: {e}"), true);
            }
        }
        self.settings_draft.light_theme = light;
    }

    pub(crate) fn notify(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(engine: Engine) -> Self {
        let status = engine.status();
        let profiles = engine.profiles();
        let game_config = read_game_config(engine.paths.ets2_docs_dir.as_deref());
        let crash_log = engine.analyze_crash_log();
        let incompatible_mod_ids = engine.incompatible_mod_ids();
        let library_compat_counts =
            CachedLibraryCompatCounts::compute(&engine.mods, status.ets2_version.as_deref());
        let initial_settings = engine.store.get_settings();
        let dismissed_update_version = initial_settings.dismissed_update_version;
        let has_recorded_panic = crate::diagnostics::has_recorded_panic(&engine.store.data_dir);
        let mods_by_norm_key = build_normalized_mod_index(&engine.mods_by_id);
        Self {
            engine,
            status,
            profiles,
            backups: Vec::new(),
            packs: Vec::new(),
            selected_pack_id: None,
            active_tab: ActiveTab::Pack,
            light_theme: false,
            draft_name: String::new(),
            pack_filter: String::new(),
            history_by_pack: HashMap::new(),
            future_by_pack: HashMap::new(),
            conflicts: None,
            load_order_state: LoadOrderState::default(),
            share_modal: ShareModalState::default(),
            paste_modal: PasteModalState::default(),
            apply_modal: ApplyModalState::default(),
            add_mods_modal: AddModsModalState::default(),
            delete_mod_modal: DeleteModModalState::default(),
            folder_overwrite_modal: FolderOverwriteModalState::default(),
            compare_merge_modal: CompareMergeModalState::default(),
            archive_browser: ArchiveBrowserState::default(),
            conflict_diff: None,
            show_conflicts: false,
            inspect_mod_id: None,
            inspect_note_draft: String::new(),
            inspect_note_loaded_for: None,
            downloads: Vec::new(),
            scanning_downloads: false,
            show_downloads: false,
            tasks: AsyncCoordinator::default_idle(),
            game_config,
            crash_log,
            incompatible_mod_ids,
            library_compat_counts,
            rescanning_library: false,
            startup_update_check_silent: false,
            dismissed_update_version,
            has_recorded_panic,
            mods_by_norm_key,
            confirm_delete_pack_id: None,
            last_title_game: None,
            library_state: LibraryState::default(),
            get_mods_state: GetModsState::default(),
            profiles_state: ProfilesState::default(),
            crash_log_state: CrashLogState::default(),
            settings_draft: SettingsDraft::default(),
            textures: HashMap::new(),
            logo_texture: None,
            toast: None,
            screenshot_out: None,
            frame_count: 0,
            screenshot_requested: false,
        }
    }

    /// Switches active game safely, blocking while a profile clone or server-bundle packaging
    /// worker is still writing to disk so detached workers cannot outlive a game switch.
    pub(crate) fn switch_active_game(
        &mut self,
        ctx: &egui::Context,
        target_game: GameId,
        notify_success: bool,
    ) -> bool {
        if let Some(active_clone) = self.tasks.is_cloning() {
            self.notify(
                format!(
                    "Wait for profile clone \"{active_clone}\" to finish before switching games."
                ),
                true,
            );
            return false;
        }
        if self.tasks.server_bundle_task.is_some() {
            self.notify(
                "Wait for server bundle packaging to finish before switching games.",
                true,
            );
            return false;
        }
        if self.tasks.has_active_mod_mutation() {
            self.notify(
                "Wait for or cancel the active mod install/download before switching games.",
                true,
            );
            return false;
        }
        if let Err(e) = self.engine.switch_game(target_game) {
            self.notify(e, true);
            return false;
        }
        self.cancel_background_tasks_for_switch();
        self.textures.clear();
        self.downloads.clear();
        self.settings_draft.loaded = false;
        self.confirm_delete_pack_id = None;
        self.crash_log_state.confirm_clear_logs = false;
        self.select_pack(None, false);
        self.sync_ui_from_engine(Some(ctx), true);
        self.spawn_workshop_fetch(ctx);
        if notify_success {
            self.notify(format!("Switched to {}", target_game.short_name()), false);
        }
        true
    }

    pub(crate) fn cancel_background_tasks_for_switch(&mut self) {
        self.tasks.cancel_all_for_game_switch();
        self.rescanning_library = false;
        self.share_modal.packaging_server_bundle = false;
        self.profiles_state.cloning_name = None;
        self.scanning_downloads = false;
        self.paste_modal.fetching_collection = false;
        self.share_modal.hashing_progress = None;
        self.paste_modal.verifying_progress = None;
        self.share_modal.open = false;
        self.share_modal.pack = None;
        self.share_modal.server_export_dir = None;
        self.share_modal.server_validation = None;
        self.apply_modal.open = false;
        self.folder_overwrite_modal.open = false;
        self.folder_overwrite_modal.collisions.clear();
        self.compare_merge_modal.open = false;
        self.conflict_diff = None;
        self.archive_browser = ArchiveBrowserState::default();
    }

    pub(crate) fn sync_ui_from_engine(
        &mut self,
        ctx: Option<&egui::Context>,
        refresh_crash_log: bool,
    ) {
        // Any synchronous UI-thread engine update invalidates in-flight background rescans so an
        // older worker snapshot can never overwrite newer deletes, installs, or log clears.
        self.tasks.invalidate_library_rescan();
        self.rescanning_library = false;
        let active_game = self.engine.paths.active_game;
        self.status = self.engine.status();
        self.profiles = self.engine.profiles();
        self.game_config = read_game_config(self.engine.paths.ets2_docs_dir.as_deref());
        self.tasks.paste_checked_input.clear();
        self.backups = self
            .engine
            .list_backups()
            .into_iter()
            .filter(|b| b.game.unwrap_or(GameId::Ets2) == active_game)
            .collect();
        self.packs = self
            .engine
            .store
            .list_packs()
            .into_iter()
            .filter(|p| p.game == active_game)
            .collect();
        if refresh_crash_log {
            self.crash_log = self.engine.analyze_crash_log();
        }
        self.incompatible_mod_ids = self.engine.incompatible_mod_ids();
        self.library_compat_counts = CachedLibraryCompatCounts::compute(
            &self.engine.mods,
            self.status.ets2_version.as_deref(),
        );
        self.mods_by_norm_key = build_normalized_mod_index(&self.engine.mods_by_id);
        if let Some(c) = ctx {
            self.spawn_downloads_scan(c);
        }
        let sel_valid = self
            .selected_pack_id
            .as_deref()
            .map(|id| self.packs.iter().any(|p| p.id == id))
            .unwrap_or(false);
        if !sel_valid {
            let next_id = self.packs.first().map(|p| p.id.clone());
            self.select_pack(next_id, false);
        } else {
            self.sync_active_pack_state();
        }
        if let Some(w) = self.engine.store.take_warning() {
            self.notify(w, true);
        } else if let Some(first_scan_warn) = self.engine.scan_warnings.first().cloned() {
            self.notify(first_scan_warn, true);
        }
    }

    pub(crate) fn refresh_all(&mut self) {
        self.engine.refresh();
        self.sync_ui_from_engine(None, true);
    }

    pub(crate) fn any_modal_open(&self) -> bool {
        self.share_modal.open
            || self.paste_modal.open
            || self.apply_modal.open
            || self.add_mods_modal.open
            || self.delete_mod_modal.open
            || self.folder_overwrite_modal.open
            || self.compare_merge_modal.open
            || self.show_conflicts
            || self.inspect_mod_id.is_some()
            || self.show_downloads
    }

    pub(crate) fn open_delete_mod_modal(&mut self, package_id: &str) {
        let Some(m) = self.engine.mods_by_id.get(package_id).cloned() else {
            self.notify("Mod not found in library.", true);
            return;
        };
        if m.source != crate::types::ModSource::Local {
            self.notify(
                "Steam Workshop mods are managed by Steam — open the Workshop page to unsubscribe.",
                true,
            );
            return;
        }
        let referenced_packs = self.engine.packs_referencing_mod(&m.package_id);
        let remove_from_packs = !referenced_packs.is_empty();
        let game_running = self.engine.status().ets2_running;
        self.status.ets2_running = game_running;
        self.delete_mod_modal = DeleteModModalState {
            open: true,
            package_id: m.package_id,
            display_name: m.display_name,
            file_path: m.file_path,
            size_bytes: m.size_bytes,
            is_dir: m.archive_type == crate::types::ArchiveType::Directory,
            referenced_packs,
            remove_from_packs,
            game_running,
            error: None,
        };
    }

    pub(crate) fn add_mods_to_pack_by_id(
        &mut self,
        pack_id: &str,
        mods: Vec<crate::types::ModInfo>,
    ) {
        if mods.is_empty() {
            return;
        }
        let Some(mut pack) = self
            .packs
            .iter()
            .find(|p| p.id == pack_id)
            .cloned()
            .or_else(|| {
                self.engine
                    .store
                    .get_pack(pack_id)
                    .filter(|p| p.game == self.engine.paths.active_game)
            })
        else {
            return;
        };
        let prev_items = pack.items.clone();
        let mut changed = false;
        for m in mods {
            if !pack.items.iter().any(|i| i.package_id == m.package_id) {
                pack.items.insert(
                    0,
                    ModpackItem {
                        package_id: m.package_id,
                        display_name: m.display_name,
                        enabled: true,
                        source: Some(m.source),
                        workshop_id: m.workshop_id,
                        version: Some(m.version),
                        note: None,
                    },
                );
                changed = true;
            }
        }
        if !changed {
            return;
        }
        if self.save_pack_update(pack, false) {
            let h = self.history_by_pack.entry(pack_id.to_string()).or_default();
            h.push(prev_items);
            if h.len() > 20 {
                h.remove(0);
            }
            self.future_by_pack
                .entry(pack_id.to_string())
                .or_default()
                .clear();
        }
    }

    pub(crate) fn reconcile_history_after_mod_delete(
        &mut self,
        affected_pack_ids: &[String],
        removed_pkg_id: &str,
    ) {
        let should_strip = |item: &ModpackItem| -> bool {
            if item.package_id == removed_pkg_id {
                return true;
            }
            if item.workshop_id.is_some()
                || item
                    .package_id
                    .to_ascii_lowercase()
                    .starts_with("mod_workshop_package.")
            {
                return false;
            }
            item.package_id.eq_ignore_ascii_case(removed_pkg_id)
                && !self.engine.mods_by_id.contains_key(&item.package_id)
        };
        for pack_id in affected_pack_ids {
            let current_ids: Option<Vec<String>> = self
                .packs
                .iter()
                .find(|p| p.id == *pack_id)
                .map(|p| p.items.iter().map(|i| i.package_id.clone()).collect());
            for stack in [
                self.history_by_pack.get_mut(pack_id),
                self.future_by_pack.get_mut(pack_id),
            ]
            .into_iter()
            .flatten()
            {
                for snap in stack.iter_mut() {
                    snap.retain(|item| !should_strip(item));
                }
                // Drop consecutive identical snapshots and any top snapshot equal to current pack
                let mut deduped: Vec<Vec<ModpackItem>> = Vec::with_capacity(stack.len());
                for snap in stack.drain(..) {
                    let same_as_prev = deduped.last().is_some_and(|prev| {
                        prev.len() == snap.len()
                            && prev.iter().zip(snap.iter()).all(|(a, b)| {
                                a.package_id == b.package_id && a.enabled == b.enabled
                            })
                    });
                    if !same_as_prev {
                        deduped.push(snap);
                    }
                }
                if let Some(ref cur) = current_ids {
                    while deduped.last().is_some_and(|last| {
                        last.len() == cur.len()
                            && last.iter().zip(cur.iter()).all(|(a, b)| a.package_id == *b)
                    }) {
                        deduped.pop();
                    }
                }
                *stack = deduped;
            }
        }
    }

    pub(crate) fn handle_install_local_mods(&mut self, ctx: &egui::Context) {
        let game_short = self.engine.paths.active_game.short_name();
        if let Some(files) = rfd::FileDialog::new()
            .add_filter(
                format!("{game_short} Mod Archives"),
                &["scs", "zip", "7z", "rar"],
            )
            .pick_files()
        {
            self.start_dropped_paths_install(ctx, files, self.add_mods_modal.open, false);
        }
    }

    pub(crate) fn handle_install_mod_folder(&mut self, ctx: &egui::Context) {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            self.start_dropped_paths_install(ctx, vec![folder], self.add_mods_modal.open, false);
        }
    }

    pub(crate) fn select_pack(&mut self, pack_id: Option<String>, open_tab: bool) {
        if self.selected_pack_id != pack_id {
            self.selected_pack_id = pack_id;
            self.pack_filter.clear();
            self.load_order_state.selected_ids.clear();
            self.load_order_state.dragging_idx = None;
        }
        if open_tab && self.selected_pack_id.is_some() {
            self.active_tab = ActiveTab::Pack;
        }
        self.sync_active_pack_state();
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.selected_pack_id
            .as_deref()
            .and_then(|id| self.history_by_pack.get(id))
            .map(|h| !h.is_empty())
            .unwrap_or(false)
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.selected_pack_id
            .as_deref()
            .and_then(|id| self.future_by_pack.get(id))
            .map(|f| !f.is_empty())
            .unwrap_or(false)
    }

    pub(crate) fn perform_undo(&mut self) {
        let Some(pack) = self.active_pack().cloned() else {
            return;
        };
        let prev_items = self
            .history_by_pack
            .get(&pack.id)
            .and_then(|h| h.last().cloned());
        if let Some(prev) = prev_items {
            let cur_items = pack.items.clone();
            let mut updated = pack;
            updated.items = prev;
            if self.save_pack_update(updated, false) {
                if let Some(sel) = self.active_pack().map(|p| p.id.clone()) {
                    if let Some(h) = self.history_by_pack.get_mut(&sel) {
                        h.pop();
                    }
                    self.future_by_pack
                        .entry(sel)
                        .or_default()
                        .insert(0, cur_items);
                }
            }
        }
    }

    pub(crate) fn perform_redo(&mut self) {
        let Some(pack) = self.active_pack().cloned() else {
            return;
        };
        let next_items = self
            .future_by_pack
            .get(&pack.id)
            .and_then(|f| f.first().cloned());
        if let Some(next) = next_items {
            let cur_items = pack.items.clone();
            let mut updated = pack;
            updated.items = next;
            if self.save_pack_update(updated, false) {
                if let Some(sel) = self.active_pack().map(|p| p.id.clone()) {
                    if let Some(f) = self.future_by_pack.get_mut(&sel) {
                        if !f.is_empty() {
                            f.remove(0);
                        }
                    }
                    self.history_by_pack.entry(sel).or_default().push(cur_items);
                }
            }
        }
    }

    pub(crate) fn sync_active_pack_state(&mut self) {
        if let Some(pack) = self.active_pack().cloned() {
            self.draft_name = pack.name.clone();
            self.conflicts = Some(self.engine.analyze_conflicts(&pack));
        } else {
            self.draft_name.clear();
            self.conflicts = None;
        }
    }

    pub(crate) fn active_pack(&self) -> Option<&Modpack> {
        let sel = self.selected_pack_id.as_deref()?;
        self.packs.iter().find(|p| p.id == sel)
    }

    pub(crate) fn save_pack_update(&mut self, updated: Modpack, push_history: bool) -> bool {
        let prev_items = if push_history {
            self.active_pack()
                .filter(|cur| cur.id == updated.id)
                .map(|cur| (cur.id.clone(), cur.items.clone()))
        } else {
            None
        };
        match self.engine.store.save_pack(updated) {
            Ok(saved) => {
                if let Some((cur_id, items)) = prev_items {
                    let h = self.history_by_pack.entry(cur_id.clone()).or_default();
                    h.push(items);
                    if h.len() > 20 {
                        h.remove(0);
                    }
                    self.future_by_pack.entry(cur_id).or_default().clear();
                }
                if let Some(slot) = self.packs.iter_mut().find(|p| p.id == saved.id) {
                    *slot = saved.clone();
                } else {
                    self.packs.insert(0, saved.clone());
                }
                self.conflicts = Some(self.engine.analyze_conflicts(&saved));
                self.draft_name = saved.name;
                true
            }
            Err(e) => {
                self.notify(e, true);
                false
            }
        }
    }

    fn pump_lazy_icons(&mut self, ctx: &egui::Context) {
        let mut loaded_this_frame = 0;
        for m in &self.engine.mods {
            if loaded_this_frame >= 4 {
                ctx.request_repaint();
                break;
            }
            if !m.has_icon || self.textures.contains_key(&m.package_id) {
                continue;
            }
            let tex = self
                .engine
                .get_mod_icon_bytes(&m.package_id)
                .and_then(|bytes| {
                    let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
                        .with_guessed_format()
                        .ok()?;
                    let mut limits = image::Limits::default();
                    limits.max_image_width = Some(4096);
                    limits.max_image_height = Some(4096);
                    limits.max_alloc = Some(64 * 1024 * 1024);
                    reader.limits(limits);
                    let mut img = reader.decode().ok()?;
                    if img.width() > 128 || img.height() > 128 {
                        img = img.thumbnail(128, 128);
                    }
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    Some(ctx.load_texture(
                        format!("mod_icon_{}", m.package_id),
                        color_img,
                        egui::TextureOptions::LINEAR,
                    ))
                });
            self.textures.insert(m.package_id.clone(), tex);
            loaded_this_frame += 1;
        }
    }
}

impl eframe::App for HaulPackApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_lazy_icons(ctx);
        let p = palette(ctx);

        let cur_game = self.engine.paths.active_game;
        if self.last_title_game != Some(cur_game) {
            self.last_title_game = Some(cur_game);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                "ALL TS Mod Manager | {} Modpack & Load Order Manager",
                cur_game.short_name()
            )));
        }

        self.poll_background_tasks(ctx);
        self.check_downloads_folder_watch(ctx);
        self.check_open_modal_freshness(ctx);

        // Automated screenshot capture support for verification
        if let Some(ref shot_path) = self.screenshot_out.clone() {
            self.frame_count += 1;
            ctx.request_repaint();
            if self.frame_count == 18 && !self.screenshot_requested {
                self.screenshot_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            let captured = ctx.input(|i| {
                i.events.iter().find_map(|ev| {
                    if let egui::Event::Screenshot { image, .. } = ev {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            });
            if let Some(img) = captured {
                if let Some(parent) = shot_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let raw: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Some(rgba) =
                    image::RgbaImage::from_raw(img.width() as u32, img.height() as u32, raw)
                {
                    let _ = rgba.save(shot_path);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        // Global keyboard shortcuts (disabled while typing, in non-Pack tabs, or when modal is open)
        if !ctx.wants_keyboard_input()
            && self.active_tab == ActiveTab::Pack
            && !self.any_modal_open()
        {
            if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Z) && !i.modifiers.shift)
            {
                self.perform_undo();
            } else if ctx.input(|i| {
                i.modifiers.ctrl
                    && (i.key_pressed(egui::Key::Y)
                        || (i.modifiers.shift && i.key_pressed(egui::Key::Z)))
            }) {
                self.perform_redo();
            }
        }

        self.render_sidebar_and_workspace(ctx);
        self.render_modals(ctx);

        // Toast Overlay
        if let Some((ref msg, is_err, when)) = self.toast {
            if when.elapsed() < Duration::from_secs(4) {
                egui::Area::new(egui::Id::new("toast_overlay"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(p.elevated)
                            .stroke(Stroke::new(
                                1.0_f32,
                                if is_err {
                                    p.crimson_border
                                } else {
                                    p.accent_border
                                },
                            ))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_min_width(220.0);
                                ui.set_max_width(420.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(msg).size(12.5).color(if is_err {
                                            p.crimson
                                        } else {
                                            p.text_primary
                                        }),
                                    )
                                    .wrap(),
                                );
                            });
                    });
            } else {
                self.toast = None;
            }
        }
    }
}
