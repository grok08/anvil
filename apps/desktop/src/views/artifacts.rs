//! Consistent presentation of completed turn artifacts (task 08.02).
//!
//! Live artifact deltas are reduced by `TurnState` into one ordered artifact per
//! artifact ID; saved artifacts are reconstructed from persisted artifact item
//! content. Both paths converge on `ArtifactCardModel`, which the card renders
//! with a completion gate: partial or aborted artifacts stay on a compact inert
//! placeholder, unknown MIME types and missing metadata render safe fallbacks,
//! and only completed, recognized artifacts are passed to the child preview
//! dispatcher through `CompletedArtifact`. Source, copy and expand controls are
//! inert (plain selectable text / clipboard request) and never execute artifact
//! markup. In 08.04 completed SVG artifacts preview through the bounded safe
//! SVG path and completed artifacts offer explicit save-dialog export actions.
//! In 08.05 completed HTML artifacts render as inert syntax-highlighted
//! selectable source with a clear note that active preview / Open in Browser is
//! unavailable, while exact copy and explicit Export .html remain available.

use std::cell::RefCell;
use std::collections::BTreeMap;

use anvil_client::protocol::api::{TurnItemRecord, TurnRecord, TurnStatus};
use anvil_client::protocol::events::TurnItemKind;
use rune::{El, Tx, col, el, row, text};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{CopyButton, Kit};

use crate::app::AppState;
use crate::export::{
    ExportFormat, ExportStatus, export_button_key, export_cancel_overwrite_key, export_label,
    export_overwrite_key, export_scope_key, export_status_key, svg_preview_outcome,
};
use crate::theme::AnvilTokens;
use crate::turn::{LiveArtifact, LiveTurn};

/// MIME type for structured chart artifacts.
pub const CHART_ARTIFACT_MIME_TYPE: &str = "application/vnd.anvil.chart+json";
/// MIME type for standalone SVG artifacts.
pub const SVG_ARTIFACT_MIME_TYPE: &str = "image/svg+xml";
/// MIME type for HTML artifacts (always rendered as inert source in desktop).
pub const HTML_ARTIFACT_MIME_TYPE: &str = "text/html";
/// Explicit outcome note shown with every completed HTML artifact card.
///
/// The existing web client's sandboxed preview is rendered inline from an
/// already-loaded artifact and has no per-artifact route or identifier that a
/// browser URL could target reliably. Desktop therefore exposes no Open in
/// Browser action, never launches raw temporary files and never embeds a web
/// engine; it keeps the source inert and offers exact export instead.
pub const HTML_HANDOFF_NOTE: &str = "Open in Browser is unavailable: the web client has no route to open this saved artifact in its sandboxed preview, and desktop never renders, executes, or launches model HTML. Select or copy the inert highlighted source below, or use Export .html to save the exact file.";

/// Recognized MIME families that child renderers can plug into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactPreviewKind {
    Chart,
    Svg,
    Html,
}

impl ArtifactPreviewKind {
    /// Human readable type name used in metadata and preview labels.
    pub fn label(self) -> &'static str {
        match self {
            Self::Chart => "Chart",
            Self::Svg => "SVG",
            Self::Html => "HTML",
        }
    }

    /// Canonical MIME type for this preview kind.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Chart => CHART_ARTIFACT_MIME_TYPE,
            Self::Svg => SVG_ARTIFACT_MIME_TYPE,
            Self::Html => HTML_ARTIFACT_MIME_TYPE,
        }
    }
}

/// Completion state of one artifact card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactCompletion {
    /// The artifact item completed (live) or the saved turn is complete.
    Complete,
    /// The live turn is still running and the artifact item has not completed.
    Streaming,
    /// The turn or stream ended without the artifact item completing.
    Incomplete,
}

impl ArtifactCompletion {
    fn word(self) -> &'static str {
        match self {
            Self::Complete => "Complete",
            Self::Streaming => "Streaming",
            Self::Incomplete => "Incomplete",
        }
    }
}

/// Unified card data reconstructed from a live turn or a saved turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactCardModel {
    /// Stable identity within the turn (wire artifact ID, or item-derived fallback).
    pub id: String,
    pub item_id: String,
    /// Raw optional artifact ID; `None` labels missing metadata.
    pub artifact_id: Option<String>,
    /// Raw optional MIME type; `None` labels missing metadata.
    pub mime_type: Option<String>,
    /// Raw optional title; `None` labels missing metadata.
    pub title: Option<String>,
    pub content: String,
    pub completion: ArtifactCompletion,
}

impl ArtifactCardModel {
    /// Returns completed, non-empty, recognized data for child renderers.
    ///
    /// This is the only constructor for [`CompletedArtifact`], so child
    /// renderers cannot receive partial, empty, unknown or missing-MIME content.
    pub fn completed(&self) -> Option<CompletedArtifact<'_>> {
        if self.completion != ArtifactCompletion::Complete || self.content.is_empty() {
            return None;
        }
        let mime = self.mime_type.as_deref()?.trim();
        let kind = preview_kind_for_mime(mime)?;
        Some(CompletedArtifact {
            id: &self.id,
            kind,
            mime_type: mime,
            title: self.title.as_deref(),
            content: &self.content,
        })
    }
}

/// Completed artifact data handed to a child preview renderer.
///
/// Fields are private and the type is only constructed inside this module by
/// [`ArtifactCardModel::completed`], keeping the completion gate enforceable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletedArtifact<'a> {
    id: &'a str,
    kind: ArtifactPreviewKind,
    mime_type: &'a str,
    title: Option<&'a str>,
    content: &'a str,
}

impl<'a> CompletedArtifact<'a> {
    pub fn id(&self) -> &'a str {
        self.id
    }

    pub fn kind(&self) -> ArtifactPreviewKind {
        self.kind
    }

    pub fn mime_type(&self) -> &'a str {
        self.mime_type
    }

    pub fn title(&self) -> Option<&'a str> {
        self.title
    }

    pub fn content(&self) -> &'a str {
        self.content
    }
}

/// Resume of one child preview dispatch, recorded for verification that no
/// preview runs for partial or unknown content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewInvocation {
    pub artifact_id: String,
    pub kind: ArtifactPreviewKind,
}

/// Resolves a raw MIME type (ignoring parameters) to a recognized preview kind.
pub fn preview_kind_for_mime(mime: &str) -> Option<ArtifactPreviewKind> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        CHART_ARTIFACT_MIME_TYPE => Some(ArtifactPreviewKind::Chart),
        SVG_ARTIFACT_MIME_TYPE => Some(ArtifactPreviewKind::Svg),
        HTML_ARTIFACT_MIME_TYPE => Some(ArtifactPreviewKind::Html),
        _ => None,
    }
}

fn clean_metadata(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn live_artifact_id(artifact: &LiveArtifact) -> Option<String> {
    clean_metadata(Some(artifact.id.as_str()))
}

/// Builds card models for one live turn from the reducer's per-artifact state,
/// preserving first-seen artifact ordering and marking unfinished artifacts inert.
pub fn live_artifact_models(live: &LiveTurn) -> Vec<ArtifactCardModel> {
    let streaming_turn = live.status == TurnStatus::Running && !live.final_status_applied();
    live.artifacts
        .iter()
        .map(|artifact| {
            let artifact_id = live_artifact_id(artifact);
            let id = artifact_id
                .clone()
                .unwrap_or_else(|| artifact.item_id.clone());
            let completion = if artifact.complete {
                ArtifactCompletion::Complete
            } else if streaming_turn {
                ArtifactCompletion::Streaming
            } else {
                ArtifactCompletion::Incomplete
            };
            ArtifactCardModel {
                id,
                item_id: artifact.item_id.clone(),
                artifact_id,
                mime_type: clean_metadata(Some(artifact.mime_type.as_str())),
                title: clean_metadata(Some(artifact.title.as_str())),
                content: artifact.content.clone(),
                completion,
            }
        })
        .collect()
}

/// Reconstructs one saved turn's artifacts from persisted artifact item content,
/// ordered by item sequence and original item order. Only completed saved turns
/// treat their persisted artifact content as complete; aborted or still-running
/// snapshots stay inert.
pub fn saved_artifact_models(turn: &TurnRecord) -> Vec<ArtifactCardModel> {
    let mut items: Vec<(usize, &TurnItemRecord)> = turn
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.kind == TurnItemKind::Artifact)
        .collect();
    items.sort_by_key(|(index, item)| (item.seq, *index));
    let completion = if turn.status == TurnStatus::Completed {
        ArtifactCompletion::Complete
    } else {
        ArtifactCompletion::Incomplete
    };
    items
        .into_iter()
        .map(|(_, item)| {
            let artifact_id = clean_metadata(item.content.artifact_id.as_deref());
            let id = artifact_id.clone().unwrap_or_else(|| item.id.clone());
            ArtifactCardModel {
                id,
                item_id: item.id.clone(),
                artifact_id,
                mime_type: clean_metadata(item.content.mime_type.as_deref()),
                title: clean_metadata(item.content.title.as_deref()),
                content: item.content.text.clone(),
                completion,
            }
        })
        .collect()
}

fn sanitize_key(value: &str) -> String {
    let mut safe = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches('-').to_owned()
}

/// Server/thread/turn/artifact scoped prefix for one card's element keys.
pub fn card_prefix(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!(
        "artifact-{}",
        crate::views::markdown::item_key_for(thread_id, turn_id, &sanitize_key(artifact_key))
    )
}

/// Stable key for the artifact list wrapper on one turn.
pub fn list_key(thread_id: &str, turn_id: &str) -> String {
    format!(
        "timeline-artifacts-{}",
        crate::views::markdown::item_key_for(thread_id, turn_id, "artifacts")
    )
}

/// Stable key for one artifact card region.
pub fn card_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-card", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for one card's title (or "Untitled artifact" placeholder title).
pub fn title_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-title", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for one card's metadata/type/missing-field labels.
pub fn metadata_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-metadata", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for one card's visible completion status word.
pub fn status_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-status", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for one card's compact pre-completion placeholder.
pub fn placeholder_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!(
        "{}-placeholder",
        card_prefix(thread_id, turn_id, artifact_key)
    )
}

/// Stable key for one card's safe fallback for unknown/empty/missing-MIME content.
pub fn fallback_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-fallback", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for one card's completed child preview wrapper.
pub fn preview_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-preview", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for the raw source toggle control.
pub fn source_toggle_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!(
        "{}-source-toggle",
        card_prefix(thread_id, turn_id, artifact_key)
    )
}

/// Stable key for one card's raw inert source text.
pub fn source_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-source", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for the copy-source control.
pub fn copy_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-copy", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for the expand/collapse control.
pub fn expand_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!("{}-expand", card_prefix(thread_id, turn_id, artifact_key))
}

/// Stable key for the expanded full-source text.
pub fn expanded_source_key(thread_id: &str, turn_id: &str, artifact_key: &str) -> String {
    format!(
        "{}-expanded-source",
        card_prefix(thread_id, turn_id, artifact_key)
    )
}

/// Stable key for one rendered static SVG preview image.
pub fn svg_image_key(prefix: &str) -> String {
    format!("{prefix}-svg-image")
}

/// Stable key for one rendered SVG preview status/size label.
pub fn svg_status_key(prefix: &str) -> String {
    format!("{prefix}-svg-status")
}

/// Stable key for one SVG preview fallback reason text.
pub fn svg_error_key(prefix: &str) -> String {
    format!("{prefix}-svg-error")
}

/// Stable key for one SVG preview fallback inert source text.
pub fn svg_source_key(prefix: &str) -> String {
    format!("{prefix}-svg-source")
}

/// Stable key for one HTML handoff inert/highlighted status label.
pub fn html_status_key(prefix: &str) -> String {
    format!("{prefix}-html-status")
}

/// Stable key for one HTML handoff explanation note.
pub fn html_handoff_note_key(prefix: &str) -> String {
    format!("{prefix}-html-note")
}

/// Stable key for one completed HTML artifact's inert highlighted source text.
pub fn html_source_key(prefix: &str) -> String {
    format!("{prefix}-html-source")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ArtifactCardUiState {
    show_source: bool,
    expanded: bool,
}

thread_local! {
    static CARD_UI: RefCell<BTreeMap<String, ArtifactCardUiState>> =
        const { RefCell::new(BTreeMap::new()) };
    /// One diagnostic entry per scoped card prefix. Re-rendering the same card
    /// overwrites its entry instead of appending, so production renders (which
    /// never drain this) keep the log bounded by the number of visible cards.
    static PREVIEW_INVOCATIONS: RefCell<BTreeMap<String, PreviewInvocation>> =
        const { RefCell::new(BTreeMap::new()) };
}

fn card_ui(prefix: &str) -> ArtifactCardUiState {
    CARD_UI.with(|ui| ui.borrow().get(prefix).copied().unwrap_or_default())
}

fn toggle_source(prefix: &str) {
    CARD_UI.with(|ui| {
        let mut map = ui.borrow_mut();
        let state = map.entry(prefix.to_owned()).or_default();
        state.show_source = !state.show_source;
    });
}

fn toggle_expanded(prefix: &str) {
    CARD_UI.with(|ui| {
        let mut map = ui.borrow_mut();
        let state = map.entry(prefix.to_owned()).or_default();
        state.expanded = !state.expanded;
    });
}

/// Clears scoped source/expand UI overrides and recorded preview invocations.
pub fn reset_artifact_card_state() {
    CARD_UI.with(|ui| ui.borrow_mut().clear());
    PREVIEW_INVOCATIONS.with(|log| log.borrow_mut().clear());
}

/// Drains the preview dispatch log recorded since the last call, in scoped-key order.
pub fn take_preview_invocations() -> Vec<PreviewInvocation> {
    PREVIEW_INVOCATIONS.with(|log| {
        std::mem::take(&mut *log.borrow_mut())
            .into_values()
            .collect()
    })
}

/// Number of distinct completed-preview cards currently recorded.
pub fn preview_invocation_count() -> usize {
    PREVIEW_INVOCATIONS.with(|log| log.borrow().len())
}

fn toggle_button(
    key: String,
    label: &'static str,
    description: String,
    expanded: bool,
    prefix: String,
    toggle_source_view: bool,
    kit: &Kit,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .description(description)
        .expanded(expanded)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_base)
        .on_press(move |_state: &mut AppState| {
            if toggle_source_view {
                toggle_source(&prefix);
            } else {
                toggle_expanded(&prefix);
            }
        })
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn compact_note(key: String, message: String, kit: &Kit, tokens: &AnvilTokens) -> El {
    col()
        .key(format!("{key}-box"))
        .w_full()
        .min_w(0.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(message)
                .key(key)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
}

fn source_box(
    box_key: String,
    text_key: String,
    heading: &'static str,
    content: &str,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let body = if content.is_empty() {
        text("No source available".to_owned())
            .key(text_key)
            .font(kit.ty.mono)
            .color(tokens.muted_foreground)
            .wrap()
            .w_full()
            .min_w(0.0)
    } else {
        text(content.to_owned())
            .key(text_key)
            .font(kit.ty.mono)
            .color(kit.c.text_base)
            .wrap()
            .w_full()
            .min_w(0.0)
            .selectable(true)
    };
    col()
        .key(box_key)
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(heading)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        )
        .child(body)
}

/// Child renderer seam for completed chart artifacts (task 08.03).
fn render_chart_preview(
    state: &AppState,
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    crate::views::charts::render_chart_preview(state, prefix, artifact, kit, tokens)
}

/// Child renderer seam for completed static SVG artifacts (task 08.04).
///
/// Supported static SVG renders locally at a bounded size with no network
/// access. Malformed, active, externally referenced or otherwise uncertain SVG
/// falls back to the exact inert selectable source; the card copy action stays
/// available on every path.
fn render_svg_preview(
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let title = artifact.title().unwrap_or("Untitled SVG");
    match svg_preview_outcome(prefix, artifact.content()) {
        crate::export::SvgPreviewOutcome::Rendered(preview) => {
            let canvas = rune::color::hex("#ffffff").unwrap_or(kit.c.bg_base);
            col()
                .key(format!("{prefix}-preview"))
                .role("region")
                .label(format!("SVG preview: {title}"))
                .description(format!(
                    "Static SVG preview rendered locally at {}x{}",
                    preview.width, preview.height
                ))
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .padding(6.0)
                .radius(kit.radius.md)
                .fill(tokens.surface_sunken)
                .border(1.0, kit.c.border_base)
                .child(
                    el().key(svg_image_key(prefix))
                        .role("img")
                        .label(format!("SVG preview image: {title}"))
                        .description(
                            "Rendered locally from static SVG; no scripts or external resources",
                        )
                        .w_full()
                        .min_w(0.0)
                        .h(160.0)
                        .radius(kit.radius.sm)
                        .clip_rounded(kit.radius.sm)
                        .fill(canvas)
                        .border(1.0, kit.c.border_base)
                        .pixels_fit(preview.pixels(), rune::SurfaceFit::Fit),
                )
                .child(
                    text(format!(
                        "Static SVG preview · {}×{} px",
                        preview.width, preview.height
                    ))
                    .key(svg_status_key(prefix))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(tokens.muted_foreground)
                    .truncate(),
                )
        }
        crate::export::SvgPreviewOutcome::Rejected(reason) => col()
            .key(format!("{prefix}-preview"))
            .role("region")
            .label(format!("SVG preview: {title}"))
            .description("SVG preview unavailable; showing safe source")
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .padding(6.0)
            .radius(kit.radius.md)
            .fill(tokens.surface_sunken)
            .border(1.0, kit.c.border_base)
            .child(
                text(format!(
                    "SVG preview unavailable — showing safe source. {reason}"
                ))
                .key(svg_error_key(prefix))
                .role("status")
                .font(kit.ty.small_medium)
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
            )
            .child(
                text(artifact.content().to_owned())
                    .key(svg_source_key(prefix))
                    .font(kit.ty.mono)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full()
                    .min_w(0.0)
                    .padding(6.0)
                    .radius(kit.radius.sm)
                    .fill(kit.c.bg_base)
                    .border(1.0, kit.c.border_base)
                    .selectable(true),
            ),
    }
}

/// Child renderer seam for completed HTML artifacts (task 08.05).
///
/// The existing web client's sandboxed preview cannot reliably target a saved
/// artifact (it renders inline from loaded thread data with no per-artifact
/// route), so desktop offers no Open in Browser action and never launches raw
/// temporary files or embeds a web engine. Completed HTML is shown only as
/// inert syntax-highlighted selectable text with an explicit explanation;
/// exact copy and Export .html remain on the card toolbar.
fn render_html_preview(
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let title = artifact.title().unwrap_or("Untitled HTML");
    let highlights = Highlighter::builtin().highlight(Some("html"), artifact.content());
    let theme = SyntaxTheme::from_kit(kit);
    let spans = theme.spans(&highlights, 0);
    col()
        .key(format!("{prefix}-preview"))
        .role("region")
        .label(format!("HTML source preview: {title}"))
        .description(
            "Inert highlighted HTML source; Open in Browser is unavailable and markup is never rendered or executed",
        )
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("HTML source · inert highlighted text (not rendered or executed)".to_owned())
                .key(html_status_key(prefix))
                .role("status")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(HTML_HANDOFF_NOTE.to_owned())
                .key(html_handoff_note_key(prefix))
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(artifact.content().to_owned())
                .key(html_source_key(prefix))
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .spans(spans)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0)
                .padding(6.0)
                .radius(kit.radius.sm)
                .fill(kit.c.bg_base)
                .border(1.0, kit.c.border_base)
                .selectable(true),
        )
}

/// Dispatches completed artifact data by MIME kind to its child renderer seam.
///
/// Only [`CompletedArtifact`] values can reach this function, keeping partial,
/// empty, unknown and missing-MIME content out of child renderers entirely.
fn dispatch_preview(
    state: &AppState,
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    PREVIEW_INVOCATIONS.with(|log| {
        log.borrow_mut().insert(
            prefix.to_owned(),
            PreviewInvocation {
                artifact_id: artifact.id().to_owned(),
                kind: artifact.kind(),
            },
        );
    });
    match artifact.kind() {
        ArtifactPreviewKind::Chart => render_chart_preview(state, prefix, artifact, kit, tokens),
        ArtifactPreviewKind::Svg => render_svg_preview(prefix, artifact, kit, tokens),
        ArtifactPreviewKind::Html => render_html_preview(prefix, artifact, kit, tokens),
    }
}

fn export_action_button(
    prefix: &str,
    format: ExportFormat,
    title: Option<&str>,
    bytes: &[u8],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let prefix_owned = prefix.to_owned();
    let title_owned = title.map(str::to_owned);
    let bytes_owned = bytes.to_vec();
    let label = export_label(format);
    el().key(export_button_key(prefix, format))
        .role("button")
        .label(label.clone())
        .description(format!(
            "Open a save dialog and export this artifact as .{} without opening or executing it",
            format.extension()
        ))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_base)
        .on_press(move |_state: &mut AppState, tx: &mut Tx| {
            crate::export::show_export_dialog(
                tx,
                prefix_owned.clone(),
                format,
                title_owned.clone(),
                bytes_owned.clone(),
            );
        })
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(tokens.foreground)
                .truncate(),
        )
}

fn export_overwrite_button(
    key: String,
    label: &'static str,
    description: String,
    on_press: impl Fn(&mut AppState) -> bool + 'static,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .description(description)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_base)
        .on_press(move |state: &mut AppState| {
            on_press(state);
        })
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(tokens.foreground)
                .truncate(),
        )
}

/// Renders the current per-card export status, including explicit overwrite
/// confirmation controls when the chosen file already exists.
pub fn export_status_view(
    state: &AppState,
    prefix: &str,
    format: ExportFormat,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    let scope_key = export_scope_key(prefix, format);
    let status = state.export_statuses.get(&scope_key)?;
    let status_key = export_status_key(prefix, format);
    match status {
        ExportStatus::Writing { filename } => Some(
            text(format!("Exporting {filename}…"))
                .key(status_key)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .wrap()
                .w_full()
                .min_w(0.0),
        ),
        ExportStatus::Written { filename, bytes } => Some(
            text(format!("Exported {filename} ({bytes} bytes)"))
                .key(status_key)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.success.fg)
                .wrap()
                .w_full()
                .min_w(0.0),
        ),
        ExportStatus::Failed(message) => Some(
            text(message.clone())
                .key(status_key)
                .role("alert")
                .font(kit.ty.caption())
                .color(tokens.destructive)
                .wrap()
                .w_full()
                .min_w(0.0),
        ),
        ExportStatus::NeedsOverwrite { filename, .. } => {
            let confirm_scope = scope_key.clone();
            let cancel_scope = scope_key.clone();
            let overwrite_button = export_overwrite_button(
                export_overwrite_key(prefix, format),
                "Overwrite",
                format!("Overwrite the existing file {filename}"),
                move |state: &mut AppState| state.confirm_export_overwrite(&confirm_scope),
                kit,
                tokens,
            );
            let cancel_button = export_overwrite_button(
                export_cancel_overwrite_key(prefix, format),
                "Cancel",
                format!("Keep the existing file {filename} and cancel this overwrite"),
                move |state: &mut AppState| state.cancel_export_overwrite(&cancel_scope),
                kit,
                tokens,
            );
            Some(
                col()
                    .key(format!("{prefix}-export-confirm-{}", format.extension()))
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text(format!("{filename} already exists. Overwrite it?"))
                            .key(status_key)
                            .role("alert")
                            .font(kit.ty.caption())
                            .color(tokens.warning)
                            .wrap()
                            .w_full()
                            .min_w(0.0),
                    )
                    .child(
                        row()
                            .key(format!(
                                "{prefix}-export-confirm-controls-{}",
                                format.extension()
                            ))
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .flex_wrap()
                            .child(overwrite_button)
                            .child(cancel_button),
                    ),
            )
        }
    }
}

fn artifact_card(
    state: &AppState,
    thread_id: &str,
    turn_id: &str,
    model: &ArtifactCardModel,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let prefix = card_prefix(thread_id, turn_id, &model.id);
    let ui = card_ui(&prefix);
    let title = model
        .title
        .clone()
        .unwrap_or_else(|| "Untitled artifact".to_owned());
    let kind = model.mime_type.as_deref().and_then(preview_kind_for_mime);
    let mut metadata_parts = Vec::new();
    match (model.mime_type.as_deref(), kind) {
        (Some(mime), Some(kind)) => metadata_parts.push(format!("{} · {mime}", kind.label())),
        (Some(mime), None) => metadata_parts.push(format!("Unknown type · {mime}")),
        (None, _) => metadata_parts.push("Missing MIME type".to_owned()),
    }
    if model.artifact_id.is_none() {
        metadata_parts.push("Missing artifact ID".to_owned());
    }
    if model.title.is_none() {
        metadata_parts.push("Missing title".to_owned());
    }
    let metadata = metadata_parts.join(" · ");
    let status_word = model.completion.word();

    let title_row = row()
        .key(format!("{prefix}-header"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .flex_wrap()
        .child(
            text(title.clone())
                .key(title_key(thread_id, turn_id, &model.id))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(status_word)
                .key(status_key(thread_id, turn_id, &model.id))
                .role("status")
                .description(format!("Artifact status: {status_word}"))
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .truncate(),
        );

    let source_label = if ui.show_source { "Preview" } else { "Source" };
    let source_description = if ui.show_source {
        "Showing raw artifact source as inert text; activate to show preview"
    } else {
        "Showing artifact preview; activate to show raw source as inert text"
    };
    let source_toggle = toggle_button(
        source_toggle_key(thread_id, turn_id, &model.id),
        source_label,
        source_description.to_owned(),
        ui.show_source,
        prefix.clone(),
        true,
        kit,
    );
    let expand_label = if ui.expanded { "Collapse" } else { "Expand" };
    let expand_description = if ui.expanded {
        "Artifact details expanded; activate to collapse"
    } else {
        "Artifact details collapsed; activate to expand full source"
    };
    let expand_toggle = toggle_button(
        expand_key(thread_id, turn_id, &model.id),
        expand_label,
        expand_description.to_owned(),
        ui.expanded,
        prefix.clone(),
        false,
        kit,
    );

    let copy_key_value = copy_key(thread_id, turn_id, &model.id);
    let copy_state = state
        .artifact_copy_states
        .get(&copy_key_value)
        .cloned()
        .unwrap_or_default();
    let copy_state_key = copy_key_value.clone();
    let copy_button = CopyButton::new(model.content.clone())
        .show_label(true)
        .label("Copy source")
        .copied_label("Copied")
        .help("Copy the raw artifact source to the clipboard")
        .bind(&copy_state, move |state: &mut AppState| {
            state.artifact_copy_state(&copy_state_key)
        })
        .build(kit)
        .key(copy_key_value)
        .press_on_return();

    let primary_export_format = model.completed().map(|completed| match completed.kind() {
        ArtifactPreviewKind::Chart => ExportFormat::ChartJson,
        ArtifactPreviewKind::Svg => ExportFormat::Svg,
        ArtifactPreviewKind::Html => ExportFormat::HtmlSource,
    });
    let mut controls = row()
        .key(format!("{prefix}-controls"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(source_toggle)
        .child(expand_toggle)
        .child(copy_button);
    if let Some(format) = primary_export_format {
        controls = controls.child(export_action_button(
            &prefix,
            format,
            model.title.as_deref(),
            model.content.as_bytes(),
            kit,
            tokens,
        ));
    }

    let mut toolbar = col()
        .key(format!("{prefix}-toolbar"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(metadata.clone())
                .key(metadata_key(thread_id, turn_id, &model.id))
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(controls);
    if let Some(format) = primary_export_format
        && let Some(status) = export_status_view(state, &prefix, format, kit, tokens)
    {
        toolbar = toolbar.child(status);
    }

    let mut card = col()
        .key(card_key(thread_id, turn_id, &model.id))
        .role("region")
        .label(format!("Artifact: {title}"))
        .description(format!("{metadata} · {status_word}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(8.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(title_row)
        .child(toolbar);

    if ui.show_source {
        card = card.child(source_box(
            format!("{prefix}-source-box"),
            source_key(thread_id, turn_id, &model.id),
            "Source",
            &model.content,
            kit,
            tokens,
        ));
    } else if model.completion != ArtifactCompletion::Complete {
        let message = if model.completion == ArtifactCompletion::Streaming {
            format!(
                "Artifact streaming… {} characters received; preview waits for completion",
                model.content.chars().count()
            )
        } else {
            "Artifact incomplete — preview unavailable".to_owned()
        };
        card = card.child(compact_note(
            placeholder_key(thread_id, turn_id, &model.id),
            message,
            kit,
            tokens,
        ));
    } else if let Some(completed) = model.completed() {
        card = card.child(dispatch_preview(state, &prefix, &completed, kit, tokens));
    } else {
        let message = if model.content.is_empty() {
            "Artifact is empty — preview unavailable".to_owned()
        } else if model.mime_type.is_none() {
            "Preview unavailable: missing MIME type".to_owned()
        } else {
            "Preview unavailable for this unknown artifact type".to_owned()
        };
        card = card.child(compact_note(
            fallback_key(thread_id, turn_id, &model.id),
            message,
            kit,
            tokens,
        ));
    }

    if ui.expanded {
        card = card.child(source_box(
            format!("{prefix}-expanded-source-box"),
            expanded_source_key(thread_id, turn_id, &model.id),
            "Expanded source",
            &model.content,
            kit,
            tokens,
        ));
    }

    card
}

fn artifact_list(
    state: &AppState,
    thread_id: &str,
    turn_id: &str,
    models: &[ArtifactCardModel],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    if models.is_empty() {
        return None;
    }
    let mut list = col()
        .key(list_key(thread_id, turn_id))
        .role("list")
        .label("Artifacts")
        .w_full()
        .min_w(0.0)
        .gap(8.0);
    for model in models {
        list = list.child(artifact_card(state, thread_id, turn_id, model, kit, tokens));
    }
    Some(list)
}

/// Renders all artifacts reconstructed from a saved turn's artifact items.
pub fn saved_view(
    state: &AppState,
    turn: &TurnRecord,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    let models = saved_artifact_models(turn);
    artifact_list(state, &turn.thread_id, &turn.id, &models, kit, tokens)
}

/// Renders all artifacts accumulated by one live turn in first-seen artifact order.
pub fn live_view(state: &AppState, live: &LiveTurn, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    let models = live_artifact_models(live);
    artifact_list(state, &live.thread_id, &live.turn_id, &models, kit, tokens)
}
