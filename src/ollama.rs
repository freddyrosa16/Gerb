//! A real model: one running on this Mac through Ollama (ollama.com). Free,
//! private (nothing leaves the Mac) and no key to set up. Gerb talks to
//! Ollama's local HTTP server with plain sockets, so it needs no HTTP crate:
//! the server is on this machine and speaks plain HTTP/1.1.
//!
//! Replies stream: Ollama sends one JSON object per line as the model
//! writes, and each piece of text goes to the window as it arrives.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use crate::agent::{Block, Effort, Event, Message, Model, Role, ToolSpec};

const ADDRESS: &str = "127.0.0.1:11434";

/// One model Ollama has downloaded.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub name: String,
    /// Such as "4.7B", as Ollama reports it.
    pub size: String,
    pub family: String,
}

/// The models Ollama has, or an empty list if Ollama is not running.
#[cfg_attr(test, allow(dead_code))]
pub fn installed() -> Vec<Installed> {
    let Ok(body) = request("GET", "/api/tags", None, Duration::from_millis(800)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return Vec::new();
    };
    let mut models: Vec<Installed> = value["models"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|m| {
                    Some(Installed {
                        name: m["name"].as_str()?.to_string(),
                        size: m["details"]["parameter_size"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| size_from_tag(m["name"].as_str().unwrap_or(""))),
                        family: m["details"]["family"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    models.sort_by(|a, b| billions(&a.size).total_cmp(&billions(&b.size)));
    models
}

/// Some models (MLX ones) leave the size out; their tag usually says it,
/// as in "qwen3.5:4b" or "qwen3.5:2b-nvfp4".
pub fn size_from_tag(name: &str) -> String {
    let tag = name.rsplit_once(':').map_or("", |(_, tag)| tag);
    let lead: String = tag
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    match tag[lead.len()..].chars().next() {
        Some(unit @ ('b' | 'B' | 'm' | 'M')) if !lead.is_empty() => {
            format!("{lead}{}", unit.to_ascii_uppercase())
        }
        _ => String::new(),
    }
}

/// "4.7B" is 4.7, "900M" is 0.9.
pub fn billions(size: &str) -> f64 {
    let size = size.trim();
    let (number, unit) = size.split_at(size.len().saturating_sub(1));
    let number: f64 = number.parse().unwrap_or(0.0);
    match unit {
        "B" | "b" => number,
        "M" | "m" => number / 1000.0,
        _ => 0.0,
    }
}

pub struct Ollama {
    pub model: String,
}

impl Model for Ollama {
    fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        effort: Effort,
        cancel: &AtomicBool,
        on: &mut dyn FnMut(Event),
    ) -> Result<Vec<Block>, String> {
        let body = request_body(&self.model, system, messages, tools, effort);
        let stream = open("POST", "/api/chat", Some(&body))?;
        // A short read timeout, so Stop is noticed while the model is quiet.
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(stream);
        let chunked = read_head(&mut reader, cancel)?;
        let mut lines = Lines::new(chunked);
        let mut text = String::new();
        let mut calls = Vec::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Stopped.".into());
            }
            let line = match lines.next(&mut reader) {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(e) if is_timeout(&e) => continue,
                Err(e) => return Err(format!("Lost the connection to Ollama: {e}")),
            };
            if line.trim().is_empty() {
                continue;
            }
            let chunk: Value = serde_json::from_str(&line)
                .map_err(|e| format!("Ollama sent something unreadable: {e}"))?;
            if let Some(error) = chunk["error"].as_str() {
                return Err(format!("Ollama: {error}"));
            }
            let message = &chunk["message"];
            if let Some(thought) = message["thinking"].as_str().filter(|t| !t.is_empty()) {
                on(Event::Thinking(thought.to_string()));
            }
            if let Some(piece) = message["content"].as_str().filter(|t| !t.is_empty()) {
                text.push_str(piece);
                on(Event::TextDelta(piece.to_string()));
            }
            if let Some(list) = message["tool_calls"].as_array() {
                calls.extend(list.iter().cloned());
            }
            if chunk["done"].as_bool() == Some(true) {
                break;
            }
        }
        Ok(blocks(text, &calls))
    }
}

/// What the model wrote, as Gerb's blocks: the text, then each tool call.
fn blocks(text: String, calls: &[Value]) -> Vec<Block> {
    let mut out = Vec::new();
    if !text.trim().is_empty() {
        out.push(Block::Text(text));
    }
    for (n, call) in calls.iter().enumerate() {
        let function = &call["function"];
        let Some(name) = function["name"].as_str() else {
            continue;
        };
        // Some models send the arguments as a JSON string, not an object.
        let input = match &function["arguments"] {
            Value::String(raw) => serde_json::from_str(raw).unwrap_or(json!({})),
            other => other.clone(),
        };
        let id = call["id"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("call_{n}"));
        out.push(Block::ToolUse {
            id,
            name: name.to_string(),
            input,
        });
    }
    out
}

/// The request Ollama's /api/chat expects.
fn request_body(
    model: &str,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    effort: Effort,
) -> Vec<u8> {
    let mut list = vec![json!({"role": "system", "content": system})];
    // A tool result names its tool, which Ollama wants and Gerb keeps by id.
    let mut names = std::collections::HashMap::new();
    for message in messages {
        match message.role {
            Role::User => {
                for block in &message.blocks {
                    match block {
                        Block::Text(text) => list.push(json!({"role": "user", "content": text})),
                        Block::ToolResult { id, content, .. } => list.push(json!({
                            "role": "tool",
                            "tool_name": names.get(id).cloned().unwrap_or_default(),
                            "content": content,
                        })),
                        Block::ToolUse { .. } => {}
                    }
                }
            }
            Role::Assistant => {
                let mut content = String::new();
                let mut calls = Vec::new();
                for block in &message.blocks {
                    match block {
                        Block::Text(text) => content.push_str(text),
                        Block::ToolUse { id, name, input } => {
                            names.insert(id.clone(), name.clone());
                            calls.push(
                                json!({"id": id, "function": {"name": name, "arguments": input}}),
                            );
                        }
                        Block::ToolResult { .. } => {}
                    }
                }
                let mut entry = json!({"role": "assistant", "content": content});
                if !calls.is_empty() {
                    entry["tool_calls"] = Value::Array(calls);
                }
                list.push(entry);
            }
        }
    }
    let tools: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.schema,
            }})
        })
        .collect();
    let think = match effort {
        Effort::Quick => json!(false),
        Effort::Think | Effort::ThinkDeeply => json!(true),
    };
    let mut body = json!({
        "model": model,
        "messages": list,
        "stream": true,
        "think": think,
        // Room for long files and tool output. Ollama's default is small.
        "options": {"num_ctx": 16384},
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    serde_json::to_vec(&body).unwrap_or_default()
}

// ---- A very small HTTP/1.1 client, for this one local server.

fn open(method: &str, path: &str, body: Option<&[u8]>) -> Result<TcpStream, String> {
    let address: SocketAddr = ADDRESS.parse().map_err(|_| "bad address".to_string())?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .map_err(|_| "Ollama is not running. Open the Ollama app, then try again.".to_string())?;
    let body = body.unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {ADDRESS}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body))
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

/// One short answer as JSON from a local model, without streaming: for
/// Gerb's own small jobs, such as picking out what to remember. None when
/// Ollama isn't running or doesn't answer in time.
pub fn ask_json(model: &str, system: &str, user: &str, timeout: Duration) -> Option<Value> {
    let body = json!({
        "model": model,
        "stream": false,
        "format": "json",
        "think": false,
        "options": {"temperature": 0},
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
    });
    let bytes = request(
        "POST",
        "/api/chat",
        Some(body.to_string().as_bytes()),
        timeout,
    )
    .ok()?;
    let reply: Value = serde_json::from_slice(&bytes).ok()?;
    serde_json::from_str(reply["message"]["content"].as_str()?).ok()
}

/// A whole response, for small requests such as the model list.
#[cfg_attr(test, allow(dead_code))]
fn request(
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let stream = open(method, path, body)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let chunked = read_head(&mut reader, &AtomicBool::new(false))?;
    let mut lines = Lines::new(chunked);
    let mut out = Vec::new();
    while let Some(line) = lines.next(&mut reader).map_err(|e| e.to_string())? {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    Ok(out)
}

/// Reads the status line and headers. Returns whether the body is chunked.
fn read_head(reader: &mut impl BufRead, cancel: &AtomicBool) -> Result<bool, String> {
    let mut chunked = false;
    let mut status = None;
    let mut line = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped.".into());
        }
        match reader.read_line(&mut line) {
            Ok(0) => return Err("Ollama closed the connection.".into()),
            Ok(_) => {}
            // The model is still loading; the line so far stays in `line`.
            Err(e) if is_timeout(&e) => continue,
            Err(e) => return Err(e.to_string()),
        }
        let header = line.trim_end().to_string();
        line.clear();
        if status.is_none() {
            status = header.split(' ').nth(1).map(str::to_string);
            continue;
        }
        if header.is_empty() {
            break;
        }
        let lower = header.to_lowercase();
        if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
            chunked = true;
        }
    }
    match status.as_deref() {
        Some("200") => Ok(chunked),
        Some("404") => Err("Ollama doesn't have this model. Pick another one.".into()),
        Some(code) => Err(format!("Ollama answered with an error ({code}).")),
        None => Err("Ollama sent no answer.".into()),
    }
}

fn is_timeout(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Splits a response body into lines, undoing chunked encoding. Partial
/// data survives read timeouts, so a slow model never loses words.
struct Lines {
    chunked: bool,
    /// Bytes of body not yet split into lines.
    pending: Vec<u8>,
    /// Left in the current chunk; None between chunks.
    left: Option<usize>,
    size_line: String,
    ended: bool,
}

impl Lines {
    fn new(chunked: bool) -> Lines {
        Lines {
            chunked,
            pending: Vec::new(),
            left: None,
            size_line: String::new(),
            ended: false,
        }
    }

    fn next(&mut self, reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
        loop {
            if let Some(at) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=at).collect();
                return Ok(Some(String::from_utf8_lossy(&line).trim_end().to_string()));
            }
            if self.ended {
                if self.pending.is_empty() {
                    return Ok(None);
                }
                let rest = std::mem::take(&mut self.pending);
                return Ok(Some(String::from_utf8_lossy(&rest).trim_end().to_string()));
            }
            self.fill(reader)?;
        }
    }

    fn fill(&mut self, reader: &mut impl BufRead) -> std::io::Result<()> {
        if !self.chunked {
            let mut buf = [0u8; 4096];
            let n = reader.read(&mut buf)?;
            if n == 0 {
                self.ended = true;
            }
            self.pending.extend_from_slice(&buf[..n]);
            return Ok(());
        }
        match self.left {
            None => {
                if reader.read_line(&mut self.size_line)? == 0 {
                    self.ended = true;
                    return Ok(());
                }
                if !self.size_line.ends_with('\n') {
                    return Ok(());
                }
                let size = self.size_line.trim();
                let size = usize::from_str_radix(size.split(';').next().unwrap_or(""), 16);
                self.size_line.clear();
                match size {
                    Ok(0) => self.ended = true,
                    Ok(size) => self.left = Some(size),
                    Err(_) => {} // the blank line after a chunk
                }
            }
            Some(left) => {
                let mut buf = vec![0u8; left.min(8192)];
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    self.ended = true;
                }
                self.pending.extend_from_slice(&buf[..n]);
                self.left = match left - n {
                    0 => None,
                    rest => Some(rest),
                };
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_lines_are_put_back_together() {
        // Two JSON lines, split across chunks in awkward places.
        let body = b"5\r\n{\"a\":\r\n7\r\n1}\n{\"b\"\r\n4\r\n:2}\n\r\n0\r\n\r\n";
        let mut reader = BufReader::new(&body[..]);
        let mut lines = Lines::new(true);
        assert_eq!(
            lines.next(&mut reader).unwrap().as_deref(),
            Some("{\"a\":1}")
        );
        assert_eq!(
            lines.next(&mut reader).unwrap().as_deref(),
            Some("{\"b\":2}")
        );
        assert_eq!(lines.next(&mut reader).unwrap(), None);
    }

    #[test]
    fn tool_calls_become_blocks() {
        let calls = vec![
            json!({"id": "c1", "function": {"name": "list_dir", "arguments": {"path": "."}}}),
            json!({"function": {"name": "read_file", "arguments": "{\"path\":\"a.txt\"}"}}),
        ];
        let out = blocks("Looking.".into(), &calls);
        assert_eq!(out[0], Block::Text("Looking.".into()));
        assert_eq!(
            out[2],
            Block::ToolUse {
                id: "call_1".into(),
                name: "read_file".into(),
                input: json!({"path": "a.txt"})
            }
        );
    }

    #[test]
    fn tool_results_carry_their_tool_name() {
        let messages = vec![
            Message::user_text("hi"),
            Message {
                role: Role::Assistant,
                blocks: vec![Block::ToolUse {
                    id: "c1".into(),
                    name: "list_dir".into(),
                    input: json!({"path": "."}),
                }],
            },
            Message {
                role: Role::User,
                blocks: vec![Block::ToolResult {
                    id: "c1".into(),
                    content: "a.txt".into(),
                    is_error: false,
                }],
            },
        ];
        let body: Value =
            serde_json::from_slice(&request_body("m", "sys", &messages, &[], Effort::Think))
                .unwrap();
        assert_eq!(body["messages"][3]["role"], "tool");
        assert_eq!(body["messages"][3]["tool_name"], "list_dir");
        assert_eq!(body["think"], true);
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn sizes_read_as_billions() {
        assert_eq!(billions("4.7B"), 4.7);
        assert_eq!(billions("900M"), 0.9);
        assert_eq!(billions(""), 0.0);
        assert_eq!(size_from_tag("qwen3.5:2b-nvfp4"), "2B");
        assert_eq!(size_from_tag("qwen3.5:9b"), "9B");
        assert_eq!(size_from_tag("llama3:latest"), "");
    }
}
