//! The Settings window (⌘,): the few choices Gerb remembers, in one place.
//! Each control sends its action to the app delegate, which saves the
//! choice and updates the main window.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{sel, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

/// Token limits offered for a Second opinion and for a quick check, in
/// thousands.
pub const REVIEW_LIMITS: [u64; 3] = [50, 100, 200];
pub const CHECK_LIMITS: [u64; 3] = [30, 60, 120];

pub struct Settings {
    pub window: Retained<NSWindow>,
    web: Retained<NSButton>,
    own: Retained<NSButton>,
    review: Retained<NSPopUpButton>,
    check: Retained<NSPopUpButton>,
    attachments: Retained<NSTextField>,
    look: Retained<NSPopUpButton>,
}

/// Gerb's look: 0 light (the usual), 1 dark, 2 as the Mac is set.
pub fn look() -> isize {
    NSUserDefaults::standardUserDefaults().integerForKey(ns_string!("Appearance"))
}

/// Puts Gerb in its chosen look, light unless the person picked another.
pub fn apply_look(mtm: MainThreadMarker) {
    let name = match look() {
        1 => Some(unsafe { NSAppearanceNameDarkAqua }),
        2 => None,
        _ => Some(unsafe { NSAppearanceNameAqua }),
    };
    let appearance = name.and_then(NSAppearance::appearanceNamed);
    NSApplication::sharedApplication(mtm).setAppearance(appearance.as_deref());
}

/// A saved token limit, or the usual one.
pub fn limit(key: &str, usual: u64) -> u64 {
    let saved = NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(key));
    if saved > 0 {
        saved as u64
    } else {
        usual
    }
}

/// How many attached files Gerb keeps, and their size in bytes.
pub fn attachments_size() -> (usize, u64) {
    fn walk(dir: &std::path::Path, count: &mut usize, bytes: &mut u64) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, count, bytes);
            } else if let Ok(meta) = entry.metadata() {
                *count += 1;
                *bytes += meta.len();
            }
        }
    }
    let (mut count, mut bytes) = (0, 0);
    walk(&crate::attach::dir(), &mut count, &mut bytes);
    (count, bytes)
}

impl Settings {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Settings {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(460.0, 260.0)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Gerb Settings"));

        let web = unsafe {
            NSButton::checkboxWithTitle_target_action(
                ns_string!("Let models search the web"),
                Some(target),
                Some(sel!(settingWeb:)),
                mtm,
            )
        };
        let own = unsafe {
            NSButton::checkboxWithTitle_target_action(
                ns_string!("Claude and ChatGPT work through Gerb's tools"),
                Some(target),
                Some(sel!(settingOwnTools:)),
                mtm,
            )
        };
        let review = popup(
            mtm,
            &REVIEW_LIMITS.map(|k| (format!("{k}k tokens"), k as isize)),
            target,
            sel!(settingReviewLimit:),
        );
        let check = popup(
            mtm,
            &CHECK_LIMITS.map(|k| (format!("{k}k tokens"), k as isize)),
            target,
            sel!(settingCheckLimit:),
        );
        let look = popup(
            mtm,
            &[("Light", 0), ("Dark", 1), ("Match the Mac", 2)],
            target,
            sel!(settingLook:),
        );
        let attachments = NSTextField::labelWithString(ns_string!(""), mtm);
        attachments.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let clear = button(mtm, "Move to Trash", target, sel!(clearAttachments:));
        let show = button(mtm, "Show in Finder", target, sel!(showData:));
        let memory = button(mtm, "Show Memory…", target, sel!(showMemory:));
        let providers = button(mtm, "Show Providers…", target, sel!(showProviders:));

        let files = NSStackView::new(mtm);
        files.setSpacing(8.0);
        files.addArrangedSubview(&attachments);
        files.addArrangedSubview(&clear);

        let rows: [(&str, Vec<&NSView>); 9] = [
            ("Appearance:", vec![&look]),
            ("Models:", vec![&providers]),
            ("Web search:", vec![&web]),
            ("Tools:", vec![&own]),
            ("Second opinion limit:", vec![&review]),
            ("Quick check limit:", vec![&check]),
            ("Attachments:", vec![&files]),
            ("Chats:", vec![&show]),
            ("Memory:", vec![&memory]),
        ];
        let grid = NSGridView::new(mtm);
        grid.setRowSpacing(12.0);
        grid.setColumnSpacing(10.0);
        for (title, views) in rows {
            let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
            let mut cells: Vec<&NSView> = vec![&label];
            cells.extend(views);
            let array = NSArray::from_slice(&cells);
            grid.addRowWithViews(&array);
        }
        grid.columnAtIndex(0)
            .setXPlacement(NSGridCellPlacement::Trailing);
        grid.setTranslatesAutoresizingMaskIntoConstraints(false);
        let content = window.contentView().unwrap();
        content.addSubview(&grid);
        grid.centerXAnchor()
            .constraintEqualToAnchor(&content.centerXAnchor())
            .setActive(true);
        grid.topAnchor()
            .constraintEqualToAnchor_constant(&content.topAnchor(), 24.0)
            .setActive(true);
        grid.bottomAnchor()
            .constraintEqualToAnchor_constant(&content.bottomAnchor(), -24.0)
            .setActive(true);

        Settings {
            window,
            web,
            own,
            review,
            check,
            attachments,
            look,
        }
    }

    /// Shows the window with every control as the choices stand now.
    pub fn show(&self, web: bool) {
        self.web.setState(if web {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.own.setState(
            if NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("BuiltInTools")) {
                NSControlStateValueOff
            } else {
                NSControlStateValueOn
            },
        );
        self.look.selectItemWithTag(look());
        let review = limit("ReviewLimit", crate::picker::REVIEW_BUDGET) / 1000;
        self.review.selectItemWithTag(review as isize);
        let check = limit("CheckLimit", crate::picker::CHECK_BUDGET) / 1000;
        self.check.selectItemWithTag(check as isize);
        self.refresh();
        if !self.window.isVisible() {
            self.window.center();
        }
        self.window.makeKeyAndOrderFront(None);
    }

    /// The attachments line, after they change.
    pub fn refresh(&self) {
        let (count, bytes) = attachments_size();
        let words = match count {
            0 => "None kept".to_string(),
            1 => format!("1 file, {}", crate::attach::size(bytes)),
            n => format!("{n} files, {}", crate::attach::size(bytes)),
        };
        self.attachments.setStringValue(&NSString::from_str(&words));
    }
}

fn popup(
    mtm: MainThreadMarker,
    items: &[(impl AsRef<str>, isize)],
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::new(mtm);
    for (title, tag) in items {
        popup.addItemWithTitle(&NSString::from_str(title.as_ref()));
        if let Some(item) = popup.lastItem() {
            item.setTag(*tag);
        }
    }
    unsafe {
        popup.setTarget(Some(target));
        popup.setAction(Some(action));
    }
    popup
}

fn button(
    mtm: MainThreadMarker,
    title: &str,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    button.setBezelStyle(NSBezelStyle::Push);
    button
}

/// The messages sent before, oldest first, for Up and Down in the message
/// box. Kept across launches; at most this many.
const HISTORY_KEEP: usize = 100;
const HISTORY_KEY: &str = "PromptHistory";

pub fn history() -> Vec<String> {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults
        .stringArrayForKey(&NSString::from_str(HISTORY_KEY))
        .map(|list| list.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

pub fn remember(message: &str) {
    let mut list = history();
    remember_in(&mut list, message);
    let strings: Vec<Retained<NSString>> = list.iter().map(|s| NSString::from_str(s)).collect();
    let array = NSArray::from_retained_slice(&strings);
    let defaults = NSUserDefaults::standardUserDefaults();
    unsafe { defaults.setObject_forKey(Some(&array), &NSString::from_str(HISTORY_KEY)) };
}

/// Adds a message at the end, once: sending one again moves it to the end.
fn remember_in(list: &mut Vec<String>, message: &str) {
    list.retain(|m| m != message);
    list.push(message.to_string());
    if list.len() > HISTORY_KEEP {
        list.drain(..list.len() - HISTORY_KEEP);
    }
}

/// Where Up or Down goes from `at` (None: the person's own unsent words),
/// in a history of `len` messages.
pub fn history_step(at: Option<usize>, up: bool, len: usize) -> Option<Option<usize>> {
    match (at, up) {
        (_, _) if len == 0 => None,
        (None, true) => Some(Some(len - 1)),
        (Some(0), true) => None,
        (Some(n), true) => Some(Some(n - 1)),
        (None, false) => None,
        (Some(n), false) if n + 1 >= len => Some(None),
        (Some(n), false) => Some(Some(n + 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_each_message_once_and_walks_both_ways() {
        let mut list = vec!["a".to_string(), "b".to_string()];
        remember_in(&mut list, "a");
        assert_eq!(list, vec!["b", "a"]);
        assert_eq!(history_step(None, true, 2), Some(Some(1)));
        assert_eq!(history_step(Some(1), true, 2), Some(Some(0)));
        assert_eq!(history_step(Some(0), true, 2), None);
        assert_eq!(history_step(Some(0), false, 2), Some(Some(1)));
        assert_eq!(history_step(Some(1), false, 2), Some(None));
        assert_eq!(history_step(None, false, 2), None);
        assert_eq!(history_step(None, true, 0), None);
    }
}
