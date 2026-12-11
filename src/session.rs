//! Runs the agent on a background thread so the window never freezes.
//! The window sends `Command`s in and receives `UiEvent`s back over channels.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use crate::agent::Model;
use crate::agent::{self, Effort, Event, Host, Message};
use crate::cli;
use crate::ollama::Ollama;
use crate::standin::StandIn;
use crate::store::{self, Saved};

pub enum Command {
    /// A user message for one chat. Each chat has its own history.
    Send {
        chat: u64,
        text: String,
        effort: Effort,
        /// The Ollama model to answer with, or None for the stand-in.
        model: Option<String>,
        /// The chat's name in the sidebar, saved with it.
        title: String,
        /// Effort and Fast for a Claude or ChatGPT plan's model.
        choice: cli::Choice,
        /// The model's logo, for the turn's checkpoint.
        logo: String,
    },
    /// One prompt to two models at once, each in its own copy of the folder.
    Compare {
        chat: u64,
        text: String,
        effort: Effort,
        title: String,
        lanes: Vec<crate::compare::Lane>,
    },
    /// Two models take turns on one request in the chat.
    Discuss {
        chat: u64,
        text: String,
        title: String,
        lanes: Vec<crate::compare::Lane>,
    },
    /// Another model reviews one answer and the files its turn changed,
    /// without changing anything.
    SecondOpinion {
        chat: u64,
        question: String,
        answer: String,
        author: String,
        lane: crate::compare::Lane,
    },
    /// Keep one side of a comparison: its files and its answer.
    Keep {
        chat: u64,
        lane: usize,
    },
    /// Put a chat back to one of its checkpoints.
    Rewind {
        chat: u64,
        to: usize,
    },
    SetWorkspace(PathBuf),
    /// The chat was deleted, so its history can go too.
    Forget(u64),
    /// Shorten a chat's conversation, through its agent.
    Compact {
        chat: u64,
        model: Option<String>,
    },
    /// Sent by a chat's own turn thread when it is done: the chat as the
    /// turn left it, to be kept and saved.
    TurnDone {
        chat: u64,
        saved: Box<Saved>,
        result: Result<(), String>,
    },
}

pub enum UiEvent {
    /// An event from one chat's turn. Chats run side by side, so the
    /// window needs to know which one it is for.
    For(u64, Box<UiEvent>),
    Agent(Event),
    /// The agent is paused until the window answers on `reply`.
    Approval {
        ask: crate::tools::Ask,
        reply: Sender<bool>,
    },
    Finished(Result<(), String>),
    /// News from one side of a comparison.
    Lane(usize, crate::compare::LaneEvent),
    /// Both sides of a comparison are done.
    CompareDone {
        chat: u64,
    },
    /// A side was kept: how many files went into the folder.
    Kept {
        chat: u64,
        lane: usize,
        result: Result<usize, String>,
    },
    /// In a discussion, the next model's turn begins.
    Speaker {
        chat: u64,
        name: String,
        logo: String,
        /// Counting from 0; turn 0 is the first answer.
        turn: usize,
        /// More to say on the line, such as how much a reviewer saw.
        note: String,
    },
    /// A discussion ended: whether they agreed, and after how many turns.
    /// When one gave in, `winner` is the model whose answer stood and
    /// `loser` the one that agreed to it.
    Settled {
        chat: u64,
        agreed: bool,
        turns: usize,
        winner: String,
        loser: String,
        /// The words the loser gave for coming round, in short.
        reason: String,
    },
    /// A debate turn ended: whether it agreed or pushed back.
    Stance {
        turn: usize,
        agrees: bool,
    },
    /// A chat moved to an agent that missed this many of its turns; they
    /// go with the prompt.
    HandedOff {
        chat: u64,
        turns: usize,
    },
    /// A compact asked for with `Command::Compact` is done.
    Compacted {
        chat: u64,
        result: Result<agent::ContextUse, String>,
    },
    /// A chat's checkpoints changed.
    Checkpoints {
        chat: u64,
        history: crate::checkpoints::History,
    },
    /// A rewind asked for with `Command::Rewind` is done: how many files
    /// it put back.
    Rewound {
        chat: u64,
        result: Result<usize, String>,
    },
}

pub struct Session {
    pub commands: Sender<Command>,
    pub events: Receiver<UiEvent>,
    /// Set by the Stop button; the loop checks it between steps.
    pub cancel: Arc<AtomicBool>,
    /// The stop flag of each chat whose turn runs on its own thread.
    stops: Arc<std::sync::Mutex<HashMap<u64, Arc<AtomicBool>>>>,
}

impl Session {
    /// Stops the turn running in `chat`: its own flag if it runs on its own
    /// thread, otherwise the one the comparisons and discussions check.
    pub fn stop(&self, chat: u64) {
        let own = self.stops.lock().ok().and_then(|s| s.get(&chat).cloned());
        match own {
            Some(flag) => flag.store(true, Ordering::Relaxed),
            None => self.cancel.store(true, Ordering::Relaxed),
        }
    }
}

/// Passes a turn's events to the window, marked with its chat when it
/// has one.
struct ChannelHost(Sender<UiEvent>, Option<agent::ContextUse>, Option<u64>);

impl ChannelHost {
    fn send(&self, event: UiEvent) {
        let event = match self.2 {
            Some(chat) => UiEvent::For(chat, Box::new(event)),
            None => event,
        };
        let _ = self.0.send(event);
    }
}

impl Host for ChannelHost {
    fn emit(&mut self, event: Event) {
        // The window's numbers are kept with the chat too.
        if let Event::Context(usage) = &event {
            self.1 = Some(usage.clone());
        }
        self.send(UiEvent::Agent(event));
    }

    fn approve(&mut self, ask: &crate::tools::Ask) -> bool {
        let (reply, answer) = channel();
        self.send(UiEvent::Approval {
            ask: ask.clone(),
            reply,
        });
        // If the window goes away without answering, the safe answer is no.
        answer.recv().unwrap_or(false)
    }
}

/// Passes a reviewer's progress to the window, but not its context
/// numbers, which are the chat's, and turns down anything that would
/// change something.
struct ReviewHost(Sender<UiEvent>);

impl Host for ReviewHost {
    fn emit(&mut self, event: Event) {
        if !matches!(event, Event::Context(_)) {
            let _ = self.0.send(UiEvent::Agent(event));
        }
    }

    fn approve(&mut self, _ask: &crate::tools::Ask) -> bool {
        false
    }
}

/// Today's date as "2026-12-09", in UTC. Small models don't know what year
/// it is, so without it they take a year-old search result for the latest.
pub(crate) fn today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    civil(days)
}

/// Days since 1970-01-01 as a calendar date (Howard Hinnant's method).
fn civil(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// What the model is told about itself and where it works.
pub(crate) fn system_prompt(workspace: &std::path::Path, effort: Effort) -> String {
    let place = if workspace.as_os_str().is_empty() {
        "This chat has no folder, so you cannot see or change files. If the person \
         wants you to work on files, tell them to open a folder with the folder button \
         under the message box."
            .to_string()
    } else {
        format!(
            "You work in the folder {}. Tool paths are relative to it; use \".\" for the \
             folder itself. Look at files before answering questions about them. Changing \
             files and running commands asks the person first, so do it when it helps. \
             Commands run in zsh on macOS (use python3, not python). Prefer edit_file \
             for small changes to existing files.",
            workspace.display()
        )
    };
    let search = if crate::tools::WEB_SEARCH_ON.load(std::sync::atomic::Ordering::Relaxed) {
        format!(
            " Use web_search by yourself when a question needs current or outside \
             facts (news, versions, docs, prices); don't search for things you know. \
             Use read_page to open a result when its snippet is not enough; never curl. \
             A question about something on the web, such as finding a product, is not \
             about the folder: don't look at files for it. To find a product, search, \
             open the shop's search page or the product's page with read_page, and use \
             the links and pictures it lists. {}",
            crate::cli::SOURCES_RULE
        )
    } else {
        String::new()
    };
    let care = match effort {
        Effort::ThinkDeeply => " The person asked you to think deeply: be thorough.",
        _ => "",
    };
    let today = today();
    format!(
        "You are Gerb, an assistant in a Mac app, best at code but happy to help \
         with anything: questions, writing, explaining. Today is {today}. {place} Answer in Markdown. \
         Be direct and brief: short paragraphs, lists when they help, code in fenced \
         blocks with the language named.{search}{care}"
    )
}

/// Starts the agent thread with the chats saved last time. If `file` is
/// given, chats are saved there after every turn and delete.
pub fn spawn(mut workspace: PathBuf, saved: Vec<Saved>, file: Option<PathBuf>) -> Session {
    let (commands, inbox) = channel::<Command>();
    let (outbox, events) = channel::<UiEvent>();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    let stops: Arc<std::sync::Mutex<HashMap<u64, Arc<AtomicBool>>>> = Default::default();
    let turn_stops = stops.clone();
    let to_self = commands.clone();

    std::thread::spawn(move || {
        // Newest first, as the sidebar shows them.
        let mut order: Vec<u64> = saved.iter().map(|c| c.id).collect();
        let mut chats: HashMap<u64, Saved> = saved.into_iter().map(|c| (c.id, c)).collect();
        let write = |order: &[u64], chats: &HashMap<u64, Saved>| {
            if let Some(file) = &file {
                let list: Vec<Saved> = order
                    .iter()
                    .filter_map(|id| chats.get(id).cloned())
                    .collect();
                if let Err(problem) = store::save(file, &list) {
                    eprintln!("Gerb couldn't save chats: {problem}");
                }
            }
        };
        let mut host = ChannelHost(outbox.clone(), None, None);
        // Comparisons waiting for the person to keep a side.
        let mut pending: HashMap<
            u64,
            (
                String,
                Vec<crate::compare::Lane>,
                Vec<crate::compare::Outcome>,
            ),
        > = HashMap::new();
        let drop_pending = |pending: &mut HashMap<u64, _>, chat: u64| {
            let gone: Option<(
                String,
                Vec<crate::compare::Lane>,
                Vec<crate::compare::Outcome>,
            )> = pending.remove(&chat);
            for outcome in gone.map(|p| p.2).unwrap_or_default() {
                if let Some(copy) = outcome.copy {
                    crate::checkpoints::remove_copy(&copy);
                }
            }
        };
        for command in inbox {
            if let Command::Send { chat, .. }
            | Command::Compare { chat, .. }
            | Command::Discuss { chat, .. }
            | Command::Forget(chat) = &command
            {
                drop_pending(&mut pending, *chat);
            }
            match command {
                Command::Compare {
                    chat,
                    text,
                    effort,
                    title,
                    lanes,
                } => {
                    order.retain(|&id| id != chat);
                    order.insert(0, chat);
                    let saved = chats.entry(chat).or_insert_with(|| Saved {
                        id: chat,
                        title: title.clone(),
                        folder: (!workspace.as_os_str().is_empty()).then(|| workspace.clone()),
                        messages: Vec::new(),
                        sessions: Vec::new(),
                        context: None,
                        checkpoints: Default::default(),
                        model: None,
                    });
                    cancel_flag.store(false, Ordering::Relaxed);
                    let history = saved.messages.clone();
                    let lanes_out = outbox.clone();
                    let lanes_out = std::sync::Mutex::new(lanes_out);
                    let send = move |lane: usize, event: crate::compare::LaneEvent| {
                        if let Ok(out) = lanes_out.lock() {
                            let _ = out.send(UiEvent::Lane(lane, event));
                        }
                    };
                    let ask = crate::compare::asker(outbox.clone());
                    let outcomes = crate::compare::run(
                        chat,
                        &workspace,
                        &text,
                        effort,
                        &history,
                        &lanes,
                        &cancel_flag,
                        &send,
                        &ask,
                    );
                    pending.insert(chat, (text, lanes, outcomes));
                    let _ = outbox.send(UiEvent::CompareDone { chat });
                }
                Command::Discuss {
                    chat,
                    text,
                    title,
                    lanes,
                } => {
                    order.retain(|&id| id != chat);
                    order.insert(0, chat);
                    let saved = chats.entry(chat).or_insert_with(|| Saved {
                        id: chat,
                        title: title.clone(),
                        folder: (!workspace.as_os_str().is_empty()).then(|| workspace.clone()),
                        messages: Vec::new(),
                        sessions: Vec::new(),
                        context: None,
                        checkpoints: Default::default(),
                        model: None,
                    });
                    cancel_flag.store(false, Ordering::Relaxed);
                    // One checkpoint for the whole discussion.
                    let history = &mut saved.checkpoints;
                    let started = *history
                        .started
                        .get_or_insert_with(crate::checkpoints::unix_now);
                    let id = history.list.len();
                    history.list.push(crate::checkpoints::Checkpoint {
                        id,
                        title: text.lines().next().unwrap_or("").to_string(),
                        parent: history.head,
                        status: crate::checkpoints::Status::Running,
                        at: crate::checkpoints::unix_now().saturating_sub(started),
                        files: 0,
                        before: crate::checkpoints::snapshot(&workspace),
                        after: None,
                        message: None,
                        logo: lanes[0].logo.clone(),
                    });
                    history.head = Some(id);
                    history.fork_at = None;
                    let _ = outbox.send(UiEvent::Checkpoints {
                        chat,
                        history: history.clone(),
                    });
                    let mut result = Ok(());
                    let mut agreed = false;
                    let mut winner = String::new();
                    let mut loser = String::new();
                    let mut reason = String::new();
                    let mut turns = 0;
                    for turn in 0..crate::discuss::MOST_TURNS {
                        if cancel_flag.load(Ordering::Relaxed) {
                            result = Err("Stopped.".to_string());
                            break;
                        }
                        let lane = &lanes[turn % lanes.len()];
                        let other = &lanes[(turn + 1) % lanes.len()];
                        let Some((which, name)) = lane.model.as_deref().and_then(cli::plan_model)
                        else {
                            result = Err(format!(
                                "{} can't take part: talking it over works with Claude and ChatGPT models.",
                                lane.name
                            ));
                            break;
                        };
                        let _ = outbox.send(UiEvent::Speaker {
                            chat,
                            name: lane.name.clone(),
                            logo: lane.logo.clone(),
                            turn,
                            note: String::new(),
                        });
                        let (asked, kept) = if turn == 0 {
                            (crate::discuss::opening(&text, &other.name), text.clone())
                        } else {
                            let last = turn + 1 == crate::discuss::MOST_TURNS;
                            let asked = crate::discuss::review_prompt(&other.name, last, turn == 1);
                            let kept = crate::discuss::kept(&lane.name, &asked);
                            (asked, kept)
                        };
                        let saved = chats.get_mut(&chat).expect("the chat was just made");
                        let from = saved.messages.len();
                        // A debate turn that stalls (an agent waiting on a
                        // reply that never comes) ends the debate instead of
                        // holding the chat forever.
                        let choice = cli::Choice {
                            time_limit: Some(crate::discuss::TURN_TIME),
                            ..lane.choice.clone()
                        };
                        result = plan_turn(
                            saved,
                            (which, name, &choice),
                            &workspace,
                            (&asked, &kept),
                            &mut host,
                            &cancel_flag,
                            // Kept between turns, so each side keeps the
                            // debate in mind without being told it again.
                            &mut cli::Fork {
                                chat: Some(chat),
                                ..Default::default()
                            },
                            (chat, &outbox),
                        );
                        turns = turn + 1;
                        // The turn's first words say whether it agrees.
                        let reply = saved.messages[from..]
                            .iter()
                            .filter(|m| m.role == agent::Role::Assistant)
                            .flat_map(|m| m.blocks.iter())
                            .find_map(|b| match b {
                                agent::Block::Text(words) if !words.trim().is_empty() => {
                                    Some(words.clone())
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        write(&order, &chats);
                        if result.is_err() {
                            break;
                        }
                        if turn > 0 {
                            let agrees = crate::discuss::agreed(&reply);
                            let _ = outbox.send(UiEvent::Stance { turn, agrees });
                            if agrees {
                                agreed = true;
                                winner = other.name.clone();
                                loser = lane.name.clone();
                                reason = crate::discuss::why_agreed(&reply);
                                break;
                            }
                        }
                        loser = lane.name.clone();
                    }
                    let saved = chats.get_mut(&chat).expect("the chat was just made");
                    end_checkpoint(saved, &workspace, &result, None, chat, &outbox);
                    write(&order, &chats);
                    let _ = outbox.send(UiEvent::Settled {
                        chat,
                        agreed,
                        turns,
                        winner,
                        loser,
                        reason,
                    });
                    let _ = outbox.send(UiEvent::Finished(result));
                }
                Command::SecondOpinion {
                    chat,
                    question,
                    answer,
                    author,
                    lane,
                } => {
                    cancel_flag.store(false, Ordering::Relaxed);
                    let result = match (
                        chats.get_mut(&chat),
                        lane.model.as_deref().and_then(cli::plan_model),
                    ) {
                        (None, _) => Err("This chat has nothing to review yet.".to_string()),
                        (Some(_), None) => Err(format!(
                            "{} can't give a second opinion: that works with Claude and ChatGPT models.",
                            lane.name
                        )),
                        (Some(saved), Some((which, name))) => {
                            let folder = saved.folder.clone().unwrap_or_default();
                            // The files the answer's turn changed.
                            let first = question.lines().next().unwrap_or("");
                            let diff = saved
                                .checkpoints
                                .list
                                .iter()
                                .rev()
                                .find(|p| p.title == first)
                                .and_then(|p| Some((p.before.clone()?, p.after.clone()?)))
                                .map(|(a, b)| {
                                    crate::checkpoints::review_diff(&folder, &a, &b, 12_000)
                                })
                                .unwrap_or_default();
                            let note = crate::discuss::coverage(&diff);
                            let asked = crate::discuss::second_opinion_prompt(
                                &author, &question, &answer, &diff,
                            );
                            let kept = crate::discuss::kept(
                                &lane.name,
                                &format!("{} {note}", crate::discuss::SECOND_OPINION),
                            );
                            let _ = outbox.send(UiEvent::Speaker {
                                chat,
                                name: lane.name.clone(),
                                logo: lane.logo.clone(),
                                turn: usize::MAX,
                                note,
                            });
                            let choice = cli::Choice {
                                read_only: true,
                                ..lane.choice.clone()
                            };
                            // A fresh session that gets only the request, the
                            // answer and the diff: not the chat, not the
                            // reviewer's own history, so it stays small.
                            let mut review = Vec::new();
                            let result = cli::run_turn(
                                which,
                                name,
                                &choice,
                                &folder,
                                &asked,
                                &mut None,
                                &mut review,
                                &mut ReviewHost(outbox.clone()),
                                &cancel_flag,
                                &mut cli::Fork::default(),
                            );
                            // The chat keeps a short ask and the review, so
                            // the chat's own model sees it next turn.
                            if let Some(first) = review.first_mut() {
                                *first = Message::user_text(&kept);
                            }
                            saved.messages.extend(review);
                            write(&order, &chats);
                            result
                        }
                    };
                    let _ = outbox.send(UiEvent::Settled {
                        chat,
                        agreed: false,
                        turns: 0,
                        winner: String::new(),
                        loser: String::new(),
                        reason: String::new(),
                    });
                    let _ = outbox.send(UiEvent::Finished(result));
                }
                Command::Keep { chat, lane } => {
                    let Some((text, lanes, mut outcomes)) = pending.remove(&chat) else {
                        continue;
                    };
                    let Some(saved) = chats.get_mut(&chat) else {
                        continue;
                    };
                    let folder = saved.folder.clone().unwrap_or_default();
                    let kept = std::mem::take(&mut outcomes[lane]);
                    let before = crate::checkpoints::snapshot(&folder);
                    let result = match &kept.copy {
                        Some(copy) => crate::checkpoints::apply(copy, &folder, &kept.files),
                        None => Ok(0),
                    };
                    if result.is_ok() {
                        saved.messages.extend(kept.messages.iter().cloned());
                        // The kept side is a turn like any other.
                        let history = &mut saved.checkpoints;
                        let started = *history
                            .started
                            .get_or_insert_with(crate::checkpoints::unix_now);
                        let id = history.list.len();
                        history.list.push(crate::checkpoints::Checkpoint {
                            id,
                            title: text.lines().next().unwrap_or("").to_string(),
                            parent: history.head,
                            status: crate::checkpoints::Status::Done,
                            at: crate::checkpoints::unix_now().saturating_sub(started),
                            files: kept.files.len(),
                            before,
                            after: crate::checkpoints::snapshot(&folder),
                            message: None,
                            logo: lanes[lane].logo.clone(),
                        });
                        history.head = Some(id);
                        history.fork_at = None;
                        write(&order, &chats);
                        let history = chats[&chat].checkpoints.clone();
                        let _ = outbox.send(UiEvent::Checkpoints { chat, history });
                    }
                    for outcome in outcomes.into_iter().chain(std::iter::once(kept)) {
                        if let Some(copy) = outcome.copy {
                            crate::checkpoints::remove_copy(&copy);
                        }
                    }
                    let _ = outbox.send(UiEvent::Kept { chat, lane, result });
                }
                Command::SetWorkspace(path) => workspace = path,
                Command::Compact { chat, model } => {
                    let session = chats
                        .get(&chat)
                        .and_then(|c| c.sessions.iter().find(|s| s.agent != "codex"))
                        .map(|s| s.id.clone());
                    let folder = chats
                        .get(&chat)
                        .and_then(|c| c.folder.clone())
                        .unwrap_or_default();
                    let result = match (model.as_deref().and_then(cli::plan_model), session) {
                        (Some((cli::Agent::Claude, name)), Some(session)) => {
                            let before = chats
                                .get(&chat)
                                .and_then(|c| c.context.as_ref())
                                .map(|u| u.used);
                            cli::compact(name, &folder, &session, before)
                        }
                        _ => Err("Only Claude can compact a conversation.".to_string()),
                    };
                    if let (Ok(usage), Some(saved)) = (&result, chats.get_mut(&chat)) {
                        saved.context = Some(usage.clone());
                        write(&order, &chats);
                    }
                    let _ = outbox.send(UiEvent::Compacted { chat, result });
                }
                Command::Rewind { chat, to } => {
                    let Some(saved) = chats.get_mut(&chat) else {
                        continue;
                    };
                    let folder = saved.folder.clone().unwrap_or_default();
                    let history = &mut saved.checkpoints;
                    let Some(point) = history.list.get(to).cloned() else {
                        continue;
                    };
                    let result = match &point.after {
                        Some(tree) => crate::checkpoints::restore(&folder, tree),
                        None => Ok(0),
                    };
                    if result.is_ok() {
                        history.head = Some(to);
                        // Claude forgets the turns after it; others can't.
                        history.fork_at = point.message.clone();
                        write(&order, &chats);
                    }
                    let history = chats[&chat].checkpoints.clone();
                    let _ = outbox.send(UiEvent::Checkpoints { chat, history });
                    let _ = outbox.send(UiEvent::Rewound { chat, result });
                }
                Command::Forget(chat) => {
                    chats.remove(&chat);
                    order.retain(|&id| id != chat);
                    write(&order, &chats);
                }
                Command::Send {
                    chat,
                    text,
                    effort,
                    model,
                    title,
                    choice,
                    logo,
                } => {
                    order.retain(|&id| id != chat);
                    order.insert(0, chat);
                    let saved = chats.entry(chat).or_insert_with(|| Saved {
                        id: chat,
                        title: title.clone(),
                        folder: (!workspace.as_os_str().is_empty()).then(|| workspace.clone()),
                        messages: Vec::new(),
                        sessions: Vec::new(),
                        context: None,
                        checkpoints: Default::default(),
                        model: None,
                    });
                    saved.model = model.clone();
                    // A checkpoint for the turn, with the folder as it was.
                    let history = &mut saved.checkpoints;
                    let started = *history
                        .started
                        .get_or_insert_with(crate::checkpoints::unix_now);
                    let id = history.list.len();
                    history.list.push(crate::checkpoints::Checkpoint {
                        id,
                        title: text.lines().next().unwrap_or("").to_string(),
                        parent: history.head,
                        status: crate::checkpoints::Status::Running,
                        at: crate::checkpoints::unix_now().saturating_sub(started),
                        files: 0,
                        before: crate::checkpoints::snapshot(&workspace),
                        after: None,
                        message: None,
                        logo,
                    });
                    history.head = Some(id);
                    let _ = outbox.send(UiEvent::Checkpoints {
                        chat,
                        history: history.clone(),
                    });
                    let fork = cli::Fork {
                        at: history.fork_at.take(),
                        last: None,
                        chat: Some(chat),
                    };
                    // The turn runs on its own thread with a copy of the
                    // chat, so other chats can run at the same time. The
                    // copy comes back with `TurnDone`.
                    let mut saved = saved.clone();
                    let stop = Arc::new(AtomicBool::new(false));
                    if let Ok(mut stops) = turn_stops.lock() {
                        stops.insert(chat, stop.clone());
                    }
                    let workspace = workspace.clone();
                    let outbox = outbox.clone();
                    let to_self = to_self.clone();
                    std::thread::spawn(move || {
                        let mut host = ChannelHost(outbox.clone(), None, Some(chat));
                        let result = own_turn(
                            &mut saved,
                            (&text, effort, model, &choice),
                            &workspace,
                            &mut host,
                            &stop,
                            fork,
                            (chat, &outbox),
                        );
                        let _ = to_self.send(Command::TurnDone {
                            chat,
                            saved: Box::new(saved),
                            result,
                        });
                    });
                }
                Command::TurnDone {
                    chat,
                    saved,
                    result,
                } => {
                    if let Ok(mut stops) = turn_stops.lock() {
                        stops.remove(&chat);
                    }
                    // A chat deleted while it ran stays deleted.
                    if order.contains(&chat) {
                        chats.insert(chat, *saved);
                        write(&order, &chats);
                    }
                    let _ = outbox.send(UiEvent::For(chat, Box::new(UiEvent::Finished(result))));
                }
            }
        }
    });

    Session {
        commands,
        events,
        cancel,
        stops,
    }
}

/// One ordinary turn in a chat, on its own thread: Claude and ChatGPT
/// through their own agents, local models through Gerb's agent loop, and
/// slash commands through the stand-in. Ends the turn's checkpoint.
fn own_turn(
    saved: &mut Saved,
    (text, effort, model, choice): (&str, Effort, Option<String>, &cli::Choice),
    workspace: &std::path::Path,
    host: &mut ChannelHost,
    stop: &AtomicBool,
    mut fork: cli::Fork,
    (chat, outbox): (u64, &Sender<UiEvent>),
) -> Result<(), String> {
    // Claude and ChatGPT run through their own agents, signed in with the
    // person's plans.
    let subscription = model.as_deref().and_then(cli::plan_model);
    if let Some((which, name)) = subscription.filter(|_| !text.starts_with('/')) {
        let result = plan_turn(
            saved,
            (which, name, choice),
            workspace,
            (text, text),
            host,
            stop,
            &mut fork,
            (chat, outbox),
        );
        end_checkpoint(saved, workspace, &result, fork.last, chat, outbox);
        return result;
    }
    saved.messages.push(Message::user_text(text));
    // An empty path means the chat has no folder.
    let system = system_prompt(workspace, effort);
    // Slash commands always go to the stand-in: they are exact, instant,
    // and need no model.
    let model: Box<dyn Model> = match model {
        Some(name) if !text.starts_with('/') && subscription.is_none() => {
            Box::new(Ollama { model: name })
        }
        _ => Box::new(StandIn),
    };
    let result = agent::run_turn(
        model.as_ref(),
        &system,
        workspace,
        &mut saved.messages,
        host,
        stop,
        effort,
    );
    end_checkpoint(saved, workspace, &result, None, chat, outbox);
    result
}

/// One turn with Claude Code or Codex in a chat: resumes that agent's own
/// session, and tells it first about turns it missed while the chat was
/// with another model. `words` is what the agent is asked and what the chat
/// keeps of it, which differ for a discussion's prompts.
#[allow(clippy::too_many_arguments)]
fn plan_turn(
    saved: &mut Saved,
    (which, name, choice): (cli::Agent, &str, &cli::Choice),
    workspace: &std::path::Path,
    (asked, kept): (&str, &str),
    host: &mut ChannelHost,
    cancel: &AtomicBool,
    fork: &mut cli::Fork,
    (chat, outbox): (u64, &Sender<UiEvent>),
) -> Result<(), String> {
    let key = match which {
        cli::Agent::Claude => "claude",
        cli::Agent::Codex => "codex",
    };
    let slot = saved
        .sessions
        .iter()
        .position(|s| s.agent == key)
        .or_else(|| saved.sessions.iter().position(|s| s.agent.is_empty()));
    let mut session = slot.map(|i| saved.sessions[i].id.clone());
    let mut seen = slot.map_or(0, |i| saved.sessions[i].seen);
    // The agents keep nothing of Gerb's chats on disk, so a session lives
    // only while its agent is kept running. Once it is gone, a fresh one is
    // given the whole chat so far, the same way a chat moves between models.
    let gone = session
        .as_deref()
        .is_some_and(|id| !cli::is_live(which, id))
        || fork.at.is_some();
    // Only a move to another agent is worth a line in the chat.
    let moved = seen < saved.messages.len();
    if gone {
        session = None;
        seen = 0;
    }
    let missed = &saved.messages[seen.min(saved.messages.len())..];
    let turns = crate::handoff::turns(missed);
    let prompt = if turns == 0 {
        asked.to_string()
    } else {
        if moved {
            let _ = outbox.send(UiEvent::HandedOff { chat, turns });
        }
        crate::handoff::brief(missed, asked)
    };
    // A fork point belongs to Claude's own session.
    if which != cli::Agent::Claude || turns > 0 {
        fork.at = None;
    }
    let asked_at = saved.messages.len();
    let result = cli::run_turn(
        which,
        name,
        choice,
        workspace,
        &prompt,
        &mut session,
        &mut saved.messages,
        host,
        cancel,
        fork,
    );
    // The chat keeps the person's words, not the account.
    if let Some(stored) = saved.messages.get_mut(asked_at) {
        *stored = Message::user_text(kept);
    }
    if let Some(id) = session {
        if let Some(i) = slot {
            saved.sessions.remove(i);
        }
        saved.sessions.push(crate::handoff::AgentSession {
            agent: key.to_string(),
            id,
            seen: saved.messages.len(),
        });
    }
    if let Some(usage) = host.1.take() {
        saved.context = Some(usage);
    }
    result
}

/// Closes the running turn's checkpoint: the folder as the turn left it,
/// how many files it changed, and how it ended.
fn end_checkpoint(
    saved: &mut Saved,
    workspace: &std::path::Path,
    result: &Result<(), String>,
    message: Option<String>,
    chat: u64,
    outbox: &Sender<UiEvent>,
) {
    use crate::checkpoints::{changed, snapshot, unix_now, Status};
    let history = &mut saved.checkpoints;
    let started = history.started.unwrap_or_else(unix_now);
    let Some(point) = history.head.and_then(|h| history.list.get_mut(h)) else {
        return;
    };
    point.after = snapshot(workspace);
    point.files = match (&point.before, &point.after) {
        (Some(a), Some(b)) => changed(workspace, a, b).len(),
        _ => 0,
    };
    point.at = unix_now().saturating_sub(started);
    point.message = message;
    point.status = match result {
        Ok(()) => Status::Done,
        Err(problem) if problem.starts_with("Stopped") => Status::Stopped,
        Err(_) => Status::Failed,
    };
    let _ = outbox.send(UiEvent::Checkpoints {
        chat,
        history: history.clone(),
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn days_become_dates() {
        assert_eq!(super::civil(0), "1970-01-01");
        assert_eq!(super::civil(20_796), "2026-12-09");
        assert_eq!(super::civil(19_782), "2024-02-29");
    }
}
