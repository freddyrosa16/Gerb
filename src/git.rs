//! The git view's facts: the branch a folder is on, the files that differ
//! from its last commit, and each file's diff; and its two actions, which
//! run only when the person clicks them: commit everything, and push.
//! Gerb runs the person's own git, with their own name and sign-in.

use std::path::Path;
use std::process::Command;

use crate::tools::DiffLine;

#[derive(Debug, PartialEq)]
pub struct FileChange {
    /// "Added", "Changed", "Deleted", "Renamed" or "New" (not tracked yet).
    pub status: &'static str,
    pub path: String,
    /// Lines added and removed; None for a binary file.
    pub lines: Option<(usize, usize)>,
}

#[derive(Debug, PartialEq)]
pub struct Changes {
    pub branch: String,
    pub files: Vec<FileChange>,
}

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Commits every change in the folder with `message`, as the person's git
/// is set up to sign it. Gives git's one-line summary.
pub fn commit_all(folder: &Path, message: &str) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("Write a commit message first.".into());
    }
    run(folder, &["add", "--all"])?;
    let out = run(folder, &["commit", "--quiet", "-m", message])?;
    let head = git(folder, &["log", "-1", "--format=%h %s"]).unwrap_or(out);
    Ok(head.trim().to_string())
}

/// Pushes the branch to where it pushes, with the person's own sign-in.
/// It never asks for a password in a terminal; a push that needs one
/// fails with git's words, and the person signs in their usual way.
pub fn push(folder: &Path) -> Result<String, String> {
    let has_upstream = git(folder, &["rev-parse", "--abbrev-ref", "@{upstream}"]).is_some();
    let branch = git(folder, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|b| b.trim().to_string())
        .ok_or("This folder isn't on a branch.")?;
    let args: Vec<&str> = if has_upstream {
        vec!["push", "--quiet"]
    } else {
        vec!["push", "--quiet", "--set-upstream", "origin", &branch]
    };
    run(folder, &args)?;
    Ok(format!("Pushed {branch}"))
}

/// How many commits the branch has that its remote doesn't, if it has one.
pub fn ahead(folder: &Path) -> Option<usize> {
    git(folder, &["rev-list", "--count", "@{upstream}..HEAD"])?
        .trim()
        .parse()
        .ok()
}

/// The changes as text for a model to sum up in a commit message: the list
/// of files, then the diff, cut to stay small.
pub fn summary_for_message(folder: &Path) -> String {
    let stat = git(folder, &["diff", "HEAD", "--stat"]).unwrap_or_default();
    let new = git(folder, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    let diff = git(folder, &["diff", "HEAD"]).unwrap_or_default();
    let diff: String = diff.chars().take(8_000).collect();
    format!("{stat}\nNew files:\n{new}\n{diff}")
}

/// Runs git, giving its first line of complaint when it fails.
fn run(folder: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let said =
        String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    let said = said
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("hint:"))
        .unwrap_or("git didn't say why")
        .to_string();
    Err(said)
}

/// What differs from the last commit, or None outside a git repository.
pub fn changes(folder: &Path) -> Option<Changes> {
    if folder.as_os_str().is_empty() {
        return None;
    }
    let branch = git(folder, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|b| b.trim().to_string())
        // A repository with no commit yet.
        .or_else(|| {
            git(folder, &["symbolic-ref", "--short", "HEAD"]).map(|b| b.trim().to_string())
        })?;
    let status = git(
        folder,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    let numstat = git(folder, &["diff", "HEAD", "--numstat"]).unwrap_or_default();
    let counts: Vec<(Option<(usize, usize)>, String)> = numstat
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let added = parts.next()?;
            let removed = parts.next()?;
            let path = parts.next()?.to_string();
            let lines = added.parse().ok().zip(removed.parse().ok());
            Some((lines, path))
        })
        .collect();
    let files = status
        .lines()
        .filter(|line| line.len() > 3)
        .map(|line| {
            let code = &line[..2];
            let mut path = line[3..].to_string();
            if let Some((_, to)) = path.split_once(" -> ") {
                path = to.to_string();
            }
            let status = match code {
                "??" => "New",
                c if c.contains('A') => "Added",
                c if c.contains('D') => "Deleted",
                c if c.contains('R') => "Renamed",
                _ => "Changed",
            };
            let lines = if status == "New" {
                std::fs::read(folder.join(&path)).ok().map(|bytes| {
                    if bytes.contains(&0) {
                        None
                    } else {
                        Some((String::from_utf8_lossy(&bytes).lines().count(), 0))
                    }
                })
            } else {
                counts.iter().find(|(_, p)| *p == path).map(|(l, _)| *l)
            }
            .flatten();
            FileChange {
                status,
                path,
                lines,
            }
        })
        .collect();
    Some(Changes { branch, files })
}

/// One file's diff from the last commit, as the approval cards show diffs.
pub fn file_diff(folder: &Path, change: &FileChange) -> Vec<DiffLine> {
    if change.status == "New" {
        let text = std::fs::read_to_string(folder.join(&change.path)).unwrap_or_default();
        return text.lines().map(|l| DiffLine::In(l.to_string())).collect();
    }
    let patch = git(folder, &["diff", "HEAD", "--", &change.path]).unwrap_or_default();
    parse(&patch)
}

/// A unified diff as diff lines; the gap between hunks becomes Skip.
fn parse(patch: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let mut next_old = 1usize;
    let mut in_hunk = false;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@ -") {
            // "@@ -12,5 +12,7 @@": the hunk starts at old line 12.
            let start: usize = header
                .split([',', ' '])
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(next_old);
            if start > next_old {
                lines.push(DiffLine::Skip(start - next_old));
            }
            next_old = start;
            in_hunk = true;
        } else if !in_hunk {
            continue;
        } else if let Some(rest) = line.strip_prefix('+') {
            lines.push(DiffLine::In(rest.to_string()));
        } else if let Some(rest) = line.strip_prefix('-') {
            lines.push(DiffLine::Out(rest.to_string()));
            next_old += 1;
        } else if let Some(rest) = line.strip_prefix(' ') {
            lines.push(DiffLine::Same(rest.to_string()));
            next_old += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hunk_far_down_says_how_much_it_skipped() {
        let patch = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -10,2 +10,2 @@\n same\n-old\n+new\n";
        assert_eq!(
            parse(patch),
            vec![
                DiffLine::Skip(9),
                DiffLine::Same("same".into()),
                DiffLine::Out("old".into()),
                DiffLine::In("new".into()),
            ]
        );
    }

    #[test]
    fn commit_and_push_reach_the_remote() {
        let root = std::env::temp_dir().join(format!("gerb-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (remote, work) = (root.join("remote.git"), root.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        let git_in = |dir: &Path, args: &[&str]| {
            assert!(Command::new("/usr/bin/git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        git_in(&work, &["init", "-q", "-b", "main"]);
        git_in(&work, &["config", "user.name", "t"]);
        git_in(&work, &["config", "user.email", "t@t"]);
        git_in(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        assert!(commit_all(&work, "  ").is_err());
        let done = commit_all(&work, "Add a").unwrap();
        assert!(done.ends_with("Add a"));
        assert_eq!(changes(&work).unwrap().files.len(), 0);
        // No remote branch yet: the first push sets it up.
        assert_eq!(push(&work).unwrap(), "Pushed main");
        assert_eq!(ahead(&work), Some(0));
        std::fs::write(work.join("a.txt"), "two\n").unwrap();
        commit_all(&work, "Change a").unwrap();
        assert_eq!(ahead(&work), Some(1));
        push(&work).unwrap();
        assert_eq!(ahead(&work), Some(0));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_repository_lists_its_changes() {
        let dir = std::env::temp_dir().join(format!("gerb-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(changes(&dir), None);
        let run = |args: &[&str]| {
            Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        std::fs::write(dir.join("b.txt"), "new\n").unwrap();
        let found = changes(&dir).unwrap();
        assert_eq!(found.branch, "main");
        assert_eq!(found.files.len(), 2);
        let a = found.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!((a.status, a.lines), ("Changed", Some((1, 1))));
        let b = found.files.iter().find(|f| f.path == "b.txt").unwrap();
        assert_eq!((b.status, b.lines), ("New", Some((1, 0))));
        assert!(file_diff(&dir, a).contains(&DiffLine::In("TWO".into())));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
