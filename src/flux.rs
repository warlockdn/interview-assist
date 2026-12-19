//! Deepgram Flux `/v2/listen` streaming speech-to-text client.
//!
//! Uses encrypted `wss://` connections (`ws://` only for loopback tests).
//! Raw audio, transcripts, keys and provider error bodies are never logged.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error as WsError, Message as Frame, client::IntoClientRequest},
};
use url::Url;

use crate::audio::{CHUNK_BYTES, SAMPLE_RATE, SpeechSettings};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MESSAGE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(6);
const TEST_CLIP_PCM: &[u8] = include_bytes!("../assets/test-clip.pcm");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechFailure {
    InvalidSettings,
    MissingKey,
    Unauthorized,
    Forbidden,
    BadRequest,
    RateLimited,
    ServiceError,
    Unreachable,
    Timeout,
    ConnectionDropped,
    FinalizationFailed,
    EmptyTranscript,
}

impl SpeechFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidSettings => {
                "Check the speech settings. Use WSS for remote endpoints and a supported Flux model."
            }
            Self::MissingKey => "Enter your Deepgram API key in Settings → Speech.",
            Self::Unauthorized => {
                "Deepgram rejected the speech API key. Check or replace it in Settings → Speech."
            }
            Self::Forbidden => {
                "Deepgram refused access. Check the speech key permissions for Flux STT."
            }
            Self::BadRequest => {
                "Deepgram rejected the stream settings. Check the model and language hints."
            }
            Self::RateLimited => {
                "Deepgram is rate limiting requests. Wait briefly and try again."
            }
            Self::ServiceError => "Deepgram reported a server error. Wait briefly and retry.",
            Self::Unreachable => {
                "Couldn't connect to Deepgram Flux. Check the network and endpoint URL."
            }
            Self::Timeout => "Deepgram Flux timed out. Check your connection and retry.",
            Self::ConnectionDropped => "The Deepgram Flux connection dropped before completion.",
            Self::FinalizationFailed => {
                "Deepgram Flux did not finish finalizing the submitted audio."
            }
            Self::EmptyTranscript => "No speech was recognized in the test clip.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FluxEvent {
    Connected,
    SpeechStarted,
    /// Display-only text from `Update`, `EagerEndOfTurn`, or `TurnResumed`.
    Provisional(String),
    /// Confirmed end-of-turn transcript from `EndOfTurn`.
    Final(String),
    Warning,
    Error(SpeechFailure),
}

pub enum FluxCommand {
    Audio(Vec<u8>),
    ForceEndTurn,
    Close,
}

pub fn build_listen_url(settings: &SpeechSettings) -> Result<Url, SpeechFailure> {
    let mut url = Url::parse(&settings.endpoint_url).map_err(|_| SpeechFailure::InvalidSettings)?;
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        query.append_pair("model", &settings.model);
        query.append_pair("encoding", "linear16");
        query.append_pair("sample_rate", &SAMPLE_RATE.to_string());
        query.append_pair("eot_timeout_ms", &settings.eot_timeout_ms.to_string());
        if settings.is_multilingual() {
            for hint in settings.language_hints() {
                query.append_pair("language_hint", &hint);
            }
        }
    }
    Ok(url)
}

fn classify_ws_error(error: &WsError) -> SpeechFailure {
    match error {
        WsError::Http(response) => match response.status().as_u16() {
            401 => SpeechFailure::Unauthorized,
            403 => SpeechFailure::Forbidden,
            400 | 404 | 422 => SpeechFailure::BadRequest,
            429 => SpeechFailure::RateLimited,
            500..=599 => SpeechFailure::ServiceError,
            _ => SpeechFailure::Unreachable,
        },
        WsError::Io(_) | WsError::Tls(_) => SpeechFailure::Unreachable,
        _ => SpeechFailure::ConnectionDropped,
    }
}

fn parse_server_message(text: &str) -> Option<FluxEvent> {
    let value: Value = serde_json::from_str(text).ok()?;
    let msg_type = value.get("type")?.as_str()?;
    match msg_type {
        "Connected" => Some(FluxEvent::Connected),
        "TurnInfo" => {
            let event = value.get("event")?.as_str()?;
            let transcript = value
                .get("transcript")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            match event {
                "StartOfTurn" => {
                    if transcript.trim().is_empty() {
                        Some(FluxEvent::SpeechStarted)
                    } else {
                        Some(FluxEvent::Provisional(transcript))
                    }
                }
                // Keep EagerEndOfTurn, Update and TurnResumed display-only.
                "Update" | "EagerEndOfTurn" | "TurnResumed" => Some(FluxEvent::Provisional(transcript)),
                "EndOfTurn" => Some(FluxEvent::Final(transcript)),
                _ => None,
            }
        }
        "Warning" => Some(FluxEvent::Warning),
        "Error" | "ConfigureFailure" => Some(FluxEvent::Error(SpeechFailure::ServiceError)),
        _ => None,
    }
}

/// Stream one question to Deepgram Flux.
/// Connects over WSS, sends audio frames in order, handles `ForceEndTurn` and
/// emits display-only provisional events plus at most one `EndOfTurn` final event.
pub async fn stream_turn(
    settings: SpeechSettings,
    api_key: String,
    mut commands: mpsc::Receiver<FluxCommand>,
    mut on_event: impl FnMut(FluxEvent) + Send,
) -> Result<(), SpeechFailure> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err(SpeechFailure::MissingKey);
    }
    let url = build_listen_url(&settings)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| SpeechFailure::InvalidSettings)?;
    let auth = HeaderValue::from_str(&format!("Token {key}"))
        .map_err(|_| SpeechFailure::InvalidSettings)?;
    request.headers_mut().insert(AUTHORIZATION, auth);

    let (socket, _) = timeout(CONNECT_TIMEOUT, connect_async(request))
        .await
        .map_err(|_| SpeechFailure::Timeout)?
        .map_err(|err| classify_ws_error(&err))?;

    let (mut sink, mut stream) = socket.split();
    let mut finishing = false;
    let mut commands_open = true;

    loop {
        let idle = if finishing {
            FINALIZE_TIMEOUT
        } else {
            MESSAGE_IDLE_TIMEOUT
        };

        tokio::select! {
            cmd = commands.recv(), if commands_open => {
                match cmd {
                    Some(FluxCommand::Audio(bytes)) => {
                        if !finishing && !bytes.is_empty()
                            && sink.send(Frame::Binary(bytes.into())).await.is_err()
                        {
                            return Err(SpeechFailure::ConnectionDropped);
                        }
                    }
                    Some(FluxCommand::ForceEndTurn) => {
                        if !finishing {
                            finishing = true;
                            let msg = json!({ "type": "ForceEndTurn" }).to_string();
                            if sink.send(Frame::Text(msg.into())).await.is_err() {
                                return Err(SpeechFailure::FinalizationFailed);
                            }
                        }
                    }
                    Some(FluxCommand::Close) => {
                        let msg = json!({ "type": "CloseStream" }).to_string();
                        let _ = sink.send(Frame::Text(msg.into())).await;
                        let _ = sink.close().await;
                        return Ok(());
                    }
                    None => {
                        commands_open = false;
                        if !finishing {
                            let msg = json!({ "type": "CloseStream" }).to_string();
                            let _ = sink.send(Frame::Text(msg.into())).await;
                            let _ = sink.close().await;
                            return Ok(());
                        }
                    }
                }
            }
            incoming = timeout(idle, stream.next()) => {
                match incoming {
                    Err(_) => {
                        return Err(if finishing {
                            SpeechFailure::FinalizationFailed
                        } else {
                            SpeechFailure::Timeout
                        });
                    }
                    Ok(None) => {
                        return Err(if finishing {
                            SpeechFailure::FinalizationFailed
                        } else {
                            SpeechFailure::ConnectionDropped
                        });
                    }
                    Ok(Some(Err(_))) => {
                        return Err(if finishing {
                            SpeechFailure::FinalizationFailed
                        } else {
                            SpeechFailure::ConnectionDropped
                        });
                    }
                    Ok(Some(Ok(Frame::Text(text)))) => {
                        if let Some(event) = parse_server_message(&text) {
                            let is_final = matches!(event, FluxEvent::Final(_));
                            let err = match &event {
                                FluxEvent::Error(failure) => Some(*failure),
                                _ => None,
                            };
                            on_event(event);
                            if let Some(failure) = err {
                                let _ = sink.close().await;
                                return Err(failure);
                            }
                            if is_final {
                                let msg = json!({ "type": "CloseStream" }).to_string();
                                let _ = sink.send(Frame::Text(msg.into())).await;
                                let _ = sink.close().await;
                                return Ok(());
                            }
                        }
                    }
                    Ok(Some(Ok(Frame::Close(_)))) => {
                        return Err(if finishing {
                            SpeechFailure::FinalizationFailed
                        } else {
                            SpeechFailure::ConnectionDropped
                        });
                    }
                    Ok(Some(Ok(_))) => {}
                }
            }
        }
    }
}

/// Test Deepgram Flux using the bundled known sample clip ("Hello, connection test.").
/// Never uses live call audio and never sends anything to the agent.
pub async fn test_connection(
    settings: SpeechSettings,
    api_key: String,
) -> Result<String, SpeechFailure> {
    let (tx, rx) = mpsc::channel(64);
    let clip = TEST_CLIP_PCM;
    let sender = tokio::spawn(async move {
        for chunk in clip.chunks(CHUNK_BYTES) {
            if tx.send(FluxCommand::Audio(chunk.to_vec())).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        // Small tail pause then ForceEndTurn so the test finishes briskly.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = tx.send(FluxCommand::ForceEndTurn).await;
    });

    let mut latest = String::new();
    let mut final_text = None;
    let outcome = stream_turn(settings, api_key, rx, |event| match event {
        FluxEvent::Provisional(text) if !text.trim().is_empty() => latest = text,
        FluxEvent::Final(text) => final_text = Some(text),
        _ => {}
    })
    .await;
    let _ = sender.await;
    outcome?;

    let transcript = final_text
        .filter(|t| !t.trim().is_empty())
        .or_else(|| (!latest.trim().is_empty()).then_some(latest))
        .ok_or(SpeechFailure::EmptyTranscript)?;
    Ok(transcript.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request as WsReq, Response as WsResp};

    #[test]
    fn builds_v2_listen_url_with_expected_params() {
        let en = SpeechSettings::default();
        let url = build_listen_url(&en).unwrap();
        assert_eq!(url.path(), "/v2/listen");
        let params: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        assert!(params.contains(&("model".into(), "flux-general-en".into())));
        assert!(params.contains(&("encoding".into(), "linear16".into())));
        assert!(params.contains(&("sample_rate".into(), "16000".into())));
        assert!(!params.iter().any(|(k, _)| k == "eager_eot_threshold"));
        assert!(!params.iter().any(|(k, _)| k == "language_hint"));

        let multi = SpeechSettings::validated(
            "wss://api.deepgram.com/v2/listen",
            "flux-general-multi",
            "en, es",
            None,
            1000,
            6000,
        )
        .unwrap();
        let murl = build_listen_url(&multi).unwrap();
        let mparams: Vec<(String, String)> = murl.query_pairs().into_owned().collect();
        assert!(mparams.contains(&("language_hint".into(), "en".into())));
        assert!(mparams.contains(&("language_hint".into(), "es".into())));
    }

    #[tokio::test]
    async fn streams_audio_keeps_eager_display_only_and_handles_force_end_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut saw_auth = false;
            let mut saw_path = false;
            let mut ws = accept_hdr_async(stream, |req: &WsReq, resp: WsResp| {
                saw_auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Token test-secret-key");
                saw_path = req.uri().path() == "/v2/listen";
                Ok(resp)
            })
            .await
            .unwrap();
            assert!(saw_auth);
            assert!(saw_path);

            ws.send(Frame::Text(
                json!({"type":"Connected","request_id":"r1","sequence_id":0})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();

            let mut audio_bytes = 0usize;
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Frame::Binary(b) => {
                        audio_bytes += b.len();
                        if audio_bytes >= 512 {
                            ws.send(Frame::Text(
                                json!({
                                    "type":"TurnInfo",
                                    "event":"EagerEndOfTurn",
                                    "transcript":"How do queues"
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                        }
                    }
                    Frame::Text(t) => {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        if v.get("type").and_then(Value::as_str) == Some("ForceEndTurn") {
                            ws.send(Frame::Text(
                                json!({
                                    "type":"TurnInfo",
                                    "event":"EndOfTurn",
                                    "trigger":"manual",
                                    "transcript":"How do queues handle duplicates?"
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                            break;
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(audio_bytes, 512);
        });

        let settings = SpeechSettings::validated(
            &format!("ws://{addr}/v2/listen"),
            "flux-general-en",
            "",
            None,
            1000,
            5000,
        )
        .unwrap();
        let (tx, rx) = mpsc::channel(8);
        tx.send(FluxCommand::Audio(vec![1u8; 256])).await.unwrap();
        tx.send(FluxCommand::Audio(vec![2u8; 256])).await.unwrap();

        let tx_force = tx.clone();
        let mut events = Vec::new();
        stream_turn(settings, "test-secret-key".into(), rx, |ev| {
            if matches!(ev, FluxEvent::Provisional(_)) {
                let _ = tx_force.try_send(FluxCommand::ForceEndTurn);
            }
            events.push(ev);
        })
        .await
        .unwrap();

        server.await.unwrap();
        assert!(events.contains(&FluxEvent::Connected));
        assert!(events.contains(&FluxEvent::Provisional("How do queues".into())));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, FluxEvent::Final(_)))
                .count(),
            1
        );
        assert!(events.contains(&FluxEvent::Final("How do queues handle duplicates?".into())));
    }

    #[tokio::test]
    async fn test_connection_uses_sample_clip_and_returns_transcript() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut bytes = 0usize;
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Frame::Binary(b) => bytes += b.len(),
                    Frame::Text(t) => {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        if v.get("type").and_then(Value::as_str) == Some("ForceEndTurn") {
                            ws.send(Frame::Text(
                                json!({
                                    "type":"TurnInfo",
                                    "event":"EndOfTurn",
                                    "transcript":"Hello, connection test."
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                            break;
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(bytes, TEST_CLIP_PCM.len());
        });

        let settings = SpeechSettings::validated(
            &format!("ws://{addr}/v2/listen"),
            "flux-general-en",
            "",
            None,
            1000,
            5000,
        )
        .unwrap();
        let transcript = test_connection(settings, "key".into()).await.unwrap();
        assert_eq!(transcript, "Hello, connection test.");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn classifies_unauthorized_upgrade_without_leaking_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = accept_hdr_async(stream, |_req: &WsReq, _resp: WsResp| {
                let err = tokio_tungstenite::tungstenite::http::Response::builder()
                    .status(401)
                    .body(Some("secret-provider-body".into()))
                    .unwrap();
                Err(err)
            })
            .await;
        });

        let settings = SpeechSettings::validated(
            &format!("ws://{addr}/v2/listen"),
            "flux-general-en",
            "",
            None,
            1000,
            5000,
        )
        .unwrap();
        let (_, rx) = mpsc::channel(4);
        let failure = stream_turn(settings, "bad-key".into(), rx, |_| {})
            .await
            .unwrap_err();
        assert_eq!(failure, SpeechFailure::Unauthorized);
        assert!(!failure.message().contains("secret-provider-body"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn end_to_end_spoken_typed_spoken_continuity_and_session_reset() {
        use crate::audio::{AudioTurnState, RecoveryReason, SubmitDecision};
        use crate::chat::{Session, State, Turn};
        use std::sync::{Arc, Mutex};
        use std::time::Instant;
        use uuid::Uuid;

        let recorded: Arc<Mutex<Vec<(usize, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let mut session = Session::new();

        // 1. Spoken question #1
        let turn1_id = Uuid::new_v4();
        let mut audio_state = AudioTurnState::start_listening(session.id, turn1_id, Instant::now());
        audio_state.on_provisional(session.id, turn1_id, "How do you handle duplicate deliveries".into(), Instant::now());
        let decision = audio_state.on_final(session.id, turn1_id, "How do you handle duplicate deliveries in a queue?".into());
        assert_eq!(
            decision,
            SubmitDecision::Submit("How do you handle duplicate deliveries in a queue?".into())
        );
        // Simulate duplicate EndOfTurn arriving after completion -> ignored!
        assert_eq!(
            audio_state.on_final(session.id, turn1_id, "How do you handle duplicate deliveries in a queue?".into()),
            SubmitDecision::None
        );

        let SubmitDecision::Submit(q1) = decision else { panic!() };
        let h1 = session.history(None);
        recorded.lock().unwrap().push((h1.len(), q1.clone()));
        let mut t1 = Turn::new(q1, "sim-agent".into(), h1.len(), Instant::now());
        tokio::time::sleep(Duration::from_millis(10)).await;
        t1.append("Use idempotency keys.", Instant::now());
        t1.state = State::Complete;
        session.turns.push(t1);

        // 2. Typed follow-up uses completed context from spoken turn #1
        let q2 = "What if the consumer crashes after the database write?".to_owned();
        let h2 = session.history(None);
        assert_eq!(h2.len(), 1);
        recorded.lock().unwrap().push((h2.len(), q2.clone()));
        let mut t2 = Turn::new(q2, "sim-agent".into(), h2.len(), Instant::now());
        t2.append("Use a transactional outbox.", Instant::now());
        t2.state = State::Complete;
        session.turns.push(t2);

        // 3. Spoken follow-up racing Send now against EndOfTurn submits once with full history
        let turn3_id = Uuid::new_v4();
        let mut audio_state = AudioTurnState::start_listening(session.id, turn3_id, Instant::now());
        audio_state.on_provisional(session.id, turn3_id, "How do we monitor dead letters".into(), Instant::now());
        assert_eq!(audio_state.begin_finish(Instant::now()), SubmitDecision::SendForceEndTurn);
        assert_eq!(audio_state.begin_finish(Instant::now()), SubmitDecision::None);
        let SubmitDecision::Submit(q3) = audio_state.on_final(session.id, turn3_id, "How do we monitor dead letters?".into()) else {
            panic!()
        };
        let h3 = session.history(None);
        assert_eq!(h3.len(), 2);
        recorded.lock().unwrap().push((h3.len(), q3.clone()));
        let mut t3 = Turn::new(q3, "sim-agent".into(), h3.len(), Instant::now());
        t3.append("Track DLQ depth and age.", Instant::now());
        t3.state = State::Complete;
        session.turns.push(t3);

        // 4. Start capture, then reset session before completion; late callback must be ignored.
        let old_session_id = session.id;
        let stale_turn_id = Uuid::new_v4();
        session = Session::new();
        let mut fresh_audio = AudioTurnState::Idle;
        assert_eq!(
            fresh_audio.on_final(old_session_id, stale_turn_id, "stale question".into()),
            SubmitDecision::None
        );
        assert_eq!(
            fresh_audio.on_failure(old_session_id, stale_turn_id, RecoveryReason::ConnectionDropped),
            SubmitDecision::None
        );
        assert!(session.history(None).is_empty());

        let log = recorded.lock().unwrap();
        assert_eq!(log.len(), 3);
        assert_eq!(log[0].0, 0);
        assert_eq!(log[1].0, 1);
        assert_eq!(log[2].0, 2);
    }
}