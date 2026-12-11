//! The checkpoints card: the chat's turns as a line of checkpoints, opened
//! from the button at the top right of the chat. Pointing at one shows
//! Rewind; rewinding bends a new attempt out of that checkpoint, and the
//! turns it left fade back but stay, so they can be gone back to.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::checkpoints::{History, Status};
use crate::context::{draw_text, round_rect, symbol, text_width, Cover, CoverIvars};
use crate::status::{now, reduce_motion};

const WIDTH: f64 = 400.0;
const SIDE: f64 = 14.0;
const HEAD: f64 = 40.0;
const ROW: f64 = 24.0;
/// Past this many rows the list scrolls.
const VISIBLE: usize = 14;
const LANE: f64 = 10.0;

fn blue() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.51, 0.74, 1.0, 1.0)
}

fn time_text(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub struct CardIvars {
    history: RefCell<History>,
    /// What the run is for: the chat's title.
    task: RefCell<String>,
    /// The row under the pointer, and the one the arrow keys are on.
    hovered: Cell<Option<usize>>,
    focused: Cell<Option<usize>>,
    /// The first row shown, when the list scrolls.
    first: Cell<usize>,
    /// When each checkpoint first showed, for its entrance.
    seen: RefCell<Vec<f64>>,
    /// Where each row's Rewind button is, while shown.
    rewind_rect: Cell<NSRect>,
    /// Whether the chat's agent is working; no rewinding then.
    busy: Cell<bool>,
    /// What the card asks for, picked up on the next tick.
    rewind: Cell<Option<usize>>,
    close: Cell<bool>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `Card` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = CardIvars]
    pub struct Card;

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.hover_at(Some(point));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.hover_at(None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            // A click lands where the row's Rewind button shows, even if
            // the pointer only just arrived.
            self.hover_at(Some(point));
            let rect = self.ivars().rewind_rect.get();
            let right_end = point.x > self.bounds().size.width - 96.0;
            if (rect.size.width > 0.0 && contains(rect, point)) || right_end {
                if let Some(row) = self.ivars().hovered.get() {
                    self.ivars().rewind.set(Some(row));
                }
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let count = self.ivars().history.borrow().list.len();
            if count <= VISIBLE {
                return;
            }
            let step = if event.scrollingDeltaY() > 0.0 { -1 } else { 1 };
            let first = (self.ivars().first.get() as isize + step)
                .clamp(0, (count - VISIBLE) as isize) as usize;
            self.ivars().first.set(first);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let count = self.ivars().history.borrow().list.len();
            if count == 0 {
                return;
            }
            let at = self.ivars().focused.get().unwrap_or(count - 1);
            let keys = event.charactersIgnoringModifiers().map(|k| k.to_string()).unwrap_or_default();
            let next = match (event.keyCode(), keys.as_str()) {
                (126, _) => Some(at.saturating_sub(1)),
                (125, _) => Some((at + 1).min(count - 1)),
                (115, _) => Some(0),
                (119, _) => Some(count - 1),
                (36 | 76, _) | (_, " ") => {
                    self.ivars().rewind.set(Some(at));
                    None
                }
                (53, _) => {
                    self.ivars().close.set(true);
                    None
                }
                _ => None,
            };
            if let Some(next) = next {
                self.ivars().focused.set(Some(next));
                self.keep_in_view(next);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("AXList"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str(&self.spoken()))
        }
    }
);

fn contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

impl Card {
    fn new(mtm: MainThreadMarker) -> Retained<Card> {
        let this = Card::alloc(mtm).set_ivars(CardIvars {
            history: RefCell::new(History::default()),
            task: RefCell::new(String::new()),
            hovered: Cell::new(None),
            focused: Cell::new(None),
            first: Cell::new(0),
            seen: RefCell::new(Vec::new()),
            rewind_rect: Cell::new(NSRect::ZERO),
            busy: Cell::new(false),
            rewind: Cell::new(None),
            close: Cell::new(false),
        });
        let card: Retained<Card> = unsafe { msg_send![super(this), init] };
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&card),
                None,
            )
        };
        card.addTrackingArea(&area);
        card
    }

    fn height(&self) -> f64 {
        let rows = self.ivars().history.borrow().list.len().clamp(1, VISIBLE);
        HEAD + rows as f64 * ROW + 10.0
    }

    fn keep_in_view(&self, row: usize) {
        let first = self.ivars().first.get();
        if row < first {
            self.ivars().first.set(row);
        } else if row >= first + VISIBLE {
            self.ivars().first.set(row + 1 - VISIBLE);
        }
    }

    fn hover_at(&self, point: Option<NSPoint>) {
        let count = self.ivars().history.borrow().list.len();
        let row = point.and_then(|p| {
            if p.y < HEAD {
                return None;
            }
            let i = self.ivars().first.get() + ((p.y - HEAD) / ROW) as usize;
            (i < count).then_some(i)
        });
        if row != self.ivars().hovered.get() {
            self.ivars().hovered.set(row);
            self.setNeedsDisplay(true);
        }
    }

    fn spoken(&self) -> String {
        let history = self.ivars().history.borrow();
        let path = history.path_to(history.head);
        let attempts = history.attempts();
        let mut words = format!("Checkpoints, {} of them.", history.list.len());
        for c in &history.list {
            let state = match c.status {
                Status::Running => "running",
                Status::Done => "done",
                Status::Failed => "failed",
                Status::Stopped => "stopped",
            };
            let place = if history.head == Some(c.id) {
                ", current"
            } else if !path.contains(&c.id) {
                ", left behind"
            } else {
                ""
            };
            words.push_str(&format!(
                " {}, attempt {}, {state}{place}.",
                c.title, attempts[c.id]
            ));
        }
        words
    }

    /// Whether anything still moves: a new row rising, a running shimmer.
    fn moving(&self) -> bool {
        if reduce_motion() {
            return false;
        }
        let t = now();
        let history = self.ivars().history.borrow();
        history.list.iter().any(|c| c.status == Status::Running)
            || self.ivars().seen.borrow().iter().any(|s| t - s < 0.5)
    }

    fn draw(&self) {
        let t = now();
        let width = self.bounds().size.width;
        let history = self.ivars().history.borrow();
        let attempts = history.attempts();
        let path = history.path_to(history.head);
        let count = history.list.len();
        let tertiary = NSColor::tertiaryLabelColor();
        let secondary = NSColor::secondaryLabelColor();
        let small = NSFont::systemFontOfSize(11.5);

        // The bar on top.
        if let Some(icon) = symbol("arrow.triangle.branch", 11.0, &secondary) {
            let size = icon.size();
            icon.drawInRect(NSRect::new(
                NSPoint::new(SIDE, 20.0 - size.height / 2.0),
                size,
            ));
        }
        let bold = NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold });
        let x = SIDE + 18.0;
        let w = draw_text(
            "Checkpoints",
            NSPoint::new(x, 12.0),
            &bold,
            &NSColor::labelColor(),
        );
        let lanes = attempts.iter().copied().max().unwrap_or(1);
        let summary = format!(
            "{count} checkpoint{} · {lanes} attempt{}",
            if count == 1 { "" } else { "s" },
            if lanes == 1 { "" } else { "s" }
        );
        let sw = text_width(&summary, &small);
        draw_text(
            &summary,
            NSPoint::new(width - SIDE - sw, 13.0),
            &small,
            &tertiary,
        );
        let room = width - SIDE - sw - 12.0 - (x + w + 8.0);
        let task = fit(&self.ivars().task.borrow(), &small, room);
        draw_text(&task, NSPoint::new(x + w + 8.0, 13.0), &small, &secondary);
        NSColor::separatorColor().setFill();
        NSRectFill(NSRect::new(
            NSPoint::new(0.0, HEAD - 6.0),
            NSSize::new(width, 1.0),
        ));

        // Each checkpoint's lane, for the rail: attempts in order of first use.
        let mut lane_of_attempt: Vec<usize> = Vec::new();
        for a in &attempts {
            if !lane_of_attempt.contains(a) {
                lane_of_attempt.push(*a);
            }
        }
        let lane = |i: usize| {
            lane_of_attempt
                .iter()
                .position(|a| *a == attempts[i])
                .unwrap_or(0)
        };
        let rail_x = |i: usize| SIDE + 2.0 + lane(i) as f64 * LANE;
        let first = self.ivars().first.get();
        let row_y = |i: usize| HEAD + (i as f64 - first as f64) * ROW + ROW / 2.0 - 2.0;
        let content_x = SIDE + 2.0 + lane_of_attempt.len() as f64 * LANE + 10.0;
        let seen = self.ivars().seen.borrow();
        let rise = |i: usize| {
            seen.get(i)
                .map_or(1.0, |s| ((t - s) / 0.35).clamp(0.0, 1.0))
                .powf(0.5)
        };

        // The rail: a line from each checkpoint to the one it follows.
        let clip = NSRect::new(
            NSPoint::new(0.0, HEAD - 5.0),
            NSSize::new(width, VISIBLE as f64 * ROW + 10.0),
        );
        NSGraphicsContext::saveGraphicsState_class();
        NSBezierPath::clipRect(clip);
        for c in &history.list {
            let Some(p) = c.parent else { continue };
            let on_path = path.contains(&c.id) && path.contains(&p);
            let (x0, y0) = (rail_x(p), row_y(p));
            let (x1, y1) = (rail_x(c.id), row_y(c.id));
            let line = NSBezierPath::bezierPath();
            line.moveToPoint(NSPoint::new(x0, y0));
            if (x0 - x1).abs() < 0.5 {
                line.lineToPoint(NSPoint::new(x1, y0 + (y1 - y0) * rise(c.id)));
            } else {
                // A new attempt bends out of the checkpoint it starts from.
                let bend = y0 + ROW * 0.6;
                line.lineToPoint(NSPoint::new(x0, bend - 4.0));
                line.curveToPoint_controlPoint1_controlPoint2(
                    NSPoint::new(x1, bend + 6.0),
                    NSPoint::new(x0, bend + 2.0),
                    NSPoint::new(x1, bend),
                );
                line.lineToPoint(NSPoint::new(x1, y1));
            }
            line.setLineWidth(1.5);
            let color = if on_path {
                blue()
            } else {
                NSColor::labelColor().colorWithAlphaComponent(0.18)
            };
            color.setStroke();
            line.stroke();
        }
        NSGraphicsContext::restoreGraphicsState_class();

        let title_font = NSFont::systemFontOfSize(12.5);
        self.ivars().rewind_rect.set(NSRect::ZERO);
        let last = (first + VISIBLE).min(count);
        for c in &history.list[first.min(count)..last] {
            let i = c.id;
            let y = row_y(i);
            let r = rise(i);
            let lift = 4.0 * (1.0 - r);
            let on_path = path.contains(&i);
            let fade = if on_path { 1.0 } else { 0.45 };
            let hovered = self.ivars().hovered.get() == Some(i);
            let focused = self.ivars().focused.get() == Some(i);
            if hovered || focused {
                let band = NSRect::new(
                    NSPoint::new(6.0, y - ROW / 2.0 + 2.0),
                    NSSize::new(width - 12.0, ROW),
                );
                round_rect(
                    band,
                    6.0,
                    &NSColor::labelColor().colorWithAlphaComponent(0.06),
                );
            }
            // The dot: filled blue on the way to the current checkpoint,
            // a hollow ring off it; it pops as it arrives.
            let pop = if r < 1.0 {
                1.0 + 0.4 * (r * std::f64::consts::PI).sin()
            } else {
                1.0
            };
            let d = 6.0 * pop;
            let dot = NSRect::new(
                NSPoint::new(rail_x(i) - d / 2.0, y + lift - d / 2.0),
                NSSize::new(d, d),
            );
            if on_path {
                blue().setFill();
                NSBezierPath::bezierPathWithOvalInRect(dot).fill();
            } else {
                let ring = NSBezierPath::bezierPathWithOvalInRect(dot);
                ring.setLineWidth(1.2);
                NSColor::labelColor()
                    .colorWithAlphaComponent(0.3)
                    .setStroke();
                ring.stroke();
            }
            if history.head == Some(i) {
                let halo = NSRect::new(
                    NSPoint::new(rail_x(i) - 5.5, y + lift - 5.5),
                    NSSize::new(11.0, 11.0),
                );
                let ring = NSBezierPath::bezierPathWithOvalInRect(halo);
                ring.setLineWidth(1.0);
                blue().colorWithAlphaComponent(0.45).setStroke();
                ring.stroke();
            }

            // The agent's mark, then the title.
            let mut tx = content_x;
            if !c.logo.is_empty() {
                let mark = crate::icons::colored(
                    &c.logo,
                    12.0,
                    &secondary.colorWithAlphaComponent(fade * r),
                );
                let size = mark.size();
                mark.drawInRect(NSRect::new(
                    NSPoint::new(tx, y + lift - size.height / 2.0),
                    size,
                ));
                tx += 19.0;
            }

            // The right side: files and time, or Rewind under the pointer.
            let can_rewind = hovered
                && !self.ivars().busy.get()
                && history.head != Some(i)
                && c.status != Status::Running;
            let mut right = width - SIDE;
            if can_rewind {
                let words = "Rewind";
                let bw = text_width(words, &small) + 28.0;
                let rect = NSRect::new(NSPoint::new(right - bw, y - 9.0), NSSize::new(bw, 19.0));
                round_rect(
                    rect,
                    5.0,
                    &NSColor::labelColor().colorWithAlphaComponent(0.09),
                );
                if let Some(icon) = symbol("arrow.counterclockwise", 9.5, &NSColor::labelColor()) {
                    let size = icon.size();
                    icon.drawInRect(NSRect::new(
                        NSPoint::new(rect.origin.x + 8.0, y + 0.5 - size.height / 2.0),
                        size,
                    ));
                }
                draw_text(
                    words,
                    NSPoint::new(rect.origin.x + 21.0, y - 7.0),
                    &small,
                    &NSColor::labelColor(),
                );
                self.ivars().rewind_rect.set(rect);
                right -= bw + 8.0;
            } else {
                let ink = tertiary.colorWithAlphaComponent(fade * r);
                if c.status != Status::Running {
                    let time = time_text(c.at);
                    let tw = text_width(&time, &small);
                    right -= tw;
                    draw_text(&time, NSPoint::new(right, y + lift - 7.0), &small, &ink);
                    right -= 14.0;
                }
                if c.files > 0 {
                    let files = format!("{} file{}", c.files, if c.files == 1 { "" } else { "s" });
                    let fw = text_width(&files, &small);
                    right -= fw;
                    draw_text(&files, NSPoint::new(right, y + lift - 7.0), &small, &ink);
                    if let Some(icon) = symbol("folder.fill", 9.0, &ink) {
                        let size = icon.size();
                        right -= size.width + 4.0;
                        icon.drawInRect(NSRect::new(
                            NSPoint::new(right, y + lift - size.height / 2.0),
                            size,
                        ));
                    }
                    right -= 10.0;
                }
            }

            // Tags after the title: Failed, Stopped, Attempt 2.
            let mut tags: Vec<(String, Retained<NSColor>)> = Vec::new();
            match c.status {
                Status::Failed => tags.push(("Failed".into(), NSColor::systemRedColor())),
                Status::Stopped => tags.push(("Stopped".into(), secondary.clone())),
                _ => {}
            }
            let starts_attempt = attempts[i] > 1
                && !history.list[..i]
                    .iter()
                    .any(|o| attempts[o.id] == attempts[i]);
            if starts_attempt {
                tags.push((format!("Attempt {}", attempts[i]), secondary.clone()));
            }
            let tag_font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
            let tags_width: f64 = tags
                .iter()
                .map(|(w, _)| text_width(w, &tag_font) + 18.0)
                .sum();
            let title = fit(&c.title, &title_font, right - tx - tags_width - 6.0);
            let ink = NSColor::labelColor().colorWithAlphaComponent(fade * r);
            let tw = if c.status == Status::Running {
                shimmer(&title, NSPoint::new(tx, y + lift - 8.0), &title_font, t)
            } else {
                draw_text(&title, NSPoint::new(tx, y + lift - 8.0), &title_font, &ink)
            };
            let mut gx = tx + tw + 8.0;
            for (words, color) in tags {
                let gw = text_width(&words, &tag_font) + 12.0;
                let rect = NSRect::new(NSPoint::new(gx, y + lift - 8.0), NSSize::new(gw, 16.0));
                round_rect(rect, 4.0, &color.colorWithAlphaComponent(0.14 * fade));
                draw_text(
                    &words,
                    NSPoint::new(gx + 6.0, y + lift - 6.5),
                    &tag_font,
                    &color.colorWithAlphaComponent(fade),
                );
                gx += gw + 6.0;
            }
        }
    }
}

/// Cuts `words` to fit `width`, with an ellipsis.
fn fit(words: &str, font: &NSFont, width: f64) -> String {
    if width <= 0.0 {
        return String::new();
    }
    if text_width(words, font) <= width {
        return words.to_string();
    }
    let mut chars: Vec<char> = words.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let cut = chars.iter().collect::<String>().trim_end().to_string() + "…";
        if text_width(&cut, font) <= width {
            return cut;
        }
    }
    String::new()
}

/// Text with a soft light passing over it; returns its width.
fn shimmer(words: &str, at: NSPoint, font: &NSFont, t: f64) -> f64 {
    let total = text_width(words, font);
    let center = (t * 110.0).rem_euclid(total + 140.0) - 70.0;
    let mut x = at.x;
    for ch in words.chars() {
        let letter = ch.to_string();
        let w = text_width(&letter, font);
        let d = (x - at.x + w / 2.0 - center) / 30.0;
        let light = if reduce_motion() { 0.6 } else { (-d * d).exp() };
        let color = NSColor::labelColor().colorWithAlphaComponent(0.45 + 0.5 * light);
        draw_text(&letter, NSPoint::new(x, at.y), font, &color);
        x += w;
    }
    total
}

// ---- The button at the top of the chat, and the card it opens.

pub struct Checkpoints {
    pub button: Retained<NSButton>,
    content: Retained<NSView>,
    panel: Retained<NSBox>,
    card: Retained<Card>,
    cover: Retained<Cover>,
    open: Cell<bool>,
}

impl Checkpoints {
    pub fn new(
        mtm: MainThreadMarker,
        content: &NSView,
        target: &objc2::runtime::AnyObject,
    ) -> Rc<Checkpoints> {
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("arrow.triangle.branch"),
            Some(ns_string!("Checkpoints")),
        )
        .unwrap();
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(13.0, 0.0);
        let image = image.imageWithSymbolConfiguration(&config).unwrap_or(image);
        let button = unsafe {
            NSButton::buttonWithImage_target_action(
                &image,
                Some(target),
                Some(objc2::sel!(toggleCheckpoints:)),
                mtm,
            )
        };
        button.setBordered(false);
        button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        button.setToolTip(Some(ns_string!(
            "Checkpoints: rewind this chat to an earlier turn"
        )));
        button.setHidden(true);
        let card = Card::new(mtm);
        let panel = NSBox::new(mtm);
        panel.setBoxType(NSBoxType::Custom);
        panel.setTitlePosition(NSTitlePosition::NoTitle);
        panel.setCornerRadius(14.0);
        panel.setBorderWidth(1.0);
        panel.setBorderColor(&NSColor::separatorColor());
        panel.setFillColor(&NSColor::windowBackgroundColor());
        panel.setContentViewMargins(NSSize::new(0.0, 0.0));
        panel.setWantsLayer(true);
        let shadow = NSShadow::new();
        shadow.setShadowBlurRadius(18.0);
        shadow.setShadowColor(Some(&NSColor::blackColor().colorWithAlphaComponent(0.25)));
        panel.setShadow(Some(&shadow));
        if let Some(inside) = panel.contentView() {
            inside.addSubview(&card);
        }
        let cover = Cover::alloc(mtm).set_ivars(CoverIvars::default());
        let cover: Retained<Cover> = unsafe { msg_send![super(cover), init] };
        cover.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        Rc::new(Checkpoints {
            button,
            content: content.retain(),
            panel,
            card,
            cover,
            open: Cell::new(false),
        })
    }

    /// The open chat's checkpoints, and its title for the bar on top.
    pub fn set_history(&self, history: &History, task: &str) {
        let t = now();
        {
            let mut seen = self.card.ivars().seen.borrow_mut();
            let fresh = seen.len() < history.list.len() && self.open.get();
            seen.truncate(history.list.len());
            while seen.len() < history.list.len() {
                seen.push(if fresh { t } else { t - 10.0 });
            }
        }
        *self.card.ivars().history.borrow_mut() = history.clone();
        *self.card.ivars().task.borrow_mut() = task.to_string();
        if let Some(head) = history.head {
            self.card.keep_in_view(head);
        }
        self.button.setHidden(history.list.is_empty());
        if history.list.is_empty() {
            self.close();
        }
        self.layout();
        self.card.setNeedsDisplay(true);
    }

    /// Whether the chat's agent is working.
    pub fn set_busy(&self, busy: bool) {
        self.card.ivars().busy.set(busy);
        self.card.setNeedsDisplay(true);
    }

    pub fn toggle(&self) {
        if self.open.get() {
            self.close();
        } else {
            self.show();
        }
    }

    fn show(&self) {
        self.open.set(true);
        self.cover.setFrame(self.content.bounds());
        self.content.addSubview(&self.cover);
        self.content.addSubview(&self.panel);
        self.layout();
        if !reduce_motion() {
            self.panel.setAlphaValue(0.0);
            self.panel.animator().setAlphaValue(1.0);
        }
        if let Some(window) = self.content.window() {
            window.makeFirstResponder(Some(&self.card));
        }
    }

    pub fn close(&self) {
        if !self.open.replace(false) {
            return;
        }
        self.card.ivars().hovered.set(None);
        self.card.ivars().focused.set(None);
        self.panel.removeFromSuperview();
        self.cover.removeFromSuperview();
    }

    /// Places the card under the button, its right edge with the button's.
    fn layout(&self) {
        if !self.open.get() {
            return;
        }
        let height = self.card.height();
        let button = self
            .button
            .convertRect_toView(self.button.bounds(), Some(&self.content));
        let bounds = self.content.bounds();
        let x = (button.origin.x + button.size.width + 6.0 - WIDTH)
            .clamp(8.0, (bounds.size.width - WIDTH - 8.0).max(8.0));
        let y = (button.origin.y - height - 8.0).max(8.0);
        self.panel
            .setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH, height)));
        self.card.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH, height),
        ));
        self.card.setNeedsDisplay(true);
    }

    /// Called every frame: runs the motion, and returns the checkpoint the
    /// card asked to rewind to, if any.
    pub fn tick(&self) -> Option<usize> {
        if self.cover.ivars().closed.take() || self.card.ivars().close.take() {
            self.close();
        }
        if self.open.get() && self.card.moving() {
            self.card.setNeedsDisplay(true);
        }
        let asked = self.card.ivars().rewind.take()?;
        let history = self.card.ivars().history.borrow();
        let allowed = !self.card.ivars().busy.get()
            && history.head != Some(asked)
            && history
                .list
                .get(asked)
                .is_some_and(|c| c.status != Status::Running);
        allowed.then_some(asked)
    }
}
