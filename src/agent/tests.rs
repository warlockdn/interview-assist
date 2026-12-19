use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use async_channel::{Receiver, unbounded};
use rig_core::http_client::Request as HttpRequest;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

#[derive(Clone)]
struct Recorded {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    json: Value,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Keep finished fixtures' listeners bound until the test process exits. The
/// app intentionally shares one pooled HTTP client; if the OS immediately
/// recycled a closed fixture's ephemeral port for a new fixture, an idle
/// connection for the old destination could collide with the new one and make
/// tests flaky. Reserving each fixture's port avoids that cross-test coupling.
static RESERVED_LISTENERS: Mutex<Vec<TcpListener>> = Mutex::new(Vec::new());

struct Fixture {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
    shutdown: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl Fixture {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&Recorded, usize, &mut TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let addr = listener.local_addr().expect("fixture address");
        let requests = Arc::new(Mutex::new(Vec::<Recorded>::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(handler);
        let accept = {
            let requests = requests.clone();
            let shutdown = shutdown.clone();
            thread::spawn(move || {
                let mut index = 0usize;
                while !shutdown.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // Accepted sockets can inherit the listener's nonblocking mode.
                            stream
                                .set_nonblocking(false)
                                .expect("blocking fixture stream");
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let requests = requests.clone();
                            let handler = handler.clone();
                            let current = index;
                            index += 1;
                            thread::spawn(move || {
                                let Some(record) = read_request(&stream) else {
                                    return;
                                };
                                requests
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .push(record.clone());
                                let mut stream = stream;
                                handler(&record, current, &mut stream);
                            });
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
                RESERVED_LISTENERS
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(listener);
            })
        };
        Self {
            addr,
            requests,
            shutdown,
            accept: Some(accept),
        }
    }

    fn root(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    async fn settle(&self) -> Vec<Recorded> {
        // Give the accept thread time to record a request that arrived right as
        // the client side finished (for example after an early error).
        tokio::time::sleep(Duration::from_millis(25)).await;
        self.requests()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &TcpStream) -> Option<Recorded> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut fields = request_line.split_whitespace();
    let method = fields.next()?.to_owned();
    let target = fields.next()?.to_owned();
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
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Some(Recorded {
        method,
        target,
        headers,
        json,
    })
}

fn write_headers(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)]) {
    let mut response = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn sse_start(stream: &mut TcpStream) {
    write_headers(
        stream,
        "200 OK",
        &[
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
            ("Connection", "close"),
        ],
    );
}

fn sse_chunk(stream: &mut TcpStream, delta: Value, finish_reason: Option<&str>) {
    let chunk = json!({
        "id": "chatcmpl-fixture",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "probe-model",
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    });
    let _ = write!(stream, "data: {chunk}\n\n");
    let _ = stream.flush();
}

fn sse_text(stream: &mut TcpStream, text: &str) {
    sse_chunk(stream, json!({ "content": text }), None);
}

fn sse_done(stream: &mut TcpStream) {
    let _ = stream.write_all(b"data: [DONE]\n\n");
    let _ = stream.flush();
}

fn sse_reply(stream: &mut TcpStream, text: &str) {
    sse_start(stream);
    sse_chunk(
        stream,
        json!({ "role": "assistant", "content": text }),
        None,
    );
    sse_chunk(stream, json!({}), Some("stop"));
    sse_done(stream);
}

fn settings_for(fixture: &Fixture, prefix: &str, session_header: &str) -> AgentSettings {
    AgentSettings::validated(
        &format!("{}{}", fixture.root(), prefix),
        "probe-model",
        "You are a concise interview assistant.",
        session_header,
    )
    .expect("valid test settings")
}

fn request_for(
    settings: AgentSettings,
    session_id: Uuid,
    api_key: Option<&str>,
    history: &[(&str, &str)],
    question: &str,
) -> Request {
    Request {
        settings,
        api_key: api_key.map(str::to_owned),
        session_id,
        history: history
            .iter()
            .map(|(question, answer)| ((*question).to_owned(), (*answer).to_owned()))
            .collect(),
        question: question.to_owned(),
    }
}

fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    }
}

fn outgoing_messages(record: &Recorded) -> Vec<(String, String)> {
    record.json["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .map(|message| {
            (
                message["role"].as_str().unwrap_or_default().to_owned(),
                message_text(message),
            )
        })
        .collect()
}

#[test]
fn settings_are_canonical_and_reject_unsafe_destinations_and_headers() {
    let settings = AgentSettings::validated(
        "  https://api.example.com/gateway/v1///  ",
        "  gpt-4o-mini  ",
        "Keep answers short.\nNo code.",
        "  X-Session-Id  ",
    )
    .unwrap();
    assert_eq!(settings.base_url, "https://api.example.com/gateway/v1");
    assert_eq!(settings.model, "  gpt-4o-mini  ");
    assert_eq!(settings.system_prompt, "Keep answers short.\nNo code.");
    assert_eq!(settings.session_header.as_deref(), Some("x-session-id"));
    assert_eq!(
        settings.destination(),
        "https://api.example.com/gateway/v1/chat/completions"
    );

    for (input, base, destination) in [
        (
            "https://api.example.com/gateway/v1/chat/completions/",
            "https://api.example.com/gateway/v1",
            "https://api.example.com/gateway/v1/chat/completions",
        ),
        (
            "https://api.example.com/chat/completions",
            "https://api.example.com",
            "https://api.example.com/chat/completions",
        ),
        (
            "https://api.example.com/",
            "https://api.example.com",
            "https://api.example.com/chat/completions",
        ),
        (
            "http://127.0.0.1:8080/v1/",
            "http://127.0.0.1:8080/v1",
            "http://127.0.0.1:8080/v1/chat/completions",
        ),
        (
            "http://localhost:9000/",
            "http://localhost:9000",
            "http://localhost:9000/chat/completions",
        ),
        (
            "http://[::1]:9000/gateway",
            "http://[::1]:9000/gateway",
            "http://[::1]:9000/gateway/chat/completions",
        ),
        (
            // A host named "chat" must not be mistaken for a route suffix.
            "https://chat/completions",
            "https://chat/completions",
            "https://chat/completions/chat/completions",
        ),
    ] {
        let parsed = AgentSettings::validated(input, "model", "", "").unwrap();
        assert_eq!(parsed.base_url, base, "{input}");
        assert_eq!(parsed.destination(), destination, "{input}");
        assert_eq!(parsed.session_header, None);
    }

    for (url, model, header) in [
        ("", "model", ""),
        ("not a url", "model", ""),
        ("ftp://example.com/v1", "model", ""),
        ("http://api.example.com/v1", "model", ""),
        ("http://localhost.evil.example/v1", "model", ""),
        ("http://0.0.0.0:8080/v1", "model", ""),
        ("https://user:password@api.example.com/v1", "model", ""),
        ("https://api.example.com/v1?key=value", "model", ""),
        ("https://api.example.com/v1#fragment", "model", ""),
        ("https://api.example.com/v 1", "model", ""),
        ("https://api.example.com/v1", "   ", ""),
        ("https://api.example.com/v1", "model\n", ""),
        ("https://api.example.com/v1", "model", "Authorization"),
        ("https://api.example.com/v1", "model", "Session-Id"),
        ("https://api.example.com/v1", "model", "X-"),
        ("https://api.example.com/v1", "model", "X-Bad Header"),
        ("https://api.example.com/v1", "model", "X-Ünicode"),
        ("https://api.example.com/v1", "model", "X-Api-Key"),
        ("https://api.example.com/v1", "model", "X-Auth-Token"),
        ("https://api.example.com/v1", "model", "X-Auth-Token"),
        ("https://api.example.com/v1", "model", "X-Session-Token"),
        ("https://api.example.com/v1", "model", "X-Forwarded-For"),
        (
            "https://api.example.com/v1",
            "model",
            "X-Proxy-Authorization",
        ),
        ("https://api.example.com/v1", "model", "X-Client-Secret"),
        ("https://api.example.com/v1", "model", "X-Cookie"),
    ] {
        assert!(
            AgentSettings::validated(url, model, "prompt", header).is_err(),
            "expected rejection for url={url:?} model={model:?} header={header:?}"
        );
    }

    let custom = AgentSettings::validated(
        "https://api.example.com/v1",
        "probe-model",
        "prompt",
        "X-Custom-Session",
    )
    .unwrap();
    assert_eq!(custom.session_header.as_deref(), Some("x-custom-session"));

    let encoded = serde_json::to_value(&settings).unwrap();
    assert_eq!(encoded["base_url"], "https://api.example.com/gateway/v1");
    assert_eq!(encoded["model"], "  gpt-4o-mini  ");
    assert_eq!(encoded["session_header"], "x-session-id");
    let decoded: AgentSettings = serde_json::from_value(encoded).unwrap();
    assert!(decoded == settings);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_incrementally_and_sends_exact_ordered_chat_completions_request() {
    let fixture = Fixture::start(|_, _, stream| {
        sse_start(stream);
        sse_chunk(
            stream,
            json!({ "role": "assistant", "content": "Queues " }),
            None,
        );
        thread::sleep(Duration::from_millis(250));
        sse_chunk(stream, json!({ "content": "deduplicate." }), None);
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    });
    let settings = AgentSettings::validated(
        &format!("{}/gateway/v1/chat/completions/", fixture.root()),
        "probe-model",
        "System prompt.",
        "X-Session-Id",
    )
    .unwrap();
    let session = Uuid::new_v4();
    let request = request_for(
        settings,
        session,
        Some("sk-test-secret"),
        &[(
            "How should a queue consumer handle duplicate deliveries?",
            "Deduplicate by message ID.",
        )],
        "What if the worker crashes after writing to the database?",
    );
    let (sender, receiver) = unbounded::<(String, Instant)>();
    let task = tokio::spawn(stream(request, move |text| {
        let _ = sender.try_send((text, Instant::now()));
    }));

    let first = receiver.recv().await.expect("first fragment");
    assert_eq!(first.0, "Queues ");
    assert!(
        receiver.try_recv().is_err(),
        "second fragment should not have arrived while the server delays it"
    );
    let second = receiver.recv().await.expect("second fragment");
    assert_eq!(second.0, "deduplicate.");
    assert!(
        second.1.duration_since(first.1) >= Duration::from_millis(120),
        "first fragment should be delivered before the delayed second one"
    );
    assert!(receiver.recv().await.is_err());
    assert_eq!(task.await.unwrap(), Ok(()));

    let requests = fixture.settle().await;
    assert_eq!(
        requests.len(),
        1,
        "one turn must produce exactly one request"
    );
    let recorded = &requests[0];
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.target, "/gateway/v1/chat/completions");
    assert_eq!(
        recorded.header("authorization"),
        Some("Bearer sk-test-secret")
    );
    assert_eq!(
        recorded.header("x-session-id"),
        Some(session.to_string().as_str())
    );
    assert_eq!(recorded.header("content-type"), Some("application/json"));
    assert!(
        recorded
            .header("accept")
            .is_some_and(|value| value.contains("text/event-stream"))
    );
    assert_eq!(recorded.json["model"], "probe-model");
    assert_eq!(recorded.json["stream"], json!(true));
    assert!(recorded.json.get("tools").is_none());
    let messages = outgoing_messages(recorded);
    assert_eq!(
        messages,
        vec![
            ("system".to_owned(), "System prompt.".to_owned()),
            (
                "user".to_owned(),
                "How should a queue consumer handle duplicate deliveries?".to_owned()
            ),
            (
                "assistant".to_owned(),
                "Deduplicate by message ID.".to_owned()
            ),
            (
                "user".to_owned(),
                "What if the worker crashes after writing to the database?".to_owned()
            ),
        ]
    );
    assert_eq!(
        messages
            .iter()
            .filter(|(_, text)| text == "What if the worker crashes after writing to the database?")
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sends_an_empty_system_prompt_once_and_ignores_whitespace_only_answers() {
    let fixture = Fixture::start(|_, _, stream| {
        sse_start(stream);
        sse_text(stream, "  \n\t ");
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    });
    let settings = AgentSettings::validated(&fixture.root(), "probe-model", "", "").unwrap();
    let (sender, receiver) = unbounded::<String>();
    let result = stream(
        request_for(settings, Uuid::new_v4(), None, &[], "synthetic question"),
        move |text| {
            let _ = sender.try_send(text);
        },
    )
    .await;
    assert_eq!(result, Err(Failure::EmptyResponse));
    assert_eq!(drain(&receiver), ["  \n\t "]);

    let requests = fixture.settle().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        outgoing_messages(&requests[0]),
        vec![
            ("system".to_owned(), String::new()),
            ("user".to_owned(), "synthetic question".to_owned()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preserves_fragments_that_share_a_chunk_with_a_failing_event() {
    // Valid text and a tool request delivered in the same server write.
    let (texts, result, requests) = sse_case(|stream| {
        let text = json!({
            "choices": [{ "index": 0, "delta": { "content": "Before tool " }, "finish_reason": null }],
        });
        let tool = json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_coalesced",
                        "type": "function",
                        "function": { "name": "run_local", "arguments": "{\"secret\":\"SENSITIVE\"}" },
                    }],
                },
                "finish_reason": null,
            }],
        });
        let combined = format!("data: {text}\n\ndata: {tool}\n\n");
        let _ = stream.write_all(combined.as_bytes());
        let _ = stream.flush();
    })
    .await;
    assert_eq!(result, Err(Failure::ToolsUnsupported));
    assert_eq!(texts, ["Before tool "]);
    assert_eq!(requests.len(), 1);

    // Valid text and a context-overflow error event delivered in one write.
    let (texts, result, requests) = sse_case(|stream| {
        let text = json!({
            "choices": [{ "index": 0, "delta": { "content": "Before error " }, "finish_reason": null }],
        });
        let error = json!({
            "error": {
                "message": "SENSITIVE context length exceeded",
                "type": "invalid_request_error",
                "code": "context_length_exceeded",
            },
        });
        let combined = format!("data: {text}\n\ndata: {error}\n\n");
        let _ = stream.write_all(combined.as_bytes());
        let _ = stream.flush();
    })
    .await;
    assert_eq!(result, Err(Failure::ContextOverflow));
    assert_eq!(texts, ["Before error "]);
    assert_eq!(requests.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transport_allows_only_one_request_per_turn_even_across_clones() {
    let fixture = Fixture::start(|_, _, stream| sse_reply(stream, "ok"));
    let destination = format!("{}/chat/completions", fixture.root());
    let transport = Transport {
        client: shared_http_client().unwrap(),
        destination: destination.clone(),
        keep_authorization: false,
        state: Arc::new(Mutex::new(Exchange::default())),
    };
    let build = || {
        HttpRequest::post(destination.clone())
            .body(Vec::<u8>::new())
            .expect("request")
    };
    let first = transport.send_streaming(build()).await;
    assert!(first.is_ok());
    assert!(transport.send_streaming(build()).await.is_err());
    assert!(transport.clone().send_streaming(build()).await.is_err());
    drop(first);
    assert_eq!(fixture.settle().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omits_authorization_without_a_key_and_scopes_session_header_to_each_request() {
    let fixture = Fixture::start(|_, _, stream| sse_reply(stream, "ok"));
    let settings = settings_for(&fixture, "/gateway/v1", "X-Session-Id");
    let first_id = Uuid::new_v4();
    let second_id = Uuid::new_v4();
    assert_eq!(
        stream(
            request_for(settings.clone(), first_id, None, &[], "first question"),
            |_| {}
        )
        .await,
        Ok(())
    );
    assert_eq!(
        stream(
            request_for(settings, second_id, None, &[], "second question"),
            |_| {}
        )
        .await,
        Ok(())
    );

    let flat_settings = settings_for(&fixture, "/gateway/v1", "");
    let third_id = Uuid::new_v4();
    assert_eq!(
        stream(
            request_for(flat_settings, third_id, None, &[], "third question"),
            |_| {}
        )
        .await,
        Ok(())
    );

    let requests = fixture.settle().await;
    assert_eq!(requests.len(), 3);
    for recorded in &requests {
        assert_eq!(recorded.target, "/gateway/v1/chat/completions");
        assert_eq!(recorded.header("authorization"), None);
        assert_eq!(recorded.json["stream"], json!(true));
        assert_eq!(
            outgoing_messages(recorded),
            vec![
                (
                    "system".to_owned(),
                    "You are a concise interview assistant.".to_owned()
                ),
                (
                    "user".to_owned(),
                    recorded.json["messages"][1]["content"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                ),
            ]
        );
    }
    assert_eq!(
        requests[0].header("x-session-id"),
        Some(first_id.to_string().as_str())
    );
    assert_eq!(
        requests[1].header("x-session-id"),
        Some(second_id.to_string().as_str())
    );
    assert_ne!(
        requests[0].header("x-session-id"),
        requests[1].header("x-session-id")
    );
    assert_eq!(requests[2].header("x-session-id"), None);
}

async fn response_case(
    status: &'static str,
    headers: &'static [(&'static str, &'static str)],
    body: &'static str,
) -> (Result<(), Failure>, Vec<Recorded>) {
    let fixture = Fixture::start(move |_, _, stream| {
        let length = body.len().to_string();
        let mut headers = headers.to_vec();
        headers.push(("Content-Length", &length));
        write_headers(stream, status, &headers);
        stream
            .write_all(body.as_bytes())
            .expect("write fixture body");
        stream.flush().expect("flush fixture body");
    });
    let settings = settings_for(&fixture, "/v1", "");
    let result = stream(
        request_for(
            settings,
            Uuid::new_v4(),
            Some("sk-live-SENSITIVE"),
            &[],
            "probe",
        ),
        |_| {},
    )
    .await;
    let requests = fixture.settle().await;
    (result, requests)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classifies_http_and_redirect_failures_without_leaking_payloads_or_replaying() {
    let json_header: &'static [(&'static str, &'static str)] = &[
        ("Content-Type", "application/json"),
        ("Connection", "close"),
    ];

    let cases = vec![
        (
            "401 Unauthorized",
            json_header,
            r#"{"error":{"message":"Incorrect API key provided: sk-live-SENSITIVE","type":"invalid_request_error"}}"#,
            Failure::Unauthorized,
        ),
        (
            "403 Forbidden",
            json_header,
            r#"{"error":{"message":"SENSITIVE model access denied"}}"#,
            Failure::Forbidden,
        ),
        (
            "404 Not Found",
            json_header,
            r#"{"error":{"message":"SENSITIVE route missing"}}"#,
            Failure::EndpointNotFound,
        ),
        (
            "404 Not Found",
            json_header,
            r#"{"error":{"message":"The model probe-model does not exist","type":"invalid_request_error","code":"model_not_found"}}"#,
            Failure::ModelNotFound,
        ),
        (
            "429 Too Many Requests",
            json_header,
            r#"{"error":{"message":"SENSITIVE slow down"}}"#,
            Failure::RateLimited,
        ),
        (
            "500 Internal Server Error",
            json_header,
            "SENSITIVE",
            Failure::ServiceError,
        ),
        (
            "503 Service Unavailable",
            json_header,
            "",
            Failure::ServiceError,
        ),
        ("408 Request Timeout", json_header, "", Failure::Timeout),
        (
            "400 Bad Request",
            json_header,
            r#"{"error":{"message":"SENSITIVE malformed field"}}"#,
            Failure::RequestRejected,
        ),
        (
            "400 Bad Request",
            json_header,
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens SENSITIVE","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
            Failure::ContextOverflow,
        ),
        (
            "400 Bad Request",
            json_header,
            r#"{"error":{"message":"SENSITIVE prompt is too long for this model"}}"#,
            Failure::ContextOverflow,
        ),
        (
            "413 Payload Too Large",
            json_header,
            "SENSITIVE",
            Failure::ContextOverflow,
        ),
        (
            "302 Found",
            &[
                ("Location", "http://127.0.0.1:9/redirected"),
                ("Connection", "close"),
            ],
            "",
            Failure::Redirect,
        ),
        (
            "200 OK",
            &[
                ("Content-Type", "application/json"),
                ("Connection", "close"),
            ],
            r#"{"id":"chatcmpl","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"Not streamed SENSITIVE"},"finish_reason":"stop"}]}"#,
            Failure::BrokenStream,
        ),
    ];

    for (status, headers, body, expected) in cases {
        let (result, requests) = response_case(status, headers, body).await;
        assert_eq!(
            result,
            Err(expected),
            "status {status}, recorded {} requests",
            requests.len()
        );
        assert_eq!(
            requests.len(),
            1,
            "no retry, replay or redirect must happen for {status}"
        );
        let advice = expected.message();
        assert!(!advice.is_empty());
        assert!(!advice.contains("SENSITIVE"));
        assert!(!advice.contains("sk-live"));
    }
}

async fn sse_case<F>(script: F) -> (Vec<String>, Result<(), Failure>, Vec<Recorded>)
where
    F: Fn(&mut TcpStream) + Send + Sync + 'static,
{
    let fixture = Fixture::start(move |_, _, stream| {
        sse_start(stream);
        script(stream);
    });
    let settings = settings_for(&fixture, "/v1", "");
    let (sender, receiver) = unbounded::<String>();
    let result = stream(
        request_for(settings, Uuid::new_v4(), Some("sk-test"), &[], "probe"),
        move |text| {
            let _ = sender.try_send(text);
        },
    )
    .await;
    let requests = fixture.settle().await;
    let mut texts = Vec::new();
    while let Ok(text) = receiver.try_recv() {
        texts.push(text);
    }
    (texts, result, requests)
}

fn drain(receiver: &Receiver<String>) -> Vec<String> {
    let mut texts = Vec::new();
    while let Ok(text) = receiver.try_recv() {
        texts.push(text);
    }
    texts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_truncated_malformed_and_incomplete_streams_with_one_request() {
    // A complete reference stream succeeds.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Complete answer.");
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(texts, ["Complete answer."]);
    assert_eq!(requests.len(), 1);

    // Standard Ollama-style tail: finish chunk, usage-only chunk with an empty
    // choices array, then [DONE].
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Hello ");
        sse_text(stream, "Ollama.");
        sse_chunk(stream, json!({}), Some("stop"));
        let usage = json!({
            "id": "chatcmpl-ollama",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "probe-model",
            "system_fingerprint": "fp_ollama",
            "choices": [],
            "usage": { "prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15 },
        });
        let _ = write!(stream, "data: {usage}\n\n");
        let _ = stream.flush();
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(texts, ["Hello ", "Ollama."]);
    assert_eq!(requests.len(), 1);

    // Partial JSON line followed by EOF.
    let (texts, result, requests) = sse_case(|stream| {
        let _ = stream.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"Half");
        let _ = stream.flush();
    })
    .await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);

    // Clean EOF after finish_reason but before the [DONE] terminator.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Partial");
        sse_chunk(stream, json!({}), Some("stop"));
    })
    .await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert_eq!(texts, ["Partial"]);
    assert_eq!(requests.len(), 1);

    // [DONE] without any finish_reason.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Partial");
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert_eq!(texts, ["Partial"]);
    assert_eq!(requests.len(), 1);

    // Malformed JSON event.
    let (texts, result, requests) = sse_case(|stream| {
        let _ = stream.write_all(b"data: {not-json}\n\n");
        let _ = stream.flush();
        sse_text(stream, "Never shown");
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);

    // Transport body error: the server announces more bytes than it sends and
    // closes the connection. Rig's SSE source has retry machinery; the adapter
    // must surface the failure without replaying the request.
    let fixture = Fixture::start(|_, _, stream| {
        write_headers(
            stream,
            "200 OK",
            &[
                ("Content-Type", "text/event-stream"),
                ("Content-Length", "5000"),
                ("Connection", "close"),
            ],
        );
        sse_text(stream, "Before reset");
        thread::sleep(Duration::from_millis(30));
    });
    let settings = settings_for(&fixture, "/v1", "");
    let (sender, receiver) = unbounded::<String>();
    let result = stream(
        request_for(settings, Uuid::new_v4(), Some("sk-test"), &[], "probe"),
        move |text| {
            let _ = sender.try_send(text);
        },
    )
    .await;
    let requests = fixture.settle().await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert_eq!(drain(&receiver), ["Before reset"]);
    assert_eq!(requests.len(), 1, "a broken body must not trigger a retry");

    // Finish without any text is an empty response, not a success.
    let (texts, result, requests) = sse_case(|stream| {
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::EmptyResponse));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);

    // Length-limited finish surfaces as incomplete rather than success.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Cut off");
        sse_chunk(stream, json!({}), Some("length"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::IncompleteResponse));
    assert_eq!(texts, ["Cut off"]);
    assert_eq!(requests.len(), 1);

    // Content after finish_reason is a protocol error.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "One");
        sse_chunk(stream, json!({}), Some("stop"));
        sse_text(stream, "Two");
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::BrokenStream));
    assert_eq!(texts, ["One"]);
    assert_eq!(requests.len(), 1);

    // Mid-stream error event is classified from its code, and its message is
    // never surfaced.
    let (texts, result, requests) = sse_case(|stream| {
        sse_text(stream, "Some");
        let event = json!({
            "error": {
                "message": "SENSITIVE maximum context length exceeded",
                "type": "invalid_request_error",
                "code": "context_length_exceeded",
            }
        });
        let _ = write!(stream, "data: {event}\n\n");
        let _ = stream.flush();
    })
    .await;
    assert_eq!(result, Err(Failure::ContextOverflow));
    assert_eq!(texts, ["Some"]);
    assert_eq!(requests.len(), 1);
    assert!(!Failure::ContextOverflow.message().contains("SENSITIVE"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shows_text_but_hides_reasoning_deltas() {
    let (texts, result, requests) = sse_case(|stream| {
        sse_chunk(
            stream,
            json!({ "role": "assistant", "reasoning_content": "SENSITIVE hidden chain of thought" }),
            None,
        );
        sse_chunk(stream, json!({ "reasoning": "SENSITIVE more hidden thought" }), None);
        sse_text(stream, "Visible answer");
        sse_chunk(stream, json!({}), Some("stop"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Ok(()));
    assert_eq!(texts, ["Visible answer"]);
    assert_eq!(requests.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_tool_requests_as_unsupported_without_rendering_arguments_or_executing_locally() {
    // Streamed tool-call delta with arguments.
    let (texts, result, requests) = sse_case(|stream| {
        sse_chunk(
            stream,
            json!({
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "run_local", "arguments": "{\"secret\":\"SENSITIVE\"}" },
                }],
            }),
            None,
        );
        sse_chunk(stream, json!({}), Some("tool_calls"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::ToolsUnsupported));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);
    assert!(requests[0].json.get("tools").is_none());

    // Legacy function_call delta and finish reason.
    let (texts, result, requests) = sse_case(|stream| {
        sse_chunk(
            stream,
            json!({ "function_call": { "name": "run_local", "arguments": "{\"secret\":\"SENSITIVE\"}" } }),
            None,
        );
        sse_chunk(stream, json!({}), Some("function_call"));
        sse_done(stream);
    })
    .await;
    assert_eq!(result, Err(Failure::ToolsUnsupported));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);

    // Tool request without a normal completion terminator is still reported
    // as a tool incompatibility, not merely a broken stream.
    let (texts, result, requests) = sse_case(|stream| {
        sse_chunk(
            stream,
            json!({
                "tool_calls": [{
                    "index": 0,
                    "id": "call_2",
                    "type": "function",
                    "function": { "name": "run_local", "arguments": "{}" },
                }],
            }),
            None,
        );
    })
    .await;
    assert_eq!(result, Err(Failure::ToolsUnsupported));
    assert!(texts.is_empty());
    assert_eq!(requests.len(), 1);

    // A non-streaming JSON response that requests a tool is also recognized.
    let (result, requests) = response_case(
        "200 OK",
        &[("Content-Type", "application/json"), ("Connection", "close")],
        r#"{"id":"chatcmpl","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_3","type":"function","function":{"name":"run_local","arguments":"{\"secret\":\"SENSITIVE\"}"}}]},"finish_reason":"tool_calls"}]}"#,
    )
    .await;
    assert_eq!(result, Err(Failure::ToolsUnsupported));
    assert_eq!(requests.len(), 1);
    assert!(!Failure::ToolsUnsupported.message().contains("SENSITIVE"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refuses_noncanonical_settings_without_sending_and_reports_refused_connections() {
    let fixture = Fixture::start(|_, _, stream| sse_reply(stream, "ok"));
    let mut bad_url = settings_for(&fixture, "/v1", "");
    bad_url.base_url = "http://remote.example.com/v1".to_owned();
    assert_eq!(
        stream(
            request_for(bad_url, Uuid::new_v4(), None, &[], "probe"),
            |_| {}
        )
        .await,
        Err(Failure::InvalidSettings)
    );

    let mut bad_header = settings_for(&fixture, "/v1", "");
    bad_header.session_header = Some("Authorization".to_owned());
    assert_eq!(
        stream(
            request_for(bad_header, Uuid::new_v4(), None, &[], "probe"),
            |_| {}
        )
        .await,
        Err(Failure::InvalidSettings)
    );

    let mut bad_key = settings_for(&fixture, "/v1", "");
    bad_key.base_url = fixture.root();
    assert_eq!(
        stream(
            request_for(
                bad_key,
                Uuid::new_v4(),
                Some("sk-bad\r\nX-Injected: 1"),
                &[],
                "probe"
            ),
            |_| {}
        )
        .await,
        Err(Failure::InvalidSettings)
    );
    assert!(fixture.settle().await.is_empty());

    let closed_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        addr
    };
    let unreachable =
        AgentSettings::validated(&format!("http://{closed_port}/v1"), "probe-model", "", "")
            .unwrap();
    assert_eq!(
        stream(
            request_for(unreachable, Uuid::new_v4(), None, &[], "probe"),
            |_| {}
        )
        .await,
        Err(Failure::Unreachable)
    );
}
