//! Compare: one prompt to two models at once. Each works in its own copy
//! of the folder, so neither touches the real files or the other's work.
//! The person reads both answers side by side and keeps one: its changes
//! go into the folder and its answer into the chat. The other is thrown
//! away.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Sender};

use crate::agent::{self, Effort, Event, Host, Message};
use crate::cli;
use crate::ollama::Ollama;

/// One side of a comparison: the model and how it was picked.
#[derive(Clone, Debug)]
pub struct Lane {
    /// As `Picker::chosen` gives it.
    pub model: Option<String>,
    pub choice: cli::Choice,
    pub name: String,
    pub logo: String,
}

/// What one side did, kept until the person picks one.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// Its copy of the folder; None for a chat without one.
    pub copy: Option<PathBuf>,
    /// What it added to the conversation, starting with the person's words.
    pub messages: Vec<Message>,
    pub files: Vec<(char, String)>,
}

/// Events from one side, for its column.
pub enum LaneEvent {
    Agent(Event),
    Done {
        result: Result<(), String>,
        files: Vec<(char, String)>,
        /// What it changed, as a reviewer is shown it, for the verdict.
        diff: crate::checkpoints::ReviewDiff,
    },
}

/// How much of each side's changes the verdict sees in full, in bytes.
const VERDICT_DIFF: usize = 6_000;

/// Where the copies go: Gerb's own folder, never the project.
fn copies_dir() -> PathBuf {
    let base = match std::env::var("GERB_HOME") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("Library/Application Support/Gerb"),
    };
    base.join("Compare")
}

/// The copy for one side, named after the folder so the agent sees a
/// familiar name.
pub fn copy_path(folder: &Path, chat: u64, lane: usize) -> PathBuf {
    let name = folder
        .file_name()
        .map_or("folder".into(), |n| n.to_string_lossy().into_owned());
    copies_dir().join(format!("{chat}-{}", lane + 1)).join(name)
}

/// Runs both sides at once and waits for both. `send` gets each side's
/// events; `ask` is how a side asks the person before running a command.
#[allow(clippy::too_many_arguments)]
pub fn run(
    chat: u64,
    folder: &Path,
    text: &str,
    effort: Effort,
    history: &[Message],
    lanes: &[Lane],
    cancel: &AtomicBool,
    send: &(dyn Fn(usize, LaneEvent) + Sync),
    ask: &(dyn Fn(crate::tools::Ask) -> bool + Sync),
) -> Vec<Outcome> {
    // The copies are made one after the other: both read the same folder
    // through the same store.
    let copies: Vec<Result<Option<PathBuf>, String>> = (0..lanes.len())
        .map(|n| {
            if folder.as_os_str().is_empty() {
                return Ok(None);
            }
            let copy = copy_path(folder, chat, n);
            crate::checkpoints::copy_to(folder, &copy).map(|()| Some(copy))
        })
        .collect();
    let copies = &copies;
    std::thread::scope(|scope| {
        let handles: Vec<_> = lanes
            .iter()
            .enumerate()
            .map(|(n, lane)| {
                scope.spawn(move || {
                    let copy = match &copies[n] {
                        Ok(copy) => copy.clone(),
                        Err(problem) => {
                            send(
                                n,
                                LaneEvent::Done {
                                    result: Err(problem.clone()),
                                    files: Vec::new(),
                                    diff: Default::default(),
                                },
                            );
                            return Outcome::default();
                        }
                    };
                    let place = copy.clone().unwrap_or_default();
                    let before = crate::checkpoints::snapshot(&place);
                    let paths = (place.display().to_string(), folder.display().to_string());
                    let mut host = LaneHost {
                        lane: n,
                        name: &lane.name,
                        send,
                        ask,
                        paths: &paths,
                    };
                    let (result, mut messages) =
                        run_one(lane, &place, text, effort, history, &mut host, cancel);
                    for message in &mut messages {
                        for block in &mut message.blocks {
                            use crate::agent::Block;
                            match block {
                                Block::Text(words) | Block::ToolResult { content: words, .. } => {
                                    *words = real_paths(words, &paths);
                                }
                                Block::ToolUse { input, .. } => {
                                    let fixed = real_paths(&input.to_string(), &paths);
                                    if let Ok(value) = serde_json::from_str(&fixed) {
                                        *input = value;
                                    }
                                }
                            }
                        }
                    }
                    let (files, diff) = match (&before, crate::checkpoints::snapshot(&place)) {
                        (Some(a), Some(b)) => (
                            crate::checkpoints::changed(&place, a, &b),
                            crate::checkpoints::review_diff(&place, a, &b, VERDICT_DIFF),
                        ),
                        _ => Default::default(),
                    };
                    send(
                        n,
                        LaneEvent::Done {
                            result,
                            files: files.clone(),
                            diff,
                        },
                    );
                    Outcome {
                        copy,
                        messages,
                        files,
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

fn run_one(
    lane: &Lane,
    place: &Path,
    text: &str,
    effort: Effort,
    history: &[Message],
    host: &mut dyn Host,
    cancel: &AtomicBool,
) -> (Result<(), String>, Vec<Message>) {
    let mut messages = Vec::new();
    let result = match lane.model.as_deref().and_then(cli::plan_model) {
        Some((agent, name)) => {
            // A fresh session in the copy, told what came before.
            let prompt = if crate::handoff::turns(history) == 0 {
                text.to_string()
            } else {
                crate::handoff::brief(history, text)
            };
            let result = cli::run_turn(
                agent,
                name,
                &lane.choice,
                place,
                &prompt,
                &mut None,
                &mut messages,
                host,
                cancel,
                &mut cli::Fork::default(),
            );
            if let Some(first) = messages.first_mut() {
                *first = Message::user_text(text);
            }
            result
        }
        None => {
            let Some(model) = lane.model.clone() else {
                return (Err("Pick a model to compare with.".into()), messages);
            };
            // A local model reads the whole chat itself.
            let mut all = history.to_vec();
            all.push(Message::user_text(text));
            let system = crate::session::system_prompt(place, effort);
            let result = agent::run_turn(
                &Ollama { model },
                &system,
                place,
                &mut all,
                host,
                cancel,
                effort,
            );
            messages = all.split_off(history.len());
            result
        }
    };
    (result, messages)
}

struct LaneHost<'a> {
    lane: usize,
    name: &'a str,
    send: &'a (dyn Fn(usize, LaneEvent) + Sync),
    ask: &'a (dyn Fn(crate::tools::Ask) -> bool + Sync),
    /// The copy's path, and the folder's to show in its place.
    paths: &'a (String, String),
}

/// The person knows their folder, not Gerb's copy of it.
fn real_paths(words: &str, (copy, folder): &(String, String)) -> String {
    if copy.is_empty() {
        return words.to_string();
    }
    words.replace(copy.as_str(), folder)
}

impl Host for LaneHost<'_> {
    fn emit(&mut self, event: Event) {
        let event = match event {
            Event::Text(words) => Event::Text(real_paths(&words, self.paths)),
            Event::TextDelta(words) => Event::TextDelta(real_paths(&words, self.paths)),
            Event::ToolStarted(words) => Event::ToolStarted(real_paths(&words, self.paths)),
            other => other,
        };
        (self.send)(self.lane, LaneEvent::Agent(event));
    }

    fn approve(&mut self, ask: &crate::tools::Ask) -> bool {
        // File changes land in the side's own copy, and only reach the
        // folder if the person keeps them; commands can reach further.
        if is_file_change(&ask.tool) {
            return true;
        }
        let mut ask = ask.clone();
        ask.reason = format!("{}: {}", self.name, ask.reason);
        (self.ask)(ask)
    }
}

fn is_file_change(tool: &str) -> bool {
    matches!(
        tool,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "write_file" | "edit_file"
    )
}

/// Asks the window, and waits for the answer.
pub fn asker(outbox: Sender<crate::session::UiEvent>) -> impl Fn(crate::tools::Ask) -> bool + Sync {
    let outbox = std::sync::Mutex::new(outbox);
    move |ask| {
        let (reply, answer) = channel();
        let sent = outbox
            .lock()
            .map(|o| {
                o.send(crate::session::UiEvent::Approval { ask, reply })
                    .is_ok()
            })
            .unwrap_or(false);
        sent && answer.recv().unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_changes_go_ahead_without_asking() {
        assert!(is_file_change("Edit"));
        assert!(is_file_change("write_file"));
        assert!(!is_file_change("Bash"));
        assert!(!is_file_change("run_command"));
    }

    #[test]
    fn answers_name_the_real_folder() {
        let paths = (
            "/g/Compare/7-1/app".to_string(),
            "/Users/me/app".to_string(),
        );
        assert_eq!(
            real_paths("Changed /g/Compare/7-1/app/main.py", &paths),
            "Changed /Users/me/app/main.py"
        );
    }

    #[test]
    fn each_side_gets_its_own_copy() {
        let folder = Path::new("/Users/me/code/app");
        let a = copy_path(folder, 7, 0);
        let b = copy_path(folder, 7, 1);
        assert_ne!(a, b);
        assert!(a.ends_with("7-1/app") && b.ends_with("7-2/app"));
    }
}
