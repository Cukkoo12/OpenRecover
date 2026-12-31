mod bitlocker;
mod hexview;
mod home;
mod raid;
mod recover;
mod results;
mod scan;
mod widgets;
use widgets::*;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, TextureHandle, Vec2};
use egui_extras::{Column, TableBuilder};

use crate::core::device::{bitlocker_device, is_bitlocker_volume};
use crate::core::device::{
    enumerate_devices, inspect_image_file, is_elevated, locate_folder, open_device_for_imaging,
    open_device_reader, relaunch_as_admin, trims_deleted_data, volume_read_blocked, write_risk,
    BlockDevice, WriteRisk,
};
use crate::core::imaging::{create_image, map_path, ImageOptions, ImageProgress, ImageSummary};
use crate::core::lost_partitions::{as_devices_labeled, find_lost_partitions, FoundPartition};
use crate::core::recover::{read_entry_bytes, recover_entries_with, RecoverOptions};
use crate::core::session::{load_session, save_session};
use crate::core::shadow::{self, ShadowCopy};
use crate::core::types::{
    format_bytes, format_date, local_utc_offset_secs, BusKind, DeviceInfo, FileCategory,
    FileHealth, RecoverEvent, RecoverSummary, RecoveredEntry, ScanEvent, ScanMode, ScanOptions,
};
use crate::core::{resume, run_scan_resumable, set_low_power, FolderNode};
use crate::crash;
use crate::i18n::{self, Lang};
use crate::ui::eta::Eta;
use crate::ui::fonts;
use crate::ui::thumbs::{self, Thumb, ThumbLoader};

// Warm Orange + Crisp White Design System
const BG_CANVAS: Color32 = Color32::from_rgb(250, 249, 247);
const BG_SURFACE: Color32 = Color32::from_rgb(255, 255, 255);
const BG_CARD: Color32 = Color32::from_rgb(255, 255, 255);
const BG_SUBTLE: Color32 = Color32::from_rgb(244, 243, 241);
const BG_CARD_HOVER: Color32 = Color32::from_rgb(255, 243, 232);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(218, 213, 206);
const ACCENT: Color32 = Color32::from_rgb(234, 88, 12);
const ACCENT_SOFT: Color32 = Color32::from_rgb(255, 241, 229);
const ACCENT_BORDER: Color32 = Color32::from_rgb(253, 186, 116);
const EMERALD: Color32 = Color32::from_rgb(5, 150, 105);
const EMERALD_SOFT: Color32 = Color32::from_rgb(232, 250, 242);
const AMBER: Color32 = Color32::from_rgb(180, 83, 9);
const AMBER_SOFT: Color32 = Color32::from_rgb(254, 245, 224);
const RED: Color32 = Color32::from_rgb(220, 38, 38);
const RED_SOFT: Color32 = Color32::from_rgb(254, 236, 236);
const TEXT_PRI: Color32 = Color32::from_rgb(24, 24, 27);
const TEXT_SEC: Color32 = Color32::from_rgb(82, 82, 91);
const TEXT_MUTED: Color32 = Color32::from_rgb(132, 132, 143);

#[cfg(feature = "donate-link")]
const BUY_ME_A_COFFEE_URL: &str = "https://buymeacoffee.com/Cukkoo";

// Motion system (seconds). egui only repaints while an animation is in flight,
// so an idle window stays at zero CPU.
const ANIM_FAST: f32 = 0.14;
const ANIM_MED: f32 = 0.24;
const ANIM_VIEW: f32 = 0.34;
const CARD_STAGGER: f64 = 0.045;
/// Frame interval for long-running busy indicators (spinner, shimmer, progress).
/// Without a cap they redraw at the monitor's refresh rate (144+ Hz), which costs
/// more CPU/GPU than the scan itself.
const BUSY_FRAME: std::time::Duration = std::time::Duration::from_millis(220);

/// Messages from the lost-partition search thread.
enum PartEvent {
    Progress(f32, usize),
    Done(Vec<FoundPartition>),
    Failed(String),
}

/// Messages from the disk imaging thread.
enum ImgEvent {
    Progress(ImageProgress),
    Done(ImageSummary),
    Failed(String),
}

/// Which long-running job the scanning view is currently showing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BusyTask {
    Scan,
    PartitionSearch,
    Imaging,
}

/// Results table column used for sorting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Date,
    Health,
    Source,
    Path,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewKind {
    Home,
    Scanning,
    Results,
    Hex,
}

enum PreviewData {
    None,
    /// Being read / decoded on a background thread.
    Loading,
    Image {
        texture: TextureHandle,
        dims: (u32, u32),
    },
    Text {
        text: String,
    },
    Hex {
        hex: String,
    },
    Error(String),
}

/// What the preview thread hands back; the texture is made on the UI thread.
enum PreviewResult {
    Image {
        image: egui::ColorImage,
        dims: (u32, u32),
    },
    Text(String),
    Hex(String),
    Error(String),
}

/// Reads and decodes a preview off the UI thread, so a slow or failing disk
/// cannot freeze the window.
fn build_preview(reader: &dyn BlockDevice, entry: &RecoveredEntry) -> PreviewResult {
    const MAX_IMAGE: u64 = 16 * 1024 * 1024;
    let is_img = matches!(
        entry.ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"
    );
    let max_read = if is_img {
        MAX_IMAGE as usize
    } else {
        16 * 1024
    };

    let bytes = match read_entry_bytes(reader, entry, max_read) {
        Ok(b) => b,
        Err(e) => return PreviewResult::Error(e.to_string()),
    };
    if is_img && !bytes.is_empty() && entry.size <= MAX_IMAGE {
        if let Ok(img) = image::load_from_memory(&bytes) {
            // Original size is shown; the texture is a thumbnail (the drawer draws it
            // at most a few hundred pixels wide, and GPUs cap texture sizes).
            let dims = (img.width(), img.height());
            let img = if dims.0 > 1024 || dims.1 > 1024 {
                img.thumbnail(1024, 1024)
            } else {
                img
            };
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let image =
                egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
            return PreviewResult::Image { image, dims };
        }
    }

    let is_text_ext = matches!(
        entry.ext.as_str(),
        "txt"
            | "json"
            | "md"
            | "log"
            | "ini"
            | "cfg"
            | "conf"
            | "xml"
            | "csv"
            | "yaml"
            | "yml"
            | "toml"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "cs"
            | "gd"
            | "html"
            | "css"
            | "sql"
    );
    if is_text_ext
        || (!bytes.is_empty()
            && bytes
                .iter()
                .take(256)
                .all(|&b| b == 9 || b == 10 || b == 13 || (0x20..0x7F).contains(&b)))
    {
        if let Ok(s) = std::str::from_utf8(&bytes) {
            return PreviewResult::Text(s.chars().take(4000).collect());
        }
    }
    PreviewResult::Hex(format_hex_dump(&bytes[..bytes.len().min(512)]))
}

pub struct OpenRecoverApp {
    lang: Lang,
    is_admin: bool,
    elevate_failed: bool,
    show_home: bool,
    show_folder_tree: bool,
    /// Results as a grid of thumbnails instead of the table.
    grid_view: bool,
    thumbs: Option<ThumbLoader>,
    pending_auto_scan: bool,
    pending_preview_first: bool,

    devices: Vec<DeviceInfo>,
    /// The source the results came from; the one chosen on the home screen
    /// can be another.
    scanned: Option<DeviceInfo>,
    selected_device_idx: Option<usize>,
    show_physical_disks: bool,
    scan_mode: ScanMode,
    /// List live files too (lost / RAW partitions).
    include_existing: bool,
    /// Kinds of files the deep scan looks for (never empty).
    carve_categories: Vec<FileCategory>,
    free_space_only: bool,
    index_names: bool,
    /// Also search the whole volume for records from before a format.
    old_records: bool,

    // Scan state
    scanning: bool,
    scan_cancel: Arc<AtomicBool>,
    /// Set by the scan thread when it has returned (and saved its progress).
    scan_done: Arc<AtomicBool>,
    scan_rx: Option<mpsc::Receiver<ScanEvent>>,
    /// Where interrupted deep scans are saved so they can be continued.
    resume_dir: Option<PathBuf>,
    /// An unfinished scan of the chosen source: continue it or start over?
    resume_offer: Option<(DeviceInfo, resume::CheckpointInfo)>,
    scan_stage: String,
    scan_fraction: f32,
    scan_found: usize,
    scan_detail: String,
    scan_elapsed: Option<f64>,
    scan_warnings: Vec<String>,
    scan_error: Option<String>,

    // Results & filtering
    active_reader: Option<Arc<dyn BlockDevice>>,
    /// The read-only disk viewer, while it is open.
    hex: Option<hexview::HexViewer>,
    /// The "Virtual RAID" window, while it is open.
    raid_dialog: Option<raid::RaidDialog>,
    /// The "Unlock BitLocker" window, while it is open.
    bitlocker_dialog: Option<bitlocker::BitLockerDialog>,
    entries: Vec<RecoveredEntry>,
    selected: Vec<bool>,
    folder_tree: FolderNode,
    active_folder_filter: Option<String>,
    search_query: String,
    category_filter: FileCategory,
    hide_trimmed: bool,
    filtered_indices: Vec<usize>,
    filters_dirty: bool,

    // Selection stats
    selected_count: usize,
    selected_bytes: u64,

    // Preview state
    focused_entry_idx: Option<usize>,
    preview: PreviewData,
    /// Result of the newest preview request (older ones are dropped with their channel).
    preview_rx: Option<mpsc::Receiver<(u64, PreviewResult)>>,
    preview_entry_id: u64,

    // Recovery state
    dest_dir: String,
    separate_trimmed: bool,
    verify_recovered: bool,
    recovering: bool,
    recover_cancel: Arc<AtomicBool>,
    recover_rx: Option<mpsc::Receiver<RecoverEvent>>,
    recover_done: usize,
    recover_total: usize,
    recover_bytes: u64,
    recover_current: String,
    recover_summary: Option<RecoverSummary>,
    recover_error: Option<String>,

    // Motion state
    view_kind: ViewKind,
    view_changed_at: f64,
    card_slot: usize,
    preview_changed_at: f64,
    filters_changed_at: f64,
    drawer_last_idx: Option<usize>,

    // (source id, destination) -> "would overwrite the source" verdict
    same_vol_cache: Option<(String, String, WriteRisk)>,

    /// Per source id: whether it wipes deleted data (asking opens the drive).
    trim_cache: HashMap<String, bool>,
    /// Scan and recover with few threads.
    low_power: bool,
    /// Remaining-time estimate of the running task.
    eta: Eta,

    /// Where the current scan saves its progress (`None`: it doesn't).
    scan_resume_dir: Option<PathBuf>,
    /// Source waiting for a checkpoint folder on another drive, and whether
    /// the last pick was refused.
    resume_dir_offer: Option<(DeviceInfo, bool)>,
    /// Language picked while the app folder was protected; saved on exit.
    pending_language: Option<Lang>,

    // Lost partition search: progress channel and the disk being searched
    part_rx: Option<mpsc::Receiver<PartEvent>>,
    part_parent: Option<DeviceInfo>,
    home_notice: Option<String>,

    // Disk imaging: progress channel and the image being written
    img_rx: Option<mpsc::Receiver<ImgEvent>>,
    img_out: Option<PathBuf>,
    /// Bytes that could not be read so far, for the imaging view.
    img_bad_bytes: u64,
    busy_task: BusyTask,

    // Folder picked with "Scan a Folder": applied as the folder filter once the scan ends
    pending_folder: Option<String>,

    // Width the top bar's right-hand buttons used last frame
    top_right_width: f32,

    // Results table sort: (column, descending)
    sort: Option<(SortKey, bool)>,
    // Local time offset for the "Modified" column
    utc_offset: i64,
    /// Shadow copy listing running in the background (it starts PowerShell).
    shadow_rx: Option<mpsc::Receiver<Vec<ShadowCopy>>>,
    /// A volume Windows won't read directly, waiting for the user to allow a
    /// temporary shadow copy of it.
    snapshot_offer: Option<DeviceInfo>,
    snapshot_rx: Option<SnapshotResult>,
    /// Report of the crash that ended the previous run, until dismissed.
    crash_report: Option<String>,
    crash_copied: bool,
}

/// Result of taking a temporary shadow copy: the source to scan, or the
/// volume and why it failed.
type SnapshotResult = mpsc::Receiver<Result<DeviceInfo, (DeviceInfo, std::io::Error)>>;

impl OpenRecoverApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        fonts::install(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx);

        let mut devices = enumerate_devices();
        let mut selected_idx = devices
            .iter()
            .position(|d| d.is_removable && !d.is_physical_partition)
            .or_else(|| (!devices.is_empty()).then_some(0));

        let mut pending_auto_scan = false;
        let mut pending_preview_first = false;
        // Saved choice, else the OS UI language, else English; `--en` / `--lang=xx` override it.
        let mut initial_lang = i18n::initial_language();
        let mut initial_mode = ScanMode::QuickTree;
        for arg in std::env::args().skip(1) {
            if arg == "--scan" {
                pending_auto_scan = true;
            } else if arg == "--preview-first" {
                pending_preview_first = true;
            } else if arg == "--en" {
                initial_lang = Lang::En;
            } else if let Some(lang) = arg.strip_prefix("--lang=").and_then(Lang::from_tag) {
                initial_lang = lang;
            } else if arg == "--deep" {
                initial_mode = ScanMode::DeepCarve;
            } else if arg == "--combined" {
                initial_mode = ScanMode::Combined;
            } else if !arg.starts_with("--") {
                let p = PathBuf::from(&arg);
                if p.exists() && p.is_file() {
                    if let Ok(imgs) = inspect_image_file(&p) {
                        if !imgs.is_empty() {
                            let first_new = devices.len();
                            devices.extend(imgs);
                            selected_idx = Some(first_new);
                        }
                    }
                }
            }
        }

        // Old checkpoints go; a scan left unfinished is pointed out on the home screen.
        let resume_dir = resume::state_dir();
        let home_notice = resume_dir.as_deref().and_then(|dir| {
            resume::cleanup_old(dir, resume::MAX_AGE);
            let c = resume::list(dir).into_iter().next()?;
            Some(initial_lang.resume_home_notice(&c.device_name, resume::percent(c.fraction)))
        });

        Self {
            lang: initial_lang,
            is_admin: is_elevated(),
            elevate_failed: false,
            show_home: true,
            show_folder_tree: true,
            grid_view: false,
            thumbs: None,
            pending_auto_scan,
            pending_preview_first,

            devices,
            scanned: None,
            selected_device_idx: selected_idx,
            show_physical_disks: false,
            scan_mode: initial_mode,
            include_existing: false,
            carve_categories: FileCategory::CARVABLE.to_vec(),
            free_space_only: false,
            index_names: false,
            old_records: false,

            scanning: false,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            scan_done: Arc::new(AtomicBool::new(true)),
            scan_rx: None,
            resume_dir,
            resume_offer: None,
            scan_stage: String::new(),
            scan_fraction: 0.0,
            scan_found: 0,
            scan_detail: String::new(),
            scan_elapsed: None,
            scan_warnings: Vec::new(),
            scan_error: None,

            active_reader: None,
            hex: None,
            raid_dialog: None,
            bitlocker_dialog: None,
            entries: Vec::new(),
            selected: Vec::new(),
            folder_tree: FolderNode::new("Root".to_string(), String::new()),
            active_folder_filter: None,
            search_query: String::new(),
            category_filter: FileCategory::All,
            hide_trimmed: false,
            filtered_indices: Vec::new(),
            filters_dirty: false,

            selected_count: 0,
            selected_bytes: 0,

            focused_entry_idx: None,
            preview: PreviewData::None,
            preview_rx: None,
            preview_entry_id: 0,

            dest_dir: String::new(),
            separate_trimmed: true,
            verify_recovered: true,
            recovering: false,
            recover_cancel: Arc::new(AtomicBool::new(false)),
            recover_rx: None,
            recover_done: 0,
            recover_total: 0,
            recover_bytes: 0,
            recover_current: String::new(),
            recover_summary: None,
            recover_error: None,

            view_kind: ViewKind::Home,
            view_changed_at: 0.0,
            card_slot: 0,
            preview_changed_at: 0.0,
            filters_changed_at: f64::NEG_INFINITY,
            drawer_last_idx: None,
            same_vol_cache: None,
            trim_cache: HashMap::new(),
            low_power: false,
            eta: Eta::default(),
            scan_resume_dir: None,
            resume_dir_offer: None,
            pending_language: None,
            sort: None,
            top_right_width: 480.0,
            pending_folder: None,
            part_rx: None,
            part_parent: None,
            home_notice,
            img_rx: None,
            img_out: None,
            img_bad_bytes: 0,
            busy_task: BusyTask::Scan,
            utc_offset: local_utc_offset_secs(),
            shadow_rx: list_shadows_in_background(&cc.egui_ctx),
            snapshot_offer: None,
            snapshot_rx: None,
            crash_report: crash::take_report(),
            crash_copied: false,
        }
    }
}

/// Asks before writing somewhere that cannot be proven to be another drive.
fn confirm_unknown_drive(lang: Lang) -> bool {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("OpenRecover")
        .set_description(format!(
            "{}\n\n{}",
            lang.unknown_drive_warning(),
            lang.write_anyway_question()
        ))
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

impl eframe::App for OpenRecoverApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Closing during a scan: let it save where it got to (a few seconds at most).
        if self.scanning && !self.scan_done.load(Ordering::Acquire) {
            self.scan_cancel.store(true, Ordering::Relaxed);
            for _ in 0..80 {
                if self.scan_done.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        // Closing during a recovery: the file being written is marked as cut off.
        if let Some(rx) = self.recover_rx.take().filter(|_| self.recovering) {
            self.recover_cancel.store(true, Ordering::Relaxed);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
                if !matches!(rx.recv_timeout(left), Ok(RecoverEvent::Progress { .. })) {
                    break;
                }
            }
        }
        // One being made is only known when it is done.
        if let Some(rx) = self.snapshot_rx.take() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(20));
        }
        // Temporary shadow copies taken for BitLocker volumes are ours to remove.
        shadow::delete_temp_snapshots();
        // Held back while the app folder shared a volume with a scanned source.
        if let Some(lang) = self.pending_language.take() {
            i18n::save_language(lang);
        }
        crash::flush_held();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        #[cfg(debug_assertions)]
        crash::debug_trigger(ctx);
        if self.pending_auto_scan {
            self.pending_auto_scan = false;
            self.start_scan(ctx);
        }
        self.poll_scan();
        self.poll_recovery();
        self.poll_partition_search();
        self.poll_imaging();
        self.poll_preview(ctx);
        self.poll_shadows();
        self.poll_snapshot(ctx);
        self.render_snapshot_offer(ctx);
        self.render_resume_offer(ctx);
        self.render_resume_dir_offer(ctx);
        self.render_raid_dialog(ctx);
        self.render_bitlocker_dialog(ctx);
        if self.scanning || self.recovering || self.snapshot_rx.is_some() {
            // Single, capped heartbeat that drives progress polling and all busy animations.
            ctx.request_repaint_after(BUSY_FRAME);
        }
        if self.filters_dirty {
            self.apply_filters();
            self.filters_changed_at = ctx.input(|i| i.time);
        }
        if self.pending_preview_first && !self.scanning && !self.entries.is_empty() {
            self.pending_preview_first = false;
            let pick = self
                .entries
                .iter()
                .position(|e| matches!(e.ext.as_str(), "png" | "jpg" | "jpeg"))
                .unwrap_or(0);
            if let Some(slot) = self.selected.get_mut(pick) {
                *slot = true;
                self.recompute_selection_stats();
            }
            self.load_preview(ctx, pick);
        }

        // 1. MINIMALIST TOP APP BAR
        self.render_top_bar(ui, ctx);

        let view = if self.scanning {
            ViewKind::Scanning
        } else if self.hex.is_some() {
            ViewKind::Hex
        } else if self.show_home {
            ViewKind::Home
        } else {
            ViewKind::Results
        };
        if view != self.view_kind {
            self.view_kind = view;
            self.view_changed_at = ctx.input(|i| i.time);
        }

        // 2. BOTTOM ACTION BAR (slides up in Results Explorer when files exist)
        let mut bottom_open = view == ViewKind::Results && !self.entries.is_empty();
        self.render_bottom_bar(ui, ctx, &mut bottom_open);

        // 3. CONTEXTUAL RIGHT PREVIEW DRAWER (slides in when user selects a file row)
        let mut drawer_open = view == ViewKind::Results && self.focused_entry_idx.is_some();
        self.render_preview_drawer(ui, &mut drawer_open);
        if !drawer_open && self.focused_entry_idx.is_some() && view == ViewKind::Results {
            // Dragged shut by the user.
            self.focused_entry_idx = None;
        }

        // 4. MAIN CANVAS: HOME / SCANNING / RESULTS (fades + rises in on every view switch)
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::symmetric(18, 14)),
            )
            .show(ui, |ui| {
                let enter = time_progress(ctx, self.view_changed_at, ANIM_VIEW);
                if enter < 1.0 {
                    ui.multiply_opacity(enter);
                    ui.add_space((1.0 - enter) * 16.0);
                }
                if self.scanning {
                    self.render_scanning_view(ui);
                } else if self.hex.is_some() {
                    self.render_hex_view(ui, ctx);
                } else if self.show_home {
                    self.render_home_view(ui, ctx);
                } else {
                    self.render_results_view(ui, ctx);
                }
            });
    }
}

/// Full photo decode for "Verify" (the CLI only checks photo structure, so
/// it doesn't carry the decoders).
fn decode_image_fully(path: &std::path::Path) -> Result<(), String> {
    image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Lists shadow copies on a worker thread (PowerShell takes a second or two).
/// Needs administrator rights; without them there is nothing to list.
fn list_shadows_in_background(ctx: &egui::Context) -> Option<mpsc::Receiver<Vec<ShadowCopy>>> {
    if !is_elevated() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(shadow::list_shadow_copies());
        ctx.request_repaint();
    });
    Some(rx)
}

/// A whole disk (not a volume or partition): the only source whose partition
/// table means anything.
fn is_whole_disk(dev: &DeviceInfo) -> bool {
    dev.is_physical_partition
        && dev.base_offset == 0
        && !dev.id.starts_with("lost:")
        && shadow::origin_root(dev).is_none()
}

fn short_device_title(dev: &DeviceInfo) -> String {
    let Some(mp) = &dev.mount_point else {
        return dev.display_name.clone();
    };
    // An unlocked copy sits next to the locked drive: tell them apart.
    let unlocked = if dev.id.starts_with("bitlocker:") {
        "BitLocker: "
    } else {
        ""
    };
    let drive = mp.trim_end_matches('\\');
    if !dev.volume_label.is_empty() {
        return format!("{unlocked}{drive}  {}", dev.volume_label);
    }
    if let (Some(l), Some(r)) = (dev.display_name.find('('), dev.display_name.find(')')) {
        if r > l + 1 {
            return format!("{unlocked}{drive}  {}", &dev.display_name[l + 1..r]);
        }
    }
    format!("{unlocked}{drive}")
}

/// Opens a file or folder in the program the system has for it.
fn open_with_system(path: &std::path::Path) {
    let opener = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join("explorer.exe")
    } else {
        PathBuf::from("xdg-open")
    };
    let _ = std::process::Command::new(opener).arg(path).spawn();
}

/// `short_device_title` cut to `max` characters with an ellipsis, for pills
/// that share a row with buttons (found partitions have very long names).
fn compact_title(dev: &DeviceInfo, max: usize) -> String {
    let full = short_device_title(dev);
    if full.chars().count() <= max {
        return full;
    }
    let cut: String = full.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Short, file-name-safe stem for default save names: the volume label, the
/// drive letter, or the display name up to its first " (".
fn file_stem(dev: &DeviceInfo) -> String {
    let base = if !dev.volume_label.is_empty() {
        dev.volume_label.clone()
    } else if let Some(mp) = &dev.mount_point {
        mp.trim_end_matches(['\\', ':']).to_string()
    } else {
        dev.display_name
            .split(" (")
            .next()
            .unwrap_or(&dev.display_name)
            .to_string()
    };
    let stem: String = crate::core::recover::sanitize_component(&base)
        .replace([' ', '@'], "_")
        .chars()
        .take(40)
        .collect();
    let stem = stem.trim_matches(['_', '.']).replace("__", "_");
    if stem.is_empty() {
        "openrecover".to_string()
    } else {
        stem
    }
}

/// "The app closed unexpectedly last time". The report only leaves through the
/// clipboard, and the link carries none of it. Returns true when dismissed.
fn crash_notice(
    ui: &mut egui::Ui,
    lang: Lang,
    report: &str,
    copied: &mut bool,
    width: f32,
) -> bool {
    let mut dismissed = false;
    egui::Frame::NONE
        .fill(RED_SOFT)
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(239, 68, 68, 90),
        ))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width((width - 28.0).max(120.0));
            ui.label(
                RichText::new(lang.crash_notice_title())
                    .size(13.0)
                    .strong()
                    .color(RED),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(lang.crash_notice_body())
                    .size(12.0)
                    .color(TEXT_SEC),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let copy_label = if *copied {
                    lang.btn_report_copied()
                } else {
                    lang.btn_copy_report()
                };
                if subtle_button(ui, copy_label).clicked() {
                    ui.ctx().copy_text(report.to_string());
                    *copied = true;
                }
                if subtle_button(ui, lang.btn_github_issues()).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(crash::ISSUES_URL));
                }
                if subtle_button(ui, lang.btn_dismiss()).clicked() {
                    dismissed = true;
                }
            });
        });
    dismissed
}

fn format_hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(8).enumerate() {
        out.push_str(&format!("{:04X}: ", row * 8));
        for b in chunk {
            out.push_str(&format!("{:02X} ", b));
        }
        for _ in chunk.len()..8 {
            out.push_str("   ");
        }
        out.push(' ');
        for &b in chunk {
            let c = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            out.push(c);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str, path: &str, bus_kind: BusKind, total_bytes: u64) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            display_name: id.into(),
            mount_point: None,
            volume_label: String::new(),
            fs_kind: crate::core::types::FileSystemKind::Ntfs,
            bus_kind,
            is_removable: false,
            is_physical_partition: false,
            total_bytes,
            free_bytes: 0,
            sector_size: 512,
            base_offset: 0,
            part_length: 0,
            raw_device_path: path.into(),
            physical_disk_number: None,
        }
    }

    #[test]
    fn refreshing_keeps_what_the_user_added() {
        let usb = |id: &str, path: &str| source(id, path, BusKind::Usb, 1);
        let old = vec![
            usb("vol:C:", "c"),
            usb("vol:E:", "e"),
            source("img:a.img:0", "a.img", BusKind::ImageFile, 1),
            source("raid1:x,y", "raid1:x,y", BusKind::Virtual, 1),
            usb("lost:raid1:x,y:512", "raid1:x,y"),
            usb("bitlocker:vol:C:", "c"),
            usb("lost:vol:C::512", "c"),
            usb("bitlocker:vol:E:", "e"),
            usb(r"vss:C:\|copy1", "copy1"),
        ];
        // The stick at E: is gone.
        let now = scan::with_added_sources(vec![usb("vol:C:", "c"), usb("vol:F:", "f")], old);
        let ids: Vec<&str> = now.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "vol:C:",
                "vol:F:",
                "img:a.img:0",
                "raid1:x,y",
                "lost:raid1:x,y:512",
                "bitlocker:vol:C:",
                "lost:vol:C::512",
                r"vss:C:\|copy1"
            ]
        );
    }

    #[test]
    fn another_drive_under_the_same_letter_is_noticed() {
        let now = [source("vol:E:", "e", BusKind::Usb, 8 << 30)];
        let took =
            |id: &str, size| scan::took_its_place(&source(id, "e", BusKind::Usb, size), &now);
        assert!(took("vol:E:", 16 << 30));
        assert!(!took("vol:E:", 8 << 30));
        assert!(!took("vol:F:", 16 << 30));
    }

    #[test]
    fn a_worker_that_dies_is_noticed() {
        let (tx, rx) = mpsc::channel();
        tx.send(1).unwrap();
        assert_eq!(scan::drain(&rx), (vec![1], false));
        tx.send(2).unwrap();
        drop(tx);
        assert_eq!(scan::drain(&rx), (vec![2], true));
    }

    /// Drives the crash notice without a window, so no real clipboard or
    /// browser is touched: egui only reports what it would have done.
    #[test]
    fn crash_notice_copies_the_report_links_the_issues_and_goes_away() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts::definitions());
        ctx.enable_accesskit();
        let mut copied = false;
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(900.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut dismissed = false;
            let mut out = ctx.run_ui(input, |ui| {
                dismissed |= crash_notice(ui, Lang::En, "REPORT", &mut copied, 860.0);
            });
            out.textures_delta.clear();
            (out.platform_output, dismissed)
        };
        // Moves to the button with this label and clicks it.
        let mut click = |label: &str| {
            let tree = frame(Vec::new()).0.accesskit_update.expect("widget tree");
            let bounds = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("no button {label:?}"));
            let pos = egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            );
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(vec![button(false)])
        };

        let (out, dismissed) = click(Lang::En.btn_copy_report());
        assert!(!dismissed);
        assert!(matches!(
            out.commands.as_slice(),
            [egui::OutputCommand::CopyText(text)] if text == "REPORT"
        ));
        let (out, dismissed) = click(Lang::En.btn_github_issues());
        assert!(!dismissed);
        assert!(matches!(
            out.commands.as_slice(),
            [egui::OutputCommand::OpenUrl(open)] if open.url == crash::ISSUES_URL
        ));
        assert!(click(Lang::En.btn_dismiss()).1);
        assert!(copied);
    }
}
