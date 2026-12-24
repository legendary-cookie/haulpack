use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Margin, Sense, Stroke, Vec2};

use crate::ets2::downloads::{scan_downloads_dir, DownloadCandidate};
use crate::ets2::engine::{run_hash_jobs, Engine, HashJobResult};
use crate::ets2::steam_api::{fetch_workshop_collection, fetch_workshop_metadata, WorkshopMeta};
use crate::types::{
    BackupEntry, ConflictReport, CrashLogReport, GameId, Modpack, ModpackItem, ProfileInfo,
    SystemStatus,
};
use crate::ui::icons::{icon_button, paint_icon, Icon};
use crate::ui::load_order::{render_load_order, LoadOrderAction, LoadOrderState};
use crate::ui::modals::{
    render_add_mods_modal, render_apply_modal, render_conflict_modal, render_downloads_modal,
    render_mod_details_modal, render_paste_modal, render_share_modal, AddModsModalState,
    ApplyModalState, ModalAction, PasteModalState, ShareModalState,
};
use crate::ui::theme::{
    apply_theme, card_frame, pill_badge, primary_button as amber_button,
    secondary_button as subtle_button, secondary_button as teal_button, AMBER, AMBER_DIM,
    BG_ASPHALT, BG_CARD, BG_INPUT, BG_SIDEBAR, BORDER, CRIMSON, CRIMSON_DIM, EMERALD as TEAL,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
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
}

pub struct HaulPackApp {
    engine: Engine,
    status: SystemStatus,
    profiles: Vec<ProfileInfo>,
    backups: Vec<BackupEntry>,
    packs: Vec<Modpack>,
    selected_pack_id: Option<String>,
    active_tab: ActiveTab,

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
    share_hash_task: Option<BackgroundHashTask>,
    paste_hash_task: Option<BackgroundHashTask>,
    paste_verify_dismissed_input: String,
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
        apply_theme(&cc.egui_ctx);
        let engine = Engine::new();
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
            share_hash_task: None,
            paste_hash_task: None,
            paste_verify_dismissed_input: String::new(),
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

    fn sync_ui_from_engine(&mut self, ctx: Option<&egui::Context>, refresh_crash_log: bool) {
        let active_game = self.engine.paths.active_game;
        self.status = self.engine.status();
        self.profiles = self.engine.profiles();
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
        let prev_items = self.history_by_pack.get_mut(&pack.id).and_then(|h| h.pop());
        if let Some(prev) = prev_items {
            self.future_by_pack
                .entry(pack.id.clone())
                .or_default()
                .insert(0, pack.items.clone());
            let mut updated = pack;
            updated.items = prev;
            self.save_pack_update(updated, false);
        }
    }

    fn perform_redo(&mut self) {
        let Some(pack) = self.active_pack().cloned() else {
            return;
        };
        let next_items = self.future_by_pack.get_mut(&pack.id).and_then(|f| {
            if f.is_empty() {
                None
            } else {
                Some(f.remove(0))
            }
        });
        if let Some(next) = next_items {
            self.history_by_pack
                .entry(pack.id.clone())
                .or_default()
                .push(pack.items.clone());
            let mut updated = pack;
            updated.items = next;
            self.save_pack_update(updated, false);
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

    fn save_pack_update(&mut self, updated: Modpack, push_history: bool) {
        if push_history {
            if let Some(cur) = self.active_pack().cloned() {
                if cur.id == updated.id {
                    let h = self.history_by_pack.entry(cur.id.clone()).or_default();
                    h.push(cur.items);
                    if h.len() > 20 {
                        h.remove(0);
                    }
                    self.future_by_pack.entry(cur.id).or_default().clear();
                }
            }
        }
        match self.engine.store.save_pack(updated) {
            Ok(saved) => {
                if let Some(slot) = self.packs.iter_mut().find(|p| p.id == saved.id) {
                    *slot = saved.clone();
                } else {
                    self.packs.insert(0, saved.clone());
                }
                self.conflicts = Some(self.engine.analyze_conflicts(&saved));
                self.draft_name = saved.name;
            }
            Err(e) => self.notify(e, true),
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
                    let mut img = image::load_from_memory(&bytes).ok()?;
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

        let cur_game = self.engine.paths.active_game;
        if self.last_title_game != Some(cur_game) {
            self.last_title_game = Some(cur_game);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                "HaulPack — {} Modpack & Load Order Manager",
                cur_game.short_name()
            )));
        }

        if let Some(ref rx) = self.downloads_rx {
            if let Ok(cands) = rx.try_recv() {
                self.downloads_rx = None;
                self.scanning_downloads = false;
                self.downloads = cands;
                ctx.request_repaint();
            }
        }

        if let Some(ref rx) = self.workshop_rx {
            if let Ok(meta) = rx.try_recv() {
                self.workshop_rx = None;
                if !meta.is_empty() {
                    self.engine.apply_fetched_workshop_meta(meta);
                    self.crash_log = self.engine.analyze_crash_log();
                    self.conflicts = self.active_pack().map(|p| self.engine.analyze_conflicts(p));
                    ctx.request_repaint();
                }
            }
        }

        if let Some(ref rx) = self.collection_rx {
            if let Ok(res) = rx.try_recv() {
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
                        self.paste_modal.new_name = title.clone();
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
        }

        if let Some(ref task) = self.share_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.share_modal.hashing_progress = Some((done, task.total));
            if let Ok(computed) = task.rx.try_recv() {
                let pack_opt = self.share_hash_task.take().and_then(|t| t.export_pack);
                self.share_modal.hashing_progress = None;
                self.engine.apply_computed_hashes(computed);
                if let Some(pack) = pack_opt {
                    match self.engine.export_share(&pack) {
                        Ok(exp) => {
                            self.share_modal.export_data = Some(exp);
                            self.share_modal.pack_name = pack.name;
                        }
                        Err(e) => self.notify(e, true),
                    }
                }
                ctx.request_repaint();
            }
        }

        if let Some(ref task) = self.paste_hash_task {
            let done = task.progress.load(Ordering::Relaxed);
            self.paste_modal.verifying_progress = Some((done, task.total));
            if let Ok(computed) = task.rx.try_recv() {
                self.paste_hash_task = None;
                self.paste_modal.verifying_progress = None;
                self.engine.apply_computed_hashes(computed);
                // Re-parse so Convoy readiness upgrades automatically
                self.paste_modal.last_parsed_input.clear();
                ctx.request_repaint();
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
            .exact_width(252.0)
            .frame(
                egui::Frame::NONE
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(Margin::same(12)),
            )
            .show(ctx, |ui| {
                // Brand
                ui.horizontal(|ui| {
                    if let Some(ref logo) = self.logo_texture {
                        ui.add(
                            egui::Image::new((logo.id(), egui::vec2(34.0, 34.0)))
                                .corner_radius(CornerRadius::same(8)),
                        );
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("HaulPack")
                                .size(17.0)
                                .color(TEXT_PRIMARY)
                                .strong(),
                        );
                        let game_short = self.engine.paths.active_game.short_name();
                        let ver = self
                            .status
                            .ets2_version
                            .as_deref()
                            .map(|v| format!("{game_short} {v}"))
                            .unwrap_or_else(|| format!("{game_short} Manager"));
                        let dot_color = if self.status.ets2_running {
                            AMBER
                        } else if self.status.ets2_docs_dir.is_some() {
                            TEAL
                        } else {
                            CRIMSON
                        };
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                            ui.painter().circle_filled(rect.center(), 3.5, dot_color);
                            ui.label(egui::RichText::new(ver).size(11.5).color(TEXT_MUTED));
                        });
                    });
                });

                ui.add_space(6.0);
                // ETS2 | ATS Switcher
                let cur_game = self.engine.paths.active_game;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(cur_game == GameId::Ets2, "ETS2")
                        .clicked()
                        && cur_game != GameId::Ets2
                    {
                        if let Err(e) = self.engine.switch_game(GameId::Ets2) {
                            self.notify(e, true);
                        } else {
                            self.textures.clear();
                            self.downloads.clear();
                            self.settings_draft.loaded = false;
                            self.apply_modal.open = false;
                            self.confirm_delete_pack_id = None;
                            self.select_pack(None, false);
                            self.sync_ui_from_engine(Some(ctx), true);
                            self.spawn_workshop_fetch(ctx);
                        }
                    }
                    if ui
                        .selectable_label(cur_game == GameId::Ats, "ATS")
                        .clicked()
                        && cur_game != GameId::Ats
                    {
                        if let Err(e) = self.engine.switch_game(GameId::Ats) {
                            self.notify(e, true);
                        } else {
                            self.textures.clear();
                            self.downloads.clear();
                            self.settings_draft.loaded = false;
                            self.apply_modal.open = false;
                            self.confirm_delete_pack_id = None;
                            self.select_pack(None, false);
                            self.sync_ui_from_engine(Some(ctx), true);
                            self.spawn_workshop_fetch(ctx);
                        }
                    }
                });
                ui.separator();

                let crash_err_count = if self.crash_log.error_count > 0 {
                    Some(self.crash_log.error_count)
                } else {
                    None
                };
                let mut nav_btn = |tab: ActiveTab,
                                   icon: Icon,
                                   label: &str,
                                   count: Option<usize>| {
                    let active = self.active_tab == tab;
                    let fill = if active {
                        BG_CARD
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, BORDER)
                    } else {
                        Stroke::NONE
                    };
                    let frame_resp = egui::Frame::NONE
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let text_color = if active { AMBER } else { TEXT_PRIMARY };
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                paint_icon(
                                    ui.painter(),
                                    icon_rect,
                                    icon,
                                    if active { AMBER } else { TEXT_SECONDARY },
                                );
                                ui.label(egui::RichText::new(label).color(text_color).size(13.0));
                                if let Some(c) = count {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            pill_badge(
                                                ui,
                                                &c.to_string(),
                                                TEXT_MUTED,
                                                BG_INPUT,
                                                BORDER,
                                            );
                                        },
                                    );
                                }
                            });
                        });
                    let resp = frame_resp.response.interact(Sense::click());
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
                                egui::pos2(r.left() + 1.0, r.top() + 5.0),
                                Vec2::new(3.0, (r.height() - 10.0).max(4.0)),
                            ),
                            1.5,
                            AMBER,
                        );
                    }
                };

                nav_btn(
                    ActiveTab::Library,
                    Icon::Library,
                    "Mod Library",
                    Some(self.status.mod_count),
                );
                nav_btn(
                    ActiveTab::Profiles,
                    Icon::Profiles,
                    "Profiles & Backups",
                    Some(self.status.profile_count),
                );
                nav_btn(
                    ActiveTab::CrashLog,
                    Icon::Alert,
                    "Crash Log",
                    crash_err_count,
                );
                nav_btn(ActiveTab::Settings, Icon::Settings, "Settings", None);

                ui.add_space(6.0);
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("MODPACKS")
                            .size(11.0)
                            .color(TEXT_MUTED)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(subtle_button("+"))
                            .on_hover_text("New Blank Modpack")
                            .clicked()
                        {
                            let name = format!("Modpack {}", self.packs.len() + 1);
                            let target = self.profiles.first().map(|p| p.id.clone());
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
                        if ui
                            .add(subtle_button("Paste"))
                            .on_hover_text("Paste / Import Load Order")
                            .clicked()
                        {
                            self.paste_modal.open = true;
                        }
                    });
                });

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.packs.is_empty() {
                            ui.label(
                                egui::RichText::new("No modpacks yet.")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            let packs_snapshot = self.packs.clone();
                            for p in packs_snapshot {
                                let is_sel = self.active_tab == ActiveTab::Pack
                                    && self.selected_pack_id.as_deref() == Some(&p.id);
                                let fill = if is_sel {
                                    AMBER_DIM
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let stroke = if is_sel {
                                    Stroke::new(1.0_f32, AMBER)
                                } else {
                                    Stroke::NONE
                                };
                                egui::Frame::NONE
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.set_max_width(140.0);
                                                let title_resp = ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&p.name)
                                                            .color(TEXT_PRIMARY)
                                                            .strong(),
                                                    )
                                                    .truncate()
                                                    .sense(egui::Sense::click()),
                                                );
                                                if title_resp.clicked() {
                                                    self.select_pack(Some(p.id.clone()), true);
                                                }
                                                let active_cnt =
                                                    p.items.iter().filter(|i| i.enabled).count();
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{}/{} active",
                                                        active_cnt,
                                                        p.items.len()
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(TEXT_MUTED),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if self.confirm_delete_pack_id.as_deref()
                                                        == Some(p.id.as_str())
                                                    {
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new("Delete?")
                                                                        .size(11.0)
                                                                        .color(CRIMSON)
                                                                        .strong(),
                                                                )
                                                                .fill(CRIMSON_DIM)
                                                                .stroke(Stroke::new(
                                                                    1.0_f32, CRIMSON,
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
                                                                .delete_pack(&p.id)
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
                                                            TEXT_MUTED,
                                                            TEXT_PRIMARY,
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
                                                            TEXT_MUTED,
                                                            CRIMSON,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            self.confirm_delete_pack_id =
                                                                Some(p.id.clone());
                                                        }
                                                        if icon_button(
                                                            ui,
                                                            Icon::Copy,
                                                            "Duplicate",
                                                            TEXT_MUTED,
                                                            TEXT_PRIMARY,
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            match self
                                                                .engine
                                                                .store
                                                                .duplicate_pack(&p.id)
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
                                    });
                            }
                        }
                    });
            });

        // Main Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(BG_ASPHALT)
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| {
                if let Some(corrupt_msg) = self.engine.store.corrupt_warning() {
                    egui::Frame::NONE
                        .fill(CRIMSON_DIM)
                        .stroke(Stroke::new(1.0_f32, CRIMSON))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(corrupt_msg)
                                    .size(12.0)
                                    .color(CRIMSON)
                                    .strong(),
                            );
                        });
                    ui.add_space(8.0);
                }
                match self.active_tab {
                ActiveTab::Library => {
                    let active_pack_snap = self.active_pack().cloned();
                    let active_ids: HashSet<String> = active_pack_snap
                        .as_ref()
                        .map(|p| p.items.iter().map(|i| i.package_id.clone()).collect())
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
                                    self.save_pack_update(pack, true);
                                    self.notify("Disabled suspect mod in active pack", false);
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
                                            format!("Imported {g} profile as Modpack!"),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(e, true),
                                }
                            }
                            ViewAction::RestoreBackup(bid) => {
                                match self.engine.restore_backup(&bid, false) {
                                    Ok(()) => {
                                        self.refresh_all();
                                        self.notify("Profile backup restored.", false);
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
                    if let Some(ViewAction::SaveSettings(next)) =
                        render_settings_view(ui, &mut self.settings_draft, &cur, &self.status)
                    {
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
                }
                ActiveTab::Pack => {
                    let Some(pack) = self.active_pack().cloned() else {
                        card_frame().show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(16.0);
                                ui.heading("Welcome to HaulPack");
                                let g_short = self.engine.paths.active_game.short_name();
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Manage {g_short} modpacks, drag-and-drop load orders, and share them with friends in one click."
                                    ))
                                    .color(TEXT_MUTED),
                                );
                                ui.add_space(12.0);
                                if !self.profiles.is_empty() {
                                    ui.horizontal_wrapped(|ui| {
                                        for p in &self.profiles.clone() {
                                            let lbl = format!(
                                                "Import \"{}\" ({} mods)",
                                                p.profile_name, p.mod_count
                                            );
                                            if ui.add(amber_button(&lbl)).clicked() {
                                                match self.engine.snapshot_profile(&p.id, None) {
                                                    Ok(created) => {
                                                        self.selected_pack_id = Some(created.id);
                                                        self.refresh_all();
                                                        self.notify(
                                                            format!("Imported \"{}\"", p.profile_name),
                                                            false,
                                                        );
                                                    }
                                                    Err(e) => self.notify(e, true),
                                                }
                                            }
                                        }
                                    });
                                }
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui.add(subtle_button("+ New Blank Modpack")).clicked() {
                                        let name = format!("Modpack {}", self.packs.len() + 1);
                                        let target = self.profiles.first().map(|p| p.id.clone());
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
                                    if ui.add(teal_button("Paste Load Order")).clicked() {
                                        self.paste_modal.open = true;
                                    }
                                });
                                ui.add_space(16.0);
                            });
                        });
                        return;
                    };

                    let target_profile_id = pack
                        .target_profile_id
                        .clone()
                        .or_else(|| self.profiles.first().map(|p| p.id.clone()))
                        .unwrap_or_default();

                    // Pack Header
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            let name_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.draft_name)
                                    .font(egui::TextStyle::Heading)
                                    .desired_width(420.0),
                            );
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

                            let enabled_cnt = pack.items.iter().filter(|i| i.enabled).count();
                            let disabled_cnt = pack.items.len() - enabled_cnt;
                            let conflict_cnt = self
                                .conflicts
                                .as_ref()
                                .map(|c| c.file_conflicts.len())
                                .unwrap_or(0);
                            let order_warn_cnt = self
                                .conflicts
                                .as_ref()
                                .map(|c| c.map_order_warnings.len() + c.dependency_hints.len())
                                .unwrap_or(0);
                            let missing_cnt = self
                                .conflicts
                                .as_ref()
                                .map(|c| c.missing_package_ids.len())
                                .unwrap_or(0);

                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{enabled_cnt} active"))
                                        .color(TEAL)
                                        .strong(),
                                );
                                ui.label(
                                    egui::RichText::new(format!("· {disabled_cnt} disabled"))
                                        .color(TEXT_MUTED),
                                );
                                if missing_cnt > 0 {
                                    ui.label(
                                        egui::RichText::new(format!("· {missing_cnt} missing"))
                                            .color(CRIMSON)
                                            .strong(),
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
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(lbl).color(AMBER).strong(),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        self.show_conflicts = true;
                                    }
                                }
                                if conflict_cnt > 0 {
                                    let lbl = format!(
                                        "{conflict_cnt} file {}",
                                        if conflict_cnt == 1 { "overlap" } else { "overlaps" }
                                    );
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(lbl).color(AMBER).strong(),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        self.show_conflicts = true;
                                    }
                                }
                            });
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let play_lbl =
                                format!("Play {}", self.engine.paths.active_game.short_name());
                            if ui.add(teal_button(&play_lbl)).clicked() {
                                if let Err(e) = self.engine.launch_ets2() {
                                    self.notify(e, true);
                                }
                            }
                            if ui
                                .add_enabled(
                                    !target_profile_id.is_empty(),
                                    amber_button("Apply to Profile"),
                                )
                                .clicked()
                            {
                                match self.engine.diff_profile(&target_profile_id, &pack) {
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

                            let game_short = self.engine.paths.active_game.short_name();
                            let fallback_prof_lbl = if self.profiles.is_empty() {
                                format!("No {game_short} profiles")
                            } else {
                                format!("Select {game_short} profile")
                            };
                            let selected_label = self
                                .profiles
                                .iter()
                                .find(|p| p.id == target_profile_id)
                                .map(|p| p.profile_name.as_str())
                                .unwrap_or(fallback_prof_lbl.as_str());
                            egui::ComboBox::from_id_salt("target_profile_combo")
                                .selected_text(format!("Profile: {selected_label}"))
                                .show_ui(ui, |ui| {
                                    for p in &self.profiles.clone() {
                                        if ui
                                            .selectable_label(
                                                p.id == target_profile_id,
                                                &p.profile_name,
                                            )
                                            .clicked()
                                        {
                                            let mut updated = pack.clone();
                                            updated.target_profile_id = Some(p.id.clone());
                                            self.save_pack_update(updated, false);
                                        }
                                    }
                                });
                        });
                    });

                    // Toolbar
                    ui.horizontal(|ui| {
                        if ui.add(subtle_button("+ Add Mods")).clicked() {
                            self.add_mods_modal.open = true;
                        }
                        if ui.add(subtle_button("Copy Load Order")).clicked() {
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
                                });
                            }
                        }
                        if ui.add(subtle_button("Paste / Import")).clicked() {
                            self.paste_modal.open = true;
                        }
                        if ui.add(subtle_button("Auto-Sort")).clicked() {
                            let sorted = self.engine.auto_sort(&pack.items);
                            let mut updated = pack.clone();
                            updated.items = sorted;
                            self.save_pack_update(updated, true);
                            self.notify(
                                "Auto-sorted load order (patches/UI top -> maps bottom)",
                                false,
                            );
                        }
                        if ui.add(subtle_button("Mod Folder")).clicked() {
                            if let Err(e) = self.engine.open_folder("mods") {
                                self.notify(e, true);
                            }
                        }
                        if !self.downloads.is_empty()
                            && ui
                                .add(teal_button(&format!(
                                    "Downloads ({})",
                                    self.downloads.len()
                                )))
                                .clicked()
                        {
                            self.spawn_downloads_scan(ctx);
                            self.show_downloads = true;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(self.can_redo(), subtle_button("Redo"))
                                .clicked()
                            {
                                self.perform_redo();
                            }
                            if ui
                                .add_enabled(self.can_undo(), subtle_button("Undo"))
                                .clicked()
                            {
                                self.perform_undo();
                            }
                            if !self.pack_filter.is_empty()
                                && icon_button(
                                    ui,
                                    Icon::Close,
                                    "Clear filter",
                                    TEXT_SECONDARY,
                                    TEXT_PRIMARY,
                                    true,
                                )
                                .clicked()
                            {
                                self.pack_filter.clear();
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut self.pack_filter)
                                    .hint_text("Filter pack...")
                                    .desired_width(150.0),
                            );
                        });
                    });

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

        let active_pack_name = self.active_pack().map(|p| p.name.clone());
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
                        self.textures.clear();
                        self.downloads.clear();
                        self.settings_draft.loaded = false;
                        self.apply_modal.open = false;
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
                    self.paste_verify_dismissed_input = self.paste_modal.input.clone();
                }
                ModalAction::ImportNewPack {
                    name,
                    items,
                    game_version,
                } => {
                    let target = self.profiles.first().map(|p| p.id.clone());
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
                        self.save_pack_update(pack, true);
                        self.notify(format!("Replaced active pack with {count} mods"), false);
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
                        self.save_pack_update(pack, true);
                        self.notify("Reordered matching mods", false);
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
        }

        // Automatically trigger background full SHA-256 verification for pasted Convoy share codes
        if self.paste_modal.open
            && self.paste_hash_task.is_none()
            && self.paste_verify_dismissed_input != self.paste_modal.input
        {
            if let Some(ref prev) = self.paste_modal.preview {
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
                        self.paste_modal.verifying_progress = Some((0, total));
                        self.paste_hash_task = Some(BackgroundHashTask {
                            rx,
                            progress,
                            total,
                            cancel,
                            export_pack: None,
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

        if let Some(ModalAction::FixSuggestedOrder) = render_conflict_modal(
            ctx,
            &mut self.show_conflicts,
            self.conflicts.as_ref(),
            &self.engine.mods_by_id,
        ) {
            if let Some(mut pack) = self.active_pack().cloned() {
                pack.items = self.engine.auto_sort(&pack.items);
                self.save_pack_update(pack, true);
                self.notify("Applied suggested ProMods / patch order", false);
            }
        }

        if let Some(ref inspect_id) = self.inspect_mod_id {
            if self.inspect_note_loaded_for.as_deref() != Some(inspect_id.as_str()) {
                self.inspect_note_draft = self
                    .active_pack()
                    .and_then(|p| p.items.iter().find(|i| &i.package_id == inspect_id))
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
                    .map(|p| p.items.iter().any(|i| i.package_id == id))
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
                        self.save_pack_update(pack, false);
                        self.notify("Saved mod note", false);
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
                    ui.painter().rect_filled(
                        screen,
                        0.0,
                        Color32::from_rgba_unmultiplied(11, 14, 20, 200),
                    );
                    ui.allocate_ui(screen.size(), |ui| {
                        ui.centered_and_justified(|ui| {
                            egui::Frame::NONE
                                .fill(BG_CARD)
                                .stroke(Stroke::new(2.0_f32, AMBER))
                                .corner_radius(CornerRadius::same(14))
                                .inner_margin(Margin::same(28))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new("Drop .scs or .zip files to install")
                                            .size(18.0)
                                            .color(AMBER)
                                            .strong(),
                                    );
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
                .filter(|p| {
                    p.extension()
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
                            .fill(BG_CARD)
                            .stroke(Stroke::new(1.0_f32, if is_err { CRIMSON } else { AMBER }))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_min_width(220.0);
                                ui.set_max_width(420.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(msg).size(12.5).color(if is_err {
                                            CRIMSON
                                        } else {
                                            TEXT_PRIMARY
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
