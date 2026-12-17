//! Attachment upload/download transport helpers (task 07.01).
//!
//! Uploads are hand-built `multipart/form-data` bodies matching the web
//! client's `FormData` shape: a `file` part carrying the original bytes, its
//! filename and MIME type, plus an optional `threadId` part. The live Anvil
//! server (Bun/Hono `parseBody`) reads a raw UTF-8 `filename="..."` — verified
//! against Bun 1.4: it preserves non-ASCII names, ignores any `filename*=`
//! RFC 5987 parameter, and treats the part as a plain text field when only
//! `filename*` is present. Filename characters that could break the quoted
//! part header (controls including CR/LF, `"`, and `\`) are therefore replaced
//! with `_`; every other character, including non-ASCII, is sent as UTF-8.
//! Downloads mirror the server's `Content-Disposition: inline; filename="..."`
//! and also accept a `filename*` parameter from other servers.

use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::ClientError;

/// Server per-file attachment cap (`MAX_ATTACHMENT_BYTES` in the Anvil server).
pub const MAX_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;

/// A file staged for upload: original bytes plus its display filename and MIME type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentUpload {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl AttachmentUpload {
    /// Validate filename and MIME type before any request is sent. An empty
    /// MIME type defaults to `application/octet-stream` (the server then
    /// classifies by extension). MIME values containing controls, non-ASCII
    /// or quotes are rejected so they cannot inject part headers.
    pub fn new(
        filename: impl Into<String>,
        mime_type: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<Self, ClientError> {
        let filename = filename.into();
        if filename.trim().is_empty() {
            return Err(ClientError::InvalidRequest {
                parameter: "filename",
                reason: "must not be empty",
            });
        }
        let mime_type = mime_type.into();
        let mime_type = if mime_type.trim().is_empty() {
            "application/octet-stream".to_owned()
        } else {
            validate_mime_type(&mime_type)?;
            mime_type.trim().to_owned()
        };
        Ok(Self {
            filename,
            mime_type,
            bytes,
        })
    }
}

/// Bytes returned by a staged-attachment download, with the server's
/// `Content-Type` and `Content-Disposition` filename when present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentDownload {
    pub bytes: Vec<u8>,
    pub mime_type: Option<String>,
    pub filename: Option<String>,
}

/// Read at most [`MAX_ATTACHMENT_BYTES`] from `reader`. Reading stops one
/// byte past the cap so an oversized source is rejected with
/// [`io::ErrorKind::InvalidData`] without loading unbounded input.
pub fn read_attachment_bytes<R: Read>(reader: R) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_ATTACHMENT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "attachment exceeds 20 MiB limit",
        ));
    }
    Ok(bytes)
}

fn validate_mime_type(mime_type: &str) -> Result<(), ClientError> {
    let header_safe = mime_type
        .chars()
        .all(|ch| (ch == ' ' || ('!'..='~').contains(&ch)) && ch != '"');
    if !header_safe {
        return Err(ClientError::InvalidRequest {
            parameter: "mimeType",
            reason: "must be printable ASCII without quotes",
        });
    }
    Ok(())
}

/// Escape a filename for the quoted `filename="..."` part header: control
/// characters (including CR/LF), `"`, and `\` become `_`; all other
/// characters — notably non-ASCII — pass through as UTF-8.
pub(crate) fn escape_filename_for_header(filename: &str) -> String {
    filename
        .chars()
        .map(|ch| {
            if ch.is_control() || ch == '"' || ch == '\\' {
                '_'
            } else {
                ch
            }
        })
        .collect()
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

static BOUNDARY_COUNTER: AtomicU64 = AtomicU64::new(0);

fn choose_boundary(upload: &AttachmentUpload, thread_id: Option<&str>) -> String {
    let counter = BOUNDARY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut fingerprint = fnv1a(&upload.bytes);
    fingerprint ^= fnv1a(upload.filename.as_bytes()).rotate_left(17);
    fingerprint ^= fnv1a(upload.mime_type.as_bytes()).rotate_left(34);
    if let Some(thread_id) = thread_id {
        fingerprint ^= fnv1a(thread_id.as_bytes()).rotate_left(51);
    }
    let mut boundary = format!(
        "----anvil-{:x}-{:x}-{:x}",
        std::process::id(),
        counter,
        fingerprint
    );
    // The boundary must not occur inside the payload it frames.
    while contains_subslice(&upload.bytes, boundary.as_bytes())
        || thread_id.is_some_and(|id| id.contains(&boundary))
        || upload.filename.contains(&boundary)
    {
        boundary.push('x');
    }
    boundary
}

/// Build the multipart body and its boundary for one upload. The `file` part
/// comes first (mirroring the web client's `FormData` order), followed by the
/// optional trimmed `threadId` part.
pub(crate) fn build_multipart_upload(
    upload: &AttachmentUpload,
    thread_id: Option<&str>,
) -> (String, Vec<u8>) {
    let boundary = choose_boundary(upload, thread_id);
    let mut body =
        Vec::with_capacity(upload.bytes.len() + 512 + thread_id.map_or(0, |id| id.len() + 128));
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\n",
            escape_filename_for_header(&upload.filename)
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {}\r\n", upload.mime_type).as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(&upload.bytes);
    body.extend_from_slice(b"\r\n");
    if let Some(thread_id) = thread_id {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(b"Content-Disposition: form-data; name=\"threadId\"\r\n\r\n");
        body.extend_from_slice(thread_id.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (boundary, body)
}

/// Extract the filename from a `Content-Disposition` header value. A quoted
/// `filename="..."` (with `\"`/`\\` unescaping) wins; a lone RFC 5987
/// `filename*=UTF-8''...` parameter is percent-decoded as UTF-8.
///
/// Parameters are parsed at `;` boundaries (quoted values may themselves
/// contain `;` or parameter-like text), so a longer name such as
/// `xfilename=` never shadows the real `filename=`.
pub(crate) fn parse_content_disposition_filename(header_value: &str) -> Option<String> {
    let bytes = header_value.as_bytes();
    let mut index = 0_usize;
    let skip_whitespace = |index: &mut usize| {
        while *index < bytes.len() && matches!(bytes[*index], b' ' | b'\t') {
            *index += 1;
        }
    };
    // Copy the next UTF-8 scalar after `*index`, returning it and advancing.
    fn next_scalar(header_value: &str, index: &mut usize) -> Option<char> {
        let ch = header_value[*index..].chars().next()?;
        *index += ch.len_utf8();
        Some(ch)
    }
    // Parse a quoted string starting at the opening `"`.
    let read_quoted = |index: &mut usize| -> String {
        *index += 1; // opening quote (ASCII)
        let mut value = String::new();
        while *index < bytes.len() {
            match bytes[*index] {
                b'\\' => {
                    *index += 1;
                    // Decode the escaped scalar as UTF-8, not Latin-1.
                    if let Some(ch) = next_scalar(header_value, index) {
                        value.push(ch);
                    }
                }
                b'"' => {
                    *index += 1;
                    break;
                }
                _ => {
                    if let Some(ch) = next_scalar(header_value, index) {
                        value.push(ch);
                    } else {
                        break;
                    }
                }
            }
        }
        value
    };

    // Skip the disposition type (up to the first `;`), unless the value
    // starts directly with a parameter (`filename=...`).
    let first_segment_is_param = {
        let end = bytes
            .iter()
            .position(|byte| *byte == b';')
            .unwrap_or(bytes.len());
        header_value[..end].contains('=')
    };
    if !first_segment_is_param {
        while index < bytes.len() && bytes[index] != b';' {
            index += 1;
        }
    }

    let mut filename: Option<String> = None;
    let mut filename_star: Option<String> = None;
    let mut first_parameter = true;
    while index < bytes.len() {
        // Consume the `;` separator, then the parameter name.
        if !(first_parameter && first_segment_is_param) {
            index += 1;
        }
        first_parameter = false;
        skip_whitespace(&mut index);
        if index >= bytes.len() {
            break;
        }
        let name_start = index;
        while index < bytes.len() && !matches!(bytes[index], b'=' | b';') {
            if next_scalar(header_value, &mut index).is_none() {
                break;
            }
        }
        let name = header_value[name_start..index].trim().to_ascii_lowercase();
        if index >= bytes.len() || bytes[index] != b'=' {
            // Valueless parameter; the `;` (if any) is consumed at the top.
            continue;
        }
        index += 1; // `=`
        skip_whitespace(&mut index);
        let value = if index < bytes.len() && bytes[index] == b'"' {
            read_quoted(&mut index)
        } else {
            let start = index;
            while index < bytes.len() && bytes[index] != b';' {
                index += 1;
            }
            header_value[start..index].trim().to_owned()
        };
        match name.as_str() {
            "filename" if filename.is_none() => filename = Some(value),
            "filename*" if filename_star.is_none() => filename_star = Some(value),
            _ => {}
        }
        // Skip any trailing junk up to the next parameter boundary. After a
        // quoted value the next meaningful byte is normally that `;`.
        skip_whitespace(&mut index);
        while index < bytes.len() && bytes[index] != b';' {
            if next_scalar(header_value, &mut index).is_none() {
                break;
            }
        }
    }

    if filename.is_some() {
        return filename;
    }
    let rest = filename_star?;
    let encoded = rest
        .split_once('\'')
        .and_then(|(_, tail)| tail.split_once('\'').map(|(_, value)| value))?;
    percent_decode_utf8(encoded)
}

fn percent_decode_utf8(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn escapes_only_header_breaking_filename_characters() {
        assert_eq!(
            escape_filename_for_header("café \"x\" \\ \r\n\t.bin"),
            "café _x_ _ ___.bin"
        );
        assert_eq!(
            escape_filename_for_header("日本語 résumé.bin"),
            "日本語 résumé.bin"
        );
    }

    #[test]
    fn multipart_body_frames_file_then_thread_without_boundary_collision() {
        let upload = AttachmentUpload::new(
            "a.bin",
            "application/octet-stream",
            b"payload ----anvil- payload".to_vec(),
        )
        .unwrap();
        let (boundary, body) = build_multipart_upload(&upload, Some("thr_1"));
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"file\"; filename=\"a.bin\""));
        assert!(text.contains("name=\"threadId\"\r\n\r\nthr_1"));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
        assert!(contains_subslice(&body, b"payload ----anvil- payload"));
    }

    #[test]
    fn parses_quoted_and_rfc5987_disposition_filenames() {
        assert_eq!(
            parse_content_disposition_filename("inline; filename=\"café.bin\""),
            Some("café.bin".to_owned())
        );
        assert_eq!(
            parse_content_disposition_filename("inline; filename*=UTF-8''caf%C3%A9.bin"),
            Some("café.bin".to_owned())
        );
        assert_eq!(parse_content_disposition_filename("inline"), None);
    }

    #[test]
    fn disposition_parameter_boundaries_skip_longer_names_and_quoted_text() {
        // A longer parameter name containing `filename=` must not shadow
        // the real `filename` parameter that follows it.
        assert_eq!(
            parse_content_disposition_filename(
                "inline; xfilename=\"wrong.bin\"; filename=\"right.bin\""
            ),
            Some("right.bin".to_owned())
        );
        assert_eq!(
            parse_content_disposition_filename("inline; xfilename=wrong.bin; filename=right.bin"),
            Some("right.bin".to_owned())
        );
        // The same shadowing must not hide a later RFC 5987 fallback.
        assert_eq!(
            parse_content_disposition_filename(
                "inline; xfilename=\"wrong.bin\"; filename*=UTF-8''caf%C3%A9.bin"
            ),
            Some("café.bin".to_owned())
        );
        // Parameter-like text inside a quoted value is not a boundary.
        assert_eq!(
            parse_content_disposition_filename(
                r#"inline; note="filename=\"evil.bin\""; filename="right.bin""#
            ),
            Some("right.bin".to_owned())
        );
        // A quoted `filename` still wins over an earlier `filename*`.
        assert_eq!(
            parse_content_disposition_filename(
                "inline; filename*=UTF-8''wrong.bin; filename=\"right.bin\""
            ),
            Some("right.bin".to_owned())
        );
    }

    #[test]
    fn disposition_quoted_escapes_decode_utf8_scalars() {
        // Backslash before a non-ASCII scalar decodes that scalar as UTF-8
        // (two bytes for `é`), not as a single Latin-1 byte.
        assert_eq!(
            parse_content_disposition_filename(r#"inline; filename="caf\é.bin""#),
            Some("café.bin".to_owned())
        );
        assert_eq!(
            parse_content_disposition_filename(r#"inline; filename="a\"b\\c.bin""#),
            Some("a\"b\\c.bin".to_owned())
        );
        // Unescaped non-ASCII inside quotes is preserved as-is.
        assert_eq!(
            parse_content_disposition_filename("inline; filename=\"日本語.bin\""),
            Some("日本語.bin".to_owned())
        );
    }

    #[test]
    fn bounded_reader_keeps_small_inputs_intact() {
        let read = read_attachment_bytes(Cursor::new(vec![7u8; 1024])).unwrap();
        assert_eq!(read, vec![7u8; 1024]);
    }

    #[test]
    fn rejects_blank_filename_and_header_unsafe_mime() {
        assert!(matches!(
            AttachmentUpload::new("  ", "text/plain", Vec::new()),
            Err(ClientError::InvalidRequest {
                parameter: "filename",
                ..
            })
        ));
        assert!(matches!(
            AttachmentUpload::new("x.bin", "text/plain\r\nX-Evil: 1", Vec::new()),
            Err(ClientError::InvalidRequest {
                parameter: "mimeType",
                ..
            })
        ));
    }
}
