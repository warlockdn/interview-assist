use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message as Frame,
        handshake::server::{Request as Upgrade, Response},
    },
};

use super::*;
use crate::agent::{stream as stream_once, stream_turn};

#[test]
fn websocket_urls_select_responses_without_changing_http_settings() {
    let websocket = AgentSettings::validated(
        "wss://opencode.ai/inference/go/openai/v1/responses/",
        "exact-model",
        "",
        "",
    )
    .unwrap();
    assert!(websocket.responses_websocket());
    assert_eq!(
        websocket.destination(),
        "wss://opencode.ai/inference/go/openai/v1/responses"
    );

    let http =
        AgentSettings::validated("https://example.com/gateway/v1/", "exact-model", "", "").unwrap();
    assert!(!http.responses_websocket());
    assert_eq!(
        http.destination(),
        "https://example.com/gateway/v1/chat/completions"
    );
    assert!(AgentSettings::validated("ws://example.com/v1", "exact-model", "", "").is_err());
    let local = AgentSettings::validated("ws://localhost:9000/v1", "exact-model", "", "").unwrap();
    assert_eq!(local.destination(), "ws://127.0.0.1:9000/v1/responses");
}

async fn accept(listener: &TcpListener, id: Uuid) -> WebSocketStream<TcpStream> {
    let (tcp, _) = timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    accept_hdr_async(tcp, move |request: &Upgrade, response: Response| {
        assert_eq!(request.uri().path(), "/gateway/v1/responses");
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer fixture-key");
        assert_eq!(request.headers()[SESSION_HEADER], id.to_string());
        assert_eq!(
            request.headers()[USER_AGENT],
            concat!("Interview-Assist/", env!("CARGO_PKG_VERSION"))
        );
        Ok(response)
    })
    .await
    .unwrap()
}

async fn receive(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(request["type"], "response.create");
    assert_eq!(request["model"], "fixture-model");
    assert_eq!(request["store"], false);
    request
}

async fn event(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
    socket.send(Frame::text(frame.to_string())).await.unwrap();
}

async fn text(socket: &mut WebSocketStream<TcpStream>, delta: &str) {
    event(
        socket,
        json!({
            "type": "response.output_text.delta", "output_index": 0, "content_index": 0,
            "sequence_number": 1, "delta": delta,
        }),
    )
    .await;
}

async fn terminal(socket: &mut WebSocketStream<TcpStream>, state: &str, id: &str) {
    event(socket, json!({
        "type": format!("response.{state}"), "sequence_number": 2,
        "response": {"id": id, "object": "response", "status": state, "model": "fixture-model", "created_at": 0},
    })).await;
}

fn settings(listener: &TcpListener) -> AgentSettings {
    AgentSettings::validated(
        &format!(
            "ws://{}/gateway/v1/responses",
            listener.local_addr().unwrap()
        ),
        "fixture-model",
        "Synthetic instructions",
        "",
    )
    .unwrap()
}

fn request(
    settings: &AgentSettings,
    id: Uuid,
    question: &str,
    history: &[(String, String)],
) -> Request {
    Request {
        settings: settings.clone(),
        api_key: Some("fixture-key".into()),
        session_id: id,
        history: history.to_vec(),
        question: question.into(),
    }
}

#[tokio::test]
async fn reuses_completed_checkpoint_and_rebuilds_after_interruption() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = settings(&listener);
    let id = Uuid::new_v4();
    let new_id = Uuid::new_v4();
    let (first_fragment, observed) = tokio::sync::oneshot::channel();
    let service =
        tokio::spawn(async move {
            let mut first = accept(&listener, id).await;
            let request = receive(&mut first).await;
            assert_eq!(request["instructions"], "Synthetic instructions");
            assert!(request.get("previous_response_id").is_none());
            assert_eq!(request["input"][0]["content"][0]["text"], "First question");
            event(&mut first, json!({"type":"keepalive"})).await;
            text(&mut first, "First answer").await;
            // The app must display the text before we send the terminal event.
            timeout(Duration::from_secs(3), observed)
                .await
                .unwrap()
                .unwrap();
            // A text-done notification and the gateway's completion envelope
            // need not contain the metadata required by Rig's typed decoder.
            event(
                &mut first,
                json!({"type": "response.output_text.done", "text": "First answer"}),
            )
            .await;
            event(&mut first, json!({
            "type": "response.completed", "response": {"id": "response-one", "status": "completed",
                "usage": {"input_tokens": 9, "output_tokens": 2, "cost": 0.0002}},
        })).await;
            event(&mut first, json!({
            "type": "response.done", "response": {"id": "response-one", "status": "completed"},
        })).await;

            let follow_up = receive(&mut first).await;
            assert_eq!(follow_up["previous_response_id"], "response-one");
            assert!(follow_up.get("instructions").is_none());
            assert_eq!(follow_up["input"].as_array().unwrap().len(), 1);
            assert_eq!(follow_up["input"][0]["content"][0]["text"], "Follow-up");
            text(&mut first, "Uncommitted partial answer").await;
            terminal(&mut first, "incomplete", "response-two").await;

            let mut replacement = accept(&listener, id).await;
            let retry = receive(&mut replacement).await;
            assert!(retry.get("previous_response_id").is_none());
            assert_eq!(retry["instructions"], "Synthetic instructions");
            let input = retry["input"].as_array().unwrap();
            assert_eq!(input.len(), 3);
            assert_eq!(input[0]["content"][0]["text"], "First question");
            assert_eq!(input[1]["role"], "assistant");
            assert_eq!(input[1]["content"], "First answer");
            assert_eq!(input[2]["content"][0]["text"], "Follow-up");
            text(&mut replacement, "Retried answer").await;
            terminal(&mut replacement, "completed", "response-three").await;

            let mut fresh = accept(&listener, new_id).await;
            let request = receive(&mut fresh).await;
            assert!(request.get("previous_response_id").is_none());
            assert_eq!(request["input"].as_array().unwrap().len(), 1);
            text(&mut fresh, "Fresh answer").await;
            terminal(&mut fresh, "completed", "response-four").await;
        });

    let mut cached = None;
    let mut first_fragment = Some(first_fragment);
    stream_turn(
        request(&settings, id, "First question", &[]),
        &mut cached,
        |fragment| {
            assert_eq!(fragment, "First answer");
            first_fragment.take().unwrap().send(()).unwrap();
        },
    )
    .await
    .unwrap();
    let history = [("First question".into(), "First answer".into())];
    let mut partial = String::new();
    let result = stream_turn(
        request(&settings, id, "Follow-up", &history),
        &mut cached,
        |text| partial.push_str(&text),
    )
    .await;
    assert_eq!(partial, "Uncommitted partial answer");
    assert_eq!(result, Err(Failure::IncompleteResponse));
    assert!(cached.is_none());
    stream_turn(
        request(&settings, id, "Follow-up", &history),
        &mut cached,
        |_| {},
    )
    .await
    .unwrap();
    stream_turn(
        request(&settings, new_id, "New question", &[]),
        &mut cached,
        |_| {},
    )
    .await
    .unwrap();
    service.await.unwrap();
}

#[tokio::test]
async fn reports_a_rejected_upgrade() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = settings(&listener);
    let service = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let result = accept_hdr_async(tcp, |_: &Upgrade, _: Response| {
            let response = tokio_tungstenite::tungstenite::http::Response::builder()
                .status(401)
                .body(None)
                .unwrap();
            Err(response)
        })
        .await;
        assert!(result.is_err());
    });
    assert_eq!(
        stream_once(
            request(&settings, Uuid::new_v4(), "Test question", &[]),
            |_| {}
        )
        .await,
        Err(Failure::Unauthorized)
    );
    service.await.unwrap();
}

#[tokio::test]
async fn visible_text_without_a_completion_event_is_still_incomplete() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = settings(&listener);
    let id = Uuid::new_v4();
    let service = tokio::spawn(async move {
        let mut socket = accept(&listener, id).await;
        receive(&mut socket).await;
        text(&mut socket, "Partial answer").await;
        socket.close(None).await.unwrap();
    });
    let mut partial = String::new();
    let result = stream_once(request(&settings, id, "Test question", &[]), |text| {
        partial.push_str(&text)
    })
    .await;
    assert_eq!(partial, "Partial answer");
    assert_eq!(result, Err(Failure::BrokenStream));
    service.await.unwrap();
}
