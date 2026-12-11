//! Pictures in replies: `![name](https://…)` on a line of its own.
//!
//! The picture is fetched in the background under Gerb's own name, kept in
//! Gerb's folder, and shown once it is in. Only real images are kept.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};

fn dir() -> PathBuf {
    crate::attach::dir()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("Images")
}

/// A short, steady file name for an address.
fn file_name(url: &str) -> String {
    // FNV-1a: no crate needed and the same address always gives the same name.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Whether an address may be fetched as a picture.
pub fn allowed(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Starts fetching a picture; the answer is its file, or None if it is not
/// an image or did not come.
pub fn load(url: &str) -> Receiver<Option<PathBuf>> {
    let (send, answer) = channel();
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = send.send(fetch(&url, &dir()));
    });
    answer
}

fn fetch(url: &str, dir: &Path) -> Option<PathBuf> {
    if !allowed(url) {
        return None;
    }
    let file = dir.join(file_name(url));
    if file.is_file() {
        return Some(file);
    }
    std::fs::create_dir_all(dir).ok()?;
    let part = file.with_extension("part");
    let output = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--location",
            "--max-time",
            "20",
            "--max-filesize",
            "10000000",
        ])
        .args(["--user-agent", crate::tools::AGENT])
        .args(["--write-out", "%{http_code} %{content_type}", "--output"])
        .arg(&part)
        .arg(url)
        .output()
        .ok()?;
    let status = String::from_utf8_lossy(&output.stdout);
    let (code, kind) = status.split_once(' ').unwrap_or((&status, ""));
    if code == "200" && kind.starts_with("image/") && !kind.contains("svg") {
        std::fs::rename(&part, &file).ok()?;
        Some(file)
    } else {
        let _ = std::fs::remove_file(&part);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_and_real_images() {
        assert!(allowed("https://m.media-amazon.com/images/I/a.jpg"));
        assert!(!allowed("file:///etc/passwd"));
        assert!(!allowed("javascript:alert(1)"));
        assert_eq!(file_name("a"), file_name("a"));
        assert_ne!(file_name("a"), file_name("b"));
        let dir = std::env::temp_dir().join(format!("gerb-pictures-{}", std::process::id()));
        assert_eq!(fetch("file:///etc/hosts", &dir), None);
    }
}
