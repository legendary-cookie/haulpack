use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

use crate::ets2::downloads::{scan_downloads_dir, DownloadCandidate};
use crate::ets2::engine::{
    check_for_updates, run_hash_jobs, Engine, HashJobResult, UpdateCheckResult,
};
use crate::ets2::game_config::{
    apply_recommended_game_config_for_game, read_game_config, GameConfigValues,
};
use crate::ets2::steam_api::{fetch_workshop_collection, fetch_workshop_metadata, WorkshopMeta};
use crate::types::{
    BackupEntry, ConflictReport, CrashLogReport, GameId, Modpack, ModpackItem, ProfileInfo,
    SystemStatus,
};
use crate::ui::icons::{icon_button, paint_icon, Icon};
use crate::ui::load_order::{render_load_order, LoadOrderAction, LoadOrderState};
use crate::ui::modals::{
    render_add_mods_modal, render_apply_modal, render_compare_merge_modal, render_conflict_modal,
    render_downloads_modal, render_mod_details_modal, render_paste_modal, render_share_modal,
    AddModsModalState, ApplyModalState, ArchiveBrowserState, CompareMergeModalState,
    ConflictDiffState, ModalAction, PasteModalState, ShareModalState,
};
use crate::ui::theme::{
    apply_theme, card_frame, clickable_badge, icon_action_button, install_fonts, palette,
    pill_badge, primary_button, secondary_button, segmented_control, ActionVariant,
};
use crate::ui::views::{
    render_crash_log_view, render_library_view, render_profiles_view, render_settings_view,
    CrashLogState, LibraryState, ProfilesState, SettingsDraft, ViewAction,
};

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum ActiveTab {
    Pack,
    Library,
    Profiles,
    CrashLog,
    Settings,
}

type CollectionResult = Result<(String, Vec<(String, String)>), String>;

struct BackgroundHashTask {
    rx: Receiver<HashJobResult>,
    progress: Arc<AtomicUsize>,
    total: usize,
    cancel: Arc<AtomicBool>,
    export_pack: Option<Modpack>,
    game: GameId,
    gen: u64,
}

pub struct HaulPackApp {
    engine: Engine,
    status: SystemStatus,
    profiles: Vec<ProfileInfo>,
    backups: Vec<BackupEntry>,
    packs: Vec<Modpack>,
    selected_pack_id: Option<String>,
    active_tab: ActiveTab,
    light_theme: bool,

    draft_name: String,
    pack_filter: String,
    history_by_pack: HashMap<String, Vec<Vec<ModpackItem>>>,
    future_by_pack: HashMap<String, Vec<Vec<ModpackItem>>>,
    conflicts: Option<ConflictReport>,

    load_order_state: LoadOrderState,
    share_modal: ShareModalState,
    paste_modal: PasteModalState,
    apply_modal: ApplyModalState,
    add_mods_modal: AddModsModalState,
    compare_merge_modal: CompareMergeModalState,
    archive_browser: ArchiveBrowserState,
    conflict_diff: Option<ConflictDiffState>,
    show_conflicts: bool,
    inspect_mod_id: Option<String>,
    inspect_note_draft: String,
    inspect_note_loaded_for: Option<String>,
    downloads: Vec<DownloadCandidate>,
    downloads_rx: Option<Receiver<Vec<DownloadCandidate>>>,
    scanning_downloads: bool,
    show_downloads: bool,
    workshop_rx: Option<Receiver<HashMap<String, WorkshopMeta>>>,
    collection_rx: Option<Receiver<CollectionResult>>,
    update_check_rx: Option<Receiver<Result<UpdateCheckResult, String>>>,
    share_hash_task: Option<BackgroundHashTask>,
    paste_hash_task: Option<BackgroundHashTask>,
    paste_verify_gen: u64,
    paste_verify_dismissed_input: String,
    paste_verify_checked_input: String,
    game_config: GameConfigValues,
    crash_log: CrashLogReport,
    incompatible_mod_ids: HashSet<String>,
    confirm_delete_pack_id: Option<String>,
    last_title_game: Option<GameId>,

    library_state: LibraryState,
    profiles_state: ProfilesState,
    crash_log_state: CrashLogState,
    settings_draft: SettingsDraft,

    textures: HashMap<String, Option<egui::TextureHandle>>,
    logo_texture: Option<egui::TextureHandle>,
    toast: Option<(String, bool, Instant)>,

    screenshot_out: Option<PathBuf>,
    frame_count: u32,
    screenshot_requested: bool,
}

impl HaulPackApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        screenshot_out: Option<PathBuf>,
        initial_tab: ActiveTab,
        auto_import_first: bool,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        let engine = Engine::new();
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
        let downloads_rx = if screenshot_out.is_none() {
            if let Some(dl_dir) = dirs::download_dir() {
                let mods_snapshot = engine.mods_by_id.clone();
                let (tx, rx) = mpsc::channel();
                let ctx_wake = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(scan_downloads_dir(&dl_dir, &mods_snapshot));
                    ctx_wake.request_repaint();
                });
                Some(rx)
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
            compare_merge_modal: CompareMergeModalState::default(),
            archive_browser: ArchiveBrowserState::default(),
            conflict_diff: None,
            show_conflicts: false,
            inspect_mod_id: None,
            inspect_note_draft: String::new(),
            inspect_note_loaded_for: None,
            downloads: Vec::new(),
            scanning_downloads: downloads_rx.is_some(),
            downloads_rx,
            show_downloads: false,
            workshop_rx,
            collection_rx: None,
            update_check_rx: None,
            share_hash_task: None,
            paste_hash_task: None,
            paste_verify_gen: 0,
            paste_verify_dismissed_input: String::new(),
            paste_verify_checked_input: String::new(),
            game_config,
            crash_log,
            incompatible_mod_ids,
            confirm_delete_pack_id: None,
            last_title_game: None,
            library_state: LibraryState::default(),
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

    fn set_theme(&mut self, ctx: &egui::Context, light: bool) {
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

    fn notify(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    fn spawn_downloads_scan(&mut self, ctx: &egui::Context) {
        if let Some(dl_dir) = dirs::download_dir() {
            let mods_snapshot = self.engine.mods_by_id.clone();
            let (tx, rx) = mpsc::channel();
            let ctx_wake = ctx.clone();
            self.scanning_downloads = true;
            std::thread::spawn(move || {
                let _ = tx.send(scan_downloads_dir(&dl_dir, &mods_snapshot));
                ctx_wake.request_repaint();
            });
            self.downloads_rx = Some(rx);
        } else {
            self.scanning_downloads = false;
        }
    }

    fn spawn_workshop_fetch(&mut self, ctx: &egui::Context) {
        if self.screenshot_out.is_some() {
            return;
        }
        let stale = self.engine.collect_stale_workshop_ids();
        if stale.is_empty() {
            self.workshop_rx = None;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx_wake = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_workshop_metadata(&stale));
            ctx_wake.request_repaint();
        });
        self.workshop_rx = Some(rx);
    }

    fn cancel_background_tasks_for_switch(&mut self) {
        if let Some(task) = self.share_hash_task.take() {
            task.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(task) = self.paste_hash_task.take() {
            task.cancel.store(true, Ordering::Relaxed);
        }
        self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
        self.downloads_rx = None;
        self.workshop_rx = None;
        self.collection_rx = None;
        self.scanning_downloads = false;
        self.paste_modal.fetching_collection = false;
        self.share_modal.hashing_progress = None;
        self.paste_modal.verifying_progress = None;
        self.paste_verify_checked_input.clear();
        self.paste_verify_dismissed_input.clear();
        self.share_modal.open = false;
        self.apply_modal.open = false;
        self.compare_merge_modal.open = false;
        self.conflict_diff = None;
        self.archive_browser = ArchiveBrowserState::default();
    }

    fn sync_ui_from_engine(&mut self, ctx: Option<&egui::Context>, refresh_crash_log: bool) {
        let active_game = self.engine.paths.active_game;
        self.status = self.engine.status();
        self.profiles = self.engine.profiles();
        self.game_config = read_game_config(self.engine.paths.ets2_docs_dir.as_deref());
        self.paste_verify_checked_input.clear();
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

    fn refresh_all(&mut self) {
        self.engine.refresh();
        self.sync_ui_from_engine(None, true);
    }

    fn any_modal_open(&self) -> bool {
        self.share_modal.open
            || self.paste_modal.open
            || self.apply_modal.open
            || self.add_mods_modal.open
            || self.compare_merge_modal.open
            || self.show_conflicts
            || self.inspect_mod_id.is_some()
            || self.show_downloads
    }

    fn select_pack(&mut self, pack_id: Option<String>, open_tab: bool) {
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

    fn can_undo(&self) -> bool {
        self.selected_pack_id
            .as_deref()
            .and_then(|id| self.history_by_pack.get(id))
            .map(|h| !h.is_empty())
            .unwrap_or(false)
    }

    fn can_redo(&self) -> bool {
        self.selected_pack_id
            .as_deref()
            .and_then(|id| self.future_by_pack.get(id))
            .map(|f| !f.is_empty())
            .unwrap_or(false)
    }

    fn perform_undo(&mut self) {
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

    fn perform_redo(&mut self) {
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

    fn sync_active_pack_state(&mut self) {
        if let Some(pack) = self.active_pack().cloned() {
            self.draft_name = pack.name.clone();
            self.conflicts = Some(self.engine.analyze_conflicts(&pack));
        } else {
            self.draft_name.clear();
            self.conflicts = None;
        }
    }

    fn active_pack(&self) -> Option<&Modpack> {
        let sel = self.selected_pack_id.as_deref()?;
        self.packs.iter().find(|p| p.id == sel)
    }

    fn save_pack_update(&mut self, updated: Modpack, push_history: bool) -> bool {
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

    fn handle_install_local_mods(&mut self) {
        let game_short = self.engine.paths.active_game.short_name();
        if let Some(files) = rfd::FileDialog::new()
            .add_filter(format!("{game_short} Mod Archives"), &["scs", "zip"])
            .pick_files()
        {
            match self.engine.install_local_mods(files) {
                Ok(installed) => {
                    let count = installed.len();
                    if let Some(mut pack) = self.active_pack().cloned() {
                        if self.add_mods_modal.open {
                            for m in installed {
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
                                }
                            }
                            self.save_pack_update(pack, true);
                        }
                    }
                    self.sync_ui_from_engine(None, false);
                    self.notify(format!("Installed {count} mod(s)"), false);
                }
                Err(e) => self.notify(e, true),
            }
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
                "HaulPack | {} Modpack & Load Order Manager",
                cur_game.short_name()
            )));
        }

        if let Some(ref rx) = self.downloads_rx {
            match rx.try_recv() {
                Ok(cands) => {
                    self.downloads_rx = None;
                    self.scanning_downloads = false;
                    self.downloads = cands;
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.downloads_rx = None;
                    self.scanning_downloads = false;
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.workshop_rx {
            match rx.try_recv() {
                Ok(meta) => {
                    self.workshop_rx = None;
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
                    self.workshop_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.collection_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.collection_rx = None;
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
                    self.collection_rx = None;
                    self.paste_modal.fetching_collection = false;
                    self.paste_modal.parse_error =
                        Some("Steam Workshop fetch worker exited unexpectedly.".into());
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = self.update_check_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.update_check_rx = None;
                    self.settings_draft.checking_updates = false;
                    self.settings_draft.update_result = Some(res);
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.update_check_rx = None;
                    self.settings_draft.checking_updates = false;
                    self.settings_draft.update_result =
                        Some(Err("Update check worker exited unexpectedly.".into()));
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref task) = self.share_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.share_modal.hashing_progress = Some((done, task.total));
            match task.rx.try_recv() {
                Ok(computed) => {
                    let finished = self.share_hash_task.take();
                    self.share_modal.hashing_progress = None;
                    if let Some(task) = finished {
                        if task.game == self.engine.paths.active_game {
                            self.engine.apply_computed_hashes(computed);
                            if let Some(pack) = task.export_pack {
                                match self.engine.export_share(&pack) {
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
                    let finished = self.share_hash_task.take();
                    self.share_modal.hashing_progress = None;
                    if let Some(task) = finished {
                        if task.game == self.engine.paths.active_game {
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

        if let Some(ref task) = self.paste_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.paste_modal.verifying_progress = Some((done, task.total));
            match task.rx.try_recv() {
                Ok(computed) => {
                    let finished = self.paste_hash_task.take();
                    self.paste_modal.verifying_progress = None;
                    if let Some(task) = finished {
                        if task.gen == self.paste_verify_gen
                            && task.game == self.engine.paths.active_game
                        {
                            self.engine.apply_computed_hashes(computed);
                            // Do NOT clear paste_verify_checked_input so unreadable/locked files cannot cause an infinite hash loop.
                            self.paste_modal.last_parsed_input.clear();
                        }
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let finished = self.paste_hash_task.take();
                    self.paste_modal.verifying_progress = None;
                    if let Some(task) = finished {
                        if task.gen == self.paste_verify_gen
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

        // Left Sidebar
        egui::SidePanel::left("sidebar")
            .exact_width(258.0)
            .frame(
                egui::Frame::NONE
                    .fill(p.sidebar)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                // Brand Header
                ui.horizontal(|ui| {
                    if let Some(ref logo) = self.logo_texture {
                        let (lrect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                        egui::Image::new((logo.id(), Vec2::splat(36.0)))
                            .corner_radius(CornerRadius::same(9))
                            .paint_at(ui, lrect);
                        ui.painter().rect_stroke(
                            lrect,
                            9.0,
                            Stroke::new(1.0_f32, p.accent_border),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(p.display("HaulPack", 19.0, p.text_primary));
                        let game_short = self.engine.paths.active_game.short_name();
                        let ver = self
                            .status
                            .ets2_version
                            .as_deref()
                            .map(|v| format!("{game_short} {v}"))
                            .unwrap_or_else(|| format!("{game_short} Manager"));
                        let dot_color = if self.status.ets2_running {
                            p.accent
                        } else if self.status.ets2_docs_dir.is_some() {
                            p.emerald
                        } else {
                            p.crimson
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(7.0, 7.0), Sense::hover());
                            ui.painter().circle_filled(rect.center(), 3.5, dot_color);
                            ui.label(
                                RichText::new(ver)
                                    .monospace()
                                    .size(11.0)
                                    .color(p.text_muted),
                            );
                        });
                    });
                });

                ui.add_space(10.0);

                // Full-width Segmented ETS2 | ATS Switcher
                let mut selected_game = self.engine.paths.active_game;
                if segmented_control(
                    ui,
                    &mut selected_game,
                    &[(GameId::Ets2, "ETS2"), (GameId::Ats, "ATS")],
                    true,
                ) {
                    if let Err(e) = self.engine.switch_game(selected_game) {
                        self.notify(e, true);
                    } else {
                        self.cancel_background_tasks_for_switch();
                        self.textures.clear();
                        self.downloads.clear();
                        self.settings_draft.loaded = false;
                        self.confirm_delete_pack_id = None;
                        self.select_pack(None, false);
                        self.sync_ui_from_engine(Some(ctx), true);
                        self.spawn_workshop_fetch(ctx);
                    }
                }

                ui.add_space(10.0);

                // Primary Navigation
                let crash_err_count = if self.crash_log.error_count > 0 {
                    Some(self.crash_log.error_count)
                } else {
                    None
                };
                let mut nav_btn = |tab: ActiveTab,
                                   icon: Icon,
                                   label: &str,
                                   count: Option<usize>,
                                   alert_badge: bool| {
                    let active = self.active_tab == tab;
                    let fill = if active {
                        p.elevated
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, p.border)
                    } else {
                        Stroke::NONE
                    };
                    let hover_bg_idx = ui.painter().add(egui::Shape::Noop);
                    let frame_resp = egui::Frame::NONE
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let text_color = if active { p.accent } else { p.text_primary };
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    icon_rect,
                                    icon,
                                    if active { p.accent } else { p.text_secondary },
                                );
                                ui.label(p.semibold(label, 13.0, text_color));
                                if let Some(c) = count {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if alert_badge {
                                                pill_badge(
                                                    ui,
                                                    &c.to_string(),
                                                    p.crimson,
                                                    p.crimson_dim,
                                                    p.crimson_border,
                                                );
                                            } else {
                                                pill_badge(
                                                    ui,
                                                    &c.to_string(),
                                                    p.text_muted,
                                                    p.inset,
                                                    p.border_subtle,
                                                );
                                            }
                                        },
                                    );
                                }
                            });
                        });
                    let resp = frame_resp.response.interact(Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            active,
                            label,
                        )
                    });
                    if !active && resp.hovered() {
                        ui.painter().set(
                            hover_bg_idx,
                            egui::Shape::rect_filled(frame_resp.response.rect, 9.0, p.surface),
                        );
                    }
                    if resp.clicked() {
                        if tab == ActiveTab::CrashLog && self.active_tab != ActiveTab::CrashLog {
                            self.crash_log = self.engine.analyze_crash_log();
                        }
                        self.active_tab = tab;
                    }
                    if active {
                        let r = frame_resp.response.rect;
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(r.left() + 1.5, r.top() + 6.0),
                                Vec2::new(3.0, (r.height() - 12.0).max(4.0)),
                            ),
                            1.5,
                            p.accent,
                        );
                    }
                };

                nav_btn(
                    ActiveTab::Library,
                    Icon::Library,
                    "Mod Library",
                    Some(self.status.mod_count),
                    false,
                );
                nav_btn(
                    ActiveTab::Profiles,
                    Icon::Profiles,
                    "Profiles & Backups",
                    Some(self.status.profile_count),
                    false,
                );
                nav_btn(
                    ActiveTab::CrashLog,
                    Icon::Alert,
                    "Crash Log",
                    crash_err_count,
                    true,
                );
                nav_btn(ActiveTab::Settings, Icon::Settings, "Settings", None, false);

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(p.semibold("MODPACKS", 10.5, p.text_muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(
                            ui,
                            Icon::Plus,
                            "New Blank Modpack",
                            p.text_secondary,
                            p.accent,
                            true,
                        )
                        .clicked()
                        {
                            let name = format!("Modpack {}", self.packs.len() + 1);
                            let target = self.profiles.first().map(|pr| pr.id.clone());
                            match self.engine.store.create_pack(
                                self.engine.paths.active_game,
                                name,
                                String::new(),
                                self.status.ets2_version.clone(),
                                target,
                                Vec::new(),
                            ) {
                                Ok(created) => {
                                    self.packs.insert(0, created.clone());
                                    self.select_pack(Some(created.id), true);
                                }
                                Err(e) => self.notify(e, true),
                            }
                        }
                        if icon_button(
                            ui,
                            Icon::Paste,
                            "Paste / Import Load Order",
                            p.text_secondary,
                            p.text_primary,
                            true,
                        )
                        .clicked()
                        {
                            self.paste_modal.open = true;
                        }
                    });
                });

                ui.add_space(4.0);

                // Reserve bottom space for footer theme switch
                let list_h = (ui.available_height() - 48.0).max(80.0);
                egui::ScrollArea::vertical()
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        if self.packs.is_empty() {
                            ui.label(
                                RichText::new("No modpacks yet.")
                                    .size(12.0)
                                    .color(p.text_muted),
                            );
                        } else {
                            let packs_snapshot = self.packs.clone();
                            for pk in packs_snapshot {
                                let is_sel = self.active_tab == ActiveTab::Pack
                                    && self.selected_pack_id.as_deref() == Some(&pk.id);
                                let fill = if is_sel { p.accent_dim } else { p.surface_alt };
                                let stroke = if is_sel {
                                    Stroke::new(1.0_f32, p.accent_border)
                                } else {
                                    Stroke::new(1.0_f32, p.border_subtle)
                                };
                                let active_cnt = pk.items.iter().filter(|i| i.enabled).count();
                                let total_cnt = pk.items.len();
                                let ratio = if total_cnt == 0 {
                                    0.0
                                } else {
                                    active_cnt as f32 / total_cnt as f32
                                };

                                let pk_resp = egui::Frame::NONE
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(9))
                                    .inner_margin(Margin::symmetric(10, 8))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.set_max_width(142.0);
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                let title_resp = ui.add(
                                                    egui::Label::new(p.semibold(
                                                        &pk.name,
                                                        13.0,
                                                        if is_sel {
                                                            p.accent
                                                        } else {
                                                            p.text_primary
                                                        },
                                                    ))
                                                    .truncate()
                                                    .sense(Sense::click()),
                                                );
                                                if title_resp.clicked() {
                                                    self.select_pack(Some(pk.id.clone()), true);
                                                }
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{active_cnt}/{total_cnt} active"
                                                    ))
                                                    .monospace()
                                                    .size(10.5)
                                                    .color(p.text_muted),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if self.confirm_delete_pack_id.as_deref()
                                                        == Some(pk.id.as_str())
                                                    {
                                                        if ui
                                                            .add(
                                                                egui::Button::new(p.semibold(
                                                                    "Delete?", 11.0, p.crimson,
                                                                ))
                                                                .fill(p.crimson_dim)
                                                                .stroke(Stroke::new(
                                                                    1.0_f32,
                                                                    p.crimson_border,
                                                                ))
                                                                .corner_radius(CornerRadius::same(
                                                                    6,
                                                                )),
                                                            )
                                                            .clicked()
                                                        {
                                                            self.confirm_delete_pack_id = None;
                                                            match self
                                                                .engine
                                                                .store
                                                                .delete_pack(&pk.id)
                                                            {
                                                                Ok(true) => {
                                                                    self.sync_ui_from_engine(
                                                                        None, false,
                                                                    );
                                                                    self.notify(
                                                                        "Modpack deleted",
                                                                        false,
                                                                    );
                                                                }
                                                                Ok(false) => {
                                                                    self.notify(
                                                                        "Modpack not found",
                                                                        true,
                                                                    );
                                                                }
                                                                Err(e) => self.notify(e, true),
                                                            }
                                                        }
                                                        if icon_button(
                                                            ui,
                                                            Icon::Close,
                                                            "Cancel",
                                                            p.text_muted,
                                                            p.text_primary,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            self.confirm_delete_pack_id = None;
                                                        }
                                                    } else {
                                                        if icon_button(
                                                            ui,
                                                            Icon::Trash,
                                                            "Delete",
                                                            p.text_muted,
                                                            p.crimson,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            self.confirm_delete_pack_id =
                                                                Some(pk.id.clone());
                                                        }
                                                        if icon_button(
                                                            ui,
                                                            Icon::Copy,
                                                            "Duplicate",
                                                            p.text_muted,
                                                            p.text_primary,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            match self
                                                                .engine
                                                                .store
                                                                .duplicate_pack(&pk.id)
                                                            {
                                                                Ok(Some(copy)) => {
                                                                    let name = copy.name.clone();
                                                                    let copy_id = copy.id.clone();
                                                                    self.sync_ui_from_engine(
                                                                        None, false,
                                                                    );
                                                                    self.select_pack(
                                                                        Some(copy_id),
                                                                        true,
                                                                    );
                                                                    self.notify(
                                                                        format!(
                                                                            "Duplicated \"{name}\""
                                                                        ),
                                                                        false,
                                                                    );
                                                                }
                                                                Ok(None) => self.notify(
                                                                    "Modpack not found",
                                                                    true,
                                                                ),
                                                                Err(e) => self.notify(e, true),
                                                            }
                                                        }
                                                    }
                                                },
                                            );
                                        });
                                        // Micro active progress bar
                                        ui.add_space(4.0);
                                        let (bar_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 3.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().rect_filled(bar_rect, 1.5, p.inset);
                                        if ratio > 0.0 {
                                            let fill_rect = egui::Rect::from_min_size(
                                                bar_rect.min,
                                                Vec2::new(bar_rect.width() * ratio, 3.0),
                                            );
                                            ui.painter().rect_filled(
                                                fill_rect,
                                                1.5,
                                                if is_sel { p.accent } else { p.emerald },
                                            );
                                        }
                                    });
                                if is_sel {
                                    let r = pk_resp.response.rect;
                                    ui.painter().rect_filled(
                                        egui::Rect::from_min_size(
                                            egui::pos2(r.left() + 1.5, r.top() + 7.0),
                                            Vec2::new(3.0, (r.height() - 14.0).max(4.0)),
                                        ),
                                        1.5,
                                        p.accent,
                                    );
                                }
                            }
                        }
                    });

                // Sidebar Footer: Theme Toggle + Version
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                .monospace()
                                .size(10.5)
                                .color(p.text_muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (icon, tip) = if self.light_theme {
                                (Icon::Moon, "Switch to Carbon Night (Dark)")
                            } else {
                                (Icon::Sun, "Switch to Dispatch Paper (Light)")
                            };
                            if icon_button(ui, icon, tip, p.text_secondary, p.accent, true)
                                .clicked()
                            {
                                self.set_theme(ctx, !self.light_theme);
                            }
                        });
                    });
                    ui.separator();
                });
            });

        // Main Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(p.canvas)
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                if let Some(corrupt_msg) = self.engine.store.corrupt_warning() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(corrupt_msg, 12.0, p.crimson));
                        });
                    ui.add_space(8.0);
                }

                match self.active_tab {
                    ActiveTab::Library => {
                        let active_pack_snap = self.active_pack().cloned();
                        let active_ids: HashSet<String> = active_pack_snap
                            .as_ref()
                            .map(|pk| pk.items.iter().map(|i| i.package_id.clone()).collect())
                            .unwrap_or_default();
                        let incompat_ids = &self.incompatible_mod_ids;
                        if let Some(act) = render_library_view(
                            ui,
                            &mut self.library_state,
                            &self.engine.mods,
                            &self.textures,
                            active_pack_snap.is_some(),
                            &active_ids,
                            incompat_ids,
                            self.downloads.len(),
                            self.engine.paths.active_game.short_name(),
                        ) {
                            match act {
                                ViewAction::InstallLocalMods => self.handle_install_local_mods(),
                                ViewAction::OpenDownloads => {
                                    self.spawn_downloads_scan(ctx);
                                    self.show_downloads = true;
                                }
                                ViewAction::RescanMods => {
                                    self.engine.refresh();
                                    self.sync_ui_from_engine(Some(ctx), true);
                                    self.notify("Rescanned mods", false);
                                }
                                ViewAction::OpenModsFolder => {
                                    if let Err(e) = self.engine.open_folder("mods") {
                                        self.notify(e, true);
                                    }
                                }
                                ViewAction::InspectMod(pkg_id) => {
                                    self.inspect_mod_id = Some(pkg_id);
                                }
                                ViewAction::AddModToActivePack(m) => {
                                    if let Some(mut pack) = active_pack_snap {
                                        if !pack.items.iter().any(|i| i.package_id == m.package_id)
                                        {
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
                                            self.save_pack_update(pack, true);
                                        }
                                    }
                                }
                                ViewAction::RemoveModFromActivePack(pkg_id) => {
                                    if let Some(mut pack) = active_pack_snap {
                                        pack.items.retain(|i| i.package_id != pkg_id);
                                        self.save_pack_update(pack, true);
                                    }
                                }
                                ViewAction::Notify(m, err) => self.notify(m, err),
                                _ => {}
                            }
                        }
                    }
                    ActiveTab::CrashLog => {
                        let has_active = self.active_pack().is_some();
                        if let Some(act) = render_crash_log_view(
                            ui,
                            &mut self.crash_log_state,
                            &self.crash_log,
                            has_active,
                        ) {
                            match act {
                                ViewAction::RefreshCrashLog => {
                                    self.crash_log = self.engine.analyze_crash_log();
                                    self.notify("Refreshed game.log.txt", false);
                                }
                                ViewAction::DisableSuspectMod(pkg_id) => {
                                    if let Some(mut pack) = self.active_pack().cloned() {
                                        for item in &mut pack.items {
                                            if item.package_id == pkg_id {
                                                item.enabled = false;
                                            }
                                        }
                                        if self.save_pack_update(pack, true) {
                                            self.notify(
                                                "Disabled suspect mod in active pack",
                                                false,
                                            );
                                        }
                                    }
                                }
                                ViewAction::Notify(m, err) => self.notify(m, err),
                                _ => {}
                            }
                        }
                    }
                    ActiveTab::Profiles => {
                        if let Some(act) = render_profiles_view(
                            ui,
                            &mut self.profiles_state,
                            &self.profiles,
                            &self.backups,
                            self.engine.paths.active_game.short_name(),
                        ) {
                            match act {
                                ViewAction::ImportProfile(pid) => {
                                    match self.engine.snapshot_profile(&pid, None) {
                                        Ok(pack) => {
                                            let g = self.engine.paths.active_game.short_name();
                                            let new_id = pack.id.clone();
                                            self.refresh_all();
                                            self.select_pack(Some(new_id), true);
                                            self.notify(
                                                format!("Imported {g} profile as Modpack"),
                                                false,
                                            );
                                        }
                                        Err(e) => self.notify(e, true),
                                    }
                                }
                                ViewAction::CloneProfile {
                                    profile_id,
                                    new_name,
                                } => match self.engine.clone_profile(&profile_id, &new_name) {
                                    Ok(cloned) => {
                                        self.refresh_all();
                                        self.notify(
                                            format!("Cloned profile \"{}\"", cloned.profile_name),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(e, true),
                                },
                                ViewAction::RestoreBackup(bid) => {
                                    match self.engine.restore_backup(&bid, false) {
                                        Ok(()) => {
                                            self.refresh_all();
                                            self.notify("Profile backup restored", false);
                                        }
                                        Err(e) => self.notify(e, true),
                                    }
                                }
                                ViewAction::OpenBackupsFolder => {
                                    if let Err(e) = self.engine.open_folder("backups") {
                                        self.notify(e, true);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    ActiveTab::Settings => {
                        let cur = self.engine.store.get_settings();
                        if let Some(act) = render_settings_view(
                            ui,
                            &mut self.settings_draft,
                            &cur,
                            &self.status,
                            &self.game_config,
                        ) {
                            match act {
                                ViewAction::ToggleTheme(light) => {
                                    self.set_theme(ctx, light);
                                }
                                ViewAction::SaveSettings(next) => {
                                    match self.engine.save_settings(next) {
                                        Ok(_) => {
                                            self.downloads.clear();
                                            self.sync_ui_from_engine(Some(ctx), true);
                                            self.spawn_workshop_fetch(ctx);
                                            self.notify("Settings saved & rescanned", false);
                                        }
                                        Err(e) => self.notify(e, true),
                                    }
                                }
                                ViewAction::ApplyRecommendedConfig => {
                                    if let Some(ref docs) = self.engine.paths.ets2_docs_dir {
                                        match apply_recommended_game_config_for_game(
                                            docs,
                                            self.engine.paths.active_game,
                                        ) {
                                            Ok(updated) => {
                                                self.game_config = updated;
                                                self.notify(
                                                    "Applied recommended config.cfg settings (backup saved)",
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(e, true),
                                        }
                                    }
                                }
                                ViewAction::CheckForUpdates => {
                                    if !self.settings_draft.checking_updates {
                                        self.settings_draft.checking_updates = true;
                                        let (tx, rx) = mpsc::channel();
                                        let ctx_wake = ctx.clone();
                                        self.update_check_rx = Some(rx);
                                        std::thread::spawn(move || {
                                            let _ = tx.send(check_for_updates());
                                            ctx_wake.request_repaint();
                                        });
                                    }
                                }
                                ViewAction::Notify(m, err) => self.notify(m, err),
                                _ => {}
                            }
                        }
                    }
                    ActiveTab::Pack => {
                        let Some(pack) = self.active_pack().cloned() else {
                            card_frame(ctx).show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.add_space(24.0);
                                    ui.label(p.display(
                                        "Welcome to HaulPack",
                                        26.0,
                                        p.text_primary,
                                    ));
                                    let g_short = self.engine.paths.active_game.short_name();
                                    ui.label(
                                        RichText::new(format!(
                                            "Manage {g_short} modpacks, drag-and-drop load orders, and share Convoy packs in one click."
                                        ))
                                        .size(13.0)
                                        .color(p.text_muted),
                                    );
                                    ui.add_space(16.0);
                                    if !self.profiles.is_empty() {
                                        ui.horizontal_wrapped(|ui| {
                                            for prof in &self.profiles.clone() {
                                                let lbl = format!(
                                                    "Import \"{}\" ({} mods)",
                                                    prof.profile_name, prof.mod_count
                                                );
                                                if ui.add(primary_button(ctx, &lbl)).clicked() {
                                                    match self.engine.snapshot_profile(&prof.id, None)
                                                    {
                                                        Ok(created) => {
                                                            self.selected_pack_id =
                                                                Some(created.id);
                                                            self.refresh_all();
                                                            self.notify(
                                                                format!(
                                                                    "Imported \"{}\"",
                                                                    prof.profile_name
                                                                ),
                                                                false,
                                                            );
                                                        }
                                                        Err(e) => self.notify(e, true),
                                                    }
                                                }
                                            }
                                        });
                                    }
                                    ui.add_space(10.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(secondary_button(ctx, "+ New Blank Modpack"))
                                            .clicked()
                                        {
                                            let name = format!("Modpack {}", self.packs.len() + 1);
                                            let target =
                                                self.profiles.first().map(|pr| pr.id.clone());
                                            match self.engine.store.create_pack(
                                                self.engine.paths.active_game,
                                                name,
                                                String::new(),
                                                self.status.ets2_version.clone(),
                                                target,
                                                Vec::new(),
                                            ) {
                                                Ok(created) => {
                                                    let cid = created.id.clone();
                                                    self.sync_ui_from_engine(None, false);
                                                    self.select_pack(Some(cid), true);
                                                }
                                                Err(e) => self.notify(e, true),
                                            }
                                        }
                                        if ui
                                            .add(secondary_button(ctx, "Paste Load Order"))
                                            .clicked()
                                        {
                                            self.paste_modal.open = true;
                                        }
                                    });
                                    ui.add_space(24.0);
                                });
                            });
                            return;
                        };

                        let target_profile_id = pack
                            .target_profile_id
                            .clone()
                            .or_else(|| self.profiles.first().map(|pr| pr.id.clone()))
                            .unwrap_or_default();

                        // Pack Command Header Card
                        egui::Frame::NONE
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 6.0;
                                        // Clean inline-editable display heading (borderless until hovered/focused)
                                        let name_edit = egui::TextEdit::singleline(
                                            &mut self.draft_name,
                                        )
                                        .font(egui::FontId::new(23.0, p.display_family()))
                                        .frame(false)
                                        .desired_width(400.0);
                                        let name_resp = ui.add(name_edit);
                                        if name_resp.hovered() || name_resp.has_focus() {
                                            let nr = name_resp.rect.expand2(Vec2::new(6.0, 2.0));
                                            ui.painter().rect_stroke(
                                                nr,
                                                6.0,
                                                Stroke::new(
                                                    1.0_f32,
                                                    if name_resp.has_focus() {
                                                        p.accent
                                                    } else {
                                                        p.border_strong
                                                    },
                                                ),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        if (name_resp.lost_focus()
                                            || (name_resp.has_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                                            && !self.draft_name.trim().is_empty()
                                            && self.draft_name.trim() != pack.name
                                        {
                                            let mut updated = pack.clone();
                                            updated.name = self.draft_name.trim().to_string();
                                            self.save_pack_update(updated, false);
                                        }

                                        let enabled_cnt =
                                            pack.items.iter().filter(|i| i.enabled).count();
                                        let disabled_cnt = pack.items.len() - enabled_cnt;
                                        let conflict_cnt = self
                                            .conflicts
                                            .as_ref()
                                            .map(|c| c.file_conflicts.len())
                                            .unwrap_or(0);
                                        let order_warn_cnt = self
                                            .conflicts
                                            .as_ref()
                                            .map(|c| {
                                                c.map_order_warnings.len()
                                                    + c.dependency_hints.len()
                                            })
                                            .unwrap_or(0);
                                        let missing_cnt = self
                                            .conflicts
                                            .as_ref()
                                            .map(|c| c.missing_package_ids.len())
                                            .unwrap_or(0);

                                        ui.horizontal_wrapped(|ui| {
                                            pill_badge(
                                                ui,
                                                &format!("{enabled_cnt} active"),
                                                p.emerald,
                                                p.emerald_dim,
                                                p.emerald_border,
                                            );
                                            pill_badge(
                                                ui,
                                                &format!("{disabled_cnt} disabled"),
                                                p.text_muted,
                                                p.inset,
                                                p.border_subtle,
                                            );
                                            if missing_cnt > 0 {
                                                pill_badge(
                                                    ui,
                                                    &format!("{missing_cnt} missing"),
                                                    p.crimson,
                                                    p.crimson_dim,
                                                    p.crimson_border,
                                                );
                                            }
                                            if order_warn_cnt > 0 {
                                                let lbl = format!(
                                                    "{order_warn_cnt} order {}",
                                                    if order_warn_cnt == 1 {
                                                        "warning"
                                                    } else {
                                                        "warnings"
                                                    }
                                                );
                                                if clickable_badge(
                                                    ui,
                                                    &lbl,
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                )
                                                .on_hover_text("Inspect load order diagnostics")
                                                .clicked()
                                                {
                                                    self.show_conflicts = true;
                                                }
                                            }
                                            if conflict_cnt > 0 {
                                                let lbl = format!(
                                                    "{conflict_cnt} file {}",
                                                    if conflict_cnt == 1 {
                                                        "overlap"
                                                    } else {
                                                        "overlaps"
                                                    }
                                                );
                                                if clickable_badge(
                                                    ui,
                                                    &lbl,
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                )
                                                .on_hover_text("Inspect overlapping files")
                                                .clicked()
                                                {
                                                    self.show_conflicts = true;
                                                }
                                            }
                                        });
                                    });

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let play_lbl = format!(
                                                "Play {}",
                                                self.engine.paths.active_game.short_name()
                                            );
                                            if icon_action_button(
                                                ui,
                                                Icon::Play,
                                                &play_lbl,
                                                ActionVariant::Secondary,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                if let Err(e) = self.engine.launch_ets2() {
                                                    self.notify(e, true);
                                                }
                                            }
                                            if icon_action_button(
                                                ui,
                                                Icon::Check,
                                                "Apply to Profile",
                                                ActionVariant::Primary,
                                                !target_profile_id.is_empty(),
                                            )
                                            .clicked()
                                            {
                                                match self
                                                    .engine
                                                    .diff_profile(&target_profile_id, &pack)
                                                {
                                                    Ok(diff) => {
                                                        self.apply_modal = ApplyModalState {
                                                            open: true,
                                                            profile_id: target_profile_id.clone(),
                                                            pack_id: pack.id.clone(),
                                                            game: self.engine.paths.active_game,
                                                            pack_snapshot: Some(pack.clone()),
                                                            diff: Some(diff),
                                                            error: None,
                                                        };
                                                    }
                                                    Err(e) => self.notify(e, true),
                                                }
                                            }

                                            let game_short =
                                                self.engine.paths.active_game.short_name();
                                            let fallback_prof_lbl = if self.profiles.is_empty() {
                                                format!("No {game_short} profiles")
                                            } else {
                                                format!("Select {game_short} profile")
                                            };
                                            let selected_label = self
                                                .profiles
                                                .iter()
                                                .find(|pr| pr.id == target_profile_id)
                                                .map(|pr| pr.profile_name.as_str())
                                                .unwrap_or(fallback_prof_lbl.as_str());
                                            egui::ComboBox::from_id_salt("target_profile_combo")
                                                .selected_text(format!("Profile: {selected_label}"))
                                                .show_ui(ui, |ui| {
                                                    for pr in &self.profiles.clone() {
                                                        if ui
                                                            .selectable_label(
                                                                pr.id == target_profile_id,
                                                                &pr.profile_name,
                                                            )
                                                            .clicked()
                                                        {
                                                            let mut updated = pack.clone();
                                                            updated.target_profile_id =
                                                                Some(pr.id.clone());
                                                            self.save_pack_update(updated, false);
                                                        }
                                                    }
                                                });
                                        },
                                    );
                                });
                            });

                        ui.add_space(4.0);

                        // Unified Action Toolbar
                        ui.horizontal(|ui| {
                            if icon_action_button(
                                ui,
                                Icon::Plus,
                                "Add Mods",
                                ActionVariant::Secondary,
                                true,
                            )
                            .clicked()
                            {
                                self.add_mods_modal.open = true;
                            }
                            if icon_action_button(
                                ui,
                                Icon::Copy,
                                "Share",
                                ActionVariant::Secondary,
                                true,
                            )
                            .on_hover_text("Copy Load Order / Convoy Share Code")
                            .clicked()
                            {
                                let ids: Vec<String> = pack
                                    .items
                                    .iter()
                                    .filter(|i| i.enabled)
                                    .map(|i| i.package_id.clone())
                                    .collect();
                                let jobs = self.engine.collect_hash_jobs_for_ids(&ids);
                                self.share_modal.pack_name = pack.name.clone();
                                self.share_modal.open = true;
                                if jobs.is_empty() {
                                    self.share_modal.hashing_progress = None;
                                    match self.engine.export_share(&pack) {
                                        Ok(exp) => self.share_modal.export_data = Some(exp),
                                        Err(e) => self.notify(e, true),
                                    }
                                } else {
                                    self.share_modal.export_data = None;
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
                                    self.share_hash_task = Some(BackgroundHashTask {
                                        rx,
                                        progress,
                                        total,
                                        cancel,
                                        export_pack: Some(pack.clone()),
                                        game: self.engine.paths.active_game,
                                        gen: 0,
                                    });
                                }
                            }
                            if icon_action_button(
                                ui,
                                Icon::Paste,
                                "Import",
                                ActionVariant::Secondary,
                                true,
                            )
                            .on_hover_text("Paste or Import Load Order")
                            .clicked()
                            {
                                self.paste_modal.open = true;
                            }
                            if icon_action_button(
                                ui,
                                Icon::Sort,
                                "Auto-Sort",
                                ActionVariant::Secondary,
                                true,
                            )
                            .on_hover_text("Topologically sort patches/UI top -> maps bottom")
                            .clicked()
                            {
                                let sorted = self.engine.auto_sort(&pack.items);
                                let mut updated = pack.clone();
                                updated.items = sorted;
                                if self.save_pack_update(updated, true) {
                                    self.notify(
                                        "Auto-sorted load order (patches/UI top -> maps bottom)",
                                        false,
                                    );
                                }
                            }
                            if icon_action_button(
                                ui,
                                Icon::Layers,
                                "Compare / Merge",
                                ActionVariant::Secondary,
                                self.packs.len() > 1,
                            )
                            .on_hover_text("Compare this pack with another and merge missing mods")
                            .clicked()
                            {
                                self.compare_merge_modal.open = true;
                            }
                            if icon_action_button(
                                ui,
                                Icon::Folder,
                                "Mod Folder",
                                ActionVariant::Secondary,
                                true,
                            )
                            .clicked()
                            {
                                if let Err(e) = self.engine.open_folder("mods") {
                                    self.notify(e, true);
                                }
                            }
                            if !self.downloads.is_empty()
                                && icon_action_button(
                                    ui,
                                    Icon::Download,
                                    &format!("Downloads ({})", self.downloads.len()),
                                    ActionVariant::Emerald,
                                    true,
                                )
                                .clicked()
                            {
                                self.spawn_downloads_scan(ctx);
                                self.show_downloads = true;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if icon_button(
                                    ui,
                                    Icon::Redo,
                                    "Redo (Ctrl+Y)",
                                    p.text_secondary,
                                    p.text_primary,
                                    self.can_redo(),
                                )
                                .clicked()
                                {
                                    self.perform_redo();
                                }
                                if icon_button(
                                    ui,
                                    Icon::Undo,
                                    "Undo (Ctrl+Z)",
                                    p.text_secondary,
                                    p.text_primary,
                                    self.can_undo(),
                                )
                                .clicked()
                                {
                                    self.perform_undo();
                                }
                                if !self.pack_filter.is_empty()
                                    && icon_button(
                                        ui,
                                        Icon::Close,
                                        "Clear filter",
                                        p.text_secondary,
                                        p.text_primary,
                                        true,
                                    )
                                    .clicked()
                                {
                                    self.pack_filter.clear();
                                }
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.pack_filter)
                                        .hint_text("Filter pack...")
                                        .desired_width(175.0),
                                );
                            });
                        });

                        ui.add_space(2.0);

                        if let Some(act) = render_load_order(
                            ui,
                            &mut self.load_order_state,
                            &pack.items,
                            &self.engine.mods_by_id,
                            self.conflicts.as_ref(),
                            &self.textures,
                            &self.pack_filter,
                            self.engine.paths.active_game.short_name(),
                        ) {
                            match act {
                                LoadOrderAction::UpdateItems(next_items) => {
                                    let mut updated = pack.clone();
                                    updated.items = next_items;
                                    self.save_pack_update(updated, true);
                                }
                                LoadOrderAction::OpenConflicts => {
                                    self.show_conflicts = true;
                                }
                                LoadOrderAction::InspectMod(pkg_id) => {
                                    self.inspect_mod_id = Some(pkg_id);
                                }
                                LoadOrderAction::Notify(m, err) => self.notify(m, err),
                            }
                        }
                    }
                }
            });

        // Modals
        if let Some(act) = render_share_modal(ctx, &mut self.share_modal) {
            match act {
                ModalAction::Notify(m, err) => self.notify(m, err),
                ModalAction::CancelShareHashing => {
                    if let Some(task) = self.share_hash_task.take() {
                        task.cancel.store(true, Ordering::Relaxed);
                        self.share_modal.hashing_progress = None;
                        if let Some(pack) = task.export_pack {
                            if let Ok(exp) = self.engine.export_share(&pack) {
                                self.share_modal.export_data = Some(exp);
                            }
                        }
                        self.notify(
                            "Cancelled full SHA-256 hashing; exported quick fingerprints",
                            false,
                        );
                    }
                }
                _ => {}
            }
        }

        let active_pack_name = self.active_pack().map(|pk| pk.name.clone());
        if let Some(act) = render_paste_modal(
            ctx,
            &mut self.paste_modal,
            &self.engine,
            active_pack_name.is_some(),
            active_pack_name.as_deref(),
        ) {
            match act {
                ModalAction::SwitchGame(target_game) => {
                    if let Err(e) = self.engine.switch_game(target_game) {
                        self.notify(e, true);
                    } else {
                        self.cancel_background_tasks_for_switch();
                        self.textures.clear();
                        self.downloads.clear();
                        self.settings_draft.loaded = false;
                        self.confirm_delete_pack_id = None;
                        self.select_pack(None, false);
                        self.sync_ui_from_engine(Some(ctx), true);
                        self.spawn_workshop_fetch(ctx);
                        self.paste_modal.last_parsed_input.clear();
                        self.notify(format!("Switched to {}", target_game.short_name()), false);
                    }
                }
                ModalAction::CancelPasteVerify => {
                    if let Some(task) = self.paste_hash_task.take() {
                        task.cancel.store(true, Ordering::Relaxed);
                        self.paste_modal.verifying_progress = None;
                    }
                    self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
                    self.paste_verify_dismissed_input = self.paste_modal.input.clone();
                }
                ModalAction::ImportNewPack {
                    name,
                    items,
                    game_version,
                } => {
                    let target = self.profiles.first().map(|pr| pr.id.clone());
                    let count = items.len();
                    match self.engine.store.create_pack(
                        self.engine.paths.active_game,
                        name.clone(),
                        String::new(),
                        game_version.or_else(|| self.status.ets2_version.clone()),
                        target,
                        items,
                    ) {
                        Ok(created) => {
                            let cid = created.id.clone();
                            self.refresh_all();
                            self.select_pack(Some(cid), true);
                            self.notify(format!("Imported \"{name}\" ({count} mods)"), false);
                        }
                        Err(e) => self.notify(e, true),
                    }
                }
                ModalAction::ReplaceActivePack(items) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        let count = items.len();
                        pack.items = items;
                        if self.save_pack_update(pack, true) {
                            self.notify(format!("Replaced active pack with {count} mods"), false);
                        }
                    }
                }
                ModalAction::ReorderActivePack(ordered_ids) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        let rank_map: HashMap<String, usize> = ordered_ids
                            .into_iter()
                            .enumerate()
                            .map(|(i, id)| (id, i))
                            .collect();
                        pack.items.sort_by_key(|item| {
                            rank_map
                                .get(&item.package_id)
                                .copied()
                                .unwrap_or(usize::MAX)
                        });
                        if self.save_pack_update(pack, true) {
                            self.notify("Reordered matching mods", false);
                        }
                    }
                }
                ModalAction::FetchWorkshopCollection(col_id) => {
                    let expected_game = self.engine.paths.active_game;
                    let (tx, rx) = mpsc::channel();
                    let ctx_wake = ctx.clone();
                    self.collection_rx = Some(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(fetch_workshop_collection(&col_id, expected_game));
                        ctx_wake.request_repaint();
                    });
                }
                _ => {}
            }
        }

        // Cancel in-flight background hashing if user closed the corresponding modal
        if !self.share_modal.open {
            if let Some(task) = self.share_hash_task.take() {
                task.cancel.store(true, Ordering::Relaxed);
                self.share_modal.hashing_progress = None;
            }
        }
        if !self.paste_modal.open {
            if let Some(task) = self.paste_hash_task.take() {
                task.cancel.store(true, Ordering::Relaxed);
                self.paste_modal.verifying_progress = None;
            }
            self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
            self.paste_verify_dismissed_input.clear();
            self.paste_verify_checked_input.clear();
        }

        // Trigger background full SHA-256 verification ONCE per parsed pasted input (never every frame!)
        if self.paste_modal.open
            && self.paste_hash_task.is_none()
            && self.paste_modal.last_parsed_input == self.paste_modal.input
            && self.paste_verify_dismissed_input != self.paste_modal.input
            && self.paste_verify_checked_input != self.paste_modal.input
        {
            if let Some(ref prev) = self.paste_modal.preview {
                self.paste_verify_checked_input = self.paste_modal.input.clone();
                if !prev.game_mismatch {
                    let need_ids: Vec<String> = prev
                        .items
                        .iter()
                        .filter(|it| {
                            it.enabled
                                && it.status == "matched"
                                && it.mp_optional != Some(true)
                                && it
                                    .expected_fingerprint
                                    .as_deref()
                                    .map(|f| f.starts_with("sha256:"))
                                    .unwrap_or(false)
                        })
                        .filter_map(|it| {
                            it.matched_mod
                                .as_ref()
                                .map(|m| m.package_id.clone())
                                .or_else(|| it.package_id.clone())
                        })
                        .collect();
                    let jobs = self.engine.collect_hash_jobs_for_ids(&need_ids);
                    if !jobs.is_empty() {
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
                        self.paste_verify_gen = self.paste_verify_gen.wrapping_add(1);
                        let gen = self.paste_verify_gen;
                        self.paste_modal.verifying_progress = Some((0, total));
                        self.paste_hash_task = Some(BackgroundHashTask {
                            rx,
                            progress,
                            total,
                            cancel,
                            export_pack: None,
                            game: self.engine.paths.active_game,
                            gen,
                        });
                    }
                }
            }
        }

        match render_apply_modal(
            ctx,
            &mut self.apply_modal,
            self.engine.paths.active_game.short_name(),
        ) {
            Some(ModalAction::RecheckApplyStatus) => {
                if let Some(pack) = self.apply_modal.pack_snapshot.clone() {
                    if let Ok(diff) = self
                        .engine
                        .diff_profile(&self.apply_modal.profile_id, &pack)
                    {
                        self.status.ets2_running = diff.ets2_running;
                        self.apply_modal.diff = Some(diff);
                    }
                }
            }
            Some(ModalAction::ApplyConfirmed {
                profile_id,
                pack_id,
            }) => {
                if self.apply_modal.game != self.engine.paths.active_game {
                    self.notify("Active game changed; please re-open Apply.", true);
                } else if let Some(pack) = self
                    .apply_modal
                    .pack_snapshot
                    .take()
                    .or_else(|| self.engine.store.get_pack(&pack_id))
                {
                    match self.engine.apply_profile(&profile_id, &pack, false) {
                        Ok(res) => {
                            self.sync_ui_from_engine(None, true);
                            self.notify(
                                format!("Applied {} active mods. Backup saved.", res.active_count),
                                false,
                            );
                        }
                        Err(e) => self.notify(e, true),
                    }
                }
            }
            _ => {}
        }

        let active_for_conflict = self.active_pack().cloned();
        if let Some(ModalAction::FixSuggestedOrder) = render_conflict_modal(
            ctx,
            &mut self.show_conflicts,
            self.conflicts.as_ref(),
            &self.engine.mods_by_id,
            &self.engine,
            active_for_conflict.as_ref(),
            &mut self.conflict_diff,
        ) {
            if let Some(mut pack) = self.active_pack().cloned() {
                pack.items = self.engine.auto_sort(&pack.items);
                if self.save_pack_update(pack, true) {
                    self.notify("Applied suggested ProMods / patch order", false);
                }
            }
        }

        if let Some(active_pk) = self.active_pack().cloned() {
            if let Some(act) = render_compare_merge_modal(
                ctx,
                &mut self.compare_merge_modal,
                &active_pk,
                &self.packs,
            ) {
                match act {
                    ModalAction::MergeMissingBottom(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        updated.items.extend(missing);
                        if self.save_pack_update(updated, true) {
                            self.notify(format!("Merged {count} missing mod(s) to bottom"), false);
                        }
                    }
                    ModalAction::PrependAsTopLayer(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        let mut next = missing;
                        next.extend(updated.items);
                        updated.items = next;
                        if self.save_pack_update(updated, true) {
                            self.notify(
                                format!("Prepended {count} missing mod(s) as top layer"),
                                false,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(ref inspect_id) = self.inspect_mod_id {
            if self.inspect_note_loaded_for.as_deref() != Some(inspect_id.as_str()) {
                self.inspect_note_draft = self
                    .active_pack()
                    .and_then(|pk| pk.items.iter().find(|i| &i.package_id == inspect_id))
                    .and_then(|i| i.note.clone())
                    .unwrap_or_default();
                self.inspect_note_loaded_for = Some(inspect_id.clone());
            }
        } else {
            self.inspect_note_loaded_for = None;
        }

        let in_active_pack = self
            .inspect_mod_id
            .as_deref()
            .and_then(|id| {
                self.active_pack()
                    .map(|pk| pk.items.iter().any(|i| i.package_id == id))
            })
            .unwrap_or(false);

        if let Some(act) = render_mod_details_modal(
            ctx,
            &mut self.inspect_mod_id,
            &self.engine.mods_by_id,
            self.conflicts.as_ref(),
            &self.textures,
            &self.engine,
            in_active_pack,
            &mut self.inspect_note_draft,
            &mut self.archive_browser,
        ) {
            match act {
                ModalAction::Notify(m, err) => self.notify(m, err),
                ModalAction::SaveModNote { package_id, note } => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        let cleaned = note.trim().to_string();
                        for item in &mut pack.items {
                            if item.package_id == package_id {
                                item.note = if cleaned.is_empty() {
                                    None
                                } else {
                                    Some(cleaned.clone())
                                };
                            }
                        }
                        if self.save_pack_update(pack, false) {
                            self.notify("Saved mod note", false);
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(act) = render_downloads_modal(
            ctx,
            &mut self.show_downloads,
            &self.downloads,
            self.scanning_downloads,
        ) {
            match act {
                ModalAction::InstallDownload(idx) => {
                    if let Some(cand) = self.downloads.get(idx).cloned() {
                        match self.engine.install_download(&cand) {
                            Ok(installed) => {
                                let count = installed.len();
                                self.sync_ui_from_engine(Some(ctx), false);
                                self.notify(
                                    format!("Installed/updated {count} mod(s) from Downloads"),
                                    false,
                                );
                            }
                            Err(e) => self.notify(e, true),
                        }
                    }
                }
                ModalAction::InstallAllDownloads => {
                    let cands = self.downloads.clone();
                    let mut total = 0usize;
                    let mut errors = Vec::new();
                    for cand in &cands {
                        match self.engine.install_download(cand) {
                            Ok(installed) => total += installed.len(),
                            Err(e) => errors.push(format!("{}: {e}", cand.file_name)),
                        }
                    }
                    self.sync_ui_from_engine(Some(ctx), false);
                    if errors.is_empty() {
                        self.notify(
                            format!("Installed/updated {total} mod(s) from Downloads"),
                            false,
                        );
                    } else {
                        self.notify(
                            format!(
                                "Installed {total} mod(s); {} failed ({})",
                                errors.len(),
                                errors[0]
                            ),
                            true,
                        );
                    }
                }
                _ => {}
            }
        }

        let active_pack_snap = self.active_pack().cloned();
        if let Some(act) = render_add_mods_modal(
            ctx,
            &mut self.add_mods_modal,
            &self.engine.mods,
            active_pack_snap.as_ref(),
            &self.textures,
        ) {
            match act {
                ModalAction::AddModToPack(m) => {
                    let m = *m;
                    if let Some(mut pack) = self.active_pack().cloned() {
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
                            self.save_pack_update(pack, true);
                        }
                    }
                }
                ModalAction::RemoveModFromPack(pkg_id) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        pack.items.retain(|i| i.package_id != pkg_id);
                        self.save_pack_update(pack, true);
                    }
                }
                ModalAction::InstallLocalMods => self.handle_install_local_mods(),
                _ => {}
            }
        }

        // OS File Drag-and-Drop Overlay
        let hovered_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovered_files {
            let screen = ctx.screen_rect();
            egui::Area::new(egui::Id::new("os_drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    ui.painter().rect_filled(screen, 0.0, p.scrim);
                    ui.allocate_ui(screen.size(), |ui| {
                        ui.centered_and_justified(|ui| {
                            egui::Frame::NONE
                                .fill(p.surface)
                                .stroke(Stroke::new(2.0_f32, p.accent))
                                .corner_radius(CornerRadius::same(14))
                                .inner_margin(Margin::same(28))
                                .show(ui, |ui| {
                                    ui.label(p.display(
                                        "Drop .scs or .zip files to install",
                                        19.0,
                                        p.accent,
                                    ));
                                });
                        });
                    });
                });
        }

        let dropped_paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .filter(|path| {
                    path.extension()
                        .map(|e| {
                            let s = e.to_string_lossy().to_lowercase();
                            s == "scs" || s == "zip"
                        })
                        .unwrap_or(false)
                })
                .collect()
        });
        if !dropped_paths.is_empty() {
            match self.engine.install_local_mods(dropped_paths) {
                Ok(installed) => {
                    let count = installed.len();
                    if let Some(mut pack) = self.active_pack().cloned() {
                        for m in installed {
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
                            }
                        }
                        self.save_pack_update(pack, true);
                    }
                    self.sync_ui_from_engine(None, false);
                    self.notify(format!("Installed {count} dropped mod(s)"), false);
                }
                Err(e) => self.notify(e, true),
            }
        }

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
