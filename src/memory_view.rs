//! The Memory window: every note Gerb Memory keeps, newest first, with
//! where it came from and a button to forget it.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

define_class!(
    // SAFETY: NSView allows subclassing and `Flipped` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    struct Flipped;

    impl Flipped {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

pub struct MemoryWindow {
    pub window: Retained<NSWindow>,
    list: Retained<NSStackView>,
    summary: Retained<NSTextField>,
}

impl MemoryWindow {
    pub fn new(mtm: MainThreadMarker) -> MemoryWindow {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(560.0, 520.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Gerb Memory"));
        let content = window.contentView().expect("a content view");

        let summary = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
        summary.setTextColor(Some(&NSColor::secondaryLabelColor()));
        summary.setTranslatesAutoresizingMaskIntoConstraints(false);
        content.addSubview(&summary);

        let list = NSStackView::new(mtm);
        list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        list.setAlignment(NSLayoutAttribute::Leading);
        list.setSpacing(10.0);
        list.setTranslatesAutoresizingMaskIntoConstraints(false);
        // Flipped, so the list starts at the top of the scroll view.
        let holder: Retained<Flipped> = unsafe { msg_send![Flipped::alloc(mtm), init] };
        holder.setTranslatesAutoresizingMaskIntoConstraints(false);
        holder.addSubview(&list);
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        scroll.setDocumentView(Some(&holder));
        content.addSubview(&scroll);

        let pin = |a: Retained<NSLayoutConstraint>| a.setActive(true);
        pin(summary
            .topAnchor()
            .constraintEqualToAnchor_constant(&content.topAnchor(), 16.0));
        pin(summary
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&content.leadingAnchor(), 20.0));
        pin(summary
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&content.trailingAnchor(), -20.0));
        pin(scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&summary.bottomAnchor(), 12.0));
        pin(scroll
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&content.leadingAnchor(), 20.0));
        pin(scroll
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&content.trailingAnchor(), -12.0));
        pin(scroll
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&content.bottomAnchor(), -16.0));
        let clip = scroll.contentView();
        pin(holder
            .leadingAnchor()
            .constraintEqualToAnchor(&clip.leadingAnchor()));
        pin(holder
            .trailingAnchor()
            .constraintEqualToAnchor(&clip.trailingAnchor()));
        pin(holder
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor()));
        pin(list
            .leadingAnchor()
            .constraintEqualToAnchor(&holder.leadingAnchor()));
        pin(list
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&holder.trailingAnchor(), -8.0));
        pin(list
            .topAnchor()
            .constraintEqualToAnchor(&holder.topAnchor()));
        pin(list
            .bottomAnchor()
            .constraintEqualToAnchor(&holder.bottomAnchor()));

        MemoryWindow {
            window,
            list,
            summary,
        }
    }

    /// Fills the list from the notes file and brings the window forward.
    pub fn show(&self, target: &AnyObject) {
        self.reload(target);
        if !self.window.isVisible() {
            self.window.center();
        }
        self.window.makeKeyAndOrderFront(None);
    }

    pub fn reload(&self, target: &AnyObject) {
        let mtm = self.window.mtm();
        for view in self.list.arrangedSubviews().iter() {
            self.list.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        let mut notes = crate::memory::file()
            .map(|path| crate::memory::load(&path))
            .unwrap_or_default();
        notes.sort_by_key(|n| std::cmp::Reverse(n.made));
        let words = match notes.len() {
            0 => "No notes yet. When you tell any model something lasting, such as \
                  \"I use pnpm\" or a rule for a project, Gerb keeps it here for every \
                  model."
                .to_string(),
            1 => "1 note, shared by every model.".to_string(),
            n => format!("{n} notes, shared by every model. Newest first."),
        };
        self.summary.setStringValue(&NSString::from_str(&words));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        for note in notes {
            let whose = match note.scope.strip_prefix("project:") {
                Some(project) => {
                    let name = project.rsplit('/').next().unwrap_or(project);
                    format!("Project {name}")
                }
                None => "About you".to_string(),
            };
            let detail = format!(
                "{whose} · {} · {}",
                crate::memory::age(note.made, now),
                match note.used {
                    0 => "not used yet".to_string(),
                    1 => "given to a model once".to_string(),
                    n => format!("given to a model {n} times"),
                }
            );
            let text = NSTextField::wrappingLabelWithString(&NSString::from_str(&note.text), mtm);
            text.setSelectable(true);
            let meta = NSTextField::labelWithString(&NSString::from_str(&detail), mtm);
            meta.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            meta.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let words = NSStackView::new(mtm);
            words.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            words.setAlignment(NSLayoutAttribute::Leading);
            words.setSpacing(2.0);
            words.addArrangedSubview(&text);
            words.addArrangedSubview(&meta);
            text.setContentCompressionResistancePriority_forOrientation(
                250.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let forget = unsafe {
                NSButton::buttonWithTitle_target_action(
                    ns_string!("Forget"),
                    Some(target),
                    Some(sel!(forgetNote:)),
                    mtm,
                )
            };
            forget.setBezelStyle(NSBezelStyle::Push);
            forget.setControlSize(NSControlSize::Small);
            forget.setTag(note.id as isize);
            forget.setToolTip(Some(&NSString::from_str(&format!(
                "From: \u{201c}{}\u{201d}",
                note.quote
            ))));
            // The words take the room, so every Forget lines up on the right.
            words.setHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
            forget.setContentHuggingPriority_forOrientation(
                750.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let row = NSStackView::new(mtm);
            row.setSpacing(12.0);
            row.setAlignment(NSLayoutAttribute::Top);
            row.setDistribution(NSStackViewDistribution::Fill);
            row.addArrangedSubview(&words);
            row.addArrangedSubview(&forget);
            self.list.addArrangedSubview(&row);
            row.widthAnchor()
                .constraintEqualToAnchor(&self.list.widthAnchor())
                .setActive(true);
        }
    }
}
