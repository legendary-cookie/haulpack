use std::collections::{HashMap, HashSet};

use eframe::egui::{self, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

use crate::ets2::engine::open_external_url;
use crate::types::{
    evaluate_mod_compatibility, format_compat_tooltip, ConflictReport, ModCompatStatus, ModInfo,
    ModSource, ModpackItem,
};
use crate::ui::icons::{icon_button, paint_icon, Icon};
use crate::ui::theme::{
    clickable_badge, danger_button, palette, pill_badge, quiet_badge, secondary_button,
    toggle_switch,
};

#[derive(Default)]
pub struct LoadOrderState {
    pub selected_ids: HashSet<String>,
    pub dragging_idx: Option<usize>,
    pub last_selected_idx: Option<usize>,
}

pub enum LoadOrderAction {
    UpdateItems(Vec<ModpackItem>),
    OpenConflicts,
    InspectMod(String),
    Notify(String, bool),
}

#[allow(clippy::too_many_arguments)]
pub fn render_load_order(
    ui: &mut egui::Ui,
    state: &mut LoadOrderState,
    items: &[ModpackItem],
    mods_by_id: &HashMap<String, ModInfo>,
    conflicts: Option<&ConflictReport>,
    textures: &HashMap<String, Option<egui::TextureHandle>>,
    filter_query: &str,
    game_short_name: &str,
    game_version: Option<&str>,
) -> Option<LoadOrderAction> {
    let p = palette(ui.ctx());
    let mut action: Option<LoadOrderAction> = None;
    let normalized_filter = filter_query.trim().to_lowercase();
    let is_filtered = !normalized_filter.is_empty();

    let missing_set: HashSet<&str> = conflicts
        .map(|c| c.missing_package_ids.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let incompatible_set: HashSet<&str> = conflicts
        .map(|c| {
            c.incompatible_package_ids
                .iter()
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    let mut conflict_set: HashSet<&str> = HashSet::new();
    if let Some(c) = conflicts {
        for fc in &c.file_conflicts {
            conflict_set.insert(fc.winner_package_id.as_str());
            for o in &fc.overridden_package_ids {
                conflict_set.insert(o.as_str());
            }
        }
    }

    // Compact Priority Strip
    egui::Frame::NONE
        .fill(p.surface_alt)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                pill_badge(
                    ui,
                    "TOP #01 = HIGHEST PRIORITY",
                    p.accent,
                    p.accent_dim,
                    p.accent_border,
                );
                ui.label(
                    RichText::new(format!(
                        "Loads last in {game_short_name} and wins file conflicts (matches in-game Mod Manager)"
                    ))
                    .size(11.5)
                    .color(p.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !items.is_empty() {
                        let all_selected = state.selected_ids.len() == items.len();
                        let label = if all_selected {
                            "Deselect all"
                        } else {
                            "Select all"
                        };
                        if ui.add(secondary_button(ui.ctx(), label)).clicked() {
                            if all_selected {
                                state.selected_ids.clear();
                            } else {
                                state.selected_ids =
                                    items.iter().map(|i| i.package_id.clone()).collect();
                            }
                        }
                    }
                });
            });
        });

    // Batch Action Bar
    if !state.selected_ids.is_empty() {
        egui::Frame::NONE
            .fill(p.selected)
            .stroke(Stroke::new(1.0_f32, p.accent_border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    pill_badge(
                        ui,
                        &format!("{} selected", state.selected_ids.len()),
                        p.accent,
                        p.accent_dim,
                        p.accent_border,
                    );
                    if ui.add(secondary_button(ui.ctx(), "Top")).clicked() {
                        let mut sel: Vec<_> = items
                            .iter()
                            .filter(|i| state.selected_ids.contains(&i.package_id))
                            .cloned()
                            .collect();
                        let rest: Vec<_> = items
                            .iter()
                            .filter(|i| !state.selected_ids.contains(&i.package_id))
                            .cloned()
                            .collect();
                        sel.extend(rest);
                        action = Some(LoadOrderAction::UpdateItems(sel));
                    }
                    if ui.add(secondary_button(ui.ctx(), "Up")).clicked() {
                        let mut next = items.to_vec();
                        for i in 1..next.len() {
                            if state.selected_ids.contains(&next[i].package_id)
                                && !state.selected_ids.contains(&next[i - 1].package_id)
                            {
                                next.swap(i - 1, i);
                            }
                        }
                        action = Some(LoadOrderAction::UpdateItems(next));
                    }
                    if ui.add(secondary_button(ui.ctx(), "Down")).clicked() {
                        let mut next = items.to_vec();
                        for i in (0..next.len().saturating_sub(1)).rev() {
                            if state.selected_ids.contains(&next[i].package_id)
                                && !state.selected_ids.contains(&next[i + 1].package_id)
                            {
                                next.swap(i, i + 1);
                            }
                        }
                        action = Some(LoadOrderAction::UpdateItems(next));
                    }
                    if ui.add(secondary_button(ui.ctx(), "Bottom")).clicked() {
                        let sel: Vec<_> = items
                            .iter()
                            .filter(|i| state.selected_ids.contains(&i.package_id))
                            .cloned()
                            .collect();
                        let mut rest: Vec<_> = items
                            .iter()
                            .filter(|i| !state.selected_ids.contains(&i.package_id))
                            .cloned()
                            .collect();
                        rest.extend(sel);
                        action = Some(LoadOrderAction::UpdateItems(rest));
                    }
                    ui.separator();
                    if ui.add(secondary_button(ui.ctx(), "Enable")).clicked() {
                        let next = items
                            .iter()
                            .map(|i| {
                                let mut c = i.clone();
                                if state.selected_ids.contains(&c.package_id) {
                                    c.enabled = true;
                                }
                                c
                            })
                            .collect();
                        action = Some(LoadOrderAction::UpdateItems(next));
                    }
                    if ui.add(secondary_button(ui.ctx(), "Disable")).clicked() {
                        let next = items
                            .iter()
                            .map(|i| {
                                let mut c = i.clone();
                                if state.selected_ids.contains(&c.package_id) {
                                    c.enabled = false;
                                }
                                c
                            })
                            .collect();
                        action = Some(LoadOrderAction::UpdateItems(next));
                    }
                    if ui.add(danger_button(ui.ctx(), "Remove")).clicked() {
                        let next = items
                            .iter()
                            .filter(|i| !state.selected_ids.contains(&i.package_id))
                            .cloned()
                            .collect();
                        state.selected_ids.clear();
                        action = Some(LoadOrderAction::UpdateItems(next));
                    }
                    if ui.add(secondary_button(ui.ctx(), "Clear")).clicked() {
                        state.selected_ids.clear();
                    }
                });
            });
    }

    if is_filtered {
        egui::Frame::NONE
            .fill(p.accent_dim)
            .stroke(Stroke::new(1.0_f32, p.accent_border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "Showing filtered mods with their true priority ranks. Clear search to drag-reorder.",
                    )
                    .size(11.5)
                    .color(p.accent),
                );
            });
    }

    if items.is_empty() {
        egui::Frame::NONE
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.border_subtle))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(36))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    paint_icon(ui.painter(), icon_rect, Icon::Layers, p.text_muted);
                    ui.add_space(6.0);
                    ui.label(p.semibold(
                        "This modpack has no mods yet",
                        15.0,
                        p.text_primary,
                    ));
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(
                            "Click Add Mods or Import Load Order above to start building your priority list.",
                        )
                        .size(12.5)
                        .color(p.text_muted),
                    );
                });
            });
        return action;
    }

    let mut drop_target: Option<(usize, bool)> = None;
    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    let pointer_released = ui.input(|i| i.pointer.any_released());
    let shift_held = ui.input(|i| i.modifiers.shift);

    // Alt+Up / Alt+Down keyboard reordering for selected item(s)
    if !is_filtered && !state.selected_ids.is_empty() && !ui.ctx().wants_keyboard_input() {
        if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowUp)) {
            let mut next = items.to_vec();
            let mut moved = false;
            for i in 1..next.len() {
                if state.selected_ids.contains(&next[i].package_id)
                    && !state.selected_ids.contains(&next[i - 1].package_id)
                {
                    next.swap(i - 1, i);
                    moved = true;
                }
            }
            if moved {
                action = Some(LoadOrderAction::UpdateItems(next));
            }
        } else if ui.input(|i| i.modifiers.alt && i.key_pressed(egui::Key::ArrowDown)) {
            let mut next = items.to_vec();
            let mut moved = false;
            for i in (0..next.len().saturating_sub(1)).rev() {
                if state.selected_ids.contains(&next[i].package_id)
                    && !state.selected_ids.contains(&next[i + 1].package_id)
                {
                    next.swap(i, i + 1);
                    moved = true;
                }
            }
            if moved {
                action = Some(LoadOrderAction::UpdateItems(next));
            }
        }
    }

    let scroll_rect = ui.available_rect_before_wrap();
    let mut scroll_delta_y = 0.0_f32;
    if state.dragging_idx.is_some() {
        if let Some(pos) = pointer_pos {
            let edge = 44.0_f32;
            if pos.y < scroll_rect.top() + edge && pos.y >= scroll_rect.top() - 20.0 {
                scroll_delta_y = 14.0;
                ui.ctx().request_repaint();
            } else if pos.y > scroll_rect.bottom() - edge && pos.y <= scroll_rect.bottom() + 20.0 {
                scroll_delta_y = -14.0;
                ui.ctx().request_repaint();
            }
        }
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if scroll_delta_y != 0.0 {
                ui.scroll_with_delta(Vec2::new(0.0, scroll_delta_y));
            }
            ui.spacing_mut().item_spacing.y = 6.0;
            let total = items.len();
            let top_zone = (total.div_ceil(4)).max(1);

            for (idx, item) in items.iter().enumerate() {
                let mod_info = mods_by_id.get(&item.package_id);
                if is_filtered {
                    let hay = format!(
                        "{} {} {}",
                        mod_info
                            .map(|m| m.display_name.as_str())
                            .unwrap_or(&item.display_name),
                        mod_info.map(|m| m.author.as_str()).unwrap_or(""),
                        item.package_id
                    )
                    .to_lowercase();
                    if !hay.contains(&normalized_filter) {
                        continue;
                    }
                }

                let is_selected = state.selected_ids.contains(&item.package_id);
                let is_missing = missing_set.contains(item.package_id.as_str());
                let is_incompatible = incompatible_set.contains(item.package_id.as_str());
                let has_conflict = conflict_set.contains(item.package_id.as_str());
                let is_dragging_this = state.dragging_idx == Some(idx);

                let row_bg = if is_dragging_this {
                    p.selected
                } else if is_selected {
                    p.elevated
                } else if item.enabled {
                    p.surface
                } else {
                    p.surface_alt
                };
                let row_border = if is_dragging_this || is_selected {
                    p.accent_border
                } else if is_missing {
                    p.crimson_border
                } else {
                    p.border_subtle
                };

                let mut title_ctx_resp: Option<egui::Response> = None;
                let frame_resp = ui
                    .push_id(&item.package_id, |ui| {
                        egui::Frame::NONE
                            .fill(row_bg)
                            .stroke(Stroke::new(1.0_f32, row_border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin {
                                left: 12,
                                right: 10,
                                top: 8,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    // Selection checkbox (supports Shift-click range select)
                                    let mut checked = is_selected;
                                    if ui.checkbox(&mut checked, "").changed() {
                                        if shift_held {
                                            if let Some(anchor) = state.last_selected_idx {
                                                let (lo, hi) = if anchor <= idx {
                                                    (anchor, idx)
                                                } else {
                                                    (idx, anchor)
                                                };
                                                for it in &items[lo..=hi.min(items.len() - 1)] {
                                                    if checked {
                                                        state
                                                            .selected_ids
                                                            .insert(it.package_id.clone());
                                                    } else {
                                                        state
                                                            .selected_ids
                                                            .remove(&it.package_id);
                                                    }
                                                }
                                            } else if checked {
                                                state.selected_ids.insert(item.package_id.clone());
                                            } else {
                                                state.selected_ids.remove(&item.package_id);
                                            }
                                        } else if checked {
                                            state.selected_ids.insert(item.package_id.clone());
                                        } else {
                                            state.selected_ids.remove(&item.package_id);
                                        }
                                        state.last_selected_idx = Some(idx);
                                    }

                                    // Vector Grip Drag Handle
                                    let (grip_rect, grip_resp) = ui.allocate_exact_size(
                                        Vec2::new(16.0, 26.0),
                                        if is_filtered {
                                            Sense::hover()
                                        } else {
                                            Sense::drag()
                                        },
                                    );
                                    paint_icon(
                                        ui.painter(),
                                        grip_rect,
                                        Icon::Grip,
                                        if is_filtered {
                                            p.text_disabled
                                        } else if grip_resp.hovered() {
                                            p.text_primary
                                        } else {
                                            p.text_muted
                                        },
                                    );
                                    if !is_filtered && grip_resp.drag_started() {
                                        state.dragging_idx = Some(idx);
                                    }

                                    // Fixed-width Monospace Priority Rank Badge
                                    let rank_str = format!("{:02}", idx + 1);
                                    let (rank_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(30.0, 24.0),
                                        Sense::hover(),
                                    );
                                    let in_top = idx < top_zone && item.enabled;
                                    let (r_fg, r_bg, r_bd) = if is_missing {
                                        (p.crimson, p.crimson_dim, p.crimson_border)
                                    } else if in_top {
                                        (p.accent, p.accent_dim, p.accent_border)
                                    } else {
                                        (p.text_muted, p.inset, p.border_subtle)
                                    };
                                    ui.painter().rect_filled(rank_rect, 6.0, r_bg);
                                    ui.painter().rect_stroke(
                                        rank_rect,
                                        6.0,
                                        Stroke::new(1.0_f32, r_bd),
                                        egui::StrokeKind::Inside,
                                    );
                                    let galley = ui.painter().layout_no_wrap(
                                        rank_str,
                                        egui::FontId::new(11.5, p.mono_bold_family()),
                                        r_fg,
                                    );
                                    ui.painter().galley(
                                        rank_rect.center() - galley.size() * 0.5,
                                        galley,
                                        r_fg,
                                    );

                                    // Framed Mod Thumbnail
                                    render_mod_thumb(ui, textures.get(&item.package_id), 42.0);
                                    ui.add_space(2.0);

                                    // Title + Quiet Metadata
                                    ui.vertical(|ui| {
                                        ui.set_max_width(
                                            (ui.available_width() - 220.0).max(160.0),
                                        );
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.horizontal_wrapped(|ui| {
                                            let title = mod_info
                                                .map(|m| m.display_name.as_str())
                                                .unwrap_or(&item.display_name);
                                            let title_color = if item.enabled {
                                                p.text_primary
                                            } else {
                                                p.text_muted
                                            };
                                            let title_resp = ui.add(
                                                egui::Label::new(p.semibold(
                                                    title,
                                                    13.5,
                                                    title_color,
                                                ))
                                                .sense(Sense::click()),
                                            );
                                            if title_resp.clicked() && mod_info.is_some() {
                                                action = Some(LoadOrderAction::InspectMod(
                                                    item.package_id.clone(),
                                                ));
                                            }
                                            title_ctx_resp = Some(title_resp);

                                            if is_missing {
                                                pill_badge(
                                                    ui,
                                                    "Missing",
                                                    p.crimson,
                                                    p.crimson_dim,
                                                    p.crimson_border,
                                                );
                                            }
                                            if let Some(m) = mod_info {
                                                let compat_status = evaluate_mod_compatibility(
                                                    &m.compatible_versions,
                                                    game_version,
                                                );
                                                let tip = format_compat_tooltip(
                                                    &m.compatible_versions,
                                                    game_version,
                                                    game_short_name,
                                                );
                                                match compat_status {
                                                    ModCompatStatus::Outdated => {
                                                        pill_badge(
                                                            ui,
                                                            "Outdated",
                                                            p.accent,
                                                            p.accent_dim,
                                                            p.accent_border,
                                                        )
                                                        .on_hover_text(tip);
                                                    }
                                                    ModCompatStatus::Compatible => {
                                                        pill_badge(
                                                            ui,
                                                            "Compatible",
                                                            p.emerald,
                                                            p.emerald_dim,
                                                            p.emerald_border,
                                                        )
                                                        .on_hover_text(tip);
                                                    }
                                                    ModCompatStatus::GameVersionUnknown => {
                                                        quiet_badge(ui, "Ver ?")
                                                            .on_hover_text(tip);
                                                    }
                                                    ModCompatStatus::Universal => {
                                                        quiet_badge(ui, "Any Ver")
                                                            .on_hover_text(tip);
                                                    }
                                                }
                                            } else if is_incompatible {
                                                pill_badge(
                                                    ui,
                                                    "Outdated",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                )
                                                .on_hover_text(format!(
                                                    "Mod version does not match {game_short_name}"
                                                ));
                                            }
                                            if mod_info
                                                .map(|m| m.has_pending_workshop_update())
                                                .unwrap_or(false)
                                            {
                                                pill_badge(
                                                    ui,
                                                    "Update",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                );
                                            }
                                            if has_conflict
                                                && clickable_badge(
                                                    ui,
                                                    "Conflict",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                )
                                                .on_hover_text("Inspect overlapping game files")
                                                .clicked()
                                            {
                                                action = Some(LoadOrderAction::OpenConflicts);
                                            }
                                        });

                                        let is_ws = mod_info
                                            .map(|m| m.source == ModSource::Workshop)
                                            .or_else(|| {
                                                item.source
                                                    .as_ref()
                                                    .map(|s| *s == ModSource::Workshop)
                                            })
                                            .unwrap_or_else(|| {
                                                item.package_id.starts_with("mod_workshop_package.")
                                            });
                                        let src_lbl = if is_ws { "Workshop" } else { "Local" };
                                        let sub = if let Some(m) = mod_info {
                                            let ver_trimmed =
                                                m.version.trim().trim_start_matches(['v', 'V']);
                                            let ver = if ver_trimmed.is_empty() {
                                                String::new()
                                            } else {
                                                format!(" · v{ver_trimmed}")
                                            };
                                            let cats = if m.categories.is_empty() {
                                                String::new()
                                            } else {
                                                format!(" · {}", m.categories.join(", "))
                                            };
                                            format!("by {} · {}{}{}", m.author, src_lbl, ver, cats)
                                        } else {
                                            format!("{} · {}", src_lbl, item.package_id)
                                        };
                                        ui.label(
                                            RichText::new(sub).size(11.5).color(p.text_muted),
                                        );
                                        if let Some(ref note) = item.note {
                                            let trimmed = note.trim();
                                            if !trimmed.is_empty() {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!("Note: {trimmed}"))
                                                            .size(11.0)
                                                            .color(p.accent),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                        }
                                    });

                                    // Right-aligned controls
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if toggle_switch(
                                                ui,
                                                egui::Id::new(("mod_toggle", &item.package_id)),
                                                item.enabled,
                                            )
                                            .on_hover_text(if item.enabled {
                                                "Disable mod (keeps slot)"
                                            } else {
                                                "Enable mod"
                                            })
                                            .clicked()
                                            {
                                                let next = items
                                                    .iter()
                                                    .map(|i| {
                                                        let mut c = i.clone();
                                                        if c.package_id == item.package_id {
                                                            c.enabled = !c.enabled;
                                                        }
                                                        c
                                                    })
                                                    .collect();
                                                action = Some(LoadOrderAction::UpdateItems(next));
                                            }

                                            if icon_button(
                                                ui,
                                                Icon::Trash,
                                                "Remove from modpack",
                                                p.text_muted,
                                                p.crimson,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                let next = items
                                                    .iter()
                                                    .filter(|i| i.package_id != item.package_id)
                                                    .cloned()
                                                    .collect();
                                                state.selected_ids.remove(&item.package_id);
                                                action = Some(LoadOrderAction::UpdateItems(next));
                                            }

                                            let ws_url = mod_info
                                                .and_then(|m| m.workshop_url.clone())
                                                .or_else(|| {
                                                    item.workshop_id
                                                        .as_deref()
                                                        .and_then(|id| id.parse::<u64>().ok())
                                                        .or_else(|| {
                                                            item.package_id
                                                                .strip_prefix(
                                                                    "mod_workshop_package.",
                                                                )
                                                                .and_then(|hex| {
                                                                    u64::from_str_radix(hex, 16)
                                                                        .ok()
                                                                })
                                                        })
                                                        .map(|id| {
                                                            format!(
                                                                "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
                                                            )
                                                        })
                                                });
                                            if let Some(ref url) = ws_url {
                                                if icon_button(
                                                    ui,
                                                    Icon::ExternalLink,
                                                    "Open on Steam Workshop",
                                                    p.text_muted,
                                                    p.text_primary,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    if let Err(e) = open_external_url(url) {
                                                        action =
                                                            Some(LoadOrderAction::Notify(e, true));
                                                    }
                                                }
                                            }

                                            if icon_button(
                                                ui,
                                                Icon::ChevronDown,
                                                "Move Down",
                                                p.text_secondary,
                                                p.text_primary,
                                                !is_filtered && idx + 1 < total,
                                            )
                                            .clicked()
                                            {
                                                let mut next = items.to_vec();
                                                next.swap(idx, idx + 1);
                                                action = Some(LoadOrderAction::UpdateItems(next));
                                            }

                                            if icon_button(
                                                ui,
                                                Icon::ChevronUp,
                                                "Move Up",
                                                p.text_secondary,
                                                p.text_primary,
                                                !is_filtered && idx > 0,
                                            )
                                            .clicked()
                                            {
                                                let mut next = items.to_vec();
                                                next.swap(idx, idx - 1);
                                                action = Some(LoadOrderAction::UpdateItems(next));
                                            }
                                        },
                                    );
                                });
                            })
                    })
                    .inner;

                // Subtle hover border lift + left priority rail
                let r = frame_resp.response.rect;
                if let Some(pos) = pointer_pos {
                    if r.contains(pos) && !is_selected && !is_dragging_this {
                        ui.painter().rect_stroke(
                            r,
                            10.0,
                            Stroke::new(1.0_f32, p.border_strong),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                let spine_color = if is_missing {
                    p.crimson
                } else if !item.enabled {
                    p.border_subtle
                } else if idx < top_zone {
                    p.accent
                } else {
                    p.border_strong
                };
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(r.left() + 1.5, r.top() + 8.0),
                        Vec2::new(3.0, (r.height() - 16.0).max(4.0)),
                    ),
                    1.5,
                    spine_color,
                );

                // Context menu attached only to the title label so clicks never steal toggle/move events
                if let Some(ctx_resp) = title_ctx_resp {
                    ctx_resp.context_menu(|ui| {
                        if !is_filtered && ui.button("Move to Top").clicked() {
                            let mut next = items.to_vec();
                            let moved = next.remove(idx);
                            next.insert(0, moved);
                            action = Some(LoadOrderAction::UpdateItems(next));
                            ui.close_menu();
                        }
                        if !is_filtered && ui.button("Move to Bottom").clicked() {
                            let mut next = items.to_vec();
                            let moved = next.remove(idx);
                            next.push(moved);
                            action = Some(LoadOrderAction::UpdateItems(next));
                            ui.close_menu();
                        }
                        let toggle_lbl = if item.enabled { "Disable" } else { "Enable" };
                        if ui.button(toggle_lbl).clicked() {
                            let next = items
                                .iter()
                                .map(|i| {
                                    let mut c = i.clone();
                                    if c.package_id == item.package_id {
                                        c.enabled = !c.enabled;
                                    }
                                    c
                                })
                                .collect();
                            action = Some(LoadOrderAction::UpdateItems(next));
                            ui.close_menu();
                        }
                        if ui.button("Remove from Modpack").clicked() {
                            let next = items
                                .iter()
                                .filter(|i| i.package_id != item.package_id)
                                .cloned()
                                .collect();
                            state.selected_ids.remove(&item.package_id);
                            action = Some(LoadOrderAction::UpdateItems(next));
                            ui.close_menu();
                        }
                    });
                }

                if state.dragging_idx.is_some() && !is_filtered {
                    if let Some(pos) = pointer_pos {
                        if r.contains(pos) {
                            let insert_after = pos.y >= r.center().y;
                            drop_target = Some((idx, insert_after));
                            let y = if insert_after {
                                r.bottom() + 2.0
                            } else {
                                r.top() - 2.0
                            };
                            ui.painter().line_segment(
                                [
                                    egui::pos2(r.left() + 8.0, y),
                                    egui::pos2(r.right() - 8.0, y),
                                ],
                                Stroke::new(2.5_f32, p.accent),
                            );
                            ui.painter()
                                .circle_filled(egui::pos2(r.left() + 8.0, y), 3.5, p.accent);
                        }
                    }
                }
            }
        });

    if let Some(drag_idx) = state.dragging_idx {
        if let (Some(pos), Some(drag_item)) = (pointer_pos, items.get(drag_idx)) {
            let name = mods_by_id
                .get(&drag_item.package_id)
                .map(|m| m.display_name.as_str())
                .unwrap_or(&drag_item.display_name);
            egui::Area::new(egui::Id::new("drag_preview_pill"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pos + Vec2::new(14.0, 14.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::NONE
                        .fill(p.selected)
                        .stroke(Stroke::new(1.0_f32, p.accent))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(p.mono_bold(
                                    format!("#{:02}", drag_idx + 1),
                                    11.5,
                                    p.accent,
                                ));
                                ui.label(p.semibold(name, 12.0, p.text_primary));
                            });
                        });
                });
        }
    }

    if pointer_released {
        if let (Some(from), Some((target_idx, insert_after))) = (state.dragging_idx, drop_target) {
            let raw_insert = if insert_after {
                target_idx + 1
            } else {
                target_idx
            };
            let adjusted = if from < raw_insert {
                raw_insert.saturating_sub(1)
            } else {
                raw_insert
            };
            let to = adjusted.min(items.len().saturating_sub(1));
            if from != to && from < items.len() {
                let mut next = items.to_vec();
                let moved = next.remove(from);
                next.insert(to, moved);
                action = Some(LoadOrderAction::UpdateItems(next));
            }
        }
        state.dragging_idx = None;
    }

    action
}

pub fn render_mod_thumb(
    ui: &mut egui::Ui,
    tex_opt: Option<&Option<egui::TextureHandle>>,
    size: f32,
) {
    let p = palette(ui.ctx());
    if let Some(Some(tex)) = tex_opt {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter().rect_filled(rect, 7.0, p.inset);
        egui::Image::new((tex.id(), Vec2::splat(size)))
            .corner_radius(CornerRadius::same(7))
            .paint_at(ui, rect);
        ui.painter().rect_stroke(
            rect,
            7.0,
            Stroke::new(1.0_f32, p.border_subtle),
            egui::StrokeKind::Inside,
        );
    } else {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter().rect_filled(rect, 7.0, p.inset);
        ui.painter().rect_stroke(
            rect,
            7.0,
            Stroke::new(1.0_f32, p.border),
            egui::StrokeKind::Inside,
        );
        paint_icon(
            ui.painter(),
            rect.shrink(size * 0.2),
            Icon::BoxCube,
            p.text_muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(id: &str, name: &str, enabled: bool) -> ModpackItem {
        ModpackItem {
            package_id: id.into(),
            display_name: name.into(),
            enabled,
            source: Some(ModSource::Local),
            workshop_id: None,
            version: None,
            note: None,
        }
    }

    fn run_click(
        ctx: &egui::Context,
        state: &mut LoadOrderState,
        items: &[ModpackItem],
        click_pos: Option<egui::Pos2>,
    ) -> (Option<LoadOrderAction>, egui::Rect) {
        let mut out_action = None;
        let mut panel_rect = egui::Rect::NOTHING;
        let mut events = Vec::new();
        if let Some(pos) = click_pos {
            events.push(egui::Event::PointerMoved(pos));
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1000.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel_rect = ui.max_rect();
                out_action = render_load_order(
                    ui,
                    state,
                    items,
                    &HashMap::new(),
                    None,
                    &HashMap::new(),
                    "",
                    "ETS2",
                    None,
                );
            });
        });
        (out_action, panel_rect)
    }

    #[test]
    fn individual_toggle_switch_and_move_down_arrow_respond_to_clicks() {
        let ctx = egui::Context::default();
        let mut state = LoadOrderState::default();
        let items = vec![
            mk_item("mod_a", "Mod A", true),
            mk_item("mod_b", "Mod B", true),
        ];

        // Warm-up layout pass
        let _ = run_click(&ctx, &mut state, &items, None);

        // Locate row 0's toggle switch (rightmost widget in row 0) by scanning across the top row
        let mut toggled = None;
        let mut moved_down = None;
        for y in (55..115).step_by(6) {
            for x in (780..985).step_by(8) {
                let (act, _) = run_click(
                    &ctx,
                    &mut state,
                    &items,
                    Some(egui::pos2(x as f32, y as f32)),
                );
                if let Some(LoadOrderAction::UpdateItems(next)) = act {
                    if next.len() == 2 && !next[0].enabled && next[0].package_id == "mod_a" {
                        toggled = Some(next);
                    } else if next.len() == 2 && next[0].package_id == "mod_b" {
                        moved_down = Some(next);
                    }
                }
            }
        }

        assert!(
            toggled.is_some(),
            "Clicking row 0 toggle switch must disable Mod A"
        );
        assert!(
            moved_down.is_some(),
            "Clicking row 0 Move Down arrow must swap Mod A below Mod B"
        );
    }
}
