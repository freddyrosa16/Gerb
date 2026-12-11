//! Attachments: files and images added to a message. Gerb copies each into
//! its own folder, so the agent may read it wherever it came from, and the
//! message names the copies. Nothing is pasted into the message: the agent
//! opens a file only if it needs it, so a big file costs nothing until then.

use std::path::{Path, PathBuf};

/// The most one attachment may weigh.
const MOST_BYTES: u64 = 100 * 1024 * 1024;

/// How the list of attachments starts in a message.
pub const HEADING: &str = "Attached files (open one only if you need it):";

/// Where the copies go: Gerb's own folder.
pub fn dir() -> PathBuf {
    let base = match std::env::var("GERB_HOME") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("Library/Application Support/Gerb"),
    };
    base.join("Attachments")
}

/// Copies a file in, under a name no other copy has, and gives the copy.
pub fn keep(file: &Path) -> Result<PathBuf, String> {
    keep_in(file, &dir())
}

fn keep_in(file: &Path, dir: &Path) -> Result<PathBuf, String> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("That isn't a file.")?;
    let meta = std::fs::metadata(file).map_err(|e| format!("Couldn't read {name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is a folder; attach files from it instead."));
    }
    if meta.len() > MOST_BYTES {
        return Err(format!("{name} is over 100 MB, too big to attach."));
    }
    let now = crate::checkpoints::unix_now();
    let mut place = dir.join(now.to_string());
    let mut n = 1;
    while place.join(&name).exists() {
        n += 1;
        place = dir.join(format!("{now}-{n}"));
    }
    std::fs::create_dir_all(&place).map_err(|e| e.to_string())?;
    let copy = place.join(&name);
    std::fs::copy(file, &copy).map_err(|e| format!("Couldn't copy {name}: {e}"))?;
    Ok(copy)
}

/// What kind of file it is, for the agent and the chip.
pub fn kind(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "tiff" | "bmp" => "image",
        "pdf" => "PDF",
        _ if crate::checkpoints::is_data(&path.to_string_lossy()) => "data",
        _ => "file",
    }
}

/// A size the way people say it.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1_000_000.0),
    }
}

/// The lines added to a message for its attachments.
pub fn note(copies: &[PathBuf]) -> String {
    if copies.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = copies
        .iter()
        .map(|copy| {
            let bytes = std::fs::metadata(copy).map(|m| m.len()).unwrap_or(0);
            format!("- {} ({}, {})", copy.display(), kind(copy), size(bytes))
        })
        .collect();
    format!("\n\n{HEADING}\n{}", lines.join("\n"))
}

/// A message as the person sees it: their words, then the attached files'
/// names after a paperclip, not the full paths the agent gets.
pub fn shown(message: &str) -> String {
    let Some((words, list)) = message.split_once(HEADING) else {
        return message.to_string();
    };
    let names: Vec<String> = list
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- "))
        .map(|line| {
            let path = line.rsplit_once(" (").map_or(line, |(path, _)| path);
            Path::new(path)
                .file_name()
                .map_or(path.to_string(), |n| n.to_string_lossy().into_owned())
        })
        .collect();
    format!("{}\n📎 {}", words.trim_end(), names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_person_sees_names_not_paths() {
        let message = format!("Look at these{}", note(&[]));
        assert_eq!(shown(&message), "Look at these");
        let message = format!(
            "Look\n\n{HEADING}\n- /a/b/shot one.png (image, 2 KB)\n- /c/data.csv (data, 1.0 MB)"
        );
        assert_eq!(shown(&message), "Look\n📎 shot one.png, data.csv");
    }

    #[test]
    fn an_attachment_is_copied_and_named_not_pasted() {
        let home = std::env::temp_dir().join(format!("gerb-attach-{}", std::process::id()));
        let original = home.join("notes.csv");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(&original, "a,b\n1,2\n").unwrap();
        let copy = keep_in(&original, &home.join("Attachments")).unwrap();
        assert!(copy.starts_with(home.join("Attachments")));
        let again = keep_in(&original, &home.join("Attachments")).unwrap();
        assert_ne!(copy, again);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "a,b\n1,2\n");
        let note = note(std::slice::from_ref(&copy));
        assert!(note.contains(HEADING));
        assert!(note.contains("(data, 8 bytes)"));
        assert!(!note.contains("1,2"));
        assert!(keep_in(&home, &home).is_err());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn kinds_and_sizes_read_naturally() {
        assert_eq!(kind(Path::new("a/Shot.PNG")), "image");
        assert_eq!(kind(Path::new("main.rs")), "file");
        assert_eq!(size(2_500_000), "2.5 MB");
        assert_eq!(size(4_200), "4 KB");
    }
}
