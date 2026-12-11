//! A reply from the model, drawn from Markdown and revealed a few words at a
//! time: each new word fades in from a soft blur, a small round caret sits
//! after the last word, and code arrives a line at a time. When the reply
//! is done, a row of actions fades in under it: Copy, Retry and thumbs.
//!
//! The design follows the Streaming Response component from Rare UI
//! (rareui.com), rebuilt here with AppKit text and views.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::AllocAnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::Effort;
use crate::markdown::{self, Block, Span};
use crate::orb::ember;
use crate::status::{now, reduce_motion};
use crate::ui::{add, card, pin_x, pin_y, symbol, text};

/// How long a new word takes to fade in and come into focus, in seconds.
const FADE: f64 = 0.35;
const BODY: f64 = 14.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Streaming,
    Done,
    Stopped,
}

/// What a reply needs from the window to wire up its buttons.
pub struct Wiring<'a> {
    pub mtm: MainThreadMarker,
    pub target: &'a AnyObject,
    /// Labels of code blocks; a code block's Copy button tag is its index.
    pub code_labels: &'a RefCell<Vec<Retained<NSTextField>>>,
    /// Pictures still on their way.
    pub pictures: &'a RefCell<Vec<Picture>>,
}

/// A picture in a reply waiting for its file.
pub struct Picture {
    pub view: Retained<NSImageView>,
    pub height: Retained<NSLayoutConstraint>,
    pub width: Retained<NSLayoutConstraint>,
    pub caption: Retained<NSTextField>,
    pub answer: std::sync::mpsc::Receiver<Option<std::path::PathBuf>>,
}

impl Picture {
    /// Shows the picture once it is in; false while it is still coming.
    pub fn arrived(&self) -> bool {
        let file = match self.answer.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Ok(file) => file,
            Err(_) => None,
        };
        let image = file.and_then(|file| {
            NSImage::initWithContentsOfFile(
                NSImage::alloc(),
                &NSString::from_str(&file.to_string_lossy()),
            )
        });
        match image {
            Some(image) => {
                let size = image.size();
                // At most 360 by 300 points, never larger than it is.
                let scale = (360.0 / size.width.max(1.0))
                    .min(300.0 / size.height.max(1.0))
                    .min(1.0);
                self.width.setConstant((size.width * scale).round());
                self.height.setConstant((size.height * scale).round());
                self.view.setImage(Some(&image));
                self.view.setHidden(false);
            }
            None => {
                self.caption.setStringValue(&NSString::from_str(&format!(
                    "{} (the picture didn't load)",
                    self.caption.stringValue()
                )));
            }
        }
        true
    }
}

/// One drawn block: the view in the column, and the label its text is in.
struct Part {
    view: Retained<NSView>,
    label: Retained<NSTextField>,
}

pub struct Reply {
    /// The reply and its action row, stacked.
    pub row: Retained<NSStackView>,
    body: Retained<NSStackView>,
    parts: Vec<Part>,
    drawn: Vec<Block>,
    source: String,
    /// Where each step of the reveal ends; see `markdown::word_ends`.
    ends: Vec<usize>,
    shown: usize,
    next_at: f64,
    seed: u64,
    /// For the last block: where each step's text starts, and when it came.
    fades: Vec<(usize, f64)>,
    last_len: usize,
    pub state: State,
    /// True while the model is still writing: more words may come, so
    /// reaching the end of what has arrived does not end the reveal.
    incoming: bool,
    /// The message this answers, so Retry can ask again.
    pub prompt: (String, Effort),
    pub thumb: Option<bool>,
    pub actions: Option<Actions>,
}

pub struct Actions {
    pub retry: Retained<NSButton>,
    pub up: Retained<NSButton>,
    pub down: Retained<NSButton>,
}

impl Reply {
    /// The reply's text, as the model wrote it.
    pub fn words(&self) -> &str {
        &self.source
    }

    pub fn new(mtm: MainThreadMarker, source: &str, prompt: (String, Effort)) -> Reply {
        let body = NSStackView::new(mtm);
        body.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        body.setAlignment(NSLayoutAttribute::Leading);
        body.setSpacing(10.0);
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        row.setAlignment(NSLayoutAttribute::Leading);
        row.setSpacing(8.0);
        row.addArrangedSubview(&body);
        body.widthAnchor()
            .constraintEqualToAnchor(&row.widthAnchor())
            .setActive(true);
        let source = source.trim_end().to_string();
        let ends = markdown::word_ends(&source);
        Reply {
            row,
            body,
            parts: Vec::new(),
            drawn: Vec::new(),
            seed: source.len() as u64 + 1,
            source,
            ends,
            shown: 0,
            next_at: 0.0,
            fades: Vec::new(),
            last_len: 0,
            state: State::Streaming,
            incoming: false,
            prompt,
            thumb: None,
            actions: None,
        }
    }

    /// A reply that a model is still writing. Words come in with `extend`,
    /// and `close` says there are no more.
    pub fn live(mtm: MainThreadMarker, prompt: (String, Effort)) -> Reply {
        let mut reply = Reply::new(mtm, "", prompt);
        reply.incoming = true;
        reply
    }

    /// More words from the model.
    pub fn extend(&mut self, more: &str) {
        self.source.push_str(more);
        self.recount();
    }

    /// The model finished writing. The reveal goes on to the end.
    pub fn close(&mut self) {
        self.incoming = false;
        let trimmed = self.source.trim_end().len();
        self.source.truncate(trimmed);
        self.recount();
    }

    /// True while words are still on their way from the model.
    pub fn waiting_for_words(&self) -> bool {
        self.incoming && self.state == State::Streaming
    }

    fn recount(&mut self) {
        let mut ends = markdown::word_ends(&self.source);
        // The last word may only be half written; wait for the rest.
        if self.incoming && !self.source.ends_with(char::is_whitespace) {
            ends.pop();
        }
        self.ends = ends;
        self.shown = self.shown.min(self.ends.len());
    }

    /// The part of the reply on screen, as Markdown. Copy copies this, so a
    /// stopped reply copies only what was shown.
    pub fn shown_text(&self) -> &str {
        match self.shown {
            0 => "",
            n => &self.source[..self.ends[n - 1]],
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.state == State::Streaming
    }

    /// Moves the reveal on. Returns true while there is still something to
    /// animate.
    pub fn advance(&mut self, wiring: &Wiring) -> bool {
        let time = now();
        let mut stepped = false;
        if self.state == State::Streaming {
            if reduce_motion() {
                self.shown = self.ends.len();
            } else if time >= self.next_at && self.shown < self.ends.len() {
                let last = self
                    .shown_text()
                    .split_whitespace()
                    .last()
                    .unwrap_or("")
                    .to_string();
                let waiting = self.ends.len() - self.shown;
                let (words, wait) = markdown::pace(&mut self.seed, &last, waiting);
                self.shown = (self.shown + words).min(self.ends.len());
                self.next_at = time + wait;
                stepped = true;
            }
            if self.shown == self.ends.len() && !self.incoming {
                self.state = State::Done;
            }
        }
        let fading = self.fades.last().is_some_and(|(_, at)| time - at < FADE);
        if stepped || fading || self.state != State::Streaming || self.drawn.is_empty() {
            self.draw(wiring, time, stepped);
        }
        self.state == State::Streaming || fading
    }

    /// Shows the rest at once.
    pub fn finish(&mut self, wiring: &Wiring) {
        if self.incoming {
            self.close();
        }
        if self.state == State::Streaming {
            self.shown = self.ends.len();
            self.state = State::Done;
        }
        self.fades.clear();
        self.draw(wiring, now(), false);
    }

    /// Stops where it is. The words already shown stay.
    pub fn stop(&mut self, wiring: &Wiring) {
        self.incoming = false;
        if self.state == State::Streaming {
            self.state = State::Stopped;
        }
        self.fades.clear();
        self.draw(wiring, now(), false);
    }

    fn draw(&mut self, wiring: &Wiring, time: f64, stepped: bool) {
        let streaming = self.state == State::Streaming;
        let blocks = markdown::parse(
            self.shown_text(),
            self.shown < self.ends.len() || self.incoming,
        );
        // Blocks before the first change are already right on screen. The
        // block that used to be last is drawn again, to take its caret away.
        let same = self
            .drawn
            .iter()
            .zip(&blocks)
            .take_while(|(a, b)| a == b)
            .count();
        let start = same.min(self.drawn.len().saturating_sub(1));
        let last = blocks.len().saturating_sub(1);
        if stepped {
            if blocks.len() != self.drawn.len() {
                self.fades.clear();
                self.last_len = 0;
            }
            self.fades.push((self.last_len, time));
        }
        for (i, block) in blocks.iter().enumerate().skip(start) {
            let fits = self.parts.get(i).is_some() && self.drawn[i].same_kind(block);
            if !fits {
                for part in self.parts.drain(i..) {
                    part.view.removeFromSuperview();
                }
                self.drawn.truncate(i);
                let part = make_part(wiring, block);
                // A heading gets more room above it than other blocks.
                if let (Block::Heading(..), Some(before)) = (block, self.parts.last()) {
                    self.body.setCustomSpacing_afterView(18.0, &before.view);
                }
                self.body.addArrangedSubview(&part.view);
                part.view
                    .widthAnchor()
                    .constraintEqualToAnchor(&self.body.widthAnchor())
                    .setActive(true);
                self.parts.push(part);
            }
            let rich = rich(block);
            let is_last = i == last;
            if is_last {
                self.last_len = rich.length();
                if streaming {
                    fade(&rich, &self.fades, time);
                    caret(&rich, time);
                }
            }
            if let Block::Code { language, .. } = block {
                set_language(&self.parts[i], language);
            }
            self.parts[i].label.setAttributedStringValue(&rich);
        }
        for part in self.parts.drain(blocks.len().min(self.parts.len())..) {
            part.view.removeFromSuperview();
        }
        self.drawn = blocks;
    }

    /// Fades in Copy, Retry and the thumbs under a finished reply.
    pub fn show_actions(&mut self, wiring: &Wiring, index: usize) {
        if self.actions.is_some() {
            return;
        }
        let mtm = wiring.mtm;
        let button = |icon: &str, tip: &str, action: Sel| {
            let button = unsafe {
                NSButton::buttonWithImage_target_action(
                    &symbol(icon, 12.0),
                    Some(wiring.target),
                    Some(action),
                    mtm,
                )
            };
            button.setBordered(false);
            button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            button.setToolTip(Some(&NSString::from_str(tip)));
            // What VoiceOver says; the icon's own name would be confusing.
            button.setAccessibilityLabel(Some(&NSString::from_str(tip)));
            button.setTag(index as NSInteger);
            button
        };
        let copy = button("doc.on.doc", "Copy the reply", objc2::sel!(copyReply:));
        let retry = button("arrow.clockwise", "Ask again", objc2::sel!(retryReply:));
        let up = button("hand.thumbsup", "Good reply", objc2::sel!(thumbUp:));
        let down = button("hand.thumbsdown", "Bad reply", objc2::sel!(thumbDown:));
        let opinion = button(
            "checkmark.bubble",
            "Second opinion from another model",
            objc2::sel!(secondOpinion:),
        );
        let row = NSStackView::new(mtm);
        row.setSpacing(12.0);
        for part in [&copy, &retry, &up, &down, &opinion] {
            row.addArrangedSubview(part);
        }
        if !reduce_motion() {
            row.setAlphaValue(0.0);
            row.animator().setAlphaValue(1.0);
        }
        self.row.addArrangedSubview(&row);
        self.actions = Some(Actions { retry, up, down });
    }

    /// Thumbs up (true) or down (false); choosing the same one again clears it.
    pub fn set_thumb(&mut self, up: bool) {
        self.thumb = if self.thumb == Some(up) {
            None
        } else {
            Some(up)
        };
        if let Some(actions) = &self.actions {
            let look = |button: &NSButton, on: bool, icon: &str| {
                let name = if on {
                    format!("{icon}.fill")
                } else {
                    icon.to_string()
                };
                button.setImage(Some(&symbol(&name, 12.0)));
                let tint = if on {
                    ember()
                } else {
                    NSColor::secondaryLabelColor()
                };
                button.setContentTintColor(Some(&tint));
            };
            look(&actions.up, self.thumb == Some(true), "hand.thumbsup");
            look(&actions.down, self.thumb == Some(false), "hand.thumbsdown");
        }
    }
}

fn make_part(wiring: &Wiring, block: &Block) -> Part {
    let mtm = wiring.mtm;
    let label = text(
        mtm,
        "",
        &NSFont::systemFontOfSize(BODY),
        &NSColor::labelColor(),
    );
    // Lets links in the text be clicked.
    label.setAllowsEditingTextAttributes(true);
    match block {
        Block::Quote(_) => {
            let bar = NSBox::new(mtm);
            bar.setBoxType(NSBoxType::Custom);
            bar.setBorderWidth(0.0);
            bar.setFillColor(&ember().colorWithAlphaComponent(0.6));
            bar.setTranslatesAutoresizingMaskIntoConstraints(false);
            bar.widthAnchor()
                .constraintEqualToConstant(3.0)
                .setActive(true);
            let row = NSStackView::new(mtm);
            row.setSpacing(10.0);
            row.setAlignment(NSLayoutAttribute::Height);
            row.addArrangedSubview(&bar);
            row.addArrangedSubview(&label);
            Part {
                view: Retained::into_super(row),
                label,
            }
        }
        Block::Code { .. } => {
            let language = text(mtm, "", &mono(11.0), &NSColor::secondaryLabelColor());
            let index = {
                let mut labels = wiring.code_labels.borrow_mut();
                labels.push(label.clone());
                labels.len() - 1
            };
            let copy = unsafe {
                NSButton::buttonWithImage_target_action(
                    &symbol("doc.on.doc", 11.0),
                    Some(wiring.target),
                    Some(objc2::sel!(copyCode:)),
                    mtm,
                )
            };
            copy.setBordered(false);
            copy.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            copy.setToolTip(Some(ns_string!("Copy the code")));
            copy.setAccessibilityLabel(Some(ns_string!("Copy the code")));
            copy.setTag(index as NSInteger);
            let header = NSStackView::new(mtm);
            header.addArrangedSubview(&language);
            header.addArrangedSubview(&copy);
            language.setContentHuggingPriority_forOrientation(
                1.0,
                NSLayoutConstraintOrientation::Horizontal,
            );
            let list = NSStackView::new(mtm);
            list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            list.setAlignment(NSLayoutAttribute::Leading);
            list.setSpacing(6.0);
            list.addArrangedSubview(&header);
            list.addArrangedSubview(&label);
            header
                .widthAnchor()
                .constraintEqualToAnchor(&list.widthAnchor())
                .setActive(true);
            let card = card(mtm, 10.0);
            let inside = card.contentView().unwrap();
            add(&inside, &list);
            pin_x(&list, &inside, 12.0);
            pin_y(&list, &inside, 9.0);
            Part {
                view: Retained::into_super(card),
                label,
            }
        }
        Block::Image { link, .. } => {
            let view = NSImageView::new(mtm);
            view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            view.setHidden(true);
            let width = view.widthAnchor().constraintEqualToConstant(0.0);
            let height = view.heightAnchor().constraintEqualToConstant(0.0);
            width.setActive(true);
            height.setActive(true);
            label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            let column = NSStackView::new(mtm);
            column.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            column.setAlignment(NSLayoutAttribute::Leading);
            column.setSpacing(6.0);
            column.addArrangedSubview(&view);
            column.addArrangedSubview(&label);
            view.setToolTip(Some(&NSString::from_str(link)));
            wiring.pictures.borrow_mut().push(Picture {
                view,
                height,
                width,
                caption: label.clone(),
                answer: crate::picture::load(link),
            });
            Part {
                view: Retained::into_super(column),
                label,
            }
        }
        _ => Part {
            view: Retained::into_super(Retained::into_super(label.clone())),
            label,
        },
    }
}

/// Puts the language name in a code block's header.
fn set_language(part: &Part, language: &str) {
    let Some(list) = (unsafe { part.label.superview() }) else {
        return;
    };
    let header = list.subviews().firstObject();
    let Some(Ok(header)) = header.map(|h| h.downcast::<NSStackView>()) else {
        return;
    };
    let Some(Ok(name)) = header
        .arrangedSubviews()
        .firstObject()
        .map(|v| v.downcast::<NSTextField>())
    else {
        return;
    };
    let shown = if language.is_empty() {
        "code"
    } else {
        language
    };
    name.setStringValue(&NSString::from_str(shown));
}

fn mono(size: f64) -> Retained<NSFont> {
    unsafe { NSFont::monospacedSystemFontOfSize_weight(size, NSFontWeightRegular) }
}

/// One block as styled text.
/// A whole answer as styled text, block after block, for places that show
/// it in one label, such as a side of a comparison.
pub fn rich_document(source: &str) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::new();
    for (i, block) in crate::markdown::parse(source, false).iter().enumerate() {
        if i > 0 {
            append(&out, "\n\n", &NSFont::systemFontOfSize(6.0), None);
        }
        out.appendAttributedString(&rich(block));
    }
    out
}

fn rich(block: &Block) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::new();
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineSpacing(3.0);
    match block {
        Block::Paragraph(spans) => append_spans(&out, spans, BODY, false),
        Block::Heading(level, spans) => {
            let size = match level {
                1 => 20.0,
                2 => 17.0,
                _ => 15.0,
            };
            append_spans(&out, spans, size, true);
        }
        Block::Quote(spans) => {
            append_spans(&out, spans, BODY, false);
            color_all(&out, &NSColor::secondaryLabelColor());
        }
        Block::List { start, items } => {
            // A hanging indent: wrapped lines line up after the bullet.
            paragraph.setHeadIndent(22.0);
            paragraph.setTabStops(Some(&NSArray::new()));
            paragraph.setDefaultTabInterval(22.0);
            paragraph.setParagraphSpacing(4.0);
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    append(&out, "\n", &NSFont::systemFontOfSize(BODY), None);
                }
                let marker = match start {
                    Some(first) => format!("{}.\t", *first as usize + i),
                    None => "•\t".into(),
                };
                append(&out, &marker, &NSFont::systemFontOfSize(BODY), None);
                append_spans(&out, item, BODY, false);
            }
        }
        Block::Code { text, .. } => {
            append(&out, text, &mono(12.0), None);
            paragraph.setLineSpacing(2.0);
        }
        Block::Table(rows) => table(&out, rows, &paragraph),
        Block::Image { name, .. } => {
            append(&out, name, &NSFont::systemFontOfSize(12.0), None);
            color_all(&out, &NSColor::secondaryLabelColor());
        }
    }
    unsafe {
        out.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &paragraph,
            NSRange::new(0, out.length()),
        )
    };
    out
}

/// A table as columns lined up on tab stops: the header in semibold, each
/// column as wide as its widest cell, and a cell too long for a fair share
/// of the width shortened with "…".
fn table(
    out: &NSMutableAttributedString,
    rows: &[Vec<Vec<Span>>],
    paragraph: &NSMutableParagraphStyle,
) {
    const SIZE: f64 = 13.0;
    const GAP: f64 = 20.0;
    const ROOM: f64 = 680.0;
    let plain = |cell: &[Span]| cell.iter().map(|s| s.text.as_str()).collect::<String>();
    let body = NSFont::systemFontOfSize(SIZE);
    let bold = unsafe { NSFont::systemFontOfSize_weight(SIZE, NSFontWeightSemibold) };
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return;
    }
    let mut widths = vec![0.0f64; columns];
    for (r, row) in rows.iter().enumerate() {
        let font = if r == 0 { &bold } else { &body };
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(crate::context::text_width(&plain(cell), font));
        }
    }
    // Too wide for the reply: every column gets at least its share.
    let total: f64 = widths.iter().sum::<f64>() + GAP * (columns - 1) as f64;
    if total > ROOM {
        let share = (ROOM - GAP * (columns - 1) as f64) / columns as f64;
        let narrow: f64 = widths.iter().filter(|w| **w <= share).sum();
        let wide = widths.iter().filter(|w| **w > share).count().max(1) as f64;
        let left = ROOM - GAP * (columns - 1) as f64 - narrow;
        for w in widths.iter_mut() {
            if *w > share {
                *w = (left / wide).max(share);
            }
        }
    }
    let mut stops = Vec::new();
    let mut at = 0.0;
    for w in &widths[..columns - 1] {
        at += w + GAP;
        stops.push(unsafe {
            NSTextTab::initWithTextAlignment_location_options(
                NSTextTab::alloc(),
                NSTextAlignment::Left,
                at,
                &NSDictionary::new(),
            )
        });
    }
    paragraph.setTabStops(Some(&NSArray::from_retained_slice(&stops)));
    paragraph.setParagraphSpacing(7.0);
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            append(out, "\n", &body, None);
        }
        let font = if r == 0 { &bold } else { &body };
        for (c, cell) in row.iter().enumerate().take(columns) {
            if c > 0 {
                append(out, "\t", &body, None);
            }
            let words = plain(cell);
            if crate::context::text_width(&words, font) <= widths[c] + 0.5 {
                if r == 0 {
                    append(out, &words, &bold, None);
                } else {
                    append_spans(out, cell, SIZE, false);
                }
            } else {
                let mut short: String = words.clone();
                while short.chars().count() > 1
                    && crate::context::text_width(&format!("{short}…"), font) > widths[c]
                {
                    short.pop();
                }
                append(out, &format!("{}…", short.trim_end()), font, None);
            }
        }
    }
    if rows.len() > 1 {
        // The header in the quieter color, as tables in Claude and ChatGPT.
        let header_len = out
            .string()
            .to_string()
            .lines()
            .next()
            .map_or(0, |l| l.encode_utf16().count());
        unsafe {
            out.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::secondaryLabelColor(),
                NSRange::new(0, header_len),
            )
        };
    }
}

fn append_spans(out: &NSMutableAttributedString, spans: &[Span], size: f64, heading: bool) {
    let manager = NSFontManager::sharedFontManager(MainThreadMarker::new().unwrap());
    for span in spans {
        let mut font = if span.style.code {
            mono(size - 1.5)
        } else if span.style.bold || heading {
            unsafe { NSFont::systemFontOfSize_weight(size, NSFontWeightSemibold) }
        } else {
            NSFont::systemFontOfSize(size)
        };
        if span.style.italic {
            font = manager.convertFont_toHaveTrait(&font, NSFontTraitMask::ItalicFontMask);
        }
        let start = out.length();
        append(out, &span.text, &font, span.link.as_deref());
        if span.style.code {
            let range = NSRange::new(start, out.length() - start);
            let fill = NSColor::labelColor().colorWithAlphaComponent(0.08);
            unsafe { out.addAttribute_value_range(NSBackgroundColorAttributeName, &fill, range) };
        }
    }
}

/// Adds text in one font. A link is clickable only when it is a web or mail
/// link; a path or `#anchor` is shown as a link but opens nothing, because
/// opening files from a reply is not something Gerb should do by surprise.
fn append(out: &NSMutableAttributedString, words: &str, font: &NSFont, link: Option<&str>) {
    let piece = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(words),
    );
    let range = NSRange::new(0, piece.length());
    unsafe {
        piece.addAttribute_value_range(NSFontAttributeName, font, range);
        piece.addAttribute_value_range(
            NSForegroundColorAttributeName,
            &NSColor::labelColor(),
            range,
        );
    }
    if let Some(link) = link {
        let web = link.starts_with("http") || link.starts_with("mailto:");
        let url = NSURL::URLWithString(&NSString::from_str(link)).filter(|_| web);
        unsafe {
            match url {
                Some(url) => piece.addAttribute_value_range(NSLinkAttributeName, &url, range),
                None => {
                    piece.addAttribute_value_range(
                        NSForegroundColorAttributeName,
                        &NSColor::linkColor(),
                        range,
                    );
                }
            }
        }
    }
    out.appendAttributedString(&piece);
}

fn color_all(out: &NSMutableAttributedString, color: &NSColor) {
    let range = NSRange::new(0, out.length());
    unsafe { out.addAttribute_value_range(NSForegroundColorAttributeName, color, range) };
}

/// New words start faint and blurred and come into focus over `FADE`.
/// The blur is a soft shadow of the text that fades away.
fn fade(out: &NSMutableAttributedString, fades: &[(usize, f64)], time: f64) {
    let length = out.length();
    for (i, &(from, at)) in fades.iter().enumerate() {
        let to = fades.get(i + 1).map_or(length, |next| next.0).min(length);
        let age = ((time - at) / FADE).clamp(0.0, 1.0);
        if from >= to || age >= 1.0 {
            continue;
        }
        let shown = age * (2.0 - age); // eases out
        let range = NSRange::new(from, to - from);
        let color = NSColor::labelColor().colorWithAlphaComponent(shown);
        let blur = NSShadow::new();
        blur.setShadowBlurRadius(4.0 * (1.0 - shown));
        blur.setShadowOffset(NSSize::new(0.0, 0.0));
        blur.setShadowColor(Some(
            &NSColor::labelColor().colorWithAlphaComponent(0.6 * (1.0 - shown)),
        ));
        unsafe {
            out.addAttribute_value_range(NSForegroundColorAttributeName, &color, range);
            out.addAttribute_value_range(NSShadowAttributeName, &blur, range);
        }
    }
}

/// A small round caret after the last word, gently pulsing.
fn caret(out: &NSMutableAttributedString, time: f64) {
    let start = out.length();
    let pulse = 0.65 + 0.35 * (time * 5.0).sin();
    append(out, "\u{2009}●", &NSFont::systemFontOfSize(8.0), None);
    let range = NSRange::new(start, out.length() - start);
    let color = ember().colorWithAlphaComponent(pulse);
    let lift: Retained<NSNumber> = NSNumber::new_f64(2.0);
    unsafe {
        out.addAttribute_value_range(NSForegroundColorAttributeName, &color, range);
        out.addAttribute_value_range(NSBaselineOffsetAttributeName, &lift, range);
    }
}
