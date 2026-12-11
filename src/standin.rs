//! A stand-in for a real model, used until a provider is wired up. It turns
//! slash commands into tool requests so the whole harness (tools, approvals,
//! transcript) can be exercised by hand.

use serde_json::json;

use std::sync::atomic::AtomicBool;

use crate::agent::{Block, Effort, Event, Message, Model, ToolSpec};

pub const HELP: &str = "I'm the stand-in, with no AI inside, so I only run the tools you ask for. Pick a real model under the message box, or try:\n\
/ls [folder]\n/read <file>\n/write <file> <text>\n/run <shell command>\n/search <words>\n/demo";

/// A sample reply that shows everything replies can draw, since there is no
/// model yet to write one.
pub const DEMO: &str = "## How Gerb shows a reply

Replies arrive **a few words at a time**, the way a model streams them. \
They can have *italic* words, `inline code`, and [links](https://www.rust-lang.org).

### What it can draw
1. Headings, up to three sizes
2. Numbered and bulleted lists
3. Quotes and code blocks

- A bullet can wrap onto a second line and still line up neatly under the first word.
- Links only open when they are web or mail links.

> Short pauses after commas, and longer ones after sentences, make it read like someone talking.

```rust
fn greet(name: &str) -> String {
    format!(\"Hello, {name}!\")
}
```

When it is done, the row underneath lets you copy it, ask again, or rate it.";

pub struct StandIn;

impl Model for StandIn {
    fn send(
        &self,
        _: &str,
        messages: &[Message],
        _: &[ToolSpec],
        _: Effort,
        _: &AtomicBool,
        _: &mut dyn FnMut(Event),
    ) -> Result<Vec<Block>, String> {
        let reply = match messages.last().map(|m| m.blocks.as_slice()) {
            // A tool just ran; its output is already on screen.
            Some([Block::ToolResult { is_error, .. }, ..]) => Block::Text(
                if *is_error {
                    "That did not work."
                } else {
                    "Done."
                }
                .into(),
            ),
            Some([Block::Text(text), ..]) => parse(text.trim()),
            _ => Block::Text(HELP.into()),
        };
        Ok(vec![reply])
    }
}

fn parse(text: &str) -> Block {
    let (command, rest) = text.split_once(' ').unwrap_or((text, ""));
    let rest = rest.trim();
    let (name, input) = match command {
        "/ls" => (
            "list_dir",
            json!({"path": if rest.is_empty() { "." } else { rest }}),
        ),
        "/read" if !rest.is_empty() => ("read_file", json!({"path": rest})),
        "/run" if !rest.is_empty() => ("run_command", json!({"command": rest})),
        "/search" if !rest.is_empty() => ("web_search", json!({"query": rest})),
        "/demo" => return Block::Text(DEMO.into()),
        "/write" if rest.contains(' ') => {
            let (path, content) = rest.split_once(' ').unwrap();
            ("write_file", json!({"path": path, "content": content}))
        }
        _ => return Block::Text(HELP.into()),
    };
    Block::ToolUse {
        id: "standin".into(),
        name: name.into(),
        input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_commands_become_tool_requests() {
        assert_eq!(
            parse("/run cargo test"),
            Block::ToolUse {
                id: "standin".into(),
                name: "run_command".into(),
                input: json!({"command": "cargo test"})
            }
        );
        assert!(matches!(parse("/ls"), Block::ToolUse { .. }));
        assert_eq!(parse("hello"), Block::Text(HELP.into()));
        assert_eq!(parse("/read"), Block::Text(HELP.into()));
    }
}
