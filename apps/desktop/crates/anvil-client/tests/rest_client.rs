mod support;

use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;

use anvil_client::{Client, ClientError, HttpError};
use serde_json::{Value, json};
use support::{CannedResponse, TestServer};

fn fixture_json(relative: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative);
    let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{relative}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn health_body() -> &'static str {
    r#"{"ok":true,"version":"0.1.0"}"#
}

fn catalog_body() -> Value {
    json!({
        "defaultModelId": "opencode-go/deepseek-v4.1-flash",
        "models": [{
            "id": "opencode-go/deepseek-v4.1-flash",
            "provider": "opencode-go",
            "tier": "fast",
            "contextWindow": 128000,
            "effectiveContextBudget": 96000,
            "capabilities": {
                "nativeReasoning": true,
                "strictJsonSchema": false,
                "parallelToolCalls": true,
                "vision": false
            },
            "calibration": {
                "verbosityBias": "balanced",
                "needsExplicitOutlineOnDeep": true,
                "needsCriticOnDeep": true,
                "recommendedTemperature": 0.2,
                "maxToolSchemaDepth": 3
            }
        }],
        "skills": [{"name": "deep-research", "description": "Research with citations."}],
        "quota": null
    })
}

fn expect_http(error: ClientError) -> HttpError {
    match error {
        ClientError::Http(http) => http,
        ClientError::Transport(transport) => {
            panic!("expected HTTP error, got transport: {:?}", transport.source)
        }
        other => panic!("expected HTTP error, got {other:?}"),
    }
}

#[test]
fn health_and_catalog_parse_envelopes_and_null_quota() {
    let server = TestServer::start(vec![
        CannedResponse::json(200, health_body()),
        CannedResponse::json(200, catalog_body().to_string()),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let health = client.health().unwrap();
    assert!(health.ok);
    assert_eq!(health.version, "0.1.0");

    let catalog = client.catalog().unwrap();
    assert_eq!(catalog.default_model_id, "opencode-go/deepseek-v4.1-flash");
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.skills.len(), 1);
    assert!(catalog.quota.is_none());

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/health");
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/api/models?includeQuota=false");
    for request in requests {
        assert!(request.header("origin").is_none());
        assert_eq!(request.body.len(), 0);
    }
}

#[test]
fn projects_threads_and_snapshot_unwrap_server_envelopes() {
    let project = fixture_json("projects/success/project.json");
    let snapshot = fixture_json("snapshots/success/multi-branch-thread.json");
    let thread = snapshot["thread"].clone();
    let minimal_snapshot = fixture_json("snapshots/success/null-route-default-arrays.json");
    let server = TestServer::start(vec![
        CannedResponse::json(200, json!({"projects": [project]}).to_string()),
        CannedResponse::json(200, json!({"threads": [thread]}).to_string()),
        CannedResponse::json(200, snapshot.to_string()),
        CannedResponse::json(200, minimal_snapshot.to_string()),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let projects = client.list_projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "proj_anvil");
    assert_eq!(projects[0].name, "Anvil");

    let threads = client.list_threads().unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].id, "thr_branch");
    assert_eq!(
        threads[0].active_leaf_turn_id.as_deref(),
        Some("trn_leaf_b")
    );

    let fetched = client.get_thread_snapshot("thr_branch").unwrap();
    assert_eq!(fetched.thread.id, "thr_branch");
    assert_eq!(fetched.turns.len(), 4);
    assert_eq!(
        fetched.active_path_turn_ids,
        vec!["trn_root", "trn_branch_b", "trn_leaf_b"]
    );

    let minimal = client.get_thread_snapshot("thr_minimal").unwrap();
    assert_eq!(minimal.turns[0].route, None);
    assert!(minimal.turns[0].memory_citations.is_empty());
    assert!(minimal.turns[0].attachments.is_empty());

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].target, "/api/projects");
    assert_eq!(requests[1].target, "/api/threads");
    assert_eq!(requests[2].target, "/api/threads/thr_branch");
    assert_eq!(requests[3].target, "/api/threads/thr_minimal");
}

#[test]
fn snapshot_path_escapes_every_unreserved_hostile_segment() {
    let snapshot = fixture_json("snapshots/success/multi-branch-thread.json");
    let server = TestServer::start(vec![CannedResponse::json(200, snapshot.to_string())]);
    let client = Client::new(&server.base_url()).unwrap();

    let escaped_id = "thr/a b?c#d é%";
    client.get_thread_snapshot(escaped_id).unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].target,
        "/api/threads/thr%2Fa%20b%3Fc%23d%20%C3%A9%25"
    );
}

#[test]
fn missing_thread_is_a_typed_404_http_error() {
    let server = TestServer::start(vec![CannedResponse::json(
        404,
        r#"{"error":"NotFound","message":"Thread not found"}"#,
    )]);
    let client = Client::new(&server.base_url()).unwrap();

    let error = client.get_thread_snapshot("thr_missing").unwrap_err();
    let http = expect_http(error);
    assert_eq!(http.status, 404);
    assert_eq!(http.error.as_deref(), Some("NotFound"));
    assert_eq!(http.message.as_deref(), Some("Thread not found"));
    assert!(!http.body_truncated);
    assert_eq!(http.path, "/api/threads/thr_missing");
    assert_eq!(server.request_count(), 1);
}

#[test]
fn non_json_failure_is_http_with_bounded_body_preview() {
    let huge = "gateway failure ".repeat(600);
    let server = TestServer::start(vec![
        CannedResponse::text(503, "plain failure"),
        CannedResponse::text(502, huge),
    ]);
    let client = Client::new(&server.base_url()).unwrap();

    let small = expect_http(client.health().unwrap_err());
    assert_eq!(small.status, 503);
    assert_eq!(small.error, None);
    assert_eq!(small.message, None);
    assert_eq!(small.body, "plain failure");
    assert!(!small.body_truncated);

    let large = expect_http(client.catalog().unwrap_err());
    assert_eq!(large.status, 502);
    assert_eq!(large.error, None);
    assert_eq!(large.message, None);
    assert!(large.body_truncated);
    assert_eq!(
        large.body.len() as u64,
        anvil_client::http::MAX_ERROR_BODY_BYTES
    );
    assert!(large.body.starts_with("gateway failure "));
    assert_eq!(server.request_count(), 2);
}

#[test]
fn diagnostics_do_not_echo_untrusted_response_fields() {
    let server = TestServer::start(vec![
        CannedResponse::json(409, r#"{"error":"Conflict","message":"private-value"}"#),
        CannedResponse::json(200, r#"{"ok":"private-value","version":"1"}"#),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let http = expect_http(client.health().unwrap_err());
    assert_eq!(http.message.as_deref(), Some("private-value"));
    assert!(!format!("{http} {http:?}").contains("private-value"));
    let schema = client.health().unwrap_err();
    assert!(!format!("{schema} {schema:?}").contains("private-value"));
}

#[test]
fn connection_refusal_is_a_transport_error_without_endpoint_in_diagnostics() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = Client::new(&format!("http://{addr}")).unwrap();

    let error = client.health().unwrap_err();
    match &error {
        ClientError::Transport(transport) => {
            assert_eq!(transport.method, "GET");
            assert_eq!(transport.path, "/api/health");
            assert!(
                matches!(transport.kind(), "connection refused" | "I/O error"),
                "unexpected transport kind: {}",
                transport.kind()
            );
        }
        other => panic!("expected transport error, got {other:?}"),
    }
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains(&addr.to_string()));
}

#[test]
fn endpoint_validation_rejects_remote_tls_credentials_and_non_origin_urls() {
    for good in [
        "http://127.0.0.1:3001",
        "http://127.0.0.1:3001/",
        "http://localhost:3001",
        "http://[::1]:3001",
    ] {
        Client::new(good).unwrap_or_else(|error| panic!("{good}: {error}"));
    }

    for bad in [
        "",
        "https://127.0.0.1:3001",
        "http://10.0.0.8:3001",
        "http://192.168.1.5:3001",
        "http://example.com:3001",
        "http://user:secret@127.0.0.1:3001",
        "http://localhost:bad",
        "http://127.0.0.1:65536",
        "http://[::1]:",
        "http://localhost:0",
        "http://127.0.0.1:3001/api",
        "http://127.0.0.1:3001/?x=1",
        "http://127.0.0.1:3001/#fragment",
    ] {
        let error = Client::new(bad).unwrap_err();
        assert!(
            matches!(error, ClientError::InvalidEndpoint(_)),
            "{bad}: expected invalid endpoint, got {error:?}"
        );
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("secret"));
        assert!(!rendered.contains("user"));
        assert!(!rendered.contains("example.com"));
    }
}

#[test]
fn empty_thread_id_is_rejected_before_any_request() {
    let server = TestServer::start(Vec::new());
    let client = Client::new(&server.base_url()).unwrap();
    let error = client.get_thread_snapshot("").unwrap_err();
    assert!(matches!(
        error,
        ClientError::InvalidRequest {
            parameter: "threadId",
            ..
        }
    ));
    assert_eq!(server.request_count(), 0);
}

#[test]
fn client_is_cloneable_send_sync_and_serves_concurrent_requests() {
    fn assert_traits<T: Clone + Send + Sync + 'static>() {}
    assert_traits::<Client>();

    let server = TestServer::start(vec![
        CannedResponse::json(200, health_body()),
        CannedResponse::json(200, health_body()),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let client = client.clone();
            thread::spawn(move || client.health())
        })
        .collect();
    for handle in handles {
        let health = handle.join().expect("client thread").expect("health");
        assert!(health.ok);
    }
    assert_eq!(server.request_count(), 2);
}
