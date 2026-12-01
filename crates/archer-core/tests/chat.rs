use archer_core::chat::run_turn;
use archer_core::llm::{ChatClient, Delta, Endpoint, Message};
use std::future::{pending, ready};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn server(status: u16, body: &str) -> (MockServer, ChatClient) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).insert_header("content-type", "text/event-stream").set_body_string(body))
        .mount(&server)
        .await;
    let client = ChatClient::new(Endpoint { base_url: format!("{}/v1", server.uri()), api_key: None, model: "m".into() });
    (server, client)
}

const REPLY: &str = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n\
                     data: {\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n\
                     data: {\"choices\":[{\"delta\":{\"content\":\"there\"}}]}\n\n\
                     data: [DONE]\n\n";

#[tokio::test]
async fn accumulates_and_forwards_deltas() {
    let (_s, client) = server(200, REPLY).await;
    let mut seen = Vec::new();
    let out = run_turn(&client, &[Message::user("hi")], pending(), |d| seen.push(d.clone())).await;
    assert_eq!((out.content.as_str(), out.reasoning.as_str()), ("Hi there", "hm"));
    assert!(!out.stopped && out.error.is_none());
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0], Delta::Reasoning("hm".into()));
}

#[tokio::test]
async fn cancel_stops_with_nothing_saved() {
    let (_s, client) = server(200, REPLY).await;
    let out = run_turn(&client, &[Message::user("hi")], ready(()), |_| panic!("no deltas after cancel")).await;
    assert!(out.stopped && out.is_empty());
}

#[tokio::test]
async fn server_error_is_reported() {
    let (_s, client) = server(500, r#"{"error":{"message":"model crashed"}}"#).await;
    let out = run_turn(&client, &[Message::user("hi")], pending(), |_| {}).await;
    assert_eq!(out.error.as_deref(), Some("server returned 500: model crashed"));
}
