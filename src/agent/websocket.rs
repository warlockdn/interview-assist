use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use rig_core::{
    client::CompletionClient,
    completion::{CompletionModel, Message},
    providers::openai::{
        Client,
        responses_api::{
            CompletionRequest as WireRequest, ResponsesRequestParams, SystemInstructionsPlacement,
        },
    },
};
use serde_json::{Value, json};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error as WebSocketError, Message as Frame, client::IntoClientRequest},
};
use url::Url;
use uuid::Uuid;

use super::{
    AgentSettings, CONNECT_TIMEOUT, Failure, RESPONSE_TIMEOUT, Request, STREAM_IDLE_TIMEOUT,
    classify_error_payload, classify_status, history_messages, shared_http_client,
};

const SESSION_HEADER: &str = "x-opencode-session";
// OpenCode closes idle sockets after three minutes. Reconnect on the next
// explicit Send a little before that limit, before transmitting the question.
const REUSE_IDLE_LIMIT: Duration = Duration::from_secs(170);

pub(crate) struct ResponsesSocket {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    client: Client,
    settings: AgentSettings,
    session_id: Uuid,
    checkpoint: Option<String>,
    history_len: usize,
    last_completed: Instant,
}

pub(super) async fn stream(
    request: Request,
    cached: &mut Option<Box<ResponsesSocket>>,
    mut on_text: impl FnMut(String) + Send,
) -> Result<(), Failure> {
    // Take ownership for the duration of a turn. An error or cancellation drops
    // the socket, so no later request can inherit an interrupted checkpoint.
    let previous = cached.take();
    let key = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or(Failure::MissingWebSocketKey)?;
    let bearer =
        HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Failure::InvalidSettings)?;

    let reusable = previous.filter(|socket| socket.can_continue(&request, &bearer));
    let continuing = reusable.is_some();
    let mut socket = match reusable {
        Some(socket) => socket,
        None => Box::new(ResponsesSocket::connect(&request, key).await?),
    };

    if let Some(checkpoint) = socket.send(&request, continuing, &mut on_text).await? {
        socket.checkpoint = Some(checkpoint);
        socket.history_len = request.history.len() + 1;
        socket.last_completed = Instant::now();
        *cached = Some(socket);
    }
    Ok(())
}

impl ResponsesSocket {
    fn can_continue(&self, request: &Request, bearer: &HeaderValue) -> bool {
        // The panel's history only appends complete turns. A reduced-context
        // retry uses a shorter history and cannot reuse a larger checkpoint.
        self.session_id == request.session_id
            && self.settings == request.settings
            && self.client.headers().get(AUTHORIZATION) == Some(bearer)
            && self.history_len == request.history.len()
            && self.last_completed.elapsed() < REUSE_IDLE_LIMIT
    }

    async fn connect(request: &Request, key: &str) -> Result<Self, Failure> {
        let settings = &request.settings;
        let mut root = Url::parse(&settings.base_url).map_err(|_| Failure::InvalidSettings)?;
        let scheme = if root.scheme() == "wss" {
            "https"
        } else {
            "http"
        };
        root.set_scheme(scheme)
            .map_err(|_| Failure::InvalidSettings)?;

        let id = HeaderValue::from_str(&request.session_id.to_string())
            .map_err(|_| Failure::InvalidSettings)?;
        let mut headers = HeaderMap::new();
        headers.insert(SESSION_HEADER, id.clone());
        if let Some(name) = &settings.session_header {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| Failure::InvalidSettings)?;
            headers.insert(name, id);
        }
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("Interview-Assist/", env!("CARGO_PKG_VERSION"))),
        );

        let client: Client = Client::builder()
            .api_key(key)
            .base_url(root.as_str())
            .http_headers(headers)
            .http_client(shared_http_client()?)
            .build()
            .map_err(|_| Failure::InvalidSettings)?;
        let mut handshake = settings
            .destination()
            .into_client_request()
            .map_err(|_| Failure::InvalidSettings)?;
        handshake.headers_mut().extend(client.headers().clone());
        if let Some(value) = handshake.headers_mut().get_mut(AUTHORIZATION) {
            value.set_sensitive(true);
        }
        let (socket, _) = timeout(CONNECT_TIMEOUT, connect_async(handshake))
            .await
            .map_err(|_| Failure::Timeout)?
            .map_err(|error| match error {
                WebSocketError::Http(response) => classify_status(response.status().as_u16(), None),
                _ => Failure::Unreachable,
            })?;
        Ok(Self {
            socket,
            client,
            settings: settings.clone(),
            session_id: request.session_id,
            checkpoint: None,
            history_len: 0,
            last_completed: Instant::now(),
        })
    }

    async fn send(
        &mut self,
        request: &Request,
        continuing: bool,
        on_text: &mut (impl FnMut(String) + Send),
    ) -> Result<Option<String>, Failure> {
        let model = self.client.completion_model(&self.settings.model);
        let builder = model
            .completion_request(Message::user(request.question.clone()))
            .additional_params(json!({
                "store": false,
                "previous_response_id": if continuing { self.checkpoint.as_deref() } else { None },
            }));
        // A fresh socket receives only the panel's completed exchanges.
        let builder = if continuing {
            builder
        } else {
            builder
                .preamble(self.settings.system_prompt.clone())
                .messages(history_messages(&request.history))
        };
        let body = WireRequest::try_from(ResponsesRequestParams {
            model: self.settings.model.clone(),
            request: builder.build(),
            system_instructions_placement: SystemInstructionsPlacement::Instructions,
        })
        .map_err(|_| Failure::InvalidSettings)?;
        let mut frame = serde_json::to_value(body).map_err(|_| Failure::InvalidSettings)?;
        frame["type"] = json!("response.create");
        timeout(
            RESPONSE_TIMEOUT,
            self.socket.send(Frame::text(frame.to_string())),
        )
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::BrokenStream)?;

        // Rig builds the request, but its typed WebSocket decoder can reject
        // an entire event because a gateway changed optional output metadata.
        // Read only the fields needed to display text and verify completion.
        let mut emitted_text = false;
        let mut created_id = None;
        loop {
            let frame = timeout(STREAM_IDLE_TIMEOUT, self.socket.next())
                .await
                .map_err(|_| Failure::Timeout)?
                .ok_or(Failure::BrokenStream)?
                .map_err(|_| Failure::BrokenStream)?;
            match frame {
                Frame::Ping(_) | Frame::Pong(_) | Frame::Frame(_) => continue,
                Frame::Close(_) => return Err(Failure::BrokenStream),
                Frame::Text(_) | Frame::Binary(_) => {}
            }
            let event: Value =
                serde_json::from_slice(&frame.into_data()).map_err(|_| Failure::BrokenStream)?;
            let response = &event["response"];
            let kind = event["type"].as_str().ok_or(Failure::BrokenStream)?;
            if matches!(kind, "response.completed" | "response.done")
                && response["id"]
                    .as_str()
                    .is_some_and(|id| self.checkpoint.as_deref() == Some(id))
            {
                // Some gateways follow a completed turn with a second terminal notification.
                continue;
            }
            match kind {
                "response.output_text.delta" | "response.refusal.delta" => {
                    let delta = event["delta"].as_str().ok_or(Failure::BrokenStream)?;
                    if !delta.is_empty() {
                        emitted_text |= !delta.trim().is_empty();
                        on_text(delta.to_owned());
                    }
                }
                "response.created" => created_id = response_id(response),
                "response.output_item.added" | "response.output_item.done"
                    if requires_local_tool(&event["item"]) =>
                {
                    return Err(Failure::ToolsUnsupported);
                }
                "response.function_call_arguments.delta"
                | "response.function_call_arguments.done"
                | "response.custom_tool_call_input.delta"
                | "response.custom_tool_call_input.done" => {
                    return Err(Failure::ToolsUnsupported);
                }
                "response.completed" => {
                    if response["status"]
                        .as_str()
                        .is_some_and(|status| status != "completed")
                    {
                        return Err(Failure::BrokenStream);
                    }
                    return completed(response, created_id, emitted_text);
                }
                "response.done" => match response["status"].as_str() {
                    Some("completed") => return completed(response, created_id, emitted_text),
                    Some("failed") => return Err(classify_error_payload(response)),
                    Some("incomplete" | "cancelled") => return Err(Failure::IncompleteResponse),
                    _ => {}
                },
                "response.incomplete" => return Err(Failure::IncompleteResponse),
                "response.failed" => return Err(classify_error_payload(response)),
                "error" => return Err(event_failure(&event)),
                _ => {}
            }
        }
    }
}

fn response_id(response: &Value) -> Option<String> {
    response["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn completed(
    response: &Value,
    created_id: Option<String>,
    emitted_text: bool,
) -> Result<Option<String>, Failure> {
    if response["output"]
        .as_array()
        .is_some_and(|output| output.iter().any(requires_local_tool))
    {
        return Err(Failure::ToolsUnsupported);
    }
    if !emitted_text {
        return Err(Failure::EmptyResponse);
    }
    Ok(response_id(response).or(created_id))
}

fn requires_local_tool(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some(
            "function_call"
                | "custom_tool_call"
                | "computer_call"
                | "local_shell_call"
                | "shell_call"
                | "apply_patch_call"
        )
    )
}

fn event_failure(event: &Value) -> Failure {
    let code = event["code"]
        .as_str()
        .or_else(|| event["error"]["code"].as_str());
    if code == Some("previous_response_not_found") {
        return Failure::WebSocketSessionExpired;
    }
    event["status"]
        .as_u64()
        .and_then(|status| u16::try_from(status).ok())
        .map_or_else(
            || classify_error_payload(event),
            |status| classify_status(status, Some(event)),
        )
}

#[cfg(test)]
mod tests;
