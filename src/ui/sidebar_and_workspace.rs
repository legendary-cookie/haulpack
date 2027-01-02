use std::collections::HashSet;
use std::sync::mpsc;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

use crate::ets2::engine::{check_for_updates, open_external_url};
use crate::ets2::game_config::apply_recommended_game_config_for_game;
use crate::types::{GameId, ModpackItem};
use crate::ui::app::{ActiveTab, HaulPackApp};
use crate::ui::get_mods_view::{render_get_mods_view, GetModsAction};
use crate::ui::icons::{icon_button, paint_icon, Icon};
use crate::ui::load_order::{render_load_order, LoadOrderAction};
use crate::ui::modals::ApplyModalState;
use crate::ui::theme::{
    card_frame, clickable_badge, emerald_button, icon_action_button, palette, pill_badge,
    primary_button, secondary_button, segmented_control, ActionVariant,
};
use crate::ui::views::{
    render_crash_log_view, render_library_view, render_profiles_view, render_settings_view,
    ViewAction,
};

impl HaulPackApp {
    pub(crate) fn render_sidebar_and_workspace(&mut self, ctx: &egui::Context) {
        let p = palette(ctx);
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
                        ui.label(p.display("ALL TS Mod Manager", 15.5, p.text_primary));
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
                    self.switch_active_game(ctx, selected_game, false);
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
                        if self.active_tab == ActiveTab::CrashLog && tab != ActiveTab::CrashLog {
                            self.crash_log_state.confirm_clear_logs = false;
                        }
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
                let dl_badge = if self.downloads.is_empty() {
                    None
                } else {
                    Some(self.downloads.len())
                };
                nav_btn(
                    ActiveTab::GetMods,
                    Icon::Download,
                    "Get Mods",
                    dl_badge,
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
                            self.paste_modal.last_parsed_input.clear();
                            self.tasks.paste_checked_input.clear();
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

                // Dismissible non-blocking update banner (uses cached dismissed version, zero per-frame disk I/O)
                let banner_update = self
                    .settings_draft
                    .update_result
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .filter(|res| {
                        res.update_available
                            && self.dismissed_update_version.as_deref()
                                != Some(res.latest_version.as_str())
                    })
                    .cloned();
                if let Some(upd) = banner_update {
                    egui::Frame::NONE
                        .fill(p.emerald_dim)
                        .stroke(Stroke::new(1.0_f32, p.emerald_border))
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(p.semibold(
                                    format!(
                                        "Update available: ALL TS Mod Manager v{} (installed: v{})",
                                        upd.latest_version, upd.current_version
                                    ),
                                    12.0,
                                    p.emerald,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(secondary_button(ctx, "Dismiss")).clicked() {
                                            let mut s = self.engine.store.get_settings();
                                            s.dismissed_update_version =
                                                Some(upd.latest_version.clone());
                                            match self.engine.store.save_settings(s) {
                                                Ok(_) => {
                                                    self.dismissed_update_version =
                                                        Some(upd.latest_version.clone());
                                                }
                                                Err(e) => self.notify(e, true),
                                            }
                                        }
                                        if ui
                                            .add(emerald_button(ctx, "Download Release"))
                                            .clicked()
                                        {
                                            if let Err(e) = open_external_url(&upd.release_url) {
                                                self.notify(e, true);
                                            }
                                        }
                                    },
                                );
                            });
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
                        let game_ver = self.status.ets2_version.as_deref();
                        if let Some(act) = render_library_view(
                            ui,
                            &mut self.library_state,
                            &self.engine.mods,
                            &self.textures,
                            active_pack_snap.is_some(),
                            &active_ids,
                            &self.library_compat_counts,
                            self.rescanning_library,
                            self.downloads.len(),
                            self.engine.paths.active_game.short_name(),
                            game_ver,
                        ) {
                            match act {
                                ViewAction::InstallLocalMods => {
                                    self.handle_install_local_mods(ctx);
                                }
                                ViewAction::InstallModFolder => {
                                    self.handle_install_mod_folder(ctx);
                                }
                                ViewAction::OpenDownloads => {
                                    self.spawn_downloads_scan(ctx);
                                    self.show_downloads = true;
                                }
                                ViewAction::RescanMods => {
                                    if !self.rescanning_library {
                                        self.spawn_library_rescan(ctx, true);
                                    }
                                }
                                ViewAction::OpenModsFolder => {
                                    if let Err(e) = self.engine.open_folder("mods") {
                                        self.notify(e, true);
                                    }
                                }
                                ViewAction::OpenTrashFolder => {
                                    if let Err(e) = self.engine.open_folder("trash") {
                                        self.notify(e, true);
                                    }
                                }
                                ViewAction::InspectMod(pkg_id) => {
                                    self.inspect_mod_id = Some(pkg_id);
                                }
                                ViewAction::RequestDeleteMod(pkg_id) => {
                                    self.open_delete_mod_modal(&pkg_id);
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
                    ActiveTab::GetMods => {
                        let local_installing = self.tasks.local_install_task.is_some();
                        if let Some(act) = render_get_mods_view(
                            ui,
                            &mut self.get_mods_state,
                            self.engine.paths.active_game,
                            &self.downloads,
                            self.scanning_downloads,
                            local_installing,
                        ) {
                            match act {
                                GetModsAction::OpenExternalUrl(url) => {
                                    if let Err(e) = open_external_url(&url) {
                                        self.notify(e, true);
                                    }
                                }
                                GetModsAction::DownloadDirectUrl {
                                    url,
                                    allow_overwrite,
                                } => {
                                    self.start_direct_url_download(ctx, url, allow_overwrite);
                                }
                                GetModsAction::CancelDirectDownload => {
                                    self.cancel_direct_url_download();
                                }
                                GetModsAction::InstallDownload(idx) => {
                                    if let Some(cand) = self.downloads.get(idx).cloned() {
                                        self.start_downloads_batch_install(ctx, vec![cand], true);
                                    }
                                }
                                GetModsAction::InstallAllDownloads => {
                                    let cands = self.downloads.clone();
                                    self.start_downloads_batch_install(ctx, cands, true);
                                }
                                GetModsAction::RescanDownloads => {
                                    self.spawn_downloads_scan(ctx);
                                }
                                GetModsAction::InstallLocalFiles => {
                                    self.handle_install_local_mods(ctx);
                                }
                                GetModsAction::InstallModFolder => {
                                    self.handle_install_mod_folder(ctx);
                                }
                                GetModsAction::OpenModsFolder => {
                                    if let Err(e) = self.engine.open_folder("mods") {
                                        self.notify(e, true);
                                    }
                                }
                                GetModsAction::OpenTrashFolder => {
                                    if let Err(e) = self.engine.open_folder("trash") {
                                        self.notify(e, true);
                                    }
                                }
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
                            self.status.ets2_running,
                        ) {
                            match act {
                                ViewAction::RefreshCrashLog => {
                                    self.status.ets2_running = self.engine.status().ets2_running;
                                    self.crash_log = self.engine.analyze_crash_log();
                                    self.notify("Refreshed game logs", false);
                                }
                                ViewAction::ClearCrashLogs(mode) => {
                                    match self.engine.clear_crash_logs(mode) {
                                        Ok(res) => {
                                            self.crash_log_state.confirm_clear_logs = false;
                                            self.sync_ui_from_engine(None, true);
                                            let msg = match (res.removed_crash, res.removed_log) {
                                                (true, true) => {
                                                    "Cleared game.crash.txt and game.log.txt"
                                                }
                                                (true, false) => "Cleared game.crash.txt",
                                                (false, true) => "Cleared game.log.txt",
                                                (false, false) => {
                                                    "No crash or game log files were present"
                                                }
                                            };
                                            self.notify(msg, false);
                                        }
                                        Err(e) => {
                                            self.crash_log_state.confirm_clear_logs = false;
                                            self.sync_ui_from_engine(None, true);
                                            self.notify(e, true);
                                        }
                                    }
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
                                } => {
                                    self.start_profile_clone(ctx, profile_id, new_name);
                                }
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
                            &self.engine.store.data_dir,
                            self.has_recorded_panic,
                        ) {
                            match act {
                                ViewAction::ToggleTheme(light) => {
                                    self.set_theme(ctx, light);
                                }
                                ViewAction::ToggleStartupUpdateCheck(enabled) => {
                                    let mut next = self.engine.store.get_settings();
                                    next.check_updates_on_startup = enabled;
                                    match self.engine.store.save_settings(next) {
                                        Ok(_) => self.notify(
                                            if enabled {
                                                "Automatic startup update checks enabled"
                                            } else {
                                                "Automatic startup update checks disabled"
                                            },
                                            false,
                                        ),
                                        Err(e) => self.notify(e, true),
                                    }
                                }
                                ViewAction::CopyDiagnostics => {
                                    let report = crate::diagnostics::build_diagnostics_report(
                                        &crate::diagnostics::DiagnosticsSnapshot {
                                            data_dir: &self.engine.store.data_dir,
                                            active_game: self.engine.paths.active_game,
                                            status: &self.status,
                                            compat_verified: self
                                                .library_compat_counts
                                                .all
                                                .compatible,
                                            compat_outdated: self
                                                .library_compat_counts
                                                .all
                                                .outdated,
                                            compat_universal: self
                                                .library_compat_counts
                                                .all
                                                .universal,
                                            compat_unknown: self.library_compat_counts.all.unknown,
                                            pack_count: self.packs.len(),
                                            backup_count: self.backups.len(),
                                            scan_warnings: &self.engine.scan_warnings,
                                            crash_log: &self.crash_log,
                                            sanitize_paths: true,
                                        },
                                    );
                                    match arboard::Clipboard::new() {
                                        Ok(mut cb) => match cb.set_text(report) {
                                            Ok(_) => self.notify(
                                                "Copied sanitized diagnostics report to clipboard",
                                                false,
                                            ),
                                            Err(e) => self.notify(
                                                format!("Clipboard write failed: {e}"),
                                                true,
                                            ),
                                        },
                                        Err(e) => self
                                            .notify(format!("Clipboard unavailable: {e}"), true),
                                    }
                                }
                                ViewAction::ExportDiagnostics => {
                                    let report = crate::diagnostics::build_diagnostics_report(
                                        &crate::diagnostics::DiagnosticsSnapshot {
                                            data_dir: &self.engine.store.data_dir,
                                            active_game: self.engine.paths.active_game,
                                            status: &self.status,
                                            compat_verified: self
                                                .library_compat_counts
                                                .all
                                                .compatible,
                                            compat_outdated: self
                                                .library_compat_counts
                                                .all
                                                .outdated,
                                            compat_universal: self
                                                .library_compat_counts
                                                .all
                                                .universal,
                                            compat_unknown: self.library_compat_counts.all.unknown,
                                            pack_count: self.packs.len(),
                                            backup_count: self.backups.len(),
                                            scan_warnings: &self.engine.scan_warnings,
                                            crash_log: &self.crash_log,
                                            sanitize_paths: true,
                                        },
                                    );
                                    if let Some(dest) = rfd::FileDialog::new()
                                        .set_file_name("all-ts-mod-manager-diagnostics.txt")
                                        .add_filter("Text Report", &["txt"])
                                        .save_file()
                                    {
                                        match std::fs::write(&dest, report.as_bytes()) {
                                            Ok(_) => self.notify(
                                                format!("Exported diagnostics to {}", dest.display()),
                                                false,
                                            ),
                                            Err(e) => self.notify(
                                                format!("Failed exporting diagnostics: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                }
                                ViewAction::OpenAppLogsFolder => {
                                    if let Err(e) = self.engine.open_folder("logs") {
                                        self.notify(e, true);
                                    }
                                }
                                ViewAction::SaveSettings(next) => {
                                    let next_paths =
                                        crate::ets2::discovery::discover_ets2_paths(&next);
                                    let mod_dir_changed = next_paths.local_mod_dir
                                        != self.engine.paths.local_mod_dir
                                        || next.active_game != self.engine.paths.active_game;
                                    if mod_dir_changed && self.tasks.has_active_mod_mutation() {
                                        self.notify(
                                            "Wait for or cancel the active mod download/install before changing mod directories.",
                                            true,
                                        );
                                    } else {
                                        match self.engine.save_settings(next) {
                                            Ok(_) => {
                                                if mod_dir_changed {
                                                    self.tasks.bump_settings();
                                                }
                                                self.downloads.clear();
                                                self.sync_ui_from_engine(Some(ctx), true);
                                                self.spawn_workshop_fetch(ctx);
                                                self.notify("Settings saved & rescanned", false);
                                            }
                                            Err(e) => self.notify(e, true),
                                        }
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
                                        self.startup_update_check_silent = false;
                                        let (tx, rx) = mpsc::channel();
                                        let ctx_wake = ctx.clone();
                                        self.tasks.update_check_rx = Some(rx);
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
                                        "Welcome to ALL TS Mod Manager",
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
                                            self.paste_modal.last_parsed_input.clear();
                                            self.tasks.paste_checked_input.clear();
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
                                self.start_share_hashing(ctx, pack.clone(), false);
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
                                self.paste_modal.last_parsed_input.clear();
                                self.tasks.paste_checked_input.clear();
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
                            self.status.ets2_version.as_deref(),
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
    }
}
