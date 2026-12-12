//! The command menu (⌘K): type a few letters to find any command, model or
//! chat, then Return. Arrow keys move, Escape closes. The window's delegate
//! feeds it the typing and runs what is picked.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{sel, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

/// What a row does when picked.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    NewChat,
    OpenFolder,
    Settings,
    Memory,
    Providers,
    Background,
    BringIn,
    Discard,
    Web,
    Compare,
    Attach,
    Git,
    Checkpoints,
    Model(usize),
    Chat(u64),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    /// Smaller words on the right: a shortcut, a provider, a folder.
    pub detail: String,
    pub action: Action,
}

/// The items that match what is typed, best first: every word typed must
/// appear in the title or detail; titles that start with it come first.
pub fn matches(items: &[Item], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut found: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(n, item)| {
            let title = item.title.to_lowercase();
            let all = format!("{title} {}", item.detail.to_lowercase());
            if !words.iter().all(|w| all.contains(w.as_str())) {
                return None;
            }
            let rank = match words.first() {
                None => 1,
                Some(first) if title.starts_with(first.as_str()) => 0,
                Some(first) if title.contains(&format!(" {first}")) => 1,
                Some(_) => 2,
            };
            Some((rank, n))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, n)| n).collect()
}

/// At most this many rows show; typing narrows the rest.
const ROWS: usize = 10;
const WIDTH: f64 = 520.0;

pub struct Palette {
    pub panel: Retained<NSPanel>,
    pub field: Retained<NSSearchField>,
    list: Retained<NSStackView>,
    items: Vec<Item>,
    shown: Vec<usize>,
    selected: usize,
}

impl Palette {
    /// `delegate` hears the typing and keys; rows send `paletteRun:` to it
    /// with their place in the list as the tag.
    pub fn new(
        mtm: MainThreadMarker,
        delegate: &(impl NSSearchFieldDelegate + NSWindowDelegate + objc2::Message),
    ) -> Palette {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, 60.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        );
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setTitlebarAppearsTransparent(true);
        panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        panel.setMovable(false);
        // It closes when it loses the keyboard instead, so Gerb is the same
        // when the person comes back.
        panel.setHidesOnDeactivate(false);
        for button in [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ] {
            if let Some(b) = panel.standardWindowButton(button) {
                b.setHidden(true);
            }
        }
        panel.setDelegate(Some(ProtocolObject::from_ref(delegate)));

        let field = NSSearchField::new(mtm);
        field.setPlaceholderString(Some(ns_string!("Type a command, a model or a chat")));
        field.setFont(Some(&NSFont::systemFontOfSize(15.0)));
        field.setFocusRingType(NSFocusRingType::None);
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(delegate))) };

        let list = NSStackView::new(mtm);
        list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        list.setAlignment(NSLayoutAttribute::Leading);
        list.setSpacing(0.0);

        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(8.0);
        stack.setEdgeInsets(NSEdgeInsets {
            top: 14.0,
            left: 12.0,
            bottom: 10.0,
            right: 12.0,
        });
        stack.addArrangedSubview(&field);
        stack.addArrangedSubview(&list);
        for view in [&*field as &NSView, &list] {
            view.widthAnchor()
                .constraintEqualToConstant(WIDTH - 24.0)
                .setActive(true);
        }
        panel.setContentView(Some(&stack));
        Palette {
            panel,
            field,
            list,
            items: Vec::new(),
            shown: Vec::new(),
            selected: 0,
        }
    }

    /// Opens over `window`, near its top, with these items and nothing typed.
    pub fn open(&mut self, window: &NSWindow, items: Vec<Item>, target: &AnyObject) {
        self.items = items;
        self.field.setStringValue(ns_string!(""));
        self.filter("", target);
        let frame = window.frame();
        let top = NSPoint::new(
            frame.origin.x + (frame.size.width - WIDTH) / 2.0,
            frame.origin.y + frame.size.height - 90.0,
        );
        self.panel.setFrameTopLeftPoint(top);
        self.panel.makeKeyAndOrderFront(None);
        self.panel.makeFirstResponder(Some(&self.field));
    }

    pub fn close(&self) {
        self.panel.orderOut(None);
    }

    /// Shows the rows that match what is typed.
    pub fn filter(&mut self, query: &str, target: &AnyObject) {
        self.shown = matches(&self.items, query);
        self.selected = 0;
        self.draw(target);
    }

    /// Up (-1) or down (1).
    pub fn step(&mut self, by: isize, target: &AnyObject) {
        let count = self.shown.len().min(ROWS);
        if count == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(count as isize) as usize;
        self.draw(target);
    }

    /// The action of the selected row, or of the row with this tag.
    pub fn action(&self, row: Option<usize>) -> Option<Action> {
        let at = row.unwrap_or(self.selected);
        self.shown
            .get(at)
            .and_then(|&n| self.items.get(n))
            .map(|item| item.action.clone())
    }

    fn draw(&self, target: &AnyObject) {
        let mtm = self.panel.mtm();
        for old in self.list.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        for (row, &n) in self.shown.iter().take(ROWS).enumerate() {
            let item = &self.items[n];
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(&item.title),
                    Some(target),
                    Some(sel!(paletteRun:)),
                    mtm,
                )
            };
            button.setBordered(false);
            button.setAlignment(NSTextAlignment::Left);
            button.setFont(Some(&NSFont::systemFontOfSize(13.0)));
            button.setTag(row as isize);
            button.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let detail = NSTextField::labelWithString(&NSString::from_str(&item.detail), mtm);
            detail.setFont(Some(&NSFont::systemFontOfSize(11.5)));
            detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
            detail.setContentCompressionResistancePriority_forOrientation(
                760.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let inner = NSStackView::new(mtm);
            inner.setEdgeInsets(NSEdgeInsets {
                top: 5.0,
                left: 8.0,
                bottom: 5.0,
                right: 8.0,
            });
            // The title takes the room, pushing the detail to the right.
            button.setContentHuggingPriority_forOrientation(
                1.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            inner.addArrangedSubview(&button);
            inner.addArrangedSubview(&detail);
            // The selected row sits on a soft accent band.
            let line = NSBox::new(mtm);
            line.setBoxType(NSBoxType::Custom);
            line.setTitlePosition(NSTitlePosition::NoTitle);
            line.setBorderWidth(0.0);
            line.setCornerRadius(6.0);
            line.setContentViewMargins(NSSize::new(0.0, 0.0));
            let fill = if row == self.selected {
                NSColor::controlAccentColor().colorWithAlphaComponent(0.25)
            } else {
                NSColor::clearColor()
            };
            line.setFillColor(&fill);
            line.setContentView(Some(&inner));
            self.list.addArrangedSubview(&line);
            line.widthAnchor()
                .constraintEqualToAnchor(&self.list.widthAnchor())
                .setActive(true);
        }
        if self.shown.is_empty() {
            let none = NSTextField::labelWithString(ns_string!("Nothing matches"), mtm);
            none.setTextColor(Some(&NSColor::secondaryLabelColor()));
            self.list.addArrangedSubview(&none);
        }
        // The panel grows and shrinks with the list, keeping its top.
        let rows = self.shown.len().clamp(1, ROWS) as f64;
        let height = 14.0 + 24.0 + 8.0 + rows * 27.0 + 12.0;
        let mut frame = self.panel.frame();
        let top = frame.origin.y + frame.size.height;
        frame.size.height = height;
        frame.origin.y = top - height;
        self.panel.setFrame_display(frame, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str, detail: &str) -> Item {
        Item {
            title: title.into(),
            detail: detail.into(),
            action: Action::NewChat,
        }
    }

    #[test]
    fn typing_narrows_and_ranks_by_the_title() {
        let items = vec![
            item("Use Sonnet 5.5", "Claude"),
            item("New chat", "⌘N"),
            item("Go to: fix the new parser", "demo"),
            item("Settings", "⌘,"),
        ];
        assert_eq!(matches(&items, ""), vec![0, 1, 2, 3]);
        assert_eq!(matches(&items, "new"), vec![1, 2]);
        assert_eq!(matches(&items, "claude"), vec![0]);
        assert_eq!(matches(&items, "go parser"), vec![2]);
        assert!(matches(&items, "zzz").is_empty());
    }
}
