//! Fonts of the GUI.
//!
//! Windows loads Segoe UI (Latin, Cyrillic, Greek and more), Segoe UI Symbol and
//! Consolas from the system folder at runtime, so nothing is bundled into the
//! executable. Other platforms use egui's bundled Ubuntu-Light, which covers
//! Latin, Latin Extended (Turkish, Portuguese, French, Spanish, German) and
//! Cyrillic (Russian), plus Hack and, when installed, DejaVu Sans or Noto Sans
//! as last-resort fallbacks for the arrows and the heart of the buttons.
//! `i18n/tests.rs` checks that every character of every translation has a
//! glyph in the fonts built here.

use eframe::egui;

/// The font definitions the GUI installs.
pub fn definitions() -> egui::FontDefinitions {
    // Only Windows adds fonts below; other platforms keep egui's bundled ones.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut fonts = egui::FontDefinitions::default();

    #[cfg(windows)]
    {
        let dir = windows_fonts_dir();
        add_font(
            &mut fonts,
            "segoe_ui",
            &dir,
            "segoeui.ttf",
            egui::FontFamily::Proportional,
            0,
        );
        add_font(
            &mut fonts,
            "segoe_sym",
            &dir,
            "seguisym.ttf",
            egui::FontFamily::Proportional,
            1,
        );
        add_font(
            &mut fonts,
            "consolas",
            &dir,
            "consola.ttf",
            egui::FontFamily::Monospace,
            0,
        );
    }

    #[cfg(not(windows))]
    add_unix_fallbacks(&mut fonts);

    fonts
}

/// Installs [`definitions`] on `ctx`.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

/// `%SystemRoot%\Fonts`, `C:\Windows\Fonts` when the variable is missing.
#[cfg(windows)]
fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"))
        .join("Fonts")
}

/// Reads `dir/file` and puts it at `position` of `family`; a missing font is skipped.
#[cfg(windows)]
fn add_font(
    fonts: &mut egui::FontDefinitions,
    name: &str,
    dir: &std::path::Path,
    file: &str,
    family: egui::FontFamily,
    position: usize,
) {
    if let Ok(bytes) = std::fs::read(dir.join(file)) {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        let list = fonts.families.entry(family).or_default();
        // The font meant to be before it can be missing.
        list.insert(position.min(list.len()), name.to_owned());
    }
}

/// Where a Linux / BSD system keeps fonts with the symbols Ubuntu-Light lacks.
#[cfg(not(windows))]
const SYSTEM_FALLBACKS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
];

/// Ubuntu-Light has no arrows (← →) or heart (♥); Hack has the arrows and a
/// system font, if there is one, the rest. Both come last, so they only fill gaps.
#[cfg(not(windows))]
fn add_unix_fallbacks(fonts: &mut egui::FontDefinitions) {
    let family = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    if fonts.font_data.contains_key("Hack") && !family.iter().any(|n| n == "Hack") {
        family.push("Hack".to_owned());
    }
    if let Some(bytes) = SYSTEM_FALLBACKS.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert(
            "system_fallback".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        family.push("system_fallback".to_owned());
    }
}
