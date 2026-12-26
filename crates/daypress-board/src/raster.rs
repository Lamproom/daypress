//! Bounded worker pool for off-thread SVG preview rasterization.

use crate::drawer::Msg;
use async_channel::Sender;
use daypress_core::almanac::Plate;
use daypress_core::oklch::ThemePreset;
use daypress_core::render;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::SystemTime;

/// Identifies the active theme and grading settings for cache eviction.
pub type ThemeSig = (String, (u64, bool, Option<String>));

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PreviewKey {
    pub plate_id: String,
    pub theme: String,
    pub show_card: bool,
    pub width: u32,
    /// What else shapes the pixels: the config's look and the plate's files.
    pub look: (u64, bool, Option<String>),
    pub files: (Option<SystemTime>, Option<SystemTime>),
}

pub struct RasterJob {
    pub key: PreviewKey,
    pub svg_path: PathBuf,
    pub plate: Plate,
    pub theme: ThemePreset,
    pub embrace: f64,
    pub show_matte: bool,
    pub show_card: bool,
    pub width: u32,
    pub height: u32,
    pub date_label: String,
}

#[derive(Default)]
struct QueueState {
    queue: VecDeque<RasterJob>,
    queued: HashSet<PreviewKey>,
    running: HashSet<PreviewKey>,
    closed: bool,
}

struct Shared {
    state: Mutex<QueueState>,
    wake: Condvar,
}

pub struct RasterPool {
    shared: Arc<Shared>,
}

impl RasterPool {
    pub fn new(tx: Sender<Msg>) -> Self {
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4);
        let shared =
            Arc::new(Shared { state: Mutex::new(QueueState::default()), wake: Condvar::new() });
        for idx in 0..workers {
            let shared = shared.clone();
            let tx = tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("daypress-raster-{idx}"))
                .spawn(move || worker_loop(shared, tx));
        }
        Self { shared }
    }

    pub fn request(&self, job: RasterJob) {
        let mut st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.closed || st.queued.contains(&job.key) || st.running.contains(&job.key) {
            return;
        }
        st.queued.insert(job.key.clone());
        st.queue.push_back(job);
        self.shared.wake.notify_one();
    }

    pub fn cancel_queued(&self) {
        let mut st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.queue.clear();
        st.queued.clear();
    }

    pub fn busy(&self) -> bool {
        let st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        !st.queued.is_empty() || !st.running.is_empty()
    }

    pub fn shutdown(&self) {
        let mut st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.closed = true;
        st.queue.clear();
        st.queued.clear();
        self.shared.wake.notify_all();
    }
}

impl Drop for RasterPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct RunningGuard<'a> {
    shared: &'a Shared,
    key: Option<PreviewKey>,
}

impl RunningGuard<'_> {
    fn finish(mut self) -> PreviewKey {
        let key = self.key.take().expect("running key present");
        let mut st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.running.remove(&key);
        key
    }
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            let mut st = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.running.remove(&key);
        }
    }
}

fn worker_loop(shared: Arc<Shared>, tx: Sender<Msg>) {
    loop {
        let job = {
            let mut st = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            while st.queue.is_empty() && !st.closed {
                st = shared.wake.wait(st).unwrap_or_else(PoisonError::into_inner);
            }
            if st.closed {
                return;
            }
            let Some(job) = st.queue.pop_front() else {
                continue;
            };
            st.queued.remove(&job.key);
            st.running.insert(job.key.clone());
            job
        };

        let guard = RunningGuard { shared: &shared, key: Some(job.key) };
        let rgba = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            std::fs::read_to_string(&job.svg_path).ok().and_then(|raw_svg| {
                let opts = render::RenderOptions {
                    theme: &job.theme,
                    embrace: job.embrace,
                    show_card: job.show_card,
                    show_matte: job.show_matte,
                    width: job.width,
                    height: job.height,
                    date_label: Some(&job.date_label),
                };
                render::render_to_rgba(&raw_svg, &job.plate, &opts).ok()
            })
        }))
        .ok()
        .flatten();
        let key = guard.finish();

        if tx
            .send_blocking(Msg::TextureReady { key, width: job.width, height: job.height, rgba })
            .is_err()
        {
            return;
        }
    }
}
