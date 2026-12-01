//! Stream one reply from an OpenAI-compatible server.
//!
//!   ARCHER_BASE_URL=http://dgx:8080/v1 ARCHER_MODEL=qwen3.8-27b \
//!     cargo run -p archer-core --example chat -- "Say hi"
//!
//! ARCHER_API_KEY is optional. With no ARCHER_MODEL, lists the server's models.

use std::io::Write;

use archer_core::llm::{ChatClient, Delta, Endpoint, Message};
use futures_util::StreamExt;

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let base_url = std::env::var("ARCHER_BASE_URL").unwrap_or_else(|_| "http://localhost:8080/v1".into());
    let model = std::env::var("ARCHER_MODEL").unwrap_or_default();
    let client = ChatClient::new(Endpoint { base_url, api_key: std::env::var("ARCHER_API_KEY").ok(), model });

    if client.endpoint().model.is_empty() {
        for id in client.list_models().await? {
            println!("{id}");
        }
        return Ok(());
    }

    let prompt = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let prompt = if prompt.is_empty() { "Say hi.".to_string() } else { prompt };
    let mut stream = client.stream(&[Message::user(prompt)], &[]).await?;
    let mut out = std::io::stdout();
    while let Some(delta) = stream.next().await {
        match delta? {
            Delta::Reasoning(t) => write!(out, "\x1b[2m{t}\x1b[0m")?, // dim thinking
            Delta::Content(t) => write!(out, "{t}")?,
            Delta::ToolCall(_) => {}
        }
        out.flush()?;
    }
    println!();
    Ok(())
}
