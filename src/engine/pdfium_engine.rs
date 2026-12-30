use crate::config::EngineKind;
use crate::engine::{EngineCapabilities, EngineDiagnostic, EngineError, PdfEngine};
use std::sync::Arc;

pub fn capabilities() -> EngineCapabilities {
    EngineCapabilities {
        supports_text_search: true,
        supports_outline: true,
        supports_annotations: true,
        supports_form_fields: true,
        supports_password_unlock: true,
        pure_rust: false,
        requires_reopen_on_switch: true,
    }
}

pub fn diagnostic() -> EngineDiagnostic {
    #[cfg(feature = "engine-pdfium")]
    {
        let available = imp::probe_runtime();
        EngineDiagnostic {
            kind: EngineKind::Pdfium,
            compiled_in: true,
            available,
            summary: if available {
                "Native PDFium shared library detected and ready.".to_string()
            } else {
                "Compiled with engine-pdfium, but pdfium dynamic library was not found on PATH."
                    .to_string()
            },
            build_hint: "cargo build --release --features engine-pdfium".to_string(),
            capabilities: capabilities(),
        }
    }
    #[cfg(not(feature = "engine-pdfium"))]
    {
        EngineDiagnostic {
            kind: EngineKind::Pdfium,
            compiled_in: false,
            available: false,
            summary: "Optional native PDFium backend is not compiled into this build.".to_string(),
            build_hint: "cargo build --release --features engine-pdfium".to_string(),
            capabilities: capabilities(),
        }
    }
}

pub fn create_engine() -> Result<Arc<dyn PdfEngine>, EngineError> {
    #[cfg(feature = "engine-pdfium")]
    {
        imp::create_pdfium_engine()
    }
    #[cfg(not(feature = "engine-pdfium"))]
    {
        Err(EngineError::NotCompiledIn {
            engine: EngineKind::Pdfium.short_name(),
            build_hint: "cargo build --release --features engine-pdfium".to_string(),
        })
    }
}

#[cfg(feature = "engine-pdfium")]
mod imp {
    use super::*;
    use crate::engine::{
        convert_bgra_to_rgba_in_place, normalize_to_rgba8, DocumentMetadata, OutlineItem,
        PageDimensions, PdfDocument, RenderedFrame, SearchHit,
    };
    use parking_lot::Mutex;
    use pdfium_render::prelude::*;
    use std::path::{Path, PathBuf};

    pub fn probe_runtime() -> bool {
        Pdfium::bind_to_system_library().is_ok()
    }

    pub fn create_pdfium_engine() -> Result<Arc<dyn PdfEngine>, EngineError> {
        let bindings = Pdfium::bind_to_system_library().map_err(|err| {
            EngineError::RuntimeUnavailable {
                engine: EngineKind::Pdfium.short_name(),
                reason: err.to_string(),
            }
        })?;
        Ok(Arc::new(PdfiumEngine {
            pdfium: Mutex::new(Pdfium::new(bindings)),
        }))
    }

    pub struct PdfiumEngine {
        pdfium: Mutex<Pdfium>,
    }

    impl PdfEngine for PdfiumEngine {
        fn kind(&self) -> EngineKind {
            EngineKind::Pdfium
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
            let file_bytes = std::fs::read(path)?;
            let file_size_bytes = file_bytes.len() as u64;
            let pdfium = self.pdfium.lock();
            let doc = pdfium
                .load_pdf_from_file(path, password)
                .map_err(|err| EngineError::OpenFailed {
                    path: path.display().to_string(),
                    reason: err.to_string(),
                })?;

            let page_count = doc.pages().len() as usize;
            let meta = DocumentMetadata {
                title: doc.metadata().get(PdfDocumentMetadataTagType::Title).map(|t| t.value().to_string()),
                author: doc.metadata().get(PdfDocumentMetadataTagType::Author).map(|t| t.value().to_string()),
                subject: doc.metadata().get(PdfDocumentMetadataTagType::Subject).map(|t| t.value().to_string()),
                keywords: doc.metadata().get(PdfDocumentMetadataTagType::Keywords).map(|t| t.value().to_string()),
                creator: doc.metadata().get(PdfDocumentMetadataTagType::Creator).map(|t| t.value().to_string()),
                producer: doc.metadata().get(PdfDocumentMetadataTagType::Producer).map(|t| t.value().to_string()),
                creation_date: doc.metadata().get(PdfDocumentMetadataTagType::CreationDate).map(|t| t.value().to_string()),
                mod_date: doc.metadata().get(PdfDocumentMetadataTagType::ModificationDate).map(|t| t.value().to_string()),
                pdf_version: "PDF".to_string(),
                page_count,
                file_size_bytes,
                encrypted: password.is_some(),
                engine_name: "PDFium".to_string(),
            };

            let mut outline = Vec::new();
            for bookmark in doc.bookmarks().iter() {
                if let Some(title) = bookmark.title() {
                    let page_index = bookmark
                        .destination()
                        .and_then(|d| d.page_index().ok())
                        .unwrap_or(0) as usize;
                    outline.push(OutlineItem {
                        title,
                        page_index,
                        depth: 0,
                        children: Vec::new(),
                    });
                }
            }

            let mut page_dims = Vec::with_capacity(page_count);
            for i in 0..page_count {
                let dims = doc
                    .pages()
                    .get(i as u16)
                    .map(|p| PageDimensions::new(p.width().value, p.height().value))
                    .unwrap_or(PageDimensions::LETTER);
                page_dims.push(dims);
            }

            let path_buf = path.to_path_buf();
            Ok(Arc::new(PdfiumDocument {
                path: path_buf,
                password: password.map(str::to_string),
                metadata: meta,
                outline,
                page_dims,
            }))
        }
    }

    pub struct PdfiumDocument {
        path: PathBuf,
        password: Option<String>,
        metadata: DocumentMetadata,
        outline: Vec<OutlineItem>,
        page_dims: Vec<PageDimensions>,
    }

    impl PdfiumDocument {
        fn with_page<T>(
            &self,
            page_index: usize,
            f: impl FnOnce(&PdfPage<'_>) -> Result<T, EngineError>,
        ) -> Result<T, EngineError> {
            let bindings = Pdfium::bind_to_system_library().map_err(|err| {
                EngineError::RuntimeUnavailable {
                    engine: EngineKind::Pdfium.short_name(),
                    reason: err.to_string(),
                }
            })?;
            let pdfium = Pdfium::new(bindings);
            let doc = pdfium
                .load_pdf_from_file(&self.path, self.password.as_deref())
                .map_err(|err| EngineError::OpenFailed {
                    path: self.path.display().to_string(),
                    reason: err.to_string(),
                })?;
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|_| EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.page_dims.len(),
                })?;
            f(&page)
        }
    }

    impl PdfDocument for PdfiumDocument {
        fn engine_kind(&self) -> EngineKind {
            EngineKind::Pdfium
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn page_count(&self) -> usize {
            self.page_dims.len()
        }

        fn page_dimensions(&self, page_index: usize) -> Result<PageDimensions, EngineError> {
            self.page_dims
                .get(page_index)
                .copied()
                .ok_or(EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.page_dims.len(),
                })
        }

        fn render_page_rgba(
            &self,
            page_index: usize,
            scale: f32,
            rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            let dims = self.page_dimensions(page_index)?;
            let (target_w, target_h) = dims.pixel_size(scale, rotation);
            let rot = match ((rotation / 90) * 90) % 360 {
                90 => PdfPageRenderRotation::Degrees90,
                180 => PdfPageRenderRotation::Degrees180,
                270 => PdfPageRenderRotation::Degrees270,
                _ => PdfPageRenderRotation::None,
            };

            self.with_page(page_index, |page| {
                let config = PdfRenderConfig::new()
                    .set_target_width(target_w as Pixels)
                    .set_target_height(target_h as Pixels)
                    .rotate(rot, true);
                let bitmap = page
                    .render_with_config(&config)
                    .map_err(|err| EngineError::RenderFailed {
                        page_index,
                        reason: err.to_string(),
                    })?;
                let width = bitmap.width().max(1) as u32;
                let height = bitmap.height().max(1) as u32;
                let mut bytes = bitmap.as_raw_bytes().to_vec();
                convert_bgra_to_rgba_in_place(&mut bytes);
                normalize_to_rgba8(width, height, bytes, None)
            })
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
            Ok(self.outline.clone())
        }

        fn metadata(&self) -> DocumentMetadata {
            self.metadata.clone()
        }

        fn search_page(&self, page_index: usize, query: &str) -> Result<Vec<SearchHit>, EngineError> {
            self.with_page(page_index, |page| {
                let text = page
                    .text()
                    .map_err(|err| EngineError::RenderFailed {
                        page_index,
                        reason: err.to_string(),
                    })?
                    .all();
                let needle = query.trim().to_lowercase();
                if needle.is_empty() {
                    return Ok(Vec::new());
                }
                let lower = text.to_lowercase();
                let mut hits = Vec::new();
                let mut pos = 0usize;
                while let Some(rel) = lower[pos..].find(&needle) {
                    let abs = pos + rel;
                    let start = abs.saturating_sub(24);
                    let end = (abs + needle.len() + 32).min(text.len());
                    hits.push(SearchHit {
                        page_index,
                        match_index: hits.len(),
                        snippet: text.get(start..end).unwrap_or(query).replace('\n', " "),
                        normalized_rect: None,
                    });
                    pos = abs + needle.len().max(1);
                    if hits.len() >= 128 {
                        break;
                    }
                }
                Ok(hits)
            })
        }
    }
}
