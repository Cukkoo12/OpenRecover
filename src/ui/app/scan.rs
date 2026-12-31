//! Starting, following and saving scans, imaging and partition search.

use super::*;

/// The drives found now, with what the user added to the old list: images,
/// arrays, unlocked volumes and found partitions whose drive is still there,
/// and the shadow copies until they are listed anew.
pub(super) fn with_added_sources(
    mut fresh: Vec<DeviceInfo>,
    old: Vec<DeviceInfo>,
) -> Vec<DeviceInfo> {
    for d in old {
        let here = |f: &DeviceInfo| f.raw_device_path == d.raw_device_path;
        let keep = d.bus_kind == BusKind::ImageFile
            || crate::core::raid::is_raid_id(&d.raw_device_path)
            || shadow::origin_root(&d).is_some()
            || ((d.id.starts_with("bitlocker:") || d.id.starts_with("lost:"))
                && fresh.iter().any(here));
        if keep && fresh.iter().all(|f| f.id != d.id) {
            fresh.push(d);
        }
    }
    fresh
}

/// Opens the source of a saved scan, unless another drive has its place now.
pub(super) fn open_scanned(dev: &DeviceInfo) -> Option<Arc<dyn BlockDevice>> {
    if dev.bus_kind != BusKind::ImageFile && took_its_place(dev, &enumerate_devices()) {
        return None;
    }
    open_device_reader(dev).ok()
}

/// Whether what is listed under the id of `dev` now has another size.
pub(super) fn took_its_place(dev: &DeviceInfo, now: &[DeviceInfo]) -> bool {
    now.iter()
        .any(|d| d.id == dev.id && d.total_bytes != dev.total_bytes)
}

/// What a worker has sent so far, and whether it is gone (also when it ended
/// in a panic, without a last word).
pub(super) fn drain<T>(rx: &mpsc::Receiver<T>) -> (Vec<T>, bool) {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(ev) => out.push(ev),
            Err(e) => return (out, e == mpsc::TryRecvError::Disconnected),
        }
    }
}

impl OpenRecoverApp {
    /// Adds the shadow copies once the background listing is done, keeping the
    /// selected source selected.
    pub(super) fn poll_shadows(&mut self) {
        let Some(rx) = &self.shadow_rx else {
            return;
        };
        let found = match rx.try_recv() {
            Ok(f) => f,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Vec::new(),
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

    pub(super) fn refresh_devices(&mut self, ctx: &egui::Context) {
        let old = std::mem::take(&mut self.devices);
        let selected = self.selected_device_idx.and_then(|i| old.get(i));
        let selected = selected.map(|d| d.id.clone());
        self.devices = with_added_sources(enumerate_devices(), old);
        self.selected_device_idx = self
            .devices
            .iter()
            .position(|d| Some(&d.id) == selected.as_ref());
        // A drive letter can be another drive by now.
        self.same_vol_cache = None;
        self.trim_cache.clear();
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

    pub(super) fn open_image_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Disk Images",
                &["img", "dd", "raw", "bin", "vhd", "vhdx", "e01"],
            )
            .pick_file()
        {
            let opened = inspect_image_file(&path);
            if let Err(e) = &opened {
                self.scan_error = Some(self.lang.image_open_failed(&e.to_string()));
            }
            if let Ok(imgs) = opened {
                let first_new = self.devices.len();
                self.devices.extend(imgs);
                if first_new < self.devices.len() {
                    self.selected_device_idx = Some(first_new);
                    self.show_home = true;
                    self.hex = None;
                }
            }
        }
    }

    /// Whether the source chosen on the home screen wipes the data of deleted
    /// files.
    pub(super) fn selected_source_trims(&mut self) -> bool {
        let device = self.selected_device_idx.and_then(|i| self.devices.get(i));
        let device = device.cloned();
        self.source_trims(device.as_ref())
    }

    /// The same for the one the results came from.
    pub(super) fn scanned_source_trims(&mut self) -> bool {
        let device = self.scanned.clone();
        self.source_trims(device.as_ref())
    }

    fn source_trims(&mut self, device: Option<&DeviceInfo>) -> bool {
        let Some(device) = device else {
            return false;
        };
        if let Some(&trims) = self.trim_cache.get(&device.id) {
            return trims;
        }
        let trims = trims_deleted_data(device);
        self.trim_cache.insert(device.id.clone(), trims);
        trims
    }

    /// Scans the chosen source and lists all of it.
    pub(super) fn start_scan(&mut self, ctx: &egui::Context) {
        self.pending_folder = None;
        self.scan_selected(ctx);
    }

    /// Scans the chosen source, now or once the questions it takes are
    /// answered, and lists what `pending_folder` says.
    fn scan_selected(&mut self, ctx: &egui::Context) {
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
        // A BitLocker volume reads as ciphertext until it is unlocked. A
        // suspended one opens by itself; otherwise ask for its password.
        if !device.id.starts_with("bitlocker:") && is_bitlocker_volume(&device) {
            match bitlocker_device(&device, "") {
                Ok(info) => {
                    self.devices.push(info.clone());
                    self.selected_device_idx = Some(self.devices.len() - 1);
                    self.begin_scan(ctx, info);
                }
                Err(_) => self.bitlocker_dialog = Some(bitlocker::BitLockerDialog::new(device)),
            }
            return;
        }
        self.begin_scan(ctx, device);
    }

    /// Starts the scan, after asking whether to continue an unfinished one of
    /// the same source, mode and settings.
    pub(super) fn begin_scan(&mut self, ctx: &egui::Context, device: DeviceInfo) {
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
    pub(super) fn guard_app_dir(device: &DeviceInfo) {
        if resume::app_dir().is_some_and(|d| write_risk(device, &d) != WriteRisk::Safe) {
            crash::protect_app_dir();
        }
    }

    /// Whether a file may be written at `path` while recovering from `device`:
    /// refused on the source, asked about when that cannot be told.
    pub(super) fn may_write(&mut self, device: &DeviceInfo, path: &std::path::Path) -> bool {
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
    pub(super) fn render_resume_dir_offer(&mut self, ctx: &egui::Context) {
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

    pub(super) fn offer_resume_or_start(&mut self, ctx: &egui::Context, device: DeviceInfo) {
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
    pub(super) fn render_resume_offer(&mut self, ctx: &egui::Context) {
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
    pub(super) fn accept_snapshot_offer(&mut self, ctx: &egui::Context) {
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

    pub(super) fn poll_snapshot(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.snapshot_rx else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.snapshot_rx = None;
                self.scan_error = Some(self.lang.task_stopped().to_string());
                return;
            }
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
    pub(super) fn render_snapshot_offer(&mut self, ctx: &egui::Context) {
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

    pub(super) fn scan_options(&self) -> ScanOptions {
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
    pub(super) fn start_scan_on(&mut self, ctx: &egui::Context, device: DeviceInfo, resume: bool) {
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
        self.hex = None;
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
        self.scanned = Some(device.clone());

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
    pub(super) fn start_partition_search(&mut self, ctx: &egui::Context) {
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
        let done = Arc::new(AtomicBool::new(false));
        self.scan_done = Arc::clone(&done);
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
            done.store(true, Ordering::Release);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_partition_search(&mut self) {
        let Some(rx) = self.part_rx.take() else {
            return;
        };
        let mut finished = false;
        let (events, gone) = drain(&rx);
        for ev in events {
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
        if gone && !finished {
            self.scan_error = Some(self.lang.task_stopped().to_string());
            finished = true;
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
    pub(super) fn save_partition_table(&mut self) {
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
    pub(super) fn start_imaging(&mut self, ctx: &egui::Context) {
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
        let done = Arc::new(AtomicBool::new(false));
        self.scan_done = Arc::clone(&done);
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
            done.store(true, Ordering::Release);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_imaging(&mut self) {
        let Some(rx) = self.img_rx.take() else {
            return;
        };
        let mut finished = false;
        let (events, gone) = drain(&rx);
        for ev in events {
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
                    // Part of an image isn't a source yet: what is missing
                    // from it reads as zeros.
                    let opened = sum.complete().then(|| inspect_image_file(&out));
                    if let Some(Ok(imgs)) = opened {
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
        if gone && !finished {
            self.scan_error = Some(self.lang.task_stopped().to_string());
            finished = true;
        }
        if finished {
            self.scanning = false;
            self.show_home = true;
        } else {
            self.img_rx = Some(rx);
        }
    }

    /// Saves the current results to a `.orscan` file the user picks.
    pub(super) fn save_scan_dialog(&mut self) {
        let Some(device) = self.scanned.clone() else {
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
    pub(super) fn open_scan_dialog(&mut self) {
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

        self.active_reader = open_scanned(&dev);
        self.scanned = Some(dev.clone());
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
        // Until they are filtered again: the old list may be longer.
        self.filtered_indices.clear();
        self.hex = None;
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
    pub(super) fn scan_folder_dialog(&mut self, ctx: &egui::Context) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let Some((idx, rel)) = locate_folder(&self.devices, &folder) else {
            self.scan_error = Some(self.lang.folder_not_mounted(&folder.display().to_string()));
            return;
        };
        self.selected_device_idx = Some(idx);
        self.scan_mode = ScanMode::QuickTree;
        self.pending_folder = Some(rel);
        self.scan_selected(ctx);
    }

    pub(super) fn poll_scan(&mut self) {
        let mut done = false;
        if let Some(ref rx) = self.scan_rx {
            let (events, gone) = drain(rx);
            for ev in events {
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
            if gone && !done {
                self.scanning = false;
                self.scan_error = Some(self.lang.task_stopped().to_string());
                self.pending_folder = None;
                done = true;
            }
        }
        if done {
            self.scan_rx = None;
        }
    }
}
