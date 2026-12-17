//! Shared Markdown renderer for saved and live assistant answers.
//!
//! Both paths build one `rune_kit::Markdown` document with structural streaming enabled only
//! while the item is still arriving, visual streaming motion disabled so the Anvil scheduler is
//! the single pacing layer, stable block keys, selectable raw source and a per-code-block copy
//! button that writes through Rune's clipboard request path without mutating stored text.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

use anvil_client::linkify_valid_citations;
use anvil_client::protocol::events::SourceRecord;
use rune::{El, col, row, text};
use rune_kit::{CopyButton, CopyButtonState, InputEdit, InputTransform, Kit, Markdown};

use crate::app::AppState;
use crate::worker::DEFAULT_SERVER_URL;

/// Deterministic saved Markdown answer used by the `markdown` scene.
pub const MARKDOWN_SCENE_SAVED_ANSWER: &str = r#"# Markdown answer

Validated citation [1](anvil-cite:1) and external reference [Anvil Docs](https://anvil.example.com/docs) share this paragraph.

| Layer | Role | Status |
| --- | --- | --- |
| Rune | Native GPU UI | Streaming |
| Anvil Client | HTTP and SSE | Isolated |
| OpenMono | Code faces | Verified |

```rust
pub fn markdown_ready(streaming: bool) -> bool {
    streaming || !streaming
}
```

```mermaid
flowchart LR
  Desktop[Anvil Desktop] --> Client[anvil-client]
  Client --> Server[Anvil Server]
```

Inline equation $E = mc^2$ stays readable while the worker runs.

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

Invalid equation $\badmacro{x}$ keeps its readable source.
"#;

/// Deterministic still-streaming Markdown answer used by the `markdown` scene.
pub const MARKDOWN_SCENE_LIVE_ANSWER: &str = r#"Partial link: [Anvil Docs](https://anvil.example.com/do

| Row | Value |
| --- | --- |
| Alpha | 1 |
| Beta | 2 |

```rust
fn streaming_fence() -> usize {
    let count = 42;"#;

thread_local! {
    static SERVER_SCOPE: RefCell<String> = RefCell::new(DEFAULT_SERVER_URL.to_owned());
    static COPY_SNAPSHOT: RefCell<HashMap<String, CopyButtonState>> = RefCell::new(HashMap::new());
}

/// Snapshots the server identity and copy-button states for the current view pass. Answer views
/// receive only their turn/live data through the existing timeline boundary, so this keeps the
/// shared renderer's key scope and confirmation state on the UI thread without a second store.
pub fn prepare_view(state: &AppState) {
    let server = state.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL);
    SERVER_SCOPE.with(|scope| *scope.borrow_mut() = server.to_owned());
    COPY_SNAPSHOT.with(|snapshot| *snapshot.borrow_mut() = state.markdown_copy_states.clone());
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

/// Stable Markdown document key scoped by server, thread, turn and item.
pub fn scoped_item_key(server: &str, thread_id: &str, turn_id: &str, item_id: &str) -> String {
    format!(
        "markdown-{}-{}-{}-{}",
        sanitize_key(server),
        sanitize_key(thread_id),
        sanitize_key(turn_id),
        sanitize_key(item_id)
    )
}

/// Stable Markdown document key using the active view's server scope.
pub fn item_key_for(thread_id: &str, turn_id: &str, item_id: &str) -> String {
    let server = SERVER_SCOPE.with(|scope| scope.borrow().clone());
    scoped_item_key(&server, thread_id, turn_id, item_id)
}

/// Stable key for one code frame wrapper.
pub fn code_frame_key(item_key: &str, index: usize) -> String {
    format!("{item_key}-code-{index}")
}

/// Stable key for one code frame's copy button.
pub fn code_copy_key(item_key: &str, index: usize) -> String {
    format!("{item_key}-code-{index}-copy")
}

/// Allows only citation destinations and strictly validated HTTP(S) link destinations in answers.
pub fn allows_answer_link(url: &str) -> bool {
    url.starts_with("anvil-cite:") || crate::views::sources::is_valid_external_url(url)
}

/// Converts the pure `linkify_valid_citations` rewrite into raw-byte insertion edits so Rune's
/// pre-parse transform renders `[n](anvil-cite:n)` links while `copy_source` still copies the
/// original answer text verbatim.
fn citation_edits(slice: &str, sources: &[SourceRecord]) -> Vec<InputEdit> {
    let linked = linkify_valid_citations(slice, sources);
    if matches!(&linked, Cow::Borrowed(_)) {
        return Vec::new();
    }
    let raw = slice.as_bytes();
    let out = linked.as_bytes();
    let mut edits = Vec::new();
    let mut raw_index = 0usize;
    let mut out_index = 0usize;
    while raw_index < raw.len() {
        if out_index < out.len() && raw[raw_index] == out[out_index] {
            raw_index += 1;
            out_index += 1;
            continue;
        }
        if out_index >= out.len() || out[out_index] != b'(' {
            return Vec::new();
        }
        let start = out_index;
        let Some(close_offset) = out[out_index..].iter().position(|&byte| byte == b')') else {
            return Vec::new();
        };
        let end = out_index + close_offset + 1;
        if !out[start..end].starts_with(b"(anvil-cite:") {
            return Vec::new();
        }
        let Ok(replacement) = std::str::from_utf8(&out[start..end]) else {
            return Vec::new();
        };
        edits.push(InputEdit::insert(raw_index, replacement.to_owned()));
        out_index = end;
    }
    if out_index < out.len() {
        let Ok(replacement) = std::str::from_utf8(&out[out_index..]) else {
            return Vec::new();
        };
        edits.push(InputEdit::insert(slice.len(), replacement.to_owned()));
    }
    edits
}

fn answer_transform(sources: &[SourceRecord]) -> InputTransform {
    let captured_sources = sources.to_vec();
    let ids: Vec<u32> = sources.iter().map(|source| source.id).collect();
    InputTransform::new(move |slice| {
        let mut edits = citation_edits(slice, &captured_sources);
        // Rune's Markdown parser trims trailing horizontal whitespace from paragraphs. Keep a
        // streaming or interrupted partial answer's trailing space in the rendered text with a
        // parse-only zero-width non-joiner suffix; `copy_source(true)` still copies the raw
        // source passed to `Markdown::new` without this suffix.
        if slice.ends_with([' ', '\t']) {
            edits.push(InputEdit::insert(slice.len(), "\u{200c}".to_owned()));
        }
        edits
    })
    .key(ids)
}

/// Finds stable `(source_byte_offset, key)` pairs for top-level Markdown blocks. Appending text
/// leaves earlier block offsets unchanged so their keys and memoized subtrees stay stable;
/// unmatched guesses are ignored by Rune, and missing guesses fall back to stable block ordinals.
fn block_keys_for(item_key: &str, source: &str) -> Vec<(usize, String)> {
    let mut keys = Vec::new();
    let mut offset = 0usize;
    let mut in_fence: Option<(u8, usize)> = None;
    let mut at_block_start = true;
    for line in source.split_inclusive('\n') {
        let line_len = line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim_start_matches(' ');
        let indent = body.len() - trimmed.len();
        let blank = body.trim().is_empty();

        if let Some((fence_ch, fence_len)) = in_fence {
            if indent <= 3 {
                let bytes = trimmed.as_bytes();
                if bytes.len() >= fence_len
                    && bytes[..fence_len].iter().all(|&b| b == fence_ch)
                    && bytes[fence_len..].iter().all(|&b| b == b' ' || b == b'\t')
                {
                    in_fence = None;
                    at_block_start = true;
                }
            }
            offset += line_len;
            continue;
        }

        if indent <= 3 {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 3 && (bytes[0] == b'`' || bytes[0] == b'~') {
                let fence_ch = bytes[0];
                let fence_len = bytes.iter().take_while(|&&b| b == fence_ch).count();
                if fence_len >= 3 {
                    if !blank {
                        keys.push((offset, format!("{item_key}-b{offset}")));
                    }
                    in_fence = Some((fence_ch, fence_len));
                    at_block_start = false;
                    offset += line_len;
                    continue;
                }
            }
        }

        let starts_block = !blank
            && (at_block_start
                || trimmed.starts_with('#')
                || trimmed.starts_with('>')
                || trimmed.starts_with("- ")
                || trimmed.starts_with("* ")
                || trimmed.starts_with("+ "));
        if starts_block {
            keys.push((offset, format!("{item_key}-b{offset}")));
        }
        at_block_start = blank || trimmed.starts_with('#');
        offset += line_len;
    }
    keys
}

fn starts_ordered_list(line: &str) -> bool {
    let mut chars = line.chars().peekable();
    let digits = chars.by_ref().take_while(char::is_ascii_digit).count();
    digits > 0
        && matches!(chars.next(), Some('.' | ')'))
        && chars.peek().is_some_and(|c| c.is_whitespace())
}

/// Whether underscores look like CommonMark emphasis delimiters (`_x_`, `__x__`) rather than
/// intraword snake_case identifiers such as `active_path_turn_ids`, which CommonMark never turns
/// into emphasis and which must stay on the plain-text path without bidi isolates.
fn has_emphasis_underscore(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut index = 0usize;
    let mut boundary_runs = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'_' {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'_' {
            index += 1;
        }
        let before = start.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(index).copied();
        let intraword = before.is_some_and(|b| b.is_ascii_alphanumeric())
            && after.is_some_and(|b| b.is_ascii_alphanumeric());
        if !intraword {
            boundary_runs += 1;
            if boundary_runs >= 2 {
                return true;
            }
        }
    }
    false
}

/// Whether an answer contains Markdown constructs that need the rich renderer. Plain prose stays
/// on a plain selectable text node so Rune's inline bidi isolates cannot alter the raw answer
/// text; every Markdown construct (including a partial streaming link) uses the shared renderer.
fn has_markdown_syntax(source: &str) -> bool {
    if source.is_empty() {
        return false;
    }
    if source.contains("```")
        || source.contains("~~~")
        || source.contains('`')
        || source.contains('[')
        || source.contains("](")
        || source.contains('$')
        || source.contains("\\(")
        || source.contains("\\[")
        || source.contains("**")
        || source.contains("__")
        || source.contains("~~")
        || source.contains('*')
        || has_emphasis_underscore(source)
        || source.contains("http://")
        || source.contains("https://")
        || source.contains("<http")
    {
        return true;
    }
    source.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with('#')
            || trimmed.starts_with('>')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("+ ")
            || trimmed.starts_with('|')
            || starts_ordered_list(trimmed)
            || trimmed == "---"
            || trimmed == "***"
    })
}

/// Renders one assistant answer through the shared saved/live path. Markdown answers use the
/// incremental `rune_kit::Markdown` document; plain prose keeps its exact raw text in a selectable
/// text node inside the same scoped item wrapper.
#[allow(clippy::too_many_arguments)]
pub fn render_answer(
    source: &str,
    sources: &[SourceRecord],
    kit: &Kit,
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    streaming: bool,
) -> El {
    let item_key = item_key_for(thread_id, turn_id, item_id);
    if !has_markdown_syntax(source) {
        return text(source.to_owned())
            .key(item_key)
            .role("text")
            .font(kit.ty.ui)
            .color(kit.c.text_base)
            .wrap()
            .w_full()
            .selectable(true);
    }
    let blocks = block_keys_for(&item_key, source);
    let copy_snapshot = COPY_SNAPSHOT.with(|snapshot| snapshot.borrow().clone());
    let code_copy_prefix = format!("{item_key}-code-");
    let mut copy_signature: Vec<(String, bool)> = copy_snapshot
        .iter()
        .filter(|(key, _)| key.starts_with(&code_copy_prefix))
        .map(|(key, state)| (key.clone(), state.is_copied()))
        .collect();
    copy_signature.sort();

    let frame_key = item_key.clone();
    let frame_key_prefix = item_key.clone();
    let frame_snapshot = copy_snapshot;
    let frame_kit = kit.clone();
    let link_thread = thread_id.to_owned();
    let link_turn = turn_id.to_owned();
    let link_item = item_key.clone();
    let link_key = (
        kit.dark,
        link_thread.clone(),
        link_turn.clone(),
        link_item.clone(),
        sources.iter().map(|source| source.id).collect::<Vec<_>>(),
    );
    Markdown::new(source.to_owned())
        .key(item_key.clone())
        .streaming(streaming)
        .streaming_motion(false)
        .selectable(true)
        .copy_source(true)
        .wrap_anywhere(true)
        .block_keys(blocks)
        .input_transform(answer_transform(sources))
        .link_targets(allows_answer_link)
        .on_link_key(link_key)
        .on_link(move |state: &mut AppState, url: &str| {
            state.clicked_link = Some(url.to_owned());
            crate::views::sources::handle_answer_link(
                state,
                &link_thread,
                &link_turn,
                &link_item,
                url,
            );
        })
        .code_frame(move |card, frame| {
            let block_key = code_frame_key(&frame_key_prefix, frame.index);
            let copy_key = code_copy_key(&frame_key_prefix, frame.index);
            let existing = frame_snapshot.get(&copy_key).cloned().unwrap_or_default();
            let language = frame.language.unwrap_or("text");
            let label = if frame.open {
                format!("{language} · streaming")
            } else {
                language.to_owned()
            };
            let lens_key = copy_key.clone();
            let copy_button = CopyButton::new(frame.source.to_owned())
                .show_label(true)
                .label("Copy code")
                .copied_label("Copied")
                .bind(&existing, move |state: &mut AppState| {
                    state.markdown_copy_state(&lens_key)
                })
                .build(&frame_kit)
                .key(copy_key);
            let header = row()
                .key(format!("{block_key}-header"))
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(
                    text(label)
                        .key(format!("{block_key}-lang"))
                        .font(frame_kit.ty.mono)
                        .color(frame_kit.c.text_muted)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(copy_button);
            col()
                .key(block_key)
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(header)
                .child(card)
        })
        .code_frame_key((kit.dark, frame_key, copy_signature))
        .build(kit)
}
