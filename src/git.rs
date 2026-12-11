//! The git view's facts: the branch a folder is on, the files that differ
//! from its last commit, and each file's diff. Read-only: Gerb runs git to
//! look, never to change anything.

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
