use crate::config::EngineKind;
use crate::engine::{EngineCapabilities, EngineDiagnostic, EngineError, PdfEngine};
use std::sync::Arc;

pub fn capabilities() -> EngineCapabilities {
    EngineCapabilities {
        supports_text_search: true,
        supports_outline: true,
        supports_annotations: true,
        supports_form_fields: false,
        supports_password_unlock: true,
        pure_rust: false,
        requires_reopen_on_switch: true,
    }
}

pub fn diagnostic() -> EngineDiagnostic {
    #[cfg(feature = "engine-mupdf")]
    {
        EngineDiagnostic {
            kind: EngineKind::Mupdf,
            compiled_in: true,
            available: true,
            summary: "Native MuPDF backend compiled and ready.".to_string(),
            build_hint: "cargo build --release --features engine-mupdf".to_string(),
            capabilities: capabilities(),
        }
    }
    #[cfg(not(feature = "engine-mupdf"))]
    {
        EngineDiagnostic {
            kind: EngineKind::Mupdf,
            compiled_in: false,
            available: false,
            summary: "Optional native MuPDF backend is not compiled into this build.".to_string(),
            build_hint: "cargo build --release --features engine-mupdf".to_string(),
            capabilities: capabilities(),
        }
    }
}

pub fn create_engine() -> Result<Arc<dyn PdfEngine>, EngineError> {
    #[cfg(feature = "engine-mupdf")]
    {
        Ok(Arc::new(imp::MupdfEngine))
    }
    #[cfg(not(feature = "engine-mupdf"))]
    {
        Err(EngineError::NotCompiledIn {
            engine: EngineKind::Mupdf.short_name(),
            build_hint: "cargo build --release --features engine-mupdf".to_string(),
        })
    }
}

#[cfg(feature = "engine-mupdf")]
mod imp {
    use super::*;
    use crate::engine::{
        normalize_to_rgba8, DocumentMetadata, OutlineItem, PageDimensions, PdfDocument,
        RenderedFrame, SearchHit,
    };
    use mupdf::{Colorspace, Document, Matrix, MetadataName};
    use parking_lot::Mutex;
    use std::path::{Path, PathBuf};

    pub struct MupdfEngine;

    impl PdfEngine for MupdfEngine {
        fn kind(&self) -> EngineKind {
            EngineKind::Mupdf
        }

        fn capabilities(&self) -> EngineCapabilities {
            capabilities()
        }

        fn diagnostic(&self) -> EngineDiagnostic {
            diagnostic()
        }

        fn open_document(
            &self,
            path: &Path,
            password: Option<&str>,
        ) -> Result<Arc<dyn PdfDocument>, EngineError> {
            let doc = Document::open(path).map_err(|err| EngineError::OpenFailed {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;

            if doc.needs_password().unwrap_or(false) {
                let pw = password.ok_or(EngineError::PasswordRequired)?;
                let ok = doc
                    .authenticate(pw)
                    .map_err(|_| EngineError::PasswordRequired)?;
                if !ok {
                    return Err(EngineError::PasswordRequired);
                }
            }

            let page_count = doc.page_count().unwrap_or(0).max(0) as usize;
            let file_size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let metadata = DocumentMetadata {
                title: doc.metadata(MetadataName::Title).ok(),
                author: doc.metadata(MetadataName::Author).ok(),
                subject: doc.metadata(MetadataName::Subject).ok(),
                keywords: doc.metadata(MetadataName::Keywords).ok(),
                creator: doc.metadata(MetadataName::Creator).ok(),
                producer: doc.metadata(MetadataName::Producer).ok(),
                creation_date: doc.metadata(MetadataName::CreationDate).ok(),
                mod_date: doc.metadata(MetadataName::ModificationDate).ok(),
                pdf_version: doc.metadata(MetadataName::Format).unwrap_or_else(|_| "PDF".into()),
                page_count,
                file_size_bytes,
                encrypted: doc.needs_password().unwrap_or(false),
                engine_name: "MuPDF".to_string(),
            };

            Ok(Arc::new(MupdfDocument {
                path: path.to_path_buf(),
                page_count,
                metadata,
                inner: Mutex::new(doc),
            }))
        }
    }

    pub struct MupdfDocument {
        path: PathBuf,
        page_count: usize,
        metadata: DocumentMetadata,
        inner: Mutex<Document>,
    }

    impl PdfDocument for MupdfDocument {
        fn engine_kind(&self) -> EngineKind {
            EngineKind::Mupdf
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn page_count(&self) -> usize {
            self.page_count
        }

        fn page_dimensions(&self, page_index: usize) -> Result<PageDimensions, EngineError> {
            let doc = self.inner.lock();
            let page = doc
                .load_page(page_index as i32)
                .map_err(|_| EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.page_count,
                })?;
            let bounds = page.bounds().map_err(|err| EngineError::RenderFailed {
                page_index,
                reason: err.to_string(),
            })?;
            Ok(PageDimensions::new(
                (bounds.x1 - bounds.x0).abs(),
                (bounds.y1 - bounds.y0).abs(),
            ))
        }

        fn render_page_rgba(
            &self,
            page_index: usize,
            scale: f32,
            rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            let doc = self.inner.lock();
            let page = doc
                .load_page(page_index as i32)
                .map_err(|_| EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.page_count,
                })?;
            let mut matrix = Matrix::new_scale(scale, scale);
            if rotation % 360 != 0 {
                matrix.rotate(rotation as f32);
            }
            let pixmap = page
                .to_pixmap(&matrix, &Colorspace::device_rgb(), true, true)
                .map_err(|err| EngineError::RenderFailed {
                    page_index,
                    reason: err.to_string(),
                })?;
            let width = pixmap.width().max(1) as u32;
            let height = pixmap.height().max(1) as u32;
            let stride = pixmap.stride().max(0) as usize;
            let samples = pixmap.samples().to_vec();
            normalize_to_rgba8(width, height, samples, Some(stride))
        }

        fn render_thumbnail_rgba(
            &self,
            page_index: usize,
            target_width: u32,
            rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            let dims = self.page_dimensions(page_index)?.rotated(rotation);
            let scale = (target_width.max(48) as f32 / dims.width_pt.max(1.0)).clamp(0.05, 1.0);
            self.render_page_rgba(page_index, scale, rotation)
        }

        fn extract_outline(&self) -> Result<Vec<OutlineItem>, EngineError> {
            let doc = self.inner.lock();
            let outline = doc.outlines().unwrap_or_default();
            Ok(outline
                .into_iter()
                .map(|item| OutlineItem {
                    title: item.title,
                    page_index: item.page.unwrap_or(0) as usize,
                    depth: 0,
                    children: Vec::new(),
                })
                .collect())
        }

        fn metadata(&self) -> DocumentMetadata {
            self.metadata.clone()
        }

        fn search_page(&self, page_index: usize, query: &str) -> Result<Vec<SearchHit>, EngineError> {
            let doc = self.inner.lock();
            let page = doc
                .load_page(page_index as i32)
                .map_err(|_| EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.page_count,
                })?;
            let bounds = page.bounds().map_err(|err| EngineError::RenderFailed {
                page_index,
                reason: err.to_string(),
            })?;
            let w = (bounds.x1 - bounds.x0).max(1.0);
            let h = (bounds.y1 - bounds.y0).max(1.0);
            let quads = page.search(query, 64).unwrap_or_default();
            Ok(quads
                .into_iter()
                .enumerate()
                .map(|(idx, q)| SearchHit {
                    page_index,
                    match_index: idx,
                    snippet: query.to_string(),
                    normalized_rect: Some([
                        (q.ul.x / w).clamp(0.0, 1.0),
                        (q.ul.y / h).clamp(0.0, 1.0),
                        ((q.ur.x - q.ul.x) / w).clamp(0.01, 1.0),
                        ((q.ll.y - q.ul.y) / h).clamp(0.01, 1.0),
                    ]),
                })
                .collect())
        }
    }
}
