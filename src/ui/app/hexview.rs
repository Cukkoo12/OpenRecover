//! The read-only disk viewer: a sector at a time in hex and text, what the
//! sector holds, and the value of the byte picked. Long searches run on a
//! background thread and can be stopped.

use super::*;
use crate::core::hexview::{self, Structure, PAGE, ROW};

const ROW_H: f32 = 18.0;
const OFFSET_W: f32 = 112.0;
const CELL_W: f32 = 21.0;
const HALF_GAP: f32 = 8.0;
const TEXT_GAP: f32 = 14.0;
const CHAR_W: f32 = 8.0;

/// Messages from a search thread.
enum JobEvent {
    Reached(u64),
    Done(Option<u64>),
    Failed(String),
}

struct Job {
    rx: mpsc::Receiver<JobEvent>,
    cancel: Arc<AtomicBool>,
    reached: u64,
}

pub(super) struct HexViewer {
    title: String,
    reader: Arc<dyn BlockDevice>,
    total: u64,
    /// Byte offset of the first byte shown (a multiple of [`ROW`]).
    offset: u64,
    page: Vec<u8>,
    read_failed: bool,
    structure: Option<Structure>,
    selected: Option<u64>,
    hovered_field: Option<usize>,
    goto: String,
    find: String,
    note: Option<String>,
    job: Option<Job>,
    /// Partitions to jump to: label and byte offset.
    parts: Vec<(String, u64)>,
    /// Wheel movement not yet turned into whole rows.
    scroll: f32,
}

impl HexViewer {
    pub(super) fn open(title: String, reader: Arc<dyn BlockDevice>, at: u64) -> Self {
        // In a volume's boot sector, the bytes of a partition table are code.
        let is_volume = crate::core::device::detect_filesystem(reader.as_ref())
            != crate::core::types::FileSystemKind::Unknown;
        let found = if is_volume {
            Vec::new()
        } else {
            crate::core::device::parse_partitions(reader.as_ref())
        };
        let parts = found
            .into_iter()
            .map(|p| {
                let name = if p.label.is_empty() {
                    p.fs_kind.as_str().to_string()
                } else {
                    format!("{} ({})", p.label, p.fs_kind.as_str())
                };
                (format!("#{} {}", p.index, name), p.offset_bytes)
            })
            .collect();
        let mut v = Self {
            title,
            total: reader.total_size(),
            reader,
            offset: 0,
            page: Vec::new(),
            read_failed: false,
            structure: None,
            selected: None,
            hovered_field: None,
            goto: String::new(),
            find: String::new(),
            note: None,
            job: None,
            parts,
            scroll: 0.0,
        };
        v.go(at);
        v
    }

    /// Shows the sector holding byte `at` and picks that byte.
    fn go(&mut self, at: u64) {
        let at = at.min(self.total.saturating_sub(1));
        self.selected = Some(at);
        self.show(at - at % PAGE as u64);
    }

    /// Shows the bytes from `start` (rounded down to a row).
    fn show(&mut self, start: u64) {
        let last = self.total.saturating_sub(1);
        let start = start.min(last - last % ROW as u64);
        self.offset = start - start % ROW as u64;
        match self.reader.read_at(self.offset, PAGE) {
            Ok(b) => {
                self.page = b;
                self.read_failed = false;
            }
            Err(_) => {
                self.page.clear();
                self.read_failed = true;
            }
        }
        self.structure = if self.offset.is_multiple_of(PAGE as u64) {
            hexview::identify(&self.page, self.offset)
        } else {
            None
        };
        self.hovered_field = None;
    }

    fn step(&mut self, rows: i64) {
        let to = self.offset as i64 + rows * ROW as i64;
        self.show(to.max(0) as u64);
    }

    fn start_job(
        &mut self,
        ctx: &egui::Context,
        from: u64,
        work: impl FnOnce(
                &dyn BlockDevice,
                u64,
                &AtomicBool,
                &mut dyn FnMut(u64),
            ) -> std::io::Result<Option<u64>>
            + Send
            + 'static,
    ) {
        if let Some(old) = self.job.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reader = Arc::clone(&self.reader);
        let stop = Arc::clone(&cancel);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let result = work(reader.as_ref(), from, &stop, &mut |at| {
                if last.elapsed().as_millis() > 200 {
                    last = std::time::Instant::now();
                    let _ = tx.send(JobEvent::Reached(at));
                    ctx.request_repaint();
                }
            });
            let _ = tx.send(match result {
                Ok(found) => JobEvent::Done(found),
                Err(e) => JobEvent::Failed(e.to_string()),
            });
            ctx.request_repaint();
        });
        self.note = None;
        self.job = Some(Job {
            rx,
            cancel,
            reached: from,
        });
    }

    fn poll(&mut self, lang: Lang) {
        let Some(job) = self.job.as_mut() else {
            return;
        };
        let mut done = None;
        let (events, gone) = scan::drain(&job.rx);
        for ev in events {
            match ev {
                JobEvent::Reached(at) => job.reached = at,
                JobEvent::Done(found) => done = Some(Ok(found)),
                JobEvent::Failed(e) => done = Some(Err(e)),
            }
        }
        if gone && done.is_none() {
            done = Some(Err(lang.task_stopped().to_string()));
        }
        match done {
            None => {}
            Some(Ok(Some(at))) => {
                self.job = None;
                self.go(at);
            }
            Some(Ok(None)) => {
                let stopped = job.cancel.load(Ordering::Relaxed);
                self.job = None;
                if !stopped {
                    self.note = Some(lang.hex_not_found().to_string());
                }
            }
            Some(Err(e)) => {
                self.job = None;
                self.note = Some(e);
            }
        }
    }

    /// The byte of the page under `pos`, in the hex or the text column.
    fn index_at(&self, rect: egui::Rect, pos: egui::Pos2) -> Option<usize> {
        let row = ((pos.y - rect.top()) / ROW_H).floor();
        if row < 0.0 {
            return None;
        }
        let x = pos.x - rect.left() - OFFSET_W;
        let text_x = 16.0 * CELL_W + HALF_GAP + TEXT_GAP;
        let col = if (0.0..8.0 * CELL_W).contains(&x) {
            (x / CELL_W) as usize
        } else if (8.0 * CELL_W + HALF_GAP..16.0 * CELL_W + HALF_GAP).contains(&x) {
            8 + ((x - 8.0 * CELL_W - HALF_GAP) / CELL_W) as usize
        } else if (text_x..text_x + 16.0 * CHAR_W).contains(&x) {
            ((x - text_x) / CHAR_W) as usize
        } else {
            return None;
        };
        let i = row as usize * ROW + col.min(ROW - 1);
        (i < self.page.len()).then_some(i)
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        // As many rows of the sector as fit; the wheel shows the rest.
        let rows = ((ui.available_height() - 8.0) / ROW_H)
            .floor()
            .clamp(8.0, (PAGE / ROW) as f32) as usize;
        let width = OFFSET_W + 16.0 * CELL_W + HALF_GAP + TEXT_GAP + 16.0 * CHAR_W + 8.0;
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(width, rows as f32 * ROW_H), egui::Sense::click());
        let painter = ui.painter_at(rect.expand(4.0));
        painter.rect_filled(rect.expand(4.0), 8.0, BG_SURFACE);
        let font = egui::FontId::monospace(12.5);
        let hovered = resp.hover_pos().and_then(|p| self.index_at(rect, p));
        if resp.clicked() {
            if let Some(i) = hovered {
                self.selected = Some(self.offset + i as u64);
            }
        }
        let field = self
            .hovered_field
            .and_then(|f| self.structure.as_ref()?.fields.get(f))
            .map(|f| f.start..f.start + f.len);
        let selected = self
            .selected
            .and_then(|s| s.checked_sub(self.offset))
            .filter(|&s| s < self.page.len() as u64)
            .map(|s| s as usize);

        for r in 0..rows {
            let y = rect.top() + r as f32 * ROW_H;
            let row_off = self.offset + (r * ROW) as u64;
            painter.text(
                egui::pos2(rect.left() + 4.0, y + 1.0),
                egui::Align2::LEFT_TOP,
                format!("{row_off:012X}"),
                font.clone(),
                TEXT_MUTED,
            );
            for c in 0..ROW {
                let i = r * ROW + c;
                let Some(&b) = self.page.get(i) else {
                    break;
                };
                let hx = rect.left()
                    + OFFSET_W
                    + c as f32 * CELL_W
                    + if c >= 8 { HALF_GAP } else { 0.0 };
                let tx = rect.left()
                    + OFFSET_W
                    + 16.0 * CELL_W
                    + HALF_GAP
                    + TEXT_GAP
                    + c as f32 * CHAR_W;
                let fill = if selected == Some(i) {
                    Some(ACCENT_BORDER)
                } else if field.as_ref().is_some_and(|f| f.contains(&i)) {
                    Some(AMBER_SOFT)
                } else if hovered == Some(i) {
                    Some(BG_SUBTLE)
                } else {
                    None
                };
                if let Some(fill) = fill {
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(hx - 2.0, y),
                            Vec2::new(CELL_W, ROW_H),
                        ),
                        3.0,
                        fill,
                    );
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(tx, y), Vec2::new(CHAR_W, ROW_H)),
                        2.0,
                        fill,
                    );
                }
                let color = if b == 0 { TEXT_MUTED } else { TEXT_PRI };
                painter.text(
                    egui::pos2(hx, y + 1.0),
                    egui::Align2::LEFT_TOP,
                    format!("{b:02X}"),
                    font.clone(),
                    color,
                );
                let ch = if (0x20..0x7F).contains(&b) {
                    b as char
                } else {
                    '·'
                };
                painter.text(
                    egui::pos2(tx, y + 1.0),
                    egui::Align2::LEFT_TOP,
                    ch.to_string(),
                    font.clone(),
                    color,
                );
            }
        }

        if resp.hovered() {
            self.scroll += ui.input(|i| i.smooth_scroll_delta.y);
            let rows = (-self.scroll / ROW_H).trunc();
            if rows != 0.0 {
                self.scroll += rows * ROW_H;
                self.step(rows as i64);
            }
        }
    }

    fn side(&mut self, ui: &mut egui::Ui, lang: Lang) {
        section_header(ui, lang.hex_structure());
        let mut hovered = None;
        match &self.structure {
            Some(s) => {
                ui.label(RichText::new(s.title).size(13.0).strong().color(TEXT_PRI));
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("hex_fields")
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for (i, f) in s.fields.iter().enumerate() {
                            let r = ui
                                .horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(format!("+{:03X}", f.start))
                                            .monospace()
                                            .size(11.0)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.label(RichText::new(&f.name).size(12.0).color(TEXT_SEC));
                                    ui.label(RichText::new(&f.value).size(12.0).color(TEXT_PRI));
                                })
                                .response;
                            if r.hovered() {
                                hovered = Some(i);
                            }
                        }
                    });
            }
            None if self.read_failed => {
                ui.colored_label(RED, lang.hex_read_error());
            }
            None => {
                ui.label(
                    RichText::new(lang.hex_no_structure())
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
            }
        }
        self.hovered_field = hovered;

        ui.add_space(14.0);
        section_header(ui, lang.hex_values());
        if let Some(sel) = self.selected {
            ui.label(
                RichText::new(format!(
                    "0x{sel:X}  ·  {} {} + {}",
                    lang.hex_sector(),
                    sel / PAGE as u64,
                    sel % PAGE as u64
                ))
                .monospace()
                .size(12.0)
                .color(TEXT_PRI),
            );
            if let Some(i) = sel
                .checked_sub(self.offset)
                .filter(|&i| i < self.page.len() as u64)
            {
                egui::Grid::new("hex_values")
                    .num_columns(2)
                    .spacing([12.0, 2.0])
                    .show(ui, |ui| {
                        for (label, value) in hexview::values_at(&self.page, i as usize) {
                            ui.label(RichText::new(label).size(11.5).color(TEXT_SEC));
                            ui.label(RichText::new(value).monospace().size(11.5).color(TEXT_PRI));
                            ui.end_row();
                        }
                    });
            }
        }
    }
}

impl OpenRecoverApp {
    /// Opens the viewer on the drive chosen on the home screen.
    pub(super) fn open_hex_viewer(&mut self) {
        let Some(dev) = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .cloned()
        else {
            return;
        };
        match open_device_reader(&dev) {
            Ok(reader) => {
                self.hex = Some(HexViewer::open(short_device_title(&dev), reader, 0));
                self.scan_error = None;
            }
            Err(e) => self.scan_error = Some(e.to_string()),
        }
    }

    /// Opens the viewer where the data of result `idx` starts.
    pub(super) fn show_entry_on_disk(&mut self, idx: usize) {
        let (Some(reader), Some(entry)) = (self.active_reader.clone(), self.entries.get(idx))
        else {
            return;
        };
        let at = match &entry.payload {
            crate::core::types::FilePayload::Extents {
                runs, unit_bytes, ..
            } => runs
                .iter()
                .find_map(|r| r.0)
                .map(|u| u.saturating_mul(*unit_bytes)),
            _ => None,
        };
        if let Some(at) = at {
            self.hex = Some(HexViewer::open(entry.name().to_string(), reader, at));
        }
    }

    pub(super) fn render_hex_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let lang = self.lang;
        let Some(v) = self.hex.as_mut() else {
            return;
        };
        v.poll(lang);
        let mut close = false;

        ui.horizontal(|ui| {
            if subtle_button(ui, &format!("← {}", lang.hex_back())).clicked() {
                close = true;
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(lang.btn_hex_viewer())
                    .size(17.0)
                    .strong()
                    .color(TEXT_PRI),
            );
            ui.label(RichText::new(&v.title).size(12.5).color(TEXT_SEC));
            pill_badge(
                ui,
                lang.hex_read_only(),
                EMERALD,
                EMERALD_SOFT,
                EMERALD_SOFT,
            );
        });
        ui.add_space(8.0);

        let sectors = v.total.div_ceil(PAGE as u64);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if subtle_button(ui, "«").clicked() {
                v.show(0);
            }
            if subtle_button(ui, "◀").clicked() {
                v.step(-((PAGE / ROW) as i64));
            }
            if subtle_button(ui, "▶").clicked() {
                v.step((PAGE / ROW) as i64);
            }
            if subtle_button(ui, "»").clicked() {
                v.show(v.total.saturating_sub(PAGE as u64));
            }
            ui.label(
                RichText::new(format!(
                    "{} {} / {}  ·  0x{:X}",
                    lang.hex_sector(),
                    v.offset / PAGE as u64,
                    sectors.saturating_sub(1),
                    v.offset
                ))
                .monospace()
                .size(12.0)
                .color(TEXT_SEC),
            );
            ui.add_space(10.0);
            let edit = ui
                .add(
                    egui::TextEdit::singleline(&mut v.goto)
                        .desired_width(120.0)
                        .hint_text("0x1000"),
                )
                .on_hover_text(lang.hex_goto_hint());
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let by_byte = subtle_button(ui, lang.hex_go_offset()).clicked() || enter;
            let by_sector = subtle_button(ui, lang.hex_go_sector()).clicked();
            if by_byte || by_sector {
                let target = hexview::parse_offset(&v.goto)
                    .and_then(|n| {
                        if by_sector {
                            n.checked_mul(PAGE as u64)
                        } else {
                            Some(n)
                        }
                    })
                    .filter(|&n| n < v.total);
                match target {
                    Some(at) => {
                        v.note = None;
                        v.go(at);
                    }
                    None => v.note = Some(lang.hex_bad_number().to_string()),
                }
            }
            if subtle_button(ui, lang.hex_next_data())
                .on_hover_text(lang.hex_next_data_hint())
                .clicked()
            {
                let from = v.offset - v.offset % PAGE as u64 + PAGE as u64;
                v.start_job(ctx, from, hexview::next_data);
            }
            if !v.parts.is_empty() {
                let mut jump = None;
                egui::ComboBox::from_id_salt("hex_parts")
                    .selected_text(lang.hex_partitions())
                    .show_ui(ui, |ui| {
                        for (name, at) in &v.parts {
                            if ui.selectable_label(false, name).clicked() {
                                jump = Some(*at);
                            }
                        }
                    });
                if let Some(at) = jump {
                    v.go(at);
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let edit = ui
                .add(
                    egui::TextEdit::singleline(&mut v.find)
                        .desired_width(220.0)
                        .hint_text("FF D8 FF"),
                )
                .on_hover_text(lang.hex_find_hint());
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (subtle_button(ui, lang.hex_find()).clicked() || enter) && !v.find.is_empty() {
                let needle = hexview::parse_needle(&v.find);
                let from = v.selected.map_or(v.offset, |s| s + 1);
                v.start_job(ctx, from, move |dev, from, cancel, progress| {
                    hexview::find(dev, from, &needle, cancel, progress)
                });
            }
            if let Some(job) = &v.job {
                busy_spinner(ui, 14.0, ACCENT);
                let pct = job.reached as f64 * 100.0 / v.total.max(1) as f64;
                ui.label(
                    RichText::new(format!("{} {pct:.1}%", lang.hex_searching()))
                        .size(12.0)
                        .color(TEXT_SEC),
                );
                if subtle_button(ui, "×").clicked() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
            if let Some(note) = &v.note {
                ui.colored_label(AMBER, note);
            }
        });
        ui.add_space(10.0);

        ui.horizontal_top(|ui| {
            v.grid(ui);
            ui.add_space(18.0);
            ui.vertical(|ui| {
                ui.set_max_width(380.0);
                egui::ScrollArea::vertical()
                    .id_salt("hex_side")
                    .show(ui, |ui| v.side(ui, lang));
            });
        });

        // Page keys, unless a text box has the keyboard.
        if ctx.memory(|m| m.focused().is_none()) {
            let (down, up) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::PageDown),
                    i.key_pressed(egui::Key::PageUp),
                )
            });
            if down {
                v.step((PAGE / ROW) as i64);
            }
            if up {
                v.step(-((PAGE / ROW) as i64));
            }
        }
        if v.job.is_some() {
            ctx.request_repaint_after(BUSY_FRAME);
        }
        if close {
            if let Some(job) = self.hex.take().and_then(|v| v.job) {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}
