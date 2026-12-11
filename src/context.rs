//! The context meter: a small ring in the message box that fills as the
//! chat uses up the model's context window, and the card it opens. The
//! card shows the window as a field of cells, one color per part (system
//! prompt, tools, skills, conversation, memory), with the parts listed
//! under it. Pointing at a part lights its cells and rolls the big number
//! to it; changes sweep through the field cell by cell; Compact makes the
//! conversation's cells shimmer while the agent shortens it.
//!
//! The numbers come from the agents themselves (Claude Code's `/context`
//! and turn usage, Codex's session log, Ollama's token counts). Gerb does
//! not count tokens on its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::ContextUse;
use crate::status::{now, reduce_motion};

const WIDTH: f64 = 316.0;
const SIDE: f64 = 16.0;
const CELLS: usize = 216;
const COLUMNS: usize = 36;
const GAP: f64 = 2.0;
const ROW: f64 = 25.0;
/// From this share of the window the meter warns, and the last row says
/// how much is left; from `FULL` the window counts as full.
const WARN_AT: f64 = 0.8;
const FULL: f64 = 0.95;

/// What the card asks the window to do, picked up on the next tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Compact,
    NewChat,
}

/// A part's color, by its name.
fn part_color(label: &str) -> Retained<NSColor> {
    let (r, g, b) = match label {
        "System prompt" => (0.42, 0.66, 0.98),
        "Tools" => (0.33, 0.47, 0.83),
        "Skills" | "Files" => (0.27, 0.36, 0.60),
        "Conversation" => (0.70, 0.58, 0.95),
        "Memory" => (0.47, 0.78, 0.49),
        _ => (0.55, 0.55, 0.58),
    };
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

fn amber() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.93, 0.70, 0.25, 1.0)
}

fn green() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.36, 0.74, 0.43, 1.0)
}

/// 88_700 reads "88.7K", 200_000 "200K", 1_000_000 "1M".
pub fn short(tokens: f64) -> String {
    let tokens = tokens.max(0.0);
    let (value, unit) = if tokens >= 999_950.0 {
        (tokens / 1_000_000.0, "M")
    } else if tokens >= 1000.0 {
        (tokens / 1000.0, "K")
    } else {
        return format!("{}", tokens.round() as u64);
    };
    let text = if value >= 100.0 {
        format!("{}", value.round() as u64)
    } else {
        format!("{value:.1}")
    };
    format!("{}{unit}", text.trim_end_matches(".0"))
}

/// Which part each cell belongs to, filling the field in order. One cell
/// stands for limit / cells tokens; a part with tokens gets at least one.
pub fn cell_owners(usage: &ContextUse) -> Vec<Option<usize>> {
    let mut owners = vec![None; CELLS];
    if usage.limit == 0 {
        return owners;
    }
    let per_cell = usage.limit as f64 / CELLS as f64;
    let mut next = 0;
    for (index, (_, tokens)) in usage.parts.iter().enumerate() {
        if *tokens == 0 {
            continue;
        }
        let count = ((*tokens as f64 / per_cell).round() as usize).max(1);
        for _ in 0..count {
            if next >= CELLS {
                break;
            }
            owners[next] = Some(index);
            next += 1;
        }
    }
    owners
}

pub(crate) fn attributes(
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: [&NSString; 2] = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    NSDictionary::from_slices(&keys, &values)
}

pub(crate) fn draw_text(words: &str, at: NSPoint, font: &NSFont, color: &NSColor) -> f64 {
    let string = NSString::from_str(words);
    let attributes = attributes(font, color);
    unsafe { string.drawAtPoint_withAttributes(at, Some(&attributes)) };
    unsafe { string.sizeWithAttributes(Some(&attributes)) }.width
}

pub(crate) fn text_width(words: &str, font: &NSFont) -> f64 {
    let attributes = attributes(font, &NSColor::labelColor());
    unsafe { NSString::from_str(words).sizeWithAttributes(Some(&attributes)) }.width
}

pub(crate) fn round_rect(rect: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
}

pub(crate) fn stroke_round_rect(rect: NSRect, radius: f64, color: &NSColor) {
    color.setStroke();
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);
    path.setLineWidth(1.0);
    path.stroke();
}

pub(crate) fn symbol(name: &str, size: f64, color: &NSColor) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, 0.0);
    let image = image.imageWithSymbolConfiguration(&config)?;
    let tinted = NSImage::imageWithSize_flipped_drawingHandler(
        image.size(),
        false,
        &block2::RcBlock::new({
            let image = image.clone();
            let color = color.retain();
            move |rect: NSRect| {
                image.drawInRect(rect);
                color.set();
                NSRectFillUsingOperation(rect, NSCompositingOperation::SourceAtop);
                objc2::runtime::Bool::YES
            }
        }),
    );
    Some(tinted)
}

pub(crate) fn mid(rect: NSRect) -> (f64, f64) {
    (
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    )
}

fn inside(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

// ---- The ring in the message box.

pub struct RingIvars {
    /// The share of the window in use, 0 to 1; None before the first turn.
    share: Cell<Option<f64>>,
    /// What the ring draws now; it eases toward `share`.
    shown: Cell<f64>,
    hover: Cell<bool>,
    open: Cell<bool>,
    clicked: Cell<bool>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `Ring` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = RingIvars]
    pub struct Ring;

    impl Ring {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            NSSize::new(22.0, 22.0)
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.ivars().clicked.set(true);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hover.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            if self.ivars().hover.get() || self.ivars().open.get() {
                let fill = NSColor::labelColor().colorWithAlphaComponent(0.08);
                round_rect(bounds, bounds.size.height / 2.0, &fill);
            }
            let (cx, cy) = mid(bounds);
            let radius = 6.0;
            let track = NSBezierPath::bezierPath();
            track.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle(
                NSPoint::new(cx, cy),
                radius,
                0.0,
                360.0,
            );
            track.setLineWidth(2.0);
            NSColor::labelColor().colorWithAlphaComponent(0.15).setStroke();
            track.stroke();
            let share = self.ivars().shown.get();
            if share > 0.0 {
                let color = if share >= FULL {
                    NSColor::systemRedColor()
                } else if share >= WARN_AT {
                    amber()
                } else {
                    NSColor::secondaryLabelColor()
                };
                let arc = NSBezierPath::bezierPath();
                // Clockwise from twelve o'clock.
                arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
                    NSPoint::new(cx, cy),
                    radius,
                    90.0,
                    90.0 - 360.0 * share.clamp(0.02, 1.0),
                    true,
                );
                arc.setLineWidth(2.0);
                arc.setLineCapStyle(NSLineCapStyle::Round);
                color.setStroke();
                arc.stroke();
            }
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("AXButton"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("Context window"))
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_press(&self) -> bool {
            self.ivars().clicked.set(true);
            true
        }
    }
);

impl Ring {
    fn new(mtm: MainThreadMarker) -> Retained<Ring> {
        let this = Ring::alloc(mtm).set_ivars(RingIvars {
            share: Cell::new(None),
            shown: Cell::new(0.0),
            hover: Cell::new(false),
            open: Cell::new(false),
            clicked: Cell::new(false),
        });
        let ring: Retained<Ring> = unsafe { msg_send![super(this), init] };
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&ring),
                None,
            )
        };
        ring.addTrackingArea(&area);
        ring.setContentHuggingPriority_forOrientation(
            750.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        ring
    }
}

// ---- The card.

pub struct CardIvars {
    usage: RefCell<Option<ContextUse>>,
    /// The model's name and logo for the tag in the head.
    model: RefCell<(String, String)>,
    /// The part under the pointer, by index.
    hovered: Cell<Option<usize>>,
    /// The big number now, rolling toward its target.
    number: Cell<f64>,
    number_from: Cell<f64>,
    number_since: Cell<f64>,
    /// Each cell's part before and after the last change, and when the
    /// change began sweeping through the field.
    from: RefCell<Vec<Option<usize>>>,
    to: RefCell<Vec<Option<usize>>>,
    swept: Cell<f64>,
    /// Compacting: since when, or None.
    compacting: Cell<Option<f64>>,
    /// When the Compacted check appeared, so it can fade.
    compacted: Cell<Option<f64>>,
    /// Whether Compact is offered (Claude Code can compact; others can't).
    can_compact: Cell<bool>,
    request: Cell<Option<Request>>,
    /// Where the clickable things were drawn.
    compact_rect: Cell<NSRect>,
    action_rect: Cell<NSRect>,
    row_rects: RefCell<Vec<NSRect>>,
    field_rect: Cell<NSRect>,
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

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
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
            if self.compact_offered() && inside(self.ivars().compact_rect.get(), point) {
                self.ivars().request.set(Some(Request::Compact));
            } else if inside(self.ivars().action_rect.get(), point) {
                self.ivars().request.set(Some(Request::NewChat));
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("AXGroup"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            let usage = self.ivars().usage.borrow();
            let words = match usage.as_ref() {
                Some(u) => format!(
                    "Context window: {} of {} tokens used, {} percent",
                    short(u.used as f64),
                    short(u.limit as f64),
                    (u.share() * 100.0).round()
                ),
                None => "Context window: nothing used yet".to_string(),
            };
            Some(NSString::from_str(&words))
        }
    }
);

impl Card {
    fn new(mtm: MainThreadMarker) -> Retained<Card> {
        let this = Card::alloc(mtm).set_ivars(CardIvars {
            usage: RefCell::new(None),
            model: RefCell::new((String::new(), String::new())),
            hovered: Cell::new(None),
            number: Cell::new(0.0),
            number_from: Cell::new(0.0),
            number_since: Cell::new(0.0),
            from: RefCell::new(vec![None; CELLS]),
            to: RefCell::new(vec![None; CELLS]),
            swept: Cell::new(0.0),
            compacting: Cell::new(None),
            compacted: Cell::new(None),
            can_compact: Cell::new(false),
            request: Cell::new(None),
            compact_rect: Cell::new(NSRect::ZERO),
            action_rect: Cell::new(NSRect::ZERO),
            row_rects: RefCell::new(Vec::new()),
            field_rect: Cell::new(NSRect::ZERO),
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

    fn parts_len(&self) -> usize {
        self.ivars()
            .usage
            .borrow()
            .as_ref()
            .map_or(0, |u| u.parts.len())
    }

    fn height(&self) -> f64 {
        let rows = self.parts_len().max(1) as f64;
        let cell = cell_size();
        let field = (CELLS / COLUMNS) as f64 * (cell + GAP) - GAP;
        // Head, number, field, rows, last row.
        16.0 + 20.0 + 12.0 + 32.0 + 12.0 + field + 12.0 + rows * ROW + 10.0 + 44.0
    }

    fn compact_offered(&self) -> bool {
        self.ivars().can_compact.get()
            && self.ivars().compacting.get().is_none()
            && self.ivars().compacted.get().is_none()
            && self
                .ivars()
                .usage
                .borrow()
                .as_ref()
                .is_some_and(|u| u.part("Conversation") > 0)
    }

    /// The number the big figure rolls toward: the part under the pointer,
    /// or everything used.
    fn target_number(&self) -> f64 {
        let usage = self.ivars().usage.borrow();
        let Some(usage) = usage.as_ref() else {
            return 0.0;
        };
        match self.ivars().hovered.get() {
            Some(index) => usage.parts.get(index).map_or(0, |p| p.1) as f64,
            None => usage.used as f64,
        }
    }

    fn roll_to_target(&self) {
        self.ivars().number_from.set(self.ivars().number.get());
        self.ivars().number_since.set(now());
    }

    fn hover_at(&self, point: Option<NSPoint>) {
        let mut hovered = None;
        if let Some(point) = point {
            for (index, rect) in self.ivars().row_rects.borrow().iter().enumerate() {
                if inside(*rect, point) {
                    hovered = Some(index);
                }
            }
            let field = self.ivars().field_rect.get();
            if hovered.is_none() && inside(field, point) {
                let cell = cell_size();
                let column = ((point.x - field.origin.x) / (cell + GAP)) as usize;
                let row = ((point.y - field.origin.y) / (cell + GAP)) as usize;
                let index = row * COLUMNS + column.min(COLUMNS - 1);
                hovered = self.ivars().to.borrow().get(index).copied().flatten();
            }
        }
        if self.ivars().hovered.replace(hovered) != hovered {
            self.roll_to_target();
            self.setNeedsDisplay(true);
        }
    }

    fn set_usage(&self, usage: ContextUse) {
        let saved = usage.saved;
        let owners = cell_owners(&usage);
        *self.ivars().from.borrow_mut() = self.shown_owners();
        *self.ivars().to.borrow_mut() = owners;
        self.ivars().swept.set(now());
        *self.ivars().usage.borrow_mut() = Some(usage);
        if self.ivars().compacting.take().is_some() || saved.is_some() {
            self.ivars().compacted.set(Some(now()));
        }
        self.roll_to_target();
        self.setNeedsDisplay(true);
    }

    /// Each cell's part as drawn this moment, part way through a sweep.
    fn shown_owners(&self) -> Vec<Option<usize>> {
        let from = self.ivars().from.borrow();
        let to = self.ivars().to.borrow();
        let age = now() - self.ivars().swept.get();
        (0..CELLS)
            .map(|i| {
                if age >= sweep_delay(i) {
                    to[i]
                } else {
                    from[i]
                }
            })
            .collect()
    }

    /// True while something on the card still moves.
    fn moving(&self) -> bool {
        let t = now();
        t - self.ivars().swept.get() < sweep_delay(CELLS) + 0.2
            || t - self.ivars().number_since.get() < 0.6
            || self.ivars().compacting.get().is_some()
            || self
                .ivars()
                .compacted
                .get()
                .is_some_and(|since| t - since < 3.0)
    }

    fn draw(&self) {
        let usage = self.ivars().usage.borrow().clone();
        let bounds = self.bounds();
        let width = bounds.size.width;
        let t = now();
        let mut y = 16.0;

        // Head: the title and the model's tag.
        let title_font = NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightMedium });
        draw_text(
            "Context window",
            NSPoint::new(SIDE, y + 2.0),
            &title_font,
            &NSColor::labelColor(),
        );
        let (model, logo) = self.ivars().model.borrow().clone();
        if !model.is_empty() {
            let tag_font = NSFont::monospacedSystemFontOfSize_weight(10.5, 0.0);
            let text = text_width(&model, &tag_font);
            let tag = NSRect::new(
                NSPoint::new(width - SIDE - text - 30.0, y),
                NSSize::new(text + 30.0, 20.0),
            );
            round_rect(
                tag,
                6.0,
                &NSColor::labelColor().colorWithAlphaComponent(0.07),
            );
            stroke_round_rect(
                tag,
                6.0,
                &NSColor::labelColor().colorWithAlphaComponent(0.08),
            );
            let icon = crate::icons::colored(&logo, 12.0, &NSColor::secondaryLabelColor());
            icon.drawInRect(NSRect::new(
                NSPoint::new(tag.origin.x + 7.0, y + 4.0),
                NSSize::new(12.0, 12.0),
            ));
            draw_text(
                &model,
                NSPoint::new(tag.origin.x + 23.0, y + 3.0),
                &tag_font,
                &NSColor::secondaryLabelColor(),
            );
        }
        y += 20.0 + 12.0;

        // The big number, rolling, and the share of the window.
        let target = self.target_number();
        let since = self.ivars().number_since.get();
        let p = if reduce_motion() {
            1.0
        } else {
            ((t - since) / 0.5).clamp(0.0, 1.0)
        };
        let eased = 1.0 - (1.0 - p).powi(3);
        let from = self.ivars().number_from.get();
        let number = from + (target - from) * eased;
        self.ivars().number.set(number);
        let big =
            NSFont::monospacedDigitSystemFontOfSize_weight(26.0, unsafe { NSFontWeightMedium });
        let number_width = draw_text(
            &short(number),
            NSPoint::new(SIDE - 1.0, y - 2.0),
            &big,
            &NSColor::labelColor(),
        );
        let small = NSFont::systemFontOfSize(11.5);
        let limit = usage.as_ref().map_or(0, |u| u.limit);
        let of = match self
            .ivars()
            .hovered
            .get()
            .and_then(|i| usage.as_ref()?.parts.get(i).cloned())
        {
            Some((label, _)) => format!("{label}, of {} tokens", short(limit as f64)),
            None => format!("of {} tokens", short(limit as f64)),
        };
        draw_text(
            &of,
            NSPoint::new(SIDE + number_width + 6.0, y + 11.0),
            &small,
            &NSColor::secondaryLabelColor(),
        );
        let share = usage.as_ref().map_or(0.0, |u| u.share());
        let percent = format!("{}%", (share * 100.0).round());
        let tag_font =
            NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
        let tag_width = text_width(&percent, &tag_font) + 12.0;
        let tag = NSRect::new(
            NSPoint::new(width - SIDE - tag_width, y + 7.0),
            NSSize::new(tag_width, 19.0),
        );
        let (fill, ink) = if share >= FULL {
            (
                NSColor::systemRedColor().colorWithAlphaComponent(0.18),
                NSColor::systemRedColor(),
            )
        } else if share >= WARN_AT {
            (amber().colorWithAlphaComponent(0.18), amber())
        } else {
            (
                NSColor::labelColor().colorWithAlphaComponent(0.07),
                NSColor::secondaryLabelColor(),
            )
        };
        round_rect(tag, 5.0, &fill);
        draw_text(
            &percent,
            NSPoint::new(tag.origin.x + 6.0, tag.origin.y + 2.5),
            &tag_font,
            &ink,
        );
        y += 32.0 + 12.0;

        // The field of cells.
        let cell = cell_size();
        let rows = CELLS / COLUMNS;
        let field = NSRect::new(
            NSPoint::new(SIDE, y),
            NSSize::new(width - 2.0 * SIDE, rows as f64 * (cell + GAP) - GAP),
        );
        self.ivars().field_rect.set(field);
        let owners = self.shown_owners();
        let hovered = self.ivars().hovered.get();
        let compacting = self.ivars().compacting.get();
        let parts: Vec<(String, u64)> = usage.as_ref().map(|u| u.parts.clone()).unwrap_or_default();
        let empty = NSColor::labelColor().colorWithAlphaComponent(0.08);
        for (i, owner) in owners.iter().enumerate() {
            let column = i % COLUMNS;
            let row = i / COLUMNS;
            let rect = NSRect::new(
                NSPoint::new(
                    SIDE + column as f64 * (cell + GAP),
                    y + row as f64 * (cell + GAP),
                ),
                NSSize::new(cell, cell),
            );
            let color = match owner {
                Some(part) => {
                    let label = parts.get(*part).map_or("", |p| p.0.as_str());
                    let mut alpha = 1.0;
                    if hovered.is_some_and(|h| h != *part) {
                        alpha = 0.25;
                    }
                    // A lighter wave runs through the conversation while
                    // it is being compacted.
                    if let (Some(since), "Conversation") = (compacting, label) {
                        let wave = ((t - since) * 6.0 - i as f64 * 0.18).sin() * 0.5 + 0.5;
                        alpha = 0.45 + 0.55 * wave;
                    }
                    part_color(label).colorWithAlphaComponent(alpha)
                }
                None => empty.clone(),
            };
            round_rect(rect, 1.5, &color);
        }
        y += field.size.height + 12.0;

        // The parts, one row each.
        let label_font = NSFont::systemFontOfSize(12.5);
        let value_font = NSFont::monospacedDigitSystemFontOfSize_weight(12.0, 0.0);
        let mut row_rects = Vec::new();
        let show_compact = self.compact_offered();
        for (index, (label, tokens)) in parts.iter().enumerate() {
            let rect = NSRect::new(
                NSPoint::new(SIDE - 6.0, y),
                NSSize::new(width - 2.0 * SIDE + 12.0, ROW),
            );
            if hovered == Some(index) {
                round_rect(
                    rect,
                    6.0,
                    &NSColor::labelColor().colorWithAlphaComponent(0.06),
                );
            }
            let dim = hovered.is_some_and(|h| h != index);
            let ink = if dim {
                NSColor::tertiaryLabelColor()
            } else {
                NSColor::labelColor()
            };
            round_rect(
                NSRect::new(NSPoint::new(SIDE, y + 8.5), NSSize::new(8.0, 8.0)),
                2.0,
                &part_color(label).colorWithAlphaComponent(if dim { 0.35 } else { 1.0 }),
            );
            draw_text(label, NSPoint::new(SIDE + 16.0, y + 4.0), &label_font, &ink);
            let value = short(*tokens as f64);
            let value_width = text_width(&value, &value_font);
            draw_text(
                &value,
                NSPoint::new(width - SIDE - value_width, y + 5.0),
                &value_font,
                &NSColor::secondaryLabelColor(),
            );
            if label == "Conversation" {
                self.draw_compact(t, width - SIDE - value_width - 10.0, y, show_compact);
            }
            row_rects.push(rect);
            y += ROW;
        }
        *self.ivars().row_rects.borrow_mut() = row_rects;
        y += 10.0;

        // The last row: a caption, and New chat.
        NSColor::separatorColor().setFill();
        NSRectFill(NSRect::new(NSPoint::new(0.0, y), NSSize::new(width, 1.0)));
        y += 1.0;
        let caption_font = NSFont::systemFontOfSize(11.5);
        let caption: Option<(String, Retained<NSColor>)> = if let Some(since) = compacting {
            // The word shimmers while it waits.
            let wave = ((t - since) * 4.0).sin() * 0.25 + 0.6;
            Some((
                "Compacting…".into(),
                NSColor::labelColor().colorWithAlphaComponent(wave),
            ))
        } else if let Some(saved) = usage.as_ref().and_then(|u| u.saved) {
            Some((format!("Saved {} tokens", short(saved as f64)), green()))
        } else if share >= FULL {
            Some(("The window is full".into(), NSColor::systemRedColor()))
        } else if share >= WARN_AT {
            Some((
                format!(
                    "{} left",
                    short(limit.saturating_sub(usage.as_ref().map_or(0, |u| u.used)) as f64)
                ),
                amber(),
            ))
        } else {
            None
        };
        if let Some((words, color)) = caption {
            draw_text(&words, NSPoint::new(SIDE, y + 13.0), &caption_font, &color);
        }
        let action_font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium });
        let words = "New chat";
        let action_width = text_width(words, &action_font) + 34.0;
        let action = NSRect::new(
            NSPoint::new(width - SIDE - action_width + 6.0, y + 9.0),
            NSSize::new(action_width, 24.0),
        );
        round_rect(
            action,
            6.0,
            &NSColor::labelColor().colorWithAlphaComponent(0.04),
        );
        stroke_round_rect(
            action,
            6.0,
            &NSColor::labelColor().colorWithAlphaComponent(0.12),
        );
        draw_text(
            words,
            NSPoint::new(action.origin.x + 10.0, action.origin.y + 4.0),
            &action_font,
            &NSColor::labelColor(),
        );
        if let Some(arrow) = symbol("arrow.right", 10.0, &NSColor::secondaryLabelColor()) {
            let size = arrow.size();
            arrow.drawInRect(NSRect::new(
                NSPoint::new(
                    action.origin.x + action_width - 20.0,
                    action.origin.y + 12.0 - size.height / 2.0,
                ),
                size,
            ));
        }
        self.ivars().action_rect.set(action);
    }

    /// Compact, or the green check after it, at the right of the row.
    fn draw_compact(&self, t: f64, right: f64, y: f64, offered: bool) {
        let font = NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium });
        if let Some(since) = self.ivars().compacted.get() {
            let age = t - since;
            if age > 3.0 {
                return;
            }
            // It morphs in, holds, then fades away.
            let alpha = if age < 2.2 {
                (age / 0.2).min(1.0)
            } else {
                1.0 - (age - 2.2) / 0.8
            };
            let words = "Compacted";
            let w = text_width(words, &font) + 30.0;
            let rect = NSRect::new(NSPoint::new(right - w, y + 3.0), NSSize::new(w, 19.0));
            round_rect(rect, 5.0, &green().colorWithAlphaComponent(0.16 * alpha));
            if let Some(check) = symbol("checkmark", 9.0, &green().colorWithAlphaComponent(alpha)) {
                let size = check.size();
                check.drawInRect(NSRect::new(
                    NSPoint::new(rect.origin.x + 7.0, y + 12.5 - size.height / 2.0),
                    size,
                ));
            }
            draw_text(
                words,
                NSPoint::new(rect.origin.x + 20.0, y + 5.0),
                &font,
                &green().colorWithAlphaComponent(alpha),
            );
            return;
        }
        if !offered && self.ivars().compacting.get().is_none() {
            self.ivars().compact_rect.set(NSRect::ZERO);
            return;
        }
        let words = "Compact";
        let w = text_width(words, &font) + 30.0;
        let rect = NSRect::new(NSPoint::new(right - w, y + 3.0), NSSize::new(w, 19.0));
        let busy = self.ivars().compacting.get().is_some();
        round_rect(
            rect,
            5.0,
            &NSColor::labelColor().colorWithAlphaComponent(if busy { 0.04 } else { 0.07 }),
        );
        let ink = if busy {
            NSColor::tertiaryLabelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        if let Some(icon) = symbol("arrow.down.right.and.arrow.up.left", 9.0, &ink) {
            let size = icon.size();
            icon.drawInRect(NSRect::new(
                NSPoint::new(rect.origin.x + 7.0, y + 12.5 - size.height / 2.0),
                size,
            ));
        }
        draw_text(
            words,
            NSPoint::new(rect.origin.x + 20.0, y + 5.0),
            &font,
            &ink,
        );
        self.ivars().compact_rect.set(rect);
    }
}

fn cell_size() -> f64 {
    (WIDTH - 2.0 * SIDE - (COLUMNS as f64 - 1.0) * GAP) / COLUMNS as f64
}

/// A change reaches cell `i` this long after it starts, left to right.
fn sweep_delay(i: usize) -> f64 {
    if reduce_motion() {
        0.0
    } else {
        i as f64 * 0.0035
    }
}

// ---- The see-through cover that closes the card on a click outside it.

#[derive(Default)]
pub struct CoverIvars {
    pub(crate) closed: Cell<bool>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `Cover` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = CoverIvars]
    pub struct Cover;

    impl Cover {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.ivars().closed.set(true);
        }
    }
);

// ---- The meter: the ring, and the card it opens.

pub struct Meter {
    pub ring: Retained<Ring>,
    content: Retained<NSView>,
    panel: Retained<NSBox>,
    card: Retained<Card>,
    cover: Retained<Cover>,
    open: Cell<bool>,
}

impl Meter {
    pub fn new(mtm: MainThreadMarker, content: &NSView) -> Rc<Meter> {
        let ring = Ring::new(mtm);
        ring.setToolTip(Some(ns_string!(
            "Context window: how much of it this chat uses"
        )));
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
        let cover = Cover::alloc(mtm).set_ivars(CoverIvars {
            closed: Cell::new(false),
        });
        let cover: Retained<Cover> = unsafe { msg_send![super(cover), init] };
        cover.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        Rc::new(Meter {
            ring,
            content: content.retain(),
            panel,
            card,
            cover,
            open: Cell::new(false),
        })
    }

    /// The model the numbers belong to, for the tag: its id and logo.
    pub fn set_model(&self, id: &str, logo: &str) {
        *self.card.ivars().model.borrow_mut() = (id.to_string(), logo.to_string());
        self.card.setNeedsDisplay(true);
    }

    /// Whether this chat's agent can compact its conversation.
    pub fn set_can_compact(&self, can: bool) {
        self.card.ivars().can_compact.set(can);
    }

    /// New numbers from the agent.
    pub fn set_usage(&self, usage: Option<ContextUse>) {
        let ivars = self.ring.ivars();
        ivars.share.set(usage.as_ref().map(|u| u.share()));
        if let Some(u) = &usage {
            self.ring.setToolTip(Some(&NSString::from_str(&format!(
                "Context window: {} of {} tokens ({}%)",
                short(u.used as f64),
                short(u.limit as f64),
                (u.share() * 100.0).round()
            ))));
        }
        match usage {
            Some(usage) => self.card.set_usage(usage),
            None => {
                *self.card.ivars().usage.borrow_mut() = None;
                *self.card.ivars().to.borrow_mut() = vec![None; CELLS];
                *self.card.ivars().from.borrow_mut() = vec![None; CELLS];
                self.card.ivars().number.set(0.0);
                self.card.ivars().compacting.set(None);
                self.card.ivars().compacted.set(None);
                ivars.shown.set(0.0);
                self.ring.setNeedsDisplay(true);
                self.close();
            }
        }
        self.layout();
    }

    /// The compact asked for didn't happen.
    pub fn compact_failed(&self) {
        self.card.ivars().compacting.set(None);
        self.card.setNeedsDisplay(true);
    }

    pub fn has_usage(&self) -> bool {
        self.ring.ivars().share.get().is_some()
    }

    fn toggle(&self) {
        if self.open.get() {
            self.close();
        } else if self.has_usage() {
            self.show();
        }
    }

    fn show(&self) {
        self.open.set(true);
        self.ring.ivars().open.set(true);
        self.cover.setFrame(self.content.bounds());
        self.content.addSubview(&self.cover);
        self.content.addSubview(&self.panel);
        self.layout();
        if !reduce_motion() {
            self.panel.setAlphaValue(0.0);
            self.panel.animator().setAlphaValue(1.0);
        }
        self.card.roll_to_target();
        self.ring.setNeedsDisplay(true);
    }

    pub fn close(&self) {
        if !self.open.replace(false) {
            return;
        }
        self.ring.ivars().open.set(false);
        self.card.ivars().hovered.set(None);
        self.panel.removeFromSuperview();
        self.cover.removeFromSuperview();
        self.ring.setNeedsDisplay(true);
    }

    /// Places the card above the ring, inside the window.
    fn layout(&self) {
        if !self.open.get() {
            return;
        }
        let height = self.card.height();
        let ring = self
            .ring
            .convertRect_toView(self.ring.bounds(), Some(&self.content));
        let bounds = self.content.bounds();
        let x = (ring.origin.x + ring.size.width / 2.0 - WIDTH / 2.0)
            .clamp(8.0, (bounds.size.width - WIDTH - 8.0).max(8.0));
        let y = (ring.origin.y + ring.size.height + 10.0).min(bounds.size.height - height - 8.0);
        self.panel
            .setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH, height)));
        self.card.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH, height),
        ));
        self.card.setNeedsDisplay(true);
    }

    /// Called every frame: eases the ring, runs the card's motion, and
    /// returns what the card asked for, if anything.
    pub fn tick(&self) -> Option<Request> {
        let ivars = self.ring.ivars();
        if ivars.clicked.take() {
            self.toggle();
        }
        if self.cover.ivars().closed.take() {
            self.close();
        }
        let target = ivars.share.get().unwrap_or(0.0);
        let shown = ivars.shown.get();
        if (target - shown).abs() > 0.001 {
            let next = if reduce_motion() {
                target
            } else {
                shown + (target - shown) * 0.15
            };
            ivars.shown.set(next);
            self.ring.setNeedsDisplay(true);
        }
        if self.open.get() && self.card.moving() {
            self.card.setNeedsDisplay(true);
        }
        let request = self.card.ivars().request.take();
        if request == Some(Request::Compact) {
            self.card.ivars().compacting.set(Some(now()));
            self.card.setNeedsDisplay(true);
        }
        if request == Some(Request::NewChat) {
            self.close();
        }
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_read_short() {
        assert_eq!(short(88_700.0), "88.7K");
        assert_eq!(short(200_000.0), "200K");
        assert_eq!(short(4_000.0), "4K");
        assert_eq!(short(1_000_000.0), "1M");
        assert_eq!(short(512.0), "512");
    }

    #[test]
    fn parts_fill_the_field_in_order() {
        let usage = ContextUse {
            used: 30_000,
            limit: 216_000,
            parts: vec![
                ("System prompt".into(), 4_000),
                ("Tools".into(), 200),
                ("Conversation".into(), 25_800),
            ],
            saved: None,
        };
        let owners = cell_owners(&usage);
        assert_eq!(owners[..4], [Some(0); 4]);
        // A tiny part still gets one cell.
        assert_eq!(owners[4], Some(1));
        assert_eq!(owners[5], Some(2));
        assert_eq!(owners.iter().filter(|o| o.is_some()).count(), 4 + 1 + 26);
    }
}
