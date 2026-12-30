use crate::cache::{PageCacheKey, ThumbCacheKey};
use crate::engine::{PdfDocument, RenderedFrame};
use crossbeam_channel::{bounded, Sender};
use parking_lot::Mutex;
use rayon::ThreadPool;
use rayon::ThreadPoolBuilder;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RenderPriority {
    Thumbnail = 0,
    Prefetch = 1,
    VisiblePage = 2,
}

#[derive(Clone)]
pub enum RenderJob {
    Page {
        tab_id: u64,
        generation: u64,
        page_index: usize,
        scale: f32,
        rotation: u16,
        priority: RenderPriority,
        document: Arc<dyn PdfDocument>,
    },
    Thumbnail {
        tab_id: u64,
        generation: u64,
        page_index: usize,
        width_px: u32,
        rotation: u16,
        document: Arc<dyn PdfDocument>,
    },
}

pub enum RenderOutcome {
    PageReady {
        key: PageCacheKey,
        generation: u64,
        frame: Arc<RenderedFrame>,
    },
    ThumbReady {
        key: ThumbCacheKey,
        generation: u64,
        frame: Arc<RenderedFrame>,
    },
    Failed {
        tab_id: u64,
        page_index: usize,
        reason: String,
    },
}

type ResultCallback = Arc<dyn Fn(RenderOutcome) + Send + Sync>;

/// Dedicated background render worker using rayon thread pool and per-tab generation cancellation.
pub struct RenderWorker {
    pool: ThreadPool,
    dispatch_tx: Sender<RenderJob>,
    generations: Arc<Mutex<HashMap<u64, Arc<AtomicU64>>>>,
    shutdown: Arc<AtomicBool>,
}

impl RenderWorker {
    pub fn new(on_result: ResultCallback) -> Self {
        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get().saturating_sub(1).clamp(2, 6))
            .unwrap_or(2);

        let pool = ThreadPoolBuilder::new()
            .num_threads(worker_count)
            .thread_name(|idx| format!("jelly-render-{idx}"))
            .build()
            .expect("failed to initialize Jelly Reader render thread pool");

        let (dispatch_tx, dispatch_rx) = bounded::<RenderJob>(256);
        let generations: Arc<Mutex<HashMap<u64, Arc<AtomicU64>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let gen_map = Arc::clone(&generations);
        let pool_ref = pool.clone();
        let stop_flag = Arc::clone(&shutdown);

        std::thread::Builder::new()
            .name("jelly-render-scheduler".into())
            .spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    let Ok(first) = dispatch_rx.recv() else {
                        break;
                    };
                    // Drain queued requests so visible pages preempt prefetches and thumbnails.
                    let mut batch = vec![first];
                    while let Ok(more) = dispatch_rx.try_recv() {
                        batch.push(more);
                        if batch.len() >= 64 {
                            break;
                        }
                    }

                    batch.sort_by_key(|job| match job {
                        RenderJob::Page { priority, .. } => std::cmp::Reverse(*priority),
                        RenderJob::Thumbnail { .. } => {
                            std::cmp::Reverse(RenderPriority::Thumbnail)
                        }
                    });

                    for job in batch {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let (tab_id, job_gen) = match &job {
                            RenderJob::Page {
                                tab_id, generation, ..
                            } => (*tab_id, *generation),
                            RenderJob::Thumbnail {
                                tab_id, generation, ..
                            } => (*tab_id, *generation),
                        };
                        let current_gen = {
                            let guard = gen_map.lock();
                            guard
                                .get(&tab_id)
                                .map(|a| a.load(Ordering::Relaxed))
                                .unwrap_or(job_gen)
                        };
                        if job_gen < current_gen {
                            continue;
                        }

                        let cb = Arc::clone(&on_result);
                        let gen_map_inner = Arc::clone(&gen_map);
                        pool_ref.spawn(move || {
                            execute_job(job, gen_map_inner, cb);
                        });
                    }
                }
            })
            .expect("failed to start Jelly Reader render scheduler thread");

        Self {
            pool,
            dispatch_tx,
            generations,
            shutdown,
        }
    }

    pub fn generation_for(&self, tab_id: u64) -> u64 {
        let mut guard = self.generations.lock();
        guard
            .entry(tab_id)
            .or_insert_with(|| Arc::new(AtomicU64::new(1)))
            .load(Ordering::Relaxed)
    }

    pub fn bump_generation(&self, tab_id: u64) -> u64 {
        let mut guard = self.generations.lock();
        let entry = guard
            .entry(tab_id)
            .or_insert_with(|| Arc::new(AtomicU64::new(1)));
        entry.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn remove_tab(&self, tab_id: u64) {
        self.generations.lock().remove(&tab_id);
    }

    pub fn request_page(
        &self,
        tab_id: u64,
        page_index: usize,
        scale: f32,
        rotation: u16,
        priority: RenderPriority,
        document: Arc<dyn PdfDocument>,
    ) {
        let generation = self.generation_for(tab_id);
        let _ = self.dispatch_tx.try_send(RenderJob::Page {
            tab_id,
            generation,
            page_index,
            scale,
            rotation,
            priority,
            document,
        });
    }

    pub fn request_thumbnail(
        &self,
        tab_id: u64,
        page_index: usize,
        width_px: u32,
        rotation: u16,
        document: Arc<dyn PdfDocument>,
    ) {
        let generation = self.generation_for(tab_id);
        let _ = self.dispatch_tx.try_send(RenderJob::Thumbnail {
            tab_id,
            generation,
            page_index,
            width_px,
            rotation,
            document,
        });
    }

    pub fn worker_threads(&self) -> usize {
        self.pool.current_num_threads()
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

impl Drop for RenderWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn execute_job(
    job: RenderJob,
    gen_map: Arc<Mutex<HashMap<u64, Arc<AtomicU64>>>>,
    on_result: ResultCallback,
) {
    let is_stale = |tab_id: u64, job_gen: u64| -> bool {
        let guard = gen_map.lock();
        guard
            .get(&tab_id)
            .map(|a| job_gen < a.load(Ordering::Relaxed))
            .unwrap_or(true)
    };

    match job {
        RenderJob::Page {
            tab_id,
            generation,
            page_index,
            scale,
            rotation,
            document,
            ..
        } => {
            if is_stale(tab_id, generation) {
                return;
            }
            match document.render_page_rgba(page_index, scale, rotation) {
                Ok(frame) => {
                    if is_stale(tab_id, generation) {
                        return;
                    }
                    let key = PageCacheKey::new(tab_id, page_index, scale, rotation);
                    on_result(RenderOutcome::PageReady {
                        key,
                        generation,
                        frame: Arc::new(frame),
                    });
                }
                Err(err) => {
                    on_result(RenderOutcome::Failed {
                        tab_id,
                        page_index,
                        reason: err.to_string(),
                    });
                }
            }
        }
        RenderJob::Thumbnail {
            tab_id,
            generation,
            page_index,
            width_px,
            rotation,
            document,
        } => {
            if is_stale(tab_id, generation) {
                return;
            }
            match document.render_thumbnail_rgba(page_index, width_px, rotation) {
                Ok(frame) => {
                    if is_stale(tab_id, generation) {
                        return;
                    }
                    let key = ThumbCacheKey::new(tab_id, page_index, width_px, rotation);
                    on_result(RenderOutcome::ThumbReady {
                        key,
                        generation,
                        frame: Arc::new(frame),
                    });
                }
                Err(err) => {
                    on_result(RenderOutcome::Failed {
                        tab_id,
                        page_index,
                        reason: err.to_string(),
                    });
                }
            }
        }
    }
}
