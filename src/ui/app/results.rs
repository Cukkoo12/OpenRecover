//! The results list, the thumbnails, the preview drawer and the bottom bar.

use super::*;

impl OpenRecoverApp {
    pub(super) fn render_folder_node(&mut self, ui: &mut egui::Ui, node: &FolderNode) {
        let mut indices = Vec::new();
        node.collect_all_indices(&mut indices);
        let checked_count = indices
            .iter()
            .filter(|&&i| self.selected.get(i).copied().unwrap_or(false))
            .count();
        let mut all_checked = !indices.is_empty() && checked_count == indices.len();

        let is_active = self.active_folder_filter.as_deref() == Some(node.path.as_str());
        let name_color = if is_active { ACCENT } else { TEXT_PRI };
        let display_name = if node.path.is_empty() {
            self.lang.root_folder_name()
        } else {
            node.name.as_str()
        };

        if node.children.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(14.0);
                if ui.checkbox(&mut all_checked, "").changed() {
                    for i in indices {
                        if let Some(slot) = self.selected.get_mut(i) {
                            *slot = all_checked;
                        }
                    }
                    self.recompute_selection_stats();
                }
                if ui
                    .selectable_label(
                        is_active,
                        RichText::new(format!("{}  {}", display_name, node.total_files))
                            .size(12.0)
                            .color(name_color),
                    )
                    .clicked()
                {
                    self.active_folder_filter = Some(node.path.clone());
                    self.filters_dirty = true;
                }
            });
        } else {
            let id = ui.make_persistent_id(format!("fld_{}", node.path));
            let state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                id,
                node.path.is_empty(),
            );
            state
                .show_header(ui, |ui| {
                    if ui.checkbox(&mut all_checked, "").changed() {
                        for i in indices {
                            if let Some(slot) = self.selected.get_mut(i) {
                                *slot = all_checked;
                            }
                        }
                        self.recompute_selection_stats();
                    }
                    if ui
                        .selectable_label(
                            is_active,
                            RichText::new(format!("{}  {}", display_name, node.total_files))
                                .size(12.0)
                                .color(name_color),
                        )
                        .clicked()
                    {
                        self.active_folder_filter = Some(node.path.clone());
                        self.filters_dirty = true;
                    }
                })
                .body(|ui| {
                    for child in node.children.values() {
                        self.render_folder_node(ui, child);
                    }
                });
        }
    }

    pub(super) fn render_results_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.entries.is_empty() {
            // A shadow copy lists what changed since it was taken; a deep scan
            // of the snapshot would find nothing a scan of the drive doesn't.
            let from_shadow = self
                .selected_device_idx
                .and_then(|i| self.devices.get(i))
                .is_some_and(|d| shadow::origin_root(d).is_some());
            let (title, hint) = if from_shadow {
                (
                    self.lang.empty_shadow_title(),
                    self.lang.empty_shadow_hint(),
                )
            } else {
                (self.lang.empty_title(), self.lang.empty_hint())
            };
            let trims = !from_shadow && self.selected_source_trims();
            let avail = ui.available_size();
            ui.add_space((avail.y * 0.08).max(20.0));
            ui.vertical_centered(|ui| {
                let card_w = 500.0f32.min(avail.x - 24.0).max(300.0);
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(14.0)
                    .inner_margin(egui::Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_width(card_w);
                        if let Some(ref err) = self.scan_error {
                            ui.colored_label(RED, RichText::new(err).size(13.5).strong());
                            ui.add_space(10.0);
                        } else {
                            ui.label(RichText::new(title).size(18.0).strong().color(TEXT_PRI));
                            // The reasons and next steps below say the rest.
                            if from_shadow {
                                ui.add_space(6.0);
                                ui.label(RichText::new(hint).size(12.5).color(TEXT_SEC));
                            }
                        }
                        for w in &self.scan_warnings {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(self.lang.localize_warning(w))
                                    .size(11.5)
                                    .color(AMBER),
                            );
                        }
                        if self.scan_error.is_none() && !from_shadow {
                            let quick = self.scan_mode == ScanMode::QuickTree;
                            let lang = self.lang;
                            let section = |ui: &mut egui::Ui, title: &str, lines: &[&str]| {
                                ui.add_space(12.0);
                                ui.label(RichText::new(title).size(12.5).strong().color(TEXT_PRI));
                                for line in lines {
                                    ui.label(
                                        RichText::new(format!("• {line}"))
                                            .size(12.0)
                                            .color(TEXT_SEC),
                                    );
                                }
                            };
                            let mut reasons = Vec::new();
                            if trims {
                                reasons.push(lang.empty_reason_trim());
                            }
                            reasons.push(lang.empty_reason_reused());
                            if quick {
                                reasons.push(lang.empty_reason_records());
                            }
                            section(ui, lang.empty_why(), &reasons);
                            let mut steps = Vec::new();
                            if quick {
                                steps.push(lang.empty_next_deep());
                            }
                            if quick {
                                steps.push(lang.empty_next_old_records());
                            }
                            steps.push(lang.empty_next_shadow());
                            steps.push(lang.empty_next_image());
                            section(ui, lang.empty_next(), &steps);
                        }
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            if subtle_button(ui, self.lang.btn_back_sources()).clicked() {
                                self.show_home = true;
                            }
                            if self.scan_mode == ScanMode::QuickTree
                                && !from_shadow
                                && primary_cta_button(
                                    ui,
                                    true,
                                    self.lang.mode_carve(),
                                    ACCENT,
                                    Vec2::new(140.0, 34.0),
                                )
                                .clicked()
                            {
                                self.scan_mode = ScanMode::DeepCarve;
                                self.start_scan(ctx);
                            }
                        });
                    });
            });
            return;
        }

        // Top Filter Toolbar — Row 1: Search & Action Controls
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .desired_width(235.0)
                    .margin(egui::Margin::symmetric(10, 6))
                    .hint_text(self.lang.search_hint()),
            );
            if resp.changed() {
                self.filters_dirty = true;
            }
            if !self.search_query.is_empty() && subtle_button(ui, "×").clicked() {
                self.search_query.clear();
                self.filters_dirty = true;
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if subtle_button(ui, self.lang.btn_save_scan()).clicked() {
                    self.save_scan_dialog();
                }
                if subtle_button(ui, self.lang.btn_clear_sel()).clicked() {
                    self.selected.fill(false);
                    self.recompute_selection_stats();
                }
                if subtle_button(ui, self.lang.btn_select_visible()).clicked() {
                    for &idx in &self.filtered_indices {
                        if let Some(slot) = self.selected.get_mut(idx) {
                            *slot = true;
                        }
                    }
                    self.recompute_selection_stats();
                }
                if pill_button(ui, self.hide_trimmed, self.lang.hide_trimmed()).clicked() {
                    self.hide_trimmed = !self.hide_trimmed;
                    self.filters_dirty = true;
                }
                if pill_button(ui, self.show_folder_tree, self.lang.btn_folders()).clicked() {
                    self.show_folder_tree = !self.show_folder_tree;
                }
                if pill_button(ui, self.grid_view, self.lang.btn_thumbnails()).clicked() {
                    self.grid_view = !self.grid_view;
                }
            });
        });

        ui.add_space(6.0);

        // Row 2: Category Pills + Live Counter
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for cat in [
                FileCategory::All,
                FileCategory::Images,
                FileCategory::Documents,
                FileCategory::VideosAudio,
                FileCategory::Archives,
                FileCategory::CodeConfig,
                FileCategory::Other,
            ] {
                if pill_button(ui, self.category_filter == cat, self.lang.category(cat)).clicked() {
                    self.category_filter = cat;
                    self.filters_dirty = true;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let unit = self.lang.secs_unit();
                let count_txt = if let Some(secs) = self.scan_elapsed {
                    format!(
                        "{} / {} ({:.2} {})",
                        self.filtered_indices.len(),
                        self.entries.len(),
                        secs,
                        unit
                    )
                } else {
                    format!("{} / {}", self.filtered_indices.len(), self.entries.len())
                };
                ui.label(RichText::new(count_txt).size(11.5).color(TEXT_MUTED));
            });
        });

        let has_active_folder = self
            .active_folder_filter
            .as_ref()
            .is_some_and(|fp| !fp.is_empty());
        if has_active_folder || !self.scan_warnings.is_empty() || self.home_notice.is_some() {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(note) = &self.home_notice {
                    ui.label(RichText::new(note).size(11.5).color(EMERALD));
                }
                if let Some(ref fp) = self.active_folder_filter {
                    if !fp.is_empty() {
                        pill_badge(ui, fp, ACCENT, ACCENT_SOFT, BORDER_SUBTLE);
                        if ui.small_button("×").clicked() {
                            self.active_folder_filter = None;
                            self.filters_dirty = true;
                        }
                    }
                }
                for w in &self.scan_warnings {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(self.lang.localize_warning(w))
                            .size(11.5)
                            .color(AMBER),
                    );
                }
            });
        }

        ui.add_space(8.0);

        // Main Split Area: Folder Tree (optional) + Virtualized File Table Card
        let avail_h = ui.available_height().max(180.0);
        ui.horizontal_top(|ui| {
            if self.show_folder_tree {
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(195.0);
                            ui.set_height((avail_h - 22.0).max(140.0));
                            ui.label(
                                RichText::new(self.lang.folders_title())
                                    .strong()
                                    .size(12.5)
                                    .color(TEXT_PRI),
                            );
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);
                            egui::ScrollArea::both()
                                .id_salt("tree_scroll")
                                .show(ui, |ui| {
                                    let root_clone = self.folder_tree.clone();
                                    self.render_folder_node(ui, &root_clone);
                                });
                        });
                    });

                ui.add_space(8.0);
            }

            // Virtualized File Table Card
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    // Rows fade back in after a search / category / folder filter change.
                    let refilter = time_progress(ctx, self.filters_changed_at, 0.22);
                    if refilter < 1.0 {
                        ui.multiply_opacity(0.35 + 0.65 * refilter);
                    }
                    ui.vertical(|ui| {
                        // Selectable labels swallow clicks on the file name / size text,
                        // so a row only opened when clicking its empty space.
                        ui.style_mut().interaction.selectable_labels = false;
                        ui.set_width((ui.available_width() - 16.0).max(200.0));
                        ui.set_height((avail_h - 18.0).max(140.0));
                        if self.grid_view {
                            self.render_thumb_grid(ui, ctx);
                            return;
                        }

                        let mut clicked_row: Option<usize> = None;
                        let mut toggled_selection = false;
                        let mut sort_clicked: Option<SortKey> = None;
                        let headers: [(SortKey, &str); 6] = [
                            (SortKey::Name, self.lang.col_name()),
                            (SortKey::Size, self.lang.col_size()),
                            (SortKey::Date, self.lang.col_modified()),
                            (SortKey::Health, self.lang.col_health()),
                            (SortKey::Source, self.lang.col_source()),
                            (SortKey::Path, self.lang.col_path()),
                        ];

                        TableBuilder::new(ui)
                            .striped(true)
                            .resizable(true)
                            .sense(egui::Sense::click())
                            .column(Column::exact(26.0))
                            .column(Column::initial(145.0).at_least(85.0))
                            .column(Column::exact(68.0))
                            .column(Column::exact(112.0))
                            .column(Column::exact(112.0))
                            .column(Column::exact(96.0))
                            .column(Column::remainder().at_least(80.0))
                            .header(28.0, |mut header| {
                                header.col(|ui| {
                                    ui.label("");
                                });
                                for (key, label) in headers {
                                    header.col(|ui| {
                                        // Click to sort, click again to flip the direction.
                                        let arrow = match self.sort {
                                            Some((k, desc)) if k == key => {
                                                if desc {
                                                    " ▼"
                                                } else {
                                                    " ▲"
                                                }
                                            }
                                            _ => "",
                                        };
                                        let resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{}{}", label, arrow))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(if arrow.is_empty() {
                                                        TEXT_SEC
                                                    } else {
                                                        ACCENT
                                                    }),
                                            )
                                            .selectable(false)
                                            .sense(egui::Sense::click()),
                                        );
                                        if resp.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if resp.clicked() {
                                            sort_clicked = Some(key);
                                        }
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(26.0, self.filtered_indices.len(), |mut row| {
                                    let row_i = row.index();
                                    let entry_idx = self.filtered_indices[row_i];
                                    let e = &self.entries[entry_idx];
                                    let is_focused = self.focused_entry_idx == Some(entry_idx);
                                    row.set_selected(is_focused);

                                    row.col(|ui| {
                                        let mut chk =
                                            self.selected.get(entry_idx).copied().unwrap_or(false);
                                        if ui.checkbox(&mut chk, "").changed() {
                                            if let Some(slot) = self.selected.get_mut(entry_idx) {
                                                *slot = chk;
                                            }
                                            toggled_selection = true;
                                        }
                                    });
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(e.name()).size(12.5).color(TEXT_PRI),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(format_bytes(e.size))
                                                .size(12.0)
                                                .color(TEXT_SEC),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(format_date(
                                                e.modified_unix,
                                                self.utc_offset,
                                            ))
                                            .size(11.5)
                                            .color(TEXT_SEC),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.colored_label(
                                            health_color(e.health),
                                            RichText::new(format!(
                                                "● {}",
                                                self.lang.health(e.health)
                                            ))
                                            .size(11.5),
                                        );
                                    });
                                    row.col(|ui| {
                                        let src_txt =
                                            self.lang.localize_source_desc(&e.source.to_string());
                                        ui.label(
                                            RichText::new(&src_txt).size(11.5).color(TEXT_SEC),
                                        );
                                    });
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(e.folder_path())
                                                .size(11.5)
                                                .color(TEXT_MUTED),
                                        );
                                    });

                                    if row.response().clicked() {
                                        clicked_row = Some(entry_idx);
                                    }
                                });
                            });

                        if toggled_selection {
                            self.recompute_selection_stats();
                        }
                        if let Some(idx) = clicked_row {
                            self.load_preview(ctx, idx);
                        }
                        if let Some(key) = sort_clicked {
                            self.sort = match self.sort {
                                Some((k, desc)) if k == key => Some((key, !desc)),
                                // Newest / largest first is what people look for.
                                _ => Some((key, matches!(key, SortKey::Date | SortKey::Size))),
                            };
                            self.filters_dirty = true;
                        }
                    });
                });
        });
    }

    /// The filtered results as a grid of cards: a thumbnail for photos, the
    /// extension for everything else. Only visible cards are laid out.
    pub(super) fn render_thumb_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        const CELL_W: f32 = 148.0;
        const CELL_H: f32 = 184.0;
        const GAP: f32 = 8.0;
        if self.thumbs.is_none() {
            if let Some(reader) = &self.active_reader {
                self.thumbs = Some(ThumbLoader::new(Arc::clone(reader), ctx));
            }
        }
        if let Some(t) = self.thumbs.as_mut() {
            t.poll(ctx);
        }

        let cols = (((ui.available_width() + GAP) / (CELL_W + GAP)).floor() as usize).max(1);
        let n = self.filtered_indices.len();
        let mut visible: Vec<usize> = Vec::new();
        let mut clicked: Option<usize> = None;
        let mut toggled = false;
        let lang = self.lang;
        let (entries, filtered, thumbs, selected, focused) = (
            &self.entries,
            &self.filtered_indices,
            self.thumbs.as_ref(),
            &mut self.selected,
            self.focused_entry_idx,
        );

        ui.spacing_mut().item_spacing = Vec2::new(GAP, GAP);
        egui::ScrollArea::vertical()
            .id_salt("thumb_grid")
            .auto_shrink([false, false])
            .show_rows(ui, CELL_H, n.div_ceil(cols), |ui, rows| {
                for r in rows {
                    ui.horizontal(|ui| {
                        for idx in filtered.iter().skip(r * cols).take(cols).copied() {
                            visible.push(idx);
                            let e = &entries[idx];
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(CELL_W, CELL_H),
                                egui::Sense::click(),
                            );
                            let is_sel = selected.get(idx).copied().unwrap_or(false);
                            let is_focus = focused == Some(idx);
                            let painter = ui.painter_at(rect);
                            let fill = if is_focus {
                                ACCENT_SOFT
                            } else if resp.hovered() {
                                BG_CARD_HOVER
                            } else {
                                BG_SUBTLE
                            };
                            let stroke = if is_sel || is_focus {
                                Stroke::new(1.5, ACCENT)
                            } else {
                                Stroke::new(1.0, BORDER_SUBTLE)
                            };
                            painter.rect(rect, 8.0, fill, stroke, egui::StrokeKind::Inside);

                            let img_rect = egui::Rect::from_min_size(
                                rect.min + Vec2::splat(6.0),
                                Vec2::splat(CELL_W - 12.0),
                            );
                            let center_text = |txt: &str, color: Color32| {
                                painter.text(
                                    img_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    txt,
                                    egui::FontId::proportional(20.0),
                                    color,
                                );
                            };
                            let ext = e.ext.to_uppercase();
                            match thumbs.and_then(|t| t.get(e.id)) {
                                Some(Thumb::Ready(tex)) => {
                                    let size = tex.size_vec2();
                                    let scale = (img_rect.width() / size.x)
                                        .min(img_rect.height() / size.y)
                                        .min(1.0);
                                    let fit = egui::Rect::from_center_size(
                                        img_rect.center(),
                                        size * scale,
                                    );
                                    painter.image(
                                        tex.id(),
                                        fit,
                                        egui::Rect::from_min_max(
                                            egui::pos2(0.0, 0.0),
                                            egui::pos2(1.0, 1.0),
                                        ),
                                        Color32::WHITE,
                                    );
                                }
                                Some(Thumb::Failed) => {
                                    center_text(&format!("{} ✕", ext), RED);
                                }
                                None if thumbs::has_thumbnail(&e.ext) => {
                                    center_text("…", TEXT_MUTED);
                                }
                                None => center_text(&ext, TEXT_MUTED),
                            }
                            painter.circle_filled(
                                egui::pos2(rect.right() - 12.0, rect.top() + 12.0),
                                4.5,
                                health_color(e.health),
                            );
                            let name: String = if e.name().chars().count() > 20 {
                                let mut s: String = e.name().chars().take(19).collect();
                                s.push('…');
                                s
                            } else {
                                e.name().to_string()
                            };
                            painter.text(
                                egui::pos2(rect.center().x, img_rect.bottom() + 5.0),
                                egui::Align2::CENTER_TOP,
                                name,
                                egui::FontId::proportional(11.5),
                                TEXT_PRI,
                            );
                            painter.text(
                                egui::pos2(rect.center().x, img_rect.bottom() + 20.0),
                                egui::Align2::CENTER_TOP,
                                format!("{} · {}", format_bytes(e.size), lang.health(e.health)),
                                egui::FontId::proportional(10.5),
                                TEXT_MUTED,
                            );

                            // Painted by hand: placing a real checkbox widget at a
                            // fixed spot would move the row's layout cursor.
                            let cb = egui::Rect::from_min_size(
                                rect.min + Vec2::splat(9.0),
                                Vec2::splat(18.0),
                            );
                            let cb_resp = ui.interact(
                                cb.expand(3.0),
                                egui::Id::unique(("thumb_check", e.id)),
                                egui::Sense::click(),
                            );
                            let (cb_fill, cb_line) = if is_sel {
                                (ACCENT, ACCENT)
                            } else if cb_resp.hovered() {
                                (BG_SURFACE, ACCENT_BORDER)
                            } else {
                                (BG_SURFACE, BORDER_SUBTLE)
                            };
                            painter.rect(
                                cb,
                                4.0,
                                cb_fill,
                                Stroke::new(1.2, cb_line),
                                egui::StrokeKind::Inside,
                            );
                            if is_sel {
                                let p = |x: f32, y: f32| cb.min + Vec2::new(x, y);
                                let tick = Stroke::new(2.0, Color32::WHITE);
                                painter.line_segment([p(4.5, 9.5), p(7.5, 12.5)], tick);
                                painter.line_segment([p(7.5, 12.5), p(13.5, 5.5)], tick);
                            }
                            if cb_resp.clicked() {
                                if let Some(slot) = selected.get_mut(idx) {
                                    *slot = !is_sel;
                                }
                                toggled = true;
                            } else if resp.clicked() {
                                clicked = Some(idx);
                            }
                            resp.on_hover_text(&e.rel_path);
                        }
                    });
                }
            });

        if let Some(t) = self.thumbs.as_mut() {
            let on_screen: Vec<&RecoveredEntry> =
                visible.iter().map(|&i| &self.entries[i]).collect();
            t.request_visible(&on_screen);
        }
        if toggled {
            self.recompute_selection_stats();
        }
        if let Some(idx) = clicked {
            self.load_preview(ctx, idx);
        }
    }

    pub(super) fn render_preview_drawer(&mut self, ui: &mut egui::Ui, open: &mut bool) {
        let ctx = ui.ctx().clone();
        egui::Panel::right("preview_drawer")
            .default_size(285.0)
            .min_size(240.0)
            .max_size(460.0)
            .drag_to_open(false)
            .frame(
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show_collapsible(ui, open, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.lang.preview_title())
                            .size(14.0)
                            .strong()
                            .color(TEXT_PRI),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if subtle_button(ui, "×").clicked() {
                            // Keep `preview` so the drawer slides out with its content intact.
                            self.focused_entry_idx = None;
                        }
                    });
                });

                ui.add_space(10.0);

                // New file selected: details and preview fade + rise in.
                let swap = time_progress(&ctx, self.preview_changed_at, ANIM_MED);
                if swap < 1.0 {
                    ui.multiply_opacity(swap);
                    ui.add_space((1.0 - swap) * 8.0);
                }

                let mut show_on_disk = None;
                if let Some(idx) = self.focused_entry_idx.or(self.drawer_last_idx) {
                    if let Some(entry) = self.entries.get(idx) {
                        egui::Frame::NONE
                            .fill(BG_SUBTLE)
                            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                            .corner_radius(10.0)
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new(entry.name())
                                        .size(13.5)
                                        .strong()
                                        .color(TEXT_PRI),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(&entry.rel_path).size(11.0).color(TEXT_MUTED),
                                );
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    pill_badge(
                                        ui,
                                        &format_bytes(entry.size),
                                        TEXT_PRI,
                                        BG_SURFACE,
                                        BORDER_SUBTLE,
                                    );
                                    let hcol = health_color(entry.health);
                                    pill_badge(
                                        ui,
                                        self.lang.health(entry.health),
                                        hcol,
                                        Color32::from_rgba_unmultiplied(
                                            hcol.r(),
                                            hcol.g(),
                                            hcol.b(),
                                            24,
                                        ),
                                        Color32::from_rgba_unmultiplied(
                                            hcol.r(),
                                            hcol.g(),
                                            hcol.b(),
                                            70,
                                        ),
                                    );
                                    let src_txt =
                                        self.lang.localize_source_desc(&entry.source.to_string());
                                    pill_badge(ui, &src_txt, TEXT_SEC, BG_SURFACE, BORDER_SUBTLE);
                                });
                                let on_disk = matches!(
                                    &entry.payload,
                                    crate::core::types::FilePayload::Extents { runs, .. }
                                        if runs.iter().any(|r| r.0.is_some())
                                );
                                if on_disk {
                                    ui.add_space(8.0);
                                    if subtle_button(ui, self.lang.hex_show_on_disk()).clicked() {
                                        show_on_disk = Some(idx);
                                    }
                                }
                            });
                        ui.add_space(10.0);
                    }
                }
                if let Some(idx) = show_on_disk {
                    self.show_entry_on_disk(idx);
                }

                egui::Frame::NONE
                    .fill(BG_CANVAS)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height(ui.available_height().max(120.0));
                        egui::ScrollArea::vertical()
                            .id_salt("prev_scroll")
                            .show(ui, |ui| match &self.preview {
                                PreviewData::None => {}
                                PreviewData::Loading => {
                                    ui.vertical_centered(|ui| {
                                        ui.add_space(24.0);
                                        ui.spinner();
                                    });
                                }
                                PreviewData::Image { texture, dims } => {
                                    let avail_w = ui.available_width().max(120.0);
                                    let aspect = dims.1 as f32 / dims.0.max(1) as f32;
                                    let disp_h = (avail_w * aspect).min(280.0);
                                    let disp_w = (disp_h / aspect.max(0.01)).min(avail_w);
                                    ui.vertical_centered(|ui| {
                                        ui.image((texture.id(), Vec2::new(disp_w, disp_h)));
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(format!("{} × {} px", dims.0, dims.1))
                                                .size(11.0)
                                                .color(TEXT_MUTED),
                                        );
                                    });
                                }
                                PreviewData::Text { text } => {
                                    ui.label(
                                        RichText::new(text).monospace().size(11.5).color(TEXT_PRI),
                                    );
                                }
                                PreviewData::Hex { hex } => {
                                    ui.label(
                                        RichText::new(hex)
                                            .monospace()
                                            .size(11.0)
                                            .color(Color32::from_rgb(154, 52, 18)),
                                    );
                                }
                                PreviewData::Error(err) => {
                                    ui.colored_label(RED, err);
                                }
                            });
                    });
            });
    }

    pub(super) fn render_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        open: &mut bool,
    ) {
        egui::Panel::bottom("bottom_bar")
            .resizable(false)
            .drag_to_open(false)
            .frame(
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show_collapsible(ui, open, |ui| {
                let risk = self.dest_risk();
                let same_vol = risk == WriteRisk::SourceVolume;
                if risk == WriteRisk::Unknown {
                    ui.colored_label(
                        AMBER,
                        RichText::new(self.lang.unknown_drive_warning()).size(12.0),
                    );
                    ui.add_space(6.0);
                }

                if same_vol {
                    ui.colored_label(
                        RED,
                        RichText::new(self.lang.same_drive_warning()).size(12.0),
                    );
                    ui.add_space(6.0);
                }

                if let Some(ref err) = self.recover_error {
                    ui.colored_label(RED, err);
                    ui.add_space(6.0);
                }

                let done_t = ctx.animate_bool_with_time(
                    egui::Id::unique("recover_summary_anim"),
                    self.recover_summary.is_some(),
                    0.45,
                );
                if let Some(ref sum) = self.recover_summary {
                    ui.horizontal(|ui| {
                        ui.multiply_opacity(done_t);
                        success_check(ui, done_t);
                        let checked = if sum.verified_ok + sum.verified_bad == 0 {
                            String::new()
                        } else {
                            self.lang
                                .recovered_checked(sum.verified_ok, sum.verified_bad)
                        };
                        let msg = self.lang.recovered_summary(sum) + &checked;
                        let problems = sum.recovered_partial
                            + sum.recovered_overwritten
                            + sum.skipped_errors
                            + sum.verified_bad;
                        let color = if problems > 0 { AMBER } else { EMERALD };
                        ui.colored_label(color, RichText::new(msg).size(12.5).strong());
                        if subtle_button(ui, self.lang.btn_open_dest()).clicked() {
                            #[cfg(windows)]
                            let _ = std::process::Command::new("explorer")
                                .arg(&sum.dest_dir)
                                .spawn();
                        }
                        if let Some(report) = &sum.report_path {
                            if subtle_button(ui, self.lang.btn_open_report())
                                .on_hover_text(report.as_str())
                                .clicked()
                            {
                                // Opens the CSV in the default app (usually Excel).
                                #[cfg(windows)]
                                let _ = std::process::Command::new("explorer").arg(report).spawn();
                            }
                        }
                    });
                    ui.add_space(6.0);
                }

                ui.horizontal(|ui| {
                    let sel_text = self
                        .lang
                        .selected_files(self.selected_count, &format_bytes(self.selected_bytes));
                    pill_badge(ui, &sel_text, TEXT_PRI, BG_SUBTLE, BORDER_SUBTLE);
                    ui.add_space(8.0);

                    ui.label(
                        RichText::new(self.lang.dest_label())
                            .size(12.5)
                            .color(TEXT_SEC),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.dest_dir)
                            .desired_width(250.0)
                            .margin(egui::Margin::symmetric(10, 6))
                            .hint_text("D:\\Restored"),
                    );
                    if subtle_button(ui, self.lang.btn_browse()).clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.dest_dir = folder.to_string_lossy().to_string();
                        }
                    }
                    ui.checkbox(
                        &mut self.separate_trimmed,
                        RichText::new(self.lang.separate_trim_opt())
                            .size(12.0)
                            .color(TEXT_SEC),
                    );
                    ui.checkbox(
                        &mut self.verify_recovered,
                        RichText::new(self.lang.verify_opt())
                            .size(12.0)
                            .color(TEXT_SEC),
                    )
                    .on_hover_text(self.lang.verify_opt_hint());

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.recovering {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(self.lang.btn_stop_scan())
                                            .size(12.5)
                                            .strong()
                                            .color(RED),
                                    )
                                    .fill(RED_SOFT)
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                self.recover_cancel.store(true, Ordering::Relaxed);
                            }
                            let frac = self.recover_done as f32 / self.recover_total.max(1) as f32;
                            ui.label(
                                RichText::new(format!(
                                    "{}/{}",
                                    self.recover_done, self.recover_total
                                ))
                                .size(12.0)
                                .strong()
                                .color(TEXT_PRI),
                            );
                            smooth_progress_bar(
                                ui,
                                egui::Id::unique(("recover_progress", self.recover_total)),
                                frac,
                                150.0,
                                8.0,
                                true,
                            );
                        } else {
                            let can_recover = self.selected_count > 0
                                && !self.dest_dir.trim().is_empty()
                                && !same_vol;
                            let cta_label = if self.selected_count > 0 {
                                format!("{} ({}) →", self.lang.btn_recover(), self.selected_count)
                            } else {
                                format!("{} →", self.lang.btn_recover())
                            };
                            if primary_cta_button(
                                ui,
                                can_recover,
                                &cta_label,
                                ACCENT,
                                Vec2::new(150.0, 34.0),
                            )
                            .clicked()
                            {
                                self.start_recovery(ctx);
                            }
                        }
                    });
                });
            });
    }
}
