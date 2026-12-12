//! Claude and ChatGPT through your own subscriptions.
//!
//! Gerb never signs in to Anthropic or OpenAI itself and never touches
//! their tokens. Instead it runs their official command line agents, as
//! published, which you sign in to with your own account:
//!
//! - Claude Code (`claude`), signed in with a Claude plan. Anthropic allows
//!   an end user to sign in to the unmodified Claude Code binary with their
//!   own subscription (code.claude.com/docs/en/legal-and-compliance).
//! - Codex (`codex`), signed in with ChatGPT. OpenAI supports signing in
//!   to Codex with a ChatGPT plan (developers.openai.com/codex/auth).
//!
//! Each turn runs the agent once in the chat's folder and reads its JSON
//! event stream, so its words stream into Gerb and its tool calls show as
//! Gerb's cards. A chat keeps the agent's session id, so the next turn
//! picks up where the last one ended.
//!
//! Approvals: Claude Code asks Gerb before it edits a file or runs a
//! command, through a PreToolUse hook that runs `Gerb --approve`, which
//! passes the question to the window over a private socket. Codex has no
//! such hook in its one-shot mode, so it works inside its own sandbox:
//! it can change files only in the chat's folder and its commands get no
//! network. A chat without a folder gives Codex a read-only sandbox.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

use serde_json::{json, Value};

use crate::agent::{Block, ContextUse, Event, Host, Message, PlanTracker, Role};
use crate::tools;

/// The picker's model names for the two subscriptions start with these,
/// followed by the agent's own name for the model.
pub const CLAUDE: &str = "subscription:claude:";
pub const CODEX: &str = "subscription:codex:";

/// Which agent and model a picker name means, if it is a plan's.
pub fn plan_model(name: &str) -> Option<(Agent, &str)> {
    name.strip_prefix(CLAUDE)
        .map(|m| (Agent::Claude, m))
        .or_else(|| name.strip_prefix(CODEX).map(|m| (Agent::Codex, m)))
}

/// What the person picked for a plan's model besides the model itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// The agent's own effort name, such as "high". None for its default.
    pub effort: Option<String>,
    pub fast: bool,
    /// Look but don't touch: no file changes and no commands that change
    /// anything, for a reviewer.
    pub read_only: bool,
    /// The most tokens the turn may use, input and output together; Gerb
    /// stops the agent past it. For checks, so their cost has a ceiling.
    pub budget: Option<u64>,
    /// The longest the turn may run.
    pub time_limit: Option<Duration>,
}

/// One model a plan offers, as the agent itself lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanModel {
    pub id: String,
    pub name: String,
    pub about: String,
    /// The agent's effort levels for this model, lowest first.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// What the Fast option does, if this model has one.
    pub fast: Option<String>,
}

/// The models a signed-in agent offers.
///
/// Codex lists them itself (`codex debug models`, the catalog for your
/// ChatGPT sign-in), with each one's effort levels and speed tiers.
/// Claude Code has no list command; its `--model` takes the aliases below,
/// which always mean the newest model of each family your plan has, and
/// its `--effort` takes low to max.
#[cfg_attr(test, allow(dead_code))]
pub fn models(agent: Agent) -> Vec<PlanModel> {
    match agent {
        Agent::Codex => find(agent)
            .and_then(|program| {
                Command::new(program)
                    .args(["debug", "models"])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
            })
            .map(|out| codex_models(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default(),
        Agent::Claude => {
            let efforts: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
                .map(String::from)
                .to_vec();
            let model =
                |id: &str, name: &str, about: &str, efforts: &[String], fast: bool| PlanModel {
                    id: id.into(),
                    name: name.into(),
                    about: about.into(),
                    efforts: efforts.to_vec(),
                    default_effort: None,
                    fast: fast.then(|| {
                        "Claude Code's fast mode: quicker replies, using more of your plan.".into()
                    }),
                };
            let resolved = claude_versions();
            let named = |alias: &str, family: &str| {
                resolved
                    .iter()
                    .find(|(a, _)| a == alias)
                    .map(|(_, id)| (id.clone(), version_name(id)))
                    .unwrap_or_else(|| (alias.to_string(), family.to_string()))
            };
            let mut list = vec![
                model(
                    "fable",
                    "Fable",
                    "Anthropic's newest and most capable model.",
                    &efforts,
                    false,
                ),
                model(
                    "opus",
                    "Opus",
                    "Deep reasoning for hard coding and long tasks.",
                    &efforts,
                    true,
                ),
                model(
                    "sonnet",
                    "Sonnet",
                    "Fast and strong for everyday coding.",
                    &efforts,
                    false,
                ),
                model(
                    "haiku",
                    "Haiku",
                    "The quickest Claude, for small tasks.",
                    &[],
                    false,
                ),
            ];
            // Each alias as the exact model it means today, such as Opus 5.5.
            for entry in &mut list {
                let family = entry.name.clone();
                let (id, name) = named(&entry.id, &family);
                entry.id = id;
                entry.name = name;
            }
            list
        }
    }
}

/// "claude-opus-5-5" reads "Opus 5.5"; "claude-opus-5" reads "Opus 5".
pub fn version_name(id: &str) -> String {
    let rest = id.strip_prefix("claude-").unwrap_or(id);
    let mut parts = rest.split('-');
    let family = parts.next().unwrap_or(rest);
    let mut name: String = family
        .chars()
        .enumerate()
        .map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c })
        .collect();
    // Dated ids end in a long number, which isn't part of the version.
    let version: Vec<&str> = parts.take_while(|p| p.len() <= 2).collect();
    if !version.is_empty() {
        name.push(' ');
        name.push_str(&version.join("."));
    }
    name
}

/// Which model each of Claude Code's aliases means for this sign-in, as
/// Claude Code says at the start of a session. Gerb starts a session per
/// alias, reads its first "init" event, and stops it there, before it
/// answers. Kept in a file until Claude Code updates, so it runs rarely.
fn claude_versions() -> Vec<(String, String)> {
    let Some(program) = find(Agent::Claude) else {
        return Vec::new();
    };
    let version = Command::new(&program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let cache = home.join("Library/Application Support/Gerb/claude-models.json");
    if let Ok(saved) = std::fs::read_to_string(&cache) {
        if let Ok(saved) = serde_json::from_str::<Value>(&saved) {
            if saved["version"] == version.as_str() {
                let models: Vec<(String, String)> = saved["models"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(a, id)| Some((a.clone(), id.as_str()?.to_string())))
                    .collect();
                if !models.is_empty() {
                    return models;
                }
            }
        }
    }
    let quiet = plain_folder();
    let found: Vec<(String, String)> = ["fable", "opus", "sonnet", "haiku"]
        .map(|alias| {
            let program = program.clone();
            let quiet = quiet.clone();
            std::thread::spawn(move || {
                let mut child = Command::new(&program)
                    .current_dir(&quiet)
                    .args(["-p", "--output-format", "stream-json", "--verbose"])
                    // Saves nothing, so the check leaves no session behind
                    // in Claude Code's lists.
                    .arg("--no-session-persistence")
                    .args(["--model", alias, "--", "hi"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()?;
                let stdout = child.stdout.take()?;
                let mut model = None;
                for line in BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                    .take(50)
                {
                    let event: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    if event["subtype"] == "init" {
                        model = event["model"].as_str().map(str::to_string);
                        break;
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                Some((alias.to_string(), model?))
            })
        })
        .into_iter()
        .filter_map(|t| t.join().ok().flatten())
        .collect();
    if !found.is_empty() {
        let models: serde_json::Map<String, Value> =
            found.iter().map(|(a, id)| (a.clone(), json!(id))).collect();
        let _ = std::fs::write(
            &cache,
            json!({"version": version, "models": models}).to_string(),
        );
    }
    found
}

/// Codex's model catalog, keeping the models it lists in its own picker.
fn codex_models(json: &str) -> Vec<PlanModel> {
    let Ok(catalog) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut list: Vec<(i64, PlanModel)> = catalog["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| {
            let text = |key: &str| m[key].as_str().map(str::to_string);
            let efforts = m["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|level| level["effort"].as_str().or(level.as_str()))
                .map(str::to_string)
                .collect();
            // "priority" is Codex's Fast tier.
            let fast = m["service_tiers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|tier| tier["id"] == "priority")
                .map(|tier| format!("Fast: {}.", tier["description"].as_str().unwrap_or("")));
            Some((
                m["priority"].as_i64().unwrap_or(99),
                PlanModel {
                    id: text("slug")?,
                    name: text("display_name").or_else(|| text("slug"))?,
                    about: text("description").unwrap_or_default(),
                    efforts,
                    default_effort: text("default_reasoning_level"),
                    fast,
                },
            ))
        })
        .collect();
    list.sort_by_key(|(priority, _)| *priority);
    list.into_iter().map(|(_, model)| model).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Agent {
    Claude,
    Codex,
}

/// Where each agent may be installed. Apps started from the Dock don't
/// get the shell's PATH, so Gerb looks in the usual places itself.
fn candidates(agent: Agent) -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    match agent {
        Agent::Claude => {
            let mut paths = vec![
                home.join(".local/bin/claude"),
                home.join(".claude/local/claude"),
                "/opt/homebrew/bin/claude".into(),
                "/usr/local/bin/claude".into(),
            ];
            // The Claude app keeps its own copy of Claude Code, newest last.
            let bundled = home.join("Library/Application Support/Claude/claude-code");
            let mut versions: Vec<PathBuf> = std::fs::read_dir(&bundled)
                .into_iter()
                .flatten()
                .flatten()
                .flat_map(|v| std::fs::read_dir(v.path()).into_iter().flatten().flatten())
                .map(|b| b.path().join("claude.app/Contents/MacOS/claude"))
                .collect();
            versions.sort();
            paths.extend(versions.into_iter().rev());
            paths
        }
        Agent::Codex => vec![
            home.join(".local/bin/codex"),
            "/opt/homebrew/bin/codex".into(),
            "/usr/local/bin/codex".into(),
            // OpenAI ships the Codex CLI inside the ChatGPT app.
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex".into(),
        ],
    }
}

/// Claude Code's tools for a turn. Its default set is about 40k tokens on
/// every request; Gerb asks only for what it shows and uses, about 8k.
pub fn claude_tools(read_only: bool, web: bool) -> String {
    let mut tools: Vec<&str> = if read_only {
        vec!["Read", "Grep", "Glob"]
    } else {
        vec![
            "Bash",
            "Read",
            "Edit",
            "Write",
            "Grep",
            "Glob",
            "NotebookEdit",
            "TaskCreate",
            "TaskUpdate",
        ]
    };
    if web {
        // Pages are opened with Gerb's own reader, through Bash: Claude
        // Code's WebFetch is refused by many shops and loses the pictures.
        tools.push("WebSearch");
        if reader_rule().is_none() {
            tools.push("WebFetch");
        }
    }
    tools.join(",")
}

/// Codex features Gerb turns off for its turns.
/// Added to a model's instructions while it may search the web, so its
/// answers follow what the pages say. About 90 tokens. No quotes in it: it
/// goes into Codex's settings as a quoted string.
pub const SOURCES_RULE: &str = "When you search the web, answer from what the pages say, \
not from memory: names, plans, prices, versions and dates change. Go to the primary \
source first: the company's own site, docs, help center, pricing page or announcement. \
Search those directly by adding site: and the domain of the company the question is \
about (its main site, docs or help site). For \
the latest or current anything, put this year in the query, check each page's date, \
and open the official page to confirm before answering; search results can be old. If \
one official page cannot be opened, try its other official pages and use their \
search snippets before anything else; say which official page could not be opened and \
link it so the reader can open it. Use blogs, resellers and guides only for what the \
official pages do not say, and mark those facts as unofficial. Use the names and \
numbers exactly as the sources give them. If the sources disagree with what you knew, \
the sources win; if they disagree with each other or are unclear, say so. Link the \
page each fact came from, official ones first. To show a picture, such as a product the \
person asked about, put ![its name](the image's direct https link) on a line of its own, \
with a link taken from a page you opened; the app shows it.";

pub const CODEX_OFF: [&str; 3] = ["plugins", "apps", "image_generation"];

/// Room left for the next request of a turn with a token limit: what the
/// turn used, plus the last request again, plus the most one tool's
/// output can add. Past the limit, the next request doesn't happen.
pub fn fits(spent: u64, last_input: u64, budget: u64) -> bool {
    const MOST_TOOL_OUTPUT: u64 = 25_000;
    spent + last_input + MOST_TOOL_OUTPUT <= budget
}

/// The agent's program, if it is installed.
pub fn find(agent: Agent) -> Option<PathBuf> {
    candidates(agent).into_iter().find(|path| path.is_file())
}

/// Whether the agent is installed and signed in, as it says itself.
pub fn ready(agent: Agent) -> Result<(), String> {
    let Some(program) = find(agent) else {
        return Err(match agent {
            Agent::Claude => "Install Claude Code (claude.com/claude-code), run `claude` once \
                              and sign in with your Claude account, then reopen Gerb."
                .into(),
            Agent::Codex => "Install the ChatGPT app or the Codex CLI, sign in with your \
                             ChatGPT account, then reopen Gerb."
                .into(),
        });
    };
    let args: &[&str] = match agent {
        Agent::Claude => &["auth", "status"],
        Agent::Codex => &["login", "status"],
    };
    let output = Command::new(&program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .to_lowercase();
    let signed_out = !output.status.success()
        || said.contains("not logged in")
        || said.contains("not signed in")
        || said.contains("\"loggedin\": false")
        || said.contains("\"loggedin\":false");
    if signed_out {
        return Err(match agent {
            Agent::Claude => "Click Sign in, then sign in with your Claude account on the \
                              page that opens."
                .into(),
            Agent::Codex => "Click Sign in, then sign in with your ChatGPT account on the \
                             page that opens."
                .into(),
        });
    }
    Ok(())
}

/// Signs in through the agent's own sign-in: Claude Code's `auth login`
/// and Codex's `login` open Anthropic's or OpenAI's page in the browser,
/// where the person signs in themselves, and save the sign-in where the
/// agent keeps it. Gerb only starts the command and waits for it to end.
pub fn sign_in(agent: Agent) -> Result<(), String> {
    let program = find(agent).ok_or("It isn't installed on this Mac.")?;
    let args: &[&str] = match agent {
        Agent::Claude => &["auth", "login", "--claudeai"],
        Agent::Codex => &["login"],
    };
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return ready(agent);
    }
    let said = String::from_utf8_lossy(&output.stderr).to_string()
        + &String::from_utf8_lossy(&output.stdout);
    let said = said
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    Err(format!("Sign in didn't finish. {said}").trim().to_string())
}

/// Where a chat with no folder runs: an empty folder of Gerb's own.
fn plain_folder() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let dir = home.join("Library/Application Support/Gerb/Plain chat");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// What the run loop waits on: the agent's next line, or a question
/// from the approval hook.
enum Incoming {
    Line(String),
    Ask(Value, UnixStream),
    Ended,
}

/// Runs one turn with Claude Code or Codex. `session` is the agent's own
/// session id from the last turn, and is updated. What happens is added
/// to `messages` as Gerb blocks, so the chat can be saved and shown again.
#[allow(clippy::too_many_arguments)]
pub fn run_turn(
    agent: Agent,
    model: &str,
    choice: &Choice,
    workspace: &Path,
    text: &str,
    session: &mut Option<String>,
    messages: &mut Vec<Message>,
    host: &mut dyn Host,
    cancel: &AtomicBool,
    fork: &mut Fork,
) -> Result<(), String> {
    ready(agent)?;
    let program = find(agent).ok_or("not installed")?;
    let folder = if workspace.as_os_str().is_empty() {
        plain_folder()
    } else {
        workspace.to_path_buf()
    };
    // A chat's Codex runs as an app server kept between messages, which
    // answers sooner and takes a message in the middle of a reply.
    if agent == Agent::Codex && fork.chat.is_some() && !choice.read_only && choice.budget.is_none()
    {
        let sandbox = if workspace.as_os_str().is_empty() {
            "read-only"
        } else {
            "workspace-write"
        };
        return codex_kept_turn(
            &program,
            (model, choice, sandbox),
            &folder,
            text,
            session,
            messages,
            host,
            cancel,
            fork.chat.unwrap_or_default(),
        );
    }
    // A chat's Claude Code keeps running between messages, so the next one
    // starts in about a second instead of four. Checks and reviewers, with
    // their token and time limits, and turns after a rewind start fresh.
    let keep = agent == Agent::Claude
        && fork.chat.is_some()
        && !choice.read_only
        && choice.budget.is_none()
        && fork.at.is_none();
    let sig = live_signature(model, choice, &folder);
    let reused = if keep {
        session.as_deref().and_then(|s| take_live(s, &sig))
    } else {
        None
    };
    let (mut child, rx, mut stderr, socket, mut stdin) = if let Some(live) = reused {
        (live.child, live.rx, live.stderr, live.socket, live.stdin)
    } else {
        let (tx, rx) = channel::<Incoming>();

        // Claude Code asks for approval through a socket only this turn knows.
        let socket =
            std::env::temp_dir().join(format!("gerb-{}-{}.sock", std::process::id(), now()));
        let _ = std::fs::remove_file(&socket);
        let mut command = Command::new(&program);
        command.current_dir(&folder);
        match agent {
            Agent::Claude => {
                let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
                let asks = tx.clone();
                std::thread::spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let mut line = String::new();
                        let mut reader = BufReader::new(&stream);
                        if reader.read_line(&mut line).is_ok() {
                            let question = serde_json::from_str(&line).unwrap_or(Value::Null);
                            if asks.send(Incoming::Ask(question, stream)).is_err() {
                                break;
                            }
                        }
                    }
                });
                let me = gerb_exe().ok_or("Gerb can't find itself.")?;
                let hook = format!(
                    "{} --approve {}",
                    shell_quote(&me),
                    shell_quote(&socket.display().to_string())
                );
                // A reviewer's reads go through Gerb too, so it can stop them
                // before the check would pass its token limit.
                let own = own_tools() && !choice.read_only;
                let matcher = if choice.read_only {
                    "Read|Grep|Glob"
                } else {
                    "Bash|Edit|MultiEdit|Write|NotebookEdit"
                };
                let mut settings = json!({"hooks": {"PreToolUse": [{
                    "matcher": matcher,
                    "hooks": [{"type": "command", "command": hook, "timeout": 3600}],
                }]}});
                if choice.fast {
                    settings["fastMode"] = json!(true);
                }
                // Claude Code keeps its task list (the plan card) off when it
                // runs headless, unless asked.
                command.env("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1");
                command
                    .args(["-p", "--output-format", "stream-json", "--verbose"])
                    .arg("--include-partial-messages")
                    .args(["--settings", &settings.to_string()])
                    .args(["--model", model]);
                if let Some(effort) = &choice.effort {
                    command.args(["--effort", effort]);
                }
                // Newer models leave their reasoning out unless asked; a summary
                // of it costs nothing extra and fills the "Thought for" row.
                if !choice.read_only {
                    command.args(["--thinking-display", "summarized"]);
                }
                // Gerb's chats are Gerb's own: Claude Code saves nothing of
                // them, so they don't show in Claude Code's or the Claude
                // app's lists. A chat's conversation lives in its kept Claude
                // Code; a new one is given the chat so far by Gerb (see
                // `session::plan_turn`).
                command.arg("--no-session-persistence");
                // The globe decides whether Claude may use the web.
                // With `=`, as these flags take a list and would swallow the
                // message that follows them.
                let web = tools::WEB_SEARCH_ON.load(Ordering::Relaxed) && !choice.read_only;
                // A chat with no folder is a plain conversation, as in the
                // Claude app: no file tools, no commands, the web if on.
                let plain = workspace.as_os_str().is_empty() && !choice.read_only;
                let mut allowed: Vec<&str> = Vec::new();
                let mut rule = String::new();
                let mut servers = serde_json::Map::new();
                if own {
                    // Gerb's own tools in place of Claude Code's: every read,
                    // edit, command and search runs through Gerb's code.
                    command.arg("--tools=");
                    let me = gerb_exe().unwrap_or_default();
                    let web_flag = if web { "1" } else { "0" };
                    // The server hands every call to this turn's Gerb over
                    // the same socket approvals use, so Gerb runs it.
                    servers.insert(
                        "gerb".into(),
                        json!({"command": me,
                               "args": ["--tools", workspace.display().to_string(), web_flag,
                                        socket.display().to_string()]}),
                    );
                    // All of them: Gerb itself asks you before a change or
                    // a command, when the call reaches it.
                    allowed.push("mcp__gerb");
                    if web {
                        rule.push_str(SOURCES_RULE);
                    }
                    if plain {
                        rule.push_str(PLAIN_CHAT);
                    }
                } else if plain {
                    let tools = if web { "WebSearch,WebFetch" } else { "" };
                    command.arg(format!("--tools={tools}"));
                    if web {
                        allowed.extend(["WebSearch", "WebFetch"]);
                    }
                    rule.push_str(PLAIN_CHAT);
                    if web {
                        rule.push_str(SOURCES_RULE);
                    }
                } else {
                    if web {
                        allowed.push("WebSearch");
                        rule.push_str(SOURCES_RULE);
                        rule.push_str(&reader_rule().unwrap_or_default());
                    }
                    command.arg(format!("--tools={}", claude_tools(choice.read_only, web)));
                }
                // The person's claude.ai connectors (mail, docs, drive...) join
                // mid-turn and add about 65k tokens to every later request.
                // Gerb shows none of them, so it loads no MCP servers but its
                // own memory.
                command.arg("--strict-mcp-config");
                if let Some(memory) = memory_run(fork.chat, workspace, choice, text) {
                    // One memory for every model: Claude Code's own is off,
                    // and Gerb's comes in through its snapshot and tools.
                    command.env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
                    if crate::memory::design().tools {
                        let (me, args) = &memory.server;
                        servers.insert("memory".into(), json!({"command": me, "args": args}));
                        allowed.extend(["mcp__memory__remember", "mcp__memory__search_memory"]);
                    }
                    rule.push_str(&memory.snapshot);
                }
                if !servers.is_empty() {
                    let config = json!({ "mcpServers": servers });
                    command.arg(format!("--mcp-config={config}"));
                }
                if !allowed.is_empty() {
                    command.arg(format!("--allowedTools={}", allowed.join(",")));
                }
                if !rule.is_empty() {
                    command.arg(format!("--append-system-prompt={rule}"));
                }
                // Attached files are copied to Gerb's own folder; Claude Code
                // reads outside the chat's folder only where it is told it may.
                let attached = crate::attach::dir();
                if attached.is_dir() {
                    command.arg(format!("--add-dir={}", attached.display()));
                }
                if keep {
                    // Messages come one per line on its input, as they are sent.
                    command.args(["--input-format", "stream-json"]);
                } else {
                    command.arg("--").arg(text);
                }
            }
            Agent::Codex => {
                let sandbox = if workspace.as_os_str().is_empty() || choice.read_only {
                    "read-only"
                } else {
                    "workspace-write"
                };
                // --ephemeral: Codex saves nothing of Gerb's chats, so they
                // don't show in the Codex app.
                command
                    .args([
                        "exec",
                        "--json",
                        "--ephemeral",
                        "--skip-git-repo-check",
                        "--sandbox",
                        sandbox,
                    ])
                    .args(["--model", model]);
                let memory = memory_run(fork.chat, workspace, choice, text);
                command.args(codex_options(
                    choice,
                    workspace.as_os_str().is_empty(),
                    memory.as_ref(),
                    false,
                ));
                command.arg(text);
            }
        }
        let mut child: Child = command
            .stdin(if keep { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't start the agent: {e}"))?;
        let stdout = child.stdout.take().ok_or("no output")?;
        let lines = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if lines.send(Incoming::Line(line)).is_err() {
                    return;
                }
            }
            let _ = lines.send(Incoming::Ended);
        });
        let stderr = child.stderr.take();
        drop(tx);
        let stdin = child.stdin.take();
        (child, rx, stderr, socket, stdin)
    };
    if keep {
        let message = json!({"type": "user", "message": {"role": "user", "content": text}});
        let sent = stdin.as_mut().map(|input| {
            input
                .write_all(format!("{message}\n").as_bytes())
                .and_then(|()| input.flush())
        });
        if !matches!(sent, Some(Ok(()))) {
            let _ = child.kill();
            let _ = std::fs::remove_file(&socket);
            return Err("The agent stopped before it got the message. Send it again.".into());
        }
    }
    let mut answered = false;

    messages.push(Message::user_text(text));
    // What the window holds before any conversation, measured alongside.
    let baseline = (agent == Agent::Claude).then(|| {
        let program = program.clone();
        let folder = folder.clone();
        let model = model.to_string();
        std::thread::spawn(move || claude_baseline(&program, &folder, &model))
    });
    let mut turn = Turn::default();
    let began = std::time::Instant::now();
    let mut looked = began;
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            break Err("Stopped.".to_string());
        }
        // Codex counts tokens in its session log as it goes.
        if agent == Agent::Codex
            && choice.budget.is_some()
            && looked.elapsed() >= Duration::from_secs(1)
        {
            looked = std::time::Instant::now();
            if let Some(spent) = session.as_deref().and_then(codex_spent) {
                turn.spent = Some(spent);
            }
        }
        if let Some(budget) = choice.budget {
            if turn.spent_so_far().total() > budget {
                let _ = child.kill();
                break Err(format!(
                    "Ended at this check's limit of {}k tokens, so it couldn't use more of your plan.",
                    budget / 1000
                ));
            }
        }
        if let Some(limit) = choice.time_limit {
            if began.elapsed() > limit {
                let _ = child.kill();
                break Err(format!(
                    "Ended at this turn's time limit of {} seconds.",
                    limit.as_secs()
                ));
            }
        }
        let incoming = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(incoming) => incoming,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => Incoming::Ended,
        };
        match incoming {
            Incoming::Line(line) => {
                let Ok(event) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                match agent {
                    Agent::Claude => turn.claude(&event, host, session),
                    Agent::Codex => turn.codex(&event, host, session),
                }
                // A kept agent says the turn is over with its result, and
                // stays running for the next message.
                if keep && event["type"] == "result" {
                    answered = true;
                    break match turn.failed.take() {
                        Some(problem) => Err(problem),
                        None => Ok(()),
                    };
                }
            }
            Incoming::Ask(_, mut stream) if choice.read_only => {
                // A reviewer's read: allowed while the check has room for
                // it; past that, the reviewer answers with what it has.
                let room = choice.budget.is_none_or(|budget| {
                    fits(turn.spent_so_far().total(), turn.last_input, budget)
                });
                let answer: &[u8] = if room {
                    b"allow\n"
                } else {
                    b"deny:This check has used its token limit. Don't open anything else; give your review now from what you have.\n"
                };
                let _ = stream.write_all(answer);
            }
            // Gerb's own tool server handing Gerb a call to run.
            Incoming::Ask(question, mut stream) if question.get("call").is_some() => {
                let name = question["call"].as_str().unwrap_or("").to_string();
                let (text, failed) = gerb_call(
                    &mut turn,
                    (workspace, &name, &question["args"]),
                    host,
                    cancel,
                );
                let _ = writeln!(stream, "{}", json!({"text": text, "failed": failed}));
            }
            Incoming::Ask(question, mut stream) => {
                let allow = approve(&folder, &question, host);
                let _ = stream.write_all(if allow { b"allow\n" } else { b"deny\n" });
            }
            Incoming::Ended => {
                let status = child.wait().map_err(|e| e.to_string())?;
                if let Some(problem) = turn.failed.take() {
                    break Err(problem);
                }
                if !status.success() && turn.blocks.is_empty() {
                    let mut said = String::new();
                    if let Some(err) = stderr.as_mut() {
                        let _ = err.read_to_string(&mut said);
                    }
                    // The line that says what went wrong, not the hint after it.
                    let said = said
                        .lines()
                        .find(|l| l.trim_start().starts_with("error"))
                        .or_else(|| said.lines().rev().find(|l| !l.trim().is_empty()))
                        .unwrap_or("");
                    break Err(format!("The agent stopped with an error. {said}")
                        .trim()
                        .to_string());
                }
                break Ok(());
            }
        }
    };
    if keep && answered && !cancel.load(Ordering::Relaxed) {
        put_live(Live {
            session: session.clone(),
            sig,
            child,
            stdin,
            rx,
            stderr,
            socket,
            used: std::time::Instant::now(),
        });
    } else {
        if keep {
            let _ = child.kill();
        }
        let _ = std::fs::remove_file(&socket);
    }
    if agent == Agent::Codex {
        if let Some(spent) = session.as_deref().and_then(codex_spent) {
            turn.spent = Some(spent);
        }
    }
    if agent == Agent::Codex {
        if let Some(limit) = session.as_deref().and_then(codex_limit) {
            host.emit(Event::Limit(limit));
        }
    }
    let spent = turn.spent_so_far();
    if spent.total() > 0 {
        host.emit(Event::Spent(spent));
    }
    turn.finish(host);
    let usage = match agent {
        Agent::Claude => {
            let baseline = baseline.and_then(|b| b.join().ok()).unwrap_or_default();
            turn.context_used
                .zip(turn.context_limit)
                .map(|(used, limit)| claude_context(used, limit, &baseline))
        }
        Agent::Codex => session.as_deref().and_then(codex_context),
    };
    if let Some(usage) = usage {
        host.emit(Event::Context(usage));
    }
    fork.last = turn.last_message.take();
    messages.extend(turn.into_messages());
    result
}

/// Told to Claude Code and Codex in a chat with no folder. No double quotes:
/// it goes into Codex's settings as a quoted string.
const PLAIN_CHAT: &str = "This is a plain conversation in a chat app, not a coding \
session: there is no project folder. Answer the person directly. Don't look for, read, \
create or change files, and don't run commands. ";

/// Codex's settings for a turn, the same for `exec` and the app server.
/// `plain` for a chat with no folder.
/// Tokens used by `ask_once`, all told, so tests can count what learning
/// after a turn costs.
pub static ASKED_TOKENS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One prompt to a Claude or ChatGPT model, with no tools and no memory,
/// and its answer: for Gerb's own small jobs, such as picking out what to
/// remember after a turn.
pub fn ask_once(agent: Agent, model: &str, prompt: &str) -> Option<String> {
    struct Words(String);
    impl Host for Words {
        fn emit(&mut self, event: Event) {
            match event {
                Event::Text(words) => self.0.push_str(&words),
                Event::Spent(spent) => {
                    ASKED_TOKENS.fetch_add(spent.total(), Ordering::Relaxed);
                }
                _ => {}
            }
        }
        fn approve(&mut self, _ask: &tools::Ask) -> bool {
            false
        }
    }
    let mut words = Words(String::new());
    let choice = Choice {
        effort: Some("low".into()),
        read_only: true,
        time_limit: Some(Duration::from_secs(120)),
        ..Default::default()
    };
    run_turn(
        agent,
        model,
        &choice,
        Path::new(""),
        prompt,
        &mut None,
        &mut Vec::new(),
        &mut words,
        &AtomicBool::new(false),
        &mut Fork::default(),
    )
    .ok()?;
    Some(words.0)
}

/// The plan's smallest model, for Gerb's own small jobs: Haiku on Claude,
/// a Luna model on ChatGPT, else the chat's own model.
pub fn smallest_model(agent: Agent, chat_model: &str) -> String {
    match agent {
        Agent::Claude => "haiku".to_string(),
        Agent::Codex => models(Agent::Codex)
            .into_iter()
            .map(|m| m.id)
            .filter(|id| id.contains("luna"))
            .max_by(|a, b| a.cmp(b))
            .unwrap_or_else(|| chat_model.to_string()),
    }
}

/// One call to Gerb's own tools, the same for every agent: a change or a
/// command asks you first, an agent repeating the very same call a third
/// time is stopped and told to try something else, and the tool runs in
/// Gerb's code. Gives the answer and whether it is an error.
fn gerb_call(
    turn: &mut Turn,
    (workspace, name, input): (&Path, &str, &Value),
    host: &mut dyn Host,
    cancel: &AtomicBool,
) -> (String, bool) {
    let signature = format!("{}|{name} {input}", turn.changes);
    let repeats = turn.calls.iter().filter(|c| **c == signature).count();
    turn.calls.push(signature);
    if tools::needs_approval(name) {
        turn.changes += 1;
    }
    if repeats >= 2 {
        return (
            "You already made this exact call twice this turn and got the same answer. \
             Don't repeat it: try a different approach, or answer with what you have."
                .into(),
            true,
        );
    }
    if tools::needs_approval(name) && !host.approve(&tools::ask(workspace, name, input)) {
        return ("Denied by the person.".into(), true);
    }
    match tools::execute_until(workspace, name, input, cancel) {
        Ok(output) => (output, false),
        Err(problem) => (problem, true),
    }
}

/// Whether Claude Code and Codex work through Gerb's own tools instead of
/// their built-in ones. On unless turned off in Settings; measured on six
/// coding tasks, all passed both ways, with 46% fewer tokens on Fable and
/// 6% fewer on Astra. `GERB_OWN_TOOLS` (1 or 0) decides in tests.
pub static OWN_TOOLS: AtomicBool = AtomicBool::new(true);

fn own_tools() -> bool {
    match std::env::var("GERB_OWN_TOOLS").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => OWN_TOOLS.load(Ordering::Relaxed),
    }
}

/// The Gerb to run as a tool server: `GERB_EXE` in tests, else this one.
fn gerb_exe() -> Option<String> {
    match std::env::var("GERB_EXE") {
        Ok(exe) if !exe.is_empty() => Some(exe),
        _ => std::env::current_exe().ok()?.to_str().map(str::to_string),
    }
}

/// Whether a Codex tool server call is one of Gerb's own tools.
fn is_gerb_tool(name: &Value) -> bool {
    matches!(
        name.as_str(),
        Some(
            "read_page"
                | "remember"
                | "search_memory"
                | "read_file"
                | "list_dir"
                | "write_file"
                | "edit_file"
                | "run_command"
                | "web_search"
        )
    )
}

/// Gerb Memory for one chat's agent: the snapshot it starts with, and how
/// to start the memory tool server. None when memory is off, or for checks
/// and reviewers, which read but don't learn.
pub struct MemoryRun {
    snapshot: String,
    server: (String, Vec<String>),
}

fn memory_run(
    chat: Option<u64>,
    workspace: &Path,
    choice: &Choice,
    asked: &str,
) -> Option<MemoryRun> {
    if !crate::memory::on() || choice.read_only || choice.budget.is_some() {
        return None;
    }
    // `GERB_EXE` names the Gerb to run as the server when this isn't Gerb
    // itself, as in the memory tests.
    let me = match std::env::var("GERB_EXE") {
        Ok(exe) if !exe.is_empty() => exe,
        _ => std::env::current_exe().ok()?.to_str()?.to_string(),
    };
    let chat = chat.unwrap_or(0);
    let notes = crate::memory::file()?;
    Some(MemoryRun {
        snapshot: crate::memory::for_chat(workspace, asked),
        server: (
            me,
            vec![
                "--memory".into(),
                chat.to_string(),
                workspace.display().to_string(),
                notes.display().to_string(),
            ],
        ),
    })
}

fn codex_options(
    choice: &Choice,
    plain: bool,
    memory: Option<&MemoryRun>,
    own: bool,
) -> Vec<String> {
    // Codex features turned off for this run, added at the end.
    let mut args_disable: Vec<&str> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let mut c = |value: String| {
        args.push("-c".into());
        args.push(value);
    };
    if let Some(effort) = &choice.effort {
        c(format!("model_reasoning_effort=\"{effort}\""));
    }
    // Fast is Codex's "priority" tier; otherwise the standard one,
    // whatever the person's own Codex settings say.
    let tier = if choice.fast { "priority" } else { "default" };
    c(format!("service_tier=\"{tier}\""));
    // The person's own tool servers from ~/.codex/config.toml join every
    // request too, and Gerb shows none of them, as with Claude.
    for name in codex_servers() {
        c(format!("mcp_servers.{name}.enabled=false"));
    }
    // Its list of skills is another 3k tokens on every request.
    c("skills.include_instructions=false".into());
    // The globe decides whether Codex may search, live, as Claude does.
    let web = tools::WEB_SEARCH_ON.load(Ordering::Relaxed) && !choice.read_only;
    let mode = if web { "live" } else { "disabled" };
    c(format!("web_search=\"{mode}\""));
    let plain = plain && !choice.read_only;
    let mut rule = if plain {
        PLAIN_CHAT.to_string()
    } else {
        String::new()
    };
    if own {
        // Gerb's own tools in place of Codex's shell (given when the
        // thread starts): every read, edit, command and search runs
        // through Gerb's code, and changes and commands ask you first.
        for feature in ["shell_tool", "unified_exec", "view_image"] {
            args_disable.push(feature);
        }
        // Codex's own web search would sit beside Gerb's.
        c("web_search=\"disabled\"".into());
        if web {
            rule.push_str(SOURCES_RULE);
        }
        rule.push_str(GERB_TOOLS_RULE);
    } else if web {
        // Codex's commands have no internet, so pages are opened with
        // Gerb's own reader, run as a tool server.
        let reader = std::env::current_exe()
            .ok()
            .and_then(|me| me.to_str().map(str::to_string))
            .filter(|me| !me.contains(['"', '\\']));
        rule.push_str(SOURCES_RULE);
        if let Some(me) = reader {
            c(format!("mcp_servers.gerb.command=\"{me}\""));
            c("mcp_servers.gerb.args=[\"--reader\"]".into());
            rule.push_str(CODEX_READER_RULE);
        }
    }
    if let Some(memory) = memory {
        if crate::memory::design().tools {
            let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
            let (me, args) = &memory.server;
            c(format!("mcp_servers.memory.command={}", quote(me)));
            let args: Vec<String> = args.iter().map(|a| quote(a)).collect();
            c(format!("mcp_servers.memory.args=[{}]", args.join(",")));
            // Saving a note is checked by Gerb itself (the person's own
            // words, no orders, no secrets), so Codex needn't ask.
            c("mcp_servers.memory.default_tools_approval_mode=\"approve\"".into());
        }
        rule.push_str(&memory.snapshot);
    }
    if !rule.is_empty() {
        // As a quoted string, which also holds the snapshot's newlines.
        c(format!(
            "developer_instructions={}",
            serde_json::to_string(&rule).unwrap_or_default()
        ));
    }
    // Codex's plugins (browser, computer use, documents and the like) and
    // image making add about 10k tokens to every request, and Gerb shows
    // none of them.
    for feature in CODEX_OFF.iter().chain(&args_disable) {
        args.push("--disable".into());
        args.push(feature.to_string());
    }
    args
}

/// Told to an agent working through Gerb's own tools.
const GERB_TOOLS_RULE: &str = " Work through the gerb tools: read_file and list_dir to look, \
edit_file for small changes and write_file for new files, run_command for commands, and \
web_search and read_page for the web. Changes and commands ask the person first, so \
don't stop to ask whether to go ahead: when the task is clear, do all of it.";

/// A chat's Claude Code, kept running between its messages.
struct Live {
    session: Option<String>,
    /// What it was started with; a change (another model, effort, the
    /// globe) needs a fresh one.
    sig: String,
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    rx: std::sync::mpsc::Receiver<Incoming>,
    stderr: Option<std::process::ChildStderr>,
    socket: PathBuf,
    used: std::time::Instant,
}

static LIVE: std::sync::Mutex<Vec<Live>> = std::sync::Mutex::new(Vec::new());

/// How long a kept agent waits for the next message before it is closed:
/// an idle Claude Code holds about 200 MB.
const IDLE: Duration = Duration::from_secs(600);

fn live_signature(model: &str, choice: &Choice, folder: &Path) -> String {
    format!(
        "{model}|{:?}|{}|{}|{}|{}|{}",
        choice.effort,
        choice.fast,
        tools::WEB_SEARCH_ON.load(Ordering::Relaxed),
        folder.display(),
        crate::attach::dir().is_dir(),
        own_tools()
    )
}

/// The kept agent for this session, if it was started the same way and is
/// still running. Any other kept agent for the session is closed.
fn take_live(session: &str, sig: &str) -> Option<Live> {
    let mut live = LIVE.lock().ok()?;
    let mut found = None;
    let mut i = 0;
    while i < live.len() {
        if live[i].session.as_deref() == Some(session) {
            let mut one = live.remove(i);
            let running = matches!(one.child.try_wait(), Ok(None));
            if running && one.sig == sig && found.is_none() {
                found = Some(one);
            } else {
                close_live(&mut one);
            }
        } else {
            i += 1;
        }
    }
    found
}

fn close_live(live: &mut Live) {
    let _ = live.child.kill();
    let _ = live.child.wait();
    let _ = std::fs::remove_file(&live.socket);
}

/// Keeps an agent for its chat's next message, and closes the ones that
/// have waited longer than `IDLE`.
fn put_live(live: Live) {
    start_reaper();
    if let Ok(mut all) = LIVE.lock() {
        all.push(live);
    }
}

/// Every 30 seconds, closes the kept agents that have waited longer than
/// `IDLE` for their next message.
fn start_reaper() {
    static REAPER: std::sync::Once = std::sync::Once::new();
    REAPER.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(30));
            if let Ok(mut all) = LIVE.lock() {
                all.retain_mut(|l| {
                    let keep = l.used.elapsed() < IDLE;
                    if !keep {
                        close_live(l);
                    }
                    keep
                });
            }
            if let Ok(mut all) = APPS.lock() {
                all.retain_mut(|a| {
                    let keep = a.used.elapsed() < IDLE;
                    if !keep {
                        close_app(a);
                    }
                    keep
                });
            }
        });
    });
}

/// Whether a kept agent still holds this session's conversation. Gerb's
/// sessions aren't saved by the agents, so one that isn't kept is gone.
/// It must also have been started the way this turn would start it (the
/// same model, effort, tools and folder): one started otherwise is closed
/// and replaced, and its conversation goes with it.
pub fn is_live(
    agent: Agent,
    session: &str,
    (model, choice, workspace): (&str, &Choice, &Path),
) -> bool {
    let folder = if workspace.as_os_str().is_empty() {
        plain_folder()
    } else {
        workspace.to_path_buf()
    };
    match agent {
        Agent::Claude => {
            let sig = live_signature(model, choice, &folder);
            LIVE.lock().is_ok_and(|mut all| {
                all.iter_mut().any(|l| {
                    l.session.as_deref() == Some(session)
                        && l.sig == sig
                        && matches!(l.child.try_wait(), Ok(None))
                })
            })
        }
        Agent::Codex => {
            let sandbox = if workspace.as_os_str().is_empty() {
                "read-only"
            } else {
                "workspace-write"
            };
            let sig = codex_signature(model, choice, sandbox, &folder);
            APPS.lock().is_ok_and(|mut all| {
                all.iter_mut().any(|a| {
                    a.thread == session && a.sig == sig && matches!(a.child.try_wait(), Ok(None))
                })
            })
        }
    }
}

/// How a chat's Codex was started, to tell whether it can be used again.
fn codex_signature(model: &str, choice: &Choice, sandbox: &str, folder: &Path) -> String {
    format!(
        "{model}|{}|{sandbox}|{}",
        // Without the memory snapshot: a new note doesn't restart the chat.
        codex_options(choice, sandbox == "read-only", None, own_tools()).join(" "),
        folder.display()
    )
}

/// Closes every kept agent, when Gerb quits.
pub fn close_all() {
    if let Ok(mut all) = LIVE.lock() {
        for live in all.iter_mut() {
            close_live(live);
        }
        all.clear();
    }
    if let Ok(mut all) = APPS.lock() {
        for app in all.iter_mut() {
            close_app(app);
        }
        all.clear();
    }
}

/// Where a turn forks the conversation (after a rewind), and the id of the
/// turn's last message, where a later rewind can fork it.
#[derive(Default)]
pub struct Fork {
    pub at: Option<String>,
    pub last: Option<String>,
    /// The chat the turn belongs to, for an ordinary turn in a chat: its
    /// agent is kept running for the next message, and can be steered.
    pub chat: Option<u64>,
}

/// Claude Code's own breakdown of a fresh session in this folder (system
/// prompt, tools, skills, memory), from its `/context` command, which
/// answers without asking the model. Kept per folder and model.
fn claude_baseline(program: &Path, folder: &Path, model: &str) -> Vec<(String, u64)> {
    type Parts = Vec<(String, u64)>;
    static CACHE: std::sync::Mutex<Vec<(PathBuf, String, Parts)>> =
        std::sync::Mutex::new(Vec::new());
    if let Ok(cache) = CACHE.lock() {
        if let Some((_, _, parts)) = cache.iter().find(|(f, m, _)| f == folder && m == model) {
            return parts.clone();
        }
    }
    let Ok(out) = Command::new(program)
        .current_dir(folder)
        .args([
            "-p",
            "--no-session-persistence",
            "--output-format",
            "json",
            "--model",
            model,
            "--",
            "/context",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let json: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let parts = context_table(json["result"].as_str().unwrap_or(""));
    if !parts.is_empty() {
        if let Ok(mut cache) = CACHE.lock() {
            cache.push((folder.to_path_buf(), model.to_string(), parts.clone()));
        }
    }
    parts
}

/// Reads Claude Code's "Estimated usage by category" table into Gerb's
/// parts. Deferred tools aren't loaded, and free space isn't used.
pub fn context_table(markdown: &str) -> Vec<(String, u64)> {
    let mut parts: Vec<(String, u64)> = Vec::new();
    let mut add = |label: &str, tokens: u64| match parts.iter_mut().find(|(name, _)| name == label)
    {
        Some((_, total)) => *total += tokens,
        None => parts.push((label.to_string(), tokens)),
    };
    let mut in_table = false;
    for line in markdown.lines() {
        if line.starts_with("###") {
            in_table = line.contains("by category");
            continue;
        }
        if !in_table || !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        let (Some(name), Some(amount)) = (cells.get(1), cells.get(2)) else {
            continue;
        };
        let Some(tokens) = tokens_from(amount) else {
            continue;
        };
        let name = name.to_lowercase();
        let label = if name.contains("deferred")
            || name.contains("free space")
            || name.contains("buffer")
        {
            continue;
        } else if name.starts_with("system prompt") {
            "System prompt"
        } else if name.contains("tools") {
            "Tools"
        } else if name.contains("skills") || name.contains("agents") {
            "Skills"
        } else if name.contains("memory") {
            "Memory"
        } else if name.contains("messages") {
            "Conversation"
        } else {
            continue;
        };
        add(label, tokens);
    }
    parts
}

/// "3.8k" is 3800, "1m" a million, "512" itself.
fn tokens_from(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches('~').to_lowercase();
    let (number, scale) = if let Some(n) = text.strip_suffix('k') {
        (n, 1_000.0)
    } else if let Some(n) = text.strip_suffix('m') {
        (n, 1_000_000.0)
    } else {
        (text.as_str(), 1.0)
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .map(|n| (n * scale).round() as u64)
}

/// The window's parts after a turn: the fresh session's parts, with the
/// rest of what is used counted as the conversation, in the order they
/// fill the window.
pub fn claude_context(used: u64, limit: u64, baseline: &[(String, u64)]) -> ContextUse {
    let fixed: u64 = baseline
        .iter()
        .filter(|(label, _)| label != "Conversation")
        .map(|(_, tokens)| tokens)
        .sum();
    let mut parts: Vec<(String, u64)> = ["System prompt", "Tools", "Skills"]
        .iter()
        .filter_map(|label| baseline.iter().find(|(l, _)| l == label).cloned())
        .collect();
    parts.push(("Conversation".into(), used.saturating_sub(fixed)));
    if let Some(memory) = baseline.iter().find(|(l, _)| l == "Memory") {
        parts.push(memory.clone());
    }
    ContextUse {
        used,
        limit,
        parts,
        saved: None,
    }
}

/// How full a Codex thread's window is, from the session log Codex keeps
/// for it under ~/.codex/sessions.
fn codex_context(thread: &str) -> Option<ContextUse> {
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    let root = home.join(".codex/sessions");
    let file = find_file(&root, &format!("{thread}.jsonl"), 4)?;
    let text = std::fs::read_to_string(file).ok()?;
    let info = text
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|e| e["payload"]["type"] == "token_count" && e["payload"]["info"].is_object())?;
    let info = &info["payload"]["info"];
    let used = info["last_token_usage"]["total_tokens"].as_u64()?;
    let limit = info["model_context_window"].as_u64()?;
    Some(ContextUse {
        used,
        limit,
        // Codex doesn't say what the window holds, only how much.
        parts: vec![("Conversation".into(), used)],
        saved: None,
    })
}

/// What a Codex thread has used so far, from its session log.
fn codex_spent(thread: &str) -> Option<crate::agent::Spent> {
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    let file = find_file(&home.join(".codex/sessions"), &format!("{thread}.jsonl"), 4)?;
    let text = std::fs::read_to_string(file).ok()?;
    let info = text
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|e| e["payload"]["type"] == "token_count" && e["payload"]["info"].is_object())?;
    let total = &info["payload"]["info"]["total_token_usage"];
    let n = |k: &str| total[k].as_u64().unwrap_or(0);
    Some(crate::agent::Spent {
        input: n("input_tokens"),
        cached: n("cached_input_tokens"),
        output: n("output_tokens"),
    })
}

/// How much of the ChatGPT plan is used, from Codex's own session log.
fn codex_limit(thread: &str) -> Option<crate::limits::PlanLimit> {
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    let file = find_file(&home.join(".codex/sessions"), &format!("{thread}.jsonl"), 4)?;
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|e| crate::limits::from_codex(&e["payload"]["rate_limits"]))
}

/// A file whose name ends with `suffix`, newest folders first.
fn find_file(dir: &Path, suffix: &str, depth: u32) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    entries.reverse();
    for path in entries {
        if path.is_dir() && depth > 0 {
            if let Some(found) = find_file(&path, suffix, depth - 1) {
                return Some(found);
            }
        } else if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(suffix))
        {
            return Some(path);
        }
    }
    None
}

/// What a session's window holds right now, by part, from Claude Code's
/// `/context`, which answers without asking the model.
fn context_now(program: &Path, folder: &Path, model: &str, session: &str) -> Option<ContextUse> {
    let out = Command::new(program)
        .current_dir(folder)
        .args([
            "-p",
            "--output-format",
            "json",
            "--model",
            model,
            "--resume",
            session,
        ])
        .args(["--", "/context"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let json: Value = serde_json::from_slice(&out.stdout).ok()?;
    let markdown = json["result"].as_str()?;
    // "**Tokens:** 39.2k / 1m (4%)"
    let line = markdown.lines().find(|l| l.contains("Tokens:**"))?;
    let numbers = line.split("Tokens:**").nth(1)?.split('(').next()?;
    let (used, limit) = numbers.split_once('/')?;
    let parts = context_table(markdown);
    let used = tokens_from(used)?;
    let limit = tokens_from(limit)?;
    let mut usage = claude_context(used, limit, &parts);
    // Here the conversation is measured, not left over.
    if let Some(conversation) = parts.iter().find(|(l, _)| l == "Conversation") {
        if let Some(part) = usage.parts.iter_mut().find(|(l, _)| l == "Conversation") {
            part.1 = conversation.1;
        }
    }
    Some(usage)
}

/// Asks Claude Code to compact a session's conversation, then measures the
/// window again. `before` is how full it was, to say what was saved.
pub fn compact(
    model: &str,
    workspace: &Path,
    session: &str,
    before: Option<u64>,
) -> Result<ContextUse, String> {
    let program = find(Agent::Claude).ok_or("Claude Code isn't installed.")?;
    let folder = if workspace.as_os_str().is_empty() {
        plain_folder()
    } else {
        workspace.to_path_buf()
    };
    let out = Command::new(&program)
        .current_dir(&folder)
        .args(["-p", "--output-format", "stream-json", "--verbose"])
        .args(["--model", model, "--resume", session, "--", "/compact"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let compacted = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|e| e["subtype"] == "compact_boundary");
    if !compacted {
        return Err("Claude Code didn't compact the conversation.".to_string());
    }
    let mut usage = context_now(&program, &folder, model, session)
        .ok_or("The conversation was compacted, but Gerb couldn't measure it again.")?;
    usage.saved = before
        .map(|b| b.saturating_sub(usage.used))
        .filter(|saved| *saved > 0);
    Ok(usage)
}

fn now() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// A question from Claude Code's hook becomes Gerb's approval card.
fn approve(folder: &Path, question: &Value, host: &mut dyn Host) -> bool {
    let (name, input) = gerb_tool(
        question["tool_name"].as_str().unwrap_or(""),
        &question["tool_input"],
    );
    // Reading a web page through Gerb's own reader only reads, like
    // WebFetch, so it needs no card while the globe is on.
    if name == "run_command"
        && tools::WEB_SEARCH_ON.load(Ordering::Relaxed)
        && tools::reader_url(input["command"].as_str().unwrap_or("")).is_some()
    {
        return true;
    }
    host.approve(&tools::ask(folder, &name, &input))
}

/// The tool servers in the person's Codex settings, by name.
fn codex_servers() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let settings = std::fs::read_to_string(Path::new(&home).join(".codex/config.toml"));
    servers_in(&settings.unwrap_or_default())
}

/// `[mcp_servers.name]` headings, not their `.env` and such, and only
/// names that are safe to pass back as a setting.
fn servers_in(settings: &str) -> Vec<String> {
    let mut names: Vec<String> = settings
        .lines()
        .filter_map(|line| line.trim().strip_prefix("[mcp_servers.")?.strip_suffix(']'))
        .filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .filter(|name| *name != "gerb")
        .map(str::to_string)
        .collect();
    names.dedup();
    names
}

/// Told to Codex while it may use the web: its commands can't reach the
/// internet, so pages are opened with Gerb's reader. No double quotes.
const CODEX_READER_RULE: &str = " To open a web page, such as a product page you found in a \
search, use the read_page tool from the gerb server, never curl or a command: it gives the \
page's text and lists its pictures. For a product, open its own page (an address with /dp/ \
on Amazon), not a search page. Pages are long, so open as few as you need, \
usually two or three, and stop once you have the answer.";

/// Told to Claude while it may use the web: Gerb's own page reader, for
/// pages WebFetch can't open and for a page's pictures.
fn reader_rule() -> Option<String> {
    let me = std::env::current_exe().ok()?;
    let me = me.to_str()?;
    (!me.contains(char::is_whitespace)).then(|| {
        format!(
            " To open a web page, run exactly this as its own Bash command, with nothing \
             before or after it, once per page: {me} --read-page 'https://the.page/address' \
             . It gives the page's text and lists its pictures, and needs no approval. For a \
             product, open its own page (an address with /dp/ on Amazon), not a search page. \
             If a site answers 429 or 503, don't try it again; use what you have."
        )
    })
}

/// Claude Code's tools under the names Gerb's cards and approvals know.
fn gerb_tool(name: &str, input: &Value) -> (String, Value) {
    let path = |key: &str| input[key].as_str().unwrap_or("").to_string();
    // Gerb's own tools, called through its tool server, already are.
    if let Some(own) = name.strip_prefix("mcp__gerb__") {
        return (own.to_string(), input.clone());
    }
    match name {
        "Bash" => ("run_command".into(), json!({"command": path("command")})),
        "Read" => ("read_file".into(), json!({"path": path("file_path")})),
        "Write" => (
            "write_file".into(),
            json!({"path": path("file_path"), "content": path("content")}),
        ),
        "Edit" => (
            "edit_file".into(),
            json!({"path": path("file_path"), "old": path("old_string"), "new": path("new_string")}),
        ),
        "MultiEdit" => {
            let edits = input["edits"].as_array().cloned().unwrap_or_default();
            let join = |key: &str| {
                edits
                    .iter()
                    .filter_map(|e| e[key].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            (
                "edit_file".into(),
                json!({"path": path("file_path"), "old": join("old_string"), "new": join("new_string")}),
            )
        }
        "LS" => ("list_dir".into(), json!({"path": path("path")})),
        other => (other.to_string(), input.clone()),
    }
}

/// One turn's worth of what the agent did, as Gerb blocks.
#[derive(Default)]
struct Turn {
    /// (role, block) in the order they happened.
    blocks: Vec<(Role, Block)>,
    /// Gerb's own tool calls this turn, as name and input, to catch an
    /// agent repeating itself.
    calls: Vec<String>,
    /// How many changes (edits, writes, commands) have run, so reading a
    /// file again after changing it doesn't count as repeating oneself.
    changes: usize,
    /// Text being streamed right now, not yet in `blocks`.
    writing: String,
    /// Codex's command ids, waiting for their output.
    failed: Option<String>,
    /// Tokens in the context after the last request of the turn, and the
    /// model's window, as Claude Code reports them.
    context_used: Option<u64>,
    context_limit: Option<u64>,
    /// The agent's to-do list, and the to-do tool calls still waiting for
    /// their answer (they show on the plan card, not as tool cards).
    plan: PlanTracker,
    plan_calls: Vec<(String, String)>,
    /// Claude Code's web searches still running, whose results come back
    /// as a list of links Gerb turns into its source cards.
    web_searches: Vec<String>,
    /// Tools shown as started and not yet finished, oldest first, and the
    /// answers that came back ahead of an older one. The window pairs each
    /// answer with the oldest card still waiting, so answers go out in order.
    open_tools: Vec<String>,
    held: Vec<(String, String, bool)>,
    /// Claude Code's id for the newest message of the turn.
    last_message: Option<String>,
    /// Claude Code's usage per request, by message id; a message comes in
    /// several events that repeat its usage.
    requests: std::collections::HashMap<String, crate::agent::Spent>,
    /// The whole turn's usage as Claude Code or Codex reports it at the end.
    spent: Option<crate::agent::Spent>,
    /// The input of the turn's latest request, to judge the next one.
    last_input: u64,
}

impl Turn {
    /// What the turn has used so far.
    fn spent_so_far(&self) -> crate::agent::Spent {
        self.spent.unwrap_or_else(|| {
            self.requests
                .values()
                .fold(crate::agent::Spent::default(), |a, b| crate::agent::Spent {
                    input: a.input + b.input,
                    cached: a.cached + b.cached,
                    output: a.output + b.output,
                })
        })
    }
}

impl Turn {
    fn text_delta(&mut self, piece: &str, host: &mut dyn Host) {
        self.writing.push_str(piece);
        host.emit(Event::TextDelta(piece.to_string()));
    }

    /// Ends the text being written, as one piece of the reply.
    fn end_text(&mut self, host: &mut dyn Host) {
        let words = std::mem::take(&mut self.writing);
        if !words.trim().is_empty() {
            host.emit(Event::Text(words.trim().to_string()));
            self.blocks.push((Role::Assistant, Block::Text(words)));
        }
    }

    /// A whole piece of text that wasn't streamed.
    fn whole_text(&mut self, words: &str, host: &mut dyn Host) {
        self.end_text(host);
        if !words.trim().is_empty() {
            host.emit(Event::Text(words.trim().to_string()));
            self.blocks
                .push((Role::Assistant, Block::Text(words.to_string())));
        }
    }

    fn tool_started(&mut self, id: &str, name: &str, input: Value, host: &mut dyn Host) {
        self.end_text(host);
        // Claude Code looking up its own deferred tools is housekeeping,
        // not something to show.
        if name == "ToolSearch" {
            self.plan_calls.push((id.to_string(), name.to_string()));
            return;
        }
        if self.plan.apply(name, &input) {
            self.plan_calls.push((id.to_string(), name.to_string()));
            host.emit(Event::Plan(self.plan.steps.clone()));
            self.blocks.push((
                Role::Assistant,
                Block::ToolUse {
                    id: id.to_string(),
                    name: name.to_string(),
                    input,
                },
            ));
            return;
        }
        if name == "WebSearch" {
            self.web_searches.push(id.to_string());
        }
        let description = tools::describe(name, &input);
        host.emit(Event::ToolStarted(description));
        self.open_tools.push(id.to_string());
        self.blocks.push((
            Role::Assistant,
            Block::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            },
        ));
    }

    fn tool_finished(&mut self, id: &str, output: String, is_error: bool, host: &mut dyn Host) {
        if let Some(at) = self.plan_calls.iter().position(|(call, _)| call == id) {
            let (_, name) = self.plan_calls.remove(at);
            if name == "TaskCreate" && !is_error {
                self.plan.created(&output);
            }
            return;
        }
        // A search's links become the numbered sources the search card
        // shows; the model still gets its own words.
        let shown = match self.web_searches.iter().position(|s| s == id) {
            Some(at) => {
                self.web_searches.remove(at);
                match is_error {
                    true => output.clone(),
                    false => tools::sources_text(&tools::claude_search_links(&output)),
                }
            }
            None => output.clone(),
        };
        self.held.push((id.to_string(), shown, is_error));
        while let Some(first) = self.open_tools.first() {
            let Some(at) = self.held.iter().position(|(held, ..)| held == first) else {
                break;
            };
            let (_, output, is_error) = self.held.remove(at);
            self.open_tools.remove(0);
            host.emit(Event::ToolFinished { output, is_error });
        }
        self.blocks.push((
            Role::User,
            Block::ToolResult {
                id: id.to_string(),
                content: output,
                is_error,
            },
        ));
    }

    fn finish(&mut self, host: &mut dyn Host) {
        // Answers still held behind a tool that never answered.
        for (_, output, is_error) in std::mem::take(&mut self.held) {
            host.emit(Event::ToolFinished { output, is_error });
        }
        self.end_text(host);
    }

    /// Consecutive blocks of one role make one message.
    fn into_messages(self) -> Vec<Message> {
        let mut out: Vec<Message> = Vec::new();
        for (role, block) in self.blocks {
            match out.last_mut() {
                Some(last) if last.role == role => last.blocks.push(block),
                _ => out.push(Message {
                    role,
                    blocks: vec![block],
                }),
            }
        }
        out
    }

    /// One line of Claude Code's `stream-json` output.
    fn claude(&mut self, event: &Value, host: &mut dyn Host, session: &mut Option<String>) {
        if let Some(id) = event["session_id"].as_str() {
            *session = Some(id.to_string());
        }
        match event["type"].as_str().unwrap_or("") {
            "rate_limit_event" => {
                if let Some(limit) = crate::limits::from_claude(event) {
                    host.emit(Event::Limit(limit));
                }
            }
            "stream_event" => {
                let delta = &event["event"]["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        self.text_delta(delta["text"].as_str().unwrap_or(""), host)
                    }
                    Some("thinking_delta") => host.emit(Event::Thinking(
                        delta["thinking"].as_str().unwrap_or("").to_string(),
                    )),
                    _ => {}
                }
            }
            "assistant" => {
                if let Some(id) = event["uuid"].as_str() {
                    self.last_message = Some(id.to_string());
                }
                // Everything the request sent, plus what came back, is
                // what sits in the window now.
                let usage = &event["message"]["usage"];
                if let (true, Some(id)) = (usage.is_object(), event["message"]["id"].as_str()) {
                    let n = |k: &str| usage[k].as_u64().unwrap_or(0);
                    let input = n("input_tokens")
                        + n("cache_creation_input_tokens")
                        + n("cache_read_input_tokens");
                    self.last_input = input;
                    self.requests.insert(
                        id.to_string(),
                        crate::agent::Spent {
                            input,
                            cached: n("cache_read_input_tokens"),
                            output: n("output_tokens"),
                        },
                    );
                }
                if usage.is_object() {
                    let n = |k: &str| usage[k].as_u64().unwrap_or(0);
                    self.context_used = Some(
                        n("input_tokens")
                            + n("cache_creation_input_tokens")
                            + n("cache_read_input_tokens")
                            + n("output_tokens"),
                    );
                }
                for part in event["message"]["content"].as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        // Streamed already, through the deltas above.
                        Some("text") if !self.writing.is_empty() => self.end_text(host),
                        Some("text") => self.whole_text(part["text"].as_str().unwrap_or(""), host),
                        Some("tool_use") => {
                            let (name, input) =
                                gerb_tool(part["name"].as_str().unwrap_or(""), &part["input"]);
                            self.tool_started(
                                part["id"].as_str().unwrap_or(""),
                                &name,
                                input,
                                host,
                            );
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for part in event["message"]["content"].as_array().into_iter().flatten() {
                    if part["type"] == "tool_result" {
                        let output = match &part["content"] {
                            Value::String(text) => text.clone(),
                            Value::Array(parts) => parts
                                .iter()
                                .filter_map(|p| p["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                            _ => String::new(),
                        };
                        let is_error = part["is_error"].as_bool().unwrap_or(false);
                        self.tool_finished(
                            part["tool_use_id"].as_str().unwrap_or(""),
                            output,
                            is_error,
                            host,
                        );
                    }
                }
            }
            "result" if event["is_error"].as_bool() != Some(true) => {
                let usage = &event["usage"];
                if usage.is_object() {
                    let n = |k: &str| usage[k].as_u64().unwrap_or(0);
                    self.spent = Some(crate::agent::Spent {
                        input: n("input_tokens")
                            + n("cache_creation_input_tokens")
                            + n("cache_read_input_tokens"),
                        cached: n("cache_read_input_tokens"),
                        output: n("output_tokens"),
                    });
                }
                for (_, model) in event["modelUsage"].as_object().into_iter().flatten() {
                    if let Some(limit) = model["contextWindow"].as_u64() {
                        self.context_limit = Some(limit);
                    }
                }
            }
            "result" => {
                self.failed = Some(
                    event["result"]
                        .as_str()
                        .unwrap_or("Claude Code stopped with an error.")
                        .to_string(),
                );
            }
            _ => {}
        }
    }

    /// One line of `codex exec --json` output.
    fn codex(&mut self, event: &Value, host: &mut dyn Host, session: &mut Option<String>) {
        let item = &event["item"];
        let id = item["id"].as_str().unwrap_or("");
        match (event["type"].as_str().unwrap_or(""), item["type"].as_str()) {
            ("thread.started", _) => {
                if let Some(thread) = event["thread_id"].as_str() {
                    *session = Some(thread.to_string());
                }
            }
            ("item.completed", Some("agent_message")) => {
                self.whole_text(item["text"].as_str().unwrap_or(""), host)
            }
            ("item.completed", Some("reasoning")) => host.emit(Event::Thinking(
                item["text"].as_str().unwrap_or("").to_string(),
            )),
            ("item.started", Some("command_execution")) => {
                let command = item["command"].as_str().unwrap_or("");
                // Codex wraps commands as `/bin/zsh -lc <command>`.
                let command = command.split_once(" -lc ").map_or(command, |(_, c)| c);
                let command = command
                    .strip_prefix('\'')
                    .and_then(|c| c.strip_suffix('\''))
                    .unwrap_or(command);
                self.tool_started(id, "run_command", json!({"command": command}), host);
            }
            ("item.completed", Some("command_execution")) => {
                let failed = item["exit_code"].as_i64().is_some_and(|code| code != 0);
                let mut output = item["aggregated_output"].as_str().unwrap_or("").to_string();
                if let Some(code) = item["exit_code"].as_i64().filter(|c| *c != 0) {
                    output.push_str(&format!("(exit code {code})"));
                }
                self.tool_finished(id, output, failed, host);
            }
            // Pages opened with Gerb's own reader show as page pills, and
            // Gerb Memory's calls as what was remembered or looked up.
            ("item.started", Some("mcp_tool_call")) if is_gerb_tool(&item["tool"]) => {
                let name = item["tool"].as_str().unwrap_or("");
                self.tool_started(id, name, item["arguments"].clone(), host);
            }
            ("item.completed", Some("mcp_tool_call")) if is_gerb_tool(&item["tool"]) => {
                let result = &item["result"];
                let mut output: String = result["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect();
                if let Some(error) = item["error"]["message"].as_str() {
                    output = error.to_string();
                }
                let failed = !item["error"].is_null()
                    || result["is_error"] == true
                    || result["isError"] == true;
                self.tool_finished(id, output, failed, host);
            }
            ("item.completed", Some("file_change")) => {
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                for (n, change) in changes.iter().enumerate() {
                    let path = change["path"].as_str().unwrap_or("?");
                    let verb = match change["kind"].as_str() {
                        Some("add") => "write_file",
                        _ => "edit_file",
                    };
                    let change_id = format!("{id}-{n}");
                    self.tool_started(&change_id, verb, json!({"path": path}), host);
                    let done = match change["kind"].as_str() {
                        Some("add") => "Created.",
                        Some("delete") => "Deleted.",
                        _ => "Changed.",
                    };
                    self.tool_finished(&change_id, done.into(), false, host);
                }
            }
            ("item.started" | "item.updated" | "item.completed", Some("todo_list")) => {
                // Codex's list says only done or not; the first not done
                // is the one it is on, unless the list is finished.
                let items = item["items"].as_array().cloned().unwrap_or_default();
                let current = items.iter().position(|i| i["completed"] != true);
                let finished = event["type"] == "item.completed";
                let todos: Vec<Value> = items
                    .iter()
                    .enumerate()
                    .map(|(n, i)| {
                        let status = if i["completed"] == true {
                            "completed"
                        } else if Some(n) == current && !finished {
                            "in_progress"
                        } else {
                            "pending"
                        };
                        json!({"content": i["text"], "status": status})
                    })
                    .collect();
                let input = json!({ "todos": todos });
                self.plan.apply("TodoWrite", &input);
                host.emit(Event::Plan(self.plan.steps.clone()));
                // Kept in TodoWrite's shape, so a saved chat shows it again.
                self.blocks.push((
                    Role::Assistant,
                    Block::ToolUse {
                        id: format!("{id}-{}", self.plan_calls.len()),
                        name: "TodoWrite".into(),
                        input,
                    },
                ));
                self.plan_calls.push((String::new(), String::new()));
            }
            ("item.completed", Some("web_search")) => {
                let query = item["query"].as_str().unwrap_or("");
                self.tool_started(id, "web_search", json!({"query": query}), host);
                let found: Vec<tools::Source> = item["results"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| {
                        Some(tools::Source {
                            title: r["title"].as_str()?.to_string(),
                            link: r["url"].as_str()?.to_string(),
                            snippet: r["snippet"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .collect();
                self.tool_finished(id, tools::sources_text(&found), false, host);
            }
            // An ephemeral run keeps no log to read tokens from; its end
            // says them.
            ("turn.completed", _) if event["usage"].is_object() => {
                let usage = &event["usage"];
                let n = |k: &str| usage[k].as_u64().unwrap_or(0);
                self.spent = Some(crate::agent::Spent {
                    input: n("input_tokens"),
                    cached: n("cached_input_tokens"),
                    output: n("output_tokens"),
                });
            }
            ("turn.failed", _) | ("error", _) => {
                let message = event["error"]["message"]
                    .as_str()
                    .or(event["message"].as_str())
                    .unwrap_or("Codex stopped with an error.");
                self.failed = Some(message.to_string());
            }
            _ => {}
        }
    }
}

/// A hook's question as one line for the socket. Written again as compact
/// JSON, which escapes the newlines inside strings and keeps every space in
/// them; squashing whitespace would change the code being shown.
fn one_line(question: &str) -> String {
    serde_json::from_str::<Value>(question)
        .map(|value| value.to_string())
        .unwrap_or_else(|_| question.replace('\n', " "))
}

/// `Gerb --approve <socket>`: run by Claude Code's PreToolUse hook. It
/// passes the tool call to the window and prints Claude Code's answer.
/// If Gerb can't be reached, the answer is no.
pub fn approve_hook(socket: &str) -> ! {
    let mut question = String::new();
    let _ = std::io::stdin().read_to_string(&mut question);
    let question = one_line(&question);
    let answer = UnixStream::connect(socket)
        .and_then(|mut stream| {
            stream.write_all(question.as_bytes())?;
            stream.write_all(b"\n")?;
            let mut answer = String::new();
            BufReader::new(stream).read_line(&mut answer)?;
            Ok(answer.trim().to_string())
        })
        .unwrap_or_default();
    let allow = answer == "allow";
    // "deny:<why>" says why, for the model to read.
    let reason = if allow {
        "Approved in Gerb."
    } else {
        answer.strip_prefix("deny:").unwrap_or("Denied in Gerb.")
    };
    println!(
        "{}",
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": if allow { "allow" } else { "deny" },
            "permissionDecisionReason": reason,
        }})
    );
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_call_a_third_time_is_stopped() {
        struct Yes;
        impl Host for Yes {
            fn emit(&mut self, _event: Event) {}
            fn approve(&mut self, _ask: &tools::Ask) -> bool {
                true
            }
        }
        let dir = std::env::temp_dir().join(format!("gerb-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        let mut turn = Turn::default();
        let input = json!({"path": "a.txt"});
        let call = |turn: &mut Turn| {
            gerb_call(
                turn,
                (&dir, "read_file", &input),
                &mut Yes,
                &AtomicBool::new(false),
            )
        };
        assert!(!call(&mut turn).1);
        assert!(!call(&mut turn).1);
        let (said, failed) = call(&mut turn);
        assert!(failed && said.contains("twice"));
        // Reading again after a change is checking the change, not
        // repeating oneself.
        let edit = json!({"path": "a.txt", "old": "hello", "new": "hi"});
        let (_, failed) = gerb_call(
            &mut turn,
            (&dir, "edit_file", &edit),
            &mut Yes,
            &AtomicBool::new(false),
        );
        assert!(!failed);
        assert!(!call(&mut turn).1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn codex_tool_servers_are_found_by_name() {
        let settings = "[mcp_servers.node_repl]\ncommand = \"x\"\n[mcp_servers.node_repl.env]\nA = \"1\"\n[mcp_servers.robinhood]\n";
        assert_eq!(servers_in(settings), vec!["node_repl", "robinhood"]);
    }

    #[test]
    fn a_reviewer_gets_only_reading_tools() {
        assert_eq!(claude_tools(true, false), "Read,Grep,Glob");
        let builder = claude_tools(false, true);
        for tool in ["Bash", "Edit", "Write", "TaskCreate", "WebSearch"] {
            assert!(builder.contains(tool), "{tool}");
        }
        assert!(!claude_tools(false, false).contains("Web"));
    }

    #[test]
    fn a_check_stops_before_the_request_that_would_pass_its_limit() {
        assert!(fits(20_000, 6_000, 60_000));
        assert!(!fits(40_000, 6_000, 60_000));
    }

    #[test]
    fn a_hook_question_keeps_its_indentation() {
        let asked = "{\n  \"tool_input\": {\"content\": \"def f():\\n    return  1\"}\n}\n";
        let line = one_line(asked);
        assert!(!line.contains('\n'));
        let back: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(back["tool_input"]["content"], "def f():\n    return  1");
    }

    #[test]
    fn a_turn_adds_up_each_request_once() {
        let mut turn = Turn::default();
        let mut host = Sink;
        let message = |id: &str, input: u64| {
            json!({"type": "assistant", "message": {"id": id, "content": [],
                "usage": {"input_tokens": input, "cache_read_input_tokens": 1000, "output_tokens": 10}}})
        };
        // A message arrives in several events that repeat its usage.
        for event in [message("a", 5), message("a", 5), message("b", 7)] {
            turn.claude(&event, &mut host, &mut None);
        }
        let spent = turn.spent_so_far();
        assert_eq!((spent.input, spent.cached, spent.output), (2012, 2000, 20));
    }

    struct Sink;
    impl Host for Sink {
        fn emit(&mut self, _event: Event) {}
        fn approve(&mut self, _ask: &tools::Ask) -> bool {
            false
        }
    }

    struct Log(Vec<Event>);
    impl Host for Log {
        fn emit(&mut self, event: Event) {
            self.0.push(event);
        }
        fn approve(&mut self, _: &tools::Ask) -> bool {
            true
        }
    }

    #[test]
    fn codex_events_become_cards_and_text() {
        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        let mut session = None;
        for line in [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"item.started","item":{"id":"i1","type":"command_execution","command":"/bin/zsh -lc ls"}}"#,
            r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","aggregated_output":"a.txt\n","exit_code":0}}"#,
            r#"{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"One file."}}"#,
        ] {
            turn.codex(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        }
        turn.finish(&mut log);
        assert_eq!(session.as_deref(), Some("t1"));
        assert_eq!(log.0[0], Event::ToolStarted("Run ls".into()));
        assert_eq!(log.0.last(), Some(&Event::Text("One file.".into())));
        let messages = turn.into_messages();
        assert_eq!(messages.len(), 3); // the call, its result, the answer
        assert_eq!(messages[1].role, Role::User);
    }

    #[test]
    fn todo_tools_become_a_plan_not_tool_cards() {
        use crate::agent::StepState::*;
        let states = |log: &Log| match log.0.last() {
            Some(Event::Plan(steps)) => steps.iter().map(|s| s.state).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        // Claude Code's tasks.
        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        let mut session = None;
        for line in [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"TaskCreate","input":{"subject":"Read main.py","activeForm":"Reading main.py"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"Task #7 created successfully"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"TaskCreate","input":{"subject":"Explain it"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"Task #8 created successfully"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t3","name":"TaskUpdate","input":{"taskId":"7","status":"completed"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t4","name":"TaskUpdate","input":{"taskId":"8","status":"in_progress"}}]}}"#,
        ] {
            turn.claude(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        }
        assert_eq!(states(&log), [Done, Running]);
        assert!(!log
            .0
            .iter()
            .any(|e| matches!(e, Event::ToolStarted(_) | Event::ToolFinished { .. })));

        // Codex's to-do list.
        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        let line = r#"{"type":"item.updated","item":{"id":"p","type":"todo_list","items":[{"text":"a","completed":true},{"text":"b","completed":false},{"text":"c","completed":false}]}}"#;
        turn.codex(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        assert_eq!(states(&log), [Done, Running, Waiting]);
    }

    #[test]
    fn claude_events_stream_and_show_tools() {
        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        let mut session = None;
        for line in [
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Let me "}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"look."}}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Let me look."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"u1","name":"Read","input":{"file_path":"main.py"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"u1","content":"print(1)"}]}}"#,
        ] {
            turn.claude(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        }
        assert_eq!(session.as_deref(), Some("s1"));
        assert_eq!(log.0[0], Event::TextDelta("Let me ".into()));
        assert!(log.0.contains(&Event::Text("Let me look.".into())));
        assert!(log.0.contains(&Event::ToolStarted("Read main.py".into())));
        // The streamed text is kept once, not twice.
        let texts = turn
            .blocks
            .iter()
            .filter(|(_, b)| matches!(b, Block::Text(_)))
            .count();
        assert_eq!(texts, 1);
    }

    #[test]
    fn web_searches_from_both_agents_reach_the_search_card() {
        let finished = |log: &Log| {
            log.0.iter().find_map(|e| match e {
                Event::ToolFinished { output, .. } => Some(crate::tools::read_sources(output)),
                _ => None,
            })
        };
        let mut session = None;
        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        for line in [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"w1","name":"WebSearch","input":{"query":"springs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w1","content":"Web search results for query: \"springs\"\n\nLinks: [{\"title\":\"Getting started\",\"url\":\"https://react-spring.dev\"}]\n\nMore."}]}}"#,
        ] {
            turn.claude(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        }
        assert!(log
            .0
            .contains(&Event::ToolStarted("Search the web for springs".into())));
        assert_eq!(finished(&log).unwrap()[0].link, "https://react-spring.dev");

        let mut turn = Turn::default();
        let mut log = Log(Vec::new());
        let line = r#"{"type":"item.completed","item":{"id":"i1","type":"web_search","query":"springs","results":[{"type":"text_result","title":"Getting started","url":"https://react-spring.dev","snippet":"Install it."}]}}"#;
        turn.codex(&serde_json::from_str(line).unwrap(), &mut log, &mut session);
        assert!(log
            .0
            .contains(&Event::ToolStarted("Search the web for springs".into())));
        assert_eq!(finished(&log).unwrap()[0].snippet, "Install it.");
    }

    #[test]
    fn codex_catalog_keeps_listed_models_in_order() {
        let catalog = r#"{"models":[
            {"slug":"b","display_name":"B","priority":2,"visibility":"list","description":"Second.",
             "default_reasoning_level":"low","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}],
             "service_tiers":[{"id":"priority","name":"Fast","description":"2x speed"}]},
            {"slug":"hidden","display_name":"H","priority":0,"visibility":"hide"},
            {"slug":"a","display_name":"A","priority":1,"visibility":"list","description":"First.",
             "supported_reasoning_levels":["medium"]}
        ]}"#;
        let models = codex_models(catalog);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "a");
        assert_eq!(models[0].efforts, vec!["medium"]);
        assert_eq!(models[0].fast, None);
        assert_eq!(models[1].efforts, vec!["low", "high"]);
        assert_eq!(models[1].default_effort.as_deref(), Some("low"));
        assert_eq!(models[1].fast.as_deref(), Some("Fast: 2x speed."));
        assert_eq!(
            plan_model("subscription:codex:b"),
            Some((Agent::Codex, "b"))
        );
    }

    #[test]
    fn claude_context_table_becomes_parts() {
        let table = "## Context Usage\n\n### Estimated usage by category\n\n\
| Category | Tokens | Percentage |\n|---|---|---|\n\
| System prompt | 3.8k | 0.4% |\n| System tools | 23.1k | 2.3% |\n\
| System tools (deferred) | 22k | 2.2% |\n| Skills | 9.5k | 0.9% |\n\
| Memory files | 1.2k | 0.1% |\n| Messages | 1.5k | 0.2% |\n| Free space | 929k | 92.9% |\n\n\
### Skills\n\n| Skill | Source | Tokens |\n| a | User | ~30 |\n";
        let parts = context_table(table);
        assert_eq!(
            parts,
            vec![
                ("System prompt".to_string(), 3800),
                ("Tools".to_string(), 23100),
                ("Skills".to_string(), 9500),
                ("Memory".to_string(), 1200),
                ("Conversation".to_string(), 1500),
            ]
        );
        let usage = claude_context(50_000, 1_000_000, &parts);
        let labels: Vec<&str> = usage.parts.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(
            labels,
            ["System prompt", "Tools", "Skills", "Conversation", "Memory"]
        );
        assert_eq!(
            usage.part("Conversation"),
            50_000 - 3800 - 23100 - 9500 - 1200
        );
    }

    #[test]
    fn model_ids_read_as_versions() {
        assert_eq!(version_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(version_name("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(version_name("claude-opus-5"), "Opus 5");
        assert_eq!(version_name("claude-opus-4-20250514"), "Opus 4");
    }

    #[test]
    fn claude_tools_get_gerb_names() {
        let (name, input) = gerb_tool(
            "Edit",
            &json!({"file_path": "a.py", "old_string": "x", "new_string": "y"}),
        );
        assert_eq!(name, "edit_file");
        assert_eq!(input["old"], "x");
        assert_eq!(
            gerb_tool("Bash", &json!({"command": "ls"})).0,
            "run_command"
        );
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// Records when the first words of a reply arrive.
    struct Clock {
        start: std::time::Instant,
        first: Option<Duration>,
        limit: Option<crate::limits::PlanLimit>,
    }

    impl Host for Clock {
        fn emit(&mut self, event: Event) {
            match event {
                Event::TextDelta(_) | Event::Text(_) if self.first.is_none() => {
                    self.first = Some(self.start.elapsed());
                }
                Event::Limit(limit) => self.limit = Some(limit),
                _ => {}
            }
        }
        fn approve(&mut self, _ask: &tools::Ask) -> bool {
            false
        }
    }

    /// Real turns on the person's Claude plan, the old way (a new Claude Code
    /// per message) and the kept way. Run by hand:
    /// cargo test --release kept_claude -- --ignored --nocapture
    #[test]
    #[ignore]
    fn kept_claude_answers_sooner() {
        let folder = std::env::temp_dir().join("gerb-timing");
        let _ = std::fs::create_dir_all(&folder);
        for (name, choice) in [
            // A time limit makes a turn start its own Claude Code, as before.
            (
                "new process each message",
                Choice {
                    time_limit: Some(Duration::from_secs(600)),
                    ..Default::default()
                },
            ),
            ("kept running", Choice::default()),
        ] {
            let mut session = None;
            let mut messages = Vec::new();
            let mut times = Vec::new();
            let mut limit = None;
            for i in 0..4 {
                let mut clock = Clock {
                    start: std::time::Instant::now(),
                    first: None,
                    limit: None,
                };
                run_turn(
                    Agent::Claude,
                    "claude-haiku-5-5",
                    &choice,
                    &folder,
                    &format!("Reply with just the number {i}."),
                    &mut session,
                    &mut messages,
                    &mut clock,
                    &AtomicBool::new(false),
                    &mut Fork {
                        chat: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
                times.push(clock.first.unwrap_or_default().as_secs_f64());
                limit = clock.limit.or(limit);
            }
            println!("{name}: first words after {times:.2?} s");
            if let Some(limit) = limit {
                println!("  plan: {}", limit.short());
            }
        }
        close_all();
    }

    /// The same for ChatGPT, then a message sent while it writes an essay.
    /// cargo test --release kept_codex -- --ignored --nocapture
    #[test]
    #[ignore]
    fn kept_codex_answers_sooner_and_steers() {
        let folder = std::env::temp_dir().join("gerb-timing");
        let _ = std::fs::create_dir_all(&folder);
        let low = || Choice {
            effort: Some("low".into()),
            ..Default::default()
        };
        for (name, choice) in [
            (
                "new process each message",
                Choice {
                    time_limit: Some(Duration::from_secs(600)),
                    ..low()
                },
            ),
            ("kept running", low()),
        ] {
            let mut session = None;
            let mut messages = Vec::new();
            let mut times = Vec::new();
            for i in 0..3 {
                let mut clock = Clock {
                    start: std::time::Instant::now(),
                    first: None,
                    limit: None,
                };
                run_turn(
                    Agent::Codex,
                    "gpt-6.2-sol",
                    &choice,
                    &folder,
                    &format!("Reply with just the number {i}."),
                    &mut session,
                    &mut messages,
                    &mut clock,
                    &AtomicBool::new(false),
                    &mut Fork {
                        chat: Some(2),
                        ..Default::default()
                    },
                )
                .unwrap();
                times.push(clock.first.unwrap_or_default().as_secs_f64());
            }
            println!("{name}: first words after {times:.2?} s");
        }
        // Steering: a message three seconds into an essay.
        let mut session = None;
        let mut messages = Vec::new();
        let mut clock = Clock {
            start: std::time::Instant::now(),
            first: None,
            limit: None,
        };
        let steerer = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            steer(3, "Stop the essay now. Reply with only the word BANANA.")
        });
        let began = std::time::Instant::now();
        run_turn(
            Agent::Codex,
            "gpt-6.2-sol",
            &low(),
            &folder,
            "Write a 1200-word essay about the history of lighthouses.",
            &mut session,
            &mut messages,
            &mut clock,
            &AtomicBool::new(false),
            &mut Fork {
                chat: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
        let took = began.elapsed().as_secs_f64();
        let words: String = messages
            .iter()
            .flat_map(|m| &m.blocks)
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let tail: String = words
            .chars()
            .rev()
            .take(80)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        println!(
            "steered: {}, turn took {took:.1}s, {} words, ends {tail:?}",
            steerer.join().unwrap(),
            words.split_whitespace().count()
        );
        close_all();
    }
}

/// A chat's Codex, running as an app server between its messages.
struct AppLive {
    thread: String,
    sig: String,
    child: Child,
    stdin: std::process::ChildStdin,
    rx: std::sync::mpsc::Receiver<Value>,
    next_id: u64,
    used: std::time::Instant,
}

static APPS: std::sync::Mutex<Vec<AppLive>> = std::sync::Mutex::new(Vec::new());

/// Messages typed into a chat while its Codex is answering, to go into the
/// running reply. See `steer`.
static STEERS: std::sync::Mutex<Vec<(u64, String)>> = std::sync::Mutex::new(Vec::new());

/// Chats whose Codex is answering right now, and so can be steered.
static STEERABLE: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// Sends `text` into the reply `chat`'s Codex is writing now. False when
/// nothing there can take it, and the message should wait its turn.
pub fn steer(chat: u64, text: &str) -> bool {
    let running = STEERABLE.lock().is_ok_and(|s| s.contains(&chat));
    if running {
        if let Ok(mut steers) = STEERS.lock() {
            steers.push((chat, text.to_string()));
        }
    }
    running
}

impl AppLive {
    fn send(&mut self, message: &Value) -> Result<(), String> {
        writeln!(self.stdin, "{message}")
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("Codex stopped: {e}"))
    }

    /// Sends a request and returns its id.
    fn request(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    /// Waits for the answer to request `id`, setting aside nothing else:
    /// only used before a turn starts, when nothing else is said.
    fn answer(&mut self, id: u64) -> Result<Value, String> {
        loop {
            let message = self
                .rx
                .recv_timeout(Duration::from_secs(60))
                .map_err(|_| "Codex didn't answer.".to_string())?;
            if message["id"].as_u64() == Some(id) && message.get("method").is_none() {
                if let Some(error) = message.get("error") {
                    return Err(error["message"]
                        .as_str()
                        .unwrap_or("Codex refused.")
                        .to_string());
                }
                return Ok(message["result"].clone());
            }
        }
    }
}

fn close_app(app: &mut AppLive) {
    let _ = app.child.kill();
    let _ = app.child.wait();
}

/// Starts Codex's app server for a chat, and opens or resumes its thread.
fn start_app(
    program: &Path,
    (model, choice, sandbox): (&str, &Choice, &str),
    folder: &Path,
    memory: Option<&MemoryRun>,
    session: Option<&str>,
    sig: String,
) -> Result<AppLive, String> {
    // Gerb's own tools in place of Codex's shell: Codex asks Gerb to run
    // each call (its "dynamic tools"), and Gerb runs it in its own code.
    let own = own_tools() && !choice.read_only;
    let mut child = Command::new(program)
        .current_dir(folder)
        .arg("app-server")
        .args(codex_options(choice, sandbox == "read-only", memory, own))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't start Codex: {e}"))?;
    let stdout = child.stdout.take().ok_or("no output")?;
    let stdin = child.stdin.take().ok_or("no input")?;
    let (tx, rx) = channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str::<Value>(&line) {
                if tx.send(message).is_err() {
                    return;
                }
            }
        }
    });
    let mut app = AppLive {
        thread: String::new(),
        sig,
        child,
        stdin,
        rx,
        next_id: 0,
        used: std::time::Instant::now(),
    };
    let hello = app.request(
        "initialize",
        json!({"clientInfo": {"name": "gerb", "version": env!("CARGO_PKG_VERSION")},
               "capabilities": {"experimentalApi": own}}),
    )?;
    app.answer(hello)?;
    app.send(&json!({"jsonrpc": "2.0", "method": "initialized"}))?;
    let mut settings = json!({
        "model": model,
        "cwd": folder.display().to_string(),
        "sandbox": sandbox,
        "approvalPolicy": "never",
    });
    if own {
        let plain = sandbox == "read-only";
        let web = tools::WEB_SEARCH_ON.load(Ordering::Relaxed);
        let specs: Vec<Value> = tools::specs()
            .into_iter()
            .filter(|s| match s.name {
                "web_search" | "read_page" => web,
                _ => !plain,
            })
            .map(|s| {
                json!({"type": "function", "name": s.name, "description": s.description,
                       "inputSchema": s.schema})
            })
            .collect();
        settings["dynamicTools"] = json!(specs);
    }
    // An ephemeral thread: Codex saves nothing of it, so Gerb's chats
    // don't show in the Codex app. A new one is given the chat so far by
    // Gerb (see `session::plan_turn`).
    let _ = session;

    settings["ephemeral"] = json!(true);
    let id = app.request("thread/start", settings)?;
    let opened = app.answer(id)?;
    app.thread = opened["thread"]["id"]
        .as_str()
        .ok_or("Codex didn't open a thread.")?
        .to_string();
    Ok(app)
}

/// One turn in a chat through its kept Codex app server. What Codex says is
/// put in the same shape as `codex exec --json`, so the same code shows it.
#[allow(clippy::too_many_arguments)]
fn codex_kept_turn(
    program: &Path,
    (model, choice, sandbox): (&str, &Choice, &str),
    folder: &Path,
    text: &str,
    session: &mut Option<String>,
    messages: &mut Vec<Message>,
    host: &mut dyn Host,
    cancel: &AtomicBool,
    chat: u64,
) -> Result<(), String> {
    let sig = codex_signature(model, choice, sandbox, folder);
    let found = APPS.lock().ok().and_then(|mut apps| {
        let at = apps
            .iter()
            .position(|a| Some(&a.thread) == session.as_ref())?;
        let mut app = apps.remove(at);
        if app.sig == sig && matches!(app.child.try_wait(), Ok(None)) {
            Some(app)
        } else {
            close_app(&mut app);
            None
        }
    });
    let mut app = match found {
        Some(app) => app,
        None => {
            // A chat with no folder runs read-only in Gerb's own folder; its
            // memory has no project.
            let workspace = if sandbox == "read-only" {
                Path::new("")
            } else {
                folder
            };
            let memory = memory_run(Some(chat), workspace, choice, text);
            start_app(
                program,
                (model, choice, sandbox),
                folder,
                memory.as_ref(),
                session.as_deref(),
                sig,
            )?
        }
    };
    *session = Some(app.thread.clone());
    messages.push(Message::user_text(text));
    let mut turn = Turn::default();
    let input = |words: &str| json!([{"type": "text", "text": words, "text_elements": []}]);
    let mut params = json!({"threadId": app.thread, "input": input(text), "model": model});
    if let Some(effort) = &choice.effort {
        params["effort"] = json!(effort);
    }
    let start = app.request("turn/start", params)?;
    if let Ok(mut steerable) = STEERABLE.lock() {
        steerable.push(chat);
    }
    let mut turn_id: Option<String> = None;
    // Items whose words came in pieces, so the whole isn't shown again.
    let mut streamed: Vec<String> = Vec::new();
    let mut alive = true;
    let began = std::time::Instant::now();
    // What Codex reports as it goes: tokens, the context window, the plan.
    let mut context: Option<ContextUse> = None;
    let mut limit: Option<crate::limits::PlanLimit> = None;
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            alive = false;
            break Err("Stopped.".to_string());
        }
        if let Some(most) = choice.time_limit.filter(|most| began.elapsed() > *most) {
            alive = false;
            break Err(format!(
                "Ended at this turn's time limit of {} seconds.",
                most.as_secs()
            ));
        }
        // A message sent while Codex works goes into this reply.
        if let Some(turn_id) = &turn_id {
            let waiting: Vec<String> = STEERS
                .lock()
                .map(|mut s| {
                    let mine: Vec<String> = s
                        .iter()
                        .filter(|(c, _)| *c == chat)
                        .map(|(_, t)| t.clone())
                        .collect();
                    s.retain(|(c, _)| *c != chat);
                    mine
                })
                .unwrap_or_default();
            for words in waiting {
                let params = json!({"threadId": app.thread, "expectedTurnId": turn_id, "input": input(&words)});
                if app.request("turn/steer", params).is_ok() {
                    turn.end_text(host);
                    turn.blocks.push((Role::User, Block::Text(words)));
                }
            }
        }
        let message = match app.rx.recv_timeout(Duration::from_millis(200)) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                alive = false;
                break Err(turn
                    .failed
                    .take()
                    .unwrap_or_else(|| "Codex stopped before it finished.".into()));
            }
        };
        let method = message["method"].as_str().unwrap_or("");
        // Codex asking Gerb to run one of Gerb's own tools: Gerb asks you
        // first for a change or a command, runs it, and answers.
        if let (Some(call), "item/tool/call") = (message.get("id"), method) {
            let params = &message["params"];
            let name = params["tool"].as_str().unwrap_or("");
            let input = params["arguments"].clone();
            let id = params["callId"].as_str().unwrap_or("").to_string();
            turn.tool_started(&id, name, input.clone(), host);
            let workspace = if sandbox == "read-only" {
                Path::new("")
            } else {
                folder
            };
            let (text, failed) = gerb_call(&mut turn, (workspace, name, &input), host, cancel);
            turn.tool_finished(&id, text.clone(), failed, host);
            let _ = app.send(&json!({"jsonrpc": "2.0", "id": call, "result": {
                "success": !failed,
                "contentItems": [{"type": "inputText", "text": text}],
            }}));
            continue;
        }
        // Any other request from Codex, such as an approval: none are
        // expected with approvals off, and each gets a polite no.
        if let (Some(id), false) = (message.get("id"), method.is_empty()) {
            let _ =
                app.send(&json!({"jsonrpc": "2.0", "id": id, "result": {"decision": "decline"}}));
            continue;
        }
        if message["id"].as_u64() == Some(start) {
            if let Some(error) = message.get("error") {
                break Err(error["message"]
                    .as_str()
                    .unwrap_or("Codex refused the message.")
                    .to_string());
            }
            turn_id = message["result"]["turn"]["id"].as_str().map(str::to_string);
            continue;
        }
        let params = &message["params"];
        let item = &params["item"];
        let id = item["id"].as_str().unwrap_or("").to_string();
        match method {
            "turn/started" => {
                turn_id = params["turn"]["id"]
                    .as_str()
                    .map(str::to_string)
                    .or(turn_id);
            }
            "item/agentMessage/delta" => {
                let piece = params["delta"].as_str().unwrap_or("");
                let item_id = params["itemId"].as_str().unwrap_or("").to_string();
                if !streamed.contains(&item_id) {
                    // A new message: the one before it ends, even if a
                    // steer cut it short.
                    turn.end_text(host);
                    streamed.push(item_id);
                }
                turn.text_delta(piece, host);
            }
            "turn/plan/updated" => {
                let items: Vec<Value> = params["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|s| json!({"text": s["step"], "completed": s["status"] == "completed"}))
                    .collect();
                let plan_id = format!("plan-{}", params["turnId"].as_str().unwrap_or(""));
                let event = json!({"type": "item.updated", "item": {"id": plan_id, "type": "todo_list", "items": items}});
                turn.codex(&event, host, session);
            }
            "item/started" | "item/completed" => {
                let done = method == "item/completed";
                let kind = item["type"].as_str().unwrap_or("");
                if kind == "agentMessage" && done && streamed.contains(&id) {
                    turn.end_text(host);
                    continue;
                }
                if let Some(event) = exec_event(item, done) {
                    turn.codex(&event, host, session);
                }
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                let n = |part: &str, key: &str| usage[part][key].as_u64().unwrap_or(0);
                turn.spent = Some(crate::agent::Spent {
                    input: n("total", "inputTokens"),
                    cached: n("total", "cachedInputTokens"),
                    output: n("total", "outputTokens"),
                });
                if let Some(window) = usage["modelContextWindow"].as_u64() {
                    let used = n("last", "totalTokens");
                    context = Some(ContextUse {
                        used,
                        limit: window,
                        // Codex doesn't say what the window holds, only how much.
                        parts: vec![("Conversation".into(), used)],
                        saved: None,
                    });
                }
            }
            "account/rateLimits/updated" => {
                limit = crate::limits::from_codex_app(&params["rateLimits"]).or(limit);
            }
            "error" if params["willRetry"] != true => {
                turn.failed = params["error"]["message"].as_str().map(str::to_string);
            }
            "turn/completed" => {
                let failed = params["turn"]["status"] == "failed";
                let problem = params["turn"]["error"]["message"]
                    .as_str()
                    .map(str::to_string);
                break match (failed, problem.or(turn.failed.take())) {
                    (true, problem) => {
                        Err(problem.unwrap_or_else(|| "Codex stopped with an error.".into()))
                    }
                    (false, _) => Ok(()),
                };
            }
            _ => {}
        }
    };
    if let Ok(mut steerable) = STEERABLE.lock() {
        steerable.retain(|c| *c != chat);
    }
    if let Ok(mut steers) = STEERS.lock() {
        steers.retain(|(c, _)| *c != chat);
    }
    if alive {
        app.used = std::time::Instant::now();
        if let Ok(mut apps) = APPS.lock() {
            apps.push(app);
        }
        start_reaper();
    } else {
        close_app(&mut app);
    }
    if let Some(limit) = limit {
        host.emit(Event::Limit(limit));
    }
    let spent = turn.spent_so_far();
    if spent.total() > 0 {
        host.emit(Event::Spent(spent));
    }
    turn.finish(host);
    if let Some(usage) = context {
        host.emit(Event::Context(usage));
    }
    messages.extend(turn.into_messages());
    result
}

/// An app server item as `codex exec --json` would have said it.
fn exec_event(item: &Value, done: bool) -> Option<Value> {
    let kind = if done {
        "item.completed"
    } else {
        "item.started"
    };
    let id = &item["id"];
    let shaped = match item["type"].as_str()? {
        "agentMessage" if done => json!({"id": id, "type": "agent_message", "text": item["text"]}),
        "reasoning" if done => {
            let words: Vec<&str> = item["summary"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if words.is_empty() {
                return None;
            }
            json!({"id": id, "type": "reasoning", "text": words.join("\n")})
        }
        "commandExecution" => json!({
            "id": id,
            "type": "command_execution",
            "command": item["command"],
            "aggregated_output": item["aggregatedOutput"],
            "exit_code": item["exitCode"],
        }),
        "fileChange" if done => {
            let changes: Vec<Value> = item["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| json!({"path": c["path"], "kind": c["kind"]["type"]}))
                .collect();
            json!({"id": id, "type": "file_change", "changes": changes})
        }
        "webSearch" if done => json!({
            "id": id,
            "type": "web_search",
            "query": item["query"],
            "results": item["results"],
        }),
        "mcpToolCall" => json!({
            "id": id,
            "type": "mcp_tool_call",
            "server": item["server"],
            "tool": item["tool"],
            "arguments": item["arguments"],
            "result": item["result"],
            "error": item["error"],
        }),
        _ => return None,
    };
    Some(json!({"type": kind, "item": shaped}))
}
