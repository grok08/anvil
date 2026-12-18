//! Blocking REST client for a local Anvil server.
//!
//! The client only connects to loopback HTTP origins. It disables environment
//! proxies and redirect following, never retries a request, bounds response
//! bodies, and encodes every path segment and query value itself. Clones share
//! the connection pool and every method takes `&self`, so REST calls are safe
//! concurrently and a streaming reader can coexist with control calls.

use std::fmt;
use std::io::{self, Read};
use std::net::IpAddr;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::from_slice;
use ureq::http::Uri;

use crate::attachments::{
    AttachmentDownload, AttachmentUpload, build_multipart_upload,
    parse_content_disposition_filename,
};
use crate::error::{ClientError, EndpointError, HttpError, SchemaError, TransportError};
use crate::protocol::api::{
    AttachmentRecord, CopilotDeviceFlowPoll, CopilotDeviceFlowPollRequest, CopilotDeviceFlowStart,
    CreateMemoryFeedbackRequest, CreateProjectRequest, CreateTemporalFactRequest,
    CreateThreadRequest, ForkThreadRequest, InterruptTurnRequest, McpServerStatus,
    MemoryInspectorSnapshot, ModelCatalog, NullableField, ProviderAuthStatus,
    ResolveToolApprovalRequest, RevertThreadRequest, StartTurnRequest, SteerTurnRequest,
    ThreadSnapshot, ThreadSummary, UpdateMcpServerRequest, UpdateProjectRequest,
    UpdateTemporalFactRequest, UpdateThreadMemoryModeRequest, UpdateThreadRequest,
    UpdateUserProfileRequest,
};
use crate::protocol::memory::{MemoryFeedback, Project, TemporalFact, UserProfile};

/// Maximum accepted success response body size.
pub const MAX_RESPONSE_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum captured error response body preview size.
pub const MAX_ERROR_BODY_BYTES: u64 = 4 * 1024;

/// Response from `GET /api/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub ok: bool,
    pub version: String,
}

/// An accepted SSE turn stream returned after HTTP 200 response headers.
///
/// The response body has not been consumed when this reader is returned. It
/// owns the body, implements [`Read`] for [`crate::read_events`], and is
/// `Send`, so a dedicated worker can read events while the same [`Client`]
/// issues steer, interrupt, approval or snapshot requests.
pub struct AcceptedTurnStream {
    reader: ureq::BodyReader<'static>,
}

impl fmt::Debug for AcceptedTurnStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AcceptedTurnStream")
            .finish_non_exhaustive()
    }
}

impl Read for AcceptedTurnStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

/// A blocking client bound to one validated loopback HTTP server origin.
#[derive(Clone)]
pub struct Client {
    origin: String,
    agent: ureq::Agent,
}

impl fmt::Debug for Client {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Client")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Create a client for a loopback HTTP origin such as `http://127.0.0.1:3001`.
    ///
    /// Rejects non-HTTP schemes, non-loopback hosts, credentials, query strings
    /// and non-origin paths without echoing the supplied endpoint.
    pub fn new(base_url: &str) -> Result<Self, ClientError> {
        let origin = validate_endpoint(base_url)?;
        // Explicitly clear any environment/system proxy, never follow redirects,
        // and keep no idle sockets so a request cannot be retried on a stale
        // pooled connection. Active streaming connections are unaffected.
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .max_redirects(0)
            .max_idle_connections(0)
            .max_idle_connections_per_host(0)
            .user_agent(format!("anvil/{}", env!("CARGO_PKG_VERSION")))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        Ok(Self { origin, agent })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// `GET /api/health`
    pub fn health(&self) -> Result<Health, ClientError> {
        let path = "/api/health";
        self.send_json("GET", path, path, None)
    }

    /// `GET /api/models?includeQuota=false`
    pub fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        let display_path = "/api/models";
        let path = with_query(display_path, &[("includeQuota", "false")]);
        self.send_json("GET", &path, display_path, None)
    }

    /// `GET /api/models` including provider usage/quota, matching the web `fetchModels`.
    ///
    /// The normal [`Self::catalog`] path keeps `includeQuota=false`; callers request
    /// quota explicitly only when the usage view needs it.
    pub fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        let path = "/api/models";
        self.send_json("GET", path, path, None)
    }

    /// `GET /api/projects`
    pub fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        let path = "/api/projects";
        let envelope: ProjectsEnvelope = self.send_json("GET", path, path, None)?;
        Ok(envelope.projects)
    }

    /// `POST /api/projects` with a trimmed, validated name, description and custom instructions.
    pub fn create_project(&self, request: &CreateProjectRequest) -> Result<Project, ClientError> {
        let name = normalize_project_name(&request.name)?;
        let description = request
            .description
            .as_deref()
            .map(normalize_project_description)
            .transpose()?;
        let custom_instructions = request
            .custom_instructions
            .as_deref()
            .map(normalize_project_instructions)
            .transpose()?;
        let normalized = CreateProjectRequest {
            name,
            description,
            custom_instructions,
        };
        let path = "/api/projects";
        let body = encode_json("POST", path, &normalized)?;
        let envelope: ProjectEnvelope = self.send_json("POST", path, path, Some(&body))?;
        Ok(envelope.project)
    }

    /// `PATCH /api/projects/:id` with any supplied fields trimmed and validated.
    pub fn update_project(
        &self,
        project_id: &str,
        request: &UpdateProjectRequest,
    ) -> Result<Project, ClientError> {
        let path = project_path(project_id)?;
        let normalized = UpdateProjectRequest {
            name: request
                .name
                .as_deref()
                .map(normalize_project_name)
                .transpose()?,
            description: request
                .description
                .as_deref()
                .map(normalize_project_description)
                .transpose()?,
            custom_instructions: request
                .custom_instructions
                .as_deref()
                .map(normalize_project_instructions)
                .transpose()?,
        };
        let body = encode_json("PATCH", &path, &normalized)?;
        let envelope: ProjectEnvelope = self.send_json("PATCH", &path, &path, Some(&body))?;
        Ok(envelope.project)
    }

    /// `DELETE /api/projects/:id`
    pub fn delete_project(&self, project_id: &str) -> Result<(), ClientError> {
        let path = project_path(project_id)?;
        let _: DeletedEnvelope = self.send_json("DELETE", &path, &path, None)?;
        Ok(())
    }

    /// `GET /api/memory` with explicit global (`?projectId=global`) or percent-encoded
    /// project scope. `wait=1` is sent only when `wait_for_extraction` is requested.
    pub fn get_memory_snapshot(
        &self,
        project_id: Option<&str>,
        wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        let display_path = "/api/memory";
        let project_value = match project_id {
            Some("") => {
                return Err(ClientError::InvalidRequest {
                    parameter: "projectId",
                    reason: "must not be empty",
                });
            }
            Some(id) => id,
            None => "global",
        };
        let path = if wait_for_extraction {
            with_query(display_path, &[("projectId", project_value), ("wait", "1")])
        } else {
            with_query(display_path, &[("projectId", project_value)])
        };
        self.send_json("GET", &path, display_path, None)
    }

    /// `PUT /api/memory/profile` with a partial profile patch. Read-only profile fields
    /// (`userId`, `updatedAt`) are never part of the request type.
    pub fn update_user_profile(
        &self,
        request: &UpdateUserProfileRequest,
    ) -> Result<UserProfile, ClientError> {
        let custom_instructions = request
            .custom_instructions
            .as_deref()
            .map(normalize_profile_instructions)
            .transpose()?;
        let normalized = UpdateUserProfileRequest {
            custom_instructions,
            expertise_map: request.expertise_map.clone(),
            style_preferences: request.style_preferences.clone(),
        };
        let path = "/api/memory/profile";
        let body = encode_json("PUT", path, &normalized)?;
        let envelope: ProfileEnvelope = self.send_json("PUT", path, path, Some(&body))?;
        Ok(envelope.profile)
    }

    /// `POST /api/memory/facts` with trimmed entity/statement and explicit project context.
    pub fn create_temporal_fact(
        &self,
        request: &CreateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        let entity = normalize_fact_entity(&request.entity)?;
        let statement = normalize_fact_statement(&request.statement)?;
        validate_fact_confidence(request.confidence)?;
        if matches!(&request.project_id, NullableField::Value(project_id) if project_id.is_empty())
        {
            return Err(ClientError::InvalidRequest {
                parameter: "projectId",
                reason: "must not be empty",
            });
        }
        let normalized = CreateTemporalFactRequest {
            bucket: request.bucket,
            project_id: request.project_id.clone(),
            entity,
            statement,
            confidence: request.confidence,
            pinned: request.pinned,
        };
        let path = "/api/memory/facts";
        let body = encode_json("POST", path, &normalized)?;
        let envelope: FactEnvelope = self.send_json("POST", path, path, Some(&body))?;
        Ok(envelope.fact)
    }

    /// `PATCH /api/memory/facts/:id` with only supplied mutable fields. Read-only fields
    /// (`id`, `userId`, `validFrom`, `validTo`, `supersededById`, `sourceTurnId`) are never
    /// part of the request type.
    pub fn update_temporal_fact(
        &self,
        fact_id: &str,
        request: &UpdateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        let path = fact_path(fact_id)?;
        if let Some(confidence) = request.confidence {
            validate_fact_confidence(confidence)?;
        }
        let normalized = UpdateTemporalFactRequest {
            bucket: request.bucket,
            entity: request
                .entity
                .as_deref()
                .map(normalize_fact_entity)
                .transpose()?,
            statement: request
                .statement
                .as_deref()
                .map(normalize_fact_statement)
                .transpose()?,
            confidence: request.confidence,
            pinned: request.pinned,
            archived: request.archived,
        };
        let body = encode_json("PATCH", &path, &normalized)?;
        let envelope: FactEnvelope = self.send_json("PATCH", &path, &path, Some(&body))?;
        Ok(envelope.fact)
    }

    /// `DELETE /api/memory/facts/:id` for a confirmed fact deletion.
    pub fn delete_temporal_fact(&self, fact_id: &str) -> Result<(), ClientError> {
        let path = fact_path(fact_id)?;
        let _: DeletedEnvelope = self.send_json("DELETE", &path, &path, None)?;
        Ok(())
    }

    /// `DELETE /api/memory/episodes/:id` for a confirmed episode deletion.
    pub fn delete_episode(&self, episode_id: &str) -> Result<(), ClientError> {
        let path = episode_path(episode_id)?;
        let _: DeletedEnvelope = self.send_json("DELETE", &path, &path, None)?;
        Ok(())
    }

    /// `POST /api/memory/feedback` with a required verdict, optional turn context and a
    /// trimmed note of at most 500 characters.
    pub fn submit_memory_feedback(
        &self,
        request: &CreateMemoryFeedbackRequest,
    ) -> Result<MemoryFeedback, ClientError> {
        if request.memory_id.trim().is_empty() {
            return Err(ClientError::InvalidRequest {
                parameter: "memoryId",
                reason: "must not be empty",
            });
        }
        let turn_id = match &request.turn_id {
            NullableField::Omitted => NullableField::Omitted,
            NullableField::Null => NullableField::Null,
            NullableField::Value(value) if value.trim().is_empty() => {
                return Err(ClientError::InvalidRequest {
                    parameter: "turnId",
                    reason: "must not be empty",
                });
            }
            NullableField::Value(value) => NullableField::Value(value.clone()),
        };
        let note = match &request.note {
            NullableField::Omitted => NullableField::Omitted,
            NullableField::Null => NullableField::Null,
            NullableField::Value(value) => {
                let trimmed = value.trim();
                if trimmed.chars().count() > 500 {
                    return Err(ClientError::InvalidRequest {
                        parameter: "note",
                        reason: "must not exceed 500 characters",
                    });
                }
                if trimmed.is_empty() {
                    NullableField::Null
                } else {
                    NullableField::Value(trimmed.to_owned())
                }
            }
        };
        let normalized = CreateMemoryFeedbackRequest {
            memory_id: request.memory_id.clone(),
            turn_id,
            verdict: request.verdict,
            note,
        };
        let path = "/api/memory/feedback";
        let body = encode_json("POST", path, &normalized)?;
        let envelope: FeedbackEnvelope = self.send_json("POST", path, path, Some(&body))?;
        Ok(envelope.feedback)
    }

    /// `GET /api/mcp/servers`, returning the complete server list inside the `servers` envelope.
    pub fn list_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let path = "/api/mcp/servers";
        let envelope: McpServersEnvelope = self.send_json("GET", path, path, None)?;
        Ok(envelope.servers)
    }

    /// `POST /api/mcp/reload`, returning the complete refreshed server list inside `servers`.
    pub fn reload_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let path = "/api/mcp/reload";
        let envelope: McpServersEnvelope = self.send_json("POST", path, path, None)?;
        Ok(envelope.servers)
    }

    /// `PATCH /api/mcp/servers/:name` with exactly one of `enabled` or `trust`.
    ///
    /// The server name is percent-encoded as one RFC 3986 path segment. Requests
    /// carrying both fields or neither are rejected before any network I/O, and
    /// the serialized body contains only the selected field.
    pub fn update_mcp_server(
        &self,
        name: &str,
        request: &UpdateMcpServerRequest,
    ) -> Result<Vec<McpServerStatus>, ClientError> {
        let path = mcp_server_path(name)?;
        match (&request.enabled, &request.trust) {
            (Some(_), None) | (None, Some(_)) => {}
            _ => {
                return Err(ClientError::InvalidRequest {
                    parameter: "request",
                    reason: "must contain exactly one of enabled or trust",
                });
            }
        }
        let normalized = UpdateMcpServerRequest {
            enabled: request.enabled,
            trust: request.trust,
        };
        let body = encode_json("PATCH", &path, &normalized)?;
        let envelope: McpServersEnvelope = self.send_json("PATCH", &path, &path, Some(&body))?;
        Ok(envelope.servers)
    }

    /// `GET /api/providers/auth`, returning the complete provider list inside `providers`.
    pub fn provider_auth(&self) -> Result<Vec<ProviderAuthStatus>, ClientError> {
        let path = "/api/providers/auth";
        let envelope: ProvidersEnvelope = self.send_json("GET", path, path, None)?;
        Ok(envelope.providers)
    }

    /// `POST /api/providers/github-copilot/device/start`, returning the bare device-flow object.
    pub fn start_copilot_device_flow(&self) -> Result<CopilotDeviceFlowStart, ClientError> {
        let path = "/api/providers/github-copilot/device/start";
        self.send_json("POST", path, path, None)
    }

    /// `POST /api/providers/github-copilot/device/poll` with the exact `deviceCode` body.
    ///
    /// The device code is a credential: it is only placed in the request body, never in
    /// errors or diagnostics. An empty code is rejected before any network I/O.
    pub fn poll_copilot_device_flow(
        &self,
        device_code: &str,
    ) -> Result<CopilotDeviceFlowPoll, ClientError> {
        if device_code.is_empty() {
            return Err(ClientError::InvalidRequest {
                parameter: "deviceCode",
                reason: "must not be empty",
            });
        }
        let path = "/api/providers/github-copilot/device/poll";
        let request = CopilotDeviceFlowPollRequest {
            device_code: device_code.to_owned(),
        };
        let body = encode_json("POST", path, &request)?;
        self.send_json("POST", path, path, Some(&body))
    }

    /// `DELETE /api/providers/github-copilot/auth`.
    ///
    /// Disconnecting is only confirmed when the server returns a successful response.
    pub fn disconnect_copilot(&self) -> Result<(), ClientError> {
        let path = "/api/providers/github-copilot/auth";
        let _: serde_json::Value = self.send_json("DELETE", path, path, None)?;
        Ok(())
    }

    /// `GET /api/threads`
    pub fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let path = "/api/threads";
        let envelope: ThreadsEnvelope = self.send_json("GET", path, path, None)?;
        Ok(envelope.threads)
    }

    /// `GET /api/threads/:id`
    pub fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let path = thread_path(thread_id, None)?;
        self.send_json("GET", &path, &path, None)
    }

    /// `POST /api/threads`
    pub fn create_thread(
        &self,
        request: &CreateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let path = "/api/threads";
        let body = encode_json("POST", path, request)?;
        let envelope: ThreadEnvelope = self.send_json("POST", path, path, Some(&body))?;
        Ok(envelope.thread)
    }

    /// `PATCH /api/threads/:id`
    pub fn update_thread(
        &self,
        thread_id: &str,
        request: &UpdateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let path = thread_path(thread_id, None)?;
        let body = encode_json("PATCH", &path, request)?;
        let envelope: ThreadEnvelope = self.send_json("PATCH", &path, &path, Some(&body))?;
        Ok(envelope.thread)
    }

    /// `PATCH /api/threads/:id/memory-mode` with the exact wire memory mode.
    pub fn update_thread_memory_mode(
        &self,
        thread_id: &str,
        request: &UpdateThreadMemoryModeRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let path = thread_path(thread_id, Some("/memory-mode"))?;
        let body = encode_json("PATCH", &path, request)?;
        let envelope: ThreadEnvelope = self.send_json("PATCH", &path, &path, Some(&body))?;
        Ok(envelope.thread)
    }

    /// `DELETE /api/threads/:id`
    pub fn delete_thread(&self, thread_id: &str) -> Result<(), ClientError> {
        let path = thread_path(thread_id, None)?;
        let _: DeletedEnvelope = self.send_json("DELETE", &path, &path, None)?;
        Ok(())
    }

    /// `POST /api/threads/:id/revert` with `toTurnId` (`null` reverts to an empty root).
    pub fn revert_thread(
        &self,
        thread_id: &str,
        request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        let path = thread_path(thread_id, Some("/revert"))?;
        if request.to_turn_id.as_deref() == Some("") {
            return Err(ClientError::InvalidRequest {
                parameter: "toTurnId",
                reason: "must not be empty",
            });
        }
        let body = encode_json("POST", &path, request)?;
        self.send_json("POST", &path, &path, Some(&body))
    }

    /// `POST /api/threads/:id/fork` with `fromTurnId` (`null` forks an empty root) and an
    /// optional title trimmed and validated like the Zod schema.
    pub fn fork_thread(
        &self,
        thread_id: &str,
        request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        let path = thread_path(thread_id, Some("/fork"))?;
        if request.from_turn_id.as_deref() == Some("") {
            return Err(ClientError::InvalidRequest {
                parameter: "fromTurnId",
                reason: "must not be empty",
            });
        }
        let title = match request.title.as_deref() {
            Some(title) => {
                let trimmed = title.trim();
                let length = trimmed.chars().count();
                if length == 0 {
                    return Err(ClientError::InvalidRequest {
                        parameter: "title",
                        reason: "must not be blank",
                    });
                }
                if length > 160 {
                    return Err(ClientError::InvalidRequest {
                        parameter: "title",
                        reason: "must not exceed 160 characters",
                    });
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let normalized = ForkThreadRequest {
            from_turn_id: request.from_turn_id.clone(),
            title,
        };
        let body = encode_json("POST", &path, &normalized)?;
        self.send_json("POST", &path, &path, Some(&body))
    }

    /// `POST /api/threads/:id/turns`, returning immediately after HTTP 200 headers.
    ///
    /// Non-200 responses are typed HTTP errors; a refused open never touches an
    /// existing accepted stream or reads a response body as SSE.
    pub fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<AcceptedTurnStream, ClientError> {
        let path = thread_path(thread_id, Some("/turns"))?;
        self.open_stream(&path, request)
    }

    /// `POST /api/threads/:id/steer`, returning immediately after HTTP 200 headers.
    ///
    /// A refused steer (for example HTTP 409) is a typed HTTP error and leaves
    /// any concurrent reader on `thread_id` untouched.
    pub fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<AcceptedTurnStream, ClientError> {
        let path = thread_path(thread_id, Some("/steer"))?;
        if request.expected_turn_id.is_empty() {
            return Err(ClientError::InvalidRequest {
                parameter: "expectedTurnId",
                reason: "must not be empty",
            });
        }
        self.open_stream(&path, request)
    }

    /// `POST /api/threads/:id/interrupt` for one specific turn. An unscoped
    /// interrupt could stop a newer turn if the original finishes in flight.
    ///
    /// HTTP 200 `{ "interrupted": false }` is a valid result and returns
    /// `Ok(false)`.
    pub fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        let path = thread_path(thread_id, Some("/interrupt"))?;
        if request.turn_id.as_deref().is_none_or(str::is_empty) {
            return Err(ClientError::InvalidRequest {
                parameter: "turnId",
                reason: "must identify the turn to interrupt",
            });
        }
        let body = encode_json("POST", &path, request)?;
        let envelope: InterruptedEnvelope = self.send_json("POST", &path, &path, Some(&body))?;
        Ok(envelope.interrupted)
    }

    /// `POST /api/threads/:id/approvals/:approvalId` with the exact decision body.
    ///
    /// A consumed or expired approval returns a typed HTTP 404 error. HTTP 200
    /// returns the server's `resolved` boolean.
    pub fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let path = approval_path(thread_id, approval_id)?;
        let body = encode_json("POST", &path, request)?;
        let envelope: ResolvedEnvelope = self.send_json("POST", &path, &path, Some(&body))?;
        Ok(envelope.resolved)
    }

    /// `POST /api/attachments` with a hand-built multipart body: the `file`
    /// part carries the original bytes, filename and MIME type, and an
    /// optional trimmed `threadId` part scopes the staged file (omitted when
    /// `thread_id` is `None`). Returns the validated public record from the
    /// server's `attachment` envelope. Server size (413), validation (400)
    /// and other failures surface as typed HTTP errors; oversized in-memory
    /// bodies are the caller's concern — see
    /// [`crate::read_attachment_bytes`] for bounded file reads.
    pub fn upload_attachment(
        &self,
        upload: &AttachmentUpload,
        thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        let thread_id = match thread_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.chars().any(|ch| ch.is_control()) {
                    return Err(ClientError::InvalidRequest {
                        parameter: "threadId",
                        reason: "must not be empty or contain control characters",
                    });
                }
                Some(trimmed)
            }
            None => None,
        };
        let path = "/api/attachments";
        let (boundary, body) = build_multipart_upload(upload, thread_id);
        let response = self
            .agent
            .post(format!("{}{path}", self.origin))
            .header("Accept", "application/json")
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .send(body.as_slice())
            .map_err(|source| transport_error("POST", path, source))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(ClientError::Http(read_http_error(
                response, "POST", path, status,
            )));
        }
        let envelope: AttachmentEnvelope =
            read_limited_json(response, "POST", path, MAX_RESPONSE_BODY_BYTES)?;
        Ok(envelope.attachment)
    }

    /// `GET /api/attachments/:id` returning the staged file's exact bytes,
    /// bounded at the 20 MiB server cap. A missing file surfaces the server's
    /// typed HTTP 404.
    pub fn download_attachment(
        &self,
        attachment_id: &str,
    ) -> Result<AttachmentDownload, ClientError> {
        let path = attachment_path(attachment_id)?;
        let url = format!("{}{path}", self.origin);
        let mut response = self
            .agent
            .get(&url)
            .header("Accept", "*/*")
            .call()
            .map_err(|source| transport_error("GET", &path, source))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(ClientError::Http(read_http_error(
                response, "GET", &path, status,
            )));
        }
        let mime_type = response
            .headers()
            .get("Content-Type")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let filename = response
            .headers()
            .get("Content-Disposition")
            // The live server echoes uploaded filenames as raw UTF-8 bytes in
            // this header; `HeaderValue::to_str` rejects non-visible-ASCII
            // bytes, so decode the header bytes lossily first.
            .map(|value| String::from_utf8_lossy(value.as_bytes()))
            .and_then(|value| parse_content_disposition_filename(&value));
        let bytes = response
            .body_mut()
            .with_config()
            .limit(crate::attachments::MAX_ATTACHMENT_BYTES)
            .read_to_vec()
            .map_err(|source| match source {
                ureq::Error::BodyExceedsLimit(limit) => ClientError::ResponseTooLarge {
                    method: "GET",
                    path: path.clone(),
                    limit,
                },
                source => transport_error("GET", &path, source),
            })?;
        Ok(AttachmentDownload {
            bytes,
            mime_type,
            filename,
        })
    }

    /// `DELETE /api/attachments/:id` for a staged (unlinked) file. A missing
    /// file surfaces HTTP 404; deleting a file already linked to a turn
    /// surfaces the server's HTTP 409.
    pub fn delete_attachment(&self, attachment_id: &str) -> Result<(), ClientError> {
        let path = attachment_path(attachment_id)?;
        let _: DeletedEnvelope = self.send_json("DELETE", &path, &path, None)?;
        Ok(())
    }

    fn open_stream<T: Serialize>(
        &self,
        path: &str,
        request: &T,
    ) -> Result<AcceptedTurnStream, ClientError> {
        let body = encode_json("POST", path, request)?;
        let response = self
            .agent
            .post(format!("{}{}", self.origin, path))
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json")
            .send(body.as_slice())
            .map_err(|source| transport_error("POST", path, source))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(ClientError::Http(read_http_error(
                response, "POST", path, status,
            )));
        }
        // Do not retire a working stream on the strength of a JSON or HTML
        // success response. Only the headers are available at this boundary.
        let content_type = response
            .headers()
            .get("Content-Type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        if !content_type.is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream")) {
            return Err(ClientError::ExpectedEventStream);
        }
        let reader = response.into_body().into_with_config().reader();
        Ok(AcceptedTurnStream { reader })
    }

    fn send_json<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        display_path: &str,
        body: Option<&[u8]>,
    ) -> Result<T, ClientError> {
        let response = self.send(method, path, display_path, body)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let error = read_http_error(response, method, display_path, status);
            return Err(ClientError::Http(error));
        }

        read_limited_json(response, method, display_path, MAX_RESPONSE_BODY_BYTES)
    }

    fn send(
        &self,
        method: &'static str,
        path: &str,
        display_path: &str,
        body: Option<&[u8]>,
    ) -> Result<ureq::http::Response<ureq::Body>, ClientError> {
        let url = format!("{}{}", self.origin, path);
        let result = match method {
            "GET" => self
                .agent
                .get(&url)
                .header("Accept", "application/json")
                .call(),
            "DELETE" => self
                .agent
                .delete(&url)
                .header("Accept", "application/json")
                .call(),
            "POST" => self
                .agent
                .post(&url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(body.unwrap_or_default()),
            "PUT" => self
                .agent
                .put(&url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(body.unwrap_or_default()),
            "PATCH" => self
                .agent
                .patch(&url)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .send(body.unwrap_or_default()),
            _ => {
                return Err(ClientError::InvalidRequest {
                    parameter: "method",
                    reason: "unsupported method",
                });
            }
        };
        result.map_err(|source| transport_error(method, display_path, source))
    }
}

#[derive(Deserialize)]
struct AttachmentEnvelope {
    attachment: AttachmentRecord,
}

#[derive(Deserialize)]
struct McpServersEnvelope {
    servers: Vec<McpServerStatus>,
}

#[derive(Deserialize)]
struct ProvidersEnvelope {
    providers: Vec<ProviderAuthStatus>,
}

#[derive(Deserialize)]
struct ThreadEnvelope {
    thread: ThreadSummary,
}

#[derive(Deserialize)]
struct ThreadsEnvelope {
    threads: Vec<ThreadSummary>,
}

#[derive(Deserialize)]
struct ProjectsEnvelope {
    projects: Vec<Project>,
}

#[derive(Deserialize)]
struct ProjectEnvelope {
    project: Project,
}

#[derive(Deserialize)]
struct ProfileEnvelope {
    profile: UserProfile,
}

#[derive(Deserialize)]
struct FactEnvelope {
    fact: TemporalFact,
}

#[derive(Deserialize)]
struct FeedbackEnvelope {
    feedback: MemoryFeedback,
}

#[derive(Deserialize)]
struct DeletedEnvelope {
    #[serde(deserialize_with = "expect_true")]
    #[allow(dead_code)]
    deleted: (),
}

#[derive(Deserialize)]
struct InterruptedEnvelope {
    interrupted: bool,
}

#[derive(Deserialize)]
struct ResolvedEnvelope {
    resolved: bool,
}

fn expect_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    if bool::deserialize(deserializer)? {
        Ok(())
    } else {
        Err(serde::de::Error::custom(
            "expected `deleted` response field to be true",
        ))
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

fn validate_endpoint(base_url: &str) -> Result<String, EndpointError> {
    let reject = |reason| Err(EndpointError { reason });
    if base_url.is_empty() {
        return reject("endpoint must not be empty");
    }
    if base_url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return reject("endpoint must not contain whitespace or control characters");
    }
    if base_url.contains('#') {
        return reject("endpoint must not include a fragment");
    }
    let uri = match Uri::from_str(base_url) {
        Ok(uri) => uri,
        Err(_) => return reject("endpoint is not a valid URL"),
    };
    let scheme = uri.scheme_str().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("http") {
        return reject("endpoint must use http:// on a loopback address");
    }
    let Some(authority) = uri.authority() else {
        return reject("endpoint must include a host");
    };
    if authority.as_str().contains('@') {
        return reject("endpoint must not include credentials");
    }
    if uri.query().is_some() || base_url.contains('?') {
        return reject("endpoint must not include a query string");
    }
    let path = uri.path();
    if !path.is_empty() && path != "/" {
        return reject("endpoint must be an origin without a path");
    }
    let host = match uri.host() {
        Some(host) => host,
        None => return reject("endpoint must include a host"),
    };
    if !is_loopback_host(host) {
        return reject("endpoint host must be a loopback address (127.0.0.1, ::1, or localhost)");
    }
    // An invalid explicit port can otherwise look like an omitted port.
    if authority.as_str() != host && !matches!(authority.port_u16(), Some(1..)) {
        return reject("endpoint port must be between 1 and 65535");
    }
    Ok(format!("http://{}", authority.as_str()))
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = host.strip_prefix('[').unwrap_or(host);
    let bare = bare.strip_suffix(']').unwrap_or(bare);
    match IpAddr::from_str(bare) {
        Ok(address) => address.is_loopback(),
        Err(_) => false,
    }
}

fn mcp_server_path(name: &str) -> Result<String, ClientError> {
    if name.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "name",
            reason: "must not be empty",
        });
    }
    Ok(format!("/api/mcp/servers/{}", encode_path_segment(name)))
}

fn attachment_path(attachment_id: &str) -> Result<String, ClientError> {
    if attachment_id.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "attachmentId",
            reason: "must not be empty",
        });
    }
    Ok(format!(
        "/api/attachments/{}",
        encode_path_segment(attachment_id)
    ))
}

fn read_limited_json<T: DeserializeOwned>(
    mut response: ureq::http::Response<ureq::Body>,
    method: &'static str,
    path: &str,
    limit: u64,
) -> Result<T, ClientError> {
    let bytes = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|source| match source {
            ureq::Error::BodyExceedsLimit(limit) => ClientError::ResponseTooLarge {
                method,
                path: path.to_owned(),
                limit,
            },
            source => transport_error(method, path, source),
        })?;
    from_slice(&bytes).map_err(|source| {
        ClientError::Schema(SchemaError {
            method,
            path: path.to_owned(),
            context: "decode response",
            source,
        })
    })
}

fn project_path(project_id: &str) -> Result<String, ClientError> {
    if project_id.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "projectId",
            reason: "must not be empty",
        });
    }
    let segment = encode_path_segment(project_id);
    Ok(format!("/api/projects/{segment}"))
}

fn normalize_project_name(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    let length = trimmed.chars().count();
    if length == 0 {
        return Err(ClientError::InvalidRequest {
            parameter: "name",
            reason: "must not be blank",
        });
    }
    if length > 120 {
        return Err(ClientError::InvalidRequest {
            parameter: "name",
            reason: "must not exceed 120 characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn normalize_project_description(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > 1_000 {
        return Err(ClientError::InvalidRequest {
            parameter: "description",
            reason: "must not exceed 1000 characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn normalize_project_instructions(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > 4_000 {
        return Err(ClientError::InvalidRequest {
            parameter: "customInstructions",
            reason: "must not exceed 4000 characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn fact_path(fact_id: &str) -> Result<String, ClientError> {
    if fact_id.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "factId",
            reason: "must not be empty",
        });
    }
    Ok(format!(
        "/api/memory/facts/{}",
        encode_path_segment(fact_id)
    ))
}

fn episode_path(episode_id: &str) -> Result<String, ClientError> {
    if episode_id.trim().is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "episodeId",
            reason: "must not be empty",
        });
    }
    Ok(format!(
        "/api/memory/episodes/{}",
        encode_path_segment(episode_id)
    ))
}

fn normalize_profile_instructions(raw: &str) -> Result<String, ClientError> {
    if raw.chars().count() > 4_000 {
        return Err(ClientError::InvalidRequest {
            parameter: "customInstructions",
            reason: "must not exceed 4000 characters",
        });
    }
    Ok(raw.to_owned())
}

fn normalize_fact_entity(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    let length = trimmed.chars().count();
    if length == 0 {
        return Err(ClientError::InvalidRequest {
            parameter: "entity",
            reason: "must not be blank",
        });
    }
    if length > 120 {
        return Err(ClientError::InvalidRequest {
            parameter: "entity",
            reason: "must not exceed 120 characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn normalize_fact_statement(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    let length = trimmed.chars().count();
    if length == 0 {
        return Err(ClientError::InvalidRequest {
            parameter: "statement",
            reason: "must not be blank",
        });
    }
    if length > 1_000 {
        return Err(ClientError::InvalidRequest {
            parameter: "statement",
            reason: "must not exceed 1000 characters",
        });
    }
    Ok(trimmed.to_owned())
}

fn validate_fact_confidence(confidence: f64) -> Result<(), ClientError> {
    if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
        return Err(ClientError::InvalidRequest {
            parameter: "confidence",
            reason: "must be between 0 and 1",
        });
    }
    Ok(())
}

fn thread_path(thread_id: &str, suffix: Option<&str>) -> Result<String, ClientError> {
    if thread_id.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "threadId",
            reason: "must not be empty",
        });
    }
    let segment = encode_path_segment(thread_id);
    Ok(match suffix {
        Some(suffix) => format!("/api/threads/{segment}{suffix}"),
        None => format!("/api/threads/{segment}"),
    })
}

fn approval_path(thread_id: &str, approval_id: &str) -> Result<String, ClientError> {
    let thread = thread_path(thread_id, None)?;
    if approval_id.is_empty() {
        return Err(ClientError::InvalidRequest {
            parameter: "approvalId",
            reason: "must not be empty",
        });
    }
    let approval = encode_path_segment(approval_id);
    Ok(format!("{thread}/approvals/{approval}"))
}

/// Percent-encode one RFC 3986 path segment (unreserved characters stay as-is).
fn encode_path_segment(value: &str) -> String {
    encode_rfc3986_unreserved(value)
}

/// Percent-encode one query key or value (space becomes `%20`, not `+`).
fn encode_query_value(value: &str) -> String {
    encode_rfc3986_unreserved(value)
}

fn encode_rfc3986_unreserved(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            encoded.push(*byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

fn with_query(path: &str, pairs: &[(&str, &str)]) -> String {
    let mut result = String::from(path);
    for (index, (key, value)) in pairs.iter().enumerate() {
        result.push(if index == 0 { '?' } else { '&' });
        result.push_str(&encode_query_value(key));
        result.push('=');
        result.push_str(&encode_query_value(value));
    }
    result
}

fn encode_json<T: Serialize>(
    method: &'static str,
    path: &str,
    value: &T,
) -> Result<Vec<u8>, ClientError> {
    serde_json::to_vec(value).map_err(|source| {
        ClientError::Schema(SchemaError {
            method,
            path: path.to_owned(),
            context: "encode request",
            source,
        })
    })
}

fn transport_error(method: &'static str, path: &str, source: ureq::Error) -> ClientError {
    ClientError::Transport(TransportError {
        method,
        path: path.to_owned(),
        source,
    })
}

fn read_http_error(
    response: ureq::http::Response<ureq::Body>,
    method: &'static str,
    path: &str,
    status: u16,
) -> HttpError {
    let body = response.into_body();
    let mut reader = body.into_with_config().reader();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 1024];
    let mut truncated = false;
    loop {
        let remaining = MAX_ERROR_BODY_BYTES
            .saturating_add(1)
            .saturating_sub(bytes.len() as u64);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let space = remaining.min(buffer.len() as u64) as usize;
        match reader.read(&mut buffer[..space]) {
            Ok(0) => break,
            Ok(count) => {
                bytes.extend_from_slice(&buffer[..count]);
                if bytes.len() as u64 > MAX_ERROR_BODY_BYTES {
                    truncated = true;
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                // The status line and headers already arrived, so keep the
                // typed HTTP failure even when the preview body was cut short
                // by a reset, timeout or incomplete body framing.
                truncated = true;
                break;
            }
        }
    }
    if bytes.len() as u64 > MAX_ERROR_BODY_BYTES {
        truncated = true;
        bytes.truncate(MAX_ERROR_BODY_BYTES as usize);
    }
    let (error, message) = if !truncated {
        match from_slice::<ErrorEnvelope>(&bytes) {
            Ok(envelope) => (envelope.error, envelope.message),
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };
    HttpError {
        method,
        path: path.to_owned(),
        status,
        error,
        message,
        body: String::from_utf8_lossy(&bytes).into_owned(),
        body_truncated: truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_path_segments_and_query_values() {
        assert_eq!(
            encode_path_segment("a b/c?d#é%"),
            "a%20b%2Fc%3Fd%23%C3%A9%25"
        );
        assert_eq!(encode_query_value("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(
            with_query("/api/memory", &[("projectId", "proj / a"), ("wait", "1")]),
            "/api/memory?projectId=proj%20%2F%20a&wait=1"
        );
    }

    #[test]
    fn accepts_loopback_origins_and_rejects_others_without_echoing_input() {
        assert_eq!(
            validate_endpoint("http://127.0.0.1:3001").unwrap(),
            "http://127.0.0.1:3001"
        );
        assert_eq!(
            validate_endpoint("http://127.0.0.1:3001/").unwrap(),
            "http://127.0.0.1:3001"
        );
        assert_eq!(
            validate_endpoint("http://localhost:3001").unwrap(),
            "http://localhost:3001"
        );
        assert_eq!(
            validate_endpoint("http://[::1]:3001").unwrap(),
            "http://[::1]:3001"
        );
        for rejected in [
            "https://127.0.0.1:3001",
            "http://10.0.0.5:3001",
            "http://example.com:3001",
            "http://user:secret@127.0.0.1:3001",
            "http://127.0.0.1:3001/api",
            "http://127.0.0.1:3001/?x=1",
            "http://127.0.0.1:3001/#frag",
            "",
        ] {
            let error = validate_endpoint(rejected).unwrap_err();
            assert!(!error.to_string().contains("secret"));
            assert!(!error.to_string().contains("example.com"));
        }
    }
}
