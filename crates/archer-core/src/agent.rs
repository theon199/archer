//! The agent loop: stream a reply; if the model asks for tools, run them,
//! feed the results back, and repeat until it answers in plain text.
//! Persistence stays with the caller, which saves `AgentOutcome::messages`.

use std::future::Future;
use std::pin::{Pin, pin};

use futures_util::StreamExt;
use futures_util::future::{Either, select};
use serde::Serialize;

use crate::llm::{ChatClient, Delta, Message, ToolCall, ToolCallDelta, ToolSpec};
use crate::tools::Registry;
use crate::tools::safety::ApprovalRequest;
use crate::tools::session::{Question, TodoItem};

/// Model calls per user turn before giving up, so a looping model can't run forever.
// ponytail: a plain cap; research questions take a dozen or more search/fetch rounds.
pub const MAX_ROUNDS: usize = 25;

/// Live progress for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Content { text: String },
    Reasoning { text: String },
    /// Emitted once the call's arguments are complete, before it runs.
    ToolCall { call: ToolCall },
    ToolResult { id: String, output: String, is_error: bool },
    /// A tool waits for the owner to approve a write or command.
    Approval { id: String, request: ApprovalRequest },
    /// The `clarify` tool waits for the owner's answer.
    Question { id: String, question: Question },
    /// The chat's todo list changed.
    Todo { items: Vec<TodoItem> },
    /// Something the owner should know about the turn, such as a fallback endpoint answering.
    Notice { text: String },
}

/// A message to save, with the model's thinking kept alongside.
#[derive(Debug, Clone, PartialEq)]
pub struct Produced {
    pub message: Message,
    pub reasoning: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct AgentOutcome {
    /// Every message the turn produced, in order: assistant (maybe with tool
    /// calls), tool results, ..., final assistant answer.
    pub messages: Vec<Produced>,
    pub error: Option<String>,
    pub stopped: bool,
}

/// Runs until the model answers without tools, an error occurs, `cancel`
/// resolves, or [`MAX_ROUNDS`] is reached. History stays valid for the API
/// in every case: each saved tool call gets a result.
pub async fn run_agent(
    client: &ChatClient,
    tools: &Registry,
    mut history: Vec<Message>,
    cancel: impl Future<Output = ()>,
    mut on_event: impl FnMut(AgentEvent),
) -> AgentOutcome {
    let mut cancel = pin!(cancel);
    let specs = tools.specs();
    let mut out = AgentOutcome::default();
    let mut last_notice = None;

    for round in 0..MAX_ROUNDS {
        let step = stream_step(client, &history, &specs, cancel.as_mut(), &mut on_event).await;
        if step.notice.is_some() && step.notice != last_notice {
            on_event(AgentEvent::Notice { text: step.notice.clone().unwrap_or_default() });
            last_notice = step.notice.clone();
        }
        let interrupted = step.stopped || step.error.is_some();
        // A cut-off stream may hold half-formed calls; never run or save those.
        let calls = if interrupted { vec![] } else { finish_calls(step.calls, round) };

        if !(step.content.is_empty() && step.reasoning.is_empty() && calls.is_empty()) {
            let message = Message { tool_calls: calls.clone(), ..Message::assistant(step.content) };
            history.push(message.clone());
            out.messages.push(Produced { message, reasoning: step.reasoning });
        }
        if interrupted {
            return AgentOutcome { error: step.error, stopped: step.stopped, ..out };
        }
        if calls.is_empty() {
            return out;
        }

        for call in calls {
            on_event(AgentEvent::ToolCall { call: call.clone() });
            let (text, is_error) = if out.stopped {
                ("Stopped by the user before this tool ran.".to_string(), true)
            } else {
                match select(cancel.as_mut(), pin!(tools.call(&call.function.name, &call.function.arguments))).await {
                    Either::Left(_) => {
                        out.stopped = true;
                        ("Stopped by the user before this tool finished.".to_string(), true)
                    }
                    Either::Right((o, _)) => (o.text, o.is_error),
                }
            };
            // The prefix survives in saved history, so reloaded chats can show failures too.
            let text = if is_error { format!("Error: {text}") } else { text };
            on_event(AgentEvent::ToolResult { id: call.id.clone(), output: text.clone(), is_error });
            let message = Message::tool_result(call.id, text);
            history.push(message.clone());
            out.messages.push(Produced { message, reasoning: String::new() });
        }
        if out.stopped {
            return out;
        }
    }
    out.error = Some(format!("Stopped after {MAX_ROUNDS} tool rounds without a final answer."));
    out
}

#[derive(Default)]
struct Step {
    content: String,
    reasoning: String,
    calls: Vec<ToolCall>,
    error: Option<String>,
    stopped: bool,
    notice: Option<String>,
}

async fn stream_step(
    client: &ChatClient,
    history: &[Message],
    specs: &[ToolSpec],
    mut cancel: Pin<&mut impl Future<Output = ()>>,
    on_event: &mut impl FnMut(AgentEvent),
) -> Step {
    let mut step = Step::default();
    let mut stream = match select(cancel.as_mut(), pin!(client.stream_routed(history, specs))).await {
        Either::Left(_) => return Step { stopped: true, ..step },
        Either::Right((Err(e), _)) => return Step { error: Some(e.to_string()), ..step },
        Either::Right((Ok((s, notice)), _)) => {
            step.notice = notice;
            s
        }
    };
    loop {
        match select(cancel.as_mut(), stream.next()).await {
            Either::Left(_) => {
                step.stopped = true;
                break;
            }
            Either::Right((None, _)) => break,
            Either::Right((Some(Err(e)), _)) => {
                step.error = Some(e.to_string());
                break;
            }
            Either::Right((Some(Ok(delta)), _)) => match delta {
                Delta::Content(text) => {
                    step.content.push_str(&text);
                    on_event(AgentEvent::Content { text });
                }
                Delta::Reasoning(text) => {
                    step.reasoning.push_str(&text);
                    on_event(AgentEvent::Reasoning { text });
                }
                Delta::ToolCall(d) => merge_call(&mut step.calls, d),
            },
        }
    }
    step
}

/// Folds one streamed fragment into the calls being assembled.
fn merge_call(calls: &mut Vec<ToolCall>, d: ToolCallDelta) {
    let starts_new = d.id.as_deref().is_some_and(|id| !id.is_empty() && calls.last().is_none_or(|c| c.id != id));
    let index = match d.index {
        Some(i) => i.min(63), // guard against absurd indexes from a buggy server
        None if starts_new || calls.is_empty() => calls.len(),
        None => calls.len() - 1,
    };
    while calls.len() <= index {
        calls.push(ToolCall::new("", "", ""));
    }
    let call = &mut calls[index];
    if let Some(id) = d.id.filter(|id| !id.is_empty()) {
        call.id = id;
    }
    if let Some(name) = d.function.name.filter(|n| !n.is_empty()) {
        if call.function.name.is_empty() {
            call.function.name = name;
        }
    }
    if let Some(args) = d.function.arguments {
        call.function.arguments.push_str(&args);
    }
}

/// Drops nameless fragments and fills in ids some servers leave out. Ids
/// must be unique across the whole conversation, not just this turn.
fn finish_calls(calls: Vec<ToolCall>, round: usize) -> Vec<ToolCall> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
    calls
        .into_iter()
        .filter(|c| !c.function.name.is_empty())
        .enumerate()
        .map(|(i, mut c)| {
            if c.id.is_empty() {
                c.id = format!("call_{stamp}_{round}_{i}");
            }
            c
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::FunctionDelta;

    fn frag(index: Option<usize>, id: Option<&str>, name: Option<&str>, args: &str) -> ToolCallDelta {
        ToolCallDelta {
            index,
            id: id.map(String::from),
            function: FunctionDelta { name: name.map(String::from), arguments: Some(args.into()) },
        }
    }

    #[test]
    fn merges_indexed_and_unindexed_fragments() {
        let mut calls = vec![];
        merge_call(&mut calls, frag(Some(0), Some("a"), Some("read_file"), "{\"pa"));
        merge_call(&mut calls, frag(Some(1), Some("b"), Some("web_fetch"), "{}"));
        merge_call(&mut calls, frag(Some(0), None, None, "th\":\"/x\"}"));
        assert_eq!(calls[0], ToolCall::new("a", "read_file", "{\"path\":\"/x\"}"));
        assert_eq!(calls[1], ToolCall::new("b", "web_fetch", "{}"));

        let mut calls = vec![];
        merge_call(&mut calls, frag(None, Some("x"), Some("list_files"), "{"));
        merge_call(&mut calls, frag(None, None, None, "}"));
        merge_call(&mut calls, frag(None, Some("y"), Some("search_notes"), "{}"));
        assert_eq!(calls.iter().map(|c| c.function.arguments.as_str()).collect::<Vec<_>>(), ["{}", "{}"]);

        let done = finish_calls(vec![ToolCall::new("", "f", "{}"), ToolCall::new("", "", "")], 2);
        assert_eq!(done.len(), 1);
        assert!(done[0].id.starts_with("call_") && done[0].id.ends_with("_2_0"));
    }
}
