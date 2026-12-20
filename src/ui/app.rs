use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, TextureHandle, Vec2};
use egui_extras::{Column, TableBuilder};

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

    // (source index, destination) -> "would overwrite the source" verdict
    same_vol_cache: Option<(Option<usize>, String, WriteRisk)>,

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

    /// Adds the shadow copies once the background listing is done, keeping the
    /// selected source selected.
    fn poll_shadows(&mut self) {
        let Some(rx) = &self.shadow_rx else {
            return;
        };
        let Ok(found) = rx.try_recv() else {
            return;
        };
        self.shadow_rx = None;
        let selected_id = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .map(|d| d.id.clone());
        self.devices.retain(|d| shadow::origin_root(d).is_none());
        let extra = shadow::as_devices(&found, &self.devices);
        self.devices.extend(extra);
        if let Some(id) = selected_id {
            self.selected_device_idx = self
                .devices
                .iter()
                .position(|d| d.id == id)
                .or((!self.devices.is_empty()).then_some(0));
        }
    }

    fn refresh_devices(&mut self, ctx: &egui::Context) {
        let images: Vec<DeviceInfo> = self
            .devices
            .iter()
            .filter(|d| d.bus_kind == BusKind::ImageFile)
            .cloned()
            .collect();
        self.devices = enumerate_devices();
        self.devices.extend(images);
        if self.shadow_rx.is_none() {
            self.shadow_rx = list_shadows_in_background(ctx);
        }
        if self
            .selected_device_idx
            .is_none_or(|i| i >= self.devices.len())
        {
            self.selected_device_idx = (!self.devices.is_empty()).then_some(0);
        }
    }

    fn open_image_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Disk Images", &["img", "dd", "raw", "bin"])
            .pick_file()
        {
            if let Ok(imgs) = inspect_image_file(&path) {
                let first_new = self.devices.len();
                self.devices.extend(imgs);
                if first_new < self.devices.len() {
                    self.selected_device_idx = Some(first_new);
                    self.show_home = true;
                }
            }
        }
    }

    /// Whether the selected source wipes the data of deleted files.
    fn selected_source_trims(&mut self) -> bool {
        let Some(device) = self.selected_device_idx.and_then(|i| self.devices.get(i)) else {
            return false;
        };
        if let Some(&trims) = self.trim_cache.get(&device.id) {
            return trims;
        }
        let trims = trims_deleted_data(device);
        self.trim_cache.insert(device.id.clone(), trims);
        trims
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let Some(dev_idx) = self.selected_device_idx else {
            return;
        };
        let device = self.devices[dev_idx].clone();
        // Windows may refuse raw reads of a (BitLocker) volume; a shadow copy
        // of it still reads. Ask before making one.
        if shadow::origin_root(&device).is_none() && volume_read_blocked(&device) {
            self.snapshot_offer = Some(device);
            return;
        }
        self.begin_scan(ctx, device);
    }

    /// Starts the scan, after asking whether to continue an unfinished one of
    /// the same source, mode and settings.
    fn begin_scan(&mut self, ctx: &egui::Context, device: DeviceInfo) {
        Self::guard_app_dir(&device);
        let keeps_progress =
            self.scan_mode != ScanMode::QuickTree && resume::checkpointable(&device);
        self.scan_resume_dir = self.resume_dir.clone();
        if keeps_progress {
            if let Some(dir) = &self.resume_dir {
                if write_risk(&device, dir) != WriteRisk::Safe {
                    self.scan_resume_dir = None;
                    self.resume_dir_offer = Some((device, false));
                    return;
                }
            }
        }
        self.offer_resume_or_start(ctx, device);
    }

    /// Once a source shares the app folder's volume, nothing more is written there.
    fn guard_app_dir(device: &DeviceInfo) {
        if resume::app_dir().is_some_and(|d| write_risk(device, &d) != WriteRisk::Safe) {
            crash::protect_app_dir();
        }
    }

    /// Whether a file may be written at `path` while recovering from `device`:
    /// refused on the source, asked about when that cannot be told.
    fn may_write(&mut self, device: &DeviceInfo, path: &std::path::Path) -> bool {
        match write_risk(device, path) {
            WriteRisk::Safe => true,
            WriteRisk::SourceVolume => {
                self.home_notice = Some(self.lang.write_refused().to_string());
                false
            }
            WriteRisk::Unknown => confirm_unknown_drive(self.lang),
        }
    }

    /// Shown when the usual checkpoint folder is on the drive being scanned.
    fn render_resume_dir_offer(&mut self, ctx: &egui::Context) {
        let Some((_, refused)) = &self.resume_dir_offer else {
            return;
        };
        let refused = *refused;
        let (mut choose, mut skip, mut cancel) = (false, false, false);
        egui::Window::new(self.lang.resume_unsafe_title())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(
                    RichText::new(self.lang.resume_unsafe_body())
                        .size(12.5)
                        .color(TEXT_SEC),
                );
                if refused {
                    ui.add_space(6.0);
                    ui.colored_label(RED, self.lang.resume_folder_on_source());
                }
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_cta_button(
                        ui,
                        true,
                        self.lang.resume_choose_folder(),
                        ACCENT,
                        Vec2::new(300.0, 34.0),
                    )
                    .clicked()
                    {
                        choose = true;
                    }
                    if subtle_button(ui, self.lang.resume_without_saving()).clicked() {
                        skip = true;
                    }
                    if subtle_button(ui, self.lang.resume_cancel()).clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.resume_dir_offer = None;
        } else if skip {
            if let Some((device, _)) = self.resume_dir_offer.take() {
                self.start_scan_on(ctx, device, false);
            }
        } else if choose {
            let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                return;
            };
            let Some((device, _)) = self.resume_dir_offer.take() else {
                return;
            };
            match write_risk(&device, &folder) {
                WriteRisk::SourceVolume => self.resume_dir_offer = Some((device, true)),
                WriteRisk::Unknown if !confirm_unknown_drive(self.lang) => {
                    self.resume_dir_offer = Some((device, false));
                }
                _ => {
                    self.scan_resume_dir = Some(resume::chosen_dir(&folder));
                    self.offer_resume_or_start(ctx, device);
                }
            }
        }
    }

    fn offer_resume_or_start(&mut self, ctx: &egui::Context, device: DeviceInfo) {
        if let Some(dir) = &self.scan_resume_dir {
            let found = resume::probe(dir, &device, self.scan_mode, &self.scan_options());
            if let Some(info) = found {
                self.resume_offer = Some((device, info));
                return;
            }
        }
        self.start_scan_on(ctx, device, false);
    }

    /// The question shown when an unfinished scan of the source exists.
    fn render_resume_offer(&mut self, ctx: &egui::Context) {
        let Some((_, info)) = &self.resume_offer else {
            return;
        };
        let (percent, found) = (resume::percent(info.fraction), info.found);
        let saved = format_date(info.saved_unix as i64, self.utc_offset);
        let body = self
            .lang
            .resume_body(&info.device_name, percent, found, &saved);
        let (mut cont, mut over, mut cancel) = (false, false, false);
        egui::Window::new(self.lang.resume_title())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new(body).size(12.5).color(TEXT_SEC));
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_cta_button(
                        ui,
                        true,
                        &self.lang.resume_continue(percent, found),
                        ACCENT,
                        Vec2::new(300.0, 34.0),
                    )
                    .clicked()
                    {
                        cont = true;
                    }
                    if subtle_button(ui, self.lang.resume_start_over()).clicked() {
                        over = true;
                    }
                    if subtle_button(ui, self.lang.resume_cancel()).clicked() {
                        cancel = true;
                    }
                });
            });
        if cont || over {
            if let Some((device, info)) = self.resume_offer.take() {
                if over {
                    info.discard();
                }
                self.start_scan_on(ctx, device, cont);
            }
        } else if cancel {
            self.resume_offer = None;
        }
    }

    /// Takes the temporary shadow copy the user agreed to, on a worker
    /// thread (it takes a few seconds), then scans it.
    fn accept_snapshot_offer(&mut self, ctx: &egui::Context) {
        let Some(device) = self.snapshot_offer.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.snapshot_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(shadow::snapshot_for_scan(&device).map_err(|e| (device, e)));
            ctx.request_repaint();
        });
    }

    fn poll_snapshot(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.snapshot_rx else {
            return;
        };
        let Ok(result) = rx.try_recv() else {
            return;
        };
        self.snapshot_rx = None;
        match result {
            Ok(snap) => self.start_scan_on(ctx, snap, false),
            Err((device, e)) => {
                self.scan_error = Some(self.lang.volume_blocked_failed(
                    device.mount_point.as_deref().unwrap_or(""),
                    &e.to_string(),
                ));
            }
        }
    }

    /// The question shown when a volume can't be read directly.
    fn render_snapshot_offer(&mut self, ctx: &egui::Context) {
        let busy = self.snapshot_rx.is_some();
        let Some(drive) = self
            .snapshot_offer
            .as_ref()
            .map(|d| d.mount_point.clone().unwrap_or_default())
            .or_else(|| busy.then(String::new))
        else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        egui::Window::new(self.lang.volume_blocked_title())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                if busy {
                    ui.horizontal(|ui| {
                        busy_spinner(ui, 16.0, ACCENT);
                        ui.label(self.lang.volume_blocked_working());
                    });
                    return;
                }
                ui.label(
                    RichText::new(self.lang.volume_blocked_body(&drive))
                        .size(12.5)
                        .color(TEXT_SEC),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if primary_cta_button(
                        ui,
                        true,
                        self.lang.volume_blocked_accept(),
                        ACCENT,
                        Vec2::new(250.0, 34.0),
                    )
                    .clicked()
                    {
                        accept = true;
                    }
                    if subtle_button(ui, self.lang.volume_blocked_cancel()).clicked() {
                        cancel = true;
                    }
                });
            });
        if accept {
            self.accept_snapshot_offer(ctx);
        } else if cancel {
            if let Some(d) = self.snapshot_offer.take() {
                self.scan_error = Some(self.lang.volume_blocked_failed(
                    d.mount_point.as_deref().unwrap_or(""),
                    self.lang.volume_blocked_declined(),
                ));
            }
        }
    }

    fn scan_options(&self) -> ScanOptions {
        ScanOptions {
            include_existing: self.include_existing,
            carve_categories: (self.carve_categories.len() < FileCategory::CARVABLE.len())
                .then(|| self.carve_categories.clone()),
            free_space_only: self.free_space_only && self.scan_mode != ScanMode::QuickTree,
            index_names: self.index_names && self.scan_mode != ScanMode::DeepCarve,
            old_records: self.old_records && self.scan_mode != ScanMode::DeepCarve,
        }
    }

    /// Runs the scan on a worker thread. `resume`: continue the saved scan of
    /// this source instead of starting over.
    fn start_scan_on(&mut self, ctx: &egui::Context, device: DeviceInfo, resume: bool) {
        let mode = self.scan_mode;
        let opts = self.scan_options();
        Self::guard_app_dir(&device);
        let resume_cfg = self
            .scan_resume_dir
            .clone()
            .filter(|_| mode != ScanMode::QuickTree && resume::checkpointable(&device))
            .map(|dir| resume::ResumeConfig {
                dir,
                resume,
                interval: resume::DEFAULT_INTERVAL,
            });

        self.show_home = false;
        self.scanning = true;
        self.busy_task = BusyTask::Scan;
        // A folder filter only applies to the scan "Scan a Folder" starts right after.
        self.pending_folder = None;
        self.scan_error = None;
        self.home_notice = None;
        self.scan_warnings.clear();
        self.scan_elapsed = None;
        self.recover_summary = None;
        self.recover_error = None;
        self.scan_stage = self.lang.starting_stage().to_string();
        self.scan_fraction = 0.0;
        self.scan_found = 0;
        self.scan_detail.clear();
        self.entries.clear();
        self.thumbs = None;
        self.selected.clear();
        self.filtered_indices.clear();
        self.selected_count = 0;
        self.selected_bytes = 0;
        self.focused_entry_idx = None;
        self.drawer_last_idx = None;
        self.preview = PreviewData::None;
        self.preview_rx = None;
        self.active_folder_filter = None;

        self.active_reader = open_device_reader(&device).ok();

        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Arc::clone(&cancel);
        let done = Arc::new(AtomicBool::new(false));
        self.scan_done = Arc::clone(&done);
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        let ctx_clone = ctx.clone();

        std::thread::spawn(move || {
            // No per-event wake-up: the scanning view repaints at BUSY_FRAME pace and
            // drains the channel each frame. Only the final event wakes the UI.
            let final_ev = run_scan_resumable(
                &device,
                mode,
                &opts,
                resume_cfg.as_ref(),
                &cancel,
                &mut |ev| {
                    let _ = tx.send(ev);
                },
            );
            let _ = tx.send(final_ev);
            done.store(true, Ordering::Release);
            ctx_clone.request_repaint();
        });
    }

    /// Searches the selected disk / image for partitions missing from its
    /// partition table. Reuses the scanning view; results become new sources.
    fn start_partition_search(&mut self, ctx: &egui::Context) {
        let Some(dev_idx) = self.selected_device_idx else {
            return;
        };
        let device = self.devices[dev_idx].clone();
        Self::guard_app_dir(&device);
        self.part_parent = Some(device.clone());
        self.scanning = true;
        self.busy_task = BusyTask::PartitionSearch;
        self.scan_error = None;
        self.home_notice = None;
        self.scan_stage = "Lost Partition Search".to_string();
        self.scan_fraction = 0.0;
        self.scan_found = 0;
        self.scan_detail.clear();

        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        self.part_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let ev = match open_device_reader(&device) {
                Ok(dev) => {
                    let progress_tx = tx.clone();
                    match find_lost_partitions(dev.as_ref(), &cancel, &mut |frac, n| {
                        let _ = progress_tx.send(PartEvent::Progress(frac, n));
                    }) {
                        Ok(found) => PartEvent::Done(found),
                        Err(e) => PartEvent::Failed(e.to_string()),
                    }
                }
                Err(e) => PartEvent::Failed(e.to_string()),
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
    }

    fn poll_partition_search(&mut self) {
        let Some(rx) = self.part_rx.take() else {
            return;
        };
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                PartEvent::Progress(frac, n) => {
                    self.scan_fraction = frac;
                    self.scan_found = n;
                }
                PartEvent::Failed(err) => {
                    self.scan_error = Some(err);
                    finished = true;
                }
                PartEvent::Done(found) => {
                    if found.is_empty() {
                        self.scan_error = Some(self.lang.no_lost_partitions().to_string());
                    } else if let Some(parent) = &self.part_parent {
                        let first_new = self.devices.len();
                        self.devices.extend(as_devices_labeled(
                            parent,
                            &found,
                            self.lang.found_partition_label(),
                            self.lang.found_partition_from_backup(),
                        ));
                        self.selected_device_idx = Some(first_new);
                        self.show_physical_disks = true;
                        self.home_notice = Some(self.lang.partitions_found_notice(found.len()));
                    }
                    finished = true;
                }
            }
        }
        if finished {
            self.scanning = false;
            self.show_home = true;
        } else {
            self.part_rx = Some(rx);
        }
    }

    /// Saves the selected disk's partition layout (and any lost partitions a
    /// search found on it) to a `.txt` + `.bin` pair the user picks.
    fn save_partition_table(&mut self) {
        let Some(device) = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .cloned()
        else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Text", &["txt"])
            .set_file_name(format!("{}_partition_table.txt", file_stem(&device)))
            .save_file()
        else {
            return;
        };
        if !self.may_write(&device, &path) {
            return;
        }
        let prefix = format!("lost:{}:", device.id);
        let lost: Vec<FoundPartition> = self
            .devices
            .iter()
            .filter(|d| d.id.starts_with(&prefix))
            .map(|d| FoundPartition {
                offset: d.base_offset,
                size: d.part_length,
                fs_kind: d.fs_kind,
                from_backup: false,
            })
            .collect();
        let result = open_device_reader(&device).and_then(|dev| {
            crate::core::ptbackup::backup_partition_table(
                dev.as_ref(),
                &device.display_name,
                &lost,
                &path,
            )
        });
        self.home_notice = Some(match result {
            Ok(b) => self.lang.partition_table_saved(
                b.table,
                b.partitions,
                &b.report.display().to_string(),
                &b.sectors
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            Err(e) => self.lang.partition_table_failed(&e.to_string()),
        });
    }

    /// Copies the selected source into a new `.img` the user picks, then adds
    /// that image as a source so it can be scanned instead of the disk.
    fn start_imaging(&mut self, ctx: &egui::Context) {
        let Some(dev_idx) = self.selected_device_idx else {
            return;
        };
        let device = self.devices[dev_idx].clone();
        let default_name = format!("{}.img", file_stem(&device));
        let Some(out) = rfd::FileDialog::new()
            .add_filter("Disk image", &["img"])
            .set_file_name(default_name)
            .save_file()
        else {
            return;
        };
        Self::guard_app_dir(&device);
        if !self.may_write(&device, &out) {
            return;
        }
        // An existing image is continued if its map is there; otherwise never touched.
        if out.exists() && !map_path(&out).exists() {
            self.scan_error = Some(self.lang.img_exists_no_map(&out.display().to_string()));
            return;
        }

        self.scanning = true;
        self.busy_task = BusyTask::Imaging;
        self.scan_error = None;
        self.home_notice = None;
        self.scan_stage = "Imaging".to_string();
        self.scan_fraction = 0.0;
        self.scan_found = 0;
        self.scan_detail.clear();
        self.img_out = Some(out.clone());
        self.img_bad_bytes = 0;

        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        self.img_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let ev = match open_device_for_imaging(&device) {
                Ok(dev) => {
                    let progress_tx = tx.clone();
                    match create_image(
                        dev.as_ref(),
                        &out,
                        &ImageOptions::default(),
                        &cancel,
                        &mut |p| {
                            let _ = progress_tx.send(ImgEvent::Progress(p.clone()));
                        },
                    ) {
                        Ok(sum) => ImgEvent::Done(sum),
                        Err(e) => ImgEvent::Failed(e.to_string()),
                    }
                }
                Err(e) => ImgEvent::Failed(e.to_string()),
            };
            let _ = tx.send(ev);
            ctx.request_repaint();
        });
    }

    fn poll_imaging(&mut self) {
        let Some(rx) = self.img_rx.take() else {
            return;
        };
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                ImgEvent::Progress(p) => {
                    let handled = p.good_bytes + p.bad_bytes;
                    self.scan_fraction = handled as f32 / p.total_bytes.max(1) as f32;
                    self.img_bad_bytes = p.bad_bytes;
                    let pass = self.lang.img_pass_label(p.pass, p.retry_round, p.retries);
                    let size = format!(
                        "{} / {}",
                        format_bytes(p.good_bytes),
                        format_bytes(p.total_bytes)
                    );
                    let mut detail = self.lang.img_detail(
                        &pass,
                        &size,
                        &format_bytes(p.remaining_bytes),
                        &format_bytes(p.speed_bps as u64),
                    );
                    if p.resumed {
                        detail = format!(
                            "{} {}",
                            self.lang.img_resume_notice(&format_bytes(p.good_bytes)),
                            detail
                        );
                    }
                    self.scan_detail = detail;
                }
                ImgEvent::Failed(err) => {
                    self.scan_error = Some(err);
                    finished = true;
                }
                ImgEvent::Done(sum) => {
                    let out = self.img_out.clone().unwrap_or_default();
                    let first_new = self.devices.len();
                    if let Ok(imgs) = inspect_image_file(&out) {
                        self.devices.extend(imgs);
                        if self.devices.len() > first_new {
                            self.selected_device_idx = Some(first_new);
                        }
                    }
                    self.home_notice =
                        Some(self.lang.img_summary(&sum, &out.display().to_string()));
                    finished = true;
                }
            }
        }
        if finished {
            self.scanning = false;
            self.show_home = true;
        } else {
            self.img_rx = Some(rx);
        }
    }

    /// Saves the current results to a `.orscan` file the user picks.
    fn save_scan_dialog(&mut self) {
        let Some(device) = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .cloned()
        else {
            return;
        };
        let default_name = format!("{}_scan.orscan", file_stem(&device));
        let Some(path) = rfd::FileDialog::new()
            .add_filter("OpenRecover scan", &["orscan"])
            .set_file_name(default_name)
            .save_file()
        else {
            return;
        };
        if !self.may_write(&device, &path) {
            return;
        }
        let result = save_session(
            &path,
            &device,
            self.scan_elapsed.unwrap_or(0.0),
            &self.scan_warnings,
            &self.entries,
        );
        self.home_notice = Some(match result {
            Ok(()) => self.lang.scan_saved(&path.display().to_string()),
            Err(e) => self.lang.scan_save_failed(&e.to_string()),
        });
    }

    /// Opens a `.orscan` file and shows its results as if the scan just finished.
    fn open_scan_dialog(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("OpenRecover scan", &["orscan"])
            .pick_file()
        else {
            return;
        };
        let session = match load_session(&path) {
            Ok(s) => s,
            Err(e) => {
                self.scan_error = Some(self.lang.scan_open_failed(&e.to_string()));
                self.show_home = true;
                return;
            }
        };

        // Reuse the matching source if it is already listed, otherwise add it.
        let dev = session.device;
        Self::guard_app_dir(&dev);
        let idx = self
            .devices
            .iter()
            .position(|d| {
                d.raw_device_path == dev.raw_device_path
                    && d.base_offset == dev.base_offset
                    && d.part_length == dev.part_length
            })
            .unwrap_or_else(|| {
                self.devices.push(dev.clone());
                self.devices.len() - 1
            });
        self.selected_device_idx = Some(idx);

        self.active_reader = open_device_reader(&dev).ok();
        self.scan_warnings = session.warnings;
        if self.active_reader.is_none() {
            self.scan_warnings
                .push(self.lang.source_unavailable(&dev.display_name));
        }
        self.selected = vec![false; session.entries.len()];
        self.folder_tree = FolderNode::build(&session.entries);
        self.entries = session.entries;
        self.thumbs = None;
        self.scan_elapsed = Some(session.elapsed_secs);
        self.scan_found = self.entries.len();
        self.scan_error = None;
        self.home_notice = Some(self.lang.scan_opened(&path.display().to_string()));
        self.focused_entry_idx = None;
        self.drawer_last_idx = None;
        self.preview = PreviewData::None;
        self.preview_rx = None;
        self.recover_summary = None;
        self.recover_error = None;
        self.active_folder_filter = None;
        self.selected_count = 0;
        self.selected_bytes = 0;
        self.filters_dirty = true;
        self.show_home = false;
    }

    /// "Scan a Folder": deleted files are listed volume-wide, so scan the volume
    /// that holds the folder (quick scan) and open the results filtered to it.
    fn scan_folder_dialog(&mut self, ctx: &egui::Context) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let Some((idx, rel)) = locate_folder(&self.devices, &folder) else {
            self.scan_error = Some(self.lang.folder_not_mounted(&folder.display().to_string()));
            return;
        };
        self.selected_device_idx = Some(idx);
        self.scan_mode = ScanMode::QuickTree;
        self.start_scan(ctx);
        self.pending_folder = Some(rel);
    }

    fn poll_scan(&mut self) {
        let mut done = false;
        if let Some(ref rx) = self.scan_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    ScanEvent::Progress {
                        stage,
                        fraction,
                        found_count,
                        detail,
                    } => {
                        self.scan_stage = stage;
                        self.scan_fraction = fraction.clamp(0.0, 1.0);
                        self.scan_found = found_count;
                        self.scan_detail = detail;
                    }
                    ScanEvent::Finished {
                        entries,
                        elapsed_secs,
                        warnings,
                    } => {
                        self.scanning = false;
                        self.scan_fraction = 1.0;
                        self.scan_found = entries.len();
                        self.scan_elapsed = Some(elapsed_secs);
                        self.scan_warnings = warnings;
                        self.selected = vec![false; entries.len()];
                        self.folder_tree = FolderNode::build(&entries);
                        self.entries = entries;
                        self.thumbs = None;
                        if let Some(folder) = self.pending_folder.take() {
                            self.active_folder_filter = (!folder.is_empty()).then_some(folder);
                        }
                        self.filters_dirty = true;
                        done = true;
                    }
                    ScanEvent::Failed(err) => {
                        self.scanning = false;
                        self.scan_error = Some(err);
                        self.pending_folder = None;
                        done = true;
                    }
                }
            }
        }
        if done {
            self.scan_rx = None;
        }
    }

    /// Whether the chosen destination would write onto the scanned source.
    /// Cached per (source, destination) because the bottom bar asks every frame
    /// and the check opens volume handles.
    fn dest_risk(&mut self) -> WriteRisk {
        let dest = self.dest_dir.trim();
        if dest.is_empty() {
            return WriteRisk::Safe;
        }
        if let Some((idx, cached_dest, verdict)) = &self.same_vol_cache {
            if *idx == self.selected_device_idx && cached_dest == dest {
                return *verdict;
            }
        }
        let verdict = self
            .selected_device_idx
            .and_then(|i| self.devices.get(i))
            .map_or(WriteRisk::Safe, |d| {
                write_risk(d, std::path::Path::new(dest))
            });
        self.same_vol_cache = Some((self.selected_device_idx, dest.to_string(), verdict));
        verdict
    }

    fn start_recovery(&mut self, ctx: &egui::Context) {
        let Some(dev_idx) = self.selected_device_idx else {
            return;
        };
        if self.dest_dir.trim().is_empty() || self.dest_risk() == WriteRisk::SourceVolume {
            return;
        }
        let device = &self.devices[dev_idx];
        let dest = PathBuf::from(self.dest_dir.trim());
        let chosen: Vec<RecoveredEntry> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected.get(*i).copied().unwrap_or(false))
            .map(|(_, e)| e.clone())
            .collect();
        if chosen.is_empty() {
            return;
        }
        let reader = match self
            .active_reader
            .clone()
            .or_else(|| open_device_reader(device).ok())
        {
            Some(r) => r,
            None => {
                self.recover_error = Some(self.lang.err_open_reader().to_string());
                return;
            }
        };

        self.recovering = true;
        self.recover_summary = None;
        self.recover_error = None;
        self.recover_done = 0;
        self.recover_total = chosen.len();
        self.recover_bytes = 0;
        self.recover_current.clear();

        let cancel = Arc::new(AtomicBool::new(false));
        self.recover_cancel = Arc::clone(&cancel);
        let opts = RecoverOptions {
            separate_trimmed: self.separate_trimmed,
            verify: self.verify_recovered,
            image_decoder: Some(decode_image_fully),
        };
        let (tx, rx) = mpsc::channel();
        self.recover_rx = Some(rx);
        let ctx_clone = ctx.clone();

        std::thread::spawn(move || {
            // Progress is picked up by the UI's own capped busy-frame loop; waking the
            // UI per file would make it redraw far more often than the eye can see.
            let summary =
                recover_entries_with(&reader, &chosen, &dest, &opts, &cancel, &mut |ev| {
                    let _ = tx.send(ev);
                });
            let _ = tx.send(RecoverEvent::Finished(summary));
            ctx_clone.request_repaint();
        });
    }

    fn poll_recovery(&mut self) {
        let mut done = false;
        if let Some(ref rx) = self.recover_rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    RecoverEvent::Progress {
                        done_files,
                        total_files,
                        bytes_written,
                        current_file,
                    } => {
                        self.recover_done = done_files;
                        self.recover_total = total_files;
                        self.recover_bytes = bytes_written;
                        self.recover_current = current_file;
                    }
                    RecoverEvent::Finished(summary) => {
                        self.recovering = false;
                        self.recover_summary = Some(summary);
                        done = true;
                    }
                    RecoverEvent::Failed(err) => {
                        self.recovering = false;
                        self.recover_error = Some(err);
                        done = true;
                    }
                }
            }
        }
        if done {
            self.recover_rx = None;
        }
    }

    fn apply_filters(&mut self) {
        self.filters_dirty = false;
        let q = self
            .search_query
            .trim()
            .to_ascii_lowercase()
            .replace('\\', "/");
        let folder = self.active_folder_filter.as_deref();

        self.filtered_indices.clear();
        for (i, e) in self.entries.iter().enumerate() {
            if self.hide_trimmed
                && matches!(
                    e.health,
                    FileHealth::LikelyTrimmedZero | FileHealth::Overwritten | FileHealth::NameOnly
                )
            {
                continue;
            }
            if self.category_filter != FileCategory::All && e.category != self.category_filter {
                continue;
            }
            if let Some(fp) = folder {
                // Case-insensitive like Windows: a picked folder may differ in case.
                if !fp.is_empty() && !in_folder(e.folder_path(), fp) {
                    continue;
                }
            }
            if !q.is_empty() && !e.path_contains(&q) {
                continue;
            }
            self.filtered_indices.push(i);
        }

        if let Some((key, desc)) = self.sort {
            let entries = &self.entries;
            let health_rank = |h: FileHealth| match h {
                FileHealth::Existing | FileHealth::Intact | FileHealth::Resident => 0,
                FileHealth::PartialOrCorrupted => 1,
                FileHealth::ZeroByte => 2,
                FileHealth::LikelyTrimmedZero => 3,
                FileHealth::Overwritten => 4,
                FileHealth::NameOnly => 5,
            };
            if key == SortKey::Name {
                // Lower-case each name once instead of twice per comparison.
                self.filtered_indices
                    .sort_by_cached_key(|&i| entries[i].name().to_lowercase());
                if desc {
                    self.filtered_indices.reverse();
                }
                return;
            }
            self.filtered_indices.sort_by(|&a, &b| {
                let (x, y) = (&entries[a], &entries[b]);
                let ord = match key {
                    SortKey::Name => std::cmp::Ordering::Equal,
                    SortKey::Size => x.size.cmp(&y.size),
                    SortKey::Date => x.modified_unix.cmp(&y.modified_unix),
                    SortKey::Health => health_rank(x.health).cmp(&health_rank(y.health)),
                    SortKey::Source => x.source.cmp(&y.source),
                    SortKey::Path => x
                        .rel_path
                        .bytes()
                        .map(|b| b.to_ascii_lowercase())
                        .cmp(y.rel_path.bytes().map(|b| b.to_ascii_lowercase())),
                };
                if desc {
                    ord.reverse()
                } else {
                    ord
                }
            });
        }
    }

    fn recompute_selection_stats(&mut self) {
        let mut cnt = 0usize;
        let mut bytes = 0u64;
        for (i, &sel) in self.selected.iter().enumerate() {
            if sel {
                cnt += 1;
                bytes += self.entries[i].size;
            }
        }
        self.selected_count = cnt;
        self.selected_bytes = bytes;
    }

    fn load_preview(&mut self, ctx: &egui::Context, idx: usize) {
        self.focused_entry_idx = Some(idx);
        self.drawer_last_idx = Some(idx);
        self.preview_changed_at = ctx.input(|i| i.time);
        let Some(entry) = self.entries.get(idx).cloned() else {
            self.preview = PreviewData::None;
            self.preview_rx = None;
            return;
        };
        let Some(ref reader) = self.active_reader else {
            self.preview = PreviewData::Error(self.lang.err_no_reader().to_string());
            self.preview_rx = None;
            return;
        };

        let reader = Arc::clone(reader);
        let (tx, rx) = mpsc::channel();
        self.preview_rx = Some(rx);
        self.preview_entry_id = entry.id;
        self.preview = PreviewData::Loading;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = build_preview(reader.as_ref(), &entry);
            // The receiver is gone if another file was clicked meanwhile.
            if tx.send((entry.id, result)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn poll_preview(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.preview_rx else {
            return;
        };
        let Ok((id, result)) = rx.try_recv() else {
            return;
        };
        self.preview_rx = None;
        if id != self.preview_entry_id {
            return;
        }
        self.preview = match result {
            PreviewResult::Image { image, dims } => PreviewData::Image {
                texture: ctx.load_texture(
                    format!("preview_{}", id),
                    image,
                    egui::TextureOptions::LINEAR,
                ),
                dims,
            },
            PreviewResult::Text(text) => PreviewData::Text { text },
            PreviewResult::Hex(hex) => PreviewData::Hex { hex },
            PreviewResult::Error(e) => PreviewData::Error(e),
        };
    }

    fn render_folder_node(&mut self, ui: &mut egui::Ui, node: &FolderNode) {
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
        if self.scanning || self.recovering {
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
                } else if self.show_home {
                    self.render_home_view(ui, ctx);
                } else {
                    self.render_results_view(ui, ctx);
                }
            });
    }
}

impl OpenRecoverApp {
    fn render_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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

                            if !self.scanning {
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
    fn next_card_appear(&mut self, ctx: &egui::Context) -> f32 {
        let slot = self.card_slot.min(12);
        self.card_slot += 1;
        time_progress(ctx, self.view_changed_at + CARD_STAGGER * slot as f64, 0.32)
    }

    fn render_home_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
                                .filter(|(_, d)| d.is_removable && !d.is_physical_partition)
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
                                    .filter(|(_, d)| d.is_physical_partition)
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
                                        if subtle_button(ui, self.lang.btn_scan_folder())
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

    fn render_device_grid(&mut self, ui: &mut egui::Ui, indices: &[usize]) {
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

    fn render_device_grid_with_image_card(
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

    fn render_device_card(&mut self, ui: &mut egui::Ui, idx: usize) {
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

    fn render_open_image_card_slot(&mut self, ui: &mut egui::Ui) {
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

    fn render_open_image_card_wide(&mut self, ui: &mut egui::Ui, max_w: f32) {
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

    fn render_scanning_view(&mut self, ui: &mut egui::Ui) {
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

    fn render_results_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
    fn render_thumb_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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

    fn render_preview_drawer(&mut self, ui: &mut egui::Ui, open: &mut bool) {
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
                            });
                        ui.add_space(10.0);
                    }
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

    fn render_bottom_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, open: &mut bool) {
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
    if let Some(mp) = &dev.mount_point {
        let drive = mp.trim_end_matches('\\');
        if !dev.volume_label.is_empty() {
            return format!("{}  {}", drive, dev.volume_label);
        }
        if let (Some(l), Some(r)) = (dev.display_name.find('('), dev.display_name.find(')')) {
            if r > l + 1 {
                return format!("{}  {}", drive, &dev.display_name[l + 1..r]);
            }
        }
        return drive.to_string();
    }
    dev.display_name.clone()
}

/// `folder_path` equals `folder` or lies below it, ignoring ASCII case.
fn in_folder(folder_path: &str, folder: &str) -> bool {
    let n = folder.len();
    folder_path.len() >= n
        && folder_path.is_char_boundary(n)
        && folder_path[..n].eq_ignore_ascii_case(folder)
        && (folder_path.len() == n || folder_path.as_bytes()[n] == b'/')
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

fn section_header(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(12.0).strong().color(TEXT_SEC));
    ui.add_space(6.0);
}

fn section_header_with_right(ui: &mut egui::Ui, title: &str, right_ui: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(12.0).strong().color(TEXT_SEC));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right_ui);
    });
    ui.add_space(6.0);
}

fn pill_badge(ui: &mut egui::Ui, text: &str, fg: Color32, fill: Color32, border: Color32) {
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

/// Eased 0..=1 progress of a time-based animation that started at `start`
/// (seconds, `ctx.input(|i| i.time)`). Keeps repainting until it finishes.
fn time_progress(ctx: &egui::Context, start: f64, duration: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let t = ((now - start) as f32 / duration).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    egui::emath::easing::cubic_out(t)
}

/// A clickable card whose fill, border and warm drop shadow ease in on hover,
/// press and selection. `add_contents` receives the eased selection amount.
fn animated_card(
    ui: &mut egui::Ui,
    id: egui::Id,
    selected: bool,
    base_fill: Color32,
    margin: egui::Margin,
    add_contents: impl FnOnce(&mut egui::Ui, f32),
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let sel_t = ctx.animate_bool_with_time(id.with("sel"), selected, ANIM_MED);

    // Reserve the widest stroke up front so the layout never jumps.
    let mut prepared = egui::Frame::NONE
        .stroke(Stroke::new(1.5, BORDER_SUBTLE))
        .corner_radius(11.0)
        .inner_margin(margin)
        .begin(ui);
    add_contents(&mut prepared.content_ui, sel_t);
    let resp = prepared.allocate_space(ui).interact(egui::Sense::click());

    let hover_t = ctx.animate_bool_with_time(id.with("hover"), resp.hovered(), ANIM_FAST);
    let press_t =
        ctx.animate_bool_with_time(id.with("press"), resp.is_pointer_button_down_on(), 0.08);
    let lift = hover_t * (1.0 - 0.7 * press_t);

    prepared.frame.fill = base_fill
        .lerp_to_gamma(BG_CARD_HOVER, hover_t * 0.6)
        .lerp_to_gamma(ACCENT_SOFT, sel_t);
    prepared.frame.stroke = Stroke::new(
        1.0 + 0.5 * sel_t,
        BORDER_SUBTLE
            .lerp_to_gamma(ACCENT_BORDER, hover_t)
            .lerp_to_gamma(ACCENT, sel_t),
    );
    prepared.frame.shadow = egui::Shadow {
        offset: [0, (1.0 + 4.0 * lift).round() as i8],
        blur: (3.0 + 14.0 * lift + 6.0 * sel_t).round() as u8,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(
            234,
            88,
            12,
            (5.0 + 30.0 * lift + 18.0 * sel_t).round() as u8,
        ),
    };
    prepared.paint(ui);

    if resp.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Soft highlight band sweeping across a filled progress bar.
fn paint_shimmer(ui: &egui::Ui, fill_rect: egui::Rect) {
    if fill_rect.width() < 24.0 {
        return;
    }
    let time = ui.input(|i| i.time);
    let band_w = 70.0f32;
    let travel = fill_rect.width() + band_w * 2.0;
    let phase = ((time * 0.7).fract() as f32) * travel;
    let x0 = fill_rect.left() - band_w + phase;

    let clip = fill_rect.shrink2(Vec2::new(fill_rect.height() * 0.5, 0.0));
    let painter = ui.painter().with_clip_rect(clip);
    let clear = Color32::from_white_alpha(0);
    let bright = Color32::from_white_alpha(90);
    let mut mesh = egui::Mesh::default();
    let (top, bot) = (fill_rect.top(), fill_rect.bottom());
    for (x, c) in [
        (x0, clear),
        (x0 + band_w * 0.5, bright),
        (x0 + band_w, clear),
    ] {
        mesh.colored_vertex(egui::pos2(x, top), c);
        mesh.colored_vertex(egui::pos2(x, bot), c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    mesh.add_triangle(2, 3, 4);
    mesh.add_triangle(3, 4, 5);
    // No repaint request: only shown while scanning/recovering, where the
    // BUSY_FRAME heartbeat in `ui()` already drives frames.
    painter.add(egui::Shape::mesh(mesh));
}

/// Exponentially eases a stored value toward `target` (time constant `tau` seconds).
/// Unlike `animate_value_with_time` it never requests repaints itself, so a target
/// that changes every few milliseconds cannot push the UI to full refresh rate.
fn ease_toward(ctx: &egui::Context, id: egui::Id, target: f32, tau: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let (prev, prev_t) = ctx
        .data(|d| d.get_temp::<(f32, f64)>(id))
        .unwrap_or((target, now));
    let dt = (now - prev_t).max(0.0) as f32;
    let k = 1.0 - (-dt / tau.max(1e-3)).exp();
    let mut v = prev + (target - prev) * k;
    if (target - v).abs() < 1e-3 {
        v = target;
    }
    ctx.data_mut(|d| d.insert_temp(id, (v, now)));
    v
}

/// Lightweight arc spinner. egui's `Spinner` requests a repaint every frame,
/// which would bypass the BUSY_FRAME cap.
fn busy_spinner(ui: &mut egui::Ui, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let time = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = size * 0.5 - 2.0;
    let start = time * 6.0;
    let sweep = std::f32::consts::PI * 1.4;
    let n = 24;
    let pts: Vec<egui::Pos2> = (0..=n)
        .map(|i| {
            let a = start + sweep * i as f32 / n as f32;
            c + Vec2::new(a.cos(), a.sin()) * r
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(2.5, color)));
}

/// Rounded progress bar that eases toward `target` and shimmers while `busy`.
fn smooth_progress_bar(
    ui: &mut egui::Ui,
    id: egui::Id,
    target: f32,
    width: f32,
    height: f32,
    busy: bool,
) -> f32 {
    let shown = ease_toward(ui.ctx(), id, target.clamp(0.0, 1.0), 0.18);
    let resp = ui.add(
        egui::ProgressBar::new(shown)
            .desired_width(width)
            .desired_height(height)
            .corner_radius(height * 0.5)
            .fill(ACCENT),
    );
    if busy {
        let mut fill_rect = resp.rect;
        fill_rect.set_width(resp.rect.width() * shown);
        paint_shimmer(ui, fill_rect);
    }
    shown
}

/// Green check badge that pops in with a slight overshoot.
fn success_check(ui: &mut egui::Ui, t: f32) {
    let size = 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let scale = egui::emath::easing::back_out(t.clamp(0.0, 1.0));
    if scale <= 0.0 {
        return;
    }
    let c = rect.center();
    let r = size * 0.5 * scale;
    let p = ui.painter();
    p.circle_filled(c, r, EMERALD);
    let pts = vec![
        c + Vec2::new(-0.42, 0.02) * r,
        c + Vec2::new(-0.12, 0.32) * r,
        c + Vec2::new(0.45, -0.30) * r,
    ];
    p.add(egui::Shape::line(
        pts,
        Stroke::new(2.0 * scale.min(1.0), Color32::WHITE),
    ));
}

/// Segmented-control pill whose highlight fades in/out when it becomes active.
fn pill_button(ui: &mut egui::Ui, active: bool, label: &str) -> egui::Response {
    let id = ui.make_persistent_id(("pill", label));
    let t = ui.ctx().animate_bool_with_time(id, active, ANIM_MED);
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .size(12.0)
                .strong()
                .color(TEXT_SEC.lerp_to_gamma(ACCENT, t)),
        )
        .fill(Color32::TRANSPARENT.lerp_to_gamma(ACCENT_SOFT, t))
        .stroke(Stroke::new(
            1.0,
            Color32::TRANSPARENT.lerp_to_gamma(ACCENT_BORDER, t),
        ))
        .corner_radius(7.0),
    )
}

fn subtle_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(TEXT_PRI))
            .fill(BG_SUBTLE)
            .stroke(Stroke::new(1.0, BORDER_SUBTLE))
            .corner_radius(8.0),
    )
}

fn primary_cta_button(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    fill: Color32,
    min_size: Vec2,
) -> egui::Response {
    // Stable across label changes such as "Recover (3) →".
    let id = ui.next_auto_id().with("cta_anim");
    let ctx = ui.ctx().clone();
    let en_t = ctx.animate_bool_with_time(id.with("enabled"), enabled, ANIM_MED);
    let hover_t = ctx.animate_bool_with_time(
        id.with("hover"),
        enabled
            && ctx
                .read_response(ui.next_auto_id())
                .is_some_and(|r| r.hovered()),
        ANIM_FAST,
    );

    let bg = BG_SUBTLE.lerp_to_gamma(fill, en_t);
    let bg = bg.lerp_to_gamma(Color32::from_rgb(249, 115, 22), hover_t * 0.55);
    let fg = TEXT_MUTED.lerp_to_gamma(Color32::WHITE, en_t);
    let stroke = Stroke::new(1.0, BORDER_SUBTLE.lerp_to_gamma(fill, en_t));

    // Warm glow painted behind the button on hover.
    let glow_idx = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(13.0).strong().color(fg))
            .fill(bg)
            .stroke(stroke)
            .corner_radius(9.0)
            .min_size(min_size),
    );
    if hover_t > 0.0 {
        let glow = egui::Shadow {
            offset: [0, (2.0 + 2.0 * hover_t).round() as i8],
            blur: (6.0 + 12.0 * hover_t).round() as u8,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(234, 88, 12, (80.0 * hover_t) as u8),
        };
        ui.painter()
            .set(glow_idx, glow.as_shape(resp.rect, CornerRadius::same(9)));
    }
    if resp.hovered() && enabled {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Brand mark; while `busy` the inner ring turns into a rotating arc.
fn render_brand_mark(ui: &mut egui::Ui, size: f32, busy: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let busy_t = ui
        .ctx()
        .animate_bool_with_time(egui::Id::unique("brand_busy"), busy, ANIM_MED);
    let p = ui.painter();
    p.rect_filled(rect, 7.0, ACCENT);
    let c = rect.center();
    let r = size * 0.27;
    let ring = Stroke::new(2.0, Color32::WHITE);
    if busy_t <= 0.0 {
        p.circle_stroke(c, r, ring);
    } else {
        let time = ui.input(|i| i.time) as f32;
        let start = time * 5.0;
        // Arc shrinks from a full circle to 3/4 as busy_t rises.
        let sweep = std::f32::consts::TAU * (1.0 - 0.25 * busy_t);
        let n = 28;
        let pts: Vec<egui::Pos2> = (0..=n)
            .map(|i| {
                let a = start + sweep * i as f32 / n as f32;
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        // Busy frames are driven by the BUSY_FRAME heartbeat in `ui()`.
        p.add(egui::Shape::line(pts, ring));
    }
    p.circle_filled(c, size * 0.10, Color32::from_rgb(255, 237, 213));
}

fn health_color(h: FileHealth) -> Color32 {
    match h {
        FileHealth::Existing | FileHealth::Intact | FileHealth::Resident => EMERALD,
        FileHealth::ZeroByte => TEXT_MUTED,
        FileHealth::LikelyTrimmedZero => RED,
        FileHealth::PartialOrCorrupted => AMBER,
        FileHealth::Overwritten => RED,
        FileHealth::NameOnly => TEXT_MUTED,
    }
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

fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(11.0, 5.5);
        style.spacing.scroll.bar_width = 7.0;
        // Default (1/12 s) makes panel slides and collapsing headers look instant.
        style.animation_time = 0.22;

        let v = &mut style.visuals;
        *v = egui::Visuals::light();
        v.panel_fill = BG_SURFACE;
        v.window_fill = BG_CANVAS;
        v.faint_bg_color = Color32::from_rgb(250, 249, 247);
        v.extreme_bg_color = BG_SUBTLE;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        // Hand cursor on every button (top bar, pills, CTAs), not just the cards.
        v.interact_cursor = Some(egui::CursorIcon::PointingHand);

        let r = CornerRadius::same(7);
        v.widgets.noninteractive.bg_fill = BG_SURFACE;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SEC);
        v.widgets.noninteractive.corner_radius = r;

        v.widgets.inactive.bg_fill = BG_SUBTLE;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.inactive.corner_radius = r;

        v.widgets.hovered.bg_fill = BG_CARD_HOVER;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.hovered.corner_radius = r;

        v.widgets.active.bg_fill = BG_CARD_HOVER;
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRI);
        v.widgets.active.corner_radius = r;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
