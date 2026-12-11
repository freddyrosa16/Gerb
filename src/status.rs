//! The status line under the newest message: a small moving icon, a label
//! with a light sweeping across it, an optional detail, and a timer. When a
//! turn ends it stays behind as "Worked for 6s" or "Failed after 6s".
//!
//! The design follows the Inline AI Status component from Rare UI
//! (rareui.com), rebuilt here by drawing with AppKit.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::ui::text;

const ICON: f64 = 14.0;
/// How long a new label or icon takes to slide and fade in, in seconds.
const SWAP: f64 = 0.22;
/// How strong the grey of the label and icons is, as a share of full text color.
const GREY: f64 = 0.55;

/// What Gerb is doing. Each has its own icon.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Thinking,
    Researching,
    Analyzing,
    Writing,
    Done,
    Error,
}

impl Kind {
    fn active(self) -> bool {
        !matches!(self, Kind::Done | Kind::Error)
    }
}

/// Seconds as the timer shows them: "6s", or "1m 05s" from a minute on.
pub fn elapsed_text(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

/// Seconds since Gerb started, the clock every animation runs on.
pub(crate) fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// True when the person turned on Reduce Motion in System Settings. Then
/// everything is drawn still.
pub(crate) fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// How far along a slide-and-fade that started at `since` is, from 0 to 1.
fn swap_progress(since: f64) -> f64 {
    if reduce_motion() {
        return 1.0;
    }
    let t = ((now() - since) / SWAP).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3) // eases out
}

pub struct IconIvars {
    kind: Cell<Kind>,
    since: Cell<f64>,
}

define_class!(
    /// The small animated icon at the start of the line.
    // SAFETY: NSView allows subclassing and `StatusIcon` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = IconIvars]
    pub struct StatusIcon;

    impl StatusIcon {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let kind = self.ivars().kind.get();
            let still = reduce_motion();
            let time = if still { 0.6 } else { now() };
            let age = if still { 10.0 } else { now() - self.ivars().since.get() };
            let p = swap_progress(self.ivars().since.get());
            let drop = (1.0 - p) * 4.0; // slides up into place
            let (shake, _) = if kind == Kind::Error && age < 0.4 {
                ((age * 45.0).sin() * 2.0 * (1.0 - age / 0.4), 0)
            } else {
                (0.0, 0)
            };
            let center = NSPoint::new(ICON / 2.0 + shake, ICON / 2.0 - drop);
            // Grey text colors already carry their own see-through amount,
            // which colorWithAlphaComponent would replace, so the grey is
            // made here from the main text color instead.
            let color = match kind {
                Kind::Error => NSColor::systemRedColor().colorWithAlphaComponent(p),
                _ => NSColor::labelColor().colorWithAlphaComponent(GREY * p),
            };
            draw_icon(kind, center, time, age, &color);
        }
    }
);

impl StatusIcon {
    pub fn new(mtm: MainThreadMarker, kind: Kind) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(IconIvars {
            kind: Cell::new(kind),
            since: Cell::new(now()),
        });
        let icon: Retained<Self> = unsafe { msg_send![super(this), init] };
        icon.widthAnchor()
            .constraintEqualToConstant(ICON)
            .setActive(true);
        icon.heightAnchor()
            .constraintEqualToConstant(ICON)
            .setActive(true);
        icon
    }

    pub fn set_kind(&self, kind: Kind) {
        if self.ivars().kind.replace(kind) != kind {
            self.ivars().since.set(now());
        }
        self.setNeedsDisplay(true);
    }

    /// Draws the next frame while there is something moving.
    pub fn animate(&self) -> bool {
        let kind = self.ivars().kind.get();
        let moving = kind.active() || now() - self.ivars().since.get() < 1.0;
        if moving && !reduce_motion() {
            self.setNeedsDisplay(true);
        }
        moving
    }
}

/// Draws one frame of an icon around `c`. `time` drives the loops and `age`
/// the one-off animations of the finished icons.
fn draw_icon(kind: Kind, c: NSPoint, time: f64, age: f64, color: &NSColor) {
    color.setFill();
    color.setStroke();
    match kind {
        // A four-pointed sparkle that turns and twinkles.
        Kind::Thinking => {
            let turn = time * 1.6;
            let size = 5.5 * (0.85 + 0.15 * (time * 4.0).sin());
            let star = NSBezierPath::bezierPath();
            for i in 0..8 {
                let r = if i % 2 == 0 { size } else { size * 0.32 };
                let a = turn + i as f64 * PI / 4.0;
                let point = NSPoint::new(c.x + r * a.cos(), c.y + r * a.sin());
                if i == 0 {
                    star.moveToPoint(point);
                } else {
                    star.lineToPoint(point);
                }
            }
            star.closePath();
            star.fill();
            let twinkle = (time * 3.0).sin().max(0.0);
            if twinkle > 0.0 {
                NSColor::labelColor()
                    .colorWithAlphaComponent(twinkle * GREY)
                    .setFill();
                dot(NSPoint::new(c.x + 5.0, c.y + 5.0), 1.1);
            }
        }
        // A magnifier moving in a small circle.
        Kind::Researching => {
            let lens = NSPoint::new(
                c.x - 1.0 + (time * 3.0).cos() * 1.5,
                c.y + 1.0 + (time * 3.0).sin() * 1.5,
            );
            let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(lens.x - 3.5, lens.y - 3.5),
                NSSize::new(7.0, 7.0),
            ));
            ring.setLineWidth(1.5);
            ring.stroke();
            line(
                &[
                    NSPoint::new(lens.x + 2.5, lens.y - 2.5),
                    NSPoint::new(lens.x + 5.0, lens.y - 5.0),
                ],
                1.6,
            );
        }
        // Three bars bouncing one after another.
        Kind::Analyzing => {
            for i in 0..3 {
                let height = 3.0 + 7.0 * (time * 5.0 + i as f64 * 0.8).sin().abs();
                let x = c.x - 4.5 + i as f64 * 3.5;
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(NSPoint::new(x - 1.1, c.y - 5.0), NSSize::new(2.2, height)),
                    1.1,
                    1.1,
                )
                .fill();
            }
        }
        // A pen drawing a wave from left to right, over and over.
        Kind::Writing => {
            let progress = (time * 0.7).rem_euclid(1.0);
            let end = (12.0 * progress) as usize + 1;
            let points: Vec<NSPoint> = (0..=end)
                .map(|step| {
                    let x = step as f64;
                    NSPoint::new(c.x - 6.0 + x, c.y - 2.0 + 2.0 * (x * 0.9).sin())
                })
                .collect();
            line(&points, 1.5);
            if let Some(tip) = points.last() {
                dot(NSPoint::new(tip.x, tip.y + 2.0), 1.4);
            }
        }
        // A check mark that draws itself.
        Kind::Done => {
            let points = [
                NSPoint::new(c.x - 4.5, c.y),
                NSPoint::new(c.x - 1.5, c.y - 3.0),
                NSPoint::new(c.x + 4.5, c.y + 3.5),
            ];
            line(&partial(&points, (age / 0.35).min(1.0)), 1.6);
        }
        // A cross; it shakes once (see `draw_rect`).
        Kind::Error => {
            let r = 3.5;
            line(
                &[
                    NSPoint::new(c.x - r, c.y - r),
                    NSPoint::new(c.x + r, c.y + r),
                ],
                1.6,
            );
            line(
                &[
                    NSPoint::new(c.x - r, c.y + r),
                    NSPoint::new(c.x + r, c.y - r),
                ],
                1.6,
            );
        }
    }
}

fn dot(at: NSPoint, radius: f64) {
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(at.x - radius, at.y - radius),
        NSSize::new(radius * 2.0, radius * 2.0),
    ))
    .fill();
}

fn line(points: &[NSPoint], width: f64) {
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(width);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    for (i, point) in points.iter().enumerate() {
        if i == 0 {
            path.moveToPoint(*point);
        } else {
            path.lineToPoint(*point);
        }
    }
    path.stroke();
}

/// The first `fraction` of a line through `points`, measured by length.
fn partial(points: &[NSPoint], fraction: f64) -> Vec<NSPoint> {
    let length = |a: NSPoint, b: NSPoint| (b.x - a.x).hypot(b.y - a.y);
    let total: f64 = points.windows(2).map(|pair| length(pair[0], pair[1])).sum();
    let mut left = total * fraction;
    let mut out = vec![points[0]];
    for pair in points.windows(2) {
        let step = length(pair[0], pair[1]);
        if left >= step {
            out.push(pair[1]);
            left -= step;
        } else {
            let t = left / step;
            out.push(NSPoint::new(
                pair[0].x + (pair[1].x - pair[0].x) * t,
                pair[0].y + (pair[1].y - pair[0].y) * t,
            ));
            break;
        }
    }
    out
}

pub struct LabelIvars {
    words: RefCell<String>,
    active: Cell<bool>,
    since: Cell<f64>,
}

define_class!(
    /// The label. While Gerb works a band of light sweeps across it.
    // SAFETY: NSView allows subclassing and `ShimmerLabel` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = LabelIvars]
    pub struct ShimmerLabel;

    impl ShimmerLabel {
        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_size(&self) -> NSSize {
            let size = measure(&self.ivars().words.borrow());
            NSSize::new(size.width.ceil() + 1.0, size.height.ceil())
        }

        // Assistive tools read the label as plain text.
        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("AXStaticText"))
        }

        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str(&self.ivars().words.borrow()))
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let words = NSString::from_str(&self.ivars().words.borrow());
            let p = swap_progress(self.ivars().since.get());
            let at = NSPoint::new(0.0, -(1.0 - p) * 4.0);
            let base = NSColor::labelColor().colorWithAlphaComponent(GREY * p);
            unsafe { words.drawAtPoint_withAttributes(at, Some(&attributes(&base))) };
            if !self.ivars().active.get() || reduce_motion() {
                return;
            }
            // The sweep: the same words drawn brighter, but only inside a
            // band that moves left to right. Three bands of falling width
            // give it soft edges.
            let width = self.bounds().size.width;
            let center = ((now() * 0.6).rem_euclid(1.0)) * (width + 80.0) - 40.0;
            let bright = NSColor::labelColor().colorWithAlphaComponent(0.3 * p);
            for band in [36.0, 22.0, 10.0] {
                NSGraphicsContext::saveGraphicsState_class();
                NSBezierPath::clipRect(NSRect::new(
                    NSPoint::new(center - band / 2.0, 0.0),
                    NSSize::new(band, self.bounds().size.height),
                ));
                unsafe { words.drawAtPoint_withAttributes(at, Some(&attributes(&bright))) };
                NSGraphicsContext::restoreGraphicsState_class();
            }
        }
    }
);

impl ShimmerLabel {
    pub fn new(mtm: MainThreadMarker, words: &str, active: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(LabelIvars {
            words: RefCell::new(words.to_string()),
            active: Cell::new(active),
            since: Cell::new(now() - SWAP), // the first words do not slide in
        });
        let label: Retained<Self> = unsafe { msg_send![super(this), init] };
        label.setContentHuggingPriority_forOrientation(
            750.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        label
    }

    pub fn set(&self, words: &str, active: bool) {
        self.ivars().active.set(active);
        if *self.ivars().words.borrow() != words {
            *self.ivars().words.borrow_mut() = words.to_string();
            self.ivars().since.set(now());
            self.invalidateIntrinsicContentSize();
        }
        self.setNeedsDisplay(true);
    }

    pub fn animate(&self) {
        let sliding = now() - self.ivars().since.get() < SWAP;
        if (self.ivars().active.get() || sliding) && !reduce_motion() {
            self.setNeedsDisplay(true);
        }
    }
}

fn font() -> Retained<NSFont> {
    NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold })
}

fn attributes(color: &NSColor) -> Retained<NSDictionary<NSAttributedStringKey, AnyObject>> {
    let font = font();
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [&font, color];
    NSDictionary::from_slices(&keys, &values)
}

fn measure(words: &str) -> NSSize {
    let attributes = attributes(&NSColor::labelColor());
    unsafe { NSString::from_str(words).sizeWithAttributes(Some(&attributes)) }
}

/// The whole line while Gerb works. Clones share the same views.
#[derive(Clone)]
pub struct StatusLine {
    pub row: Retained<NSStackView>,
    icon: Retained<StatusIcon>,
    label: Retained<ShimmerLabel>,
    detail: Retained<NSTextField>,
    timer: Retained<NSTextField>,
    /// What Gerb was doing before it stopped to ask, to go back to after.
    doing: Rc<RefCell<(Kind, String, String)>>,
}

impl StatusLine {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let icon = StatusIcon::new(mtm, Kind::Thinking);
        let label = ShimmerLabel::new(mtm, "Thinking", true);
        let small = NSFont::systemFontOfSize(12.0);
        let detail = text(mtm, "", &small, &NSColor::secondaryLabelColor());
        detail.setSelectable(false);
        detail.setMaximumNumberOfLines(1);
        detail.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        let digits =
            NSFont::monospacedDigitSystemFontOfSize_weight(12.0, unsafe { NSFontWeightRegular });
        let timer = text(mtm, "", &digits, &NSColor::secondaryLabelColor());
        timer.setSelectable(false);
        timer.setContentCompressionResistancePriority_forOrientation(
            750.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let row = NSStackView::new(mtm);
        row.setSpacing(7.0);
        row.addArrangedSubview(&icon);
        row.addArrangedSubview(&label);
        row.addArrangedSubview(&detail);
        row.addArrangedSubview(&timer);
        Self {
            row,
            icon,
            label,
            detail,
            timer,
            doing: Rc::new(RefCell::new((
                Kind::Thinking,
                "Thinking".into(),
                String::new(),
            ))),
        }
    }

    /// Shows what Gerb is doing now. `detail` can be empty.
    pub fn set(&self, kind: Kind, label: &str, detail: &str) {
        *self.doing.borrow_mut() = (kind, label.to_string(), detail.to_string());
        self.show(kind, label, detail);
    }

    /// Shows that Gerb is waiting for the person to answer a question.
    pub fn wait(&self, question: &str) {
        self.show(Kind::Thinking, "Waiting for you", question);
    }

    /// Goes back to what Gerb was doing before `wait`.
    pub fn resume(&self) {
        let (kind, label, detail) = self.doing.borrow().clone();
        self.show(kind, &label, &detail);
    }

    fn show(&self, kind: Kind, label: &str, detail: &str) {
        self.icon.set_kind(kind);
        self.label.set(label, kind.active());
        self.detail.setStringValue(&NSString::from_str(detail));
        self.detail.setHidden(detail.is_empty());
    }

    /// Moves the animations on and writes the timer.
    pub fn tick(&self, seconds: u64) {
        self.icon.animate();
        self.label.animate();
        let time = elapsed_text(seconds);
        if self.timer.stringValue().to_string() != time {
            self.timer.setStringValue(&NSString::from_str(&time));
        }
    }
}

/// The line left in the transcript once a turn ends. The window keeps the
/// returned icon ticking for a moment so its check mark can draw itself.
pub fn finished_row(
    mtm: MainThreadMarker,
    worked: bool,
    words: &str,
) -> (Retained<NSView>, Retained<StatusIcon>) {
    let icon = StatusIcon::new(mtm, if worked { Kind::Done } else { Kind::Error });
    let label = ShimmerLabel::new(mtm, words, false);
    let row = NSStackView::new(mtm);
    row.setSpacing(7.0);
    row.addArrangedSubview(&icon);
    row.addArrangedSubview(&label);
    (Retained::into_super(row), icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timer_reads_like_a_person_would_say_it() {
        assert_eq!(elapsed_text(0), "0s");
        assert_eq!(elapsed_text(6), "6s");
        assert_eq!(elapsed_text(65), "1m 05s");
        assert_eq!(elapsed_text(600), "10m 00s");
    }

    #[test]
    fn a_line_can_be_cut_short_by_length() {
        let points = [
            NSPoint::new(0.0, 0.0),
            NSPoint::new(10.0, 0.0),
            NSPoint::new(10.0, 10.0),
        ];
        assert_eq!(partial(&points, 1.0).len(), 3);
        let half = partial(&points, 0.5);
        assert_eq!(half.last().map(|p| (p.x, p.y)), Some((10.0, 0.0)));
        let quarter = partial(&points, 0.25);
        assert_eq!(quarter.last().map(|p| (p.x, p.y)), Some((5.0, 0.0)));
    }
}
