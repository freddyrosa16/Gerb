//! The tools Gerb gives a model: its "limbs". The model only asks; this code
//! is what touches the disk and the shell, so the safety rules live here.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agent::ToolSpec;

const MAX_OUTPUT_BYTES: usize = 30_000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_SEARCH_RESULTS: usize = 6;

/// The globe button in the message box. While it is on, the model searches
/// the web by itself when a question needs it. Searching sends the query to
/// DuckDuckGo, so the person can switch it off. On unless they did.
pub static WEB_SEARCH_ON: AtomicBool = AtomicBool::new(true);

/// What a search says when DuckDuckGo is limiting searches.
pub const THROTTLED: &str =
    "DuckDuckGo is limiting searches right now. Wait a minute, then try again.";

/// What a blocked search says when signing in to Ollama would fix it.
pub const SIGN_IN: &str = "DuckDuckGo is limiting searches. For reliable search, sign in to \
     Ollama once: open the Ollama app and choose Sign In, or run `ollama signin`. No key needed.";

/// The most web searches one turn may make. More is rarely better, and a
/// burst of searches gets Gerb rate-limited.
pub const SEARCHES_PER_TURN: usize = 3;

/// How a web search is described in the transcript, before the query.
pub const SEARCH_PREFIX: &str = "Search the web for ";
/// How a page the model opens is described; the window shows it as a pill.
pub const FETCH_PREFIX: &str = "Read the page ";

/// One web search result.
#[derive(Debug, PartialEq)]
pub struct Source {
    pub title: String,
    pub link: String,
    pub snippet: String,
}

impl Source {
    /// The site's name, such as "github.com".
    pub fn site(&self) -> &str {
        let rest = self
            .link
            .split_once("://")
            .map_or(&*self.link, |(_, rest)| rest);
        let host = rest.split('/').next().unwrap_or(rest);
        host.strip_prefix("www.").unwrap_or(host)
    }
}

/// Reads the sources back out of the search tool's output, which lists each
/// one as three lines: "1. title", then the link, then the snippet. The
/// model gets that text; the window uses this to draw the source cards.
/// Sources as Gerb's own search writes them, three lines each, for
/// `read_sources`: "1. title", the link, and a snippet on one line.
pub fn sources_text(sources: &[Source]) -> String {
    const MOST: usize = 8;
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut seen = std::collections::HashSet::new();
    sources
        .iter()
        .filter(|s| !s.link.is_empty() && seen.insert(s.link.clone()))
        .take(MOST)
        .enumerate()
        .map(|(n, s)| {
            format!(
                "{}. {}\n{}\n{}\n",
                n + 1,
                flat(&s.title),
                s.link,
                flat(&s.snippet)
            )
        })
        .collect()
}

/// The links in Claude Code's WebSearch result, which reads
/// `Web search results for query: "…"\n\nLinks: [{"title":…,"url":…}, …]`.
pub fn claude_search_links(output: &str) -> Vec<Source> {
    let Some((_, rest)) = output.split_once("Links: ") else {
        return Vec::new();
    };
    let Some(Ok(Value::Array(links))) = serde_json::Deserializer::from_str(rest)
        .into_iter::<Value>()
        .next()
    else {
        return Vec::new();
    };
    links
        .iter()
        .filter_map(|l| {
            Some(Source {
                title: l["title"].as_str()?.to_string(),
                link: l["url"].as_str()?.to_string(),
                snippet: String::new(),
            })
        })
        .collect()
}

pub fn read_sources(output: &str) -> Vec<Source> {
    let lines: Vec<&str> = output.lines().collect();
    lines
        .chunks(3)
        .filter_map(|chunk| match chunk {
            [title, link, rest @ ..] => Some(Source {
                title: title.split_once(". ")?.1.to_string(),
                link: link.trim().to_string(),
                snippet: rest.first().map_or("", |line| line.trim()).to_string(),
            }),
            _ => None,
        })
        .collect()
}

pub fn specs() -> Vec<ToolSpec> {
    let path = json!({"type": "string", "description": "Path relative to the workspace folder"});
    vec![
        ToolSpec {
            name: "read_file",
            description: "Read a text file in the workspace.",
            schema: json!({"type": "object", "properties": {"path": path}, "required": ["path"]}),
        },
        ToolSpec {
            name: "list_dir",
            description: "List the files and folders in a workspace folder. Folders end with '/'.",
            schema: json!({"type": "object", "properties": {"path": path}, "required": ["path"]}),
        },
        ToolSpec {
            name: "write_file",
            description: "Create or overwrite a file in the workspace with the given content.",
            schema: json!({
                "type": "object",
                "properties": {"path": path, "content": {"type": "string"}},
                "required": ["path", "content"]
            }),
        },
        ToolSpec {
            name: "edit_file",
            description:
                "Replace one exact piece of text in a file. `old` must appear exactly once.",
            schema: json!({
                "type": "object",
                "properties": {"path": path, "old": {"type": "string"}, "new": {"type": "string"}},
                "required": ["path", "old", "new"]
            }),
        },
        ToolSpec {
            name: "run_command",
            description: "Run a shell command in the workspace folder and return its output.",
            schema: json!({
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"]
            }),
        },
        ToolSpec {
            name: "read_page",
            description:
                "Open a web page and return its text, when search snippets are not enough.",
            schema: json!({
                "type": "object",
                "properties": {"url": {"type": "string"}},
                "required": ["url"]
            }),
        },
        ToolSpec {
            name: "web_search",
            description: "Search the web and return the top results as titles and links.",
            schema: json!({
                "type": "object",
                "properties": {"query": {"type": "string"}},
                "required": ["query"]
            }),
        },
    ]
}

/// Tools that change the Mac ask the person first. Reading does not.
pub fn needs_approval(name: &str) -> bool {
    // Web search is not here because the globe button is its permission.
    !matches!(name, "read_file" | "list_dir" | "web_search" | "read_page")
}

/// A short line for the transcript and the approval dialog.
pub fn describe(name: &str, input: &Value) -> String {
    // Gerb's own tools, when an agent calls them through Gerb's server.
    let name = name.strip_prefix("mcp__gerb__").unwrap_or(name);
    let arg = |key: &str| input[key].as_str().unwrap_or("?").to_string();
    match name {
        "read_file" => format!("Read {}", arg("path")),
        "list_dir" => match arg("path").as_str() {
            "." | "" => "List the folder".to_string(),
            path => format!("List {path}"),
        },
        "write_file" => format!("Write {}", arg("path")),
        "edit_file" => format!("Edit {}", arg("path")),
        "run_command" => match reader_url(&arg("command")) {
            Some(url) => format!("{FETCH_PREFIX}{url}"),
            None => format!("Run {}", arg("command")),
        },
        "web_search" | "WebSearch" => format!("{SEARCH_PREFIX}{}", arg("query")),
        "WebFetch" | "read_page" => format!("{FETCH_PREFIX}{}", arg("url")),
        // Gerb Memory, from Claude Code or Codex.
        "remember" | "mcp__memory__remember" => format!("Remember: {}", arg("note")),
        "search_memory" | "mcp__memory__search_memory" => {
            format!("Search memory for {}", arg("query"))
        }
        // Claude Code's own search tools, under their own names.
        "Grep" => format!("Search the files for {}", arg("pattern")),
        "Glob" => format!("Find files named {}", arg("pattern")),
        other => format!("Use {other}"),
    }
}

/// What a file tool answers in a chat that has no folder.
pub const NO_FOLDER: &str =
    "This chat has no folder. Open one with the folder button under the message box, or ⌘O.";

/// What the approval card shows before a tool may change anything.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// The tool's name, so "Always allow" can remember it.
    pub tool: String,
    /// The words on the tool's card, to find the card this ask is for
    /// when the agent runs several tools at once.
    pub card: String,
    /// One sentence on what will happen.
    pub reason: String,
    /// Labeled facts, such as the command and the folder it runs in.
    pub details: Vec<(&'static str, String)>,
    /// For a file change: the lines that change, with a little context.
    pub diff: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiffLine {
    Same(String),
    Out(String),
    In(String),
    /// Unchanged lines left out, this many.
    Skip(usize),
}

/// The lines that differ between two texts, as a line diff with up to
/// `CONTEXT` unchanged lines around each change.
pub fn diff(old: &str, new: &str) -> Vec<DiffLine> {
    const CONTEXT: usize = 2;
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    // Lines both texts start and end with are the same; diff the middle.
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut middle = Vec::new();
    if am.len() * bm.len() <= 4_000_000 {
        // Longest common subsequence, then walk it.
        let mut lcs = vec![vec![0u32; bm.len() + 1]; am.len() + 1];
        for i in (0..am.len()).rev() {
            for j in (0..bm.len()).rev() {
                lcs[i][j] = if am[i] == bm[j] {
                    lcs[i + 1][j + 1] + 1
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < am.len() || j < bm.len() {
            if i < am.len() && j < bm.len() && am[i] == bm[j] {
                middle.push(DiffLine::Same(am[i].into()));
                i += 1;
                j += 1;
            } else if i < am.len() && (j == bm.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
                middle.push(DiffLine::Out(am[i].into()));
                i += 1;
            } else {
                middle.push(DiffLine::In(bm[j].into()));
                j += 1;
            }
        }
    } else {
        middle.extend(am.iter().map(|l| DiffLine::Out(l.to_string())));
        middle.extend(bm.iter().map(|l| DiffLine::In(l.to_string())));
    }
    let mut all: Vec<DiffLine> = a[..head]
        .iter()
        .map(|l| DiffLine::Same(l.to_string()))
        .collect();
    all.extend(middle);
    all.extend(
        a[a.len() - tail..]
            .iter()
            .map(|l| DiffLine::Same(l.to_string())),
    );
    // Keep changes and the lines near them; fold the rest.
    let near: Vec<bool> = (0..all.len())
        .map(|i| {
            let lo = i.saturating_sub(CONTEXT);
            let hi = (i + CONTEXT + 1).min(all.len());
            all[lo..hi].iter().any(|l| !matches!(l, DiffLine::Same(_)))
        })
        .collect();
    let mut out = Vec::new();
    let mut skipped = 0;
    for (line, keep) in all.into_iter().zip(near) {
        if keep {
            if skipped > 0 {
                out.push(DiffLine::Skip(skipped));
                skipped = 0;
            }
            out.push(line);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push(DiffLine::Skip(skipped));
    }
    out
}

/// "+3 −1": lines in and out.
fn counts(diff: &[DiffLine]) -> String {
    let ins = diff.iter().filter(|l| matches!(l, DiffLine::In(_))).count();
    let outs = diff
        .iter()
        .filter(|l| matches!(l, DiffLine::Out(_)))
        .count();
    format!("+{ins} \u{2212}{outs}")
}

/// Builds the approval card's words for a tool call.
pub fn ask(workspace: &Path, name: &str, input: &Value) -> Ask {
    let arg = |key: &str| input[key].as_str().unwrap_or("").to_string();
    let folder = workspace.display().to_string();
    let folder = match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && folder.starts_with(&home) => {
            format!("~{}", &folder[home.len()..])
        }
        _ => folder,
    };
    let mut change = Vec::new();
    let (reason, details) = match name {
        "run_command" => (
            "Gerb wants to run a command. It can change anything this folder can reach.",
            vec![("Command", arg("command")), ("Folder", folder)],
        ),
        "write_file" => {
            let path = arg("path");
            let old = resolve(workspace, &path).ok().filter(|p| p.exists());
            let exists = old.is_some();
            let old = old
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            change = diff(&old, &arg("content"));
            (
                if exists {
                    "Gerb wants to replace everything in this file."
                } else {
                    "Gerb wants to create a new file."
                },
                vec![
                    ("File", path),
                    ("Lines", counts(&change)),
                    ("Folder", folder),
                ],
            )
        }
        "edit_file" => {
            change = diff(&arg("old"), &arg("new"));
            (
                "Gerb wants to change part of a file.",
                vec![
                    ("File", arg("path")),
                    ("Lines", counts(&change)),
                    ("Folder", folder),
                ],
            )
        }
        _ => (
            "Gerb wants to use a tool.",
            vec![("Tool", name.to_string())],
        ),
    };
    Ask {
        tool: name.to_string(),
        card: describe(name, input),
        reason: reason.to_string(),
        details,
        diff: change,
    }
}

#[cfg(test)]
pub fn execute(workspace: &Path, name: &str, input: &Value) -> Result<String, String> {
    execute_until(workspace, name, input, &AtomicBool::new(false))
}

/// Runs a tool. A command that is still running stops as soon as `cancel`
/// is set, which is what the Stop button does.
pub fn execute_until(
    workspace: &Path,
    name: &str,
    input: &Value,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let text = |key: &str| {
        input[key]
            .as_str()
            .ok_or_else(|| format!("missing string field `{key}`"))
    };
    match name {
        "read_file"
            if input["path"]
                .as_str()
                .is_some_and(|p| resolve(workspace, p).is_ok_and(|p| p.is_dir())) =>
        {
            execute_until(workspace, "list_dir", input, cancel)
        }
        "list_dir" if input["path"].as_str().is_none() => {
            execute_until(workspace, "list_dir", &json!({"path": "."}), cancel)
        }
        "read_file" => {
            let path = resolve(workspace, text("path")?)?;
            let content =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(truncate(&content))
        }
        "list_dir" => {
            let path = resolve(workspace, text("path")?)?;
            let entries =
                std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut names: Vec<String> = entries
                .flatten()
                .map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if entry.path().is_dir() {
                        format!("{name}/")
                    } else {
                        name
                    }
                })
                .collect();
            names.sort();
            Ok(if names.is_empty() {
                "(empty folder)".into()
            } else {
                names.join("\n")
            })
        }
        "write_file" => {
            let path = resolve(workspace, text("path")?)?;
            let content = text("content")?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(format!("Wrote {} bytes.", content.len()))
        }
        "edit_file" => {
            let path = resolve(workspace, text("path")?)?;
            let (old, new) = (text("old")?, text("new")?);
            let content =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            match content.matches(old).count() {
                0 => Err("`old` text was not found in the file.".into()),
                1 => {
                    std::fs::write(&path, content.replacen(old, new, 1))
                        .map_err(|e| e.to_string())?;
                    Ok("Edited.".into())
                }
                n => Err(format!("`old` text appears {n} times; it must be unique.")),
            }
        }
        "run_command" => run_command(workspace, text("command")?, cancel),
        "web_search" => web_search(text("query")?),
        "read_page" => read_page(text("url")?),
        other => Err(format!("unknown tool `{other}`")),
    }
}

/// Keeps file tools inside the workspace folder. This is a text check on the
/// path, so a symlink inside the workspace can still point outside it.
fn resolve(workspace: &Path, path: &str) -> Result<PathBuf, String> {
    let joined = workspace.join(path); // an absolute `path` replaces the workspace
    let escapes = joined.components().any(|part| part == Component::ParentDir);
    if escapes || !joined.starts_with(workspace) {
        return Err(format!("`{path}` is outside the workspace folder."));
    }
    Ok(joined)
}

/// Commands that are never worth asking about. This is a seatbelt, not a
/// sandbox: the approval dialog is the real gate, and text matching is easy
/// to get around.
fn is_blocked(command: &str) -> bool {
    let squashed: String = command.split_whitespace().collect::<Vec<_>>().join(" ");
    [
        "rm -rf /", "rm -rf ~", "rm -fr /", "rm -fr ~", "sudo ", "mkfs", "dd if=",
    ]
    .iter()
    .any(|bad| squashed.contains(bad))
}

/// Ends a command and everything it started, such as `sleep` inside `sh -c`.
fn stop_all(child: &mut std::process::Child) {
    let group = format!("-{}", child.id());
    let _ = Command::new("/bin/kill")
        .args(["-9", "--", &group])
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

fn run_command(workspace: &Path, command: &str, cancel: &AtomicBool) -> Result<String, String> {
    if is_blocked(command) {
        return Err("Gerb never runs this kind of command.".into());
    }
    let mut child = Command::new("/bin/sh")
        .args(["-c", command])
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so stopping it also stops anything it started.
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;

    // Read both pipes on their own threads so a chatty command cannot fill a
    // pipe and block while we wait for it to exit.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });

    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if cancel.load(Ordering::Relaxed) => {
                stop_all(&mut child);
                return Err("Stopped by the user.".into());
            }
            None if Instant::now() >= deadline => {
                stop_all(&mut child);
                return Err(format!(
                    "Timed out after {} seconds.",
                    COMMAND_TIMEOUT.as_secs()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };

    let mut output = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    output.push_str(&String::from_utf8_lossy(&err.join().unwrap_or_default()));
    let output = truncate(output.trim_end());
    if status.success() {
        Ok(if output.is_empty() {
            "(no output)".into()
        } else {
            output
        })
    } else {
        Err(
            format!("{output}\n(exit code {})", status.code().unwrap_or(-1))
                .trim_start()
                .to_string(),
        )
    }
}

/// Searches the web with Ollama's web search, which is made for programs
/// like this one, and falls back to DuckDuckGo's plain HTML page, which
/// works for a few searches but asks robots to wait when there are many.
fn web_search(query: &str) -> Result<String, String> {
    if !WEB_SEARCH_ON.load(Ordering::Relaxed) {
        return Err("Web search is off. Click the globe in the message box to turn it on.".into());
    }
    // First choice: the Ollama app on this Mac, which searches for anyone
    // signed in to ollama.com. No key. Then a key, if one is set. Last,
    // DuckDuckGo's page, which only manages a few searches in a row.
    let results = match local_ollama_search(query) {
        Ok(results) => results,
        Err(signed_out) => match search_key() {
            Some(key) => ollama_search(&key, query)?,
            None => duckduckgo_search(query).map_err(|problem| {
                if signed_out && problem == THROTTLED {
                    SIGN_IN.to_string()
                } else {
                    problem
                }
            })?,
        },
    };
    if results.is_empty() {
        return Err("No results came back.".into());
    }
    Ok(listing(&results))
}

/// The page in a call of Gerb's own reader, `…/Gerb --read-page 'URL'`,
/// when the command is exactly that and nothing else.
pub fn reader_url(command: &str) -> Option<&str> {
    let me = std::env::current_exe().ok()?;
    let rest = command.trim().strip_prefix(me.to_str()?)?;
    // Models like to cut a long page with `| head -c 14000`; that only
    // shortens what is read, so it is allowed, and nothing else after.
    let rest = match rest.rsplit_once(" | head ") {
        Some((before, flags))
            if flags
                .split_whitespace()
                .all(|w| matches!(w, "-c" | "-n") || w.chars().all(|c| c.is_ascii_digit())) =>
        {
            before
        }
        _ => rest,
    };
    let url = rest.strip_prefix(" --read-page ")?.trim();
    let url = url
        .strip_prefix('\'')
        .and_then(|u| u.strip_suffix('\''))
        .or_else(|| url.strip_prefix('"').and_then(|u| u.strip_suffix('"')))
        .unwrap_or(url);
    let plain = !url.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | ';' | '|' | '&' | '`' | '$' | '<' | '>' | '(' | ')' | '\\'
            )
    });
    (plain && url.starts_with("https://")).then_some(url)
}

/// The page a plain download command opens, such as `curl -s URL` or
/// `cd folder && curl -sL "URL" | head -100`, when that is all it does.
pub fn fetched_url(command: &str) -> Option<String> {
    let mut url = None;
    for step in command.split("&&") {
        let step = step.split('|').next().unwrap_or("").trim();
        let words: Vec<&str> = step.split_whitespace().collect();
        match words.first().copied() {
            Some("cd") => continue,
            Some("curl" | "wget") => {}
            _ => return None,
        }
        // Any option that writes or sends data makes it more than a read.
        if words.iter().any(|w| {
            matches!(
                *w,
                "-o" | "-O" | "-d" | "-X" | "-T" | "-F" | "--data" | "--output" | "--upload-file"
            )
        }) {
            return None;
        }
        let found = words
            .iter()
            .map(|w| w.trim_matches(['\'', '"']))
            .find(|w| w.starts_with("https://") || w.starts_with("http://"));
        url = Some(found?.to_string());
    }
    url
}

/// `Gerb --read-page URL`: Gerb's reader on its own, for Claude Code.
pub fn read_page_command(url: &str) -> ! {
    WEB_SEARCH_ON.store(true, Ordering::Relaxed);
    match read_page(url) {
        Ok(page) => {
            println!("{page}");
            std::process::exit(0);
        }
        Err(problem) => {
            eprintln!("{problem}");
            std::process::exit(1);
        }
    }
}

/// `Gerb --reader`: Gerb's page reader as a tool server (MCP, one JSON
/// message a line on stdin and stdout). Codex runs its commands without
/// the internet, but it starts tool servers outside that sandbox, so this
/// is how ChatGPT opens pages the way Gerb does.
pub fn serve_reader() -> ! {
    use std::io::{BufRead, Write};
    WEB_SEARCH_ON.store(true, Ordering::Relaxed);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Notifications have no id and get no answer.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let answer = reader_answer(&message);
        let reply = json!({"jsonrpc": "2.0", "id": id, "result": answer});
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
    std::process::exit(0);
}

/// `Gerb --tools <folder> <web>`: Gerb's own tools as a tool server, so
/// Claude Code works through Gerb's code instead of its built-in tools:
/// the same reading, editing, commands and web tools local models have.
/// `web` is 1 when the web tools are on. With `socket`, a change or a
/// command first asks Gerb there, as Claude Code's approval hook does;
/// without it (Claude Code), the hook asks before the call reaches here.
pub fn serve_tools(folder: &Path, web: bool, socket: Option<&Path>) -> ! {
    use std::io::{BufRead, Write};
    WEB_SEARCH_ON.store(web, Ordering::Relaxed);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let answer = match message["method"].as_str().unwrap_or("") {
            "initialize" => json!({
                "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "gerb", "version": env!("CARGO_PKG_VERSION")},
            }),
            "tools/list" => {
                let tools: Vec<Value> = specs()
                    .into_iter()
                    .filter(|s| match s.name {
                        "web_search" | "read_page" => web,
                        _ => !folder.as_os_str().is_empty(),
                    })
                    .map(|s| {
                        json!({"name": s.name, "description": s.description,
                               "inputSchema": s.schema,
                               "annotations": {"readOnlyHint": !needs_approval(s.name)}})
                    })
                    .collect();
                json!({ "tools": tools })
            }
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap_or("");
                let args = &message["params"]["arguments"];
                let refused = socket
                    .filter(|_| needs_approval(name))
                    .and_then(|socket| ask_gerb(socket, name, args).err());
                let (text, failed) = match refused {
                    Some(why) => (why, true),
                    None => match execute_until(folder, name, args, &AtomicBool::new(false)) {
                        Ok(output) => (output, false),
                        Err(problem) => (problem, true),
                    },
                };
                json!({"content": [{"type": "text", "text": text}], "isError": failed})
            }
            _ => json!({}),
        };
        let _ = writeln!(
            out,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "result": answer})
        );
        let _ = out.flush();
    }
    std::process::exit(0);
}

/// Asks Gerb whether a tool call may run, the way the approval hook does.
fn ask_gerb(socket: &Path, name: &str, args: &Value) -> Result<(), String> {
    use std::io::{BufRead, Write};
    let question = json!({"tool_name": format!("mcp__gerb__{name}"), "tool_input": args});
    let answer = std::os::unix::net::UnixStream::connect(socket)
        .and_then(|mut stream| {
            writeln!(stream, "{question}")?;
            let mut answer = String::new();
            std::io::BufReader::new(stream).read_line(&mut answer)?;
            Ok(answer.trim().to_string())
        })
        .map_err(|e| format!("Gerb couldn't ask you: {e}"))?;
    if answer == "allow" {
        Ok(())
    } else {
        Err(answer
            .strip_prefix("deny:")
            .unwrap_or("Denied in Gerb.")
            .to_string())
    }
}

/// The reader server's answer to one request.
fn reader_answer(message: &Value) -> Value {
    match message["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "gerb", "version": env!("CARGO_PKG_VERSION")},
        }),
        "tools/list" => json!({"tools": [{
            "name": "read_page",
            "description": "Open a web page and get its text, with a list of its pictures and \
                their direct links. Use it for any page you need to read, such as a product \
                page; it reaches pages your own tools can't.",
            "inputSchema": {
                "type": "object",
                "properties": {"url": {"type": "string", "description": "The page's https address"}},
                "required": ["url"],
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": true},
        }]}),
        "tools/call" => {
            let url = message["params"]["arguments"]["url"].as_str().unwrap_or("");
            let (text, failed) = match read_page(url) {
                Ok(page) => (page, false),
                Err(problem) => (problem, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        _ => json!({}),
    }
}

/// The most of a page given to the model, in characters.
const MAX_PAGE: usize = 12_000;

/// Opens a page for the model: through the Ollama app's reader when the
/// person is signed in to ollama.com, otherwise directly, under Gerb's own
/// name. A site that refuses is reported as such, never worked around.
fn read_page(url: &str) -> Result<String, String> {
    if !WEB_SEARCH_ON.load(Ordering::Relaxed) {
        return Err("Web search is off. Click the globe in the message box to turn it on.".into());
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Give a full address starting with https://.".into());
    }
    let output = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--location",
            "--max-time",
            "20",
            "--max-filesize",
            "5000000",
        ])
        .args(["--user-agent", AGENT])
        .args(["--write-out", "\n%{http_code} %{content_type}"])
        .arg(url)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (html, status) = text.rsplit_once('\n').unwrap_or((&text, ""));
    let (code, kind) = status.split_once(' ').unwrap_or((status, ""));
    let code: u16 = code.trim().parse().unwrap_or(0);
    if code == 0 || code >= 400 {
        if let Some(page) = ollama_read(url) {
            return Ok(page);
        }
    }
    if code == 0 {
        return Err("The page didn't load (timed out or unreachable).".into());
    }
    if code == 404 || code == 410 {
        return Err(format!(
            "The server returned HTTP {code}: there is no page at this address. \
             Find the right address with a search."
        ));
    }
    if code >= 400 {
        return Err(format!(
            "The server returned HTTP {code}. The site may block automated reading; \
             say so and link the page so the person can open it."
        ));
    }
    if !(kind.contains("html") || kind.starts_with("text/")) {
        return Err(format!("The page is not text ({kind})."));
    }
    let title = html
        .split_once("<title")
        .and_then(|(_, rest)| rest.split_once('>'))
        .and_then(|(_, rest)| rest.split_once("</title>"))
        .map(|(title, _)| plain_text(title))
        .unwrap_or_default();
    let mut page = page_text(title.trim(), url, &readable(html));
    let links = links(html, url);
    if !links.is_empty() {
        page.push_str("\n\nLinks on the page (name: link):");
        for (name, link) in links {
            page.push_str(&format!("\n- {name}: {link}"));
        }
    }
    let pictures = pictures(html);
    if !pictures.is_empty() {
        page.push_str("\n\nPictures on the page (name: link):");
        for (name, link) in pictures {
            page.push_str(&format!("\n- {name}: {link}"));
        }
    }
    Ok(page)
}

/// One attribute of an HTML tag, such as the `src` of `<img src="...">`.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.find(&format!(" {name}="))? + name.len() + 2;
    let quote = tag[at..].chars().next()?;
    let value = if quote == '"' || quote == '\'' {
        tag[at + 1..].split(quote).next()?
    } else {
        tag[at..].split([' ', '>']).next()?
    };
    Some(plain_text(value).trim().to_string())
}

/// The page's links that read as names (three words or more), such as
/// products on a shop's search page, with whole addresses and no tracking.
fn links(html: &str, url: &str) -> Vec<(String, String)> {
    let origin: String = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
    let mut found: Vec<(String, String)> = Vec::new();
    for part in html.split("<a ").skip(1) {
        let Some((tag, rest)) = part.split_once('>') else {
            continue;
        };
        let Some(href) = attribute(&format!(" {tag}"), "href") else {
            continue;
        };
        let inner = rest.split("</a>").next().unwrap_or("");
        let name = readable(inner)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let name: String = name.chars().take(120).collect();
        if name.split_whitespace().count() < 3 {
            continue;
        }
        let whole = if href.starts_with("https://") {
            href
        } else if href.starts_with('/') && !href.starts_with("//") {
            format!("{origin}{href}")
        } else {
            continue;
        };
        let mut link = whole.split(['?', '#']).next().unwrap_or("").to_string();
        // Shops add where the click came from as /ref=... at the end.
        if let Some(at) = link.find("/ref=") {
            link.truncate(at);
        }
        if !found.iter().any(|(n, l)| *l == link || *n == name) {
            found.push((name, link));
        }
        if found.len() == 40 {
            break;
        }
    }
    found
}

/// The page's main pictures: its preview image, then pictures with a real
/// description, as (name, link). Icons, sprites and drawings are left out.
fn pictures(html: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut add = |name: String, link: String| {
        let lower = link.to_ascii_lowercase();
        let picture = link.starts_with("https://")
            && !lower.contains(".svg")
            && !lower.contains(".gif")
            && !lower.contains("sprite")
            && !lower.contains("logo")
            && !lower.contains("icon");
        if picture && !found.iter().any(|(_, l)| *l == link) && found.len() < 8 {
            found.push((name, link));
        }
    };
    for tag in html
        .split("<meta")
        .skip(1)
        .map(|t| t.split('>').next().unwrap_or(""))
    {
        if attribute(tag, "property").as_deref() == Some("og:image") {
            if let Some(link) = attribute(tag, "content") {
                add("Preview".into(), link);
            }
        }
    }
    for tag in html
        .split("<img")
        .skip(1)
        .map(|t| t.split('>').next().unwrap_or(""))
    {
        let name = attribute(tag, "alt").unwrap_or_default();
        if name.split_whitespace().count() < 3 {
            continue;
        }
        if let Some(link) = attribute(tag, "src") {
            add(name, link);
        }
    }
    found
}

/// The Ollama app's page reader, for people signed in to ollama.com.
fn ollama_read(url: &str) -> Option<String> {
    let body = serde_json::json!({ "url": url }).to_string();
    if let Ok(output) = Command::new("/usr/bin/curl")
        .args(["--silent", "--max-time", "25", "--request", "POST"])
        .args(["--header", "Content-Type: application/json"])
        .args(["--data", &body, "--write-out", "\n%{http_code}"])
        .arg("http://127.0.0.1:11434/api/experimental/web_fetch")
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some((json, "200")) = text.rsplit_once('\n') {
            if let Ok(page) = serde_json::from_str::<Value>(json) {
                let words = page["content"].as_str().unwrap_or("").trim();
                if !words.is_empty() {
                    let title = page["title"].as_str().unwrap_or("").trim();
                    return Some(page_text(title, url, words));
                }
            }
        }
    }
    None
}

/// A page's words without its scripts, styles and tags, one line per block.
fn readable(html: &str) -> String {
    let mut rest = html;
    let mut kept = String::new();
    // Drop whole elements whose insides are never words to read.
    'outer: loop {
        let lower = rest.to_ascii_lowercase();
        let mut next: Option<(usize, &str)> = None;
        for tag in ["<script", "<style", "<noscript", "<svg", "<head>"] {
            if let Some(at) = lower.find(tag) {
                if next.is_none_or(|(best, _)| at < best) {
                    next = Some((at, tag));
                }
            }
        }
        let Some((at, tag)) = next else {
            kept.push_str(rest);
            break 'outer;
        };
        kept.push_str(&rest[..at]);
        let close = format!("</{}>", tag.trim_matches(['<', '>']));
        match lower[at..].find(&close) {
            Some(end) => rest = &rest[at + end + close.len()..],
            None => break 'outer,
        }
    }
    // Block tags become line breaks, so paragraphs and table rows stay apart.
    let mut spaced = String::with_capacity(kept.len());
    let lower = kept.to_ascii_lowercase();
    let mut i = 0;
    while i < kept.len() {
        let here = &lower[i..];
        if [
            "<p", "<br", "<li", "<tr", "<h1", "<h2", "<h3", "<h4", "<div", "</td", "</th",
        ]
        .iter()
        .any(|tag| here.starts_with(tag))
        {
            spaced.push(if here.starts_with("</t") { ' ' } else { '\n' });
        }
        let c = kept[i..].chars().next().unwrap();
        spaced.push(c);
        i += c.len_utf8();
    }
    plain_text(&spaced)
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A read page as the tool's output, cut to a size the model can take.
fn page_text(title: &str, url: &str, words: &str) -> String {
    let mut out = format!("{title}\n{url}\n\n");
    out.extend(words.chars().take(MAX_PAGE));
    if words.chars().count() > MAX_PAGE {
        out.push_str("\n… (the rest of the page was left out)");
    }
    out
}

/// Results as the tool's output: three lines each (title, link, snippet),
/// which the model reads and the window turns back into source cards.
fn listing(results: &[Source]) -> String {
    results
        .iter()
        .take(MAX_SEARCH_RESULTS)
        .enumerate()
        .map(|(i, source)| {
            format!(
                "{}. {}\n   {}\n   {}",
                i + 1,
                source.title,
                source.link,
                source.snippet
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An Ollama API key from `OLLAMA_API_KEY`, for people who prefer a key
/// to signing in. Gerb never asks for one.
fn search_key() -> Option<String> {
    std::env::var("OLLAMA_API_KEY")
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// Ollama's web search through the Ollama app on this Mac. The app adds the
/// person's ollama.com sign-in, so Gerb needs no key. The error is true when
/// the app answered but nobody is signed in, false when it isn't running or
/// can't search.
fn local_ollama_search(query: &str) -> Result<Vec<Source>, bool> {
    let body = serde_json::json!({"query": query, "max_results": MAX_SEARCH_RESULTS}).to_string();
    let output = Command::new("/usr/bin/curl")
        .args(["--silent", "--max-time", "20", "--request", "POST"])
        .args(["--header", "Content-Type: application/json"])
        .args(["--data", &body, "--write-out", "\n%{http_code}"])
        .arg("http://127.0.0.1:11434/api/experimental/web_search")
        .output()
        .map_err(|_| false)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (json, status) = text.rsplit_once('\n').unwrap_or((&text, ""));
    match status.trim() {
        "200" => Ok(read_ollama_results(json)),
        "401" => Err(true),
        _ => Err(false),
    }
}

/// Ollama's web search API (docs.ollama.com/capabilities/web-search). The
/// key goes to curl through its standard input as a config line, so it
/// never shows up in the list of running programs.
fn ollama_search(key: &str, query: &str) -> Result<Vec<Source>, String> {
    use std::io::Write;
    let body = serde_json::json!({"query": query, "max_results": MAX_SEARCH_RESULTS}).to_string();
    let mut child = Command::new("/usr/bin/curl")
        .args(["--silent", "--max-time", "20", "--config", "-"])
        .args(["--header", "Content-Type: application/json"])
        .args(["--data", &body, "--write-out", "\n%{http_code}"])
        .arg("https://ollama.com/api/web_search")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(format!("header = \"Authorization: Bearer {key}\"\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Could not reach Ollama's web search.".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (json, status) = text.rsplit_once('\n').unwrap_or((&text, ""));
    match status.trim() {
        "200" => Ok(read_ollama_results(json)),
        "401" | "403" => Err("Ollama didn't accept the key in OLLAMA_API_KEY.".into()),
        "429" => Err("Ollama's free web searches are used up for now. Try again later.".into()),
        code => Err(format!(
            "Ollama's web search answered with an error ({code})."
        )),
    }
}

fn read_ollama_results(json: &str) -> Vec<Source> {
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    value["results"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|r| {
                    // The page text can be long and spread over many lines;
                    // the snippet is one line, cut to a readable length.
                    let words: Vec<&str> = r["content"]
                        .as_str()
                        .unwrap_or("")
                        .split_whitespace()
                        .collect();
                    let mut snippet = String::new();
                    for word in words {
                        if snippet.len() + word.len() > 600 {
                            snippet.push('…');
                            break;
                        }
                        if !snippet.is_empty() {
                            snippet.push(' ');
                        }
                        snippet.push_str(word);
                    }
                    Some(Source {
                        title: r["title"]
                            .as_str()?
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                        link: r["url"].as_str()?.to_string(),
                        snippet,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// How Gerb names itself to websites.
pub const AGENT: &str = concat!("Gerb/", env!("CARGO_PKG_VERSION"), " (macOS)");

/// DuckDuckGo's lite page, the fallback without a key. Gerb gives its own
/// name rather than passing itself off as a browser.
fn duckduckgo_search(query: &str) -> Result<Vec<Source>, String> {
    let output = Command::new("/usr/bin/curl")
        .args(["--silent", "--max-time", "15"])
        .args(["--user-agent", AGENT])
        .args(["--data-urlencode", &format!("q={query}")])
        .arg("https://lite.duckduckgo.com/lite/")
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Could not reach the search engine.".into());
    }
    let page = String::from_utf8_lossy(&output.stdout);
    // After a burst of searches DuckDuckGo answers with a check for robots
    // instead of results. Gerb never tries to get past it.
    if page.contains("anomaly-modal") || page.contains("challenge-form") {
        return Err(THROTTLED.into());
    }
    Ok(parse_results(&page))
}

/// Pulls the results out of the page. Each one is a title link that looks
/// like `<a href="LINK" class='result-link'>TITLE</a>`, followed by a
/// `result-snippet` cell holding a sentence or two from the page.
fn parse_results(html: &str) -> Vec<Source> {
    let pieces: Vec<&str> = html.split("class='result-link'").collect();
    pieces
        .windows(2)
        .filter_map(|pair| {
            let (before, piece) = (pair[0], pair[1]);
            // The link sits just before the class, in the same tag.
            let tag = before.rsplit_once("<a ")?.1;
            let link = tag.split_once("href=\"")?.1.split_once('"')?.0;
            let title = piece.split_once('>')?.1.split_once("</a>")?.0;
            let snippet = piece
                .split_once("result-snippet")
                .and_then(|(_, rest)| Some(rest.split_once('>')?.1.split_once("</td>")?.0))
                .unwrap_or("");
            Some(Source {
                title: plain_text(title),
                link: clean_link(&plain_text(link)),
                snippet: plain_text(snippet)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            })
        })
        .collect()
}

/// Some links arrive wrapped in a redirect, with the real address inside as
/// `uddg=https%3A%2F%2F...`. This unwraps it and decodes the `%XX` codes.
fn clean_link(link: &str) -> String {
    let Some((_, wrapped)) = link.split_once("uddg=") else {
        return link.to_string();
    };
    let wrapped = wrapped.split('&').next().unwrap_or(wrapped).as_bytes();
    let mut bytes = Vec::new();
    let mut i = 0;
    while i < wrapped.len() {
        let code = wrapped
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (wrapped[i], code) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                i += 3;
            }
            (other, _) => {
                bytes.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Drops tags such as `<b>` and turns the common HTML codes back into characters.
fn plain_text(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Caps tool output so one huge file cannot flood the conversation.
fn truncate(text: &str) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text.to_string();
    }
    let cut = text.floor_char_boundary(MAX_OUTPUT_BYTES);
    format!(
        "{}\n… (truncated, {} bytes in total)",
        &text[..cut],
        text.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gerb-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stop_ends_a_running_command_at_once() {
        let dir = temp_dir("stop");
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let input = json!({"command": "sleep 5"});
        let result = execute_until(&dir, "run_command", &input, &cancel);
        assert_eq!(result, Err("Stopped by the user.".into()));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn search_results_are_read_from_the_page() {
        let html = r#"<tr><td><a rel="nofollow" href="https://www.a.example/?x=1&amp;y=2" class='result-link'>Tom &amp; <b>Jerry</b></a></td></tr>
            <tr><td class='result-snippet'>
              A <b>cat</b> and a mouse.
            </td></tr>
            <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fb.example%2Fa%2Db&amp;rut=abc" class='result-link'>Second</a>"#;
        let sources = parse_results(html);
        assert_eq!(sources[0].title, "Tom & Jerry");
        assert_eq!(sources[0].link, "https://www.a.example/?x=1&y=2");
        assert_eq!(sources[0].snippet, "A cat and a mouse.");
        assert_eq!(sources[0].site(), "a.example");
        assert_eq!(sources[1].link, "https://b.example/a-b");
        assert_eq!(sources[1].snippet, "");
    }

    #[test]
    fn a_download_command_is_a_page_read() {
        assert_eq!(
            fetched_url("cd /tmp/demo && curl -s https://www.amazon.com/dp/B0 2>&1 | head -100")
                .as_deref(),
            Some("https://www.amazon.com/dp/B0")
        );
        assert_eq!(
            fetched_url("wget -qO- 'https://a.b/c'").as_deref(),
            Some("https://a.b/c")
        );
        assert_eq!(fetched_url("curl -o x https://a.b"), None);
        assert_eq!(fetched_url("curl https://a.b && rm -rf x"), None);
        assert_eq!(fetched_url("ls"), None);
    }

    #[test]
    fn a_page_lists_its_named_links() {
        let html = r#"<a href="/cart">Cart</a>
            <a class="x" href="/ZMX-YOGO-75-Pro/dp/B0F1/ref=sr_1_1?k=a"><h2><span>YOGO 75 Pro Keyboard, Silver</span></h2></a>
            <a href="javascript:go()">Do the thing now</a>"#;
        assert_eq!(
            links(html, "https://www.amazon.com/s?k=yogo"),
            vec![(
                "YOGO 75 Pro Keyboard, Silver".to_string(),
                "https://www.amazon.com/ZMX-YOGO-75-Pro/dp/B0F1".to_string()
            )]
        );
    }

    #[test]
    fn the_reader_server_offers_one_tool() {
        let list = reader_answer(&json!({"method": "tools/list"}));
        assert_eq!(list["tools"][0]["name"], "read_page");
        let hello = reader_answer(
            &json!({"method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
        );
        assert_eq!(hello["protocolVersion"], "2025-03-26");
    }

    #[test]
    fn only_a_plain_call_of_the_reader_counts() {
        let me = std::env::current_exe().unwrap();
        let me = me.to_str().unwrap();
        let call = |rest: &str| format!("{me} {rest}");
        assert_eq!(
            reader_url(&call("--read-page 'https://www.amazon.com/dp/B0DZ65131S'")),
            Some("https://www.amazon.com/dp/B0DZ65131S")
        );
        assert_eq!(
            reader_url(&call("--read-page https://a.b/c")),
            Some("https://a.b/c")
        );
        assert_eq!(
            reader_url(&call("--read-page 'https://a.b/c' | head -c 14000")),
            Some("https://a.b/c")
        );
        assert_eq!(
            reader_url(&call("--read-page https://a.b | head -c 1 ; rm x")),
            None
        );
        assert_eq!(
            reader_url(&call("--read-page 'https://a.b'; rm -rf ~")),
            None
        );
        assert_eq!(
            reader_url(&call("--read-page 'https://a.b/$(whoami)'")),
            None
        );
        assert_eq!(reader_url(&call("--read-page file:///etc/passwd")), None);
        assert_eq!(reader_url("/tmp/Gerb --read-page https://a.b"), None);
    }

    #[test]
    fn a_page_lists_its_pictures() {
        let html = r#"<meta property="og:image" content="https://a.b/big.jpg">
            <img src="https://a.b/logo.png" alt="The shop logo here">
            <img alt="ATK Mojo Pro Silver mouse" class="s" src="https://m.media-amazon.com/images/I/61.jpg">
            <img src="https://a.b/x.jpg" alt="x">"#;
        assert_eq!(
            pictures(html),
            vec![
                ("Preview".to_string(), "https://a.b/big.jpg".to_string()),
                (
                    "ATK Mojo Pro Silver mouse".to_string(),
                    "https://m.media-amazon.com/images/I/61.jpg".to_string()
                ),
            ]
        );
    }

    #[test]
    fn a_page_becomes_its_words() {
        let html = "<html><head><title>T</title><style>p{}</style></head><body>\
            <header>Menu</header><script>var x = '<p>';</script>\
            <h1>Plans</h1><p>Plus is &amp; costs $8.</p>\
            <table><tr><td>Free</td><td>$0</td></tr><tr><td>Plus</td><td>$8</td></tr></table>\
            </body></html>";
        let words = readable(html);
        assert_eq!(words, "Menu\nPlans\nPlus is & costs $8.\nFree $0\nPlus $8");
        let long = "x".repeat(MAX_PAGE + 5);
        assert!(page_text("T", "https://a.b", &long).ends_with("left out)"));
    }

    #[test]
    fn sources_survive_the_trip_through_tool_output() {
        let output = "1. One. Two\n   https://a.example/\n   About one.\n2. Other\n   https://b.example/\n   ";
        let sources = read_sources(output);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].title, "One. Two");
        assert_eq!(sources[1].snippet, "");
    }

    #[test]
    fn ollama_results_become_sources() {
        let json = r#"{"results":[
            {"title":"The Rust Book","url":"https://doc.rust-lang.org/book/","content":"Ownership\n\nis Rust's   most unique feature."},
            {"title":"no link"}
        ]}"#;
        let sources = read_ollama_results(json);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].site(), "doc.rust-lang.org");
        assert_eq!(
            sources[0].snippet,
            "Ownership is Rust's most unique feature."
        );
        // The listing reads back as the same sources, for the source cards.
        assert_eq!(read_sources(&listing(&sources))[0].link, sources[0].link);
    }

    #[test]
    fn claude_and_codex_searches_become_source_cards() {
        let output = "Web search results for query: \"springs\"\n\nLinks: [{\"title\":\"Getting started\",\"url\":\"https://react-spring.dev/a\"},{\"title\":\"Again\",\"url\":\"https://react-spring.dev/a\"},{\"title\":\"Motion\",\"url\":\"https://motion.dev/b\"}]\n\nSummary [with brackets].";
        let links = claude_search_links(output);
        assert_eq!(links.len(), 3);
        let sources = read_sources(&sources_text(&links));
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].title, "Getting started");
        assert_eq!(sources[1].link, "https://motion.dev/b");
        assert!(claude_search_links("no links here").is_empty());
        let codex = vec![Source {
            title: "Getting\nstarted".into(),
            link: "https://x.dev".into(),
            snippet: "two\nlines".into(),
        }];
        let back = read_sources(&sources_text(&codex));
        assert_eq!(
            (back[0].title.as_str(), back[0].snippet.as_str()),
            ("Getting started", "two lines")
        );
    }

    #[test]
    fn web_search_refuses_while_switched_off() {
        WEB_SEARCH_ON.store(false, Ordering::Relaxed);
        assert!(web_search("anything").is_err());
    }

    #[test]
    fn paths_cannot_leave_the_workspace() {
        let dir = temp_dir("escape");
        assert!(resolve(&dir, "src/main.rs").is_ok());
        assert!(resolve(&dir, "../secret").is_err());
        assert!(resolve(&dir, "a/../../secret").is_err());
        assert!(resolve(&dir, "/etc/passwd").is_err());
    }

    #[test]
    fn write_then_edit_then_read() {
        let dir = temp_dir("files");
        execute(
            &dir,
            "write_file",
            &json!({"path": "sub/a.txt", "content": "one two"}),
        )
        .unwrap();
        execute(
            &dir,
            "edit_file",
            &json!({"path": "sub/a.txt", "old": "two", "new": "three"}),
        )
        .unwrap();
        let read = execute(&dir, "read_file", &json!({"path": "sub/a.txt"})).unwrap();
        assert_eq!(read, "one three");
        assert_eq!(
            execute(&dir, "list_dir", &json!({"path": "."})).unwrap(),
            "sub/"
        );
    }

    #[test]
    fn edit_refuses_text_that_is_missing_or_repeated() {
        let dir = temp_dir("edit");
        std::fs::write(dir.join("a.txt"), "x x").unwrap();
        assert!(execute(
            &dir,
            "edit_file",
            &json!({"path": "a.txt", "old": "x", "new": "y"})
        )
        .is_err());
        assert!(execute(
            &dir,
            "edit_file",
            &json!({"path": "a.txt", "old": "z", "new": "y"})
        )
        .is_err());
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "x x");
    }

    #[test]
    fn commands_run_in_the_workspace_and_report_failure() {
        let dir = temp_dir("run");
        let pwd = execute(&dir, "run_command", &json!({"command": "pwd"})).unwrap();
        assert!(pwd.ends_with(dir.file_name().unwrap().to_str().unwrap()));
        let failed = execute(
            &dir,
            "run_command",
            &json!({"command": "echo oops; exit 3"}),
        )
        .unwrap_err();
        assert_eq!(failed, "oops\n(exit code 3)");
    }

    #[test]
    fn dangerous_commands_are_blocked_before_running() {
        let dir = temp_dir("blocked");
        assert!(is_blocked("rm  -rf   /"));
        assert!(is_blocked("sudo ls"));
        assert!(!is_blocked("cargo test"));
        assert!(execute(&dir, "run_command", &json!({"command": "rm -rf ~"})).is_err());
    }

    #[test]
    fn long_output_is_truncated_on_a_character_boundary() {
        let long = "é".repeat(MAX_OUTPUT_BYTES);
        let cut = truncate(&long);
        assert!(cut.len() < long.len());
        assert!(cut.contains("truncated"));
    }

    #[test]
    fn diffs_show_changes_with_a_little_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8";
        assert_eq!(
            diff(old, new),
            vec![
                DiffLine::Skip(2),
                DiffLine::Same("3".into()),
                DiffLine::Same("4".into()),
                DiffLine::Out("5".into()),
                DiffLine::In("five".into()),
                DiffLine::Same("6".into()),
                DiffLine::Same("7".into()),
                DiffLine::Skip(1),
            ]
        );
        assert_eq!(diff("", "a"), vec![DiffLine::In("a".into())]);
    }

    #[test]
    fn the_approval_card_says_what_will_change() {
        let dir = std::env::temp_dir().join(format!("gerb-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.txt"), "x").unwrap();
        let run = ask(&dir, "run_command", &json!({"command": "ls -la"}));
        assert_eq!(run.tool, "run_command");
        assert_eq!(run.details[0], ("Command", "ls -la".to_string()));
        let new = ask(
            &dir,
            "write_file",
            &json!({"path": "new.txt", "content": "a\nb"}),
        );
        assert!(new.reason.contains("create"));
        assert_eq!(new.details[1], ("Lines", "+2 \u{2212}0".to_string()));
        let old = ask(
            &dir,
            "write_file",
            &json!({"path": "old.txt", "content": "a"}),
        );
        assert!(old.reason.contains("replace"));
        let edit = ask(
            &dir,
            "edit_file",
            &json!({"path": "old.txt", "old": "x", "new": "y\nz"}),
        );
        assert_eq!(edit.details[1].1, "+2 \u{2212}1");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
