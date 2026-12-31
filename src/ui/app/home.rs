//! The top bar, the source picker and the scanning view.

use super::*;

/// Whether the source is shown only with "show raw physical disks" ticked: a
/// whole disk of this PC. The partitions of an image the user opened are not.
fn is_raw_disk_entry(dev: &DeviceInfo) -> bool {
    dev.is_physical_partition && dev.bus_kind != BusKind::ImageFile
}

impl OpenRecoverApp {
    pub(super) fn render_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::NONE
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    render_brand_mark(ui, 24.0, self.scanning || self.recovering);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("OpenRecover")
                            .size(16.5)
                            .strong()
                            .color(TEXT_PRI),
                    );

                    if !self.show_home && !self.scanning {
                        ui.add_space(10.0);
                        if subtle_button(ui, self.lang.btn_back_sources()).clicked() {
                            self.show_home = true;
                        }
                        // Fit the source pill into what the right-hand buttons leave
                        // free (measured last frame); skip it when there is no room.
                        let room = ui.available_width() - self.top_right_width - 24.0;
                        if let Some(dev) =
                            self.selected_device_idx.and_then(|i| self.devices.get(i))
                        {
                            if room > 90.0 {
                                ui.add_space(6.0);
                                let max_chars = ((room - 20.0) / 6.8) as usize;
                                pill_badge(
                                    ui,
                                    &compact_title(dev, max_chars.clamp(8, 48)),
                                    TEXT_SEC,
                                    BG_SUBTLE,
                                    BORDER_SUBTLE,
                                );
                            }
                        }
                    } else if self.show_home && !self.entries.is_empty() && !self.scanning {
                        ui.add_space(10.0);
                        if subtle_button(ui, self.lang.btn_back_results()).clicked() {
                            self.show_home = false;
                        }
                    }

                    let right =
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Language picker: every language in its own name.
                            let mut picked = self.lang;
                            egui::ComboBox::from_id_salt("language_picker")
                                .selected_text(RichText::new(self.lang.native_name()).size(12.0))
                                .width(128.0)
                                .show_ui(ui, |ui| {
                                    for lang in Lang::ALL {
                                        ui.selectable_value(
                                            &mut picked,
                                            lang,
                                            RichText::new(lang.native_name()).size(12.5),
                                        );
                                    }
                                });
                            if picked != self.lang {
                                self.lang = picked;
                                if crash::app_dir_protected() {
                                    self.pending_language = Some(picked);
                                } else {
                                    i18n::save_language(picked);
                                }
                            }

                            ui.add_space(6.0);

                            if self.is_admin {
                                pill_badge(
                                    ui,
                                    &format!("● {}", self.lang.title_admin_ok()),
                                    EMERALD,
                                    EMERALD_SOFT,
                                    Color32::from_rgba_unmultiplied(16, 185, 129, 90),
                                );
                            } else if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(self.lang.btn_elevate())
                                            .size(12.0)
                                            .strong()
                                            .color(AMBER),
                                    )
                                    .fill(AMBER_SOFT)
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgba_unmultiplied(245, 158, 11, 100),
                                    ))
                                    .corner_radius(8.0),
                                )
                                .clicked()
                            {
                                if relaunch_as_admin().is_ok() {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                } else {
                                    self.elevate_failed = true;
                                    if !self.scanning && self.entries.is_empty() {
                                        self.show_home = true;
                                    }
                                }
                            }

                            // A recovery reads from the results these would replace.
                            if !self.scanning && !self.recovering {
                                if subtle_button(ui, self.lang.btn_open_scan()).clicked() {
                                    self.open_scan_dialog();
                                }
                                if subtle_button(ui, self.lang.btn_open_img()).clicked() {
                                    self.open_image_dialog();
                                }
                                if self.show_home
                                    && subtle_button(ui, self.lang.btn_refresh()).clicked()
                                {
                                    self.refresh_devices(ctx);
                                }
                            }

                            #[cfg(feature = "donate-link")]
                            {
                                let support_resp = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(self.lang.btn_support())
                                                .size(12.0)
                                                .strong()
                                                .color(ACCENT),
                                        )
                                        .fill(ACCENT_SOFT)
                                        .stroke(Stroke::new(1.0, ACCENT_BORDER))
                                        .corner_radius(8.0),
                                    )
                                    .on_hover_text(self.lang.support_tooltip());
                                if support_resp.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if support_resp.clicked() {
                                    ctx.open_url(egui::OpenUrl::new_tab(BUY_ME_A_COFFEE_URL));
                                }
                            }
                        });
                    self.top_right_width = right.response.rect.width();
                });
            });
    }

    /// Staggered entrance for home cards: each one fades in a beat after the previous.
    pub(super) fn next_card_appear(&mut self, ctx: &egui::Context) -> f32 {
        let slot = self.card_slot.min(12);
        self.card_slot += 1;
        time_progress(ctx, self.view_changed_at + CARD_STAGGER * slot as f64, 0.32)
    }

    pub(super) fn render_home_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.card_slot = 0;
        egui::ScrollArea::vertical()
            .id_salt("home_scroll")
            .show(ui, |ui| {
                let max_w = 860.0f32.min(ui.available_width() - 16.0).max(320.0);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui(Vec2::new(max_w, 0.0), |ui| {
                        ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                            ui.add_space(12.0);

                            // Centered hero title & calm subtitle
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(self.lang.home_title())
                                        .size(23.0)
                                        .strong()
                                        .color(TEXT_PRI),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(self.lang.home_subtitle())
                                        .size(13.0)
                                        .color(TEXT_SEC),
                                );
                            });

                            if let Some(report) = &self.crash_report {
                                ui.add_space(14.0);
                                if crash_notice(
                                    ui,
                                    self.lang,
                                    report,
                                    &mut self.crash_copied,
                                    max_w,
                                ) {
                                    self.crash_report = None;
                                }
                            }

                            if !self.is_admin {
                                ui.add_space(14.0);
                                let banner_outer = max_w;
                                egui::Frame::NONE
                                    .fill(AMBER_SOFT)
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgba_unmultiplied(245, 158, 11, 90),
                                    ))
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::symmetric(14, 9))
                                    .show(ui, |ui| {
                                        ui.set_width((banner_outer - 28.0).max(120.0));
                                        let hint_text = if self.elevate_failed {
                                            self.lang.admin_elevate_hint()
                                        } else {
                                            self.lang.admin_hint()
                                        };
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(hint_text).size(12.0).color(AMBER),
                                            );
                                        });
                                    });
                            }

                            ui.add_space(18.0);

                            // Group 1: Removable / USB / SD / Images
                            let removable_indices: Vec<usize> = self
                                .devices
                                .iter()
                                .enumerate()
                                .filter(|(_, d)| d.is_removable && !is_raw_disk_entry(d))
                                .map(|(i, _)| i)
                                .collect();
                            if !removable_indices.is_empty() {
                                section_header(ui, self.lang.sec_removable());
                                self.render_device_grid(ui, &removable_indices);
                                ui.add_space(12.0);
                            }

                            // Group 2: Internal Fixed Drives
                            let fixed_indices: Vec<usize> = self
                                .devices
                                .iter()
                                .enumerate()
                                .filter(|(_, d)| {
                                    !d.is_removable
                                        && !d.is_physical_partition
                                        && shadow::origin_root(d).is_none()
                                })
                                .map(|(i, _)| i)
                                .collect();
                            section_header_with_right(ui, self.lang.sec_fixed(), |ui| {
                                ui.checkbox(
                                    &mut self.show_physical_disks,
                                    RichText::new(self.lang.sec_physical())
                                        .size(12.0)
                                        .color(TEXT_SEC),
                                );
                            });
                            self.render_device_grid_with_image_card(ui, &fixed_indices, max_w);

                            let shadow_indices: Vec<usize> = self
                                .devices
                                .iter()
                                .enumerate()
                                .filter(|(_, d)| shadow::origin_root(d).is_some())
                                .map(|(i, _)| i)
                                .collect();
                            if !shadow_indices.is_empty() {
                                ui.add_space(12.0);
                                section_header(ui, self.lang.sec_shadow_copies());
                                ui.label(
                                    RichText::new(self.lang.shadow_copies_hint())
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                                ui.add_space(6.0);
                                self.render_device_grid(ui, &shadow_indices);
                            }

                            if self.show_physical_disks {
                                let phys_indices: Vec<usize> = self
                                    .devices
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, d)| is_raw_disk_entry(d))
                                    .map(|(i, _)| i)
                                    .collect();
                                if !phys_indices.is_empty() {
                                    ui.add_space(12.0);
                                    section_header(ui, self.lang.sec_physical_header());
                                    self.render_device_grid(ui, &phys_indices);
                                }
                            }

                            ui.add_space(14.0);

                            if self.selected_source_trims() {
                                ui.label(
                                    RichText::new(self.lang.trim_notice())
                                        .size(12.0)
                                        .color(AMBER),
                                );
                                ui.add_space(8.0);
                            }

                            // Scan Mode + Primary Action Card
                            egui::Frame::NONE
                                .fill(BG_SURFACE)
                                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                .corner_radius(12.0)
                                .inner_margin(egui::Margin::symmetric(16, 14))
                                .show(ui, |ui| {
                                    ui.set_width((max_w - 32.0).max(200.0));
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(self.lang.sec_scan_mode())
                                                    .size(12.0)
                                                    .strong()
                                                    .color(TEXT_SEC),
                                            );
                                            ui.add_space(6.0);
                                            egui::Frame::NONE
                                                .fill(BG_SUBTLE)
                                                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                                                .corner_radius(9.0)
                                                .inner_margin(egui::Margin::same(3))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                        if pill_button(
                                                            ui,
                                                            self.scan_mode == ScanMode::QuickTree,
                                                            self.lang.mode_quick(),
                                                        )
                                                        .clicked()
                                                        {
                                                            self.scan_mode = ScanMode::QuickTree;
                                                        }
                                                        if pill_button(
                                                            ui,
                                                            self.scan_mode == ScanMode::DeepCarve,
                                                            self.lang.mode_carve(),
                                                        )
                                                        .clicked()
                                                        {
                                                            self.scan_mode = ScanMode::DeepCarve;
                                                        }
                                                        if pill_button(
                                                            ui,
                                                            self.scan_mode == ScanMode::Combined,
                                                            self.lang.mode_combined(),
                                                        )
                                                        .clicked()
                                                        {
                                                            self.scan_mode = ScanMode::Combined;
                                                        }
                                                    });
                                                });
                                            ui.add_space(6.0);
                                            let hint = match self.scan_mode {
                                                ScanMode::QuickTree => self.lang.mode_quick_hint(),
                                                ScanMode::DeepCarve => self.lang.mode_carve_hint(),
                                                ScanMode::Combined => {
                                                    self.lang.mode_combined_hint()
                                                }
                                            };
                                            ui.label(
                                                RichText::new(hint).size(11.5).color(TEXT_MUTED),
                                            );
                                            ui.add_space(8.0);
                                            ui.checkbox(
                                                &mut self.include_existing,
                                                RichText::new(self.lang.opt_include_existing())
                                                    .size(12.0)
                                                    .color(TEXT_SEC),
                                            )
                                            .on_hover_text(self.lang.opt_include_existing_hint());
                                            if self.scan_mode != ScanMode::DeepCarve {
                                                ui.checkbox(
                                                    &mut self.index_names,
                                                    RichText::new(self.lang.opt_index_names())
                                                        .size(12.0)
                                                        .color(TEXT_SEC),
                                                )
                                                .on_hover_text(self.lang.opt_index_names_hint());
                                                ui.checkbox(
                                                    &mut self.old_records,
                                                    RichText::new(self.lang.opt_old_records())
                                                        .size(12.0)
                                                        .color(TEXT_SEC),
                                                )
                                                .on_hover_text(self.lang.opt_old_records_hint());
                                            }
                                            if self.scan_mode != ScanMode::QuickTree {
                                                ui.add_space(6.0);
                                                ui.label(
                                                    RichText::new(self.lang.carve_types_label())
                                                        .size(11.5)
                                                        .color(TEXT_MUTED),
                                                );
                                                let lang = self.lang;
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 4.0;
                                                    for cat in FileCategory::CARVABLE {
                                                        let on =
                                                            self.carve_categories.contains(&cat);
                                                        if pill_button(ui, on, lang.category(cat))
                                                            .clicked()
                                                        {
                                                            if !on {
                                                                self.carve_categories.push(cat);
                                                            } else if self.carve_categories.len()
                                                                > 1
                                                            {
                                                                // At least one kind stays selected.
                                                                self.carve_categories
                                                                    .retain(|c| *c != cat);
                                                            }
                                                        }
                                                    }
                                                });
                                                ui.add_space(4.0);
                                                ui.checkbox(
                                                    &mut self.free_space_only,
                                                    RichText::new(self.lang.opt_free_space_only())
                                                        .size(12.0)
                                                        .color(TEXT_SEC),
                                                )
                                                .on_hover_text(
                                                    self.lang.opt_free_space_only_hint(),
                                                );
                                            }
                                            if ui
                                                .checkbox(
                                                    &mut self.low_power,
                                                    RichText::new(self.lang.opt_low_power())
                                                        .size(12.0)
                                                        .color(TEXT_SEC),
                                                )
                                                .changed()
                                            {
                                                set_low_power(self.low_power);
                                            }
                                        });

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let can_start = self.selected_device_idx.is_some()
                                                    && !self.recovering;
                                                if primary_cta_button(
                                                    ui,
                                                    can_start,
                                                    self.lang.btn_start_scan(),
                                                    ACCENT,
                                                    Vec2::new(178.0, 42.0),
                                                )
                                                .clicked()
                                                {
                                                    self.start_scan(ctx);
                                                }
                                            },
                                        );
                                    });
                                    // Secondary tools on their own row: four buttons next to
                                    // the start button ran over the mode description.
                                    ui.add_space(10.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        let can_start =
                                            self.selected_device_idx.is_some() && !self.recovering;
                                        let folder = ui.add_enabled_ui(!self.recovering, |ui| {
                                            subtle_button(ui, self.lang.btn_scan_folder())
                                        });
                                        if folder
                                            .inner
                                            .on_hover_text(self.lang.scan_folder_hint())
                                            .clicked()
                                        {
                                            self.scan_folder_dialog(ctx);
                                        }
                                        let search = ui.add_enabled_ui(can_start, |ui| {
                                            subtle_button(ui, self.lang.btn_find_partitions())
                                        });
                                        if search
                                            .inner
                                            .on_hover_text(self.lang.find_partitions_hint())
                                            .clicked()
                                        {
                                            self.start_partition_search(ctx);
                                        }
                                        let whole_disk = self
                                            .selected_device_idx
                                            .and_then(|i| self.devices.get(i))
                                            .is_some_and(is_whole_disk);
                                        let table =
                                            ui.add_enabled_ui(can_start && whole_disk, |ui| {
                                                subtle_button(
                                                    ui,
                                                    self.lang.btn_save_partition_table(),
                                                )
                                            });
                                        if table
                                            .inner
                                            .on_hover_text(self.lang.save_partition_table_hint())
                                            .on_disabled_hover_text(
                                                self.lang.save_partition_table_hint(),
                                            )
                                            .clicked()
                                        {
                                            self.save_partition_table();
                                        }
                                        let image = ui.add_enabled_ui(can_start, |ui| {
                                            subtle_button(ui, self.lang.btn_create_image())
                                        });
                                        if image
                                            .inner
                                            .on_hover_text(self.lang.create_image_hint())
                                            .clicked()
                                        {
                                            self.start_imaging(ctx);
                                        }
                                        if subtle_button(ui, self.lang.btn_virtual_raid())
                                            .on_hover_text(self.lang.raid_hint())
                                            .clicked()
                                        {
                                            self.raid_dialog = Some(Default::default());
                                        }
                                        let unlock = ui.add_enabled_ui(can_start, |ui| {
                                            subtle_button(ui, self.lang.btn_unlock_bitlocker())
                                        });
                                        if unlock
                                            .inner
                                            .on_hover_text(self.lang.bitlocker_hint())
                                            .clicked()
                                        {
                                            if let Some(info) = self
                                                .selected_device_idx
                                                .and_then(|i| self.devices.get(i))
                                            {
                                                self.bitlocker_dialog = Some(
                                                    bitlocker::BitLockerDialog::new(info.clone()),
                                                );
                                            }
                                        }
                                        let viewer = ui.add_enabled_ui(can_start, |ui| {
                                            subtle_button(ui, self.lang.btn_hex_viewer())
                                        });
                                        if viewer
                                            .inner
                                            .on_hover_text(self.lang.hex_viewer_hint())
                                            .clicked()
                                        {
                                            self.open_hex_viewer();
                                        }
                                    });
                                });

                            if let Some(ref note) = self.home_notice {
                                ui.add_space(10.0);
                                egui::Frame::NONE
                                    .fill(EMERALD_SOFT)
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgba_unmultiplied(16, 185, 129, 90),
                                    ))
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_width((max_w - 28.0).max(120.0));
                                        ui.colored_label(EMERALD, note);
                                    });
                            }

                            if let Some(ref err) = self.scan_error {
                                ui.add_space(10.0);
                                egui::Frame::NONE
                                    .fill(RED_SOFT)
                                    .stroke(Stroke::new(
                                        1.0,
                                        Color32::from_rgba_unmultiplied(239, 68, 68, 90),
                                    ))
                                    .corner_radius(10.0)
                                    .inner_margin(egui::Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_width((max_w - 28.0).max(120.0));
                                        ui.colored_label(RED, err);
                                    });
                            }

                            ui.add_space(18.0);
                        });
                    });
                });
            });
    }

    pub(super) fn render_device_grid(&mut self, ui: &mut egui::Ui, indices: &[usize]) {
        for pair in indices.chunks(2) {
            ui.columns(2, |cols| {
                self.render_device_card(&mut cols[0], pair[0]);
                if let Some(&second) = pair.get(1) {
                    self.render_device_card(&mut cols[1], second);
                }
            });
            ui.add_space(8.0);
        }
    }

    pub(super) fn render_device_grid_with_image_card(
        &mut self,
        ui: &mut egui::Ui,
        indices: &[usize],
        max_w: f32,
    ) {
        if indices.len().is_multiple_of(2) {
            self.render_device_grid(ui, indices);
            self.render_open_image_card_wide(ui, max_w);
        } else {
            let total_slots = indices.len() + 1;
            let rows = total_slots.div_ceil(2);
            for r in 0..rows {
                ui.columns(2, |cols| {
                    for (c, col) in cols.iter_mut().enumerate() {
                        let pos = r * 2 + c;
                        if let Some(&dev_idx) = indices.get(pos) {
                            self.render_device_card(col, dev_idx);
                        } else if pos == indices.len() {
                            self.render_open_image_card_slot(col);
                        }
                    }
                });
                ui.add_space(8.0);
            }
        }
    }

    pub(super) fn render_device_card(&mut self, ui: &mut egui::Ui, idx: usize) {
        let dev = self.devices[idx].clone();
        let is_sel = self.selected_device_idx == Some(idx);
        let card_outer_w = ui.available_width();
        let ctx = ui.ctx().clone();
        let appear = self.next_card_appear(&ctx);
        let lang = self.lang;
        let id = egui::Id::unique(("device_card", &dev.raw_device_path, idx));

        let resp = ui
            .scope(|ui| {
                ui.multiply_opacity(appear);
                animated_card(
                    ui,
                    id,
                    is_sel,
                    BG_CARD,
                    egui::Margin::symmetric(14, 12),
                    |ui, sel_t| {
                        ui.set_width((card_outer_w - 28.0).max(120.0));
                        ui.set_min_height(74.0);

                        ui.horizontal(|ui| {
                            let bus_color = match dev.bus_kind {
                                BusKind::Usb | BusKind::SdMmc => EMERALD,
                                BusKind::ImageFile => AMBER,
                                _ => ACCENT,
                            };
                            pill_badge(
                                ui,
                                lang.bus_kind(dev.bus_kind),
                                bus_color,
                                Color32::from_rgba_unmultiplied(
                                    bus_color.r(),
                                    bus_color.g(),
                                    bus_color.b(),
                                    24,
                                ),
                                Color32::from_rgba_unmultiplied(
                                    bus_color.r(),
                                    bus_color.g(),
                                    bus_color.b(),
                                    70,
                                ),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    pill_badge(
                                        ui,
                                        lang.fs_kind(dev.fs_kind),
                                        TEXT_SEC,
                                        BG_SUBTLE,
                                        BORDER_SUBTLE,
                                    );
                                },
                            );
                        });

                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(short_device_title(&dev))
                                .size(14.5)
                                .strong()
                                .color(TEXT_PRI),
                        );
                        ui.add_space(6.0);

                        if dev.total_bytes > 0
                            && dev.free_bytes > 0
                            && dev.total_bytes >= dev.free_bytes
                        {
                            let used = dev.total_bytes - dev.free_bytes;
                            let frac = (used as f64 / dev.total_bytes as f64) as f32;
                            // Usage bar fills up as the card appears.
                            ui.add(
                                egui::ProgressBar::new(frac * appear)
                                    .desired_height(5.0)
                                    .corner_radius(3.0)
                                    .fill(
                                        Color32::from_rgb(161, 161, 170)
                                            .lerp_to_gamma(ACCENT, sel_t),
                                    ),
                            );
                            ui.add_space(3.0);
                            ui.label(
                                RichText::new(format!(
                                    "{} / {}",
                                    format_bytes(used),
                                    format_bytes(dev.total_bytes)
                                ))
                                .size(11.0)
                                .color(TEXT_MUTED),
                            );
                        } else if dev.total_bytes > 0 {
                            ui.label(
                                RichText::new(format_bytes(dev.total_bytes))
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            ui.label(
                                RichText::new(&dev.raw_device_path)
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        }
                    },
                )
            })
            .inner;

        if resp.clicked() {
            self.selected_device_idx = Some(idx);
        }
    }

    pub(super) fn render_open_image_card_slot(&mut self, ui: &mut egui::Ui) {
        let col_w = ui.available_width();
        let ctx = ui.ctx().clone();
        let appear = self.next_card_appear(&ctx);
        let lang = self.lang;

        let resp = ui
            .scope(|ui| {
                ui.multiply_opacity(appear);
                animated_card(
                    ui,
                    egui::Id::unique("open_image_card_slot"),
                    false,
                    BG_SURFACE,
                    egui::Margin::symmetric(14, 12),
                    |ui, _| {
                        ui.set_width((col_w - 28.0).max(120.0));
                        ui.set_min_height(74.0);
                        ui.vertical_centered(|ui| {
                            ui.add_space(20.0);
                            ui.label(
                                RichText::new(lang.open_img_card())
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(lang.open_img_card_note())
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                    },
                )
            })
            .inner;

        if resp.clicked() {
            self.open_image_dialog();
        }
    }

    pub(super) fn render_open_image_card_wide(&mut self, ui: &mut egui::Ui, max_w: f32) {
        let ctx = ui.ctx().clone();
        let appear = self.next_card_appear(&ctx);
        let lang = self.lang;

        let resp = ui
            .scope(|ui| {
                ui.multiply_opacity(appear);
                animated_card(
                    ui,
                    egui::Id::unique("open_image_card_wide"),
                    false,
                    BG_SURFACE,
                    egui::Margin::symmetric(16, 12),
                    |ui, _| {
                        ui.set_width((max_w - 32.0).max(120.0));
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(lang.open_img_card())
                                    .size(13.0)
                                    .strong()
                                    .color(ACCENT),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(lang.open_img_card_note_wide())
                                            .size(11.5)
                                            .color(TEXT_MUTED),
                                    );
                                },
                            );
                        });
                    },
                )
            })
            .inner;

        if resp.clicked() {
            self.open_image_dialog();
        }
    }

    pub(super) fn render_scanning_view(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size();
        ui.add_space((avail.y * 0.18).max(24.0));
        ui.vertical_centered(|ui| {
            let card_w = 500.0f32.min(avail.x - 24.0).max(300.0);
            egui::Frame::NONE
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(14.0)
                .inner_margin(egui::Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(card_w);

                    if let Some(dev) = self.selected_device_idx.and_then(|i| self.devices.get(i)) {
                        ui.horizontal(|ui| {
                            pill_badge(
                                ui,
                                &compact_title(dev, 34),
                                ACCENT,
                                ACCENT_SOFT,
                                BORDER_SUBTLE,
                            );
                            pill_badge(
                                ui,
                                self.lang.fs_kind(dev.fs_kind),
                                TEXT_SEC,
                                BG_SUBTLE,
                                BORDER_SUBTLE,
                            );
                        });
                        ui.add_space(12.0);
                    }

                    let stage_txt = self.lang.localize_stage(&self.scan_stage);
                    ui.horizontal(|ui| {
                        busy_spinner(ui, 18.0, ACCENT);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(&stage_txt)
                                .size(18.0)
                                .strong()
                                .color(TEXT_PRI),
                        );
                    });
                    ui.add_space(14.0);

                    ui.horizontal(|ui| {
                        let bar_w = (ui.available_width() - 48.0).max(160.0);
                        let shown = smooth_progress_bar(
                            ui,
                            egui::Id::unique(("scan_progress", self.view_changed_at.to_bits())),
                            self.scan_fraction,
                            bar_w,
                            10.0,
                            true,
                        );
                        ui.label(
                            RichText::new(format!("{:.0}%", shown * 100.0))
                                .size(12.5)
                                .strong()
                                .color(TEXT_PRI),
                        );
                    });
                    let stage = format!("{}|{}", self.view_changed_at, self.scan_stage);
                    let now = ui.input(|i| i.time);
                    if let Some(left) = self.eta.seconds_left(&stage, self.scan_fraction, now) {
                        ui.label(
                            RichText::new(self.lang.time_left(left))
                                .size(12.0)
                                .color(TEXT_SEC),
                        );
                    }
                    ui.add_space(14.0);

                    // Counter rolls up toward the real number instead of jumping.
                    let found_shown = ease_toward(
                        ui.ctx(),
                        egui::Id::unique(("scan_found_counter", self.view_changed_at.to_bits())),
                        self.scan_found as f32,
                        0.2,
                    )
                    .round() as usize;
                    ui.horizontal(|ui| {
                        pill_badge(
                            ui,
                            &match self.busy_task {
                                BusyTask::Scan => self.lang.found_files_pill(found_shown),
                                BusyTask::PartitionSearch => {
                                    self.lang.found_partitions_pill(found_shown)
                                }
                                BusyTask::Imaging => {
                                    self.lang.img_bad_pill(&format_bytes(self.img_bad_bytes))
                                }
                            },
                            EMERALD,
                            EMERALD_SOFT,
                            Color32::from_rgba_unmultiplied(16, 185, 129, 70),
                        );
                        if !self.scan_detail.is_empty() {
                            ui.add_space(8.0);
                            let detail_txt = self.lang.localize_detail(&self.scan_detail);
                            ui.label(RichText::new(&detail_txt).size(12.0).color(TEXT_SEC));
                        }
                    });

                    ui.add_space(20.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(self.lang.btn_stop_scan())
                                    .size(13.0)
                                    .strong()
                                    .color(RED),
                            )
                            .fill(RED_SOFT)
                            .stroke(Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(239, 68, 68, 90),
                            ))
                            .corner_radius(8.0)
                            .min_size(Vec2::new(120.0, 34.0)),
                        )
                        .clicked()
                    {
                        self.scan_cancel.store(true, Ordering::Relaxed);
                    }
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_of_an_opened_image_are_shown() {
        // Regression: they were listed with the raw disks, so a picked image
        // with a partition table showed no card at all.
        let mut img = vec![0u8; 4096 * 512];
        img[446 + 4] = 0x07;
        img[446 + 8..446 + 12].copy_from_slice(&2048u32.to_le_bytes());
        img[446 + 12..446 + 16].copy_from_slice(&2048u32.to_le_bytes());
        img[510..512].copy_from_slice(&[0x55, 0xAA]);
        let path = std::env::temp_dir().join(format!("or-mbr-{}.img", std::process::id()));
        std::fs::write(&path, img).unwrap();
        let listed = crate::core::device::inspect_image_file(&path);
        let _ = std::fs::remove_file(&path);
        let listed = listed.unwrap();
        assert!(!listed.is_empty());
        assert!(listed.iter().all(|d| !is_raw_disk_entry(d)));
    }

    #[test]
    fn an_unlocked_drive_is_named_apart_from_the_locked_one() {
        let mut dev = DeviceInfo {
            id: "vol:E:".into(),
            display_name: "E: (Virtual Disk) - Unknown (600 MB)".into(),
            mount_point: Some(r"E:\".into()),
            volume_label: String::new(),
            fs_kind: crate::core::types::FileSystemKind::Unknown,
            bus_kind: BusKind::Virtual,
            is_removable: false,
            is_physical_partition: false,
            total_bytes: 0,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 0,
            raw_device_path: r"\\.\E:".into(),
            physical_disk_number: None,
        };
        let locked = short_device_title(&dev);
        dev.id = "bitlocker:0".into();
        assert_eq!(short_device_title(&dev), format!("BitLocker: {locked}"));
    }
}
