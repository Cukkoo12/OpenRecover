//! The "Unlock BitLocker" window: reads an encrypted volume decrypted, with
//! its password or recovery key, and adds it to the sources.

use super::*;
use crate::core::device::bitlocker_device;
use std::sync::mpsc::{channel, Receiver};

pub(super) struct BitLockerDialog {
    /// The locked volume as listed.
    base: DeviceInfo,
    secret: String,
    error: Option<String>,
    /// The unlock running in the background (stretching a password takes a
    /// moment).
    pending: Option<Receiver<Result<DeviceInfo, String>>>,
}

impl BitLockerDialog {
    pub(super) fn new(base: DeviceInfo) -> Self {
        Self {
            base,
            secret: String::new(),
            error: None,
            pending: None,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let base = self.base.clone();
        // Recovery keys are often pasted with spaces or line breaks.
        let secret = self.secret.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // As typed first: a password can end in a space.
            let r = match bitlocker_device(&base, &secret) {
                Err(_) if secret.trim() != secret => bitlocker_device(&base, secret.trim()),
                r => r,
            };
            let r = r.map_err(|e| e.to_string());
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.error = None;
        self.pending = Some(rx);
    }
}

impl OpenRecoverApp {
    pub(super) fn render_bitlocker_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.bitlocker_dialog.take() else {
            return;
        };
        let lang = self.lang;
        let mut done = None;
        if let Some(rx) = &d.pending {
            match rx.try_recv() {
                Ok(Ok(info)) => done = Some(info),
                Ok(Err(e)) => {
                    d.error = Some(e);
                    d.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => {
                    d.error = Some(lang.task_stopped().to_string());
                    d.pending = None;
                }
            }
        }
        if let Some(info) = done {
            self.devices.retain(|x| x.id != info.id);
            self.devices.push(info);
            self.selected_device_idx = Some(self.devices.len() - 1);
            self.show_home = true;
            return;
        }
        let busy = d.pending.is_some();
        let mut open = true;
        let mut cancel = false;
        egui::Window::new(lang.btn_unlock_bitlocker())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(RichText::new(&d.base.display_name).strong().color(TEXT_PRI));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(lang.bitlocker_hint())
                        .size(12.0)
                        .color(TEXT_SEC),
                );
                ui.add_space(10.0);
                let field = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut d.secret)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .hint_text(lang.bitlocker_secret_hint()),
                );
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if let Some(e) = &d.error {
                    ui.add_space(8.0);
                    ui.colored_label(RED, e);
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let label = if busy {
                        lang.bitlocker_unlocking()
                    } else {
                        lang.bitlocker_unlock()
                    };
                    if (primary_cta_button(ui, !busy, label, ACCENT, Vec2::new(170.0, 34.0))
                        .clicked()
                        || (enter && !busy))
                        && !busy
                    {
                        d.start(ctx);
                    }
                    if busy {
                        ui.spinner();
                    }
                    if subtle_button(ui, lang.raid_cancel()).clicked() {
                        cancel = true;
                    }
                });
            });
        if open && !cancel {
            self.bitlocker_dialog = Some(d);
        }
    }
}
