use crate::config::{FitMode, SavedTabState, MAX_ZOOM, MIN_ZOOM};
use crate::engine::{DocumentMetadata, EngineError, OutlineItem, PdfDocument, PdfEngine};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct DocumentTab {
    pub id: u64,
    pub path: PathBuf,
    pub file_name: String,
    pub document: Arc<dyn PdfDocument>,
    pub page_count: usize,
    pub current_page: usize,
    pub scroll_y: f32,
    pub zoom: f32,
    pub rotation: u16,
    pub fit_mode: FitMode,
    pub continuous: bool,
    pub dual_page: bool,
    pub bookmarks: Vec<usize>,
    pub outline: Vec<OutlineItem>,
    pub attachments: Vec<String>,
    pub metadata: DocumentMetadata,
    pub last_active_seq: u64,
}

impl DocumentTab {
    pub fn from_document(
        id: u64,
        document: Arc<dyn PdfDocument>,
        continuous: bool,
        dual_page: bool,
        seq: u64,
    ) -> Self {
        let path = document.path().to_path_buf();
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled.pdf")
            .to_string();
        let page_count = document.page_count().max(1);
        let outline = document.extract_outline().unwrap_or_default();
        let attachments = document.attachment_names();
        let metadata = document.metadata();

        Self {
            id,
            path,
            file_name,
            document,
            page_count,
            current_page: 0,
            scroll_y: 0.0,
            zoom: 1.0,
            rotation: 0,
            fit_mode: FitMode::FitWidth,
            continuous,
            dual_page,
            bookmarks: Vec::new(),
            outline,
            attachments,
            metadata,
            last_active_seq: seq,
        }
    }

    pub fn set_page(&mut self, page_index: usize) {
        self.current_page = page_index.min(self.page_count.saturating_sub(1));
    }

    pub fn next_page(&mut self) {
        let step = if self.dual_page { 2 } else { 1 };
        self.set_page(self.current_page.saturating_add(step));
    }

    pub fn prev_page(&mut self) {
        let step = if self.dual_page { 2 } else { 1 };
        self.set_page(self.current_page.saturating_sub(step));
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.fit_mode = FitMode::Manual;
    }

    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * 1.15);
    }

    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / 1.15);
    }

    pub fn reset_zoom(&mut self) {
        self.set_zoom(1.0);
    }

    pub fn rotate_cw(&mut self) {
        self.rotation = (self.rotation + 90) % 360;
    }

    pub fn toggle_bookmark(&mut self, page_index: usize) -> bool {
        let page = page_index.min(self.page_count.saturating_sub(1));
        if let Some(pos) = self.bookmarks.iter().position(|&p| p == page) {
            self.bookmarks.remove(pos);
            false
        } else {
            self.bookmarks.push(page);
            self.bookmarks.sort_unstable();
            true
        }
    }

    pub fn is_bookmarked(&self, page_index: usize) -> bool {
        self.bookmarks.contains(&page_index)
    }

    pub fn to_saved_state(&self) -> SavedTabState {
        SavedTabState {
            path: self.path.clone(),
            page: self.current_page,
            scroll_y: self.scroll_y,
            zoom: self.zoom,
            rotation: self.rotation,
            fit_mode: self.fit_mode,
            continuous: self.continuous,
            dual_page: self.dual_page,
            bookmarks: self.bookmarks.clone(),
        }
    }

    pub fn apply_saved_state(&mut self, saved: &SavedTabState) {
        self.set_page(saved.page);
        self.scroll_y = saved.scroll_y.max(0.0);
        self.zoom = saved.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.rotation = ((saved.rotation / 90) * 90) % 360;
        self.fit_mode = saved.fit_mode;
        self.continuous = saved.continuous;
        self.dual_page = saved.dual_page;
        self.bookmarks = saved
            .bookmarks
            .iter()
            .copied()
            .filter(|&p| p < self.page_count)
            .collect();
        self.bookmarks.sort_unstable();
        self.bookmarks.dedup();
    }
}

pub struct TabManager {
    tabs: Vec<DocumentTab>,
    active_index: usize,
    next_id: u64,
    seq: u64,
}

impl Default for TabManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TabManager {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_index: 0,
            next_id: 1,
            seq: 1,
        }
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn active_index(&self) -> usize {
        self.active_index
    }

    pub fn tabs(&self) -> &[DocumentTab] {
        &self.tabs
    }

    pub fn active(&self) -> Option<&DocumentTab> {
        self.tabs.get(self.active_index)
    }

    pub fn active_mut(&mut self) -> Option<&mut DocumentTab> {
        self.tabs.get_mut(self.active_index)
    }

    pub fn find_by_id(&self, tab_id: u64) -> Option<&DocumentTab> {
        self.tabs.iter().find(|t| t.id == tab_id)
    }

    pub fn find_by_path(&self, path: &Path) -> Option<usize> {
        self.tabs.iter().position(|t| t.path == path)
    }

    pub fn open_document(
        &mut self,
        document: Arc<dyn PdfDocument>,
        continuous: bool,
        dual_page: bool,
    ) -> (u64, bool) {
        if let Some(existing_idx) = self.find_by_path(document.path()) {
            self.switch_to(existing_idx);
            let id = self.tabs[existing_idx].id;
            return (id, false);
        }

        let id = self.next_id;
        self.next_id += 1;
        self.seq += 1;

        let tab = DocumentTab::from_document(id, document, continuous, dual_page, self.seq);
        self.tabs.push(tab);
        self.active_index = self.tabs.len() - 1;
        (id, true)
    }

    pub fn switch_to(&mut self, index: usize) -> Option<u64> {
        if index >= self.tabs.len() {
            return None;
        }
        self.active_index = index;
        self.seq += 1;
        let tab = &mut self.tabs[index];
        tab.last_active_seq = self.seq;
        Some(tab.id)
    }

    pub fn next_tab(&mut self) -> Option<u64> {
        if self.tabs.is_empty() {
            return None;
        }
        let next = (self.active_index + 1) % self.tabs.len();
        self.switch_to(next)
    }

    pub fn prev_tab(&mut self) -> Option<u64> {
        if self.tabs.is_empty() {
            return None;
        }
        let prev = if self.active_index == 0 {
            self.tabs.len() - 1
        } else {
            self.active_index - 1
        };
        self.switch_to(prev)
    }

    pub fn close_at(&mut self, index: usize) -> Option<u64> {
        if index >= self.tabs.len() {
            return None;
        }
        let removed = self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active_index = 0;
        } else if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        } else if index < self.active_index {
            self.active_index -= 1;
        }
        Some(removed.id)
    }

    pub fn close_active(&mut self) -> Option<u64> {
        if self.tabs.is_empty() {
            return None;
        }
        self.close_at(self.active_index)
    }

    pub fn inactive_tab_ids_oldest_first(&self) -> Vec<u64> {
        let active_id = self.active().map(|t| t.id);
        let mut inactive: Vec<(u64, u64)> = self
            .tabs
            .iter()
            .filter(|t| Some(t.id) != active_id)
            .map(|t| (t.last_active_seq, t.id))
            .collect();
        inactive.sort_by_key(|(seq, _)| *seq);
        inactive.into_iter().map(|(_, id)| id).collect()
    }

    pub fn to_saved_states(&self) -> (Vec<SavedTabState>, usize) {
        let states = self.tabs.iter().map(DocumentTab::to_saved_state).collect();
        (states, self.active_index)
    }

    /// Reopens all open tabs using a newly selected PDF engine while preserving reading state.
    pub fn reopen_all_with_engine(
        &mut self,
        engine: &dyn PdfEngine,
    ) -> Vec<(String, EngineError)> {
        let mut failures = Vec::new();
        for tab in &mut self.tabs {
            match engine.open_document(&tab.path, None) {
                Ok(new_doc) => {
                    tab.page_count = new_doc.page_count().max(1);
                    tab.current_page = tab.current_page.min(tab.page_count.saturating_sub(1));
                    tab.outline = new_doc.extract_outline().unwrap_or_default();
                    tab.attachments = new_doc.attachment_names();
                    tab.metadata = new_doc.metadata();
                    tab.document = new_doc;
                }
                Err(err) => {
                    failures.push((tab.file_name.clone(), err));
                }
            }
        }
        failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EngineKind;
    use crate::engine::{PageDimensions, RenderedFrame, SearchHit};

    struct DummyDoc {
        path: PathBuf,
        pages: usize,
    }

    impl PdfDocument for DummyDoc {
        fn engine_kind(&self) -> EngineKind {
            EngineKind::Zpdf
        }
        fn path(&self) -> &Path {
            &self.path
        }
        fn page_count(&self) -> usize {
            self.pages
        }
        fn page_dimensions(&self, _page_index: usize) -> Result<PageDimensions, EngineError> {
            Ok(PageDimensions::LETTER)
        }
        fn render_page_rgba(
            &self,
            _page_index: usize,
            _scale: f32,
            _rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            Ok(RenderedFrame {
                width: 1,
                height: 1,
                rgba: vec![255, 255, 255, 255],
            })
        }
        fn render_thumbnail_rgba(
            &self,
            _page_index: usize,
            _target_width: u32,
            _rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            Ok(RenderedFrame {
                width: 1,
                height: 1,
                rgba: vec![255, 255, 255, 255],
            })
        }
        fn extract_outline(&self) -> Result<Vec<OutlineItem>, EngineError> {
            Ok(Vec::new())
        }
        fn metadata(&self) -> DocumentMetadata {
            DocumentMetadata::default()
        }
        fn search_page(
            &self,
            _page_index: usize,
            _query: &str,
        ) -> Result<Vec<SearchHit>, EngineError> {
            Ok(Vec::new())
        }
    }

    fn dummy(name: &str, pages: usize) -> Arc<dyn PdfDocument> {
        Arc::new(DummyDoc {
            path: PathBuf::from(name),
            pages,
        })
    }

    #[test]
    fn opens_switches_and_deduplicates_tabs() {
        let mut mgr = TabManager::new();
        let (id1, inserted1) = mgr.open_document(dummy("/a.pdf", 4), true, false);
        let (id2, inserted2) = mgr.open_document(dummy("/b.pdf", 10), true, false);
        assert!(inserted1 && inserted2);
        assert_ne!(id1, id2);
        assert_eq!(mgr.active_index(), 1);

        let (dup_id, inserted_dup) = mgr.open_document(dummy("/a.pdf", 4), true, false);
        assert!(!inserted_dup);
        assert_eq!(dup_id, id1);
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.active_index(), 0);
    }

    #[test]
    fn next_tab_wraps_and_close_updates_active_index() {
        let mut mgr = TabManager::new();
        mgr.open_document(dummy("/one.pdf", 3), true, false);
        mgr.open_document(dummy("/two.pdf", 5), true, false);
        mgr.open_document(dummy("/three.pdf", 8), true, false);
        assert_eq!(mgr.active_index(), 2);

        mgr.next_tab();
        assert_eq!(mgr.active_index(), 0);

        mgr.close_at(0);
        assert_eq!(mgr.len(), 2);
        assert_eq!(mgr.active().unwrap().file_name, "two.pdf");
    }

    #[test]
    fn bookmarks_and_saved_state_roundtrip() {
        let mut mgr = TabManager::new();
        mgr.open_document(dummy("/book.pdf", 12), true, true);
        let tab = mgr.active_mut().unwrap();
        tab.set_page(5);
        tab.set_zoom(1.48);
        tab.rotate_cw();
        assert!(tab.toggle_bookmark(5));
        assert!(tab.is_bookmarked(5));

        let saved = tab.to_saved_state();
        assert_eq!(saved.page, 5);
        assert_eq!(saved.rotation, 90);
        assert!(saved.dual_page);
        assert_eq!(saved.bookmarks, vec![5]);
    }
}
