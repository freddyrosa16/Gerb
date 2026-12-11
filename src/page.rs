//! A page opened for the person to read, in a small browser window.
//!
//! Some sites refuse automated readers. Gerb does not get past that on its
//! own; instead the person opens the page here, as in Safari, passes any
//! check the site asks for, and can then hand the page to the model.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

use crate::ui::{add, text};

pub struct Page {
    pub window: Retained<NSWindow>,
    pub web: Retained<WKWebView>,
}

/// Reads the page as plain text: title, address, then the words.
pub const READ_PAGE: &str =
    "document.title + '\\n' + location.href + '\\n\\n' + (document.body ? document.body.innerText : '')";

/// The most of a page handed to the model.
const MOST: usize = 60_000;

impl Page {
    /// Opens `url` in its own window, with "Add to chat" calling `add_action`
    /// on `target`.
    pub fn open(mtm: MainThreadMarker, url: &str, target: &AnyObject, add_action: Sel) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1040.0, 780.0));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(&crate::search::short_address(url)));
        window.center();
        let content = window.contentView().unwrap();

        let note = text(
            mtm,
            "Pass any check the site asks for, then add the page to the chat.",
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
        );
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Add to chat"),
                Some(target),
                Some(add_action),
                mtm,
            )
        };
        button.setBezelStyle(NSBezelStyle::Push);
        button.setKeyEquivalent(ns_string!("\r"));
        let bar = NSStackView::new(mtm);
        bar.setSpacing(10.0);
        bar.setEdgeInsets(NSEdgeInsets {
            top: 8.0,
            left: 14.0,
            bottom: 8.0,
            right: 12.0,
        });
        bar.addArrangedSubview(&note);
        bar.addArrangedSubview(&button);
        note.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );

        let web = unsafe {
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                frame,
                &WKWebViewConfiguration::new(mtm),
            )
        };
        web.setTranslatesAutoresizingMaskIntoConstraints(false);
        add(&content, &bar);
        add(&content, &web);
        let pin = |a: &NSLayoutXAxisAnchor, b: &NSLayoutXAxisAnchor| {
            a.constraintEqualToAnchor(b).setActive(true)
        };
        pin(&bar.leadingAnchor(), &content.leadingAnchor());
        pin(&bar.trailingAnchor(), &content.trailingAnchor());
        pin(&web.leadingAnchor(), &content.leadingAnchor());
        pin(&web.trailingAnchor(), &content.trailingAnchor());
        bar.topAnchor()
            .constraintEqualToAnchor(&content.topAnchor())
            .setActive(true);
        web.topAnchor()
            .constraintEqualToAnchor(&bar.bottomAnchor())
            .setActive(true);
        web.bottomAnchor()
            .constraintEqualToAnchor(&content.bottomAnchor())
            .setActive(true);

        if let Some(address) = NSURL::URLWithString(&NSString::from_str(url)) {
            unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&address)) };
        }
        window.makeKeyAndOrderFront(None);
        Page { window, web }
    }
}

/// Where pages added to a chat are kept.
pub fn dir() -> PathBuf {
    crate::attach::dir()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        .join("Pages")
}

/// Saves a page's words as a text file named after its address, cut to a
/// size the model can take, and gives the file.
pub fn save(words: &str, dir: &Path) -> Option<PathBuf> {
    let mut lines = words.lines();
    let title = lines.next().unwrap_or("").trim().to_string();
    let address = lines.next().unwrap_or("").trim().to_string();
    let body: String = lines.collect::<Vec<_>>().join("\n");
    let body = body.trim();
    if body.is_empty() {
        return None;
    }
    let cut = body.chars().count() > MOST;
    let mut body: String = body.chars().take(MOST).collect();
    if cut {
        body.push_str("\n\n[The rest of the page was left out.]");
    }
    let name: String = crate::search::short_address(&address)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = if name.is_empty() {
        "page".to_string()
    } else {
        name
    };
    std::fs::create_dir_all(dir).ok()?;
    let file = dir.join(format!("{name}.md"));
    let page = format!(
        "# {title}\n\nSource: {address} (opened by the user in Gerb's page window)\n\n{body}\n"
    );
    std::fs::write(&file, page).ok()?;
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_kept_as_text_named_after_its_address() {
        let dir = std::env::temp_dir().join(format!("gerb-pages-{}", std::process::id()));
        let file = save(
            "Pricing | xAI\nhttps://x.ai/pricing?x=1\n\nPlus $8\nPremium $30",
            &dir,
        )
        .unwrap();
        assert_eq!(file.file_name().unwrap(), "x.ai-pricing.md");
        let page = std::fs::read_to_string(&file).unwrap();
        assert!(page.starts_with("# Pricing | xAI\n"));
        assert!(page.contains("Source: https://x.ai/pricing?x=1"));
        assert!(page.contains("Premium $30"));
        assert!(save("Empty\nhttps://a.b\n\n  ", &dir).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
