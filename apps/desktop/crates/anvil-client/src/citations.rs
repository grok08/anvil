//! Validation-gated citation rewriting for desktop Markdown answers.
//!
//! Rune's Markdown link callback receives a link's exact destination; Markdown titles are
//! invisible to it (see `docs/desktop/RUNE_REFERENCE.md`). Validated prose markers therefore
//! become `[n](anvil-cite:n)` local links instead of external URLs. Rewriting is pure: the
//! caller keeps the original answer string untouched for copy and replay, and recomputes the
//! rendered Markdown from the accumulated raw text so markers split across chunks complete
//! naturally once their closing `]` arrives.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::protocol::events::SourceRecord;

/// Destination scheme used by desktop citation links and the source drawer.
pub const CITATION_DESTINATION_PREFIX: &str = "anvil-cite:";

/// Parses a canonical positive numeric source ID.
///
/// Canonical IDs are nonempty ASCII decimal digits with no leading zero, sign,
/// whitespace or trailing characters, and must fit the protocol's `u32` source ID.
/// For example `1` and `42` are canonical; `0`, `01`, `+1`, `-1`, ` 1`, `1 ` and
/// `4294967296` are not. The web parser is intentionally more lenient (it accepts
/// leading zeros and caps markers at three digits); desktop links require the exact
/// canonical representation.
pub fn parse_canonical_source_id(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok()
}

/// Parses an exact citation destination of the form `anvil-cite:<canonical-id>`.
///
/// Returns `None` for other schemes, missing IDs, non-canonical IDs and trailing text.
pub fn parse_citation_destination(destination: &str) -> Option<u32> {
    let id = destination.strip_prefix(CITATION_DESTINATION_PREFIX)?;
    parse_canonical_source_id(id)
}

/// Last matching record wins, matching the map built during rewriting and the web `Map`.
fn source_for_id(sources: &[SourceRecord], id: u32) -> Option<&SourceRecord> {
    sources.iter().rev().find(|source| source.id == id)
}

/// Rechecks a link destination against the current turn's source map at click time.
///
/// Returns only a source present in `sources`; forged, unknown, non-canonical, stale or
/// non-citation destinations return `None`. Callers pass the active turn's current sources
/// rather than a map captured when the answer was rendered, so switching turns or replacing
/// sources cannot reuse an old target.
pub fn resolve_citation_destination<'a>(
    destination: &str,
    sources: &'a [SourceRecord],
) -> Option<&'a SourceRecord> {
    let id = parse_citation_destination(destination)?;
    source_for_id(sources, id)
}

fn is_identifier_or_call_char(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| {
        matches!(
            ch,
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '$' | ')'
        )
    })
}

/// Whether `index` is preceded by an odd run of backslashes (CommonMark escape).
fn is_escaped(bytes: &[u8], index: usize) -> bool {
    let mut backslashes = 0usize;
    let mut cursor = index;
    while cursor > 0 && bytes[cursor - 1] == b'\\' {
        backslashes += 1;
        cursor -= 1;
    }
    backslashes % 2 == 1
}

fn run_length(bytes: &[u8], start: usize, byte: u8) -> usize {
    bytes[start..].iter().take_while(|&&b| b == byte).count()
}

fn rest_of_line_is_whitespace(bytes: &[u8], mut index: usize) -> bool {
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => return true,
            b' ' | b'\t' | b'\r' => index += 1,
            _ => return false,
        }
    }
    true
}

fn copy_char(markdown: &str, index: &mut usize, out: &mut String) {
    let ch = markdown[*index..]
        .chars()
        .next()
        .expect("index is always on a character boundary");
    out.push(ch);
    *index += ch.len_utf8();
}

/// Finds the end (exclusive) of a complete Markdown inline link or image starting at `start`
/// (which must be `[`): `[label](destination "optional title")`.
///
/// Returns `None` unless the label's matching `]` is immediately followed by `(` and the
/// destination/title parentheses close. Used to keep every part of an existing link — label,
/// destination and title — byte-for-byte unchanged.
fn inline_link_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut index = start + 1;
    let mut label_depth = 1usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'`' => {
                let run = run_length(bytes, index, b'`');
                let mut search = index + run;
                let mut close = None;
                while search < bytes.len() {
                    if bytes[search] == b'`' {
                        let other = run_length(bytes, search, b'`');
                        if other == run {
                            close = Some(search + other);
                            break;
                        }
                        search += other;
                    } else {
                        search += 1;
                    }
                }
                index = close.unwrap_or(index + run);
            }
            b'[' => {
                label_depth += 1;
                index += 1;
            }
            b']' => {
                label_depth -= 1;
                if label_depth == 0 {
                    if bytes.get(index + 1) != Some(&b'(') {
                        return None;
                    }
                    index += 2;
                    break;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    if label_depth != 0 {
        return None;
    }

    let open_paren = index - 1;
    let mut paren_depth = 1usize;
    let mut in_angle = false;
    let mut quote: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if let Some(delimiter) = quote {
            if byte == delimiter {
                quote = None;
            }
            index += 1;
            continue;
        }
        if in_angle {
            if byte == b'>' {
                in_angle = false;
            }
            index += 1;
            continue;
        }
        let title_quote = matches!(byte, b'"' | b'\'')
            && paren_depth == 1
            && (index == open_paren + 1 || bytes[index - 1].is_ascii_whitespace());
        if title_quote {
            quote = Some(byte);
            index += 1;
            continue;
        }
        match byte {
            b'<' => {
                in_angle = true;
                index += 1;
            }
            b'(' => {
                paren_depth += 1;
                index += 1;
            }
            b')' => {
                paren_depth -= 1;
                index += 1;
                if paren_depth == 0 {
                    return Some(index);
                }
            }
            _ => index += 1,
        }
    }
    None
}

/// Rewrites complete validated inline `[n]` markers into `[n](anvil-cite:n)` desktop links.
///
/// Only canonical positive numeric IDs present in `sources` are rewritten. Markers inside
/// fenced code blocks or inline code spans, after identifier/call/index characters, existing
/// Markdown links/images (including their label, destination and title) and invalid or unknown
/// markers stay literal. Adjacent markers such as `[1][2]` both rewrite independently, and
/// duplicate URLs are mapped only by ID.
/// The returned [`Cow`] borrows `markdown` when nothing changed, and the caller's raw answer
/// string is never mutated.
///
/// This pure function operates on the accumulated raw answer text. A trailing partial marker
/// (for example `[`, `[1` or `[1]` split across chunks) stays literal; recomputing on the next
/// accumulated chunk turns it into a link once the complete marker and source are present.
pub fn linkify_valid_citations<'a>(markdown: &'a str, sources: &[SourceRecord]) -> Cow<'a, str> {
    if markdown.is_empty() || sources.is_empty() {
        return Cow::Borrowed(markdown);
    }

    let by_id: BTreeMap<u32, &SourceRecord> =
        sources.iter().map(|source| (source.id, source)).collect();
    let bytes = markdown.as_bytes();
    let mut out = String::with_capacity(markdown.len());
    let mut rewritten = false;
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut leading_spaces = 0usize;
    let mut fence: Option<(u8, usize)> = None;
    let mut inline_ticks = 0usize;

    while i < bytes.len() {
        let byte = bytes[i];

        if byte == b'\n' {
            out.push('\n');
            i += 1;
            at_line_start = true;
            leading_spaces = 0;
            continue;
        }

        if at_line_start {
            if byte == b' ' && leading_spaces < 3 {
                out.push(' ');
                i += 1;
                leading_spaces += 1;
                continue;
            }
            if byte == b'\r' && (i + 1 >= bytes.len() || bytes[i + 1] == b'\n') {
                out.push('\r');
                i += 1;
                continue;
            }
            if matches!(byte, b'`' | b'~') {
                let run = run_length(bytes, i, byte);
                if run >= 3 {
                    match fence {
                        None => {
                            fence = Some((byte, run));
                            inline_ticks = 0;
                            out.push_str(&markdown[i..i + run]);
                            i += run;
                            at_line_start = false;
                            continue;
                        }
                        Some((fence_char, fence_len))
                            if fence_char == byte
                                && run >= fence_len
                                && rest_of_line_is_whitespace(bytes, i + run) =>
                        {
                            fence = None;
                            out.push_str(&markdown[i..i + run]);
                            i += run;
                            at_line_start = false;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            at_line_start = false;
        }

        if fence.is_some() {
            copy_char(markdown, &mut i, &mut out);
            continue;
        }

        if byte == b'`' {
            let run = run_length(bytes, i, byte);
            if inline_ticks == 0 {
                inline_ticks = run;
            } else if inline_ticks == run {
                inline_ticks = 0;
            }
            out.push_str(&markdown[i..i + run]);
            i += run;
            continue;
        }

        if inline_ticks == 0
            && byte == b'['
            && let Some(end) = inline_link_end(bytes, i)
        {
            out.push_str(&markdown[i..end]);
            i = end;
            at_line_start = false;
            leading_spaces = 0;
            continue;
        }

        if inline_ticks == 0 && byte == b'[' && !is_escaped(bytes, i) && {
            let previous = markdown[..i].chars().next_back();
            !is_identifier_or_call_char(previous)
        } {
            let mut digits_end = i + 1;
            while digits_end < bytes.len() && bytes[digits_end].is_ascii_digit() {
                digits_end += 1;
            }
            if digits_end > i + 1
                && digits_end < bytes.len()
                && bytes[digits_end] == b']'
                && (digits_end + 1 >= bytes.len() || bytes[digits_end + 1] != b'(')
            {
                let digits = &markdown[i + 1..digits_end];
                if let Some(id) = parse_canonical_source_id(digits)
                    && by_id.contains_key(&id)
                {
                    out.push('[');
                    out.push_str(digits);
                    out.push_str("](");
                    out.push_str(CITATION_DESTINATION_PREFIX);
                    out.push_str(digits);
                    out.push(')');
                    i = digits_end + 1;
                    rewritten = true;
                    continue;
                }
            }
            out.push('[');
            i += 1;
            continue;
        }

        copy_char(markdown, &mut i, &mut out);
    }

    if rewritten {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(markdown)
    }
}
