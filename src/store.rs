//! Keeps chats across quits: one JSON file in Application Support, written
//! after every turn and every delete. Writes go to a temporary file that is
//! then renamed over the old one, so a crash never leaves half a file.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::agent::{Block, Message, Role};

/// One saved chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub id: u64,
    pub title: String,
    /// None for a plain chat.
    pub folder: Option<PathBuf>,
    pub messages: Vec<Message>,
    /// Claude Code's and Codex's own sessions, so the next turn resumes
    /// the right one.
    pub sessions: Vec<crate::handoff::AgentSession>,
    /// How full the model's context window was after the last turn.
    pub context: Option<crate::agent::ContextUse>,
    /// One checkpoint per turn, for rewinding.
    pub checkpoints: crate::checkpoints::History,
    /// The model the chat last talked to, picked again when it is opened.
    pub model: Option<String>,
}

/// ~/Library/Application Support/Gerb/chats.json. `GERB_HOME` moves it,
/// which keeps tests and demos away from real chats.
pub fn path() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("GERB_HOME") {
        return Some(PathBuf::from(home).join("chats.json"));
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Library/Application Support/Gerb/chats.json"))
}

/// Saved chats, newest first. Nothing saved, or a file that can't be read,
/// gives an empty list: Gerb starts blank rather than not at all.
pub fn load(file: &Path) -> Vec<Saved> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value["chats"]
        .as_array()
        .map(|chats| chats.iter().filter_map(chat_from).collect())
        .unwrap_or_default()
}

pub fn save(file: &Path, chats: &[Saved]) -> Result<(), String> {
    let body = json!({
        "version": 1,
        "chats": chats.iter().map(chat_to).collect::<Vec<_>>(),
    });
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let temp = file.with_extension("json.tmp");
    let text = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    std::fs::write(&temp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, file).map_err(|e| e.to_string())
}

fn chat_to(chat: &Saved) -> Value {
    json!({
        "id": chat.id,
        "title": chat.title,
        "folder": chat.folder.as_ref().map(|f| f.display().to_string()),
        "messages": chat.messages.iter().map(message_to).collect::<Vec<_>>(),
        "sessions": chat.sessions.iter().map(|s| json!({
            "agent": s.agent, "id": s.id, "seen": s.seen,
        })).collect::<Vec<_>>(),
        "checkpoints": chat.checkpoints.to_json(),
        "model": chat.model,
        "context": chat.context.as_ref().map(|u| json!({
            "used": u.used,
            "limit": u.limit,
            "parts": u.parts.iter().map(|(l, t)| json!([l, t])).collect::<Vec<_>>(),
        })),
    })
}

fn chat_from(value: &Value) -> Option<Saved> {
    Some(Saved {
        id: value["id"].as_u64()?,
        title: value["title"].as_str()?.to_string(),
        folder: value["folder"].as_str().map(PathBuf::from),
        messages: value["messages"]
            .as_array()?
            .iter()
            .filter_map(message_from)
            .collect(),
        sessions: sessions_from(value),
        context: context_from(&value["context"]),
        checkpoints: crate::checkpoints::History::from_json(&value["checkpoints"]),
        model: value["model"].as_str().map(str::to_string),
    })
}

fn sessions_from(value: &Value) -> Vec<crate::handoff::AgentSession> {
    let listed = value["sessions"].as_array().map(|list| {
        list.iter()
            .filter_map(|s| {
                Some(crate::handoff::AgentSession {
                    agent: s["agent"].as_str()?.to_string(),
                    id: s["id"].as_str()?.to_string(),
                    seen: s["seen"].as_u64()? as usize,
                })
            })
            .collect()
    });
    // Saved before Gerb told agents apart: it saw everything.
    listed.unwrap_or_else(|| {
        let seen = value["messages"].as_array().map_or(0, Vec::len);
        value["agent_session"]
            .as_str()
            .map(|id| crate::handoff::AgentSession {
                agent: String::new(),
                id: id.to_string(),
                seen,
            })
            .into_iter()
            .collect()
    })
}

fn context_from(value: &Value) -> Option<crate::agent::ContextUse> {
    Some(crate::agent::ContextUse {
        used: value["used"].as_u64()?,
        limit: value["limit"].as_u64()?,
        parts: value["parts"]
            .as_array()?
            .iter()
            .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_u64()?)))
            .collect(),
        saved: None,
    })
}

fn message_to(message: &Message) -> Value {
    let blocks: Vec<Value> = message
        .blocks
        .iter()
        .map(|block| match block {
            Block::Text(text) => json!({"type": "text", "text": text}),
            Block::ToolUse { id, name, input } => {
                json!({"type": "tool_use", "id": id, "name": name, "input": input})
            }
            Block::ToolResult {
                id,
                content,
                is_error,
            } => json!({
                "type": "tool_result", "id": id, "content": content, "is_error": is_error,
            }),
        })
        .collect();
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    json!({"role": role, "blocks": blocks})
}

fn message_from(value: &Value) -> Option<Message> {
    let role = match value["role"].as_str()? {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return None,
    };
    let blocks = value["blocks"]
        .as_array()?
        .iter()
        .filter_map(|b| {
            let text = |key: &str| b[key].as_str().map(str::to_string);
            Some(match b["type"].as_str()? {
                "text" => Block::Text(text("text")?),
                "tool_use" => Block::ToolUse {
                    id: text("id")?,
                    name: text("name")?,
                    input: b["input"].clone(),
                },
                "tool_result" => Block::ToolResult {
                    id: text("id")?,
                    content: text("content")?,
                    is_error: b["is_error"].as_bool().unwrap_or(false),
                },
                _ => return None,
            })
        })
        .collect();
    Some(Message { role, blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chats_come_back_as_they_were_saved() {
        let dir = std::env::temp_dir().join(format!("gerb-store-{}", std::process::id()));
        let file = dir.join("chats.json");
        let chats = vec![
            Saved {
                id: 7,
                title: "Fix the crash".into(),
                folder: Some(PathBuf::from("/tmp/demo")),
                sessions: Vec::new(),
                context: None,
                checkpoints: Default::default(),
                model: None,
                messages: vec![
                    Message::user_text("main.py crashes"),
                    Message {
                        role: Role::Assistant,
                        blocks: vec![
                            Block::Text("Looking.".into()),
                            Block::ToolUse {
                                id: "c1".into(),
                                name: "read_file".into(),
                                input: json!({"path": "main.py"}),
                            },
                        ],
                    },
                    Message {
                        role: Role::User,
                        blocks: vec![Block::ToolResult {
                            id: "c1".into(),
                            content: "print(1/0)".into(),
                            is_error: false,
                        }],
                    },
                ],
            },
            Saved {
                id: 3,
                title: "Hello".into(),
                folder: None,
                sessions: Vec::new(),
                context: None,
                checkpoints: Default::default(),
                model: None,
                messages: vec![Message::user_text("hi")],
            },
        ];
        save(&file, &chats).unwrap();
        assert_eq!(load(&file), chats);
        // A broken file means no chats, not a crash.
        std::fs::write(&file, "{nope").unwrap();
        assert!(load(&file).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
