//! Streaming agent transports for the typed interview path.
//!
//! Rig's explicit OpenAI Chat Completions client builds the request (including
//! the prefix-preserving route and bearer authorization) and decodes its SSE
//! stream. Rig's stream normalizer deliberately hides `finish_reason`, ignores
//! malformed JSON chunks, and treats EOF as a normal end of stream, so a
//! truncated response can otherwise look successful and finish reasons such as
//! `length` or `tool_calls` are not distinguishable.
//!
//! To keep Rig as the request builder and text decoder while still verifying
//! completion, [`Transport`] implements Rig's `HttpClientExt` and is installed
//! beneath `openai::CompletionsClient`. Rig builds and hands over the request;
//! the adapter executes it once with reqwest (redirects, proxies, cookies and
//! automatic retries disabled) and validates the raw SSE stream alongside
//! Rig's decoded events: finish reason, `[DONE]`, malformed or late chunks,
//! error events and tool requests. Only Rig's visible text events reach the
//! caller. Provider payloads, tool arguments, reasoning and error bodies are
//! never surfaced or logged; failures carry static advice only.

mod websocket;
pub(crate) use websocket::ResponsesSocket;

use std::{
    fmt,
    future::Future,
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::{
    StatusCode,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use rig_core::{
    client::CompletionClient,
    completion::{CompletionError, CompletionModel, Message as RigMessage},
    http_client::{
        self, HttpClientExt, MultipartForm, Request as HttpRequest, Response as HttpResponse,
        StreamingResponse,
    },
    providers::openai::CompletionsClient,
    streaming::StreamedAssistantContent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::{Host, Url};

/// Time allowed to establish the TCP/TLS connection.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time allowed from sending the request until response headers arrive.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest silence tolerated between body chunks while an answer streams.
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

const ERROR_BODY_LIMIT: usize = 64 * 1024;
const ERROR_BODY_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_FINISH_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_SSE_LINE: usize = 2 * 1024 * 1024;
const CHAT_ROUTE: &str = "/chat/completions";
const RESPONSES_ROUTE: &str = "/responses";

/// Saved agent configuration. The API key is deliberately kept out of this
/// type and out of serde, and no `Debug` implementation is provided because
/// the system prompt can contain private instructions.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettings {
    /// Canonical API root without a trailing slash or inference route.
    pub base_url: String,
    /// Exact model identifier sent to the endpoint.
    pub model: String,
    /// System prompt sent once at the start of every request.
    pub system_prompt: String,
    /// Optional lowercase `x-...` header used to isolate remote sessions.
    pub session_header: Option<String>,
}

impl AgentSettings {
    /// Validate and canonicalize user-entered settings.
    ///
    /// The base URL keeps its gateway/version prefix and loses trailing slashes
    /// and the optional inference route. `ws://` and `wss://` select Responses
    /// WebSocket. Unencrypted transports are restricted to loopback. The model
    /// ID is rejected only when blank; a nonblank value is stored exactly as
    /// supplied. An empty session header disables header-based isolation; a
    /// nonempty one must be an `X-...` token that is not a credential, cookie
    /// or proxy header.
    pub fn validated(
        base_url: &str,
        model: &str,
        system_prompt: &str,
        session_header: &str,
    ) -> Result<Self, &'static str> {
        let base_url = normalize_base_url(base_url)?;
        if model.trim().is_empty() {
            return Err("Enter a model ID.");
        }
        if model.chars().any(char::is_control) {
            return Err(
                "The model ID contains control characters. Enter the endpoint's exact model name.",
            );
        }
        let session_header = normalize_session_header(session_header)?;
        Ok(Self {
            base_url,
            model: model.to_owned(),
            system_prompt: system_prompt.to_owned(),
            session_header,
        })
    }

    pub fn responses_websocket(&self) -> bool {
        self.base_url.starts_with("wss://") || self.base_url.starts_with("ws://")
    }

    /// Full normalized inference route for this endpoint.
    pub fn destination(&self) -> String {
        let route = if self.responses_websocket() {
            RESPONSES_ROUTE
        } else {
            CHAT_ROUTE
        };
        format!("{}{route}", self.base_url.trim_end_matches('/'))
    }
}

/// One captured request. History holds completed `(question, answer)` turns in
/// order; the current question is sent once after them.
pub struct Request {
    pub settings: AgentSettings,
    pub api_key: Option<String>,
    pub session_id: uuid::Uuid,
    pub history: Vec<(String, String)>,
    pub question: String,
}

/// Static, payload-free failure classification. Variants never contain
/// provider text, credentials, questions or tool arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    InvalidSettings,
    MissingWebSocketKey,
    Unauthorized,
    Forbidden,
    ModelNotFound,
    EndpointNotFound,
    Redirect,
    RateLimited,
    ContextOverflow,
    RequestRejected,
    ServiceError,
    Unreachable,
    Timeout,
    EmptyResponse,
    BrokenStream,
    ToolsUnsupported,
    IncompleteResponse,
    WebSocketSessionExpired,
}

impl Failure {
    /// Corrective advice safe to display in the panel.
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidSettings => {
                "Check the agent settings. Use HTTPS or WSS for remote endpoints and enter a nonblank model ID."
            }
            Self::MissingWebSocketKey => {
                "Enter the service's API key in Settings → Agent before using Responses WebSocket."
            }
            Self::Unauthorized => {
                "The agent service rejected the API key. Check or replace the key in Settings → Agent."
            }
            Self::Forbidden => {
                "The agent service refused access. Check the API key and model permissions in Settings → Agent."
            }
            Self::ModelNotFound => {
                "The agent service did not recognize the configured model. Check the model ID in Settings → Agent."
            }
            Self::EndpointNotFound => {
                "The agent service did not find the inference endpoint. Check the base URL in Settings → Agent."
            }
            Self::Redirect => {
                "The agent service returned a redirect. Use the final HTTPS or WSS base URL in Settings → Agent."
            }
            Self::RateLimited => {
                "The agent service is rate limiting requests. Wait briefly, then retry."
            }
            Self::ContextOverflow => {
                "The conversation is too long for the model's context window. Retry with recent complete exchanges or start a new session."
            }
            Self::RequestRejected => {
                "The agent service rejected the request. Check the endpoint, model and key in Settings → Agent before retrying."
            }
            Self::ServiceError => {
                "The agent service failed while answering. Check the service and model, then retry."
            }
            Self::Unreachable => {
                "Could not connect to the agent service. Check the base URL, network and HTTPS certificate."
            }
            Self::Timeout => "The agent service did not respond in time. Wait briefly, then retry.",
            Self::EmptyResponse => {
                "The agent finished without returning any text. Check the model and endpoint; if it uses tools, the endpoint must run them itself."
            }
            Self::BrokenStream => {
                "The agent's response stream was interrupted or invalid. Check that the endpoint supports the configured streaming API, then retry."
            }
            Self::ToolsUnsupported => {
                "The endpoint asked this app to run a tool. This app does not run tools; configure the endpoint to handle its own tools."
            }
            Self::IncompleteResponse => {
                "The agent stopped before finishing the answer. Retry, or start a new session if the answer was cut short by its length limit."
            }
            Self::WebSocketSessionExpired => {
                "The agent's WebSocket session expired. Retry to reconnect with the completed conversation."
            }
        }
    }
}

fn normalize_base_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a base URL such as https://api.example.com/v1.");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("The base URL cannot contain spaces or control characters.");
    }
    let mut url = Url::parse(trimmed).map_err(|_| "Enter a valid HTTPS or WSS base URL.")?;
    let route = match url.scheme() {
        "https" | "http" => CHAT_ROUTE,
        "wss" | "ws" => RESPONSES_ROUTE,
        _ => return Err("Use HTTPS or WSS. HTTP and WS are allowed only for loopback endpoints."),
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The base URL cannot include a username or password.");
    }
    if url.query().is_some() {
        return Err("The base URL cannot include a query string.");
    }
    if url.fragment().is_some() {
        return Err("The base URL cannot include a fragment.");
    }
    let Some(host) = url.host() else {
        return Err("The base URL must include a host.");
    };
    let local = match host {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    };
    if matches!(url.scheme(), "http" | "ws") && !local {
        return Err(
            "Use HTTPS or WSS for remote endpoints. HTTP and WS are allowed only for loopback.",
        );
    }
    // Rig opens the socket directly rather than using our HTTP DNS overrides.
    if url.scheme() == "ws" && url.host_str() == Some("localhost") {
        url.set_host(Some("127.0.0.1"))
            .map_err(|_| "Enter a loopback address for the local WS endpoint.")?;
    }

    // Work on the parsed path alone so a host name that happens to look like a
    // route (for example https://chat/completions) is never truncated.
    let origin = url.as_str().strip_suffix(url.path()).unwrap_or_default();
    let mut path = url.path().trim_end_matches('/').to_owned();
    while let Some(without_route) = path.strip_suffix(route) {
        path = without_route.trim_end_matches('/').to_owned();
    }
    Ok(format!("{origin}{path}"))
}

fn normalize_session_header(raw: &str) -> Result<Option<String>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.is_ascii() {
        return Err("The session header name must use ASCII characters.");
    }
    let name = trimmed.to_ascii_lowercase();
    if !name.starts_with("x-") || name.len() == 2 {
        return Err("The session header name must start with X- (for example X-Session-Id).");
    }
    if HeaderName::from_bytes(name.as_bytes()).is_err() {
        return Err(
            "The session header name contains characters that are not allowed in HTTP header names.",
        );
    }
    if is_sensitive_header(&name) {
        return Err(
            "The session header is reserved for credentials, cookies or proxy data. Use a session identifier header such as X-Session-Id.",
        );
    }
    Ok(Some(name))
}

fn is_sensitive_header(name: &str) -> bool {
    name == "x-auth"
        || name == "x-token"
        || name.ends_with("-token")
        || name.contains("api-key")
        || name.contains("apikey")
        || name.contains("authorization")
        || name.contains("secret")
        || name.contains("password")
        || name.contains("credential")
        || name.contains("cookie")
        || name.starts_with("x-auth-")
        || name.starts_with("x-forwarded-")
        || name.starts_with("x-proxy-")
}

static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

/// One shared client keeps warm connections across turns. Redirects and
/// proxies are disabled, cookies are not compiled in or accepted, and
/// `localhost` is resolved to loopback addresses directly so it never depends
/// on DNS or an ambient proxy. There are no client-side retries.
fn shared_http_client() -> Result<reqwest::Client, Failure> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .resolve_to_addrs(
            "localhost",
            &[
                SocketAddr::from(([127, 0, 0, 1], 0)),
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 0)),
            ],
        )
        .build()
        .map_err(|_| Failure::InvalidSettings)?;
    let _ = HTTP_CLIENT.set(client.clone());
    Ok(HTTP_CLIENT.get().cloned().unwrap_or(client))
}

/// Stream one answer. The callback receives only user-facing text fragments in
/// arrival order; tool calls, reasoning, protocol events and failures never
/// reach it. Dropping the returned future cancels local consumption.
pub async fn stream(request: Request, on_text: impl FnMut(String) + Send) -> Result<(), Failure> {
    stream_turn(request, &mut None, on_text).await
}

pub(crate) async fn stream_turn(
    mut request: Request,
    socket: &mut Option<Box<ResponsesSocket>>,
    on_text: impl FnMut(String) + Send,
) -> Result<(), Failure> {
    request.settings = AgentSettings::validated(
        &request.settings.base_url,
        &request.settings.model,
        &request.settings.system_prompt,
        request
            .settings
            .session_header
            .as_deref()
            .unwrap_or_default(),
    )
    .map_err(|_| Failure::InvalidSettings)?;

    if request.settings.responses_websocket() {
        return websocket::stream(request, socket, on_text).await;
    }
    *socket = None;
    stream_chat(request, on_text).await
}

fn history_messages(history: &[(String, String)]) -> impl Iterator<Item = RigMessage> + '_ {
    history.iter().flat_map(|(question, answer)| {
        [
            RigMessage::user(question.clone()),
            RigMessage::assistant(answer.clone()),
        ]
    })
}

async fn stream_chat(
    request: Request,
    mut on_text: impl FnMut(String) + Send,
) -> Result<(), Failure> {
    let settings = &request.settings;
    let api_key = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    if let Some(key) = api_key {
        HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| Failure::InvalidSettings)?;
    }

    let mut headers = HeaderMap::new();
    if let Some(name) = &settings.session_header {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Failure::InvalidSettings)?;
        let value = HeaderValue::from_str(&request.session_id.to_string())
            .map_err(|_| Failure::InvalidSettings)?;
        headers.insert(name, value);
    }

    let transport = Transport {
        client: shared_http_client()?,
        destination: settings.destination(),
        keep_authorization: api_key.is_some(),
        state: Arc::new(Mutex::new(Exchange::default())),
    };
    let client: CompletionsClient<Transport> = CompletionsClient::builder()
        .api_key(api_key.unwrap_or("unused").to_owned())
        .base_url(&settings.base_url)
        .http_headers(headers)
        .http_client(transport.clone())
        .build()
        .map_err(|_| Failure::InvalidSettings)?;
    let model = client.completion_model(settings.model.clone());

    let completion_request = model
        .completion_request(RigMessage::user(request.question.clone()))
        .preamble(settings.system_prompt.clone())
        .messages(history_messages(&request.history))
        .build();

    let mut response_stream = match model.stream(completion_request).await {
        Ok(stream) => stream,
        Err(error) => {
            return Err(transport
                .failure_now()
                .unwrap_or_else(|| classify_completion_error(&error)));
        }
    };

    let mut emitted_text = false;
    while let Some(item) = response_stream.next().await {
        match item {
            Ok(StreamedAssistantContent::Text(text)) => {
                if !text.text.is_empty() {
                    if !emitted_text && text.text.chars().any(|c| !c.is_whitespace()) {
                        emitted_text = true;
                    }
                    on_text(text.text);
                }
            }
            Ok(StreamedAssistantContent::ToolCall { .. })
            | Ok(StreamedAssistantContent::ToolCallDelta { .. }) => {
                return Err(transport.failure_now().unwrap_or(Failure::ToolsUnsupported));
            }
            Ok(StreamedAssistantContent::Reasoning(_))
            | Ok(StreamedAssistantContent::ReasoningDelta { .. })
            | Ok(StreamedAssistantContent::Final(_))
            | Ok(StreamedAssistantContent::Unknown(_)) => {}
            Err(error) => {
                return Err(transport
                    .failure_now()
                    .unwrap_or_else(|| classify_completion_error(&error)));
            }
        }
    }

    match transport.final_state() {
        SseState::Complete if emitted_text => Ok(()),
        SseState::Complete => Err(Failure::EmptyResponse),
        SseState::Failed(failure) => Err(failure),
        SseState::Active => Err(Failure::BrokenStream),
    }
}

// ============================================================================
// Rig HTTP adapter
// ============================================================================

#[derive(Debug)]
struct TransportSignal;

impl fmt::Display for TransportSignal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("agent transport stopped")
    }
}
impl std::error::Error for TransportSignal {}

fn boxed(error: impl std::error::Error + Send + Sync + 'static) -> http_client::Error {
    http_client::Error::Instance(Box::new(error))
}

#[derive(Clone)]
struct Transport {
    client: reqwest::Client,
    destination: String,
    keep_authorization: bool,
    state: Arc<Mutex<Exchange>>,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            client: reqwest::Client::default(),
            destination: String::new(),
            keep_authorization: false,
            state: Arc::new(Mutex::new(Exchange::default())),
        }
    }
}

impl fmt::Debug for Transport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AgentTransport")
    }
}

impl Transport {
    fn lock(&self) -> std::sync::MutexGuard<'_, Exchange> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_failure(&self, failure: Failure) {
        let mut exchange = self.lock();
        if exchange.failure.is_none() {
            exchange.failure = Some(failure);
        }
    }

    fn failure_now(&self) -> Option<Failure> {
        let exchange = self.lock();
        exchange.failure.or_else(|| match exchange.validator.state {
            SseState::Failed(failure) => Some(failure),
            _ => None,
        })
    }

    fn validator_state(&self) -> SseState {
        self.lock().validator.state
    }

    fn final_state(&self) -> SseState {
        match self.failure_now() {
            Some(failure) => SseState::Failed(failure),
            None => self.validator_state(),
        }
    }

    fn feed_chunk(&self, chunk: &[u8]) -> FeedOutcome {
        let mut exchange = self.lock();
        let outcome = exchange.validator.feed(chunk);
        if let SseState::Failed(failure) = outcome.state
            && exchange.failure.is_none()
        {
            exchange.failure = Some(failure);
        }
        outcome
    }

    fn end_of_input(&self) {
        let mut exchange = self.lock();
        let state = exchange.validator.finish_input();
        if let SseState::Failed(failure) = state
            && exchange.failure.is_none()
        {
            exchange.failure = Some(failure);
        }
    }

    /// Build the single outbound request. Runs once per call; anything that
    /// does not target the validated destination is refused before sending.
    fn prepare(
        &self,
        method: http_client::Method,
        uri: http_client::Uri,
        mut headers: HeaderMap,
        body: Bytes,
    ) -> http_client::Result<reqwest::Request> {
        let uri = uri.to_string();
        if self.destination.is_empty() || uri != self.destination {
            self.set_failure(Failure::InvalidSettings);
            return Err(boxed(TransportSignal));
        }
        // Rig's SSE source owns a reconnection state machine. The current
        // Chat Completions wrapper stops on the first error, but this
        // request-scoped guard guarantees that no later repoll of a cloned
        // transport can ever transmit the question a second time.
        {
            let mut exchange = self.lock();
            if exchange.request_sent {
                return Err(boxed(TransportSignal));
            }
            exchange.request_sent = true;
        }
        if !self.keep_authorization {
            headers.remove(reqwest::header::AUTHORIZATION);
        }
        headers.remove(reqwest::header::COOKIE);
        self.client
            .request(method, uri)
            .headers(headers)
            .body(body)
            .build()
            .map_err(|error| {
                self.set_failure(Failure::InvalidSettings);
                boxed(error)
            })
    }
}

impl HttpClientExt for Transport {
    // This client only supports streamed Chat Completions requests.
    fn send<T, U>(
        &self,
        _req: HttpRequest<T>,
    ) -> impl Future<Output = http_client::Result<HttpResponse<http_client::LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        self.set_failure(Failure::InvalidSettings);
        async move { Err(boxed(TransportSignal)) }
    }

    fn send_multipart<U>(
        &self,
        _req: HttpRequest<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<HttpResponse<http_client::LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        self.set_failure(Failure::InvalidSettings);
        async move { Err(boxed(TransportSignal)) }
    }

    fn send_streaming<T>(
        &self,
        req: HttpRequest<T>,
    ) -> impl Future<Output = http_client::Result<StreamingResponse>> + Send
    where
        T: Into<Bytes> + Send,
    {
        let transport = self.clone();
        let (parts, body) = req.into_parts();
        let body: Bytes = body.into();
        async move {
            let request = transport.prepare(parts.method, parts.uri, parts.headers, body)?;
            let mut response =
                tokio::time::timeout(RESPONSE_TIMEOUT, transport.client.execute(request))
                    .await
                    .map_err(|_| {
                        transport.set_failure(Failure::Timeout);
                        boxed(TransportSignal)
                    })?
                    .map_err(|error| {
                        transport.set_failure(classify_execute_error(&error));
                        boxed(error)
                    })?;

            let status = response.status().as_u16();
            if status != 200 {
                // Drain a bounded body before dropping the response so its
                // connection is closed cleanly instead of lingering in the
                // shared pool.
                let payload = read_bounded_json(&mut response).await;
                transport.set_failure(classify_status(status, payload.as_ref()));
                return Err(boxed(TransportSignal));
            }

            let event_stream = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"));
            if !event_stream {
                let payload = read_bounded_json(&mut response).await;
                let failure = if payload.as_ref().is_some_and(json_requests_tools) {
                    Failure::ToolsUnsupported
                } else {
                    Failure::BrokenStream
                };
                transport.set_failure(failure);
                return Err(boxed(TransportSignal));
            }

            let mut builder = HttpResponse::builder().status(StatusCode::OK);
            if let Some(headers) = builder.headers_mut() {
                *headers = response.headers().clone();
            }
            let guarded = guarded_stream(response.bytes_stream(), transport);
            let body: http_client::sse::BoxedStream = Box::pin(guarded);
            builder.body(body).map_err(http_client::Error::Protocol)
        }
    }
}

async fn read_bounded_json(response: &mut reqwest::Response) -> Option<Value> {
    // One absolute deadline covers the entire error body, so a trickling
    // server cannot extend the wait chunk by chunk.
    let body = tokio::time::timeout(ERROR_BODY_TIMEOUT, async {
        let mut body = Vec::new();
        while body.len() < ERROR_BODY_LIMIT {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    let remaining = ERROR_BODY_LIMIT - body.len();
                    if chunk.len() > remaining {
                        body.extend_from_slice(&chunk[..remaining]);
                        break;
                    }
                    body.extend_from_slice(&chunk);
                }
                _ => break,
            }
        }
        body
    })
    .await
    .ok()?;
    serde_json::from_slice(&body).ok()
}

fn classify_execute_error(error: &reqwest::Error) -> Failure {
    if error.is_timeout() {
        Failure::Timeout
    } else if error.is_connect() {
        Failure::Unreachable
    } else if error.is_redirect() {
        Failure::Redirect
    } else {
        Failure::BrokenStream
    }
}

fn classify_stream_error(error: &reqwest::Error) -> Failure {
    if error.is_timeout() {
        Failure::Timeout
    } else {
        Failure::BrokenStream
    }
}

fn classify_completion_error(error: &CompletionError) -> Failure {
    match error {
        CompletionError::HttpError(http_client::Error::InvalidStatusCode(status))
        | CompletionError::HttpError(http_client::Error::InvalidStatusCodeWithMessage(status, _)) => {
            classify_status(status.as_u16(), None)
        }
        CompletionError::HttpError(http_client::Error::InvalidContentType(_)) => {
            Failure::BrokenStream
        }
        CompletionError::ProviderResponse(_) => Failure::ServiceError,
        _ => Failure::BrokenStream,
    }
}

fn guarded_stream<S>(
    inner: S,
    transport: Transport,
) -> impl Stream<Item = http_client::Result<Bytes>> + Send
where
    S: Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
{
    // mode: 0 = reading, 1 = valid stream end, 2 = report a pending validation
    // error after the current chunk, 3 = finished.
    futures_util::stream::unfold(
        (Box::pin(inner), transport, 0u8),
        |(mut inner, transport, mode)| async move {
            match mode {
                1 => {
                    // Observed [DONE] and all accepted events were forwarded.
                    // Give hyper a brief chance to observe EOF so a keep-alive
                    // connection returns to the pool cleanly, then finish.
                    let _ = tokio::time::timeout(STREAM_FINISH_TIMEOUT, async {
                        while let Some(Ok(_)) = inner.next().await {}
                    })
                    .await;
                    transport.end_of_input();
                    None
                }
                2 => Some((Err(boxed(TransportSignal)), (inner, transport, 3))),
                3 => None,
                _ => match tokio::time::timeout(STREAM_IDLE_TIMEOUT, inner.next()).await {
                    Err(_) => {
                        transport.set_failure(Failure::Timeout);
                        Some((Err(boxed(TransportSignal)), (inner, transport, 3)))
                    }
                    Ok(None) => {
                        transport.end_of_input();
                        None
                    }
                    Ok(Some(Err(error))) => {
                        transport.set_failure(classify_stream_error(&error));
                        Some((Err(boxed(error)), (inner, transport, 3)))
                    }
                    Ok(Some(Ok(chunk))) => {
                        let outcome = transport.feed_chunk(&chunk);
                        let forward = outcome.forward.min(chunk.len());
                        match outcome.state {
                            SseState::Active => Some((Ok(chunk), (inner, transport, 0))),
                            SseState::Complete => {
                                if forward == 0 {
                                    transport.end_of_input();
                                    None
                                } else if forward == chunk.len() {
                                    Some((Ok(chunk), (inner, transport, 1)))
                                } else {
                                    Some((Ok(chunk.slice(..forward)), (inner, transport, 1)))
                                }
                            }
                            SseState::Failed(failure) => {
                                // Forward only complete valid events that
                                // preceded the failing event, then report the
                                // failure on the next poll. Bytes belonging to
                                // the failing event and anything after it are
                                // dropped.
                                transport.set_failure(failure);
                                if forward == 0 {
                                    Some((Err(boxed(TransportSignal)), (inner, transport, 3)))
                                } else if forward == chunk.len() {
                                    Some((Ok(chunk), (inner, transport, 2)))
                                } else {
                                    Some((Ok(chunk.slice(..forward)), (inner, transport, 2)))
                                }
                            }
                        }
                    }
                },
            }
        },
    )
}

// ============================================================================
// Raw SSE validation
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish {
    Stop,
    Tools,
    Length,
    ContentFilter,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SseState {
    Active,
    Complete,
    Failed(Failure),
}

/// Result of feeding one network chunk to the validator. `forward` is the
/// number of bytes from the start of that chunk that belong to valid events
/// preceding a terminal outcome (or all bytes while still active).
#[derive(Clone, Copy, Debug)]
struct FeedOutcome {
    state: SseState,
    forward: usize,
}

#[derive(Default)]
struct Exchange {
    validator: SseValidator,
    failure: Option<Failure>,
    request_sent: bool,
}

struct SseValidator {
    line: Vec<u8>,
    data: Vec<String>,
    data_len: usize,
    finish: Option<Finish>,
    state: SseState,
    offset: usize,
    event_start: usize,
}

impl Default for SseValidator {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            data_len: 0,
            finish: None,
            state: SseState::Active,
            offset: 0,
            event_start: 0,
        }
    }
}

impl SseValidator {
    fn is_terminal(&self) -> bool {
        !matches!(self.state, SseState::Active)
    }

    fn fail(&mut self, failure: Failure) {
        self.state = SseState::Failed(failure);
    }

    /// Consume bytes as SSE lines and validate each dispatched event. The
    /// returned `forward` boundary lets the adapter pass on only bytes that
    /// precede the event that ended validation, so Rig can still render
    /// earlier text fragments without seeing the rejected event.
    fn feed(&mut self, chunk: &[u8]) -> FeedOutcome {
        let chunk_start = self.offset;
        let mut cursor = 0usize;
        while !self.is_terminal() {
            let Some(relative) = chunk[cursor..].iter().position(|&byte| byte == b'\n') else {
                break;
            };
            let newline = cursor + relative;
            self.line.extend_from_slice(&chunk[cursor..newline]);
            if self.line.len() > MAX_SSE_LINE {
                self.fail(Failure::BrokenStream);
                break;
            }
            let mut line = std::mem::take(&mut self.line);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let blank = line.is_empty();
            match String::from_utf8(line) {
                Ok(text) => self.process_line(&text),
                Err(_) => self.fail(Failure::BrokenStream),
            }
            cursor = newline + 1;
            if self.is_terminal() {
                break;
            }
            if blank {
                self.event_start = chunk_start + cursor;
            }
        }

        if matches!(self.state, SseState::Active) && cursor < chunk.len() {
            self.line.extend_from_slice(&chunk[cursor..]);
            if self.line.len() > MAX_SSE_LINE {
                self.fail(Failure::BrokenStream);
            }
        }

        let forward = match self.state {
            SseState::Active => chunk.len(),
            SseState::Complete => cursor.min(chunk.len()),
            SseState::Failed(_) => self
                .event_start
                .saturating_sub(chunk_start)
                .min(chunk.len()),
        };
        self.offset = chunk_start + chunk.len();
        FeedOutcome {
            state: self.state,
            forward,
        }
    }

    /// Flush the trailing line/event and require `[DONE]` to have been seen.
    fn finish_input(&mut self) -> SseState {
        if self.is_terminal() {
            return self.state;
        }
        if !self.line.is_empty() {
            let mut line = std::mem::take(&mut self.line);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            match String::from_utf8(line) {
                Ok(text) => self.process_line(&text),
                Err(_) => self.fail(Failure::BrokenStream),
            }
        }
        if !self.is_terminal() && !self.data.is_empty() {
            self.dispatch();
        }
        if !self.is_terminal() {
            self.fail(Failure::BrokenStream);
        }
        self.state
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() {
            self.dispatch();
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        if field == "data" {
            self.data_len = self.data_len.saturating_add(value.len());
            if self.data_len > MAX_SSE_LINE {
                self.fail(Failure::BrokenStream);
                return;
            }
            self.data.push(value.to_owned());
        }
    }

    fn dispatch(&mut self) {
        if self.data.is_empty() {
            return;
        }
        let lines = std::mem::take(&mut self.data);
        self.data_len = 0;
        let data = if lines.len() == 1 {
            lines.into_iter().next().unwrap_or_default()
        } else {
            lines.join("\n")
        };
        self.process_data(&data);
    }

    fn process_data(&mut self, data: &str) {
        if self.is_terminal() {
            return;
        }
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            self.state = match self.finish {
                Some(Finish::Stop) => SseState::Complete,
                Some(Finish::Tools) => SseState::Failed(Failure::ToolsUnsupported),
                Some(_) => SseState::Failed(Failure::IncompleteResponse),
                None => SseState::Failed(Failure::BrokenStream),
            };
            return;
        }

        let value: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => {
                self.fail(Failure::BrokenStream);
                return;
            }
        };
        let Some(object) = value.as_object() else {
            self.fail(Failure::BrokenStream);
            return;
        };
        if is_error_envelope(&value) {
            self.fail(classify_error_payload(&value));
            return;
        }
        let Some(choices) = object.get("choices").and_then(Value::as_array) else {
            self.fail(Failure::BrokenStream);
            return;
        };
        let Some(choice) = choices.first() else {
            // Usage-only trailing chunks have an empty choices array.
            return;
        };
        let Some(choice) = choice.as_object() else {
            self.fail(Failure::BrokenStream);
            return;
        };
        let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
            self.fail(Failure::BrokenStream);
            return;
        };
        let tool_requested = delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
            || delta.get("function_call").is_some_and(Value::is_object);
        if tool_requested {
            self.fail(Failure::ToolsUnsupported);
            return;
        }
        let has_content = match delta.get("content") {
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(parts)) => !parts.is_empty(),
            _ => false,
        };
        if has_content && self.finish.is_some() {
            self.fail(Failure::BrokenStream);
            return;
        }

        let finish = match choice.get("finish_reason") {
            None | Some(Value::Null) => None,
            Some(Value::String(reason)) => Some(match reason.as_str() {
                "stop" => Finish::Stop,
                "tool_calls" | "function_call" => Finish::Tools,
                "length" => Finish::Length,
                "content_filter" => Finish::ContentFilter,
                _ => Finish::Unknown,
            }),
            Some(_) => {
                self.fail(Failure::BrokenStream);
                return;
            }
        };
        if let Some(finish) = finish {
            if let Some(existing) = self.finish {
                if existing != finish {
                    self.fail(Failure::BrokenStream);
                    return;
                }
            } else {
                self.finish = Some(finish);
            }
            match finish {
                Finish::Tools => self.fail(Failure::ToolsUnsupported),
                Finish::Length | Finish::ContentFilter | Finish::Unknown => {
                    self.fail(Failure::IncompleteResponse);
                }
                Finish::Stop => {}
            }
        }
    }
}

fn is_error_envelope(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(error) = object.get("error") else {
        return false;
    };
    if object.contains_key("choices") {
        return false;
    }
    error.is_object()
        || error
            .as_str()
            .is_some_and(|message| !message.trim().is_empty())
}

fn json_requests_tools(value: &Value) -> bool {
    if value.get("function_call").is_some_and(Value::is_object)
        || value
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
    {
        return true;
    }
    let Some(choices) = value.get("choices").and_then(Value::as_array) else {
        return false;
    };
    let has_tools = |container: &Value| {
        container
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
            || container.get("function_call").is_some_and(Value::is_object)
    };
    choices.iter().any(|choice| {
        choice.get("message").is_some_and(has_tools) || choice.get("delta").is_some_and(has_tools)
    })
}

fn classify_status(status: u16, payload: Option<&Value>) -> Failure {
    match status {
        200..=299 => Failure::BrokenStream,
        300..=399 => Failure::Redirect,
        400 | 409 | 422 => match payload {
            Some(payload) => match classify_error_payload(payload) {
                Failure::ServiceError => Failure::RequestRejected,
                specific => specific,
            },
            None => Failure::RequestRejected,
        },
        401 => Failure::Unauthorized,
        403 => Failure::Forbidden,
        404 => match payload {
            Some(payload) if classify_error_payload(payload) == Failure::ModelNotFound => {
                Failure::ModelNotFound
            }
            _ => Failure::EndpointNotFound,
        },
        408 => Failure::Timeout,
        413 => Failure::ContextOverflow,
        429 => Failure::RateLimited,
        504 => Failure::Timeout,
        500..=599 => Failure::ServiceError,
        _ => Failure::RequestRejected,
    }
}

fn classify_error_payload(value: &Value) -> Failure {
    let error = value.get("error");
    let object = error
        .and_then(Value::as_object)
        .or_else(|| value.as_object());
    let code = object
        .and_then(|object| object.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kind = object
        .and_then(|object| object.get("type"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let message = match error {
        Some(Value::String(message)) => message.clone(),
        _ => object
            .and_then(|object| object.get("message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
    .to_ascii_lowercase();

    let tagged = |needle: &str| code.contains(needle) || kind.contains(needle);

    if tagged("context_length")
        || tagged("context_window")
        || tagged("context_overflow")
        || tagged("token_limit")
        || message.contains("context length")
        || message.contains("context_length")
        || message.contains("context window")
        || message.contains("context_window")
        || message.contains("context size")
        || message.contains("maximum context")
        || message.contains("max context")
        || message.contains("too many tokens")
        || message.contains("token limit")
        || message.contains("tokens limit")
        || message.contains("prompt is too long")
        || message.contains("input is too long")
        || message.contains("reduce the length of the messages")
        || message.contains("exceeds the context")
    {
        return Failure::ContextOverflow;
    }
    if tagged("rate_limit")
        || tagged("too_many_requests")
        || message.contains("rate limit")
        || message.contains("too many requests")
    {
        return Failure::RateLimited;
    }
    if tagged("model_not_found")
        || tagged("unknown_model")
        || tagged("invalid_model")
        || tagged("model_does_not_exist")
        || (message.contains("model")
            && (message.contains("not found")
                || message.contains("does not exist")
                || message.contains("unknown")
                || message.contains("no such")
                || message.contains("not available")
                || message.contains("not supported")))
    {
        return Failure::ModelNotFound;
    }
    if tagged("invalid_api_key")
        || tagged("authentication")
        || tagged("unauthorized")
        || tagged("invalid_auth")
        || message.contains("invalid api key")
        || message.contains("incorrect api key")
        || message.contains("api key not valid")
        || message.contains("invalid authentication")
        || message.contains("unauthorized")
    {
        return Failure::Unauthorized;
    }
    if tagged("permission") || tagged("forbidden") || message.contains("permission denied") {
        return Failure::Forbidden;
    }
    Failure::ServiceError
}

#[cfg(test)]
mod tests;
