//! Gerb's interface icons. They come from Wonder's open icon set
//! (wonder.design/icons, MIT license; see `icons/LICENSE`), copied as SVG
//! files into `icons/` and built into the app. Each icon was drawn at 16
//! and 20 pixels, so the closest drawing is used rather than a shrunk one.
//!
//! An icon Wonder does not have, such as the thumbs under a reply, falls
//! back to Apple's SF Symbols. Model makers are shown with their own logos,
//! from Rune Icons, in one color like the rest.

use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;

/// The SVG drawings for a name Gerb uses, at 16 and 20 pixels.
fn svg(name: &str) -> Option<(&'static [u8], &'static [u8])> {
    Some(match name {
        "arrow.clockwise" => (
            include_bytes!("../icons/16/retry.svg"),
            include_bytes!("../icons/20/retry.svg"),
        ),
        "checkmark" => (
            include_bytes!("../icons/16/check.svg"),
            include_bytes!("../icons/20/check.svg"),
        ),
        "chevron.up.chevron.down" => (
            include_bytes!("../icons/16/chevron-grabber-vertical.svg"),
            include_bytes!("../icons/20/chevron-grabber-vertical.svg"),
        ),
        "chevron.up" => (
            include_bytes!("../icons/16/chevron-up.svg"),
            include_bytes!("../icons/20/chevron-up.svg"),
        ),
        "doc.on.doc" => (
            include_bytes!("../icons/16/copy.svg"),
            include_bytes!("../icons/20/copy.svg"),
        ),
        "folder.badge.plus" => (
            include_bytes!("../icons/16/folder-plus.svg"),
            include_bytes!("../icons/20/folder-plus.svg"),
        ),
        "folder" => (
            include_bytes!("../icons/16/folder.svg"),
            include_bytes!("../icons/20/folder.svg"),
        ),
        "globe" => (
            include_bytes!("../icons/16/globe.svg"),
            include_bytes!("../icons/20/globe.svg"),
        ),
        "square.and.pencil" => (
            include_bytes!("../icons/16/chat-plus.svg"),
            include_bytes!("../icons/20/chat-plus.svg"),
        ),
        "trash" => (
            include_bytes!("../icons/16/trash.svg"),
            include_bytes!("../icons/20/trash.svg"),
        ),
        "doc.text" => (
            include_bytes!("../icons/16/file.svg"),
            include_bytes!("../icons/20/file.svg"),
        ),
        "pencil" => (
            include_bytes!("../icons/16/pencil.svg"),
            include_bytes!("../icons/20/pencil.svg"),
        ),
        "terminal" => (
            include_bytes!("../icons/16/terminal.svg"),
            include_bytes!("../icons/20/terminal.svg"),
        ),
        "terminal.card" => (
            include_bytes!("../icons/16/terminal-square.svg"),
            include_bytes!("../icons/20/terminal-square.svg"),
        ),
        "wrench.and.screwdriver" => (
            include_bytes!("../icons/16/tools.svg"),
            include_bytes!("../icons/20/tools.svg"),
        ),
        "text.bubble" => (
            include_bytes!("../icons/16/chat-text.svg"),
            include_bytes!("../icons/20/chat-text.svg"),
        ),
        "agent" => (
            include_bytes!("../icons/16/agent.svg"),
            include_bytes!("../icons/20/agent.svg"),
        ),
        "model" => (
            include_bytes!("../icons/16/model.svg"),
            include_bytes!("../icons/20/model.svg"),
        ),
        "laptop" => (
            include_bytes!("../icons/16/laptop.svg"),
            include_bytes!("../icons/20/laptop.svg"),
        ),
        // Brand logos from Rune Icons (runeicons.com/brands), one drawing
        // each; see `icons/brands/LICENSE`. They only name the matching
        // model maker.
        "brand.ollama" => brand(include_bytes!("../icons/brands/ollama.svg")),
        "brand.qwen" => brand(include_bytes!("../icons/brands/qwen.svg")),
        "brand.anthropic" => brand(include_bytes!("../icons/brands/anthropic.svg")),
        "brand.openai" => brand(include_bytes!("../icons/brands/openai.svg")),
        _ => return None,
    })
}

fn brand(drawing: &'static [u8]) -> (&'static [u8], &'static [u8]) {
    (drawing, drawing)
}

/// Well-known sites and their logos, for web search sources. Each entry is
/// the site's domain, its logo, and whether the logo is one color (drawn
/// dark, like a favicon) or the brand's own colors.
const SITES: &[(&str, &[u8], bool)] = &[
    (
        "github.com",
        include_bytes!("../icons/brands/github.svg"),
        true,
    ),
    (
        "githubusercontent.com",
        include_bytes!("../icons/brands/github.svg"),
        true,
    ),
    (
        "youtube.com",
        include_bytes!("../icons/brands/youtube.svg"),
        false,
    ),
    (
        "youtu.be",
        include_bytes!("../icons/brands/youtube.svg"),
        false,
    ),
    (
        "python.org",
        include_bytes!("../icons/brands/python.svg"),
        false,
    ),
    (
        "medium.com",
        include_bytes!("../icons/brands/medium.svg"),
        true,
    ),
    ("dev.to", include_bytes!("../icons/brands/devto.svg"), true),
    (
        "npmjs.com",
        include_bytes!("../icons/brands/npm.svg"),
        false,
    ),
    (
        "docker.com",
        include_bytes!("../icons/brands/docker.svg"),
        false,
    ),
    (
        "microsoft.com",
        include_bytes!("../icons/brands/microsoft.svg"),
        false,
    ),
    ("x.com", include_bytes!("../icons/brands/x.svg"), true),
    ("twitter.com", include_bytes!("../icons/brands/x.svg"), true),
    (
        "apple.com",
        include_bytes!("../icons/brands/apple.svg"),
        true,
    ),
    (
        "google.com",
        include_bytes!("../icons/brands/google.svg"),
        false,
    ),
    (
        "huggingface.co",
        include_bytes!("../icons/brands/hugging-face.svg"),
        false,
    ),
    (
        "cloudflare.com",
        include_bytes!("../icons/brands/cloudflare.svg"),
        false,
    ),
    (
        "gitlab.com",
        include_bytes!("../icons/brands/gitlab.svg"),
        false,
    ),
    ("go.dev", include_bytes!("../icons/brands/go.svg"), false),
    (
        "golang.org",
        include_bytes!("../icons/brands/go.svg"),
        false,
    ),
    (
        "typescriptlang.org",
        include_bytes!("../icons/brands/typescript.svg"),
        false,
    ),
    (
        "vercel.com",
        include_bytes!("../icons/brands/vercel.svg"),
        true,
    ),
    (
        "rust-lang.org",
        include_bytes!("../icons/brands/rust.svg"),
        true,
    ),
    (
        "ollama.com",
        include_bytes!("../icons/brands/ollama.svg"),
        true,
    ),
    (
        "openai.com",
        include_bytes!("../icons/brands/openai.svg"),
        true,
    ),
    (
        "anthropic.com",
        include_bytes!("../icons/brands/anthropic.svg"),
        true,
    ),
    (
        "claude.ai",
        include_bytes!("../icons/brands/anthropic.svg"),
        true,
    ),
    (
        "claude.com",
        include_bytes!("../icons/brands/anthropic.svg"),
        true,
    ),
    (
        "qwenlm.ai",
        include_bytes!("../icons/brands/qwen.svg"),
        false,
    ),
];

/// The logo entry for a site such as "docs.github.com", if Gerb has one.
fn site_entry(site: &str) -> Option<&'static (&'static str, &'static [u8], bool)> {
    let site = site.trim().to_lowercase();
    let site = site.strip_prefix("www.").unwrap_or(&site);
    SITES
        .iter()
        .find(|(domain, _, _)| site == *domain || site.ends_with(&format!(".{domain}")))
}

/// A site's logo, `size` points square, or None for a site Gerb has no
/// logo for. One-color logos come out dark, for a light circle.
pub fn site_logo(site: &str, size: f64) -> Option<Retained<NSImage>> {
    let (_, drawing, mono) = site_entry(site)?;
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(drawing))?;
    image.setSize(NSSize::new(size, size));
    if !*mono {
        return Some(image);
    }
    image.setTemplate(true);
    let dark = NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 1.0);
    let draw = block2::RcBlock::new(move |rect: NSRect| -> objc2::runtime::Bool {
        image.drawInRect(rect);
        dark.set();
        NSRectFillUsingOperation(rect, NSCompositingOperation::SourceAtop);
        objc2::runtime::Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(size, size),
        false,
        &draw,
    ))
}

/// An icon about as big as an SF Symbol at `size` points. It is a template
/// image, so a button's tint color colors it.
pub fn icon(name: &str, size: f64) -> Retained<NSImage> {
    let pixels = (size * 1.4).round().max(16.0);
    if let Some((small, large)) = svg(name) {
        let data = NSData::with_bytes(if pixels <= 17.0 { small } else { large });
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            image.setSize(NSSize::new(pixels, pixels));
            image.setTemplate(true);
            return image;
        }
    }
    let fallback = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )
    .unwrap_or_default();
    let sized = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe {
        NSFontWeightRegular
    });
    fallback
        .imageWithSymbolConfiguration(&sized)
        .unwrap_or(fallback)
}

/// The same icon already filled with one color, for views that draw
/// icons themselves instead of showing them in a button.
pub fn colored(name: &str, size: f64, color: &NSColor) -> Retained<NSImage> {
    let shape = icon(name, size);
    let color = color.copy();
    let draw = block2::RcBlock::new(move |rect: NSRect| -> objc2::runtime::Bool {
        shape.drawInRect(rect);
        color.set();
        NSRectFillUsingOperation(rect, NSCompositingOperation::SourceAtop);
        objc2::runtime::Bool::YES
    });
    let size = icon(name, size).size();
    NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_wonder_icon_is_a_real_svg() {
        for name in [
            "arrow.clockwise",
            "checkmark",
            "chevron.up.chevron.down",
            "chevron.up",
            "doc.on.doc",
            "folder",
            "folder.badge.plus",
            "globe",
            "square.and.pencil",
            "trash",
            "doc.text",
            "pencil",
            "terminal",
            "terminal.card",
            "wrench.and.screwdriver",
            "text.bubble",
            "agent",
            "model",
            "laptop",
            "brand.ollama",
            "brand.qwen",
            "brand.anthropic",
            "brand.openai",
        ] {
            let (small, large) = svg(name).expect(name);
            assert!(
                small.starts_with(b"<svg") && large.starts_with(b"<svg"),
                "{name}"
            );
        }
    }

    #[test]
    fn sites_find_their_logos() {
        assert!(site_entry("github.com").is_some());
        assert!(site_entry("www.github.com").is_some());
        assert!(site_entry("doc.rust-lang.org").is_some());
        assert!(site_entry("notgithub.com").is_none());
        assert!(site_entry("example.org").is_none());
        for (domain, drawing, _) in SITES {
            assert!(drawing.starts_with(b"<svg"), "{domain}");
        }
    }
}
