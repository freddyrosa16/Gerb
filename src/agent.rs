//! The agent loop: send the conversation to a model, run the tools it asks
//! for, feed the results back, and repeat until it answers in plain text.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use crate::tools;

/// Stops a confused model from looping forever.
pub const MAX_STEPS: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    User,
    Assistant,
}

/// One piece of a message. Messages are lists of blocks because a single
/// model reply can mix text with several tool requests.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

impl Message {
    pub fn user_text(text: &str) -> Self {
        Message {
            role: Role::User,
            blocks: vec![Block::Text(text.to_string())],
        }
    }
}

/// A tool the model may call, described with a JSON Schema for its input.
/// Model providers send these fields with each request.
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

/// How hard the model should think about a message. The person picks it by
/// holding the send button; a provider maps it onto its own setting, such as
/// thinking on or off. The stand-in ignores it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Effort {
    #[default]
    Quick,
    Think,
    ThinkDeeply,
}

/// Anything that can turn a conversation into the next assistant reply.
/// Each provider (the stand-in, Ollama) implements this one method. While
/// it works it may report text as it is written, through `on`, and it should
/// give up soon after `cancel` is set.
pub trait Model {
    fn send(
        &self,
        system: &str,
        messages: &[Message],
        tools: &[ToolSpec],
        effort: Effort,
        cancel: &AtomicBool,
        on: &mut dyn FnMut(Event),
    ) -> Result<Vec<Block>, String>;
}

/// What the loop reports to the UI while it works.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// A few more words of the reply, as the model writes them.
    TextDelta(String),
    /// A few more words of the model's private reasoning.
    Thinking(String),
    /// A whole piece of the reply. After `TextDelta`s, it is their sum.
    Text(String),
    ToolStarted(String),
    ToolFinished {
        output: String,
        is_error: bool,
    },
    /// How much of the model's context window the chat now uses.
    Context(ContextUse),
    /// The agent's to-do list for this turn, as it stands now.
    Plan(Vec<PlanStep>),
    /// What the turn used of the plan, as the agent counted it.
    Spent(Spent),
    /// How much of the person's plan is used, as the agent reported it.
    Limit(crate::limits::PlanLimit),
}

/// Tokens a turn used, summed over all its requests. `input` counts the
/// cached tokens too.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spent {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

impl Spent {
    pub fn total(&self) -> u64 {
        self.input + self.output
    }

    /// "23k tokens (21k cached)".
    pub fn words(&self) -> String {
        let k = |n: u64| {
            if n >= 1000 {
                format!("{}k", (n + 500) / 1000)
            } else {
                n.to_string()
            }
        };
        if self.cached > 0 {
            format!("{} tokens ({} cached)", k(self.total()), k(self.cached))
        } else {
            format!("{} tokens", k(self.total()))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StepState {
    Waiting,
    Running,
    Done,
}

/// One step of the agent's plan.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    /// The agent's own id for it, so later updates find it.
    pub id: String,
    pub title: String,
    /// What it is doing, said while the step runs ("Reading main.py").
    pub doing: Option<String>,
    pub state: StepState,
}

/// Follows the agent's plan through its to-do tools: Claude Code's
/// TodoWrite, TaskCreate and TaskUpdate, and Codex's to-do list, which Gerb
/// keeps in TodoWrite's shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanTracker {
    pub steps: Vec<PlanStep>,
}

impl PlanTracker {
    pub fn is_plan_tool(name: &str) -> bool {
        matches!(name, "TodoWrite" | "TaskCreate" | "TaskUpdate")
    }

    /// Takes in one to-do tool call; false if `name` isn't one.
    pub fn apply(&mut self, name: &str, input: &Value) -> bool {
        let text = |v: &Value| v.as_str().map(str::to_string).filter(|t| !t.is_empty());
        match name {
            "TodoWrite" => {
                let todos = input["todos"].as_array().cloned().unwrap_or_default();
                self.steps = todos
                    .iter()
                    .enumerate()
                    .filter_map(|(n, todo)| {
                        Some(PlanStep {
                            id: text(&todo["id"]).unwrap_or_else(|| (n + 1).to_string()),
                            title: text(&todo["content"])?,
                            doing: text(&todo["activeForm"]),
                            state: step_state(todo["status"].as_str().unwrap_or("")),
                        })
                    })
                    .collect();
            }
            "TaskCreate" => {
                if let Some(title) = text(&input["subject"]) {
                    self.steps.push(PlanStep {
                        id: (self.steps.len() + 1).to_string(),
                        title,
                        doing: text(&input["activeForm"]),
                        state: StepState::Waiting,
                    });
                }
            }
            "TaskUpdate" => {
                let id = match &input["taskId"] {
                    Value::Number(n) => n.to_string(),
                    other => other.as_str().unwrap_or("").to_string(),
                };
                let id = id.trim_start_matches('#').to_string();
                if input["status"] == "deleted" {
                    self.steps.retain(|s| s.id != id);
                } else if let Some(step) = self.steps.iter_mut().find(|s| s.id == id) {
                    if let Some(status) = input["status"].as_str() {
                        step.state = step_state(status);
                    }
                    if let Some(title) = text(&input["subject"]) {
                        step.title = title;
                    }
                    if let Some(doing) = text(&input["activeForm"]) {
                        step.doing = Some(doing);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// TaskCreate's answer names the id it gave ("Task #4 created"); the
    /// newest step takes it.
    pub fn created(&mut self, answer: &str) {
        let Some(rest) = answer.split('#').nth(1) else {
            return;
        };
        let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let (false, Some(step)) = (id.is_empty(), self.steps.last_mut()) {
            step.id = id;
        }
    }
}

fn step_state(status: &str) -> StepState {
    match status {
        "in_progress" => StepState::Running,
        "completed" => StepState::Done,
        _ => StepState::Waiting,
    }
}

/// How full the model's context window is, by part, as the agent reports.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextUse {
    pub used: u64,
    pub limit: u64,
    /// In the order they fill the window, such as ("System prompt", 4200).
    pub parts: Vec<(String, u64)>,
    /// Tokens a compact just saved.
    pub saved: Option<u64>,
}

impl ContextUse {
    pub fn share(&self) -> f64 {
        if self.limit == 0 {
            0.0
        } else {
            (self.used as f64 / self.limit as f64).min(1.0)
        }
    }

    pub fn part(&self, label: &str) -> u64 {
        self.parts
            .iter()
            .find(|(name, _)| name == label)
            .map_or(0, |(_, tokens)| *tokens)
    }
}

/// How the loop talks to whoever is hosting it (the window, or a test).
pub trait Host {
    fn emit(&mut self, event: Event);
    /// Ask the person whether a risky tool call may run.
    fn approve(&mut self, ask: &tools::Ask) -> bool;
}

/// Runs one user turn. `messages` already ends with the user's message and
/// grows as the turn goes on, so the next turn sees the full history.
/// Said to a model that answered without the picture it was asked for.
const PICTURE_REMINDER: &str = "You were asked for a picture and haven't shown one. Open the \
product's own page with read_page, take a picture link from its list of pictures, and answer \
again with the picture on a line of its own as ![its name](link).";

/// Whether a message asks to see something: "send image of it", "foto".
fn asks_for_picture(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "image", "picture", "photo", "pic ", "pics", "foto", "imagen",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

pub fn run_turn(
    model: &dyn Model,
    system: &str,
    workspace: &Path,
    messages: &mut Vec<Message>,
    host: &mut dyn Host,
    cancel: &AtomicBool,
    effort: Effort,
) -> Result<(), String> {
    // A chat with no folder can't use the file tools.
    let specs: Vec<ToolSpec> = tools::specs()
        .into_iter()
        .filter(|spec| match spec.name {
            // Offered only while the globe is on, so the model doesn't
            // waste a step on a search that would be refused.
            "web_search" | "read_page" => tools::WEB_SEARCH_ON.load(Ordering::Relaxed),
            _ => !workspace.as_os_str().is_empty(),
        })
        // Gerb Memory's tools, as Claude and ChatGPT have them.
        .chain(
            (crate::memory::on() && crate::memory::design().tools)
                .then(memory_specs)
                .into_iter()
                .flatten(),
        )
        .collect();
    let mut searches = 0;
    // A small model often answers with links when a picture was asked for;
    // it is reminded once, and the reminder leaves no trace in the chat.
    let wants_picture = tools::WEB_SEARCH_ON.load(Ordering::Relaxed)
        && messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User && m.blocks.iter().any(|b| matches!(b, Block::Text(_))))
            .is_some_and(|m| {
                m.blocks
                    .iter()
                    .any(|b| matches!(b, Block::Text(t) if asks_for_picture(t)))
            });
    let mut reminded: Option<usize> = None;
    for _ in 0..MAX_STEPS {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped.".into());
        }
        let blocks = model.send(system, messages, &specs, effort, cancel, &mut |event| {
            host.emit(event)
        })?;
        // Save the reply before running tools: the model must see its own
        // tool request next to the result, or the API rejects the history.
        messages.push(Message {
            role: Role::Assistant,
            blocks: blocks.clone(),
        });

        let mut results = Vec::new();
        for block in &blocks {
            match block {
                Block::Text(text) if !text.trim().is_empty() => {
                    host.emit(Event::Text(text.trim().to_string()));
                }
                Block::ToolUse { id, name, input } => {
                    // Past the search limit the model is told so, quietly:
                    // nothing shows in the chat for a search that never ran.
                    if name == "web_search" {
                        searches += 1;
                        if searches > tools::SEARCHES_PER_TURN {
                            results.push(Block::ToolResult {
                                id: id.clone(),
                                content: "Search limit for this message reached. Answer with \
                                          what the earlier searches found."
                                    .into(),
                                is_error: true,
                            });
                            continue;
                        }
                    }
                    let outcome = if matches!(name.as_str(), "remember" | "search_memory") {
                        memory_tool(workspace, name, input, messages, host)
                    } else {
                        run_tool(workspace, name, input, host, cancel)
                    };
                    let (content, is_error) = match outcome {
                        Ok(output) => (output, false),
                        Err(error) => (error, true),
                    };
                    host.emit(Event::ToolFinished {
                        output: content.clone(),
                        is_error,
                    });
                    results.push(Block::ToolResult {
                        id: id.clone(),
                        content,
                        is_error,
                    });
                }
                Block::Text(_) | Block::ToolResult { .. } => {}
            }
        }
        if results.is_empty() {
            let shown = blocks
                .iter()
                .any(|b| matches!(b, Block::Text(t) if t.contains("![")));
            if wants_picture && !shown && reminded.is_none() {
                reminded = Some(messages.len());
                messages.push(Message::user_text(PICTURE_REMINDER));
                continue;
            }
            // The reminder and the answer before it go; the better one stays.
            if let Some(at) = reminded {
                messages.drain(at - 1..=at);
            }
            return Ok(()); // Plain text answer: the turn is over.
        }
        // Errors and denials go back as results too, so the model can adapt.
        messages.push(Message {
            role: Role::User,
            blocks: results,
        });
    }
    Err(format!(
        "Stopped after {MAX_STEPS} steps without a final answer."
    ))
}

fn memory_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "remember",
            description: crate::memory::REMEMBER,
            schema: crate::memory::remember_schema(),
        },
        ToolSpec {
            name: "search_memory",
            description: crate::memory::SEARCH,
            schema: crate::memory::search_schema(),
        },
    ]
}

/// Gerb Memory for a local model: a note's quote is checked against what
/// the person said in this chat, as for Claude and ChatGPT.
fn memory_tool(
    workspace: &Path,
    name: &str,
    input: &Value,
    messages: &[Message],
    host: &mut dyn Host,
) -> Result<String, String> {
    host.emit(Event::ToolStarted(tools::describe(name, input)));
    let path = crate::memory::file().ok_or("Memory isn't available.")?;
    let said: String = messages
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| &m.blocks)
        .filter_map(|b| match b {
            Block::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let project = crate::memory::project(workspace);
    let (text, failed) = crate::memory::call(name, input, (project.as_deref(), &path), &said);
    if failed {
        Err(text)
    } else {
        Ok(text)
    }
}

fn run_tool(
    workspace: &Path,
    name: &str,
    input: &Value,
    host: &mut dyn Host,
    cancel: &AtomicBool,
) -> Result<String, String> {
    // Small models reach for curl to open a page; that is read_page's work,
    // and read_page needs no approval and lists the page's pictures.
    let fetched = (name == "run_command" && tools::WEB_SEARCH_ON.load(Ordering::Relaxed))
        .then(|| tools::fetched_url(input["command"].as_str().unwrap_or("")))
        .flatten()
        .map(|url| json!({ "url": url }));
    let (name, input) = match &fetched {
        Some(page) => ("read_page", page),
        None => (name, input),
    };
    let description = tools::describe(name, input);
    host.emit(Event::ToolStarted(description.clone()));
    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped by the user.".into());
    }
    // A chat with no folder can talk and search the web, nothing more.
    if workspace.as_os_str().is_empty() && !matches!(name, "web_search" | "read_page") {
        return Err(tools::NO_FOLDER.into());
    }
    if tools::needs_approval(name) && !host.approve(&tools::ask(workspace, name, input)) {
        return Err("Denied by the user.".into());
    }
    tools::execute_until(workspace, name, input, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_for_a_picture_is_noticed() {
        assert!(asks_for_picture("find it on amazon and send image of it"));
        assert!(asks_for_picture("mándame una foto"));
        assert!(!asks_for_picture("what does main.py do?"));
    }
    use serde_json::json;
    use std::cell::RefCell;

    /// A fake model that replays scripted replies and records what it was sent.
    struct Script {
        replies: RefCell<Vec<Vec<Block>>>,
        seen: RefCell<Vec<Vec<Message>>>,
    }

    impl Script {
        fn new(mut replies: Vec<Vec<Block>>) -> Self {
            replies.reverse();
            Script {
                replies: RefCell::new(replies),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl Model for Script {
        fn send(
            &self,
            _: &str,
            messages: &[Message],
            _: &[ToolSpec],
            _: Effort,
            _: &AtomicBool,
            _: &mut dyn FnMut(Event),
        ) -> Result<Vec<Block>, String> {
            self.seen.borrow_mut().push(messages.to_vec());
            self.replies
                .borrow_mut()
                .pop()
                .ok_or_else(|| "script ran out".to_string())
        }
    }

    struct TestHost {
        events: Vec<Event>,
        allow: bool,
        asked: Vec<String>,
    }

    impl Host for TestHost {
        fn emit(&mut self, event: Event) {
            self.events.push(event);
        }
        fn approve(&mut self, ask: &tools::Ask) -> bool {
            self.asked.push(ask.tool.clone());
            self.allow
        }
    }

    fn host(allow: bool) -> TestHost {
        TestHost {
            events: Vec::new(),
            allow,
            asked: Vec::new(),
        }
    }

    fn tool_use(name: &str, input: Value) -> Block {
        Block::ToolUse {
            id: "t1".into(),
            name: name.into(),
            input,
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gerb-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tool_result_is_fed_back_to_the_model() {
        let dir = temp_dir("feedback");
        std::fs::write(dir.join("note.txt"), "hello from disk").unwrap();
        let model = Script::new(vec![
            vec![tool_use("read_file", json!({"path": "note.txt"}))],
            vec![Block::Text("It says hello.".into())],
        ]);
        let mut messages = vec![Message::user_text("what is in note.txt?")];
        let mut h = host(true);
        run_turn(
            &model,
            "",
            &dir,
            &mut messages,
            &mut h,
            &AtomicBool::new(false),
            Effort::Quick,
        )
        .unwrap();

        // user, assistant tool request, tool result, final answer
        assert_eq!(messages.len(), 4);
        assert_eq!(
            messages[2].blocks,
            vec![Block::ToolResult {
                id: "t1".into(),
                content: "hello from disk".into(),
                is_error: false
            }]
        );
        // The second model call saw the tool result.
        assert_eq!(model.seen.borrow()[1].len(), 3);
        assert_eq!(h.events.last(), Some(&Event::Text("It says hello.".into())));
        assert!(h.asked.is_empty(), "reading a file needs no approval");
    }

    #[test]
    fn denied_command_does_not_run_and_the_model_is_told() {
        let dir = temp_dir("denied");
        let model = Script::new(vec![
            vec![tool_use(
                "run_command",
                json!({"command": "touch made.txt"}),
            )],
            vec![Block::Text("OK, I will not.".into())],
        ]);
        let mut messages = vec![Message::user_text("make a file")];
        let mut h = host(false);
        run_turn(
            &model,
            "",
            &dir,
            &mut messages,
            &mut h,
            &AtomicBool::new(false),
            Effort::Quick,
        )
        .unwrap();

        assert_eq!(h.asked.len(), 1);
        assert!(!dir.join("made.txt").exists());
        assert_eq!(
            messages[2].blocks,
            vec![Block::ToolResult {
                id: "t1".into(),
                content: "Denied by the user.".into(),
                is_error: true
            }]
        );
    }

    #[test]
    fn a_message_gets_three_searches_at_most() {
        let search = |n: u32| Block::ToolUse {
            id: format!("s{n}"),
            name: "web_search".into(),
            input: json!({"query": "rust"}),
        };
        let model = Script::new(vec![
            vec![search(1), search(2), search(3), search(4)],
            vec![Block::Text("Done.".into())],
        ]);
        // Off, so no search reaches the network in a test.
        tools::WEB_SEARCH_ON.store(false, Ordering::Relaxed);
        let mut messages = vec![Message::user_text("look it up")];
        let mut h = host(true);
        run_turn(
            &model,
            "",
            Path::new(""),
            &mut messages,
            &mut h,
            &AtomicBool::new(false),
            Effort::Quick,
        )
        .unwrap();
        let Block::ToolResult { content, .. } = &messages[2].blocks[3] else {
            panic!("expected a result");
        };
        assert!(content.contains("limit"), "{content}");
    }

    #[test]
    fn a_chat_with_no_folder_cannot_touch_files() {
        let model = Script::new(vec![
            vec![tool_use(
                "run_command",
                json!({"command": "touch made.txt"}),
            )],
            vec![Block::Text("Pick a folder first.".into())],
        ]);
        let mut messages = vec![Message::user_text("make a file")];
        let mut h = host(true);
        run_turn(
            &model,
            "",
            Path::new(""),
            &mut messages,
            &mut h,
            &AtomicBool::new(false),
            Effort::Quick,
        )
        .unwrap();
        assert!(h.asked.is_empty(), "nothing to approve without a folder");
        assert_eq!(
            messages[2].blocks,
            vec![Block::ToolResult {
                id: "t1".into(),
                content: tools::NO_FOLDER.into(),
                is_error: true
            }]
        );
    }

    #[test]
    fn a_tool_error_is_a_result_not_a_crash() {
        let dir = temp_dir("error");
        let model = Script::new(vec![
            vec![tool_use("read_file", json!({"path": "missing.txt"}))],
            vec![Block::Text("That file does not exist.".into())],
        ]);
        let mut messages = vec![Message::user_text("read missing.txt")];
        run_turn(
            &model,
            "",
            &dir,
            &mut messages,
            &mut host(true),
            &AtomicBool::new(false),
            Effort::Quick,
        )
        .unwrap();
        assert!(matches!(
            &messages[2].blocks[0],
            Block::ToolResult { is_error: true, .. }
        ));
    }

    #[test]
    fn the_loop_stops_at_the_step_limit() {
        let dir = temp_dir("limit");
        let replies = (0..MAX_STEPS + 5)
            .map(|_| vec![tool_use("list_dir", json!({"path": "."}))])
            .collect();
        let model = Script::new(replies);
        let mut messages = vec![Message::user_text("loop")];
        let result = run_turn(
            &model,
            "",
            &dir,
            &mut messages,
            &mut host(true),
            &AtomicBool::new(false),
            Effort::Quick,
        );
        assert!(result.unwrap_err().contains("25 steps"));
        assert_eq!(model.seen.borrow().len(), MAX_STEPS);
    }

    #[test]
    fn the_chosen_effort_reaches_the_model() {
        struct Spy(std::cell::Cell<Option<Effort>>);
        impl Model for Spy {
            fn send(
                &self,
                _: &str,
                _: &[Message],
                _: &[ToolSpec],
                effort: Effort,
                _: &AtomicBool,
                _: &mut dyn FnMut(Event),
            ) -> Result<Vec<Block>, String> {
                self.0.set(Some(effort));
                Ok(vec![Block::Text("ok".into())])
            }
        }
        let spy = Spy(std::cell::Cell::new(None));
        let mut messages = vec![Message::user_text("hi")];
        let cancel = AtomicBool::new(false);
        run_turn(
            &spy,
            "",
            Path::new("."),
            &mut messages,
            &mut host(true),
            &cancel,
            Effort::ThinkDeeply,
        )
        .unwrap();
        assert_eq!(spy.0.get(), Some(Effort::ThinkDeeply));
    }
}
