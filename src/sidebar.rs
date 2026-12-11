//! What the sidebar lists: chats grouped under the folder they work in.
//! A folder is a project. The project with the newest chat comes first, and
//! inside a project the newest chat comes first. Also the row view that
//! shows its buttons only while the pointer is over it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

#[derive(Clone, Debug, PartialEq)]
pub enum SideRow {
    /// A section's name, "Pinned", "Chats" or "Projects".
    Heading(&'static str),
    /// A heading for every chat in this folder.
    Project(PathBuf),
    Chat(u64),
    /// "Show N more" under a long group: the plain chats (None) or a
    /// project's, and how many are folded away.
    More(Option<PathBuf>, usize),
}

/// How many chats a group shows before "Show more".
pub const SHOWN: usize = 6;

/// What the sidebar should list beyond the chats themselves: the pinned
/// chats, in the order they were pinned; the groups opened with "Show
/// more"; and the open chat, which is never folded away.
pub struct Arrange<'a> {
    pub pinned: &'a [u64],
    pub opened: &'a [Option<PathBuf>],
    pub open_chat: u64,
}

/// The rows with pinned chats on top and long groups folded. A search
/// lists every match, unfolded.
pub fn arrange(chats: &[(u64, Option<&Path>, &str)], search: &str, how: &Arrange) -> Vec<SideRow> {
    let searching = !search.trim().is_empty();
    let pinned: Vec<u64> = how
        .pinned
        .iter()
        .copied()
        .filter(|id| chats.iter().any(|(c, _, _)| c == id))
        .collect();
    let rest: Vec<(u64, Option<&Path>, &str)> = chats
        .iter()
        .copied()
        .filter(|(id, _, _)| searching || !pinned.contains(id))
        .collect();
    let mut rows = Vec::new();
    if !searching && !pinned.is_empty() {
        rows.push(SideRow::Heading("Pinned"));
        rows.extend(pinned.iter().map(|id| SideRow::Chat(*id)));
    }
    // Folds each group after SHOWN chats, keeping the open one.
    let mut group: Option<Option<PathBuf>> = None;
    let mut seen = 0;
    let mut hidden = 0;
    let flush = |rows: &mut Vec<SideRow>, group: &Option<Option<PathBuf>>, hidden: usize| {
        if let (Some(key), true) = (group, hidden > 0) {
            rows.push(SideRow::More(key.clone(), hidden));
        }
    };
    for row in side_rows(&rest, search) {
        match &row {
            SideRow::Chat(id) => {
                let key = group.clone().flatten();
                let open = searching || how.opened.contains(&key) || *id == how.open_chat;
                if seen < SHOWN || open {
                    seen += 1;
                    rows.push(row);
                } else {
                    hidden += 1;
                }
            }
            SideRow::Heading(name) if *name == "Chats" => {
                flush(&mut rows, &group, hidden);
                group = Some(None);
                (seen, hidden) = (0, 0);
                rows.push(row);
            }
            SideRow::Project(folder) => {
                flush(&mut rows, &group, hidden);
                group = Some(Some(folder.clone()));
                (seen, hidden) = (0, 0);
                rows.push(row);
            }
            _ => {
                flush(&mut rows, &group, hidden);
                group = None;
                (seen, hidden) = (0, 0);
                rows.push(row);
            }
        }
    }
    flush(&mut rows, &group, hidden);
    rows
}

/// `chats` is newest first, each with its id, folder (if any) and title.
/// Chats with a folder are grouped under "Projects"; chats without one
/// are plain conversations, listed under "Chats". With a search typed, only
/// chats whose title or project matches are listed.
pub fn side_rows(chats: &[(u64, Option<&Path>, &str)], search: &str) -> Vec<SideRow> {
    let search = search.trim().to_lowercase();
    let matches = |folder: Option<&Path>, title: &str| {
        search.is_empty()
            || title.to_lowercase().contains(&search)
            || folder.is_some_and(|f| project_name(f).to_lowercase().contains(&search))
    };
    let mut folders: Vec<&Path> = Vec::new();
    for (_, folder, _) in chats {
        if let Some(folder) = folder {
            if !folders.contains(folder) {
                folders.push(folder);
            }
        }
    }
    // Plain chats first, then projects.
    let mut rows = Vec::new();
    let loose: Vec<SideRow> = chats
        .iter()
        .filter(|(_, f, title)| f.is_none() && matches(None, title))
        .map(|(id, _, _)| SideRow::Chat(*id))
        .collect();
    if !loose.is_empty() {
        rows.push(SideRow::Heading("Chats"));
        rows.extend(loose);
    }
    let mut heading = false;
    for folder in folders {
        let mine: Vec<SideRow> = chats
            .iter()
            .filter(|(_, f, title)| *f == Some(folder) && matches(*f, title))
            .map(|(id, _, _)| SideRow::Chat(*id))
            .collect();
        if !mine.is_empty() {
            if !heading {
                rows.push(SideRow::Heading("Projects"));
                heading = true;
            }
            rows.push(SideRow::Project(folder.to_path_buf()));
            rows.extend(mine);
        }
    }
    rows
}

/// A folder's own name, as the sidebar and the message box show it.
pub fn project_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".into())
}

/// Each project gets a colored dot. The color comes from the folder's
/// path, so a project keeps its color from one launch to the next.
pub fn project_hue(folder: &Path) -> usize {
    // FNV-1a: small, and stable across Rust versions, unlike `Hash`.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in folder.as_os_str().as_encoded_bytes() {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }
    hash as usize % HUES
}

pub const HUES: usize = 6;

pub fn hue_color(hue: usize) -> Retained<NSColor> {
    match hue % HUES {
        0 => NSColor::systemBlueColor(),
        1 => NSColor::systemGreenColor(),
        2 => NSColor::systemPurpleColor(),
        3 => NSColor::systemYellowColor(),
        4 => NSColor::systemPinkColor(),
        _ => NSColor::systemTealColor(),
    }
}

/// A small filled circle.
pub fn dot(mtm: MainThreadMarker, color: &NSColor, size: f64) -> Retained<NSView> {
    let dot = NSBox::new(mtm);
    dot.setBoxType(NSBoxType::Custom);
    dot.setTitlePosition(NSTitlePosition::NoTitle);
    dot.setBorderWidth(0.0);
    dot.setCornerRadius(size / 2.0);
    dot.setFillColor(color);
    dot.setTranslatesAutoresizingMaskIntoConstraints(false);
    dot.widthAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);
    dot.heightAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);
    Retained::into_super(dot)
}

pub struct HoverIvars {
    /// Shown while the pointer is over the row, or while pinned.
    reveal: RefCell<Vec<Retained<NSView>>>,
    /// Shown the rest of the time, such as a project's chat count.
    rest: RefCell<Vec<Retained<NSView>>>,
    pinned: Cell<bool>,
    inside: Cell<bool>,
}

define_class!(
    /// A sidebar row whose buttons fade in under the pointer. They stay
    /// clickable and readable by VoiceOver while faded out.
    // SAFETY: NSTableCellView allows subclassing and `HoverCell` has no `Drop`.
    #[unsafe(super(NSTableCellView, NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HoverIvars]
    pub struct HoverCell;

    impl HoverCell {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().inside.set(true);
            self.update();
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().inside.set(false);
            self.update();
        }
    }
);

impl HoverCell {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HoverIvars {
            reveal: RefCell::new(Vec::new()),
            rest: RefCell::new(Vec::new()),
            pinned: Cell::new(false),
            inside: Cell::new(false),
        });
        let cell: Retained<Self> = unsafe { msg_send![super(this), init] };
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&cell),
                None,
            )
        };
        cell.addTrackingArea(&area);
        cell
    }

    pub fn reveal(&self, view: &NSView) {
        self.ivars().reveal.borrow_mut().push(view.into());
        self.update();
    }

    pub fn rest(&self, view: &NSView) {
        self.ivars().rest.borrow_mut().push(view.into());
        self.update();
    }

    pub fn set_pinned(&self, pinned: bool) {
        self.ivars().pinned.set(pinned);
        self.update();
    }

    fn update(&self) {
        let ivars = self.ivars();
        let open = ivars.inside.get() || ivars.pinned.get();
        for view in ivars.reveal.borrow().iter() {
            view.setAlphaValue(if open { 1.0 } else { 0.0 });
        }
        for view in ivars.rest.borrow().iter() {
            view.setAlphaValue(if ivars.inside.get() { 0.0 } else { 1.0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_chats_go_on_top_and_long_groups_fold() {
        let chats: Vec<(u64, Option<&Path>, &str)> =
            (1..=9).rev().map(|id| (id, None, "chat")).collect();
        let how = Arrange {
            pinned: &[4],
            opened: &[],
            open_chat: 1,
        };
        let rows = arrange(&chats, "", &how);
        assert_eq!(rows[0], SideRow::Heading("Pinned"));
        assert_eq!(rows[1], SideRow::Chat(4));
        assert_eq!(rows[2], SideRow::Heading("Chats"));
        // 9, 8, 7, 6, 5, 3 shown; 2 folded; 1 is open, so it stays.
        let shown: Vec<_> = rows[3..].to_vec();
        assert_eq!(shown.last(), Some(&SideRow::More(None, 1)));
        assert!(shown.contains(&SideRow::Chat(1)));
        assert!(!shown.contains(&SideRow::Chat(2)));
        let opened = arrange(
            &chats,
            "",
            &Arrange {
                opened: &[None],
                ..how
            },
        );
        assert!(opened.contains(&SideRow::Chat(2)));
        assert!(!opened.iter().any(|r| matches!(r, SideRow::More(..))));
    }

    #[test]
    fn chats_are_grouped_by_folder_newest_first() {
        let (a, b) = (Path::new("/work/a"), Path::new("/work/b"));
        let rows = side_rows(
            &[(3, Some(b), "x"), (2, Some(a), "y"), (1, Some(b), "z")],
            "",
        );
        assert_eq!(
            rows,
            vec![
                SideRow::Heading("Projects"),
                SideRow::Project(b.into()),
                SideRow::Chat(3),
                SideRow::Chat(1),
                SideRow::Project(a.into()),
                SideRow::Chat(2),
            ]
        );
        assert_eq!(project_name(a), "a");
        assert!(side_rows(&[], "").is_empty());
    }

    #[test]
    fn search_keeps_matching_chats_and_their_projects() {
        let (site, notes) = (Path::new("/work/site"), Path::new("/work/notes"));
        let chats = [
            (3, Some(site), "Fix the header"),
            (2, Some(notes), "Plan"),
            (1, Some(site), "Deploy"),
        ];
        assert_eq!(
            side_rows(&chats, " HEADER "),
            vec![
                SideRow::Heading("Projects"),
                SideRow::Project(site.into()),
                SideRow::Chat(3)
            ]
        );
        // A project's name matches all of its chats.
        assert_eq!(
            side_rows(&chats, "notes"),
            vec![
                SideRow::Heading("Projects"),
                SideRow::Project(notes.into()),
                SideRow::Chat(2)
            ]
        );
        assert!(side_rows(&chats, "nothing").is_empty());
    }

    #[test]
    fn chats_without_a_folder_are_plain_chats() {
        let site = Path::new("/work/site");
        let rows = side_rows(
            &[
                (3, None, "Hello"),
                (2, Some(site), "Fix"),
                (1, None, "Plan"),
            ],
            "",
        );
        assert_eq!(
            rows,
            vec![
                SideRow::Heading("Chats"),
                SideRow::Chat(3),
                SideRow::Chat(1),
                SideRow::Heading("Projects"),
                SideRow::Project(site.into()),
                SideRow::Chat(2),
            ]
        );
        // With no folder anywhere, there is no Projects heading at all.
        assert_eq!(
            side_rows(&[(1, None, "New chat")], ""),
            vec![SideRow::Heading("Chats"), SideRow::Chat(1)]
        );
    }

    #[test]
    fn a_project_keeps_its_color() {
        let folder = Path::new("/work/site");
        assert_eq!(project_hue(folder), project_hue(folder));
        assert!(project_hue(folder) < HUES);
    }
}
