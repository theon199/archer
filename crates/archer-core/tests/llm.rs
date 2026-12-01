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

mod fallback {
    use super::*;
    use std::time::Duration;

    fn ep(server: &str, key: Option<&str>) -> Endpoint {
        Endpoint { base_url: format!("{server}/v1"), api_key: key.map(String::from), model: "m".into() }
    }

    fn ok_stream(text: &str) -> ResponseTemplate {
        sse(&[&json!({"choices": [{"delta": {"content": text}}]}).to_string(), "[DONE]"])
    }

    async fn first_text(c: &ChatClient) -> (String, Option<String>) {
        let (mut s, notice) = c.stream_routed(&[Message::user("hi")], &[]).await.unwrap();
        match s.next().await {
            Some(Ok(Delta::Content(t))) => (t, notice),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A port nothing listens on, so connecting is refused.
    fn dead_url() -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        format!("http://127.0.0.1:{port}")
    }

    #[tokio::test]
    async fn falls_back_in_priority_order() {
        let (broken, healthy, unused) = (MockServer::start().await, MockServer::start().await, MockServer::start().await);
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).expect(1).mount(&broken).await;
        Mock::given(method("POST")).respond_with(ok_stream("from healthy")).expect(1).mount(&healthy).await;
        Mock::given(method("POST")).respond_with(ok_stream("too far")).expect(0).mount(&unused).await;
        let c = ChatClient::with_fallbacks(vec![
            ("main".into(), ep(&broken.uri(), None)),
            ("refused".into(), ep(&dead_url(), None)),
            ("backup".into(), ep(&healthy.uri(), None)),
            ("spare".into(), ep(&unused.uri(), None)),
        ]);
        let (text, notice) = first_text(&c).await;
        assert_eq!(text, "from healthy");
        let notice = notice.unwrap();
        assert!(notice.starts_with("Answered by backup"), "{notice}");
        let (main, refused) = (notice.find("main: server returned 503").unwrap(), notice.find("refused: could not reach").unwrap());
        assert!(main < refused, "tried in order: {notice}");
    }

    #[tokio::test]
    async fn slow_endpoint_times_out_and_bad_request_does_not_fall_back() {
        let (slow, backup) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("POST")).respond_with(ok_stream("late").set_delay(Duration::from_secs(5))).mount(&slow).await;
        Mock::given(method("POST")).respond_with(ok_stream("quick")).mount(&backup).await;
        let c = ChatClient::with_fallbacks(vec![("slow".into(), ep(&slow.uri(), None)), ("backup".into(), ep(&backup.uri(), None))])
            .with_header_timeout(Duration::from_millis(300));
        let (text, notice) = first_text(&c).await;
        assert_eq!(text, "quick");
        assert!(notice.unwrap().contains("did not answer within"));

        let (bad, never) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400).set_body_json(json!({"error": "no such model"}))).mount(&bad).await;
        Mock::given(method("POST")).respond_with(ok_stream("x")).expect(0).mount(&never).await;
        let c = ChatClient::with_fallbacks(vec![("bad".into(), ep(&bad.uri(), None)), ("never".into(), ep(&never.uri(), None))]);
        assert!(matches!(c.stream_routed(&[Message::user("hi")], &[]).await, Err(Error::Http { status: 400, .. })));

        // Every endpoint down: one error naming each.
        let c = ChatClient::with_fallbacks(vec![("a".into(), ep(&dead_url(), None)), ("b".into(), ep(&dead_url(), None))]);
        match c.stream_routed(&[Message::user("hi")], &[]).await {
            Err(Error::AllFailed(msg)) => assert!(msg.contains("a: could not reach") && msg.contains("b: could not reach"), "{msg}"),
            other => panic!("unexpected {:?}", other.map(|_| ())),
        }
    }

    #[tokio::test]
    async fn rotates_keys_on_429_before_falling_back() {
        let (main, backup) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("POST")).and(header("authorization", "Bearer k1")).respond_with(ResponseTemplate::new(429)).expect(1).mount(&main).await;
        Mock::given(method("POST")).and(header("authorization", "Bearer k2")).respond_with(ok_stream("k2 ok")).expect(2).mount(&main).await;
        Mock::given(method("POST")).respond_with(ok_stream("backup")).expect(0).mount(&backup).await;
        let c = ChatClient::with_fallbacks(vec![("main".into(), ep(&main.uri(), Some("k1, k2"))), ("backup".into(), ep(&backup.uri(), None))]);
        let (text, notice) = first_text(&c).await;
        assert_eq!(text, "k2 ok");
        assert!(notice.unwrap().contains("main key 1 rate limited"));
        // The rate-limited key stays skipped on the next turn, even from a new client.
        let c2 = ChatClient::with_fallbacks(vec![("main".into(), ep(&main.uri(), Some("k1,k2")))]);
        assert_eq!(first_text(&c2).await, ("k2 ok".to_string(), None));

        // Every key rate limited: then the next endpoint.
        let (limited, spare) = (MockServer::start().await, MockServer::start().await);
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(429)).expect(2).mount(&limited).await;
        Mock::given(method("POST")).respond_with(ok_stream("spare")).mount(&spare).await;
        let c = ChatClient::with_fallbacks(vec![("limited".into(), ep(&limited.uri(), Some("a,b"))), ("spare".into(), ep(&spare.uri(), None))]);
        let (text, notice) = first_text(&c).await;
        assert_eq!(text, "spare");
        let notice = notice.unwrap();
        assert!(notice.contains("limited key 1 rate limited; limited key 2 rate limited"), "{notice}");
    }
}

#[tokio::test]
async fn images_go_out_as_content_parts_without_an_images_field() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|req: &Request| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            let m = &body["messages"][0];
            assert!(m.get("images").is_none(), "internal field leaked: {m}");
            assert_eq!(m["content"][0], json!({"type": "text", "text": "what is this?"}));
            assert_eq!(m["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
            ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": {"content": "a cat"}}]}))
        })
        .expect(1)
        .mount(&server)
        .await;
    let msg = Message::user_with_images("what is this?", vec!["data:image/png;base64,AAAA".into()]);
    assert_eq!(client(&server, None).complete(&[msg]).await.unwrap(), "a cat");
}
