//! Checkpoints: one per turn, so a chat can be rewound to any of them.
//!
//! Before and after each turn Gerb records the chat's folder as a git tree
//! in a store of its own (in Application Support, never the folder's own
//! repository, which it leaves alone). Rewinding puts back the files that
//! differ from the checkpoint, and with Claude the next message forks the
//! conversation at that turn, so the agent forgets what came after it.
//! The turns that were rewound away stay in the list, faded, as an earlier
//! attempt that can be gone back to.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Running,
    Done,
    Failed,
    /// Rewound away from while the agent was still on it.
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Checkpoint {
    pub id: usize,
    /// The message that started the turn.
    pub title: String,
    /// The checkpoint this one follows; a second child starts a new attempt.
    pub parent: Option<usize>,
    pub status: Status,
    /// Seconds from the chat's first turn to the end of this one.
    pub at: u64,
    /// Files the turn changed.
    pub files: usize,
    /// The folder as git trees, before and after the turn.
    pub before: Option<String>,
    pub after: Option<String>,
    /// Claude Code's id for the turn's last message, to fork there.
    pub message: Option<String>,
    /// The agent's logo, for the mark before the title.
    pub logo: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    pub list: Vec<Checkpoint>,
    /// The checkpoint the chat stands on.
    pub head: Option<usize>,
    /// Unix time of the first turn.
    pub started: Option<u64>,
    /// After a rewind with Claude: the message the next turn forks at.
    pub fork_at: Option<String>,
}

impl History {
    /// The checkpoints from the first to `id`, along its attempt.
    pub fn path_to(&self, id: Option<usize>) -> Vec<usize> {
        let mut path = Vec::new();
        let mut at = id;
        while let Some(i) = at {
            path.push(i);
            at = self.list.get(i).and_then(|c| c.parent);
        }
        path.reverse();
        path
    }

    /// Each checkpoint's attempt, counting from 1: the first child of a
    /// checkpoint keeps its attempt, every later one opens a new one.
    pub fn attempts(&self) -> Vec<usize> {
        let mut attempt = vec![1; self.list.len()];
        let mut next = 1;
        for (i, c) in self.list.iter().enumerate() {
            let earlier_sibling = self.list[..i].iter().any(|o| o.parent == c.parent);
            attempt[i] = match (c.parent, earlier_sibling) {
                (_, true) => {
                    next += 1;
                    next
                }
                (Some(p), false) => attempt[p],
                (None, false) => 1,
            };
        }
        attempt
    }

    pub fn to_json(&self) -> Value {
        json!({
            "head": self.head,
            "started": self.started,
            "fork_at": self.fork_at,
            "list": self.list.iter().map(|c| json!({
                "title": c.title,
                "parent": c.parent,
                "status": match c.status {
                    Status::Running | Status::Stopped => "stopped",
                    Status::Done => "done",
                    Status::Failed => "failed",
                },
                "at": c.at,
                "files": c.files,
                "before": c.before,
                "after": c.after,
                "message": c.message,
                "logo": c.logo,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn from_json(value: &Value) -> History {
        let list = value["list"]
            .as_array()
            .map(|list| {
                list.iter()
                    .enumerate()
                    .map(|(id, c)| Checkpoint {
                        id,
                        title: c["title"].as_str().unwrap_or("").to_string(),
                        parent: c["parent"].as_u64().map(|p| p as usize).filter(|p| *p < id),
                        status: match c["status"].as_str() {
                            Some("done") => Status::Done,
                            Some("failed") => Status::Failed,
                            _ => Status::Stopped,
                        },
                        at: c["at"].as_u64().unwrap_or(0),
                        files: c["files"].as_u64().unwrap_or(0) as usize,
                        before: c["before"].as_str().map(str::to_string),
                        after: c["after"].as_str().map(str::to_string),
                        message: c["message"].as_str().map(str::to_string),
                        logo: c["logo"].as_str().unwrap_or("").to_string(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let head = value["head"]
            .as_u64()
            .map(|h| h as usize)
            .filter(|h| *h < list.len());
        History {
            list,
            head,
            started: value["started"].as_u64(),
            fork_at: value["fork_at"].as_str().map(str::to_string),
        }
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---- The folder's snapshots, in a git store of Gerb's own.

/// Gerb's store for one folder, or None for a folder it shouldn't snapshot
/// (no folder, the home folder, the whole disk).
fn store_for(folder: &Path) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    if folder.as_os_str().is_empty() || folder == home || folder == Path::new("/") {
        return None;
    }
    if !folder.is_dir() {
        return None;
    }
    #[cfg(test)]
    let base = tests::BASE.with(|b| b.borrow().clone());
    #[cfg(not(test))]
    let base = match std::env::var("GERB_HOME") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => home.join("Library/Application Support/Gerb"),
    };
    // One store per folder, named by a hash of its path.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in folder.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let store = base.join("Checkpoints").join(format!("{hash:016x}.git"));
    if !store.join("HEAD").exists() {
        std::fs::create_dir_all(&store).ok()?;
        let ok = Command::new("git")
            .args(["init", "--quiet", "--bare"])
            .arg(&store)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?
            .success();
        if !ok {
            return None;
        }
    }
    Some(store)
}

fn git(store: &Path, folder: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg(format!("--git-dir={}", store.display()))
        .arg(format!("--work-tree={}", folder.display()))
        .args(["-c", "core.autocrlf=false", "-c", "core.quotepath=false"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Copies the folder, as Gerb would snapshot it, into `dest`: the files
/// git would keep, without what .gitignore leaves out.
pub fn copy_to(folder: &Path, dest: &Path) -> Result<(), String> {
    let tree = snapshot(folder).ok_or("Gerb couldn't read this folder.")?;
    let store = store_for(folder).ok_or("Gerb couldn't read this folder.")?;
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let index = dest.with_extension("index");
    for args in [
        vec!["read-tree", tree.as_str()],
        vec!["checkout-index", "--all", "--force"],
    ] {
        let ok = git(&store, dest)
            .env("GIT_INDEX_FILE", &index)
            .args(&args)
            .stdout(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !ok.success() {
            let _ = std::fs::remove_file(&index);
            return Err("Gerb couldn't copy this folder.".into());
        }
    }
    let _ = std::fs::remove_file(&index);
    Ok(())
}

/// Puts the changes made in a copy (from `changed` on it) into the real
/// folder; returns how many files it touched.
pub fn apply(copy: &Path, folder: &Path, changes: &[(char, String)]) -> Result<usize, String> {
    for (status, path) in changes {
        let target = folder.join(path);
        if *status == 'D' {
            match std::fs::remove_file(&target) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(copy.join(path), &target).map_err(|e| e.to_string())?;
    }
    Ok(changes.len())
}

/// Removes a copy and the store Gerb kept for it.
pub fn remove_copy(copy: &Path) {
    if let Some(store) = store_for(copy) {
        let _ = std::fs::remove_dir_all(store);
    }
    let _ = std::fs::remove_dir_all(copy);
    // Its "<chat>-<side>" folder too, once empty.
    if let Some(parent) = copy.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

/// The folder as it is now, as a git tree, or None if it can't be taken.
pub fn snapshot(folder: &Path) -> Option<String> {
    let store = store_for(folder)?;
    let added = git(&store, folder)
        .args(["add", "--all", "--", "."])
        .stdout(Stdio::null())
        .status()
        .ok()?;
    if !added.success() {
        return None;
    }
    let out = git(&store, folder).arg("write-tree").output().ok()?;
    let tree = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !tree.is_empty()).then_some(tree)
}

/// The files that differ between two trees: (A, M, D or T, path).
/// What a reviewer is shown of a turn's changes: whole file diffs while
/// they fit in `budget` bytes, smallest first, and every other file named
/// with its size, so nothing is dropped without saying so.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewDiff {
    pub text: String,
    /// Files changed, and how many of them are shown in full.
    pub files: usize,
    pub shown: usize,
}

/// Files whose contents are data rather than code: a reviewer checks the
/// code that reads or writes them, not the rows.
pub fn is_data(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    matches!(
        ext,
        "csv"
            | "tsv"
            | "jsonl"
            | "ndjson"
            | "parquet"
            | "sqlite"
            | "db"
            | "lock"
            | "log"
            | "xml"
            | "svg"
            | "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "zip"
            | "gz"
    ) || lower.ends_with(".min.js")
        || lower.ends_with("package-lock.json")
}

pub fn review_diff(folder: &Path, from: &str, to: &str, budget: usize) -> ReviewDiff {
    let Some(store) = store_for(folder) else {
        return ReviewDiff::default();
    };
    let run = |args: &[&str]| {
        git(&store, folder)
            .args(args)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    // Path, lines added and removed ("-" for a binary file).
    let mut files: Vec<(String, String, String)> =
        run(&["diff-tree", "-r", "--numstat", "--no-renames", from, to])
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
                Some((path.to_string(), added.to_string(), removed.to_string()))
            })
            .collect();
    let size = |f: &(String, String, String)| {
        f.1.parse::<usize>().unwrap_or(usize::MAX / 4)
            + f.2.parse::<usize>().unwrap_or(usize::MAX / 4)
    };
    files.sort_by_key(size);
    let mut text = String::new();
    let mut left = Vec::new();
    let mut shown = 0;
    for file in &files {
        let (path, added, removed) = file;
        let whole = if added == "-" || is_data(path) {
            None
        } else {
            Some(run(&[
                "diff-tree",
                "-p",
                "--no-color",
                "--no-renames",
                from,
                to,
                "--",
                path,
            ]))
        };
        match whole {
            Some(patch) if text.len() + patch.len() <= budget => {
                text.push_str(&patch);
                shown += 1;
            }
            _ => {
                let kind = if added == "-" {
                    "binary".to_string()
                } else if is_data(path) {
                    format!("data, +{added} −{removed} lines")
                } else {
                    format!("+{added} −{removed} lines")
                };
                left.push(format!("{path} ({kind})"));
            }
        }
    }
    if !left.is_empty() {
        text.push_str("\nChanged but not shown here, to keep this short:\n");
        for line in &left {
            text.push_str(&format!("- {line}\n"));
        }
    }
    ReviewDiff {
        text,
        files: files.len(),
        shown,
    }
}

pub fn changed(folder: &Path, from: &str, to: &str) -> Vec<(char, String)> {
    let Some(store) = store_for(folder) else {
        return Vec::new();
    };
    let Ok(out) = git(&store, folder)
        .args([
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-status",
            from,
            to,
        ])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split('\0').filter(|p| !p.is_empty());
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        files.push((status.chars().next().unwrap_or('M'), path.to_string()));
    }
    files
}

/// Puts the folder's files back as they were in `tree`, touching only the
/// files that changed since. Says how many it put back.
pub fn restore(folder: &Path, tree: &str) -> Result<usize, String> {
    let store = store_for(folder).ok_or("This folder has no checkpoints.")?;
    let now = snapshot(folder).ok_or("Gerb couldn't read the folder.")?;
    let files = changed(folder, tree, &now);
    for (status, path) in &files {
        let file = folder.join(path);
        if *status == 'A' {
            // Made after the checkpoint: it goes.
            let _ = std::fs::remove_file(&file);
            continue;
        }
        let spec = format!("{tree}:{path}");
        let out = git(&store, folder)
            .args(["cat-file", "blob", &spec])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("Gerb couldn't put back {path}."));
        }
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&file, &out.stdout).map_err(|e| e.to_string())?;
        let mode = git(&store, folder)
            .args(["ls-tree", tree, "--", path])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bits = if mode.starts_with("100755") {
                0o755
            } else {
                0o644
            };
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(bits));
        }
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub static BASE: std::cell::RefCell<PathBuf> = std::cell::RefCell::new(std::env::temp_dir());
    }

    fn checkpoint(id: usize, parent: Option<usize>) -> Checkpoint {
        Checkpoint {
            id,
            title: format!("step {id}"),
            parent,
            status: Status::Done,
            at: 0,
            files: 0,
            before: None,
            after: None,
            message: None,
            logo: String::new(),
        }
    }

    #[test]
    fn a_second_child_opens_a_new_attempt() {
        let history = History {
            list: vec![
                checkpoint(0, None),
                checkpoint(1, Some(0)),
                checkpoint(2, Some(1)),
                checkpoint(3, Some(1)),
                checkpoint(4, Some(3)),
            ],
            head: Some(4),
            ..History::default()
        };
        assert_eq!(history.attempts(), [1, 1, 1, 2, 2]);
        assert_eq!(history.path_to(history.head), [0, 1, 3, 4]);
        assert_eq!(History::from_json(&history.to_json()), history);
    }

    #[test]
    fn a_big_change_is_listed_not_cut() {
        let root = std::env::temp_dir().join(format!("gerb-big-{}", std::process::id()));
        BASE.with(|b| *b.borrow_mut() = root.join("home"));
        let dir = root.join("work");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("app.py"), "x = 1\n").unwrap();
        let before = snapshot(&dir).unwrap();
        std::fs::write(dir.join("app.py"), "x = 2\n").unwrap();
        let rows: String = (0..50_000).map(|i| format!("{i},{}\n", i * 2)).collect();
        std::fs::write(dir.join("data.csv"), rows).unwrap();
        let big: String = (0..5_000).map(|i| format!("y{i} = {i}\n")).collect();
        std::fs::write(dir.join("big.py"), big).unwrap();
        let after = snapshot(&dir).unwrap();
        let review = review_diff(&dir, &before, &after, 12_000);
        assert_eq!((review.files, review.shown), (3, 1));
        assert!(review.text.contains("+x = 2"));
        assert!(review.text.contains("data.csv (data, +50000 −0 lines)"));
        assert!(review.text.contains("big.py (+5000 −0 lines)"));
        assert!(review.text.len() < 13_000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copy_can_change_and_be_applied_back() {
        let root = std::env::temp_dir().join(format!("gerb-copy-{}", std::process::id()));
        BASE.with(|b| *b.borrow_mut() = root.join("home"));
        let dir = root.join("work");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("keep.txt"), "a").unwrap();
        std::fs::write(dir.join("gone.txt"), "b").unwrap();
        let copy = dir.with_extension("copy");
        copy_to(&dir, &copy).unwrap();
        assert_eq!(std::fs::read_to_string(copy.join("keep.txt")).unwrap(), "a");
        let before = snapshot(&copy).unwrap();
        std::fs::write(copy.join("keep.txt"), "changed").unwrap();
        std::fs::remove_file(copy.join("gone.txt")).unwrap();
        std::fs::create_dir_all(copy.join("new")).unwrap();
        std::fs::write(copy.join("new/file.txt"), "c").unwrap();
        let after = snapshot(&copy).unwrap();
        let changes = changed(&copy, &before, &after);
        assert_eq!(changes.len(), 3);
        // The real folder doesn't change until the copy is applied.
        assert_eq!(std::fs::read_to_string(dir.join("keep.txt")).unwrap(), "a");
        assert_eq!(apply(&copy, &dir, &changes).unwrap(), 3);
        assert_eq!(
            std::fs::read_to_string(dir.join("keep.txt")).unwrap(),
            "changed"
        );
        assert!(!dir.join("gone.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("new/file.txt")).unwrap(),
            "c"
        );
        remove_copy(&copy);
        assert!(!copy.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rewinding_puts_files_back() {
        let dir = std::env::temp_dir().join(format!("gerb-cp-{}", std::process::id()));
        let store_home = dir.join("home");
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        BASE.with(|b| *b.borrow_mut() = store_home.clone());
        std::fs::write(work.join("a.txt"), "one").unwrap();
        let first = snapshot(&work).expect("a snapshot");
        std::fs::write(work.join("a.txt"), "two").unwrap();
        std::fs::write(work.join("b.txt"), "new").unwrap();
        let second = snapshot(&work).unwrap();
        assert_eq!(changed(&work, &first, &second).len(), 2);
        assert_eq!(restore(&work, &first), Ok(2));
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "one");
        assert!(!work.join("b.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
