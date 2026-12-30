pub mod mupdf_engine;
pub mod pdfium_engine;
pub mod zpdf_engine;

use crate::config::EngineKind;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

pub const BYTES_PER_PIXEL_RGBA8: usize = 4;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("engine '{engine}' is not compiled into this build. Rebuild with: {build_hint}")]
    NotCompiledIn {
        engine: &'static str,
        build_hint: String,
    },
    #[error("engine '{engine}' runtime unavailable: {reason}")]
    RuntimeUnavailable {
        engine: &'static str,
        reason: String,
    },
    #[error("failed to open PDF '{path}': {reason}")]
    OpenFailed { path: String, reason: String },
    #[error("invalid or corrupted PDF data: {0}")]
    InvalidPdf(String),
    #[error("password required or incorrect for encrypted PDF")]
    PasswordRequired,
    #[error("page index {page_index} out of bounds (page count: {page_count})")]
    PageOutOfBounds {
        page_index: usize,
        page_count: usize,
    },
    #[error("render failed for page {page_index}: {reason}")]
    RenderFailed { page_index: usize, reason: String },
    #[error("invalid pixel buffer: expected {expected} bytes for {width}x{height} RGBA8, got {actual}")]
    InvalidPixelBuffer {
        width: u32,
        height: u32,
        expected: usize,
        actual: usize,
    },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageDimensions {
    pub width_pt: f32,
    pub height_pt: f32,
}

impl PageDimensions {
    pub const LETTER: Self = Self {
        width_pt: 612.0,
        height_pt: 792.0,
    };

    pub fn new(width_pt: f32, height_pt: f32) -> Self {
        Self {
            width_pt: width_pt.max(1.0),
            height_pt: height_pt.max(1.0),
        }
    }

    pub fn rotated(self, rotation_deg: u16) -> Self {
        match ((rotation_deg / 90) * 90) % 360 {
            90 | 270 => Self {
                width_pt: self.height_pt,
                height_pt: self.width_pt,
            },
            _ => self,
        }
    }

    pub fn pixel_size(self, scale: f32, rotation_deg: u16) -> (u32, u32) {
        let dims = self.rotated(rotation_deg);
        let safe_scale = scale.clamp(0.1, 8.0);
        let w = (dims.width_pt * safe_scale).round().max(1.0) as u32;
        let h = (dims.height_pt * safe_scale).round().max(1.0) as u32;
        (w, h)
    }
}

#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RenderedFrame {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub fn is_valid(&self) -> bool {
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(BYTES_PER_PIXEL_RGBA8);
        self.width > 0 && self.height > 0 && self.rgba.len() == expected
    }
}

/// Normalizes scanline-padded buffers into tightly packed RGBA8 pixels.
pub fn normalize_to_rgba8(
    width: u32,
    height: u32,
    bytes: Vec<u8>,
    row_stride: Option<usize>,
) -> Result<RenderedFrame, EngineError> {
    let expected_row = (width as usize).saturating_mul(BYTES_PER_PIXEL_RGBA8);
    let expected_total = expected_row.saturating_mul(height as usize);

    let normalized = match row_stride {
        Some(stride) if stride > expected_row => {
            if stride.saturating_mul(height as usize) > bytes.len() {
                return Err(EngineError::InvalidPixelBuffer {
                    width,
                    height,
                    expected: stride.saturating_mul(height as usize),
                    actual: bytes.len(),
                });
            }
            let mut out = Vec::with_capacity(expected_total);
            for y in 0..(height as usize) {
                let start = y * stride;
                out.extend_from_slice(&bytes[start..start + expected_row]);
            }
            out
        }
        _ => {
            if bytes.len() != expected_total {
                return Err(EngineError::InvalidPixelBuffer {
                    width,
                    height,
                    expected: expected_total,
                    actual: bytes.len(),
                });
            }
            bytes
        }
    };

    Ok(RenderedFrame {
        width,
        height,
        rgba: normalized,
    })
}

pub fn convert_bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub title: String,
    pub page_index: usize,
    pub depth: usize,
    pub children: Vec<OutlineItem>,
}

impl OutlineItem {
    pub fn flatten(&self, out: &mut Vec<FlatOutlineEntry>) {
        out.push(FlatOutlineEntry {
            title: self.title.clone(),
            page_index: self.page_index,
            depth: self.depth,
        });
        for child in &self.children {
            child.flatten(out);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatOutlineEntry {
    pub title: String,
    pub page_index: usize,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub creation_date: Option<String>,
    pub mod_date: Option<String>,
    pub pdf_version: String,
    pub page_count: usize,
    pub file_size_bytes: u64,
    pub encrypted: bool,
    pub engine_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub page_index: usize,
    pub match_index: usize,
    pub snippet: String,
    pub normalized_rect: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineCapabilities {
    pub supports_text_search: bool,
    pub supports_outline: bool,
    pub supports_annotations: bool,
    pub supports_form_fields: bool,
    pub supports_password_unlock: bool,
    pub pure_rust: bool,
    pub requires_reopen_on_switch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineDiagnostic {
    pub kind: EngineKind,
    pub compiled_in: bool,
    pub available: bool,
    pub summary: String,
    pub build_hint: String,
    pub capabilities: EngineCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSwitchNotice {
    pub from: EngineKind,
    pub to: EngineKind,
    pub requires_reopen: bool,
    pub message: String,
}

pub trait PdfDocument: Send + Sync {
    fn engine_kind(&self) -> EngineKind;
    fn path(&self) -> &Path;
    fn page_count(&self) -> usize;
    fn page_dimensions(&self, page_index: usize) -> Result<PageDimensions, EngineError>;
    fn render_page_rgba(
        &self,
        page_index: usize,
        scale: f32,
        rotation: u16,
    ) -> Result<RenderedFrame, EngineError>;
    fn render_thumbnail_rgba(
        &self,
        page_index: usize,
        target_width: u32,
        rotation: u16,
    ) -> Result<RenderedFrame, EngineError>;
    fn extract_outline(&self) -> Result<Vec<OutlineItem>, EngineError>;
    fn metadata(&self) -> DocumentMetadata;
    fn search_page(&self, page_index: usize, query: &str) -> Result<Vec<SearchHit>, EngineError>;
    fn attachment_names(&self) -> Vec<String> {
        Vec::new()
    }
}

pub trait PdfEngine: Send + Sync {
    fn kind(&self) -> EngineKind;
    fn capabilities(&self) -> EngineCapabilities;
    fn diagnostic(&self) -> EngineDiagnostic;
    fn open_document(
        &self,
        path: &Path,
        password: Option<&str>,
    ) -> Result<Arc<dyn PdfDocument>, EngineError>;
}

pub struct EngineFactory;

impl EngineFactory {
    pub fn is_compiled_in(kind: EngineKind) -> bool {
        match kind {
            EngineKind::Zpdf => cfg!(feature = "engine-zpdf"),
            EngineKind::Mupdf => cfg!(feature = "engine-mupdf"),
            EngineKind::Pdfium => cfg!(feature = "engine-pdfium"),
        }
    }

    pub fn diagnostic_for(kind: EngineKind) -> EngineDiagnostic {
        match kind {
            EngineKind::Zpdf => zpdf_engine::diagnostic(),
            EngineKind::Mupdf => mupdf_engine::diagnostic(),
            EngineKind::Pdfium => pdfium_engine::diagnostic(),
        }
    }

    pub fn all_diagnostics() -> Vec<EngineDiagnostic> {
        EngineKind::ALL
            .into_iter()
            .map(Self::diagnostic_for)
            .collect()
    }

    pub fn create(kind: EngineKind) -> Result<Arc<dyn PdfEngine>, EngineError> {
        match kind {
            EngineKind::Zpdf => zpdf_engine::create_engine(),
            EngineKind::Mupdf => mupdf_engine::create_engine(),
            EngineKind::Pdfium => pdfium_engine::create_engine(),
        }
    }

    pub fn create_with_fallback(preferred: EngineKind) -> (Arc<dyn PdfEngine>, Option<String>) {
        match Self::create(preferred) {
            Ok(engine) => (engine, None),
            Err(primary_err) => {
                if preferred != EngineKind::Zpdf {
                    if let Ok(fallback) = Self::create(EngineKind::Zpdf) {
                        let notice = format!(
                            "{primary_err} — falling back to default pure-Rust engine 'zpdf'."
                        );
                        return (fallback, Some(notice));
                    }
                }
                let fallback = Arc::new(UnavailableEngine {
                    kind: preferred,
                    reason: primary_err.to_string(),
                });
                (fallback, Some(primary_err.to_string()))
            }
        }
    }

    pub fn switch_notice(from: EngineKind, to: EngineKind) -> EngineSwitchNotice {
        if from == to {
            return EngineSwitchNotice {
                from,
                to,
                requires_reopen: false,
                message: format!("Already using {} engine.", to.short_name()),
            };
        }

        let diag = Self::diagnostic_for(to);
        if !diag.compiled_in {
            return EngineSwitchNotice {
                from,
                to,
                requires_reopen: false,
                message: format!(
                    "{} is not compiled into this build. Rebuild with: {}",
                    to.short_name(),
                    diag.build_hint
                ),
            };
        }

        if !diag.available {
            return EngineSwitchNotice {
                from,
                to,
                requires_reopen: false,
                message: format!(
                    "{} runtime is unavailable: {}",
                    to.short_name(),
                    diag.summary
                ),
            };
        }

        EngineSwitchNotice {
            from,
            to,
            requires_reopen: true,
            message: format!(
                "Switched from {} to {}. Open tabs reopen automatically and caches rebuild.",
                from.short_name(),
                to.short_name()
            ),
        }
    }
}

struct UnavailableEngine {
    kind: EngineKind,
    reason: String,
}

impl PdfEngine for UnavailableEngine {
    fn kind(&self) -> EngineKind {
        self.kind
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            supports_text_search: false,
            supports_outline: false,
            supports_annotations: false,
            supports_form_fields: false,
            supports_password_unlock: false,
            pure_rust: false,
            requires_reopen_on_switch: true,
        }
    }

    fn diagnostic(&self) -> EngineDiagnostic {
        EngineDiagnostic {
            kind: self.kind,
            compiled_in: false,
            available: false,
            summary: self.reason.clone(),
            build_hint: format!("cargo build --release --features {}", self.kind.cargo_feature()),
            capabilities: self.capabilities(),
        }
    }

    fn open_document(
        &self,
        _path: &Path,
        _password: Option<&str>,
    ) -> Result<Arc<dyn PdfDocument>, EngineError> {
        Err(EngineError::RuntimeUnavailable {
            engine: self.kind.short_name(),
            reason: self.reason.clone(),
        })
    }
}
