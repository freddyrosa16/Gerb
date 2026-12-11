//! The plan card: the agent's to-do list for a turn, shown in the
//! transcript as it works through it. Each step's number sits in a
//! hairline ring, turns into a spinner while the step runs, then into a
//! check on a blue disc that draws itself; the line between the numbers
//! fills blue step by step. The last row says "Running · 2 of 5" with the
//! time so far, shimmering, and "Done in 14s" at the end.
//!
//! The steps come from the agent's own to-do tools (Claude Code's TodoWrite
//! and tasks, Codex's to-do list). The agent runs its plan by itself, so
//! the card follows it; it is not a draft to edit before running.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{define_class, msg_send, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::{PlanStep, StepState};
use crate::context::{draw_text, round_rect, symbol, text_width};
use crate::status::{now, reduce_motion};

const SIDE: f64 = 14.0;
const DISC: f64 = 18.0;
const HEAD: f64 = 18.0;
const LAST_ROW: f64 = 34.0;

fn blue() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.25, 0.52, 0.98, 1.0)
}

/// How far along an animation that started at `since` is, 0 to 1.
fn progress(since: f64, length: f64) -> f64 {
    if reduce_motion() {
        return 1.0;
    }
    ((now() - since) / length).clamp(0.0, 1.0)
}

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

struct Shown {
    step: PlanStep,
    /// When the step appeared, and when it was last seen done.
    added: f64,
    done_at: Option<f64>,
}

pub struct PlanIvars {
    goal: String,
    steps: RefCell<Vec<Shown>>,
    started: f64,
    /// Seconds the turn took, once it ended.
    ended: Cell<Option<u64>>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `PlanCard` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PlanIvars]
    pub struct PlanCard;

    impl PlanCard {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            NSSize::new(-1.0, self.height())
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
            Some(NSString::from_str("AXList"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str(&self.spoken()))
        }
    }
);

impl PlanCard {
    pub fn new(mtm: MainThreadMarker, goal: &str) -> Retained<PlanCard> {
        let goal = goal.lines().next().unwrap_or("").trim().to_string();
        let this = PlanCard::alloc(mtm).set_ivars(PlanIvars {
            goal,
            steps: RefCell::new(Vec::new()),
            started: now(),
            ended: Cell::new(None),
        });
        let card: Retained<PlanCard> = unsafe { msg_send![super(this), init] };
        card.setContentCompressionResistancePriority_forOrientation(
            1000.0,
            NSLayoutConstraintOrientation::Vertical,
        );
        card
    }

    /// The agent's list as it stands now.
    pub fn set_steps(&self, steps: &[PlanStep]) {
        let t = now();
        {
            let mut shown = self.ivars().steps.borrow_mut();
            let old = std::mem::take(&mut *shown);
            for step in steps {
                let before = old
                    .iter()
                    .find(|s| s.step.id == step.id && s.step.title == step.title);
                let done_at = match (step.state, before.and_then(|b| b.done_at)) {
                    (StepState::Done, Some(at)) => Some(at),
                    (StepState::Done, None) => Some(t),
                    _ => None,
                };
                shown.push(Shown {
                    step: step.clone(),
                    added: before.map_or(t, |b| b.added),
                    done_at,
                });
            }
        }
        self.invalidateIntrinsicContentSize();
        self.setNeedsDisplay(true);
    }

    /// The turn ended after `seconds`.
    pub fn finish(&self, seconds: u64) {
        self.ivars().ended.set(Some(seconds));
        self.setNeedsDisplay(true);
    }

    /// Whether it still moves: a spinner, a check drawing, the shimmer.
    pub fn animating(&self) -> bool {
        if reduce_motion() {
            return false;
        }
        let t = now();
        self.ivars().ended.get().is_none()
            || self
                .ivars()
                .steps
                .borrow()
                .iter()
                .any(|s| t - s.added < 0.4 || s.done_at.is_some_and(|at| t - at < 0.8))
    }

    pub fn tick(&self) {
        if self.animating() {
            self.setNeedsDisplay(true);
        }
    }

    fn done_count(&self) -> usize {
        let steps = self.ivars().steps.borrow();
        steps
            .iter()
            .filter(|s| s.step.state == StepState::Done)
            .count()
    }

    fn spoken(&self) -> String {
        let steps = self.ivars().steps.borrow();
        let mut words = format!(
            "Plan: {}. {} of {} steps done.",
            self.ivars().goal,
            self.done_count(),
            steps.len()
        );
        for (n, s) in steps.iter().enumerate() {
            let state = match s.step.state {
                StepState::Waiting => "to do",
                StepState::Running => "running",
                StepState::Done => "done",
            };
            words.push_str(&format!(" Step {}, {}: {}.", n + 1, state, s.step.title));
        }
        words
    }

    fn row_height(step: &PlanStep) -> f64 {
        if step.state == StepState::Running && step.doing.is_some() {
            44.0
        } else {
            32.0
        }
    }

    fn height(&self) -> f64 {
        let rows: f64 = self
            .ivars()
            .steps
            .borrow()
            .iter()
            .map(|s| Self::row_height(&s.step))
            .sum();
        let goal = if self.ivars().goal.is_empty() {
            0.0
        } else {
            24.0
        };
        SIDE + HEAD + goal + 8.0 + rows + 6.0 + LAST_ROW
    }

    fn draw(&self) {
        let bounds = self.bounds();
        let width = bounds.size.width;
        let t = now();
        let card = NSRect::new(
            NSPoint::new(0.5, 0.5),
            NSSize::new(width - 1.0, bounds.size.height - 1.0),
        );
        round_rect(card, 12.0, &NSColor::quaternarySystemFillColor());
        NSColor::separatorColor().setStroke();
        let edge = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(card, 12.0, 12.0);
        edge.setLineWidth(1.0);
        edge.stroke();

        let steps = self.ivars().steps.borrow();
        let small = NSFont::systemFontOfSize(11.5);
        let secondary = NSColor::secondaryLabelColor();
        let tertiary = NSColor::tertiaryLabelColor();

        // Head: "Plan · 5 steps".
        let mut y = SIDE;
        if let Some(icon) = symbol("list.bullet", 10.0, &tertiary) {
            let size = icon.size();
            icon.drawInRect(NSRect::new(
                NSPoint::new(SIDE, y + 8.0 - size.height / 2.0),
                size,
            ));
        }
        let count = steps.len();
        let head = format!("Plan · {count} step{}", if count == 1 { "" } else { "s" });
        draw_text(&head, NSPoint::new(SIDE + 17.0, y), &small, &secondary);
        y += HEAD;

        if !self.ivars().goal.is_empty() {
            let bold = NSFont::systemFontOfSize_weight(14.0, unsafe { NSFontWeightSemibold });
            let goal = fit(&self.ivars().goal, &bold, width - 2.0 * SIDE);
            draw_text(
                &goal,
                NSPoint::new(SIDE, y + 2.0),
                &bold,
                &NSColor::labelColor(),
            );
            y += 24.0;
        }
        y += 8.0;

        // The steps, with the line that joins their numbers behind them.
        let cx = SIDE + 4.0 + DISC / 2.0;
        let mut centers = Vec::new();
        let mut row_y = y;
        for s in steps.iter() {
            centers.push(row_y + 4.0 + DISC / 2.0);
            row_y += Self::row_height(&s.step);
        }
        for i in 1..centers.len() {
            let (top, bottom) = (
                centers[i - 1] + DISC / 2.0 + 2.0,
                centers[i] - DISC / 2.0 - 2.0,
            );
            if bottom <= top {
                continue;
            }
            let track = NSRect::new(NSPoint::new(cx - 0.75, top), NSSize::new(1.5, bottom - top));
            round_rect(
                track,
                0.75,
                &NSColor::labelColor().colorWithAlphaComponent(0.1),
            );
            if let Some(at) = steps[i - 1].done_at {
                let p = ease_out(progress(at + 0.25, 0.35));
                let fill = NSRect::new(track.origin, NSSize::new(1.5, (bottom - top) * p));
                round_rect(fill, 0.75, &blue());
            }
        }

        let title_font = NSFont::systemFontOfSize(13.0);
        for (n, s) in steps.iter().enumerate() {
            // New steps fade up into place.
            let rise = ease_out(progress(s.added, 0.3));
            let lift = 4.0 * (1.0 - rise);
            let center = NSPoint::new(cx, centers[n] + lift);
            self.draw_number(n + 1, s, center, t, rise);

            let x = SIDE + 4.0 + DISC + 10.0;
            let ink = match s.step.state {
                StepState::Done => secondary.clone(),
                _ => NSColor::labelColor(),
            };
            let title = fit(&s.step.title, &title_font, width - x - SIDE);
            draw_text(
                &title,
                NSPoint::new(x, center.y - 8.5),
                &title_font,
                &ink.colorWithAlphaComponent(rise),
            );
            if s.step.state == StepState::Running {
                if let Some(doing) = &s.step.doing {
                    let doing = fit(doing, &small, width - x - SIDE);
                    draw_text(&doing, NSPoint::new(x, center.y + 8.0), &small, &tertiary);
                }
            }
        }
        y = row_y + 6.0;

        // The last row: how the run is going.
        NSColor::separatorColor().setFill();
        NSRectFill(NSRect::new(
            NSPoint::new(1.0, y),
            NSSize::new(width - 2.0, 1.0),
        ));
        let done = steps
            .iter()
            .filter(|s| s.step.state == StepState::Done)
            .count();
        let text_y = y + (LAST_ROW - 15.0) / 2.0;
        match self.ivars().ended.get() {
            Some(seconds) => {
                // A plan from a saved chat doesn't know how long it took.
                let time = crate::status::elapsed_text(seconds);
                let words = match (done == count, seconds) {
                    (true, 0) => "Done".to_string(),
                    (true, _) => format!("Done in {time}"),
                    (false, 0) => format!("Ended · {done} of {count} done"),
                    (false, _) => format!("Ended · {done} of {count} done · {time}"),
                };
                if done == count {
                    if let Some(check) = symbol("checkmark", 10.0, &blue()) {
                        let size = check.size();
                        check.drawInRect(NSRect::new(
                            NSPoint::new(SIDE, text_y + 7.5 - size.height / 2.0),
                            size,
                        ));
                    }
                    draw_text(
                        &words,
                        NSPoint::new(SIDE + 16.0, text_y),
                        &small,
                        &secondary,
                    );
                } else {
                    draw_text(&words, NSPoint::new(SIDE, text_y), &small, &secondary);
                }
            }
            None => {
                let at = (done + 1).min(count.max(1));
                let seconds = (t - self.ivars().started).max(0.0) as u64;
                let words = format!(
                    "Running · {at} of {count} · {}",
                    crate::status::elapsed_text(seconds)
                );
                shimmer(&words, NSPoint::new(SIDE, text_y), &small, t);
            }
        }
    }

    /// A step's number: a hairline ring, a spinner while it runs, then a
    /// check on a blue disc that draws itself.
    fn draw_number(&self, number: usize, s: &Shown, center: NSPoint, t: f64, alpha: f64) {
        let disc = NSRect::new(
            NSPoint::new(center.x - DISC / 2.0, center.y - DISC / 2.0),
            NSSize::new(DISC, DISC),
        );
        match (s.step.state, s.done_at) {
            (StepState::Done, Some(at)) => {
                let grow = ease_out(progress(at, 0.2));
                let r = DISC / 2.0 * (0.6 + 0.4 * grow);
                let oval = NSRect::new(
                    NSPoint::new(center.x - r, center.y - r),
                    NSSize::new(2.0 * r, 2.0 * r),
                );
                blue().colorWithAlphaComponent(alpha).setFill();
                NSBezierPath::bezierPathWithOvalInRect(oval).fill();
                // The check draws itself, short arm then long arm.
                let p = ease_out(progress(at + 0.1, 0.3));
                let points = [
                    NSPoint::new(center.x - 4.0, center.y + 0.2),
                    NSPoint::new(center.x - 1.2, center.y + 3.0),
                    NSPoint::new(center.x + 4.2, center.y - 3.2),
                ];
                let first = (points[1].x - points[0].x).hypot(points[1].y - points[0].y);
                let second = (points[2].x - points[1].x).hypot(points[2].y - points[1].y);
                let reach = p * (first + second);
                let path = NSBezierPath::bezierPath();
                path.moveToPoint(points[0]);
                if reach <= first {
                    let f = reach / first;
                    path.lineToPoint(lerp(points[0], points[1], f));
                } else {
                    path.lineToPoint(points[1]);
                    path.lineToPoint(lerp(points[1], points[2], (reach - first) / second));
                }
                path.setLineWidth(1.8);
                path.setLineCapStyle(NSLineCapStyle::Round);
                path.setLineJoinStyle(NSLineJoinStyle::Round);
                NSColor::whiteColor()
                    .colorWithAlphaComponent(alpha)
                    .setStroke();
                path.stroke();
            }
            (StepState::Running, _) if self.ivars().ended.get().is_none() => {
                // A ray spinner, like the system's, turning.
                let phase = if reduce_motion() {
                    0.0
                } else {
                    (t * 10.0).floor()
                };
                for k in 0..8 {
                    let angle = std::f64::consts::TAU * k as f64 / 8.0;
                    let fade = ((k as f64 - phase).rem_euclid(8.0)) / 8.0;
                    let (sin, cos) = angle.sin_cos();
                    let path = NSBezierPath::bezierPath();
                    path.moveToPoint(NSPoint::new(center.x + 3.5 * cos, center.y + 3.5 * sin));
                    path.lineToPoint(NSPoint::new(center.x + 7.0 * cos, center.y + 7.0 * sin));
                    path.setLineWidth(1.6);
                    path.setLineCapStyle(NSLineCapStyle::Round);
                    blue()
                        .colorWithAlphaComponent(alpha * (0.2 + 0.8 * fade))
                        .setStroke();
                    path.stroke();
                }
            }
            _ => {
                let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                    NSPoint::new(disc.origin.x + 0.5, disc.origin.y + 0.5),
                    NSSize::new(DISC - 1.0, DISC - 1.0),
                ));
                ring.setLineWidth(1.0);
                NSColor::labelColor()
                    .colorWithAlphaComponent(0.22 * alpha)
                    .setStroke();
                ring.stroke();
                let font = NSFont::monospacedDigitSystemFontOfSize_weight(10.0, unsafe {
                    NSFontWeightMedium
                });
                let words = number.to_string();
                let w = text_width(&words, &font);
                draw_text(
                    &words,
                    NSPoint::new(center.x - w / 2.0, center.y - 6.5),
                    &font,
                    &NSColor::secondaryLabelColor().colorWithAlphaComponent(alpha),
                );
            }
        }
    }
}

fn lerp(a: NSPoint, b: NSPoint, f: f64) -> NSPoint {
    NSPoint::new(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f)
}

/// Cuts `words` to fit `width`, with an ellipsis.
fn fit(words: &str, font: &NSFont, width: f64) -> String {
    if text_width(words, font) <= width {
        return words.to_string();
    }
    let mut chars: Vec<char> = words.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let cut: String = chars.iter().collect::<String>().trim_end().to_string() + "…";
        if text_width(&cut, font) <= width {
            return cut;
        }
    }
    String::new()
}

/// Text with a soft light passing over it, letter by letter.
fn shimmer(words: &str, at: NSPoint, font: &NSFont, t: f64) {
    let total = text_width(words, font);
    let center = if reduce_motion() {
        -1000.0
    } else {
        (t * 90.0).rem_euclid(total + 120.0) - 60.0
    };
    let mut x = at.x;
    for ch in words.chars() {
        let letter = ch.to_string();
        let w = text_width(&letter, font);
        let d = (x - at.x + w / 2.0 - center) / 28.0;
        let light = (-d * d).exp();
        let color = NSColor::labelColor().colorWithAlphaComponent(0.42 + 0.5 * light);
        draw_text(&letter, NSPoint::new(x, at.y), font, &color);
        x += w;
    }
}
