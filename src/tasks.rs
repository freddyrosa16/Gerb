//! Background tasks: a message handed off to run in its own copy of the
//! project (a git worktree on a branch of its own), so the agent works
//! there while you keep working in the folder. When it is done you bring
//! its changes into your folder, as changes you can still look over, or
//! discard the copy.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The message of the commit that marks where a task started.
const START: &str = "Gerb task start";

/// Where task copies live: Gerb's own folder, never inside the project.
pub fn dir() -> PathBuf {
    let base = match std::env::var("GERB_HOME") {
        Ok(home) if !home.is_empty() => PathBuf::from(home),
        _ => PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("Library/Application Support/Gerb"),
    };
    base.join("Tasks")
}

/// Whether a chat's folder is a task copy.
pub fn is_task(folder: &Path) -> bool {
    folder.starts_with(dir())
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let said = String::from_utf8_lossy(&out.stderr);
        Err(said
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("hint:"))
            .unwrap_or("git didn't say why")
            .to_string())
    }
}

/// Makes the task's copy: the project at its last commit plus your
/// uncommitted changes to tracked files, on a new branch. Gives its folder.
pub fn start(origin: &Path, n: u64) -> Result<PathBuf, String> {
    git(origin, &["rev-parse", "--verify", "HEAD"])
        .map_err(|_| "Background tasks need the folder to be a git repository with a commit.")?;
    let name = origin
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    let copy = dir().join(format!("{name}-task-{n}"));
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let branch = format!("gerb/task-{n}");
    let copy_text = copy.display().to_string();
    git(
        origin,
        &[
            "worktree", "add", "--quiet", "-b", &branch, &copy_text, "HEAD",
        ],
    )?;
    // What you were in the middle of goes along, kept as the task's
    // starting point, so only the task's own work comes back later.
    let changes = git(origin, &["diff", "HEAD", "--binary"])?;
    if !changes.trim().is_empty() {
        apply(&copy, &changes)?;
    }
    git(&copy, &["add", "--all"])?;
    git(
        &copy,
        &[
            "-c",
            "user.name=Gerb",
            "-c",
            "user.email=gerb@localhost",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-verify",
            "-m",
            START,
        ],
    )?;
    Ok(copy)
}

fn apply(folder: &Path, patch: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(folder)
        .args(["apply", "--3way", "--whitespace=nowarn", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("no input")?
        .write_all(patch.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .lines()
            .next()
            .unwrap_or("The changes didn't apply.")
            .to_string())
    }
}

/// The project folder a task copy came from.
pub fn origin(copy: &Path) -> Option<PathBuf> {
    let common = git(
        copy,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let common = PathBuf::from(common.trim());
    // The main folder holds the repository as its .git.
    common.parent().map(Path::to_path_buf)
}

/// Brings everything the task changed into the project folder, as
/// uncommitted changes to look over in the git view, then removes the copy.
/// Gives how many files changed.
pub fn bring_in(copy: &Path) -> Result<usize, String> {
    let origin = origin(copy).ok_or("Gerb can't find the project this task came from.")?;
    git(copy, &["add", "--all"])?;
    let grep = format!("--grep=^{START}$");
    let base = git(copy, &["log", "-1", "--format=%H", &grep])?;
    let patch = git(copy, &["diff", "--cached", "--binary", base.trim()])?;
    let files = git(copy, &["diff", "--cached", "--name-only", base.trim()])?
        .lines()
        .count();
    if !patch.trim().is_empty() {
        apply(&origin, &patch)?;
    }
    discard(copy)?;
    Ok(files)
}

/// Removes the task's copy and its branch.
pub fn discard(copy: &Path) -> Result<(), String> {
    let origin = origin(copy).ok_or("Gerb can't find the project this task came from.")?;
    let branch = git(copy, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|b| b.trim().to_string())
        .unwrap_or_default();
    let copy_text = copy.display().to_string();
    git(&origin, &["worktree", "remove", "--force", &copy_text])?;
    if branch.starts_with("gerb/task-") {
        let _ = git(&origin, &["branch", "-D", &branch]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        assert!(Command::new("/usr/bin/git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    }

    #[test]
    fn a_task_works_apart_and_its_changes_come_back() {
        let root = std::env::temp_dir().join(format!("gerb-tasks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("shop");
        std::fs::create_dir_all(&project).unwrap();
        std::env::set_var("GERB_HOME", root.join("home"));
        run(&project, &["init", "-q", "-b", "main"]);
        run(&project, &["config", "user.name", "t"]);
        run(&project, &["config", "user.email", "t@t"]);
        std::fs::write(project.join("a.txt"), "one\n").unwrap();
        run(&project, &["add", "."]);
        run(&project, &["commit", "-q", "-m", "first"]);
        // Work in progress goes along with the task.
        std::fs::write(project.join("a.txt"), "one\nwip\n").unwrap();
        let copy = start(&project, 7).unwrap();
        assert!(is_task(&copy));
        assert_eq!(
            std::fs::read_to_string(copy.join("a.txt")).unwrap(),
            "one\nwip\n"
        );
        assert_eq!(
            std::fs::canonicalize(origin(&copy).unwrap()).unwrap(),
            std::fs::canonicalize(&project).unwrap()
        );
        // The task's work doesn't touch the project until brought in.
        std::fs::write(copy.join("b.txt"), "new\n").unwrap();
        assert!(!project.join("b.txt").exists());
        // Only the task's own work comes back: b.txt, not the wip again.
        assert_eq!(bring_in(&copy).unwrap(), 1);
        assert_eq!(
            std::fs::read_to_string(project.join("a.txt")).unwrap(),
            "one\nwip\n"
        );
        assert_eq!(
            std::fs::read_to_string(project.join("b.txt")).unwrap(),
            "new\n"
        );
        assert!(!copy.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
