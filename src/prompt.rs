//! The send button and the hint beside it. A quick click or Return sends
//! straight away; holding either one charges up how hard the model should
//! think, shown by the button filling with color from the bottom.
//!
//! The design follows the AI Prompt Box component from Rare UI
//! (rareui.com), rebuilt here by drawing with AppKit.

use std::cell::Cell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::Effort;
use crate::orb::ember;
use crate::status::{now, reduce_motion};

const SIZE: f64 = 28.0;
/// A press shorter than this is a plain send, in seconds.
const TAP: f64 = 0.18;
/// How long holding takes to reach each next effort, in seconds.
const PER_LEVEL: f64 = 0.65;

/// What the message box shows when it is empty. One quiet line, as the
/// big harnesses have; the slash commands are in the command menu.
pub const PLACEHOLDERS: &[&str] = &["Ask anything"];

/// Which effort a press of this many seconds reaches, and how full the
/// button is, from 0 to 1.
pub fn effort_for(held: f64) -> (Effort, f64) {
    if held < TAP {
        return (Effort::Quick, 0.0);
    }
    let charged = (held - TAP) / PER_LEVEL;
    let effort = match charged as u32 {
        0 => Effort::Quick,
        1 => Effort::Think,
        _ => Effort::ThinkDeeply,
    };
    (effort, (charged / 2.0).min(1.0))
}

pub fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Quick => "Quick",
        Effort::Think => "Think",
        Effort::ThinkDeeply => "Think deeply",
    }
}

/// Every effort has the same neutral color; they differ by the hint's
/// words and bars.
pub fn effort_color(_effort: Effort) -> Retained<NSColor> {
    ember()
}

/// What the button tells the window.
pub enum Press {
    Send(Effort),
    Stop,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    /// Held down since this time.
    Held(f64),
    /// Gerb is working on a message sent with this effort.
    Running(Effort),
}

pub struct ButtonIvars {
    phase: Cell<Phase>,
    enabled: Cell<bool>,
    /// False when the model's effort is set elsewhere: a press just sends.
    holdable: Cell<bool>,
    on_press: Rc<dyn Fn(Press)>,
}

define_class!(
    /// The round button at the right end of the message box.
    // SAFETY: NSView allows subclassing and `SendButton` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ButtonIvars]
    pub struct SendButton;

    impl SendButton {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.press();
        }

        /// Letting go over the button sends; letting go anywhere else cancels.
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let bounds = self.bounds();
            let inside = point.x >= 0.0
                && point.y >= 0.0
                && point.x <= bounds.size.width
                && point.y <= bounds.size.height;
            if inside {
                self.release();
            } else {
                self.cancel();
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        // VoiceOver and other assistive tools see a normal button.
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
            let running = matches!(self.ivars().phase.get(), Phase::Running(_));
            Some(NSString::from_str(if running { "Stop" } else { "Send" }))
        }

        /// A press from VoiceOver sends at the Quick effort, or stops.
        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_press(&self) -> bool {
            self.press();
            self.release();
            true
        }
    }
);

impl SendButton {
    pub fn new(mtm: MainThreadMarker, on_press: impl Fn(Press) + 'static) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ButtonIvars {
            phase: Cell::new(Phase::Idle),
            enabled: Cell::new(false),
            holdable: Cell::new(true),
            on_press: Rc::new(on_press),
        });
        let button: Retained<Self> = unsafe { msg_send![super(this), init] };
        button.setTranslatesAutoresizingMaskIntoConstraints(false);
        button
            .widthAnchor()
            .constraintEqualToConstant(SIZE)
            .setActive(true);
        button
            .heightAnchor()
            .constraintEqualToConstant(SIZE)
            .setActive(true);
        button
    }

    fn fire(&self, press: Press) {
        // A clone, so the window can safely touch the button from the callback.
        let callback = self.ivars().on_press.clone();
        callback(press);
    }

    /// The mouse button or Return went down.
    pub fn press(&self) {
        match self.ivars().phase.get() {
            Phase::Running(_) => self.fire(Press::Stop),
            Phase::Idle if self.ivars().enabled.get() && !self.ivars().holdable.get() => {
                self.fire(Press::Send(Effort::Quick));
            }
            Phase::Idle if self.ivars().enabled.get() => {
                self.ivars().phase.set(Phase::Held(now()));
            }
            _ => {}
        }
        self.setNeedsDisplay(true);
    }

    /// The mouse button or Return came up: send at the effort reached.
    pub fn release(&self) {
        if let Phase::Held(since) = self.ivars().phase.get() {
            self.ivars().phase.set(Phase::Idle);
            self.fire(Press::Send(effort_for(now() - since).0));
        }
        self.setNeedsDisplay(true);
    }

    /// Escape, or letting go away from the button: nothing is sent.
    pub fn cancel(&self) -> bool {
        let held = matches!(self.ivars().phase.get(), Phase::Held(_));
        if held {
            self.ivars().phase.set(Phase::Idle);
            self.setNeedsDisplay(true);
        }
        held
    }

    /// The effort being charged, once a press is longer than a tap.
    pub fn charging(&self) -> Option<Effort> {
        match self.ivars().phase.get() {
            Phase::Held(since) if now() - since >= TAP => Some(effort_for(now() - since).0),
            _ => None,
        }
    }

    /// The effort of the message Gerb is working on, if it is working.
    pub fn running(&self) -> Option<Effort> {
        match self.ivars().phase.get() {
            Phase::Running(effort) => Some(effort),
            _ => None,
        }
    }

    /// Whether holding the button charges up the effort. Claude and ChatGPT
    /// have their own effort menu, so for them a press just sends.
    pub fn set_holdable(&self, holdable: bool) {
        self.ivars().holdable.set(holdable);
    }

    /// Dimmed while there is nothing to send.
    pub fn set_enabled(&self, enabled: bool) {
        if self.ivars().enabled.replace(enabled) != enabled {
            self.setNeedsDisplay(true);
        }
    }

    /// Becomes a stop button while Gerb works on a message.
    pub fn set_running(&self, effort: Option<Effort>) {
        self.ivars().phase.set(match effort {
            Some(effort) => Phase::Running(effort),
            None => Phase::Idle,
        });
        self.setNeedsDisplay(true);
    }

    pub fn animate(&self) {
        if self.ivars().phase.get() != Phase::Idle && !reduce_motion() {
            self.setNeedsDisplay(true);
        }
    }

    fn draw(&self) {
        let bounds = self.bounds();
        let center = NSPoint::new(bounds.size.width / 2.0, bounds.size.height / 2.0);
        let still = reduce_motion();
        let time = if still { 0.0 } else { now() };
        match self.ivars().phase.get() {
            Phase::Running(effort) => {
                circle(
                    center,
                    SIZE / 2.0,
                    &NSColor::labelColor().colorWithAlphaComponent(0.1),
                );
                // A ring turning around the edge in the effort's color.
                let ring = NSBezierPath::bezierPath();
                let start = (time * 360.0).rem_euclid(360.0);
                ring.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle(
                    center,
                    SIZE / 2.0 - 2.0,
                    start,
                    start + 270.0,
                );
                ring.setLineWidth(2.0);
                ring.setLineCapStyle(NSLineCapStyle::Round);
                effort_color(effort).setStroke();
                ring.stroke();
                // A stop square that gently pulses.
                let pulse = if still {
                    1.0
                } else {
                    0.75 + 0.25 * (time * 4.0).sin()
                };
                NSColor::labelColor()
                    .colorWithAlphaComponent(0.8 * pulse)
                    .setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(
                        NSPoint::new(center.x - 4.5, center.y - 4.5),
                        NSSize::new(9.0, 9.0),
                    ),
                    2.0,
                    2.0,
                )
                .fill();
            }
            phase => {
                let held = match phase {
                    Phase::Held(since) => now() - since,
                    _ => 0.0,
                };
                let (effort, fill) = effort_for(held);
                // The button shrinks a little while it charges.
                let radius = if held >= TAP {
                    SIZE / 2.0 * 0.92
                } else {
                    SIZE / 2.0
                };
                let alpha = if self.ivars().enabled.get() {
                    1.0
                } else {
                    0.35
                };
                let base = ember().colorWithAlphaComponent(alpha);
                circle(center, radius, &base);
                if fill > 0.0 {
                    let next = match effort {
                        Effort::Quick => Effort::Think,
                        _ => Effort::ThinkDeeply,
                    };
                    liquid(center, radius, fill, time, &effort_color(next));
                }
                arrow(center);
            }
        }
    }
}

fn circle(center: NSPoint, radius: f64, color: &NSColor) {
    color.setFill();
    oval(center, radius).fill();
}

fn oval(center: NSPoint, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(center.x - radius, center.y - radius),
        NSSize::new(radius * 2.0, radius * 2.0),
    ))
}

/// Color rising from the bottom of the circle, with a moving wave on top.
fn liquid(center: NSPoint, radius: f64, fill: f64, time: f64, color: &NSColor) {
    NSGraphicsContext::saveGraphicsState_class();
    oval(center, radius).addClip();
    let bottom = center.y - radius;
    let top = bottom + radius * 2.0 * fill;
    let left = center.x - radius;
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(left, bottom));
    for step in 0..=14 {
        let x = left + radius * 2.0 * step as f64 / 14.0;
        let wave = 1.6 * (x * 0.45 + time * 7.0).sin();
        path.lineToPoint(NSPoint::new(x, top + wave));
    }
    path.lineToPoint(NSPoint::new(left + radius * 2.0, bottom));
    path.closePath();
    color.setFill();
    path.fill();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// The white up arrow in the middle of the button.
fn arrow(center: NSPoint) {
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(2.0);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    path.moveToPoint(NSPoint::new(center.x, center.y - 5.5));
    path.lineToPoint(NSPoint::new(center.x, center.y + 5.5));
    path.moveToPoint(NSPoint::new(center.x - 4.5, center.y + 1.0));
    path.lineToPoint(NSPoint::new(center.x, center.y + 5.5));
    path.lineToPoint(NSPoint::new(center.x + 4.5, center.y + 1.0));
    // The opposite of the button's fill, so it shows in light and dark.
    NSColor::textBackgroundColor().setStroke();
    path.stroke();
}

pub struct HintIvars {
    charging: Cell<Option<Effort>>,
}

define_class!(
    /// "Hold to think harder", which turns into rising bars and the effort's
    /// name while the button is held.
    // SAFETY: NSView allows subclassing and `Hint` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = HintIvars]
    pub struct Hint;

    impl Hint {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let width = self.bounds().size.width;
            let font = NSFont::systemFontOfSize(11.0);
            let Some(effort) = self.ivars().charging.get() else {
                let grey = NSColor::labelColor().colorWithAlphaComponent(0.35);
                right_text("Hold to think harder", &font, &grey, width);
                return;
            };
            let color = effort_color(effort);
            let level = effort as usize; // 0, 1 or 2
            let name_width = right_text(effort_name(effort), &font, &color, width);
            // Three small bars; one more lights up at each effort.
            let time = if reduce_motion() { 0.0 } else { now() };
            for i in 0..3 {
                let lit = i <= level;
                let rise = if lit { 2.0 * (time * 8.0 + i as f64).sin().abs() } else { 0.0 };
                let height = 4.0 + i as f64 * 2.5 + rise;
                let x = width - name_width - 22.0 + i as f64 * 4.5;
                let shade = if lit {
                    color.clone()
                } else {
                    NSColor::labelColor().colorWithAlphaComponent(0.2)
                };
                shade.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(NSPoint::new(x, 3.0), NSSize::new(2.5, height)),
                    1.2,
                    1.2,
                )
                .fill();
            }
        }
    }
);

impl Hint {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HintIvars {
            charging: Cell::new(None),
        });
        let hint: Retained<Self> = unsafe { msg_send![super(this), init] };
        hint.setTranslatesAutoresizingMaskIntoConstraints(false);
        hint.widthAnchor()
            .constraintEqualToConstant(130.0)
            .setActive(true);
        hint.heightAnchor()
            .constraintEqualToConstant(16.0)
            .setActive(true);
        hint
    }

    pub fn show(&self, charging: Option<Effort>) {
        let changed = self.ivars().charging.replace(charging) != charging;
        if changed || (charging.is_some() && !reduce_motion()) {
            self.setNeedsDisplay(true);
        }
    }
}

/// Draws words against the right edge and returns how wide they are.
fn right_text(words: &str, font: &NSFont, color: &NSColor, width: f64) -> f64 {
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font, color];
    let attributes = NSDictionary::from_slices(&keys, &values);
    let words = NSString::from_str(words);
    let size = unsafe { words.sizeWithAttributes(Some(&attributes)) };
    let at = NSPoint::new(width - size.width, 1.0);
    unsafe { words.drawAtPoint_withAttributes(at, Some(&attributes)) };
    size.width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_longer_reaches_a_higher_effort() {
        assert_eq!(effort_for(0.05), (Effort::Quick, 0.0));
        assert_eq!(effort_for(0.5).0, Effort::Quick);
        assert_eq!(effort_for(TAP + PER_LEVEL + 0.01).0, Effort::Think);
        assert_eq!(
            effort_for(TAP + 2.0 * PER_LEVEL + 0.01).0,
            Effort::ThinkDeeply
        );
        assert_eq!(effort_for(10.0), (Effort::ThinkDeeply, 1.0));
    }
}
