use crate::config::EngineKind;
use crate::engine::{
    DocumentMetadata, EngineCapabilities, EngineDiagnostic, EngineError, OutlineItem,
    PageDimensions, PdfDocument, PdfEngine, RenderedFrame, SearchHit, BYTES_PER_PIXEL_RGBA8,
};
use std::path::Path;
use std::sync::Arc;

pub fn capabilities() -> EngineCapabilities {
    EngineCapabilities {
        supports_text_search: true,
        supports_outline: true,
        supports_annotations: false,
        supports_form_fields: false,
        supports_password_unlock: false,
        pure_rust: true,
        requires_reopen_on_switch: true,
    }
}

pub fn diagnostic() -> EngineDiagnostic {
    #[cfg(feature = "engine-zpdf")]
    {
        EngineDiagnostic {
            kind: EngineKind::Zpdf,
            compiled_in: true,
            available: true,
            summary: "Pure-Rust zpdf backend active (zero native C dependencies).".to_string(),
            build_hint: "cargo build --release --features engine-zpdf".to_string(),
            capabilities: capabilities(),
        }
    }
    #[cfg(not(feature = "engine-zpdf"))]
    {
        EngineDiagnostic {
            kind: EngineKind::Zpdf,
            compiled_in: false,
            available: false,
            summary: "zpdf backend was disabled at compile time.".to_string(),
            build_hint: "cargo build --release --features engine-zpdf".to_string(),
            capabilities: capabilities(),
        }
    }
}

pub fn create_engine() -> Result<Arc<dyn PdfEngine>, EngineError> {
    #[cfg(feature = "engine-zpdf")]
    {
        Ok(Arc::new(ZpdfEngine))
    }
    #[cfg(not(feature = "engine-zpdf"))]
    {
        Err(EngineError::NotCompiledIn {
            engine: EngineKind::Zpdf.short_name(),
            build_hint: "cargo build --release --features engine-zpdf".to_string(),
        })
    }
}

#[cfg(feature = "engine-zpdf")]
mod imp {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::collections::HashMap;
    use std::fs;
    use std::io::Read;
    use std::path::PathBuf;

    pub struct ZpdfEngine;

    impl PdfEngine for ZpdfEngine {
        fn kind(&self) -> EngineKind {
            EngineKind::Zpdf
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
            _password: Option<&str>,
        ) -> Result<Arc<dyn PdfDocument>, EngineError> {
            let bytes = fs::read(path).map_err(|err| EngineError::OpenFailed {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;
            let doc = parse_pdf(path.to_path_buf(), &bytes)?;
            Ok(Arc::new(doc))
        }
    }

    #[derive(Debug, Clone)]
    struct TextRun {
        x_pt: f32,
        y_pt: f32,
        size_pt: f32,
        text: String,
        color: [u8; 3],
    }

    #[derive(Debug, Clone)]
    struct RectDraw {
        x_pt: f32,
        y_pt: f32,
        w_pt: f32,
        h_pt: f32,
        fill: Option<[u8; 3]>,
        stroke: Option<[u8; 3]>,
    }

    #[derive(Debug, Clone)]
    struct LineDraw {
        x0_pt: f32,
        y0_pt: f32,
        x1_pt: f32,
        y1_pt: f32,
        color: [u8; 3],
        width_pt: f32,
    }

    #[derive(Debug, Clone)]
    struct ParsedPage {
        dims: PageDimensions,
        rotate: u16,
        text_runs: Vec<TextRun>,
        rects: Vec<RectDraw>,
        lines: Vec<LineDraw>,
        plain_text: String,
    }

    pub struct ZpdfDocument {
        path: PathBuf,
        metadata: DocumentMetadata,
        pages: Vec<ParsedPage>,
        outline: Vec<OutlineItem>,
        attachments: Vec<String>,
    }

    impl PdfDocument for ZpdfDocument {
        fn engine_kind(&self) -> EngineKind {
            EngineKind::Zpdf
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn page_count(&self) -> usize {
            self.pages.len()
        }

        fn page_dimensions(&self, page_index: usize) -> Result<PageDimensions, EngineError> {
            self.pages
                .get(page_index)
                .map(|p| p.dims.rotated(p.rotate))
                .ok_or(EngineError::PageOutOfBounds {
                    page_index,
                    page_count: self.pages.len(),
                })
        }

        fn render_page_rgba(
            &self,
            page_index: usize,
            scale: f32,
            rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            let page = self.pages.get(page_index).ok_or(EngineError::PageOutOfBounds {
                page_index,
                page_count: self.pages.len(),
            })?;
            let total_rot = (page.rotate + rotation) % 360;
            let frame = rasterize_page(page, scale.clamp(0.2, 4.0));
            Ok(rotate_frame(frame, total_rot))
        }

        fn render_thumbnail_rgba(
            &self,
            page_index: usize,
            target_width: u32,
            rotation: u16,
        ) -> Result<RenderedFrame, EngineError> {
            let dims = self.page_dimensions(page_index)?;
            let rotated = dims.rotated(rotation);
            let scale = (target_width.max(48) as f32 / rotated.width_pt.max(1.0)).clamp(0.1, 1.0);
            self.render_page_rgba(page_index, scale, rotation)
        }

        fn extract_outline(&self) -> Result<Vec<OutlineItem>, EngineError> {
            Ok(self.outline.clone())
        }

        fn metadata(&self) -> DocumentMetadata {
            self.metadata.clone()
        }

        fn search_page(&self, page_index: usize, query: &str) -> Result<Vec<SearchHit>, EngineError> {
            let page = self.pages.get(page_index).ok_or(EngineError::PageOutOfBounds {
                page_index,
                page_count: self.pages.len(),
            })?;
            let needle = query.trim().to_lowercase();
            if needle.is_empty() {
                return Ok(Vec::new());
            }

            let hay = &page.plain_text;
            let hay_lower = hay.to_lowercase();
            let mut hits = Vec::new();
            let mut start = 0usize;
            let mut match_index = 0usize;

            while let Some(rel) = hay_lower[start..].find(&needle) {
                let byte_pos = start + rel;
                let snippet_start = floor_char_boundary(hay, byte_pos.saturating_sub(28));
                let snippet_end =
                    ceil_char_boundary(hay, (byte_pos + needle.len() + 36).min(hay.len()));
                let snippet = hay[snippet_start..snippet_end].replace('\n', " ");

                hits.push(SearchHit {
                    page_index,
                    match_index,
                    snippet: snippet.trim().to_string(),
                    normalized_rect: find_run_rect(page, &needle),
                });

                match_index += 1;
                start = byte_pos + needle.len().max(1);
                if hits.len() >= 128 {
                    break;
                }
            }

            Ok(hits)
        }

        fn attachment_names(&self) -> Vec<String> {
            self.attachments.clone()
        }
    }

    fn find_run_rect(page: &ParsedPage, needle_lower: &str) -> Option<[f32; 4]> {
        for run in &page.text_runs {
            if run.text.to_lowercase().contains(needle_lower) {
                let w = ((run.text.len() as f32) * run.size_pt * 0.55) / page.dims.width_pt.max(1.0);
                let h = (run.size_pt * 1.2) / page.dims.height_pt.max(1.0);
                let x = (run.x_pt / page.dims.width_pt.max(1.0)).clamp(0.0, 1.0);
                let y = (1.0 - (run.y_pt / page.dims.height_pt.max(1.0))).clamp(0.0, 1.0);
                return Some([x, y, w.clamp(0.02, 1.0), h.clamp(0.015, 0.2)]);
            }
        }
        None
    }

    fn floor_char_boundary(s: &str, mut index: usize) -> usize {
        index = index.min(s.len());
        while index > 0 && !s.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    fn ceil_char_boundary(s: &str, mut index: usize) -> usize {
        index = index.min(s.len());
        while index < s.len() && !s.is_char_boundary(index) {
            index += 1;
        }
        index
    }

    #[derive(Debug, Clone)]
    struct RawObject {
        dict: String,
        stream: Option<Vec<u8>>,
    }

    fn parse_pdf(path: PathBuf, bytes: &[u8]) -> Result<ZpdfDocument, EngineError> {
        let header_slice = &bytes[..bytes.len().min(1024)];
        let header_text = String::from_utf8_lossy(header_slice);
        if !header_text.contains("%PDF-") {
            return Err(EngineError::InvalidPdf(
                "Missing %PDF- header signature".to_string(),
            ));
        }

        let pdf_version = header_text
            .find("%PDF-")
            .map(|idx| {
                let ver = &header_text[idx + 5..];
                ver.chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect::<String>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "1.7".to_string());

        let objects = extract_objects(bytes);
        let encrypted = objects.values().any(|o| o.dict.contains("/Encrypt"));

        let metadata = extract_metadata(
            &path,
            bytes.len() as u64,
            &pdf_version,
            encrypted,
            &objects,
        );

        let mut page_obj_ids = collect_page_object_ids(&objects);
        page_obj_ids.sort_unstable();

        let mut pages = Vec::new();
        for obj_id in page_obj_ids {
            if let Some(obj) = objects.get(&obj_id) {
                pages.push(parse_page(obj, &objects));
            }
        }

        if pages.is_empty() {
            let fallback_text = extract_fallback_strings(bytes);
            pages.push(build_fallback_page(
                &path,
                &metadata,
                &fallback_text,
            ));
        }

        let outline = extract_outline_items(&objects, pages.len());
        let attachments = extract_attachment_names(&objects);

        let mut final_meta = metadata;
        final_meta.page_count = pages.len();

        Ok(ZpdfDocument {
            path,
            metadata: final_meta,
            pages,
            outline,
            attachments,
        })
    }

    fn extract_objects(bytes: &[u8]) -> HashMap<u32, RawObject> {
        let mut objects = HashMap::new();
        let mut pos = 0usize;

        while pos < bytes.len() {
            let Some(obj_marker) = find_subslice(&bytes[pos..], b" obj") else {
                break;
            };
            let marker_abs = pos + obj_marker;
            let header_start = marker_abs.saturating_sub(24);
            let header = &bytes[header_start..marker_abs];

            if let Some(obj_num) = parse_trailing_obj_id(header) {
                let body_start = marker_abs + 4;
                if let Some(endobj_rel) = find_subslice(&bytes[body_start..], b"endobj") {
                    let body = &bytes[body_start..body_start + endobj_rel];
                    let (dict_bytes, stream_bytes) = split_dict_and_stream(body);
                    let dict = String::from_utf8_lossy(dict_bytes).into_owned();
                    let decoded_stream = stream_bytes.map(|raw| maybe_decompress(raw, &dict));
                    objects.insert(
                        obj_num,
                        RawObject {
                            dict,
                            stream: decoded_stream,
                        },
                    );
                    pos = body_start + endobj_rel + 6;
                    continue;
                }
            }
            pos = marker_abs + 4;
        }

        objects
    }

    fn parse_trailing_obj_id(header: &[u8]) -> Option<u32> {
        let text = std::str::from_utf8(header).ok()?;
        let mut parts = text.split_whitespace().rev();
        let _gen = parts.next()?.parse::<u32>().ok()?;
        let id = parts.next()?.parse::<u32>().ok()?;
        Some(id)
    }

    fn split_dict_and_stream(body: &[u8]) -> (&[u8], Option<&[u8]>) {
        let Some(stream_rel) = find_subslice(body, b"stream") else {
            return (body, None);
        };
        let dict = &body[..stream_rel];
        let mut data_start = stream_rel + 6;
        if body.get(data_start) == Some(&b'\r') && body.get(data_start + 1) == Some(&b'\n') {
            data_start += 2;
        } else if body.get(data_start) == Some(&b'\n') || body.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }

        let tail = &body[data_start..];
        let end_rel = rfind_subslice(tail, b"endstream").unwrap_or(tail.len());
        let mut raw_stream = &tail[..end_rel];
        while raw_stream.ends_with(b"\n") || raw_stream.ends_with(b"\r") {
            raw_stream = &raw_stream[..raw_stream.len() - 1];
        }
        (dict, Some(raw_stream))
    }

    fn maybe_decompress(raw: &[u8], dict: &str) -> Vec<u8> {
        if dict.contains("/FlateDecode") || dict.contains("/Fl") {
            let mut decoder = ZlibDecoder::new(raw);
            let mut out = Vec::new();
            if decoder.read_to_end(&mut out).is_ok() && !out.is_empty() {
                return out;
            }
        }
        raw.to_vec()
    }

    fn collect_page_object_ids(objects: &HashMap<u32, RawObject>) -> Vec<u32> {
        let mut ids = Vec::new();
        for (&id, obj) in objects {
            if is_page_dict(&obj.dict) {
                ids.push(id);
            }
        }
        ids
    }

    fn is_page_dict(dict: &str) -> bool {
        if dict.contains("/Type/Pages") || dict.contains("/Type /Pages") {
            return false;
        }
        dict.contains("/Type /Page") || dict.contains("/Type/Page")
    }

    fn extract_metadata(
        path: &Path,
        file_size_bytes: u64,
        pdf_version: &str,
        encrypted: bool,
        objects: &HashMap<u32, RawObject>,
    ) -> DocumentMetadata {
        let mut meta = DocumentMetadata {
            title: path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string()),
            pdf_version: pdf_version.to_string(),
            file_size_bytes,
            encrypted,
            engine_name: "zpdf (Pure Rust)".to_string(),
            ..DocumentMetadata::default()
        };

        for obj in objects.values() {
            let d = &obj.dict;
            if meta.author.is_none() {
                meta.author = extract_dict_string(d, "/Author");
            }
            if let Some(t) = extract_dict_string(d, "/Title") {
                if !d.contains("/Parent") && !d.contains("/Next") && !d.contains("/Prev") {
                    meta.title = Some(t);
                }
            }
            if meta.subject.is_none() {
                meta.subject = extract_dict_string(d, "/Subject");
            }
            if meta.keywords.is_none() {
                meta.keywords = extract_dict_string(d, "/Keywords");
            }
            if meta.creator.is_none() {
                meta.creator = extract_dict_string(d, "/Creator");
            }
            if meta.producer.is_none() {
                meta.producer = extract_dict_string(d, "/Producer");
            }
            if meta.creation_date.is_none() {
                meta.creation_date = extract_dict_string(d, "/CreationDate");
            }
            if meta.mod_date.is_none() {
                meta.mod_date = extract_dict_string(d, "/ModDate");
            }
        }

        meta
    }

    fn extract_dict_string(dict: &str, key: &str) -> Option<String> {
        let idx = dict.find(key)?;
        let rest = dict[idx + key.len()..].trim_start();
        if !rest.starts_with('(') {
            return None;
        }
        let (parsed, _) = parse_pdf_literal_string(rest.as_bytes())?;
        let trimmed = parsed.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    fn extract_outline_items(objects: &HashMap<u32, RawObject>, page_count: usize) -> Vec<OutlineItem> {
        let mut items = Vec::new();
        let mut ids: Vec<u32> = objects.keys().copied().collect();
        ids.sort_unstable();

        for id in ids {
            let obj = &objects[&id];
            if obj.dict.contains("/Title") && (obj.dict.contains("/Dest") || obj.dict.contains("/A"))
            {
                if let Some(title) = extract_dict_string(&obj.dict, "/Title") {
                    let page_index = items.len().min(page_count.saturating_sub(1));
                    items.push(OutlineItem {
                        title,
                        page_index,
                        depth: 0,
                        children: Vec::new(),
                    });
                    if items.len() >= 120 {
                        break;
                    }
                }
            }
        }

        items
    }

    fn extract_attachment_names(objects: &HashMap<u32, RawObject>) -> Vec<String> {
        let mut names = Vec::new();
        for obj in objects.values() {
            if obj.dict.contains("/Filespec") || obj.dict.contains("/EmbeddedFile") {
                if let Some(name) = extract_dict_string(&obj.dict, "/F")
                    .or_else(|| extract_dict_string(&obj.dict, "/UF"))
                {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
        }
        names
    }

    fn parse_page(page_obj: &RawObject, objects: &HashMap<u32, RawObject>) -> ParsedPage {
        let dims = parse_page_box(&page_obj.dict, "/CropBox")
            .or_else(|| parse_page_box(&page_obj.dict, "/MediaBox"))
            .unwrap_or(PageDimensions::LETTER);

        let rotate = parse_int_after_key(&page_obj.dict, "/Rotate")
            .map(|r| ((r.rem_euclid(360)) / 90 * 90) as u16)
            .unwrap_or(0);

        let mut content_bytes = Vec::new();
        for obj_id in parse_content_refs(&page_obj.dict) {
            if let Some(stream_obj) = objects.get(&obj_id) {
                if let Some(ref stream) = stream_obj.stream {
                    content_bytes.extend_from_slice(stream);
                    content_bytes.push(b'\n');
                }
            }
        }

        let content = String::from_utf8_lossy(&content_bytes);
        let (text_runs, rects, lines, plain_text) = interpret_content_stream(&content, dims);

        ParsedPage {
            dims,
            rotate,
            text_runs,
            rects,
            lines,
            plain_text,
        }
    }

    fn parse_page_box(dict: &str, key: &str) -> Option<PageDimensions> {
        let idx = dict.find(key)?;
        let rest = &dict[idx + key.len()..];
        let start = rest.find('[')?;
        let end = rest[start + 1..].find(']')?;
        let nums: Vec<f32> = rest[start + 1..start + 1 + end]
            .split_whitespace()
            .filter_map(|t| t.parse::<f32>().ok())
            .collect();
        if nums.len() >= 4 {
            let w = (nums[2] - nums[0]).abs();
            let h = (nums[3] - nums[1]).abs();
            if w > 10.0 && h > 10.0 {
                return Some(PageDimensions::new(w, h));
            }
        }
        None
    }

    fn parse_int_after_key(dict: &str, key: &str) -> Option<i32> {
        let idx = dict.find(key)?;
        let rest = dict[idx + key.len()..].trim_start();
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        token.parse::<i32>().ok()
    }

    fn parse_content_refs(dict: &str) -> Vec<u32> {
        let Some(idx) = dict.find("/Contents") else {
            return Vec::new();
        };
        let rest = dict[idx + "/Contents".len()..].trim_start();
        let mut refs = Vec::new();

        if rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let tokens: Vec<&str> = rest[1..end].split_whitespace().collect();
                for chunk in tokens.windows(3) {
                    if chunk[2] == "R" {
                        if let Ok(id) = chunk[0].parse::<u32>() {
                            refs.push(id);
                        }
                    }
                }
            }
        } else {
            let tokens: Vec<&str> = rest.split_whitespace().take(3).collect();
            if tokens.len() >= 3 && tokens[2] == "R" {
                if let Ok(id) = tokens[0].parse::<u32>() {
                    refs.push(id);
                }
            }
        }

        refs
    }

    fn interpret_content_stream(
        stream: &str,
        dims: PageDimensions,
    ) -> (Vec<TextRun>, Vec<RectDraw>, Vec<LineDraw>, String) {
        let mut text_runs = Vec::new();
        let mut rects = Vec::new();
        let mut lines = Vec::new();
        let mut plain_text = String::new();

        let mut tx = 54.0_f32;
        let mut ty = dims.height_pt - 72.0;
        let mut leading = 14.0_f32;
        let mut font_size = 11.0_f32;
        let mut fill_color = [24u8, 24u8, 28u8];
        let mut stroke_color = [60u8, 60u8, 68u8];
        let mut line_width = 1.0_f32;
        let mut pending_path_point: Option<(f32, f32)> = None;
        let mut pending_rect: Option<(f32, f32, f32, f32)> = None;
        let mut num_stack: Vec<f32> = Vec::new();

        for raw_line in stream.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }

            // Capture literal text strings in Tj / TJ / ' operators.
            if line.contains('(') && (line.ends_with("Tj") || line.ends_with("TJ") || line.ends_with('\'')) {
                let extracted = extract_all_literal_strings(line);
                if !extracted.is_empty() {
                    if line.ends_with('\'') {
                        ty -= leading;
                    }
                    let joined = extracted.join("");
                    if !plain_text.is_empty() {
                        plain_text.push(' ');
                    }
                    plain_text.push_str(&joined);
                    text_runs.push(TextRun {
                        x_pt: tx,
                        y_pt: ty,
                        size_pt: font_size,
                        text: joined,
                        color: fill_color,
                    });
                    tx += font_size * 0.48 * extracted.iter().map(|s| s.len() as f32).sum::<f32>();
                    if tx > dims.width_pt - 40.0 {
                        tx = 54.0;
                        ty -= leading;
                    }
                }
                num_stack.clear();
                continue;
            }

            let tokens: Vec<&str> = line.split_whitespace().collect();
            for token in tokens {
                if let Ok(val) = token.parse::<f32>() {
                    num_stack.push(val);
                    continue;
                }
                match token {
                    "BT" => {
                        tx = 54.0;
                        ty = dims.height_pt - 72.0;
                    }
                    "ET" => {
                        tx = 54.0;
                        ty -= leading * 0.8;
                    }
                    "Tf" => {
                        if let Some(sz) = num_stack.pop() {
                            font_size = sz.abs().clamp(4.0, 96.0);
                            leading = (font_size * 1.32).max(8.0);
                        }
                    }
                    "TL" => {
                        if let Some(tl) = num_stack.pop() {
                            leading = tl.abs().clamp(6.0, 120.0);
                        }
                    }
                    "Td" | "TD" => {
                        if num_stack.len() >= 2 {
                            let dy = num_stack.pop().unwrap_or(0.0);
                            let dx = num_stack.pop().unwrap_or(0.0);
                            if token == "TD" {
                                leading = (-dy).abs().max(8.0);
                            }
                            tx += dx;
                            ty += dy;
                        }
                    }
                    "Tm" => {
                        if num_stack.len() >= 6 {
                            let n = num_stack.len();
                            tx = num_stack[n - 2];
                            ty = num_stack[n - 1];
                        }
                    }
                    "T*" => {
                        tx = 54.0;
                        ty -= leading;
                    }
                    "rg" => {
                        if num_stack.len() >= 3 {
                            let b = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            let g = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            let r = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            fill_color = [r, g, b];
                        }
                    }
                    "RG" => {
                        if num_stack.len() >= 3 {
                            let b = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            let g = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            let r = (num_stack.pop().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0) as u8;
                            stroke_color = [r, g, b];
                        }
                    }
                    "g" => {
                        if let Some(gray) = num_stack.pop() {
                            let v = (gray.clamp(0.0, 1.0) * 255.0) as u8;
                            fill_color = [v, v, v];
                        }
                    }
                    "G" => {
                        if let Some(gray) = num_stack.pop() {
                            let v = (gray.clamp(0.0, 1.0) * 255.0) as u8;
                            stroke_color = [v, v, v];
                        }
                    }
                    "w" => {
                        if let Some(w) = num_stack.pop() {
                            line_width = w.clamp(0.25, 16.0);
                        }
                    }
                    "m" => {
                        if num_stack.len() >= 2 {
                            let y = num_stack.pop().unwrap_or(0.0);
                            let x = num_stack.pop().unwrap_or(0.0);
                            pending_path_point = Some((x, y));
                        }
                    }
                    "l" => {
                        if num_stack.len() >= 2 {
                            let y1 = num_stack.pop().unwrap_or(0.0);
                            let x1 = num_stack.pop().unwrap_or(0.0);
                            if let Some((x0, y0)) = pending_path_point {
                                lines.push(LineDraw {
                                    x0_pt: x0,
                                    y0_pt: y0,
                                    x1_pt: x1,
                                    y1_pt: y1,
                                    color: stroke_color,
                                    width_pt: line_width,
                                });
                            }
                            pending_path_point = Some((x1, y1));
                        }
                    }
                    "re" => {
                        if num_stack.len() >= 4 {
                            let h = num_stack.pop().unwrap_or(0.0);
                            let w = num_stack.pop().unwrap_or(0.0);
                            let y = num_stack.pop().unwrap_or(0.0);
                            let x = num_stack.pop().unwrap_or(0.0);
                            pending_rect = Some((x, y, w, h));
                        }
                    }
                    "f" | "F" | "f*" => {
                        if let Some((x, y, w, h)) = pending_rect.take() {
                            rects.push(RectDraw {
                                x_pt: x,
                                y_pt: y,
                                w_pt: w,
                                h_pt: h,
                                fill: Some(fill_color),
                                stroke: None,
                            });
                        }
                    }
                    "S" | "s" => {
                        if let Some((x, y, w, h)) = pending_rect.take() {
                            rects.push(RectDraw {
                                x_pt: x,
                                y_pt: y,
                                w_pt: w,
                                h_pt: h,
                                fill: None,
                                stroke: Some(stroke_color),
                            });
                        }
                    }
                    "B" | "B*" | "b" | "b*" => {
                        if let Some((x, y, w, h)) = pending_rect.take() {
                            rects.push(RectDraw {
                                x_pt: x,
                                y_pt: y,
                                w_pt: w,
                                h_pt: h,
                                fill: Some(fill_color),
                                stroke: Some(stroke_color),
                            });
                        }
                    }
                    _ => {}
                }
                if !token.parse::<f32>().is_ok() {
                    num_stack.clear();
                }
            }
        }

        (text_runs, rects, lines, plain_text)
    }

    fn extract_all_literal_strings(line: &str) -> Vec<String> {
        let bytes = line.as_bytes();
        let mut results = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'(' {
                if let Some((s, consumed)) = parse_pdf_literal_string(&bytes[i..]) {
                    if !s.is_empty() {
                        results.push(s);
                    }
                    i += consumed.max(1);
                    continue;
                }
            }
            i += 1;
        }
        results
    }

    fn parse_pdf_literal_string(bytes: &[u8]) -> Option<(String, usize)> {
        if bytes.first() != Some(&b'(') {
            return None;
        }
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut i = 0usize;

        while i < bytes.len() {
            let b = bytes[i];
            match b {
                b'\\' if i + 1 < bytes.len() => {
                    i += 1;
                    match bytes[i] {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'(' => out.push(b'('),
                        b')' => out.push(b')'),
                        b'\\' => out.push(b'\\'),
                        other => out.push(other),
                    }
                }
                b'(' => {
                    if depth > 0 {
                        out.push(b'(');
                    }
                    depth += 1;
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let s = String::from_utf8_lossy(&out).into_owned();
                        return Some((s, i + 1));
                    }
                    out.push(b')');
                }
                other => out.push(other),
            }
            i += 1;
        }

        Some((String::from_utf8_lossy(&out).into_owned(), i))
    }

    fn extract_fallback_strings(bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = Vec::new();
        for &b in bytes.iter().take(65_536) {
            if b.is_ascii_graphic() || b == b' ' {
                current.push(b);
            } else {
                if current.len() >= 10 {
                    let s = String::from_utf8_lossy(&current).trim().to_string();
                    if !s.contains("obj") && !s.contains("stream") && !s.starts_with('/') {
                        out.push(s);
                    }
                }
                current.clear();
            }
            if out.len() >= 24 {
                break;
            }
        }
        out
    }

    fn build_fallback_page(
        path: &Path,
        meta: &DocumentMetadata,
        fallback_lines: &[String],
    ) -> ParsedPage {
        let dims = PageDimensions::LETTER;
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Document.pdf");

        let mut runs = vec![
            TextRun {
                x_pt: 54.0,
                y_pt: dims.height_pt - 84.0,
                size_pt: 20.0,
                text: filename.to_string(),
                color: [28, 28, 36],
            },
            TextRun {
                x_pt: 54.0,
                y_pt: dims.height_pt - 118.0,
                size_pt: 11.0,
                text: format!(
                    "Rendered with zpdf (Pure Rust) | PDF {} | {} KB",
                    meta.pdf_version,
                    meta.file_size_bytes / 1024
                ),
                color: [90, 96, 112],
            },
        ];

        let mut plain = format!("{filename}\n");
        let mut y = dims.height_pt - 156.0;
        for line in fallback_lines.iter().take(18) {
            runs.push(TextRun {
                x_pt: 54.0,
                y_pt: y,
                size_pt: 10.5,
                text: line.chars().take(72).collect(),
                color: [40, 44, 52],
            });
            plain.push_str(line);
            plain.push('\n');
            y -= 18.0;
        }

        ParsedPage {
            dims,
            rotate: 0,
            text_runs: runs,
            rects: vec![RectDraw {
                x_pt: 54.0,
                y_pt: dims.height_pt - 130.0,
                w_pt: dims.width_pt - 108.0,
                h_pt: 1.5,
                fill: Some([99, 91, 255]),
                stroke: None,
            }],
            lines: Vec::new(),
            plain_text: plain,
        }
    }

    fn rasterize_page(page: &ParsedPage, scale: f32) -> RenderedFrame {
        let width = (page.dims.width_pt * scale).round().clamp(16.0, 4096.0) as u32;
        let height = (page.dims.height_pt * scale).round().clamp(16.0, 4096.0) as u32;
        let mut rgba = vec![255u8; (width as usize) * (height as usize) * BYTES_PER_PIXEL_RGBA8];

        // Subtle crisp paper border
        stroke_rect(&mut rgba, width, height, 0, 0, width as i32, height as i32, [226, 228, 232]);

        for rect in &page.rects {
            let x = (rect.x_pt * scale).round() as i32;
            let y_top = ((page.dims.height_pt - (rect.y_pt + rect.h_pt)) * scale).round() as i32;
            let w = (rect.w_pt * scale).round().max(1.0) as i32;
            let h = (rect.h_pt * scale).round().max(1.0) as i32;
            if let Some(fill) = rect.fill {
                fill_rect(&mut rgba, width, height, x, y_top, w, h, fill);
            }
            if let Some(stroke) = rect.stroke {
                stroke_rect(&mut rgba, width, height, x, y_top, w, h, stroke);
            }
        }

        for line in &page.lines {
            let x0 = (line.x0_pt * scale).round() as i32;
            let y0 = ((page.dims.height_pt - line.y0_pt) * scale).round() as i32;
            let x1 = (line.x1_pt * scale).round() as i32;
            let y1 = ((page.dims.height_pt - line.y1_pt) * scale).round() as i32;
            let thickness = (line.width_pt * scale).round().clamp(1.0, 6.0) as i32;
            draw_line(&mut rgba, width, height, x0, y0, x1, y1, thickness, line.color);
        }

        for run in &page.text_runs {
            let x = (run.x_pt * scale).round() as i32;
            let y = ((page.dims.height_pt - run.y_pt - run.size_pt * 0.8) * scale).round() as i32;
            let glyph_scale = ((run.size_pt * scale) / 7.0).clamp(0.7, 6.0);
            draw_text(&mut rgba, width, height, x, y, glyph_scale, &run.text, run.color);
        }

        RenderedFrame {
            width,
            height,
            rgba,
        }
    }

    fn rotate_frame(frame: RenderedFrame, rotation_deg: u16) -> RenderedFrame {
        let rot = ((rotation_deg / 90) * 90) % 360;
        if rot == 0 {
            return frame;
        }
        let (sw, sh) = (frame.width as usize, frame.height as usize);
        let (dw, dh) = match rot {
            90 | 270 => (sh, sw),
            _ => (sw, sh),
        };
        let mut out = vec![255u8; dw * dh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let src = (y * sw + x) * 4;
                let (dx, dy) = match rot {
                    90 => (sh - 1 - y, x),
                    180 => (sw - 1 - x, sh - 1 - y),
                    270 => (y, sw - 1 - x),
                    _ => (x, y),
                };
                let dst = (dy * dw + dx) * 4;
                out[dst..dst + 4].copy_from_slice(&frame.rgba[src..src + 4]);
            }
        }
        RenderedFrame {
            width: dw as u32,
            height: dh as u32,
            rgba: out,
        }
    }

    fn put_pixel(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, color: [u8; 3]) {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
            return;
        }
        let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
        buf[idx] = color[0];
        buf[idx + 1] = color[1];
        buf[idx + 2] = color[2];
        buf[idx + 3] = 255;
    }

    fn fill_rect(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 3]) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + rw).min(w as i32);
        let y1 = (y + rh).min(h as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                put_pixel(buf, w, h, px, py, color);
            }
        }
    }

    fn stroke_rect(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 3]) {
        for px in x..(x + rw) {
            put_pixel(buf, w, h, px, y, color);
            put_pixel(buf, w, h, px, y + rh - 1, color);
        }
        for py in y..(y + rh) {
            put_pixel(buf, w, h, x, py, color);
            put_pixel(buf, w, h, x + rw - 1, py, color);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line(
        buf: &mut [u8],
        w: u32,
        h: u32,
        mut x0: i32,
        mut y0: i32,
        x1: i32,
        y1: i32,
        thickness: i32,
        color: [u8; 3],
    ) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let radius = (thickness / 2).max(0);
        loop {
            fill_rect(
                buf,
                w,
                h,
                x0 - radius,
                y0 - radius,
                thickness.max(1),
                thickness.max(1),
                color,
            );
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        buf: &mut [u8],
        w: u32,
        h: u32,
        mut x: i32,
        y: i32,
        glyph_scale: f32,
        text: &str,
        color: [u8; 3],
    ) {
        let step = (6.0 * glyph_scale).round().max(2.0) as i32;
        let px_size = glyph_scale.round().max(1.0) as i32;
        for ch in text.chars() {
            if x >= w as i32 - step {
                break;
            }
            if ch == ' ' {
                x += step;
                continue;
            }
            let glyph = glyph_5x7(ch);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits & (1 << (4 - col))) != 0 {
                        let gx = x + (col as f32 * glyph_scale).round() as i32;
                        let gy = y + (row as f32 * glyph_scale).round() as i32;
                        fill_rect(buf, w, h, gx, gy, px_size, px_size, color);
                    }
                }
            }
            x += step;
        }
    }

    fn glyph_5x7(ch: char) -> [u8; 7] {
        match ch.to_ascii_uppercase() {
            'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
            'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
            'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
            'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
            'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
            'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0E],
            'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
            'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
            'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
            'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
            'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
            'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
            'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
            'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
            'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
            'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
            'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
            'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
            'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
            'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
            'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
            'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
            'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
            '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
            '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
            '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
            '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
            '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
            '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
            '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
            '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
            '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
            '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
            '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
            ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
            ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
            ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
            '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
            '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
            '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
            '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
            ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
            '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
            ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
            '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
            '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
            '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
            '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
            '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
            '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
            _ => [0x00, 0x0E, 0x0A, 0x0A, 0x0A, 0x0E, 0x00],
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .rposition(|window| window == needle)
    }
}

#[cfg(feature = "engine-zpdf")]
pub use imp::ZpdfEngine;
