//! One assistant turn: stream a reply, forward deltas, stop on request.
//! Persistence stays with the caller.

use std::future::Future;
use std::pin::pin;

use futures_util::StreamExt;
use futures_util::future::{Either, select};

use crate::llm::{ChatClient, Delta, Message};

#[derive(Debug, Default, PartialEq)]
pub struct TurnOutcome {
    pub content: String,
    pub reasoning: String,
    /// Set when the request or stream failed; partial text is kept.
    pub error: Option<String>,
    pub stopped: bool,
}

impl TurnOutcome {
    pub fn is_empty(&self) -> bool {
        self.content.is_empty() && self.reasoning.is_empty()
    }
}

/// Runs until the stream ends, errors, or `cancel` resolves.
pub async fn run_turn(
    client: &ChatClient,
    history: &[Message],
    cancel: impl Future<Output = ()>,
    mut on_delta: impl FnMut(&Delta),
) -> TurnOutcome {
    let mut cancel = pin!(cancel);
    let mut out = TurnOutcome::default();

    let mut stream = match select(cancel.as_mut(), pin!(client.stream(history))).await {
        Either::Left(_) => return TurnOutcome { stopped: true, ..out },
        Either::Right((Err(e), _)) => return TurnOutcome { error: Some(e.to_string()), ..out },
        Either::Right((Ok(s), _)) => s,
    };

    loop {
        match select(cancel.as_mut(), stream.next()).await {
            Either::Left(_) => {
                out.stopped = true;
                break;
            }
            Either::Right((None, _)) => break,
            Either::Right((Some(Err(e)), _)) => {
                out.error = Some(e.to_string());
                break;
            }
            Either::Right((Some(Ok(delta)), _)) => {
                match &delta {
                    Delta::Content(t) => out.content.push_str(t),
                    Delta::Reasoning(t) => out.reasoning.push_str(t),
                }
                on_delta(&delta);
            }
        }
    }
    out
}
