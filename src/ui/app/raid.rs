//! The "Virtual RAID" window: pick the disks or images of an array, say how
//! it was built (or read that from md superblocks) and add the array to the
//! sources.

use super::*;
use crate::core::device::{open_path, raid_device};
use crate::core::raid::{detect_md, Layout, Level, RaidSpec};

const LEVELS: [&str; 4] = ["JBOD", "RAID 0", "RAID 1", "RAID 5"];
const CHUNKS: [u64; 9] = [4, 8, 16, 32, 64, 128, 256, 512, 1024];
const LAYOUTS: [(&str, Layout); 4] = [
    ("left-symmetric", Layout::LeftSymmetric),
    ("left-asymmetric", Layout::LeftAsymmetric),
    ("right-symmetric", Layout::RightSymmetric),
    ("right-asymmetric", Layout::RightAsymmetric),
];

pub(super) struct RaidDialog {
    /// Member paths in order; `None` for a missing disk.
    members: Vec<Option<String>>,
    level: usize,
    /// Bytes; from superblocks it needn't be one of [`CHUNKS`].
    chunk: u64,
    layout: usize,
    offset: String,
    member_size: u64,
    error: Option<String>,
}

impl Default for RaidDialog {
    fn default() -> Self {
        Self {
            members: Vec::new(),
            level: 3,
            chunk: 64 * 1024,
            layout: 0,
            offset: "0".to_string(),
            member_size: 0,
            error: None,
        }
    }
}

impl RaidDialog {
    fn spec(&self) -> Result<RaidSpec, String> {
        let level = match self.level {
            0 => Level::Span,
            1 => Level::Stripe,
            2 => Level::Mirror,
            _ => Level::Parity(LAYOUTS[self.layout].1),
        };
        let data_offset = crate::core::hexview::parse_offset(&self.offset)
            .ok_or_else(|| format!("{}?", self.offset))?;
        let spec = RaidSpec {
            level,
            chunk: self.chunk,
            data_offset,
            member_size: self.member_size,
            members: self.members.clone(),
        };
        // Round-trips through the spec string, which checks it.
        RaidSpec::parse(&spec.to_spec())
    }

    /// Takes level, chunk size, layout and order from md superblocks.
    fn detect(&mut self) {
        let paths: Vec<String> = self.members.iter().flatten().cloned().collect();
        match detect_md(&paths, &open_path) {
            Ok(spec) => {
                self.level = match spec.level {
                    Level::Span => 0,
                    Level::Stripe => 1,
                    Level::Mirror => 2,
                    Level::Parity(l) => {
                        self.layout = LAYOUTS.iter().position(|x| x.1 == l).unwrap_or(0);
                        3
                    }
                };
                if spec.chunk > 0 {
                    self.chunk = spec.chunk;
                }
                self.offset = spec.data_offset.to_string();
                self.member_size = spec.member_size;
                self.members = spec.members;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

impl OpenRecoverApp {
    pub(super) fn render_raid_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.raid_dialog.take() else {
            return;
        };
        let lang = self.lang;
        let drives: Vec<(String, String)> = self
            .devices
            .iter()
            .filter(|x| x.is_physical_partition && x.bus_kind != BusKind::ImageFile)
            .map(|x| (x.display_name.clone(), x.raw_device_path.clone()))
            .collect();
        let mut open = true;
        let mut done = None;
        let mut cancel = false;
        egui::Window::new(lang.btn_virtual_raid())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(RichText::new(lang.raid_hint()).size(12.0).color(TEXT_SEC));
                ui.add_space(10.0);
                section_header(ui, lang.raid_members());
                let mut action = None;
                let before = d.members.clone();
                for (i, m) in d.members.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{}.", i + 1)).color(TEXT_MUTED));
                        let text = m.as_deref().unwrap_or(lang.raid_missing());
                        ui.add(
                            egui::Label::new(RichText::new(text).monospace().size(12.0)).truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if subtle_button(ui, "×").clicked() {
                                action = Some((i, 0));
                            }
                            if subtle_button(ui, "↓").clicked() {
                                action = Some((i, 1));
                            }
                            if subtle_button(ui, "↑").clicked() {
                                action = Some((i, -1));
                            }
                        });
                    });
                }
                match action {
                    Some((i, 0)) => {
                        d.members.remove(i);
                    }
                    Some((i, 1)) if i + 1 < d.members.len() => d.members.swap(i, i + 1),
                    Some((i, -1)) if i > 0 => d.members.swap(i, i - 1),
                    _ => {}
                }
                ui.horizontal_wrapped(|ui| {
                    if subtle_button(ui, lang.raid_add_image()).clicked() {
                        if let Some(files) = rfd::FileDialog::new().pick_files() {
                            d.members
                                .extend(files.into_iter().map(|f| Some(f.display().to_string())));
                        }
                    }
                    if !drives.is_empty() {
                        egui::ComboBox::from_id_salt("raid_drive")
                            .selected_text(lang.raid_add_drive())
                            .show_ui(ui, |ui| {
                                for (name, path) in &drives {
                                    if ui.selectable_label(false, name).clicked() {
                                        d.members.push(Some(path.clone()));
                                    }
                                }
                            });
                    }
                    if subtle_button(ui, lang.raid_add_missing()).clicked() {
                        d.members.push(None);
                    }
                });
                if d.members != before {
                    // The size came from the superblocks of the disks before.
                    d.member_size = 0;
                }
                ui.add_space(10.0);
                let detect = ui.add_enabled_ui(!d.members.is_empty(), |ui| {
                    subtle_button(ui, lang.raid_detect())
                });
                if detect
                    .inner
                    .on_hover_text(lang.raid_detect_hint())
                    .clicked()
                {
                    d.detect();
                }
                ui.add_space(10.0);
                egui::Grid::new("raid_settings")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(lang.raid_level());
                        egui::ComboBox::from_id_salt("raid_level")
                            .selected_text(LEVELS[d.level])
                            .show_ui(ui, |ui| {
                                for (i, l) in LEVELS.iter().enumerate() {
                                    ui.selectable_value(&mut d.level, i, *l);
                                }
                            });
                        ui.end_row();
                        if d.level == 1 || d.level == 3 {
                            ui.label(lang.raid_chunk());
                            egui::ComboBox::from_id_salt("raid_chunk")
                                .selected_text(format!("{} KB", d.chunk / 1024))
                                .show_ui(ui, |ui| {
                                    for c in CHUNKS {
                                        let text = format!("{c} KB");
                                        ui.selectable_value(&mut d.chunk, c * 1024, text);
                                    }
                                });
                            ui.end_row();
                        }
                        if d.level == 3 {
                            ui.label(lang.raid_layout());
                            egui::ComboBox::from_id_salt("raid_layout")
                                .selected_text(LAYOUTS[d.layout].0)
                                .show_ui(ui, |ui| {
                                    for (i, (name, _)) in LAYOUTS.iter().enumerate() {
                                        ui.selectable_value(&mut d.layout, i, *name);
                                    }
                                });
                            ui.end_row();
                        }
                        ui.label(lang.raid_offset());
                        ui.add(
                            egui::TextEdit::singleline(&mut d.offset)
                                .desired_width(120.0)
                                .hint_text("0x100000"),
                        )
                        .on_hover_text(lang.hex_goto_hint());
                        ui.end_row();
                    });
                if let Some(e) = &d.error {
                    ui.add_space(8.0);
                    ui.colored_label(RED, e);
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if primary_cta_button(
                        ui,
                        !d.members.is_empty(),
                        lang.raid_create(),
                        ACCENT,
                        Vec2::new(170.0, 34.0),
                    )
                    .clicked()
                    {
                        match d
                            .spec()
                            .and_then(|s| raid_device(&s).map_err(|e| e.to_string()))
                        {
                            Ok(info) => done = Some(info),
                            Err(e) => d.error = Some(e),
                        }
                    }
                    if subtle_button(ui, lang.raid_cancel()).clicked() {
                        cancel = true;
                    }
                });
            });
        if let Some(info) = done {
            self.devices.retain(|x| x.id != info.id);
            self.devices.push(info);
            self.selected_device_idx = Some(self.devices.len() - 1);
            self.show_home = true;
        } else if open && !cancel {
            self.raid_dialog = Some(d);
        }
    }
}
