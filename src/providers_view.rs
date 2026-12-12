//! The Providers window: where the models' brains come from. Gerb is the
//! harness (tools, approvals, memory, checkpoints); each provider only
//! answers. Claude and ChatGPT run on the person's own plans through the
//! official Claude Code and Codex, which keep the sign-in themselves; local
//! models run through Ollama.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{sel, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::cli::Agent;

/// A check running off the main thread: what it found, and whether it
/// followed a sign-in.
pub type Checking = std::sync::mpsc::Receiver<([Status; 3], bool)>;

/// What Gerb found for one provider.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Checking,
    /// Installed and signed in; the words say how many models.
    Ready(String),
    /// Installed, not signed in.
    SignedOut,
    /// Not installed.
    Missing,
}

/// Each provider's status, worked out off the main thread (each check runs
/// the agent's own status command).
pub fn check() -> [Status; 3] {
    let plan = |agent: Agent| {
        if crate::cli::find(agent).is_none() {
            Status::Missing
        } else if crate::cli::ready(agent).is_err() {
            Status::SignedOut
        } else {
            let n = crate::cli::models(agent).len();
            Status::Ready(match n {
                0 => "Signed in".to_string(),
                1 => "Signed in · 1 model".to_string(),
                n => format!("Signed in · {n} models"),
            })
        }
    };
    let local = match crate::ollama::installed().len() {
        0 if std::path::Path::new("/Applications/Ollama.app").exists() => Status::SignedOut,
        0 => Status::Missing,
        1 => Status::Ready("Running · 1 model".to_string()),
        n => Status::Ready(format!("Running · {n} models")),
    };
    [plan(Agent::Claude), plan(Agent::Codex), local]
}

pub struct ProvidersWindow {
    pub window: Retained<NSWindow>,
    rows: Vec<(Retained<NSTextField>, Retained<NSButton>)>,
}

/// (name, what it is, where to get it)
const PROVIDERS: [(&str, &str, &str); 3] = [
    (
        "Claude",
        "Your Claude plan, through the official Claude Code. Sign-in stays with Claude.",
        "https://claude.com/download",
    ),
    (
        "ChatGPT",
        "Your ChatGPT plan, through the official Codex. Sign-in stays with OpenAI.",
        "https://chatgpt.com/download",
    ),
    (
        "Models on this Mac",
        "Free and private, through Ollama. Also what Gerb Memory learns with.",
        "https://ollama.com/download",
    ),
];

impl ProvidersWindow {
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> ProvidersWindow {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(520.0, 300.0)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Providers"));
        let content = window.contentView().expect("a content view");
        let list = NSStackView::new(mtm);
        list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        list.setAlignment(NSLayoutAttribute::Leading);
        list.setSpacing(18.0);
        list.setTranslatesAutoresizingMaskIntoConstraints(false);
        let intro = NSTextField::wrappingLabelWithString(
            ns_string!(
                "Gerb is the harness: its own tools, approvals, memory and checkpoints. A \
                 provider is only the brain that answers."
            ),
            mtm,
        );
        intro.setTextColor(Some(&NSColor::secondaryLabelColor()));
        list.addArrangedSubview(&intro);
        let mut rows = Vec::new();
        for (i, (name, about, _)) in PROVIDERS.iter().enumerate() {
            let title = NSTextField::labelWithString(&NSString::from_str(name), mtm);
            title.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
            let detail = NSTextField::wrappingLabelWithString(&NSString::from_str(about), mtm);
            detail.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let status = NSTextField::labelWithString(ns_string!("Checking…"), mtm);
            status.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            let words = NSStackView::new(mtm);
            words.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            words.setAlignment(NSLayoutAttribute::Leading);
            words.setSpacing(2.0);
            words.addArrangedSubview(&title);
            words.addArrangedSubview(&detail);
            words.addArrangedSubview(&status);
            words.setHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
            detail.setContentCompressionResistancePriority_forOrientation(
                250.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    ns_string!("Sign in"),
                    Some(target),
                    Some(sel!(providerAction:)),
                    mtm,
                )
            };
            button.setBezelStyle(NSBezelStyle::Push);
            button.setTag(i as isize);
            button.setHidden(true);
            let row = NSStackView::new(mtm);
            row.setSpacing(12.0);
            row.setAlignment(NSLayoutAttribute::CenterY);
            row.addArrangedSubview(&words);
            row.addArrangedSubview(&button);
            list.addArrangedSubview(&row);
            row.widthAnchor()
                .constraintEqualToAnchor(&list.widthAnchor())
                .setActive(true);
            rows.push((status, button));
        }
        content.addSubview(&list);
        let pin = |a: Retained<NSLayoutConstraint>| a.setActive(true);
        pin(list
            .topAnchor()
            .constraintEqualToAnchor_constant(&content.topAnchor(), 20.0));
        pin(list
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&content.leadingAnchor(), 20.0));
        pin(list
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&content.trailingAnchor(), -20.0));
        pin(list
            .bottomAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&content.bottomAnchor(), -20.0));
        intro
            .widthAnchor()
            .constraintEqualToAnchor(&list.widthAnchor())
            .setActive(true);
        ProvidersWindow { window, rows }
    }

    pub fn show(&self) {
        if !self.window.isVisible() {
            self.window.center();
        }
        self.window.makeKeyAndOrderFront(None);
    }

    /// Shows what a check found: the status and the one thing to do next.
    pub fn update(&self, found: &[Status; 3]) {
        for (i, (status, button)) in self.rows.iter().enumerate() {
            let (words, action) = match &found[i] {
                Status::Checking => ("Checking…".to_string(), None),
                Status::Ready(words) => (words.clone(), None),
                Status::SignedOut if i == 2 => {
                    ("Installed, not running".to_string(), Some("Open Ollama"))
                }
                Status::SignedOut => ("Not signed in".to_string(), Some("Sign in")),
                Status::Missing => ("Not installed".to_string(), Some("Get it")),
            };
            status.setStringValue(&NSString::from_str(&words));
            let color = if matches!(found[i], Status::Ready(_)) {
                NSColor::systemGreenColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            status.setTextColor(Some(&color));
            match action {
                Some(title) => {
                    button.setTitle(&NSString::from_str(title));
                    button.setHidden(false);
                }
                None => button.setHidden(true),
            }
        }
    }

    /// Where to get a provider, by its row.
    pub fn download(row: usize) -> &'static str {
        PROVIDERS[row.min(2)].2
    }
}
