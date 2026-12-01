//! Chats as Markdown (for reading) or JSONL (one message per line, for tools).

use serde_json::json;

use crate::llm::Role;
use crate::store::{Conversation, StoredMessage};

/// One chat as Markdown: the user's and assistant's text, tool calls with
/// their arguments, and tool results in collapsible blocks.
pub fn markdown(c: &Conversation, messages: &[StoredMessage]) -> String {
    let mut out = format!("# {}\n\n", c.title);
    if c.kind != "chat" {
        out.push_str(&format!("_{} chat_\n\n", c.kind));
    }
    for m in messages {
        match m.role {
            Role::System => continue,
            Role::User => out.push_str(&format!("## You\n\n{}\n\n", m.content.trim())),
            Role::Assistant => {
                if !m.content.trim().is_empty() {
                    out.push_str(&format!("## Archer\n\n{}\n\n", m.content.trim()));
                }
                for call in &m.tool_calls {
                    out.push_str(&format!("**Tool call** `{}`\n\n```json\n{}\n```\n\n", call.function.name, call.function.arguments));
                }
            }
            Role::Tool => {
                let fence = if m.content.contains("```") { "````" } else { "```" };
                out.push_str(&format!("<details><summary>Tool result</summary>\n\n{fence}\n{}\n{fence}\n\n</details>\n\n", m.content.trim_end()));
            }
        }
    }
    out
}

/// One JSON object per message: role, content, tool calls and the call a
/// tool result answers, plus the chat it belongs to.
pub fn jsonl(c: &Conversation, messages: &[StoredMessage]) -> String {
    messages
        .iter()
        .map(|m| {
            json!({
                "conversation_id": c.id,
                "conversation_title": c.title,
                "role": m.role,
                "content": m.content,
                "reasoning": m.reasoning,
                "tool_calls": m.tool_calls,
                "tool_call_id": m.tool_call_id,
                "created_at": m.created_at,
            })
            .to_string()
                + "\n"
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Message, ToolCall};
    use crate::store::Store;

    #[test]
    fn exports_markdown_and_jsonl() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("Weather").unwrap();
        s.add_message(c.id, &Message::user("Weather?"), "").unwrap();
        s.add_message(c.id, &Message { tool_calls: vec![ToolCall::new("a", "web_fetch", "{\"url\":\"x\"}")], ..Message::assistant("") }, "").unwrap();
        s.add_message(c.id, &Message::tool_result("a", "Sunny"), "").unwrap();
        s.add_message(c.id, &Message::assistant("It's sunny."), "").unwrap();
        let msgs = s.messages(c.id).unwrap();

        let md = markdown(&c, &msgs);
        assert!(md.starts_with("# Weather\n\n## You\n\nWeather?"));
        assert!(md.contains("`web_fetch`") && md.contains("Sunny") && md.ends_with("## Archer\n\nIt's sunny.\n\n"));

        let lines: Vec<serde_json::Value> = jsonl(&c, &msgs).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[1]["tool_calls"][0]["function"]["name"], "web_fetch");
        assert_eq!((lines[2]["role"].as_str(), lines[2]["tool_call_id"].as_str()), (Some("tool"), Some("a")));
    }
}
