//! Reusable loopback HTTP test server for client integration tests.
//!
//! Each accepted connection serves one request from a scripted response queue,
//! records the raw request, replies with deterministic bytes and closes. The
//! server binds an ephemeral loopback port and is safe to use from concurrent
//! client threads.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct CannedResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl CannedResponse {
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self::new(status, "application/json", body.into().into_bytes())
    }

    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self::new(
            status,
            "text/plain; charset=utf-8",
            body.into().into_bytes(),
        )
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        let mut response = Self::text(status, "");
        response.headers.push(("Location".into(), location.into()));
        response
    }

    fn new(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        let mut headers = Vec::new();
        if !content_type.is_empty() {
            headers.push(("Content-Type".into(), content_type.into()));
        }
        Self {
            status,
            headers,
            body,
        }
    }
}

/// A scripted chunked HTTP response whose handler can coordinate with the test.
pub struct StreamingResponse {
    status: u16,
    content_type: String,
    handler: Box<dyn FnOnce(ChunkedWriter) + Send>,
}

impl StreamingResponse {
    pub fn new<F>(status: u16, content_type: impl Into<String>, handler: F) -> Self
    where
        F: FnOnce(ChunkedWriter) + Send + 'static,
    {
        Self {
            status,
            content_type: content_type.into(),
            handler: Box::new(handler),
        }
    }
}

/// Writes HTTP/1.1 chunks on one accepted loopback connection.
///
/// Write headers are sent and flushed before the streaming handler runs. Each
/// [`Self::write_chunk`] flushes immediately. Calling [`Self::finish`] writes
/// the terminating zero-length chunk; dropping without finishing closes the
/// connection mid-body to exercise truncated streams and cut-short previews.
pub struct ChunkedWriter {
    stream: TcpStream,
}

impl ChunkedWriter {
    pub fn write_chunk(&mut self, data: &[u8]) -> io::Result<()> {
        let header = format!("{:X}\r\n", data.len());
        self.stream.write_all(header.as_bytes())?;
        self.stream.write_all(data)?;
        self.stream.write_all(b"\r\n")?;
        self.stream.flush()
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.stream.write_all(b"0\r\n\r\n")?;
        self.stream.flush()
    }
}

/// One scripted response: either a complete canned response, a chunked stream, a custom
/// handler (for example accepting a write and hanging up before sending a response), or
/// dropping the connection without writing anything.
pub enum TestResponse {
    Canned(CannedResponse),
    Streaming(StreamingResponse),
    Handler(Box<dyn FnOnce(RecordedRequest, TcpStream) + Send>),
    HangUp,
}

impl TestResponse {
    pub fn streaming<F>(status: u16, content_type: &str, handler: F) -> Self
    where
        F: FnOnce(ChunkedWriter) + Send + 'static,
    {
        Self::Streaming(StreamingResponse::new(status, content_type, handler))
    }

    pub fn handler<F>(handler: F) -> Self
    where
        F: FnOnce(RecordedRequest, TcpStream) + Send + 'static,
    {
        Self::Handler(Box::new(handler))
    }

    pub fn hang_up() -> Self {
        Self::HangUp
    }
}

impl From<CannedResponse> for TestResponse {
    fn from(response: CannedResponse) -> Self {
        Self::Canned(response)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct ServerState {
    responses: VecDeque<TestResponse>,
    requests: Vec<RecordedRequest>,
}

/// Writes one canned HTTP response on an accepted loopback stream.
pub fn send_response(stream: &mut TcpStream, response: &CannedResponse) -> io::Result<()> {
    write_response(stream, response)
}

pub struct TestServer {
    addr: std::net::SocketAddr,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl TestServer {
    pub fn start(responses: Vec<CannedResponse>) -> Self {
        Self::start_with(responses.into_iter().map(TestResponse::Canned).collect())
    }

    pub fn start_with(responses: Vec<TestResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test server");
        let addr = listener.local_addr().expect("test server address");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let state = Arc::new(Mutex::new(ServerState {
            responses: responses.into(),
            requests: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let connections = Arc::new(Mutex::new(Vec::new()));

        let accept_thread = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            let connections = Arc::clone(&connections);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let state = Arc::clone(&state);
                            let handle = thread::spawn(move || handle_connection(stream, state));
                            connections.lock().unwrap().push(handle);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                        }
                    }
                }
            })
        };

        Self {
            addr,
            state,
            stop,
            accept_thread: Some(accept_thread),
            connections,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn request_count(&self) -> usize {
        self.state.lock().unwrap().requests.len()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.connections.lock().unwrap();
            guard.drain(..).collect()
        };
        for handle in handles {
            let _ = handle.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    // A nonblocking listener can yield accepted sockets that need blocking
    // mode restored (notably on Windows).
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some(request) = read_request(&stream) else {
        return;
    };
    let response = {
        let mut guard = state.lock().unwrap();
        guard.requests.push(request.clone());
        guard.responses.pop_front()
    };
    let response = response
        .unwrap_or_else(|| TestResponse::Canned(CannedResponse::text(500, "no scripted response")));
    match response {
        TestResponse::Canned(response) => {
            let _ = write_response(&mut stream, &response);
        }
        TestResponse::Streaming(response) => {
            let _ = write_streaming_response(stream, response);
        }
        TestResponse::Handler(handler) => handler(request, stream),
        TestResponse::HangUp => {}
    }
}

fn read_request(stream: &TcpStream) -> Option<RecordedRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let request_line = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    parts.next()?;

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_owned();
            let value = value.trim().to_owned();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse().ok()?;
            }
            headers.push((name, value));
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(RecordedRequest {
        method,
        target,
        headers,
        body,
    })
}

fn write_response(stream: &mut TcpStream, response: &CannedResponse) -> std::io::Result<()> {
    let reason = reason_phrase(response.status);
    let mut head = format!("HTTP/1.1 {} {}\r\n", response.status, reason);
    for (name, value) in &response.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()?;
    Ok(())
}

fn write_streaming_response(
    mut stream: TcpStream,
    response: StreamingResponse,
) -> std::io::Result<()> {
    let StreamingResponse {
        status,
        content_type,
        handler,
    } = response;
    let mut head = format!("HTTP/1.1 {} {}\r\n", status, reason_phrase(status));
    head.push_str("Content-Type: ");
    head.push_str(&content_type);
    head.push_str("\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.flush()?;
    handler(ChunkedWriter { stream });
    Ok(())
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Scripted",
    }
}

/// In-memory scripted backend transport for deterministic worker tests.
#[derive(Clone, Debug, Default)]
pub struct FakeTransport {
    state: Arc<Mutex<FakeTransportState>>,
}

#[derive(Debug, Default)]
struct FakeTransportState {
    health_responses: VecDeque<Result<anvil_client::Health, ()>>,
    health_calls: usize,
}

impl FakeTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_health(responses: impl IntoIterator<Item = anvil_client::Health>) -> Self {
        let transport = Self::default();
        for health in responses {
            transport.push_health(health);
        }
        transport
    }

    pub fn push_health(&self, health: anvil_client::Health) -> &Self {
        self.state
            .lock()
            .unwrap()
            .health_responses
            .push_back(Ok(health));
        self
    }

    pub fn push_error(&self) -> &Self {
        self.state
            .lock()
            .unwrap()
            .health_responses
            .push_back(Err(()));
        self
    }

    pub fn health_calls(&self) -> usize {
        self.state.lock().unwrap().health_calls
    }
}

impl anvil_desktop::worker::Transport for FakeTransport {
    fn health(&self) -> Result<anvil_client::Health, anvil_client::ClientError> {
        let mut state = self.state.lock().unwrap();
        state.health_calls += 1;
        match state.health_responses.pop_front() {
            Some(Ok(health)) => Ok(health),
            Some(Err(())) => Err(anvil_client::ClientError::InvalidRequest {
                parameter: "fake_transport",
                reason: "scripted health failure",
            }),
            None => Err(anvil_client::ClientError::InvalidRequest {
                parameter: "fake_transport",
                reason: "no scripted health response",
            }),
        }
    }
}
