//! Local attachment staging for picker/drop input (task 07.02).
//!
//! Both the native file picker and the composer drop target hand paths to
//! [`crate::app::AppState::accept_attachment_files`], which allocates a local
//! ID and binds the entry to the current draft scope before any asynchronous
//! read. Reads and uploads run on workers (see `worker::Command::UploadAttachment`);
//! this module owns the pure path/MIME/size helpers and the bounded read.

use std::fs::File;
use std::path::{Path, PathBuf};

use anvil_client::protocol::api::AttachmentRecord;
use anvil_client::{AttachmentUpload, MAX_ATTACHMENT_BYTES, read_attachment_bytes};

/// Per-file progress shown for a staged attachment (mirrors the web
/// `PendingAttachment` statuses).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttachmentStageStatus {
    #[default]
    Uploading,
    Ready,
    Error,
}

impl AttachmentStageStatus {
    /// Short human-readable state suffix rendered next to the filename.
    pub fn progress_label(self) -> &'static str {
        match self {
            Self::Uploading => "Uploading…",
            Self::Ready => "Ready",
            Self::Error => "Error",
        }
    }
}

/// One file accepted from the picker or drop target, bound to a draft scope
/// (`AppState::draft_key`) at acceptance time. Late worker replies update this
/// entry in its original scope even after the user switches conversations.
#[derive(Clone, Debug, PartialEq)]
pub struct StagedAttachment {
    pub local_id: String,
    pub draft_key: String,
    pub thread_id: Option<String>,
    pub path: PathBuf,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub status: AttachmentStageStatus,
    pub record: Option<AttachmentRecord>,
    pub error: Option<String>,
    /// True while an API removal (`DELETE /api/attachments/:id`) for the
    /// server record is in flight. The chip stays visible until that reply.
    pub removing: bool,
    /// Latest removal failure (linked-file 409, transport error, or a local
    /// refusal to delete an already-linked record). Shown on the chip; the
    /// record is never silently dropped after a failed cleanup.
    pub delete_error: Option<String>,
}

impl StagedAttachment {
    /// True when the server record is already committed to a turn. Such a
    /// record must never be deleted through the staging UI.
    pub fn is_linked(&self) -> bool {
        self.record
            .as_ref()
            .is_some_and(|record| record.turn_id.is_some())
    }

    /// Text shown under the filename: removing, the removal failure,
    /// uploading, the server-recorded size, or the failure message.
    pub fn status_label(&self) -> String {
        if self.removing {
            return "Removing…".to_owned();
        }
        if let Some(delete_error) = &self.delete_error {
            return delete_error.clone();
        }
        match self.status {
            AttachmentStageStatus::Uploading => "Uploading…".to_owned(),
            AttachmentStageStatus::Ready => {
                let size = self
                    .record
                    .as_ref()
                    .map_or(self.size_bytes, |r| r.size_bytes);
                format_bytes(size)
            }
            AttachmentStageStatus::Error => self
                .error
                .clone()
                .unwrap_or_else(|| "Upload failed".to_owned()),
        }
    }
}

/// Maximum attachment IDs one start/steer request may carry (protocol cap).
pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 10;

/// Immutable ready-attachment snapshot taken at submission time (task 07.04).
/// Only these records are sent with the prompt/steer, and only their chips are
/// removed when the server accepts the submission; files staged or uploaded
/// afterwards keep their own chips untouched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AttachmentSubmissionSnapshot {
    pub local_ids: Vec<String>,
    pub records: Vec<AttachmentRecord>,
}

impl AttachmentSubmissionSnapshot {
    /// Server IDs to send, in chip order (at most ten).
    pub fn ids(&self) -> Vec<String> {
        self.records
            .iter()
            .map(|record| record.id.clone())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// Snapshots the sendable ready attachments from `entries` for one submission.
///
/// A chip is sendable when it is `Ready`, carries a server record, is not
/// being removed, and its record is not already linked to a turn. Thread
/// ownership is respected through the record's `threadId`: an unassigned
/// record may go to any thread, a record bound to a thread only to that
/// thread, and an already-linked or other-thread record is never reused.
/// Duplicate server IDs keep only their first chip, and the snapshot never
/// exceeds [`MAX_ATTACHMENTS_PER_MESSAGE`] IDs; extra ready chips simply
/// stay staged for a later message.
pub fn snapshot_ready_attachments(
    entries: &[StagedAttachment],
    target_thread_id: Option<&str>,
) -> AttachmentSubmissionSnapshot {
    let mut snapshot = AttachmentSubmissionSnapshot::default();
    for entry in entries {
        if snapshot.records.len() >= MAX_ATTACHMENTS_PER_MESSAGE {
            break;
        }
        if entry.status != AttachmentStageStatus::Ready || entry.removing {
            continue;
        }
        let Some(record) = entry.record.as_ref() else {
            continue;
        };
        if record.turn_id.is_some() {
            continue;
        }
        let owned = match (record.thread_id.as_deref(), target_thread_id) {
            (None, _) => true,
            (Some(owner), Some(target)) => owner == target,
            (Some(_), None) => false,
        };
        if !owned || record.id.trim().is_empty() {
            continue;
        }
        if snapshot.records.iter().any(|sent| sent.id == record.id) {
            continue;
        }
        snapshot.local_ids.push(entry.local_id.clone());
        snapshot.records.push(record.clone());
    }
    snapshot
}

/// Routes one in-flight upload reply to its staged entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadTarget {
    pub local_id: String,
    pub draft_key: String,
}

/// Routes one in-flight attachment-removal reply. `local_id`/`draft_key` are
/// `None` for cleanup issued after a delayed upload success landed on a chip
/// the user had already removed locally: the reply only retires the cleanup
/// bookkeeping and must never resurrect the chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentDeleteTarget {
    pub local_id: Option<String>,
    pub draft_key: Option<String>,
    pub attachment_id: String,
}

/// Display filename for a picked/dropped path; falls back to the full lossy
/// path when there is no file-name component.
pub fn filename_for_path(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// Best-effort MIME type from the file extension. Unknown extensions use
/// `application/octet-stream`, so the server classifies by its own rules.
pub fn mime_type_for_path(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Format a byte count the way the web attachment bar does.
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Synchronous pre-send gate for one accepted path. Returns the metadata size
/// or a user-facing rejection: directories, unavailable paths and files over
/// the server's 20 MiB cap never reach a worker or a request.
pub fn validate_attachment_path(path: &Path) -> Result<u64, String> {
    let filename = filename_for_path(path);
    if filename.trim().is_empty() {
        return Err("File has no name".to_owned());
    }
    let metadata = std::fs::metadata(path).map_err(|_| format!("{filename} is unavailable"))?;
    if metadata.is_dir() {
        return Err(format!("{filename} is a folder"));
    }
    if !metadata.is_file() {
        return Err(format!("{filename} is not a file"));
    }
    let size = metadata.len();
    if size > MAX_ATTACHMENT_BYTES {
        return Err(format!("{filename} exceeds the 20 MiB limit"));
    }
    Ok(size)
}

/// Worker-side bounded read: open the file and read at most the server cap
/// via `read_attachment_bytes`, so a file that grew after staging is still
/// rejected before any upload request is sent.
pub fn read_attachment_upload(path: &Path) -> Result<AttachmentUpload, String> {
    let filename = filename_for_path(path);
    let file = File::open(path).map_err(|_| format!("{filename} could not be read"))?;
    let bytes = read_attachment_bytes(file).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            format!("{filename} exceeds the 20 MiB limit")
        } else {
            format!("{filename} could not be read")
        }
    })?;
    AttachmentUpload::new(filename, mime_type_for_path(path), bytes)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_types_cover_common_attachment_extensions() {
        assert_eq!(mime_type_for_path(Path::new("a.PNG")), "image/png");
        assert_eq!(mime_type_for_path(Path::new("a.jpeg")), "image/jpeg");
        assert_eq!(mime_type_for_path(Path::new("a.csv")), "text/csv");
        assert_eq!(mime_type_for_path(Path::new("a.pdf")), "application/pdf");
        assert_eq!(
            mime_type_for_path(Path::new("a.bin")),
            "application/octet-stream"
        );
        assert_eq!(
            mime_type_for_path(Path::new("noext")),
            "application/octet-stream"
        );
    }

    #[test]
    fn byte_formatting_matches_web_attachment_bar() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn snapshot_keeps_only_ready_unlinked_owned_records_capped_at_ten() {
        use anvil_client::protocol::api::{AttachmentKind, AttachmentRecord};

        let record = |id: &str, thread_id: Option<&str>, turn_id: Option<&str>| AttachmentRecord {
            id: id.to_owned(),
            thread_id: thread_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            filename: format!("{id}.txt"),
            mime_type: "text/plain".to_owned(),
            size_bytes: 1,
            kind: AttachmentKind::Text,
            created_at: "2026-12-17T10:00:00.000Z".to_owned(),
        };
        let entry = |local_id: &str,
                     status: AttachmentStageStatus,
                     record: Option<AttachmentRecord>|
         -> StagedAttachment {
            StagedAttachment {
                local_id: local_id.to_owned(),
                draft_key: "scope".to_owned(),
                thread_id: None,
                path: PathBuf::from(format!("{local_id}.txt")),
                filename: format!("{local_id}.txt"),
                mime_type: "text/plain".to_owned(),
                size_bytes: 1,
                status,
                record,
                error: None,
                removing: false,
                delete_error: None,
            }
        };
        let mut entries = vec![
            entry(
                "ok-unassigned",
                AttachmentStageStatus::Ready,
                Some(record("att-1", None, None)),
            ),
            entry(
                "ok-owned",
                AttachmentStageStatus::Ready,
                Some(record("att-2", Some("thread-a"), None)),
            ),
            entry(
                "other-thread",
                AttachmentStageStatus::Ready,
                Some(record("att-3", Some("thread-b"), None)),
            ),
            entry(
                "linked",
                AttachmentStageStatus::Ready,
                Some(record("att-4", Some("thread-a"), Some("turn-1"))),
            ),
            entry("uploading", AttachmentStageStatus::Uploading, None),
            entry(
                "failed",
                AttachmentStageStatus::Error,
                Some(record("att-5", None, None)),
            ),
            entry(
                "duplicate-id",
                AttachmentStageStatus::Ready,
                Some(record("att-1", None, None)),
            ),
        ];
        entries[5].status = AttachmentStageStatus::Error;
        for index in 0..10 {
            entries.push(entry(
                &format!("extra-{index}"),
                AttachmentStageStatus::Ready,
                Some(record(&format!("att-extra-{index}"), None, None)),
            ));
        }
        let snapshot = snapshot_ready_attachments(&entries, Some("thread-a"));
        assert_eq!(snapshot.ids().len(), MAX_ATTACHMENTS_PER_MESSAGE);
        assert_eq!(snapshot.local_ids[0], "ok-unassigned");
        assert_eq!(snapshot.local_ids[1], "ok-owned");
        assert!(!snapshot.ids().contains(&"att-3".to_owned()));
        assert!(!snapshot.ids().contains(&"att-4".to_owned()));
        let new_chat = snapshot_ready_attachments(&entries, None);
        assert!(
            !new_chat.ids().contains(&"att-2".to_owned()),
            "a record bound to thread-a must not be sent into a brand-new thread"
        );
    }

    #[test]
    fn oversized_reader_input_is_rejected_without_upload() {
        use std::io::Cursor;

        let oversized = vec![7u8; (MAX_ATTACHMENT_BYTES + 1) as usize];
        let error = read_attachment_bytes(Cursor::new(oversized))
            .expect_err("one byte past the cap must fail");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }
}
