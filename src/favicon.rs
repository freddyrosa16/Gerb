//! Each site's own logo for the search cards, fetched once from the site
//! itself (nothing else learns which sites came up) and kept on disk.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};

use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_app_kit::NSImage;
use objc2_foundation::NSString;

fn dir() -> PathBuf {
    crate::attach::dir()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("Favicons")
}

/// A site name safe as a file name ("docs.x.ai").
fn file_name(site: &str) -> Option<String> {
    let ok = !site.is_empty()
        && site.len() < 200
        && site
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !site.starts_with('.');
    ok.then(|| site.to_ascii_lowercase())
}

/// The site's logo, if it was fetched before.
pub fn cached(site: &str) -> Option<Retained<NSImage>> {
    let path = dir().join(file_name(site)?);
    if !path.is_file() {
        return None;
    }
    let path = NSString::from_str(&path.to_string_lossy());
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?;
    image.isValid().then_some(image)
}

/// Whether Gerb has tried this site already, found or not.
fn tried(site: &str) -> bool {
    file_name(site).is_none_or(|name| {
        dir().join(&name).exists() || dir().join(format!("{name}.none")).exists()
    })
}

/// Fetches the logos of the sites not tried yet, in the background. The
/// answer comes when all are done; nothing comes if there was nothing to do.
pub fn fetch(sites: &[String]) -> Option<Receiver<()>> {
    let mut todo: Vec<String> = sites.iter().filter(|s| !tried(s)).cloned().collect();
    todo.sort();
    todo.dedup();
    if todo.is_empty() {
        return None;
    }
    let (tell, answer) = channel();
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(dir());
        let jobs: Vec<_> = todo
            .into_iter()
            .map(|site| std::thread::spawn(move || fetch_one(&site)))
            .collect();
        for job in jobs {
            let _ = job.join();
        }
        let _ = tell.send(());
    });
    Some(answer)
}

fn fetch_one(site: &str) {
    let Some(name) = file_name(site) else {
        return;
    };
    let base = format!("https://{site}");
    let mut tries = vec![
        format!("{base}/apple-touch-icon.png"),
        format!("{base}/favicon.ico"),
    ];
    if let Some(page) = get(&base).filter(|(kind, _)| kind.contains("html")) {
        let html = String::from_utf8_lossy(&page.1);
        if let Some(href) = icon_link(&html) {
            tries.insert(0, absolute(&base, &href));
        }
    }
    for url in tries {
        if let Some((kind, bytes)) = get(&url) {
            if kind.starts_with("image/") && bytes.len() > 64 {
                let _ = std::fs::write(dir().join(&name), bytes);
                return;
            }
        }
    }
    let _ = std::fs::write(dir().join(format!("{name}.none")), b"");
}

/// The body and its content type, for a 200 answer.
fn get(url: &str) -> Option<(String, Vec<u8>)> {
    let out = Command::new("/usr/bin/curl")
        .args(["-sL", "--max-time", "5", "--max-filesize", "2000000"])
        .args(["-A", "Mozilla/5.0 (Macintosh) Gerb"])
        .args(["-w", "\n%{http_code} %{content_type}", url])
        .output()
        .ok()?;
    let body = out.stdout;
    let cut = body.iter().rposition(|&b| b == b'\n')?;
    let tail = String::from_utf8_lossy(&body[cut + 1..]).to_string();
    let (code, kind) = tail.split_once(' ').unwrap_or((&tail, ""));
    (code == "200").then(|| (kind.to_ascii_lowercase(), body[..cut].to_vec()))
}

/// The best `<link rel="…icon…" href="…">` in a page: an Apple touch icon
/// (big and sharp) before a plain one.
fn icon_link(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(bool, String)> = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<link") {
        let start = at + start;
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        let tag = &lower[start..end];
        let original = &html[start..end];
        at = end;
        let rel = attribute(tag, "rel").unwrap_or_default();
        if !rel
            .split_whitespace()
            .any(|r| r == "icon" || r == "apple-touch-icon")
        {
            continue;
        }
        if tag.contains(".svg") {
            continue;
        }
        if let Some(href) = attribute(original, "href").or_else(|| attribute(tag, "href")) {
            found.push((rel.contains("apple-touch-icon"), href));
        }
    }
    found.sort_by_key(|(apple, _)| !apple);
    found.into_iter().next().map(|(_, href)| href)
}

/// An attribute's value in one tag, quoted either way.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name) {
        let at = from + at;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = tag[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let rest = rest[1..].trim_start();
        let quote = rest.chars().next()?;
        return if quote == '"' || quote == '\'' {
            rest[1..].split(quote).next().map(str::to_string)
        } else {
            rest.split(|c: char| c.is_whitespace())
                .next()
                .map(str::to_string)
        };
    }
    None
}

fn absolute(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        href.to_string()
    } else if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else if href.starts_with('/') {
        format!("{base}{href}")
    } else {
        format!("{base}/{href}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_names_its_icon() {
        let html = r#"<head><link rel="stylesheet" href="/a.css"><link rel="icon" href="/favicon-32.png"><LINK REL='apple-touch-icon' HREF='/Touch.png'></head>"#;
        assert_eq!(icon_link(html).as_deref(), Some("/Touch.png"));
        assert_eq!(
            icon_link("<link rel=icon href=/i.png>").as_deref(),
            Some("/i.png")
        );
        assert_eq!(icon_link(r#"<link rel="icon" href="/i.svg">"#), None);
        assert_eq!(absolute("https://x.ai", "/a.png"), "https://x.ai/a.png");
        assert_eq!(
            absolute("https://x.ai", "//cdn.x.ai/a.png"),
            "https://cdn.x.ai/a.png"
        );
        assert_eq!(file_name("../etc"), None);
        assert_eq!(file_name("Docs.X.ai").as_deref(), Some("docs.x.ai"));
    }
}

#[cfg(test)]
mod network {
    /// Reaches real sites: `cargo test -- --ignored favicon`.
    #[test]
    #[ignore]
    fn real_sites_give_their_logos() {
        let home = std::env::temp_dir().join("gerb-favicons");
        let _ = std::fs::remove_dir_all(&home);
        std::env::set_var("GERB_HOME", &home);
        let sites: Vec<String> = [
            "x.ai",
            "docs.x.ai",
            "wikipedia.org",
            "motion.dev",
            "github.com",
        ]
        .map(String::from)
        .to_vec();
        super::fetch(&sites).unwrap().recv().unwrap();
        for site in &sites {
            assert!(super::cached(site).is_some(), "{site}");
        }
    }
}
