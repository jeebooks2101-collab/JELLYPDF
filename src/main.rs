#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cache;
mod config;
mod engine;
mod filters;
mod tabs;
mod worker;

use crate::cache::{CacheManager, PageCacheKey, ThumbCacheKey};
use crate::config::{
    AppConfig, BlueLightPreset, ColorTheme, EngineKind, FitMode, MemoryProfile, SidebarMode,
    APP_NAME, APP_VERSION,
};
use crate::engine::{EngineFactory, FlatOutlineEntry, PdfEngine, RenderedFrame};
use crate::filters::{process_frame_for_display, OverlayTint};
use crate::tabs::TabManager;
use crate::worker::{RenderOutcome, RenderPriority, RenderWorker};
use slint::{Color, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;

slint::include_modules!();

const THUMB_WIDTH_PX: u32 = 160;
const DEFAULT_CANVAS_WIDTH_PX: f32 = 900.0;

struct AppState {
    config: AppConfig,
    engine: Arc<dyn PdfEngine>,
    tabs: TabManager,
    cache: CacheManager,
    worker: RenderWorker,
    ui: Weak<MainWindow>,
    engine_notice: String,
    search_query: String,
    search_hits: Vec<SearchHitItem>,
    last_toast: String,
}

impl AppState {
    fn open_file(&mut self, path: PathBuf, silent_errors: bool) {
        match self.engine.open_document(&path, None) {
            Ok(doc) => {
                let (tab_id, inserted) = self.tabs.open_document(
                    doc,
                    self.config.continuous_scroll,
                    self.config.dual_page,
                );
                self.config.record_recent_file(path.clone());
                self.persist_config();

                if inserted {
                    self.cache
                        .trim_inactive_tabs(Some(tab_id), &self.tabs.inactive_tab_ids_oldest_first());
                }
                self.schedule_visible_renders();
                self.schedule_thumbnails();
                self.sync_all();
            }
            Err(err) => {
                if !silent_errors {
                    self.show_toast(format!("Could not open PDF: {err}"));
                }
            }
        }
    }

    fn restore_saved_tabs(&mut self) {
        let saved_tabs = self.config.open_tabs.clone();
        let saved_active = self.config.active_tab_index;
        for saved in &saved_tabs {
            if saved.path.exists() {
                if let Ok(doc) = self.engine.open_document(&saved.path, None) {
                    self.tabs
                        .open_document(doc, saved.continuous, saved.dual_page);
                    if let Some(tab) = self.tabs.active_mut() {
                        tab.apply_saved_state(saved);
                    }
                }
            }
        }
        if !self.tabs.is_empty() {
            self.tabs.switch_to(saved_active.min(self.tabs.len() - 1));
            self.schedule_visible_renders();
            self.schedule_thumbnails();
        }
    }

    fn persist_config(&mut self) {
        let (saved_tabs, active_idx) = self.tabs.to_saved_states();
        self.config.open_tabs = saved_tabs;
        self.config.active_tab_index = active_idx;
        if let Err(err) = self.config.save() {
            log::warn!("Failed to persist Jelly Reader configuration: {err}");
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.last_toast = msg.into();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_status_toast(SharedString::from(self.last_toast.as_str()));
            ui.set_show_toast(!self.last_toast.is_empty());
        }
    }

    fn active_render_scale(&self) -> f32 {
        let zoom = self.tabs.active().map(|t| t.zoom).unwrap_or(1.0);
        let dpr = self.config.memory_profile.dpr();
        (zoom * dpr).clamp(0.4, 3.5)
    }

    fn schedule_visible_renders(&mut self) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let tab_id = tab.id;
        let current = tab.current_page;
        let page_count = tab.page_count;
        let rotation = tab.rotation;
        let dual = tab.dual_page;
        let doc = Arc::clone(&tab.document);
        let scale = self.active_render_scale();
        let radius = self.config.memory_profile.prefetch_radius();

        self.worker.bump_generation(tab_id);

        let mut primary_pages = vec![current];
        if dual && current + 1 < page_count {
            primary_pages.push(current + 1);
        }

        for p in primary_pages {
            let key = PageCacheKey::new(tab_id, p, scale, rotation);
            if self.cache.pages.get(&key).is_none() {
                self.worker
                    .request_page(tab_id, p, scale, rotation, RenderPriority::VisiblePage, Arc::clone(&doc));
            }
        }

        let start = current.saturating_sub(radius);
        let end = (current + radius + if dual { 2 } else { 1 }).min(page_count);
        for p in start..end {
            let key = PageCacheKey::new(tab_id, p, scale, rotation);
            if self.cache.pages.get(&key).is_none() {
                self.worker
                    .request_page(tab_id, p, scale, rotation, RenderPriority::Prefetch, Arc::clone(&doc));
            }
        }
    }

    fn schedule_thumbnails(&mut self) {
        let Some(tab) = self.tabs.active() else {
            return;
        };
        let tab_id = tab.id;
        let current = tab.current_page;
        let page_count = tab.page_count;
        let rotation = tab.rotation;
        let doc = Arc::clone(&tab.document);

        let start = current.saturating_sub(12);
        let end = (current + 24).min(page_count);
        for p in start..end {
            let key = ThumbCacheKey::new(tab_id, p, THUMB_WIDTH_PX, rotation);
            if self.cache.thumbs.get(&key).is_none() {
                self.worker
                    .request_thumbnail(tab_id, p, THUMB_WIDTH_PX, rotation, Arc::clone(&doc));
            }
        }
    }

    fn handle_render_outcome(&mut self, outcome: RenderOutcome) {
        match outcome {
            RenderOutcome::PageReady { key, frame, .. } => {
                self.cache.pages.insert(key, frame);
                if self.tabs.active().map(|t| t.id) == Some(key.tab_id) {
                    self.sync_canvas();
                    self.sync_memory_stats();
                }
            }
            RenderOutcome::ThumbReady { key, frame, .. } => {
                self.cache.thumbs.insert(key, frame);
                if self.tabs.active().map(|t| t.id) == Some(key.tab_id) {
                    self.sync_thumbnails();
                    self.sync_memory_stats();
                }
            }
            RenderOutcome::Failed {
                page_index, reason, ..
            } => {
                log::warn!("Render failed on page {}: {}", page_index + 1, reason);
            }
        }
    }

    fn switch_engine(&mut self, kind: EngineKind) {
        let notice = EngineFactory::switch_notice(self.config.engine, kind);
        self.engine_notice = notice.message.clone();

        if !EngineFactory::is_compiled_in(kind) {
            self.sync_engine_info();
            self.show_toast(notice.message);
            return;
        }

        match EngineFactory::create(kind) {
            Ok(new_engine) => {
                self.config.engine = kind;
                self.engine = new_engine;
                self.cache.clear_all();
                let failures = self.tabs.reopen_all_with_engine(self.engine.as_ref());
                self.persist_config();
                self.schedule_visible_renders();
                self.schedule_thumbnails();
                self.sync_all();
                if failures.is_empty() {
                    self.show_toast(notice.message);
                } else {
                    self.show_toast(format!(
                        "Switched to {}, {} tab(s) failed to reopen.",
                        kind.short_name(),
                        failures.len()
                    ));
                }
            }
            Err(err) => {
                self.engine_notice = err.to_string();
                self.sync_engine_info();
                self.show_toast(err.to_string());
            }
        }
    }

    fn fit_page_to_viewport(&mut self, viewport_w: f32, viewport_h: f32, fit_width_only: bool) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let Ok(dims) = tab.document.page_dimensions(tab.current_page) else {
            return;
        };
        let rot = dims.rotated(tab.rotation);
        let avail_w = (viewport_w - 64.0).max(200.0);
        let avail_h = (viewport_h - 64.0).max(200.0);
        let div = if tab.dual_page { 2.0 } else { 1.0 };
        let scale_w = (avail_w / div) / rot.width_pt.max(1.0);
        let scale_h = avail_h / rot.height_pt.max(1.0);
        let target = if fit_width_only {
            tab.fit_mode = FitMode::FitWidth;
            scale_w
        } else {
            tab.fit_mode = FitMode::FitPage;
            scale_w.min(scale_h)
        };
        tab.zoom = target.clamp(0.25, 5.0);
        self.persist_config();
        self.schedule_visible_renders();
        self.sync_all();
    }

    fn run_search(&mut self, query: String) {
        self.search_query = query.trim().to_string();
        self.search_hits.clear();
        let Some(tab) = self.tabs.active() else {
            self.sync_search();
            return;
        };
        if self.search_query.is_empty() {
            self.sync_search();
            return;
        }
        for page_idx in 0..tab.page_count {
            if let Ok(hits) = tab.document.search_page(page_idx, &self.search_query) {
                for hit in hits {
                    self.search_hits.push(SearchHitItem {
                        page_number: (hit.page_index + 1) as i32,
                        snippet: SharedString::from(hit.snippet),
                    });
                    if self.search_hits.len() >= 100 {
                        break;
                    }
                }
            }
            if self.search_hits.len() >= 100 {
                break;
            }
        }
        self.sync_search();
    }

    fn sync_all(&mut self) {
        self.sync_theme_and_filters();
        self.sync_tabs();
        self.sync_canvas();
        self.sync_thumbnails();
        self.sync_sidebar_lists();
        self.sync_engine_info();
        self.sync_memory_stats();
        self.sync_properties();
        self.sync_search();
    }

    fn sync_theme_and_filters(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let theme = ui.global::<Theme>();
        theme.set_dark_mode(self.config.appearance.is_dark());
        theme.set_palette_index(self.config.color_theme.to_index());

        let bl = &self.config.blue_light;
        let tint = OverlayTint::from_config(bl);
        theme.set_blue_light_enabled(bl.enabled);
        theme.set_blue_light_warm_color(Color::from_argb_u8(
            (tint.warm_alpha * 255.0).round() as u8,
            tint.r,
            tint.g,
            tint.b,
        ));
        theme.set_blue_light_dim_color(Color::from_argb_u8(
            (tint.dim_alpha * 255.0).round() as u8,
            0,
            0,
            0,
        ));
        theme.set_tint_entire_window(bl.tint_entire_window);

        ui.set_app_version_label(SharedString::from(format!("JELLY READER VERSION {APP_VERSION}")));
        ui.set_dark_mode(self.config.appearance.is_dark());
        ui.set_color_theme_index(self.config.color_theme.to_index());
        ui.set_memory_profile_index(self.config.memory_profile.to_index());
        ui.set_engine_index(self.config.engine.to_index());
        ui.set_blue_light_enabled(bl.enabled);
        ui.set_blue_light_preset_index(bl.preset.to_index());
        ui.set_blue_light_warmth(bl.warmth);
        ui.set_blue_light_brightness(bl.brightness);
        ui.set_blue_light_tint_window(bl.tint_entire_window);
        ui.set_continuous_scroll(self.config.continuous_scroll);
        ui.set_dual_page(self.config.dual_page);
        ui.set_night_invert_pdf(self.config.night_invert_pdf);
        ui.set_sidebar_visible(self.config.sidebar_visible);
        ui.set_sidebar_mode_index(self.config.sidebar_mode.to_index());
    }

    fn sync_tabs(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let active_idx = self.tabs.active_index();
        let items: Vec<TabItem> = self
            .tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(i, tab)| TabItem {
                index: i as i32,
                title: SharedString::from(tab.file_name.as_str()),
                subtitle: SharedString::from(format!(
                    "Page {} of {}",
                    tab.current_page + 1,
                    tab.page_count
                )),
                is_active: i == active_idx,
            })
            .collect();

        ui.set_tab_count(items.len() as i32);
        ui.set_tabs_model(ModelRc::new(VecModel::from(items)));

        if let Some(active) = self.tabs.active() {
            ui.set_has_document(true);
            ui.set_active_doc_title(SharedString::from(active.file_name.as_str()));
            ui.set_current_page_number((active.current_page + 1) as i32);
            ui.set_total_pages(active.page_count as i32);
            ui.set_zoom_percent((active.zoom * 100.0).round() as i32);
            ui.set_rotation_degrees(active.rotation as i32);
            ui.set_continuous_scroll(active.continuous);
            ui.set_dual_page(active.dual_page);
            ui.set_active_page_bookmarked(active.is_bookmarked(active.current_page));
        } else {
            ui.set_has_document(false);
            ui.set_active_doc_title(SharedString::from(APP_NAME));
            ui.set_current_page_number(0);
            ui.set_total_pages(0);
            ui.set_zoom_percent(100);
            ui.set_rotation_degrees(0);
            ui.set_active_page_bookmarked(false);
        }
    }

    fn sync_canvas(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let Some(tab) = self.tabs.active() else {
            ui.set_canvas_pages_model(ModelRc::new(VecModel::from(Vec::<PageViewItem>::new())));
            return;
        };

        let tab_id = tab.id;
        let current = tab.current_page;
        let page_count = tab.page_count;
        let zoom = tab.zoom;
        let rotation = tab.rotation;
        let continuous = tab.continuous;
        let dual = tab.dual_page;
        let scale = self.active_render_scale();
        let invert = self.config.night_invert_pdf;

        let visible_range: Vec<usize> = if continuous {
            let start = current.saturating_sub(2);
            let end = (current + 4).min(page_count);
            (start..end).collect()
        } else if dual && current + 1 < page_count {
            vec![current, current + 1]
        } else {
            vec![current]
        };

        let mut models = Vec::with_capacity(visible_range.len());
        for p in visible_range {
            let dims = tab
                .document
                .page_dimensions(p)
                .unwrap_or(crate::engine::PageDimensions::LETTER)
                .rotated(rotation);
            let key = PageCacheKey::new(tab_id, p, scale, rotation);
            let (image, is_ready) = if let Some(raw) = self.cache.pages.get(&key) {
                let processed = process_frame_for_display(&raw, invert);
                (frame_to_slint_image(&processed), true)
            } else {
                (Image::default(), false)
            };

            let display_w = (dims.width_pt * zoom).clamp(180.0, DEFAULT_CANVAS_WIDTH_PX * 3.0);
            let display_h = (dims.height_pt * zoom).clamp(220.0, DEFAULT_CANVAS_WIDTH_PX * 4.5);

            models.push(PageViewItem {
                page_number: (p + 1) as i32,
                width_px: display_w,
                height_px: display_h,
                image,
                is_ready,
                is_current: p == current,
            });
        }

        ui.set_canvas_pages_model(ModelRc::new(VecModel::from(models)));
    }

    fn sync_thumbnails(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let Some(tab) = self.tabs.active() else {
            ui.set_thumbnails_model(ModelRc::new(VecModel::from(Vec::<ThumbnailItem>::new())));
            return;
        };

        let tab_id = tab.id;
        let current = tab.current_page;
        let rotation = tab.rotation;
        let invert = self.config.night_invert_pdf;
        let cap = tab.page_count.min(200);

        let mut items = Vec::with_capacity(cap);
        for p in 0..cap {
            let key = ThumbCacheKey::new(tab_id, p, THUMB_WIDTH_PX, rotation);
            let (image, has_image) = if let Some(raw) = self.cache.thumbs.get(&key) {
                let processed = process_frame_for_display(&raw, invert);
                (frame_to_slint_image(&processed), true)
            } else {
                (Image::default(), false)
            };
            items.push(ThumbnailItem {
                page_number: (p + 1) as i32,
                image,
                has_image,
                is_active: p == current,
                is_bookmarked: tab.is_bookmarked(p),
            });
        }

        ui.set_thumbnails_model(ModelRc::new(VecModel::from(items)));
    }

    fn sync_sidebar_lists(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let Some(tab) = self.tabs.active() else {
            ui.set_outline_model(ModelRc::new(VecModel::from(Vec::<OutlineRow>::new())));
            ui.set_bookmarks_model(ModelRc::new(VecModel::from(Vec::<BookmarkRow>::new())));
            ui.set_attachments_model(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
            return;
        };

        let mut flat: Vec<FlatOutlineEntry> = Vec::new();
        for item in &tab.outline {
            item.flatten(&mut flat);
        }
        let outline_rows: Vec<OutlineRow> = flat
            .into_iter()
            .map(|entry| OutlineRow {
                title: SharedString::from(entry.title),
                page_number: (entry.page_index + 1) as i32,
                depth: entry.depth as i32,
            })
            .collect();
        ui.set_outline_model(ModelRc::new(VecModel::from(outline_rows)));

        let bookmarks: Vec<BookmarkRow> = tab
            .bookmarks
            .iter()
            .map(|&p| BookmarkRow {
                page_number: (p + 1) as i32,
                label: SharedString::from(format!("Page {}", p + 1)),
            })
            .collect();
        ui.set_bookmarks_model(ModelRc::new(VecModel::from(bookmarks)));

        let attachments: Vec<SharedString> = tab
            .attachments
            .iter()
            .map(|n| SharedString::from(n.as_str()))
            .collect();
        ui.set_attachments_model(ModelRc::new(VecModel::from(attachments)));
    }

    fn sync_engine_info(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let diags = EngineFactory::all_diagnostics();
        let active_diag = EngineFactory::diagnostic_for(self.config.engine);

        ui.set_engine_zpdf_available(diags[0].available);
        ui.set_engine_mupdf_available(diags[1].available);
        ui.set_engine_pdfium_available(diags[2].available);
        ui.set_engine_status_text(SharedString::from(if self.engine_notice.is_empty() {
            active_diag.summary
        } else {
            self.engine_notice.clone()
        }));
        ui.set_engine_build_hint(SharedString::from(active_diag.build_hint));
    }

    fn sync_memory_stats(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let stats = self.cache.stats();
        ui.set_cache_usage_text(SharedString::from(format!(
            "{:.1} MB / {:.0} MB cache ({} pages, {} thumbs)",
            stats.total_mb(),
            stats.total_budget_mb(),
            stats.page_entries,
            stats.thumb_entries
        )));
    }

    fn sync_properties(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if let Some(tab) = self.tabs.active() {
            let meta = &tab.metadata;
            ui.set_prop_title(SharedString::from(
                meta.title.as_deref().unwrap_or(&tab.file_name),
            ));
            ui.set_prop_author(SharedString::from(meta.author.as_deref().unwrap_or("—")));
            ui.set_prop_subject(SharedString::from(meta.subject.as_deref().unwrap_or("—")));
            ui.set_prop_creator(SharedString::from(meta.creator.as_deref().unwrap_or("—")));
            ui.set_prop_producer(SharedString::from(meta.producer.as_deref().unwrap_or("—")));
            ui.set_prop_version(SharedString::from(format!("PDF {}", meta.pdf_version)));
            ui.set_prop_pages(SharedString::from(format!("{}", meta.page_count)));
            ui.set_prop_size(SharedString::from(format_bytes(meta.file_size_bytes)));
            ui.set_prop_engine(SharedString::from(meta.engine_name.as_str()));
            ui.set_prop_path(SharedString::from(tab.path.display().to_string()));
        }
    }

    fn sync_search(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_search_results_model(ModelRc::new(VecModel::from(self.search_hits.clone())));
        ui.set_search_result_count(self.search_hits.len() as i32);
    }
}

fn frame_to_slint_image(frame: &RenderedFrame) -> Image {
    if !frame.is_valid() {
        return Image::default();
    }
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(frame.width, frame.height);
    let dst = buffer.make_mut_bytes();
    dst.copy_from_slice(&frame.rgba);
    Image::from_rgba8(buffer)
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn print_pdf_file(path: &PathBuf) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("Start-Process -FilePath '{}' -Verb Print", path.display()),
            ])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("lpr")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("lp")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = AppConfig::load().unwrap_or_default();
    let (engine, fallback_notice) = EngineFactory::create_with_fallback(config.engine);
    let cache = CacheManager::new(config.memory_profile);

    let ui = MainWindow::new()?;
    let ui_weak = ui.as_weak();

    let state_holder: Rc<RefCell<Option<Rc<RefCell<AppState>>>>> = Rc::new(RefCell::new(None));
    let worker_ui_weak = ui_weak.clone();
    let worker_state_ref = Rc::clone(&state_holder);

    // Note: RenderWorker runs on background threads and dispatches back to the Slint event loop.
    let worker = RenderWorker::new(Arc::new(move |outcome| {
        let ui_handle = worker_ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let _ = ui_handle;
            // Outcomes are routed through the global weak-state channel below.
            dispatch_render_outcome(outcome);
        });
    }));

    let state = Rc::new(RefCell::new(AppState {
        config,
        engine,
        tabs: TabManager::new(),
        cache,
        worker,
        ui: ui_weak.clone(),
        engine_notice: fallback_notice.unwrap_or_default(),
        search_query: String::new(),
        search_hits: Vec::new(),
        last_toast: String::new(),
    }));

    *state_holder.borrow_mut() = Some(Rc::clone(&state));
    register_main_thread_state(Rc::clone(&state));
    let _ = worker_state_ref;

    // Open CLI-passed PDF files (supports Windows "Open with Jelly Reader" / file association).
    let cli_files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();

    {
        let mut s = state.borrow_mut();
        s.restore_saved_tabs();
        for path in cli_files {
            s.open_file(path, false);
        }
        s.sync_all();
    }

    wire_callbacks(&ui, Rc::clone(&state));

    ui.run()?;

    let mut s = state.borrow_mut();
    s.persist_config();
    s.worker.shutdown();
    Ok(())
}

thread_local! {
    static MAIN_STATE: RefCell<Option<Rc<RefCell<AppState>>>> = const { RefCell::new(None) };
}

fn register_main_thread_state(state: Rc<RefCell<AppState>>) {
    MAIN_STATE.with(|slot| {
        *slot.borrow_mut() = Some(state);
    });
}

fn dispatch_render_outcome(outcome: RenderOutcome) {
    MAIN_STATE.with(|slot| {
        if let Some(state_rc) = slot.borrow().as_ref().cloned() {
            state_rc.borrow_mut().handle_render_outcome(outcome);
        }
    });
}

fn wire_callbacks(ui: &MainWindow, state: Rc<RefCell<AppState>>) {
    // File opening
    {
        let st = Rc::clone(&state);
        ui.on_open_pdf(move || {
            if let Some(paths) = rfd::FileDialog::new()
                .set_title("Open PDF Document")
                .add_filter("PDF Documents", &["pdf", "PDF"])
                .pick_files()
            {
                let mut s = st.borrow_mut();
                for path in paths {
                    s.open_file(path, false);
                }
            }
        });
    }

    // Tab management
    {
        let st = Rc::clone(&state);
        ui.on_select_tab(move |index| {
            let mut s = st.borrow_mut();
            if let Some(active_id) = s.tabs.switch_to(index as usize) {
                s.cache
                    .trim_inactive_tabs(Some(active_id), &s.tabs.inactive_tab_ids_oldest_first());
                s.persist_config();
                s.schedule_visible_renders();
                s.schedule_thumbnails();
                s.sync_all();
            }
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_close_tab(move |index| {
            let mut s = st.borrow_mut();
            if let Some(removed_id) = s.tabs.close_at(index as usize) {
                s.worker.remove_tab(removed_id);
                s.cache.evict_tab(removed_id);
                s.persist_config();
                s.schedule_visible_renders();
                s.schedule_thumbnails();
                s.sync_all();
            }
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_close_active_tab(move || {
            let mut s = st.borrow_mut();
            if let Some(removed_id) = s.tabs.close_active() {
                s.worker.remove_tab(removed_id);
                s.cache.evict_tab(removed_id);
                s.persist_config();
                s.schedule_visible_renders();
                s.schedule_thumbnails();
                s.sync_all();
            }
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_next_tab(move || {
            let mut s = st.borrow_mut();
            if let Some(active_id) = s.tabs.next_tab() {
                s.cache
                    .trim_inactive_tabs(Some(active_id), &s.tabs.inactive_tab_ids_oldest_first());
                s.persist_config();
                s.schedule_visible_renders();
                s.schedule_thumbnails();
                s.sync_all();
            }
        });
    }

    // Navigation
    {
        let st = Rc::clone(&state);
        ui.on_goto_page(move |page_one_based| {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                let idx = (page_one_based.max(1) - 1) as usize;
                tab.set_page(idx);
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_next_page(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.next_page();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_prev_page(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.prev_page();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_first_page(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.set_page(0);
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_last_page(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                let last = tab.page_count.saturating_sub(1);
                tab.set_page(last);
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }

    // Zoom & View transforms
    {
        let st = Rc::clone(&state);
        ui.on_zoom_in(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.zoom_in();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_tabs();
            s.sync_canvas();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_zoom_out(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.zoom_out();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_tabs();
            s.sync_canvas();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_zoom_reset(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.reset_zoom();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_tabs();
            s.sync_canvas();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_fit_page(move |vw, vh| {
            st.borrow_mut().fit_page_to_viewport(vw, vh, false);
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_fit_width(move |vw, vh| {
            st.borrow_mut().fit_page_to_viewport(vw, vh, true);
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_rotate_cw(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                tab.rotate_cw();
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.schedule_thumbnails();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }

    // Appearance & Theme
    {
        let st = Rc::clone(&state);
        ui.on_toggle_dark_mode(move || {
            let mut s = st.borrow_mut();
            s.config.appearance = s.config.appearance.toggle();
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_dark_mode(move |dark| {
            let mut s = st.borrow_mut();
            s.config.appearance = if dark {
                config::AppearanceMode::Dark
            } else {
                config::AppearanceMode::Light
            };
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_color_theme(move |index| {
            let mut s = st.borrow_mut();
            s.config.color_theme = ColorTheme::from_index(index);
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }

    // Blue Light Filter
    {
        let st = Rc::clone(&state);
        ui.on_toggle_blue_light(move || {
            let mut s = st.borrow_mut();
            let next = !s.config.blue_light.enabled;
            s.config.blue_light.enabled = next;
            if !next {
                s.config.blue_light.preset = BlueLightPreset::Off;
            } else if s.config.blue_light.warmth < 0.01 {
                s.config.blue_light.apply_preset(BlueLightPreset::Soft);
            }
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_blue_light_preset(move |index| {
            let mut s = st.borrow_mut();
            s.config
                .blue_light
                .apply_preset(BlueLightPreset::from_index(index));
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_blue_light_warmth(move |val| {
            let mut s = st.borrow_mut();
            s.config.blue_light.set_warmth(val);
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_blue_light_brightness(move |val| {
            let mut s = st.borrow_mut();
            s.config.blue_light.set_brightness(val);
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_blue_light_tint_window(move |enabled| {
            let mut s = st.borrow_mut();
            s.config.blue_light.tint_entire_window = enabled;
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_reset_blue_light(move || {
            let mut s = st.borrow_mut();
            s.config.blue_light.reset();
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }

    // Engine & Memory profile
    {
        let st = Rc::clone(&state);
        ui.on_set_engine(move |index| {
            let kind = EngineKind::from_index(index);
            st.borrow_mut().switch_engine(kind);
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_memory_profile(move |index| {
            let mut s = st.borrow_mut();
            let profile = MemoryProfile::from_index(index);
            s.config.memory_profile = profile;
            s.cache.set_profile(profile);
            s.cache.trim_inactive_tabs(
                s.tabs.active().map(|t| t.id),
                &s.tabs.inactive_tab_ids_oldest_first(),
            );
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_all();
        });
    }

    // Reading Preferences
    {
        let st = Rc::clone(&state);
        ui.on_toggle_continuous(move || {
            let mut s = st.borrow_mut();
            let next = !s.config.continuous_scroll;
            s.config.continuous_scroll = next;
            if let Some(tab) = s.tabs.active_mut() {
                tab.continuous = next;
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_toggle_dual_page(move || {
            let mut s = st.borrow_mut();
            let next = !s.config.dual_page;
            s.config.dual_page = next;
            if let Some(tab) = s.tabs.active_mut() {
                tab.dual_page = next;
            }
            s.persist_config();
            s.schedule_visible_renders();
            s.sync_tabs();
            s.sync_canvas();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_toggle_night_invert(move || {
            let mut s = st.borrow_mut();
            s.config.night_invert_pdf = !s.config.night_invert_pdf;
            s.persist_config();
            s.sync_theme_and_filters();
            s.sync_canvas();
            s.sync_thumbnails();
        });
    }

    // Sidebar
    {
        let st = Rc::clone(&state);
        ui.on_toggle_sidebar(move || {
            let mut s = st.borrow_mut();
            s.config.sidebar_visible = !s.config.sidebar_visible;
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_set_sidebar_mode(move |index| {
            let mut s = st.borrow_mut();
            s.config.sidebar_mode = SidebarMode::from_index(index);
            s.persist_config();
            s.sync_theme_and_filters();
        });
    }
    {
        let st = Rc::clone(&state);
        ui.on_toggle_bookmark_current(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active_mut() {
                let page = tab.current_page;
                let added = tab.toggle_bookmark(page);
                s.persist_config();
                s.sync_tabs();
                s.sync_thumbnails();
                s.sync_sidebar_lists();
                s.show_toast(if added {
                    format!("Bookmarked page {}", page + 1)
                } else {
                    format!("Removed bookmark on page {}", page + 1)
                });
            }
        });
    }

    // Search
    {
        let st = Rc::clone(&state);
        ui.on_search_query_changed(move |query| {
            st.borrow_mut().run_search(query.to_string());
        });
    }

    // Print
    {
        let st = Rc::clone(&state);
        ui.on_print_document(move || {
            let mut s = st.borrow_mut();
            if let Some(tab) = s.tabs.active() {
                let path = tab.path.clone();
                match print_pdf_file(&path) {
                    Ok(()) => s.show_toast("Sent document to system print dialog."),
                    Err(err) => s.show_toast(format!("Print unavailable: {err}")),
                }
            } else {
                s.show_toast("Open a PDF document before printing.");
            }
        });
    }

    // Clear toast
    {
        let st = Rc::clone(&state);
        ui.on_dismiss_toast(move || {
            let mut s = st.borrow_mut();
            s.last_toast.clear();
            if let Some(ui) = s.ui.upgrade() {
                ui.set_show_toast(false);
            }
        });
    }
}
