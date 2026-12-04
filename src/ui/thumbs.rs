//! Thumbnails for the results grid. Worker threads read and shrink the photos
//! that are on screen; the UI asks again every frame for what is visible, so
//! fast scrolling never leaves a long queue of pictures nobody looks at.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{mpsc, Arc, Condvar, Mutex};

use eframe::egui;

use crate::core::device::BlockDevice;
use crate::core::recover::read_entry_bytes;
use crate::core::types::RecoveredEntry;

/// Edge of the square a thumbnail is shrunk into, in pixels.
pub const THUMB_PX: u32 = 160;
/// Bigger files are not read for a thumbnail (a damaged entry can claim GBs).
const MAX_THUMB_SOURCE: u64 = 24 * 1024 * 1024;
const WORKERS: usize = 3;
/// Textures kept before off-screen ones are dropped.
const MAX_CACHED: usize = 600;

/// Extensions a thumbnail can be made for.
pub fn has_thumbnail(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp")
}

pub enum Thumb {
    Ready(egui::TextureHandle),
    /// Unreadable or not a decodable picture.
    Failed,
}

#[derive(Default)]
struct Queue {
    wanted: VecDeque<RecoveredEntry>,
    busy: HashSet<u64>,
    closed: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

pub struct ThumbLoader {
    queue: Shared,
    rx: mpsc::Receiver<(u64, Option<egui::ColorImage>)>,
    cache: HashMap<u64, Thumb>,
}

fn make_thumb(reader: &dyn BlockDevice, e: &RecoveredEntry) -> Option<egui::ColorImage> {
    if e.size == 0 || e.size > MAX_THUMB_SOURCE {
        return None;
    }
    let bytes = read_entry_bytes(reader, e, e.size as usize).ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let rgba = img.thumbnail(THUMB_PX, THUMB_PX).to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

impl ThumbLoader {
    pub fn new(reader: Arc<dyn BlockDevice>, ctx: &egui::Context) -> Self {
        let queue: Shared = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        for _ in 0..WORKERS {
            let (queue, tx, reader, ctx) = (
                Arc::clone(&queue),
                tx.clone(),
                Arc::clone(&reader),
                ctx.clone(),
            );
            std::thread::spawn(move || {
                crate::core::background_priority();
                loop {
                    let entry = {
                        let (lock, cv) = &*queue;
                        let mut q = lock.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            if q.closed {
                                return;
                            }
                            if let Some(e) = q.wanted.pop_front() {
                                q.busy.insert(e.id);
                                break e;
                            }
                            q = cv.wait(q).unwrap_or_else(|p| p.into_inner());
                        }
                    };
                    // A decoder bug on odd data must not take the worker down.
                    let img = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        make_thumb(reader.as_ref(), &entry)
                    }))
                    .ok()
                    .flatten();
                    queue
                        .0
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .busy
                        .remove(&entry.id);
                    if tx.send((entry.id, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self {
            queue,
            rx,
            cache: HashMap::new(),
        }
    }

    /// Turns finished thumbnails into textures. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((id, img)) = self.rx.try_recv() {
            let thumb = match img {
                Some(img) => Thumb::Ready(ctx.load_texture(
                    format!("thumb_{}", id),
                    img,
                    egui::TextureOptions::LINEAR,
                )),
                None => Thumb::Failed,
            };
            self.cache.insert(id, thumb);
        }
    }

    pub fn get(&self, id: u64) -> Option<&Thumb> {
        self.cache.get(&id)
    }

    /// The entries on screen this frame: those without a thumbnail yet are
    /// queued (in this order), anything queued earlier and now off screen is
    /// dropped, and old textures are freed when too many pile up.
    pub fn request_visible(&mut self, visible: &[&RecoveredEntry]) {
        if self.cache.len() > MAX_CACHED {
            let keep: HashSet<u64> = visible.iter().map(|e| e.id).collect();
            self.cache.retain(|id, _| keep.contains(id));
        }
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap_or_else(|p| p.into_inner());
        q.wanted.clear();
        for e in visible {
            if has_thumbnail(&e.ext) && !self.cache.contains_key(&e.id) && !q.busy.contains(&e.id) {
                q.wanted.push_back((*e).clone());
            }
        }
        if !q.wanted.is_empty() {
            cv.notify_all();
        }
    }
}

impl Drop for ThumbLoader {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        lock.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        cv.notify_all();
    }
}
