//! Artifact export helpers and bounded safe SVG previews (task 08.04).
//!
//! Export payloads are always written by the backend worker through an injected
//! [`ExportFileWriter`] seam; the UI thread only asks for a save path through
//! Rune's native save dialog and records per-card export status. Suggested
//! names are sanitized to a conservative ASCII slug before they reach the
//! dialog, and selected paths are re-validated before the worker sees them.
//! Writes never silently overwrite an existing file: the first attempt uses an
//! exclusive create, and an existing-file outcome requires an explicit user
//! confirmation before the overwrite attempt runs.
//!
//! SVG previews are rasterized synchronously with Rune's sandboxed vector-only
//! SVG renderer after a fail-closed preflight rejects active content,
//! external references, CSS imports/URLs, declarations/entities and inputs
//! beyond conservative size/depth/element bounds. Anything uncertain falls
//! back to the card's inert source text, and copy remains available there.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use rune::{FileDialogOptions, Pixels, SvgRasterOptions, Tx};

use crate::app::AppState;

/// Largest SVG source accepted for preview before falling back to source.
pub const MAX_SVG_PREVIEW_BYTES: usize = 512 * 1024;
/// Maximum rendered preview side in pixels.
pub const SVG_PREVIEW_MAX_SIDE: u32 = 512;
/// Bounded number of cached SVG preview results kept on the UI thread.
pub const MAX_SVG_PREVIEW_CACHE: usize = 24;
/// Bounded number of SVG preview diagnostics kept on the UI thread.
pub const MAX_SVG_PREVIEW_DIAGNOSTICS: usize = 64;
const MAX_SVG_ELEMENTS: usize = 4096;
const MAX_SVG_DEPTH: usize = 64;

/// Artifact export formats supported by the desktop card actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    ChartJson,
    Svg,
    HtmlSource,
}

impl ExportFormat {
    /// Lowercase file extension without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::ChartJson => "json",
            Self::Svg => "svg",
            Self::HtmlSource => "html",
        }
    }

    /// Dialog filter name for this format.
    pub fn filter_name(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::ChartJson => "Chart JSON",
            Self::Svg => "SVG",
            Self::HtmlSource => "HTML source",
        }
    }

    /// Save dialog title for this format.
    pub fn dialog_title(self) -> &'static str {
        match self {
            Self::Csv => "Export CSV",
            Self::ChartJson => "Export chart JSON",
            Self::Svg => "Export SVG",
            Self::HtmlSource => "Export HTML source",
        }
    }

    fn fallback_stem(self) -> &'static str {
        match self {
            Self::Csv => "data",
            Self::ChartJson | Self::Svg | Self::HtmlSource => "artifact",
        }
    }

    /// Sanitized suggested filename for a title and this format's extension.
    pub fn suggested_file_name(self, title: Option<&str>) -> String {
        let stem = sanitize_export_stem(title.unwrap_or_default(), self.fallback_stem());
        format!("{stem}.{}", self.extension())
    }
}

/// Safe display/status name for a selected save path.
pub fn export_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("export")
        .to_owned()
}

/// Per-card export UI state tracked by `AppState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportStatus {
    Writing {
        filename: String,
    },
    Written {
        filename: String,
        bytes: usize,
    },
    NeedsOverwrite {
        filename: String,
        format: ExportFormat,
        path: PathBuf,
        bytes: Vec<u8>,
    },
    Failed(String),
}

/// Sanitizes a user/model title into a conservative ASCII filename stem.
///
/// Lowercases ASCII letters, keeps digits, collapses any other run to one `-`,
/// trims leading/trailing dashes, bounds the length to 64 characters and uses
/// `fallback` when nothing remains.
pub fn sanitize_export_stem(title: &str, fallback: &str) -> String {
    let mut stem = String::new();
    let mut pending_dash = false;
    for character in title.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if pending_dash && !stem.is_empty() {
                stem.push('-');
            }
            pending_dash = false;
            stem.push(character);
            if stem.len() >= 64 {
                break;
            }
        } else if !stem.is_empty() {
            pending_dash = true;
        }
    }
    let trimmed = stem.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Validates the filename component of a save-dialog path before writing.
///
/// Fails closed on missing/empty names, directory or drive syntax in the
/// filename, Windows-invalid characters, control characters, traversal names
/// and reserved Windows device names. The chosen path itself is never
/// rewritten or relocated.
pub fn validate_export_path(path: &Path) -> Result<(), String> {
    let raw = path.as_os_str().to_string_lossy();
    if raw.ends_with(['\\', '/']) {
        return Err("filename is missing".to_owned());
    }
    let Some(file_name) = path.file_name() else {
        return Err("filename is missing".to_owned());
    };
    let Some(name) = file_name.to_str() else {
        return Err("filename is not valid UTF-8".to_owned());
    };
    validate_export_filename(name)
}

/// Validates one export filename component.
pub fn validate_export_filename(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("filename is empty".to_owned());
    }
    if trimmed != name {
        return Err("filename has leading or trailing whitespace".to_owned());
    }
    if name == "." || name == ".." {
        return Err("filename is a relative directory marker".to_owned());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("filename ends with a dot or space".to_owned());
    }
    if name.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            )
    }) {
        return Err("filename contains characters that are not allowed".to_owned());
    }
    let stem = name.split('.').next().unwrap_or_default();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err("filename is a reserved device name".to_owned());
    }
    Ok(())
}

/// Worker-side file write failure or overwrite conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportWriteError {
    /// A file already exists at the chosen path and overwrite was not confirmed.
    AlreadyExists,
    /// Invalid path or filename rejected before opening the file.
    InvalidPath(String),
    /// Filesystem write failure.
    Io(String),
}

impl fmt::Display for ExportWriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists => formatter.write_str("a file already exists at that path"),
            Self::InvalidPath(message) | Self::Io(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ExportWriteError {}

/// Seam for worker-thread export writes. Production writes the selected file;
/// tests inject a recording/failing implementation so no real file is touched.
pub trait ExportFileWriter: Send + Sync + fmt::Debug {
    fn write_export(
        &self,
        path: &Path,
        bytes: &[u8],
        overwrite: bool,
    ) -> Result<usize, ExportWriteError>;
}

/// Production worker writer using an exclusive create unless overwrite was
/// explicitly confirmed by the user.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemExportFileWriter;

impl ExportFileWriter for SystemExportFileWriter {
    fn write_export(
        &self,
        path: &Path,
        bytes: &[u8],
        overwrite: bool,
    ) -> Result<usize, ExportWriteError> {
        validate_export_path(path).map_err(ExportWriteError::InvalidPath)?;
        if path.is_dir() {
            return Err(ExportWriteError::Io(
                "the chosen path is a directory".to_owned(),
            ));
        }
        let mut options = OpenOptions::new();
        options.write(true);
        if overwrite {
            options.create(true).truncate(true);
        } else {
            options.create_new(true);
        }
        let mut file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ExportWriteError::AlreadyExists);
            }
            Err(error) => return Err(ExportWriteError::Io(error.to_string())),
        };
        file.write_all(bytes)
            .and_then(|()| file.flush())
            .map_err(|error| ExportWriteError::Io(error.to_string()))?;
        Ok(bytes.len())
    }
}

/// Returns the user-facing label for one export format.
pub fn export_label(format: ExportFormat) -> String {
    format!("Export .{}", format.extension())
}

/// Sanitized scope key for one card export action's state and element keys.
pub fn export_scope_key(prefix: &str, format: ExportFormat) -> String {
    format!("{prefix}:{}", format.extension())
}

/// Stable element key for one export action button.
pub fn export_button_key(prefix: &str, format: ExportFormat) -> String {
    format!("{prefix}-export-{}", format.extension())
}

/// Stable element key for one export status/error/confirmation text.
pub fn export_status_key(prefix: &str, format: ExportFormat) -> String {
    format!("{prefix}-export-status-{}", format.extension())
}

/// Stable element key for the explicit overwrite confirmation button.
pub fn export_overwrite_key(prefix: &str, format: ExportFormat) -> String {
    format!("{prefix}-export-overwrite-{}", format.extension())
}

/// Stable element key for cancelling an overwrite confirmation.
pub fn export_cancel_overwrite_key(prefix: &str, format: ExportFormat) -> String {
    format!("{prefix}-export-cancel-{}", format.extension())
}

/// Opens Rune's native save dialog for one artifact export. Choosing a path
/// dispatches the worker write from the dialog callback; cancellation is a
/// no-op and the content is never opened or executed.
pub fn show_export_dialog(
    tx: &mut Tx,
    prefix: String,
    format: ExportFormat,
    title: Option<String>,
    bytes: Vec<u8>,
) {
    let options = FileDialogOptions {
        title: format.dialog_title().to_owned(),
        file_name: Some(format.suggested_file_name(title.as_deref())),
        confirm_label: Some("Export".to_owned()),
        ..FileDialogOptions::default()
    }
    .filter(format.filter_name(), &[format.extension()]);
    let scope_key = export_scope_key(&prefix, format);
    tx.save_file(options, move |state: &mut AppState, result, _tx| {
        state.apply_export_dialog_answer(scope_key, format, bytes, result);
    });
}

/// Exact CSV bytes for a chart artifact payload, or `None` when the artifact
/// has `exportCsv: false` or cannot be parsed as a chart.
pub fn chart_csv_export_bytes(content: &str) -> Option<Vec<u8>> {
    let spec = anvil_client::parse_chart_artifact(content).ok()?;
    spec.export_csv.then(|| spec.to_csv().into_bytes())
}

/// Test/diagnostic view of one SVG preview dispatch outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SvgPreviewDiagnostic {
    pub key: String,
    pub rendered: bool,
    pub width: u32,
    pub height: u32,
    pub reason: Option<String>,
}

/// Outcome of validating and rasterizing one completed SVG artifact.
#[derive(Clone)]
pub enum SvgPreviewOutcome {
    Rendered(SvgPreview),
    Rejected(String),
}

impl SvgPreviewOutcome {
    fn diagnostic(&self, key: &str) -> SvgPreviewDiagnostic {
        match self {
            Self::Rendered(preview) => SvgPreviewDiagnostic {
                key: key.to_owned(),
                rendered: true,
                width: preview.width,
                height: preview.height,
                reason: None,
            },
            Self::Rejected(reason) => SvgPreviewDiagnostic {
                key: key.to_owned(),
                rendered: false,
                width: 0,
                height: 0,
                reason: Some(reason.clone()),
            },
        }
    }
}

/// Rasterized static SVG preview ready for `El::pixels_fit`.
#[derive(Clone)]
pub struct SvgPreview {
    pub width: u32,
    pub height: u32,
    pixels: Pixels,
}

impl SvgPreview {
    pub fn pixels(&self) -> &Pixels {
        &self.pixels
    }
}

impl fmt::Debug for SvgPreview {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SvgPreview")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

fn fnv1a(content: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in content.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[derive(Default)]
struct SvgCache {
    entries: Vec<(String, SvgPreviewOutcome)>,
}

thread_local! {
    static SVG_PREVIEW_CACHE: RefCell<SvgCache> =
        const { RefCell::new(SvgCache { entries: Vec::new() }) };
    static SVG_PREVIEW_DIAGNOSTICS: RefCell<BTreeMap<String, SvgPreviewDiagnostic>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// Resolves and caches one scoped card's SVG preview outcome. Cache entries
/// and diagnostics are bounded; the same prefix/content reuses its raster.
pub fn svg_preview_outcome(prefix: &str, content: &str) -> SvgPreviewOutcome {
    let key = format!(
        "{prefix}:{len}:{hash:x}",
        len = content.len(),
        hash = fnv1a(content)
    );
    let cached = SVG_PREVIEW_CACHE.with(|cache| {
        let cache = cache.borrow();
        if let Some(index) = cache.entries.iter().position(|(entry, _)| entry == &key) {
            return Some(cache.entries[index].1.clone());
        }
        None
    });
    let outcome = cached.unwrap_or_else(|| {
        let outcome = rasterize_static_svg(content);
        SVG_PREVIEW_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(index) = cache.entries.iter().position(|(entry, _)| entry == &key) {
                cache.entries[index].1 = outcome.clone();
            } else {
                if cache.entries.len() >= MAX_SVG_PREVIEW_CACHE {
                    cache.entries.remove(0);
                }
                cache.entries.push((key.clone(), outcome.clone()));
            }
        });
        outcome
    });
    let diagnostic_key = export_scope_key(prefix, ExportFormat::Svg);
    SVG_PREVIEW_DIAGNOSTICS.with(|diagnostics| {
        let mut diagnostics = diagnostics.borrow_mut();
        if diagnostics.len() >= MAX_SVG_PREVIEW_DIAGNOSTICS
            && !diagnostics.contains_key(&diagnostic_key)
            && let Some(first) = diagnostics.keys().next().cloned()
        {
            diagnostics.remove(&first);
        }
        diagnostics.insert(diagnostic_key.clone(), outcome.diagnostic(&diagnostic_key));
    });
    outcome
}

/// Clears cached SVG previews and diagnostics recorded by the UI thread.
pub fn reset_svg_preview_state() {
    SVG_PREVIEW_CACHE.with(|cache| cache.borrow_mut().entries.clear());
    SVG_PREVIEW_DIAGNOSTICS.with(|diagnostics| diagnostics.borrow_mut().clear());
}

/// Number of distinct cached SVG preview entries (bounded).
pub fn svg_preview_cache_len() -> usize {
    SVG_PREVIEW_CACHE.with(|cache| cache.borrow().entries.len())
}

/// Number of recorded SVG preview diagnostics (bounded).
pub fn svg_preview_diagnostic_count() -> usize {
    SVG_PREVIEW_DIAGNOSTICS.with(|diagnostics| diagnostics.borrow().len())
}

/// Drains recorded SVG preview diagnostics in scope-key order.
pub fn take_svg_preview_diagnostics() -> Vec<SvgPreviewDiagnostic> {
    SVG_PREVIEW_DIAGNOSTICS.with(|diagnostics| {
        std::mem::take(&mut *diagnostics.borrow_mut())
            .into_values()
            .collect()
    })
}

const ALLOWED_SVG_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "title",
    "desc",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "path",
    "lineargradient",
    "radialgradient",
    "stop",
    "clippath",
];

const FORBIDDEN_SVG_ELEMENTS: &[&str] = &[
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "link",
    "meta",
    "base",
    "audio",
    "video",
    "canvas",
    "handler",
    "listener",
    "animate",
    "animatetransform",
    "animatemotion",
    "animatecolor",
    "set",
    "discard",
    "style",
    "image",
    "feimage",
    "use",
    "a",
];

const FORBIDDEN_COMPACT_REFERENCES: &[&str] = &[
    "javascript:",
    "vbscript:",
    "data:",
    "file:",
    "ftp:",
    "blob:",
    "filesystem:",
    "about:",
    "expression(",
    "@import",
    "-moz-binding",
    "behavior:",
];

fn check_entities(value: &str) -> Result<(), String> {
    let mut rest = value;
    while let Some(index) = rest.find('&') {
        let after = &rest[index + 1..];
        let Some(end) = after.find(';') else {
            return Err("SVG attribute contains an unterminated entity".to_owned());
        };
        let name = &after[..end];
        if !matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
            return Err(format!("SVG entity &{name}; is not supported"));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

fn validate_svg_attribute(tag: &str, raw_attr: &str, value: &str) -> Result<(), String> {
    let attr = raw_attr.to_ascii_lowercase();
    let local = attr
        .rsplit_once(':')
        .map_or(attr.as_str(), |(_, name)| name);
    if attr.starts_with("on") || local.starts_with("on") {
        return Err(format!(
            "event handler attribute {attr:?} on <{tag}> is not allowed"
        ));
    }
    if attr == "xmlns" {
        if value == "http://www.w3.org/2000/svg" {
            return Ok(());
        }
        return Err(format!("invalid xmlns {value:?} on <{tag}>"));
    }
    if attr == "xmlns:xlink" {
        if value == "http://www.w3.org/1999/xlink" {
            return Ok(());
        }
        return Err(format!("invalid xmlns:xlink {value:?} on <{tag}>"));
    }
    if local == "href"
        || matches!(
            attr.as_str(),
            "src"
                | "action"
                | "formaction"
                | "poster"
                | "data"
                | "background"
                | "dynsrc"
                | "lowsrc"
        )
    {
        return Err(format!(
            "reference attribute {attr:?} on <{tag}> is not allowed in static SVG"
        ));
    }
    if attr == "filter" || attr == "mask" || local.starts_with("marker") {
        return Err(format!(
            "resource attribute {attr:?} on <{tag}> is not supported"
        ));
    }
    if value.contains('\\') {
        return Err(format!(
            "CSS escape sequences in attribute {attr:?} on <{tag}> are not supported"
        ));
    }
    check_entities(value)?;
    let compact: String = value
        .chars()
        .filter(|character| !character.is_whitespace() && !character.is_control())
        .flat_map(char::to_lowercase)
        .collect();
    for bad in FORBIDDEN_COMPACT_REFERENCES {
        if compact.contains(bad) {
            return Err(format!(
                "disallowed reference {bad:?} in attribute {attr:?} on <{tag}>"
            ));
        }
    }
    if compact.contains("http:") || compact.contains("https:") {
        return Err(format!(
            "external URL in attribute {attr:?} on <{tag}> is not allowed"
        ));
    }
    if compact.contains("url(") {
        if attr == "style" {
            return Err(format!(
                "CSS url() references in style on <{tag}> are not supported"
            ));
        }
        let mut rest = compact.as_str();
        while let Some(index) = rest.find("url(") {
            let after = &rest[index + 4..];
            let Some(end) = after.find(')') else {
                return Err(format!("malformed url() reference on <{tag}>"));
            };
            let target =
                after[..end].trim_matches(|character| matches!(character, '\'' | '"' | ' '));
            let local_only = target.strip_prefix('#').is_some_and(|id| {
                !id.is_empty()
                    && id.chars().all(|character| {
                        character.is_ascii_alphanumeric()
                            || matches!(character, '-' | '_' | '.' | ':')
                    })
            });
            if !local_only {
                return Err(format!(
                    "only local url(#id) references are supported on <{tag}>"
                ));
            }
            rest = &after[end + 1..];
        }
    }
    Ok(())
}

/// Fail-closed static SVG preflight for preview rendering.
///
/// Accepts a bounded subset of static vector SVG (basic shapes, groups,
/// definitions, gradients and local `url(#id)` paint references) and rejects
/// active content, handlers, external resources/URLs, CSS imports and URLs,
/// declarations/entities, text (Rune's vector-only build has no text shaping)
/// and unknown elements or malformed markup.
pub fn validate_static_svg(content: &str) -> Result<(), String> {
    if content.trim().is_empty() {
        return Err("SVG source is empty".to_owned());
    }
    if content.len() > MAX_SVG_PREVIEW_BYTES {
        return Err(format!(
            "SVG source exceeds the {} byte preview limit",
            MAX_SVG_PREVIEW_BYTES
        ));
    }
    if content
        .bytes()
        .any(|byte| byte == 0 || (byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r')))
    {
        return Err("SVG source contains control characters".to_owned());
    }
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut index = usize::from(content.starts_with('\u{feff}')) * 3;
    let mut seen_root = false;
    let mut seen_xml_declaration = false;
    let mut elements = 0usize;
    let mut depth = 0usize;
    while index < len {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let remaining = &content[index..];
        if let Some(rest) = remaining.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return Err("SVG comment is not terminated".to_owned());
            };
            index += 4 + end + 3;
            continue;
        }
        if let Some(rest) = remaining.strip_prefix("<?") {
            let Some(end) = rest.find("?>") else {
                return Err("SVG processing instruction is not terminated".to_owned());
            };
            let instruction = rest[..end].trim_start();
            let lower = instruction.to_ascii_lowercase();
            let is_xml_declaration = lower == "xml"
                || lower.starts_with("xml ")
                || lower.starts_with("xml\t")
                || lower.starts_with("xml\n")
                || lower.starts_with("xml\r");
            if !is_xml_declaration || seen_xml_declaration || seen_root || elements > 0 {
                return Err("only a leading XML declaration is supported in SVG".to_owned());
            }
            seen_xml_declaration = true;
            index += 2 + end + 2;
            continue;
        }
        if remaining.starts_with("<!") {
            return Err("SVG declarations, entities and CDATA are not supported".to_owned());
        }
        if remaining.starts_with("</") {
            let Some(end) = remaining.find('>') else {
                return Err("SVG closing tag is not terminated".to_owned());
            };
            if depth == 0 {
                return Err("SVG has an unexpected closing tag".to_owned());
            }
            depth -= 1;
            index += end + 1;
            continue;
        }
        let mut cursor = index + 1;
        while cursor < len
            && !bytes[cursor].is_ascii_whitespace()
            && !matches!(bytes[cursor], b'/' | b'>')
        {
            cursor += 1;
        }
        if cursor == index + 1 {
            return Err("SVG contains a malformed tag".to_owned());
        }
        let raw_name = &content[index + 1..cursor];
        if raw_name.contains(':') {
            return Err(format!(
                "namespace-prefixed SVG element <{raw_name}> is not supported"
            ));
        }
        let name = raw_name.to_ascii_lowercase();
        if FORBIDDEN_SVG_ELEMENTS.contains(&name.as_str()) {
            return Err(format!(
                "active or externally referenced SVG element <{name}> is not allowed"
            ));
        }
        if !ALLOWED_SVG_ELEMENTS.contains(&name.as_str()) {
            return Err(format!("unsupported SVG element <{name}>"));
        }
        if !seen_root {
            if name != "svg" {
                return Err("SVG root element must be <svg>".to_owned());
            }
            seen_root = true;
        }
        elements += 1;
        if elements > MAX_SVG_ELEMENTS {
            return Err(format!(
                "SVG exceeds the {MAX_SVG_ELEMENTS} element preview limit"
            ));
        }
        depth += 1;
        if depth > MAX_SVG_DEPTH {
            return Err(format!("SVG exceeds the {MAX_SVG_DEPTH} level depth limit"));
        }
        let mut self_closing = false;
        loop {
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor >= len {
                return Err("SVG tag is not terminated".to_owned());
            }
            if bytes[cursor] == b'>' {
                cursor += 1;
                break;
            }
            if bytes[cursor] == b'/' {
                if bytes.get(cursor + 1) == Some(&b'>') {
                    self_closing = true;
                    cursor += 2;
                    break;
                }
                return Err("malformed self-closing SVG tag".to_owned());
            }
            let attr_start = cursor;
            while cursor < len
                && !bytes[cursor].is_ascii_whitespace()
                && !matches!(bytes[cursor], b'=' | b'>' | b'/')
            {
                cursor += 1;
            }
            if cursor == attr_start {
                return Err("malformed SVG attribute".to_owned());
            }
            let raw_attr = &content[attr_start..cursor];
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if bytes.get(cursor) != Some(&b'=') {
                return Err("SVG attributes must have values".to_owned());
            }
            cursor += 1;
            while cursor < len && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            let Some(&quote) = bytes.get(cursor) else {
                return Err("SVG attribute value is missing".to_owned());
            };
            if quote != b'"' && quote != b'\'' {
                return Err("SVG attribute values must be quoted".to_owned());
            }
            cursor += 1;
            let value_start = cursor;
            while cursor < len && bytes[cursor] != quote {
                if bytes[cursor] == b'<' {
                    return Err("SVG attribute value contains an unescaped '<'".to_owned());
                }
                cursor += 1;
            }
            if cursor >= len {
                return Err("SVG attribute value is not terminated".to_owned());
            }
            let value = &content[value_start..cursor];
            cursor += 1;
            validate_svg_attribute(&name, raw_attr, value)?;
        }
        if self_closing {
            depth -= 1;
        }
        index = cursor;
    }
    if !seen_root {
        return Err("SVG must contain a root <svg> element".to_owned());
    }
    if depth != 0 {
        return Err("SVG has unclosed elements".to_owned());
    }
    Ok(())
}

/// Validates and rasterizes one SVG source with bounded input/output, using
/// Rune's sandboxed vector-only renderer with no network or filesystem access.
pub fn rasterize_static_svg(content: &str) -> SvgPreviewOutcome {
    if let Err(reason) = validate_static_svg(content) {
        return SvgPreviewOutcome::Rejected(reason);
    }
    let options = SvgRasterOptions::new(SVG_PREVIEW_MAX_SIDE);
    match rune::svg_rgba_with_options(content.as_bytes(), &options) {
        Ok((width, height, rgba)) => {
            if width == 0
                || height == 0
                || width > SVG_PREVIEW_MAX_SIDE
                || height > SVG_PREVIEW_MAX_SIDE
                || rgba.len() != width as usize * height as usize * 4
            {
                return SvgPreviewOutcome::Rejected(
                    "SVG rasterizer returned an invalid image size".to_owned(),
                );
            }
            let pixels = Pixels::from_rgba(width, height, rgba);
            if pixels.size() != (width, height) {
                return SvgPreviewOutcome::Rejected(
                    "SVG rasterizer returned empty pixels".to_owned(),
                );
            }
            SvgPreviewOutcome::Rendered(SvgPreview {
                width,
                height,
                pixels,
            })
        }
        Err(error) => SvgPreviewOutcome::Rejected(format!("SVG could not be parsed: {error}")),
    }
}
