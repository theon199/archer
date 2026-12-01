use archer_core::llm::{ChatClient, Delta, Endpoint, Error, FunctionDelta, Message, ToolCallDelta, ToolSpec};
use futures_util::StreamExt;
use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn client(server: &MockServer, api_key: Option<&str>) -> ChatClient {
    ChatClient::new(Endpoint {
        // Trailing slash on purpose: must not produce `//chat/completions`.
        base_url: format!("{}/v1/", server.uri()),
        api_key: api_key.map(String::from),
        model: "test-model".into(),
    })
}

fn sse(events: &[&str]) -> ResponseTemplate {
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}

#[tokio::test]
async fn complete_sends_model_messages_and_bearer_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .and(body_partial_json(json!({
            "model": "test-model",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"role": "assistant", "content": "hello"}}]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let reply = client(&server, Some("sk-test")).complete(&[Message::user("hi")]).await.unwrap();
    assert_eq!(reply, "hello");
}

#[tokio::test]
async fn blank_api_key_sends_no_authorization_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(|req: &Request| {
            assert!(!req.headers.contains_key("authorization"), "unexpected auth header");
            ResponseTemplate::new(200).set_body_json(json!({"data": [{"id": "a"}, {"id": "b"}]}))
        })
        .mount(&server)
        .await;

    let models = client(&server, Some("  ")).list_models().await.unwrap();
    assert_eq!(models, ["a", "b"]);
}

#[tokio::test]
async fn stream_yields_reasoning_then_content_and_stops_at_done() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(json!({"stream": true})))
        .respond_with(sse(&[
            r#"{"choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#,
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
            r#"{"choices":[],"usage":{"total_tokens":3}}"#,
            "[DONE]",
            r#"{"choices":[{"delta":{"content":"after done"}}]}"#,
        ]))
        .mount(&server)
        .await;

    let deltas: Vec<Delta> = client(&server, None)
        .stream(&[Message::user("hi")], &[])
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(
        deltas,
        [Delta::Reasoning("think".into()), Delta::Content("Hel".into()), Delta::Content("lo".into())]
    );
}

#[tokio::test]
async fn stream_surfaces_malformed_chunk() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse(&["not json", "[DONE]"]))
        .mount(&server)
        .await;

    let mut s = client(&server, None).stream(&[Message::user("hi")], &[]).await.unwrap();
    assert!(matches!(s.next().await, Some(Err(Error::Protocol(_)))));
}

#[tokio::test]
async fn http_errors_carry_server_message_in_both_formats() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": {"message": "bad key"}})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"error": "model not found"})))
        .mount(&server)
        .await;

    let c = client(&server, None);
    match c.complete(&[Message::user("hi")]).await {
        Err(Error::Http { status: 401, message }) => assert_eq!(message, "bad key"),
        other => panic!("expected 401, got {other:?}"),
    }
    match c.list_models().await {
        Err(Error::Http { status: 404, message }) => assert_eq!(message, "model not found"),
        other => panic!("expected 404, got {other:?}"),
    }
}

#[tokio::test]
async fn unreachable_server_is_a_connect_error() {
    let c = ChatClient::new(Endpoint {
        base_url: "http://127.0.0.1:9/v1".into(), // discard port: nothing listens
        api_key: None,
        model: "m".into(),
    });
    assert!(matches!(c.list_models().await, Err(Error::Connect { .. })));
}

#[tokio::test]
async fn stream_sends_tools_and_yields_tool_call_fragments() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({
            "tools": [{"type": "function", "function": {"name": "read_file", "description": "d", "parameters": {"type": "object"}}}]
        })))
        .respond_with(sse(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read_file","arguments":""}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}]}"#,
            "[DONE]",
        ]))
        .expect(1)
        .mount(&server)
        .await;

    let tools = [ToolSpec::function("read_file", "d", json!({"type": "object"}))];
    let deltas: Vec<Delta> = client(&server, None)
        .stream(&[Message::user("hi")], &tools)
        .await
        .unwrap()
        .map(Result::unwrap)
        .collect()
        .await;
    assert_eq!(
        deltas,
        [
            Delta::ToolCall(ToolCallDelta {
                index: Some(0),
                id: Some("c1".into()),
                function: FunctionDelta { name: Some("read_file".into()), arguments: Some("".into()) },
            }),
            Delta::ToolCall(ToolCallDelta {
                index: Some(0),
                id: None,
                function: FunctionDelta { name: None, arguments: Some("{}".into()) },
            }),
        ]
    );
}

#[tokio::test]
async fn request_without_tools_omits_the_field() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|req: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            assert!(body.get("tools").is_none(), "empty tools must be omitted: {body}");
            ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": {"content": "ok"}}]}))
        })
        .mount(&server)
        .await;
    assert_eq!(client(&server, None).complete(&[Message::user("hi")]).await.unwrap(), "ok");
}
