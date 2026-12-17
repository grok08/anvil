mod support;

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use anvil_client::protocol::api::AttachmentKind;
use anvil_client::{
    AttachmentUpload, Client, ClientError, HttpError, MAX_ATTACHMENT_BYTES, read_attachment_bytes,
};
use serde_json::{Value, json};
use support::{CannedResponse, TestServer};

fn binary_fixture() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/uploads/binary.bin");
    fs::read(&path).unwrap_or_else(|error| panic!("binary fixture: {error}"))
}

fn attachment_body(
    id: &str,
    filename: &str,
    mime_type: &str,
    size_bytes: u64,
    kind: &str,
    thread_id: Option<&str>,
) -> String {
    json!({
        "attachment": {
            "id": id,
            "threadId": thread_id,
            "turnId": null,
            "filename": filename,
            "mimeType": mime_type,
            "sizeBytes": size_bytes,
            "kind": kind,
            "createdAt": "2026-12-17T00:00:00.000Z"
        }
    })
    .to_string()
}

fn expect_http(error: ClientError) -> HttpError {
    match error {
        ClientError::Http(http) => http,
        other => panic!("expected HTTP error, got {other:?}"),
    }
}

fn boundary_of(request: &support::RecordedRequest) -> String {
    let content_type = request
        .header("content-type")
        .expect("multipart content type");
    content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("boundary parameter")
        .to_owned()
}

/// Slice of `body` between the first header terminator and the CRLF that
/// precedes the next boundary line for this request's actual boundary (the
/// binary fixture itself contains `\r\n--` byte sequences).
fn first_part_payload(request: &support::RecordedRequest) -> Vec<u8> {
    let body = &request.body;
    let boundary = boundary_of(request);
    let marker = format!("\r\n--{boundary}").into_bytes();
    let head_end = body
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("part header terminator")
        + 4;
    let tail_start = body[head_end..]
        .windows(marker.len())
        .position(|window| window == marker.as_slice())
        .map(|offset| head_end + offset)
        .expect("closing boundary");
    body[head_end..tail_start].to_vec()
}

#[test]
fn binary_fixture_uploads_with_thread_and_downloads_byte_for_byte() {
    let fixture = binary_fixture();
    let server = TestServer::start(vec![
        CannedResponse::json(
            201,
            attachment_body(
                "att_binary01",
                "binary.bin",
                "application/octet-stream",
                fixture.len() as u64,
                "binary",
                Some("thr_1"),
            ),
        ),
        CannedResponse::bytes(200, "application/octet-stream", fixture.clone())
            .header("Content-Disposition", "inline; filename=\"binary.bin\"")
            .header("X-Content-Type-Options", "nosniff"),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let upload =
        AttachmentUpload::new("binary.bin", "application/octet-stream", fixture.clone()).unwrap();

    let record = client.upload_attachment(&upload, Some("thr_1")).unwrap();
    assert_eq!(record.id, "att_binary01");
    assert_eq!(record.thread_id.as_deref(), Some("thr_1"));
    assert_eq!(record.turn_id, None);
    assert_eq!(record.filename, "binary.bin");
    assert_eq!(record.mime_type, "application/octet-stream");
    assert_eq!(record.size_bytes, fixture.len() as u64);
    assert_eq!(record.kind, AttachmentKind::Binary);

    let downloaded = client.download_attachment("att_binary01").unwrap();
    assert_eq!(downloaded.bytes, fixture);
    assert_eq!(
        downloaded.mime_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(downloaded.filename.as_deref(), Some("binary.bin"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);

    let boundary = boundary_of(&requests[0]);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/attachments");
    assert_eq!(requests[0].header("accept"), Some("application/json"));
    let body = &requests[0].body;
    assert!(body.starts_with(format!("--{boundary}\r\n").as_bytes()));
    let head = requests[0].body_text();
    assert!(
        head.contains("name=\"file\"; filename=\"binary.bin\""),
        "file part header missing in recorded body"
    );
    assert!(head.contains("Content-Type: application/octet-stream"));
    assert!(head.contains("name=\"threadId\"\r\n\r\nthr_1\r\n"));
    assert_eq!(first_part_payload(&requests[0]), fixture);
    assert!(body.ends_with(format!("--{boundary}--\r\n").as_bytes()));

    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/api/attachments/att_binary01");
    assert_eq!(requests[1].header("accept"), Some("*/*"));
}

#[test]
fn non_ascii_filename_is_sent_as_raw_utf8_and_thread_part_omitted() {
    let server = TestServer::start(vec![
        CannedResponse::json(
            201,
            attachment_body(
                "att_unicode1",
                "café-日本語 résumé.bin",
                "application/octet-stream",
                3,
                "binary",
                None,
            ),
        ),
        CannedResponse::bytes(200, "application/octet-stream", vec![0, 255, 65]).header(
            "Content-Disposition",
            "inline; filename=\"café-日本語 résumé.bin\"",
        ),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let upload = AttachmentUpload::new(
        "café-日本語 résumé.bin",
        "application/octet-stream",
        vec![0, 255, 65],
    )
    .unwrap();

    let record = client.upload_attachment(&upload, None).unwrap();
    assert_eq!(record.filename, "café-日本語 résumé.bin");
    assert_eq!(record.thread_id, None);

    // The live server echoes the raw UTF-8 filename in Content-Disposition;
    // download metadata must preserve it instead of dropping the header.
    let downloaded = client.download_attachment("att_unicode1").unwrap();
    assert_eq!(downloaded.bytes, [0, 255, 65]);
    assert_eq!(
        downloaded.mime_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(
        downloaded.filename.as_deref(),
        Some("café-日本語 résumé.bin")
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let body = requests[0].body_text();
    assert!(body.contains("filename=\"café-日本語 résumé.bin\""));
    assert!(!body.contains("filename*="));
    assert!(!body.contains("name=\"threadId\""));
    assert_eq!(first_part_payload(&requests[0]), [0, 255, 65]);
    assert_eq!(requests[1].target, "/api/attachments/att_unicode1");
}

#[test]
fn unsafe_filename_characters_cannot_inject_part_headers() {
    let server = TestServer::start(vec![CannedResponse::json(
        201,
        attachment_body(
            "att_unsafe01",
            "bad___X-Injected: yes__.bin",
            "application/octet-stream",
            1,
            "binary",
            None,
        ),
    )]);
    let client = Client::new(&server.base_url()).unwrap();
    let upload = AttachmentUpload::new(
        "bad\"\r\nX-Injected: yes\\\n.bin",
        "application/octet-stream",
        vec![42],
    )
    .unwrap();

    client.upload_attachment(&upload, None).unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request.header("x-injected").is_none());
    assert_eq!(
        request
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .count(),
        1
    );
    let body = request.body_text();
    assert!(!body.contains("\r\nX-Injected:"));
    assert_eq!(body.matches("Content-Disposition: form-data").count(), 1);
    assert!(body.contains("filename=\"bad___X-Injected: yes__.bin\""));
    assert_eq!(first_part_payload(request), [42]);
}

#[test]
fn invalid_inputs_are_rejected_before_any_request() {
    let server = TestServer::start(Vec::new());
    let client = Client::new(&server.base_url()).unwrap();

    let blank = AttachmentUpload::new("   ", "text/plain", Vec::new()).unwrap_err();
    assert!(matches!(
        blank,
        ClientError::InvalidRequest {
            parameter: "filename",
            ..
        }
    ));
    let bad_mime =
        AttachmentUpload::new("x.bin", "text/plain\r\nX-Evil: 1", Vec::new()).unwrap_err();
    assert!(matches!(
        bad_mime,
        ClientError::InvalidRequest {
            parameter: "mimeType",
            ..
        }
    ));

    let upload = AttachmentUpload::new("x.bin", "text/plain", vec![1]).unwrap();
    let blank_thread = client.upload_attachment(&upload, Some("  ")).unwrap_err();
    assert!(matches!(
        blank_thread,
        ClientError::InvalidRequest {
            parameter: "threadId",
            ..
        }
    ));
    let blank_download = client.download_attachment("").unwrap_err();
    assert!(matches!(
        blank_download,
        ClientError::InvalidRequest {
            parameter: "attachmentId",
            ..
        }
    ));
    let blank_delete = client.delete_attachment("").unwrap_err();
    assert!(matches!(
        blank_delete,
        ClientError::InvalidRequest {
            parameter: "attachmentId",
            ..
        }
    ));
    assert_eq!(server.request_count(), 0);
}

#[test]
fn exactly_20mib_uploads_and_bounded_reader_enforces_the_cap() {
    let exact = vec![0xabu8; MAX_ATTACHMENT_BYTES as usize];
    let read_back = read_attachment_bytes(Cursor::new(exact.clone())).unwrap();
    assert_eq!(read_back.len() as u64, MAX_ATTACHMENT_BYTES);

    let over = vec![0xabu8; MAX_ATTACHMENT_BYTES as usize + 1];
    let rejected = read_attachment_bytes(Cursor::new(over)).unwrap_err();
    assert_eq!(rejected.kind(), std::io::ErrorKind::InvalidData);

    let server = TestServer::start(vec![CannedResponse::json(
        201,
        attachment_body(
            "att_exact001",
            "exact.bin",
            "application/octet-stream",
            MAX_ATTACHMENT_BYTES,
            "binary",
            None,
        ),
    )]);
    let client = Client::new(&server.base_url()).unwrap();
    let upload = AttachmentUpload::new("exact.bin", "application/octet-stream", exact).unwrap();
    let record = client.upload_attachment(&upload, None).unwrap();
    assert_eq!(record.size_bytes, MAX_ATTACHMENT_BYTES);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let payload = first_part_payload(&requests[0]);
    assert_eq!(payload.len() as u64, MAX_ATTACHMENT_BYTES);
    assert!(payload.iter().all(|byte| *byte == 0xab));
}

#[test]
fn oversize_upload_surfaces_server_413() {
    let server = TestServer::start(vec![CannedResponse::json(
        413,
        r#"{"error":"PayloadTooLarge","message":"Attachment exceeds 20 MB limit"}"#,
    )]);
    let client = Client::new(&server.base_url()).unwrap();
    let upload = AttachmentUpload::new(
        "huge.bin",
        "application/octet-stream",
        vec![0u8; MAX_ATTACHMENT_BYTES as usize + 1],
    )
    .unwrap();

    let http = expect_http(client.upload_attachment(&upload, None).unwrap_err());
    assert_eq!(http.status, 413);
    assert_eq!(http.error.as_deref(), Some("PayloadTooLarge"));
    assert_eq!(
        http.message.as_deref(),
        Some("Attachment exceeds 20 MB limit")
    );
    assert_eq!(http.method, "POST");
    assert_eq!(http.path, "/api/attachments");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn missing_attachment_is_typed_404_for_download_and_delete() {
    let server = TestServer::start(vec![
        CannedResponse::json(
            404,
            r#"{"error":"NotFound","message":"Attachment not found"}"#,
        ),
        CannedResponse::json(
            404,
            r#"{"error":"NotFound","message":"Attachment not found"}"#,
        ),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let get_http = expect_http(client.download_attachment("att_missing").unwrap_err());
    assert_eq!(get_http.status, 404);
    assert_eq!(get_http.error.as_deref(), Some("NotFound"));
    assert_eq!(get_http.path, "/api/attachments/att_missing");

    let delete_http = expect_http(client.delete_attachment("att_missing").unwrap_err());
    assert_eq!(delete_http.status, 404);
    assert_eq!(delete_http.message.as_deref(), Some("Attachment not found"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[1].method, "DELETE");
}

#[test]
fn linked_delete_is_typed_409_and_unlinked_delete_succeeds() {
    let server = TestServer::start(vec![
        CannedResponse::json(
            409,
            r#"{"error":"Conflict","message":"Attachment is already linked to a turn"}"#,
        ),
        CannedResponse::json(200, r#"{"deleted":true}"#),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let http = expect_http(client.delete_attachment("att_linked01").unwrap_err());
    assert_eq!(http.status, 409);
    assert_eq!(http.error.as_deref(), Some("Conflict"));
    assert_eq!(
        http.message.as_deref(),
        Some("Attachment is already linked to a turn")
    );

    client.delete_attachment("att_unlinked").unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/api/attachments/att_linked01");
    assert_eq!(requests[1].target, "/api/attachments/att_unlinked");
    assert!(requests.iter().all(|request| request.method == "DELETE"));
}

#[test]
fn download_path_escapes_attachment_id_and_reads_rfc5987_filename() {
    let server = TestServer::start(vec![
        CannedResponse::bytes(200, "text/plain; charset=utf-8", b"hi".to_vec()).header(
            "Content-Disposition",
            "inline; filename*=UTF-8''caf%C3%A9.txt",
        ),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let downloaded = client.download_attachment("att/a b?").unwrap();
    assert_eq!(downloaded.bytes, b"hi");
    assert_eq!(downloaded.filename.as_deref(), Some("café.txt"));
    assert_eq!(
        downloaded.mime_type.as_deref(),
        Some("text/plain; charset=utf-8")
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/api/attachments/att%2Fa%20b%3F");
}

#[test]
fn oversize_download_is_response_too_large_at_the_cap() {
    let server = TestServer::start(vec![CannedResponse::bytes(
        200,
        "application/octet-stream",
        vec![0u8; MAX_ATTACHMENT_BYTES as usize + 1],
    )]);
    let client = Client::new(&server.base_url()).unwrap();

    let error = client.download_attachment("att_huge0001").unwrap_err();
    match error {
        ClientError::ResponseTooLarge {
            method,
            path,
            limit,
        } => {
            assert_eq!(method, "GET");
            assert_eq!(path, "/api/attachments/att_huge0001");
            assert_eq!(limit, MAX_ATTACHMENT_BYTES);
        }
        other => panic!("expected ResponseTooLarge, got {other:?}"),
    }
    assert_eq!(server.request_count(), 1);
}

/// Guard against accidental drift between the scripted record JSON above and
/// the shared protocol shape: every field the client parses is present.
#[test]
fn scripted_attachment_records_match_the_wire_shape() {
    let value: Value = serde_json::from_str(&attachment_body(
        "att_shape001",
        "shape.bin",
        "application/octet-stream",
        9,
        "binary",
        Some("thr_1"),
    ))
    .unwrap();
    for field in [
        "id",
        "threadId",
        "turnId",
        "filename",
        "mimeType",
        "sizeBytes",
        "kind",
        "createdAt",
    ] {
        assert!(value["attachment"].get(field).is_some(), "{field}");
    }
}
