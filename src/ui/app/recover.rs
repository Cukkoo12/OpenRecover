//! Recovery, the result filters and the file preview.

use super::*;

impl OpenRecoverApp {
    /// Whether the chosen destination would write onto the scanned source.
    /// Cached per (source, destination) because the bottom bar asks every frame
    /// and the check opens volume handles.
    pub(super) fn dest_risk(&mut self) -> WriteRisk {
        let dest = self.dest_dir.trim();
        if dest.is_empty() {
            return WriteRisk::Safe;
        }
        let Some(source) = &self.scanned else {
            return WriteRisk::Safe;
        };
        if let Some((id, cached_dest, verdict)) = &self.same_vol_cache {
            if *id == source.id && cached_dest == dest {
                return *verdict;
            }
        }
        let verdict = write_risk(source, std::path::Path::new(dest));
        self.same_vol_cache = Some((source.id.clone(), dest.to_string(), verdict));
        verdict
    }

    pub(super) fn start_recovery(&mut self, ctx: &egui::Context) {
        if self.dest_dir.trim().is_empty() || self.dest_risk() == WriteRisk::SourceVolume {
            return;
        }
        // What was scanned, whatever is chosen on the home screen by now.
        let Some(device) = &self.scanned else {
            return;
        };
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
            .or_else(|| scan::open_scanned(device))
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

    pub(super) fn poll_recovery(&mut self) {
        let mut done = false;
        if let Some(ref rx) = self.recover_rx {
            let (events, gone) = scan::drain(rx);
            for ev in events {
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
            if gone && !done {
                self.recovering = false;
                self.recover_error = Some(self.lang.task_stopped().to_string());
                done = true;
            }
        }
        if done {
            self.recover_rx = None;
        }
    }

    pub(super) fn apply_filters(&mut self) {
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
                if !e.is_in_folder(fp) {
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

    pub(super) fn recompute_selection_stats(&mut self) {
        let mut cnt = 0usize;
        let mut bytes = 0u64;
        for (i, &sel) in self.selected.iter().enumerate() {
            if sel {
                cnt += 1;
                bytes = u64::saturating_add(bytes, self.entries[i].size);
            }
        }
        self.selected_count = cnt;
        self.selected_bytes = bytes;
    }

    pub(super) fn load_preview(&mut self, ctx: &egui::Context, idx: usize) {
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

    pub(super) fn poll_preview(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.preview_rx else {
            return;
        };
        let (id, result) = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.preview_rx = None;
                self.preview = PreviewData::Error(self.lang.task_stopped().to_string());
                return;
            }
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
}
