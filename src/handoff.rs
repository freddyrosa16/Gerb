//! Handing a chat from one model to another. Claude Code and Codex each
//! keep their own session, and a local model reads the chat's messages
//! directly. When a chat moves to an agent that missed some turns, that
//! agent's next prompt starts with a short account of them, so it picks up
//! where the other left off.

use crate::agent::{Block, Message, Role};

/// An agent's own session for a chat, and how many of the chat's messages
/// it has seen.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentSession {
    /// "claude" or "codex"; empty for a session saved before Gerb kept
    /// track, which goes to whichever agent runs next.
    pub agent: String,
    pub id: String,
    pub seen: usize,
}

/// The longest account of missed turns, in characters. The newest turns
/// are kept when there is more.
const MOST: usize = 24_000;

/// Whether an agent stopped because the plan's limit ran out.
pub fn out_of_limit(problem: &str) -> bool {
    let problem = problem.to_lowercase();
    problem.contains("limit")
        && ["usage", "reached", "hit your", "rate", "quota", "resets"]
            .iter()
            .any(|w| problem.contains(w))
}

/// How many of the person's messages are in `missed`.
pub fn turns(missed: &[Message]) -> usize {
    missed
        .iter()
        .filter(|m| m.role == Role::User && m.blocks.iter().any(|b| matches!(b, Block::Text(_))))
        .count()
}

/// The prompt for an agent that missed `missed`: an account of those turns,
/// then the person's new message.
pub fn brief(missed: &[Message], text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for message in missed {
        for block in &message.blocks {
            match (message.role, block) {
                (Role::User, Block::Text(words)) => match crate::discuss::parse(words) {
                    Some((name, asked)) => {
                        lines.push(format!("Gerb, to {name}: {}", asked.trim()));
                    }
                    None => lines.push(format!("Person: {}", words.trim())),
                },
                (Role::Assistant, Block::Text(words)) if !words.trim().is_empty() => {
                    lines.push(format!("Assistant: {}", words.trim()));
                }
                (_, Block::ToolUse { name, input, .. }) => {
                    lines.push(format!("  (used {name}{})", what(input)));
                }
                (
                    _,
                    Block::ToolResult {
                        is_error: true,
                        content,
                        ..
                    },
                ) => {
                    lines.push(format!("  (it failed: {})", short(content, 160)));
                }
                _ => {}
            }
        }
    }
    // Newest first until the account is long enough, then back in order.
    let mut kept = Vec::new();
    let mut size = 0;
    for line in lines.iter().rev() {
        let line = short(line, 4_000);
        size += line.len() + 1;
        if size > MOST {
            kept.push("(earlier turns left out)".to_string());
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    format!(
        "Earlier in this conversation the person worked with another AI assistant. \
         This is what happened, oldest first. Any file changes it describes are \
         already in the folder.\n\n<earlier-conversation>\n{}\n</earlier-conversation>\n\n\
         Carry on from there. The person's new message:\n\n{text}",
        kept.join("\n")
    )
}

/// A tool call's input in a few words: the command, path or query.
fn what(input: &serde_json::Value) -> String {
    for key in [
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
    ] {
        if let Some(value) = input[key].as_str() {
            return format!(": {}", short(value, 120));
        }
    }
    String::new()
}

fn short(words: &str, most: usize) -> String {
    let words = words.trim();
    if words.chars().count() <= most {
        return words.to_string();
    }
    let cut: String = words.chars().take(most).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(role: Role, blocks: Vec<Block>) -> Message {
        Message { role, blocks }
    }

    #[test]
    fn a_brief_tells_the_missed_turns_in_order() {
        let missed = vec![
            Message::user_text("Make notes.txt say one"),
            said(
                Role::Assistant,
                vec![Block::ToolUse {
                    id: "1".into(),
                    name: "Write".into(),
                    input: json!({"file_path": "notes.txt", "content": "one"}),
                }],
            ),
            said(
                Role::User,
                vec![Block::ToolResult {
                    id: "1".into(),
                    content: "ok".into(),
                    is_error: false,
                }],
            ),
            said(Role::Assistant, vec![Block::Text("Done.".into())]),
        ];
        assert_eq!(turns(&missed), 1);
        let prompt = brief(&missed, "Now make it two");
        let person = prompt.find("Person: Make notes.txt say one").unwrap();
        let tool = prompt.find("(used Write: notes.txt)").unwrap();
        let answer = prompt.find("Assistant: Done.").unwrap();
        assert!(person < tool && tool < answer);
        assert!(prompt.ends_with("Now make it two"));
    }

    #[test]
    fn a_used_up_plan_is_told_apart_from_other_failures() {
        assert!(out_of_limit("Claude AI usage limit reached|1765300000"));
        assert!(out_of_limit(
            "You've hit your usage limit. Try again at 3:00 PM."
        ));
        assert!(!out_of_limit("not installed"));
        assert!(!out_of_limit("The file is over the size limit for reading"));
    }

    #[test]
    fn a_long_history_keeps_its_newest_turns() {
        let missed: Vec<Message> = (0..400)
            .map(|n| Message::user_text(&format!("message {n} {}", "x".repeat(100))))
            .collect();
        let prompt = brief(&missed, "next");
        assert!(prompt.contains("message 399"));
        assert!(!prompt.contains("message 0 "));
        assert!(prompt.contains("(earlier turns left out)"));
    }
}
