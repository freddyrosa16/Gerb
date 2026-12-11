//! Toasts: short notes in the top right corner of the window, such as a
//! reply that finished in a chat you aren't looking at. The newest sits in
//! front; older ones move back, shrink a little and peek out under it, and
//! pointing at the stack fans it out. Each toast has a hairline along its
//! bottom that runs down with its timer, which pauses while the pointer is
//! on the stack. A sideways swipe, its close button or Esc dismisses one.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::context::{draw_text, round_rect, symbol, text_width};
use crate::status::{now, reduce_motion};

const WIDTH: f64 = 340.0;
/// Room around the stack, so shadows and the fanned stack fit.
const FRAME_W: f64 = WIDTH + 40.0;
const FRAME_H: f64 = 320.0;
const EDGE: f64 = 16.0;
const GAP: f64 = 10.0;
const VISIBLE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Plain,
    Success,
    Error,
    Info,
    Loading,
}

struct Toast {
    id: u64,
    kind: Kind,
    title: String,
    detail: String,
    /// The action button's words and what it stands for.
    action: Option<(String, u64)>,
    /// Seconds on screen, and how many have run (paused on hover).
    duration: f64,
    ran: f64,
    /// Where it is drawn now, easing toward where it belongs.
    y: f64,
    shrink: f64,
    alpha: f64,
    /// Sideways, while swiped; and when it started leaving.
    swipe: f64,
    leaving: Option<f64>,
    /// When its text last changed, for the crossfade.
    changed: f64,
}

impl Toast {
    fn height(&self) -> f64 {
        if self.detail.is_empty() {
            44.0
        } else {
            60.0
        }
    }
}

pub struct ToasterIvars {
    toasts: RefCell<Vec<Toast>>,
    next: Cell<u64>,
    hovered: Cell<bool>,
    /// The toast under the pointer, by id, for its close button.
    under: Cell<Option<u64>>,
    last_tick: Cell<f64>,
    /// An action button pressed: what it stands for.
    pressed: Cell<Option<u64>>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `Toaster` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToasterIvars]
    pub struct Toaster;

    impl Toaster {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        /// Clicks go through, except on a toast.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let superview = unsafe { self.superview() };
            let local = superview.map(|s| self.convertPoint_fromView(point, Some(&s)));
            local
                .and_then(|p| self.toast_at(p))
                .map(|_| self.retain().into_super())
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.pointer_at(Some(point));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.pointer_at(None);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.pointer_at(Some(point));
            let Some(id) = self.toast_at(point) else { return };
            let rect = self.rect_of(id);
            let (close, action) = self.buttons(id, rect);
            if contains(close, point) {
                self.dismiss(id);
            } else if action.size.width > 0.0 && contains(action, point) {
                let tag = self
                    .ivars()
                    .toasts
                    .borrow()
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.action.as_ref().map(|a| a.1));
                self.ivars().pressed.set(tag);
                self.dismiss(id);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let Some(id) = self.toast_at(point) else { return };
            let dx = event.scrollingDeltaX();
            if dx.abs() < event.scrollingDeltaY().abs() {
                return;
            }
            let mut gone = false;
            if let Some(t) = self.ivars().toasts.borrow_mut().iter_mut().find(|t| t.id == id) {
                t.swipe = (t.swipe - dx).max(0.0);
                gone = t.swipe > 70.0;
            }
            if gone {
                self.dismiss(id);
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53 {
                if let Some(id) = self.newest() {
                    self.dismiss(id);
                }
            }
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            !self.ivars().toasts.borrow().is_empty()
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSString>> {
            Some(NSString::from_str("AXGroup"))
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            let toasts = self.ivars().toasts.borrow();
            let words: Vec<String> = toasts
                .iter()
                .filter(|t| t.leaving.is_none())
                .map(|t| format!("{}. {}", t.title, t.detail))
                .collect();
            Some(NSString::from_str(&format!("Notifications (F8). {}", words.join(" "))))
        }
    }
);

fn contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

impl Toaster {
    /// The stack, placed in the top right corner of `content`.
    pub fn new(mtm: MainThreadMarker, content: &NSView) -> Retained<Toaster> {
        let this = Toaster::alloc(mtm).set_ivars(ToasterIvars {
            toasts: RefCell::new(Vec::new()),
            next: Cell::new(1),
            hovered: Cell::new(false),
            under: Cell::new(None),
            last_tick: Cell::new(now()),
            pressed: Cell::new(None),
        });
        let toaster: Retained<Toaster> = unsafe { msg_send![super(this), init] };
        let bounds = content.bounds();
        toaster.setFrame(NSRect::new(
            NSPoint::new(
                bounds.size.width - FRAME_W,
                bounds.size.height - FRAME_H - 44.0,
            ),
            NSSize::new(FRAME_W, FRAME_H),
        ));
        toaster.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&toaster),
                None,
            )
        };
        toaster.addTrackingArea(&area);
        content.addSubview(&toaster);
        toaster
    }

    /// Shows a toast; returns its id, to update or dismiss it later.
    pub fn show(&self, kind: Kind, title: &str, detail: &str, action: Option<(&str, u64)>) -> u64 {
        let id = self.ivars().next.get();
        self.ivars().next.set(id + 1);
        let duration = match kind {
            Kind::Loading => f64::INFINITY,
            Kind::Error => 6.0,
            Kind::Plain => 2.5,
            _ => 4.0,
        };
        self.ivars().toasts.borrow_mut().push(Toast {
            id,
            kind,
            title: title.to_string(),
            detail: detail.to_string(),
            action: action.map(|(w, tag)| (w.to_string(), tag)),
            duration,
            ran: 0.0,
            y: -70.0,
            shrink: 0.0,
            alpha: 0.0,
            swipe: 0.0,
            leaving: None,
            changed: now(),
        });
        // Raise it above whatever was added to the window since.
        if let Some(superview) = unsafe { self.superview() } {
            self.removeFromSuperview();
            superview.addSubview(self);
        }
        let words = if detail.is_empty() {
            title.to_string()
        } else {
            format!("{title}. {detail}")
        };
        announce(self, &words, kind == Kind::Error);
        self.setNeedsDisplay(true);
        id
    }

    pub fn dismiss(&self, id: u64) {
        if let Some(t) = self
            .ivars()
            .toasts
            .borrow_mut()
            .iter_mut()
            .find(|t| t.id == id)
        {
            t.leaving.get_or_insert(now());
        }
        self.setNeedsDisplay(true);
    }

    /// Moves keyboard focus to the stack and fans it out (F8).
    pub fn focus(&self) {
        if let Some(window) = self.window() {
            window.makeFirstResponder(Some(self));
        }
        self.ivars().hovered.set(true);
        self.setNeedsDisplay(true);
    }

    fn newest(&self) -> Option<u64> {
        let toasts = self.ivars().toasts.borrow();
        toasts
            .iter()
            .rev()
            .find(|t| t.leaving.is_none())
            .map(|t| t.id)
    }

    fn pointer_at(&self, point: Option<NSPoint>) {
        let under = point.and_then(|p| self.toast_at(p));
        // The stack stays fanned while the pointer is anywhere on it.
        let over = under.is_some()
            || (self.ivars().hovered.get()
                && point.is_some_and(|p| contains(self.stack_rect(), p)));
        self.ivars().hovered.set(over);
        self.ivars().under.set(under);
        self.setNeedsDisplay(true);
    }

    /// The toasts on screen, newest first.
    fn shown(&self) -> Vec<u64> {
        let toasts = self.ivars().toasts.borrow();
        toasts
            .iter()
            .rev()
            .filter(|t| t.leaving.is_none())
            .take(VISIBLE)
            .map(|t| t.id)
            .chain(toasts.iter().filter(|t| t.leaving.is_some()).map(|t| t.id))
            .collect()
    }

    fn rect_of(&self, id: u64) -> NSRect {
        let toasts = self.ivars().toasts.borrow();
        let Some(t) = toasts.iter().find(|t| t.id == id) else {
            return NSRect::ZERO;
        };
        let inset = WIDTH * t.shrink / 2.0;
        NSRect::new(
            NSPoint::new(FRAME_W - EDGE - WIDTH + inset + t.swipe, EDGE + t.y),
            NSSize::new(WIDTH - 2.0 * inset, t.height()),
        )
    }

    fn stack_rect(&self) -> NSRect {
        let ids = self.shown();
        let mut rect = NSRect::ZERO;
        for id in ids {
            let r = self.rect_of(id);
            if rect.size.width == 0.0 {
                rect = r;
            } else {
                let bottom = (r.origin.y + r.size.height).max(rect.origin.y + rect.size.height);
                rect.origin.y = rect.origin.y.min(r.origin.y);
                rect.size.height = bottom - rect.origin.y;
            }
        }
        rect
    }

    /// The front-most toast at a point.
    fn toast_at(&self, point: NSPoint) -> Option<u64> {
        self.shown()
            .into_iter()
            .find(|id| contains(self.rect_of(*id), point))
    }

    /// A toast's close button and action button.
    fn buttons(&self, id: u64, rect: NSRect) -> (NSRect, NSRect) {
        let close = NSRect::new(
            NSPoint::new(rect.origin.x - 7.0, rect.origin.y - 7.0),
            NSSize::new(18.0, 18.0),
        );
        let toasts = self.ivars().toasts.borrow();
        let action = toasts
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.action.as_ref())
            .map_or(NSRect::ZERO, |(words, _)| {
                let font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium });
                let w = text_width(words, &font) + 20.0;
                NSRect::new(
                    NSPoint::new(
                        rect.origin.x + rect.size.width - 12.0 - w,
                        rect.origin.y + rect.size.height / 2.0 - 12.0,
                    ),
                    NSSize::new(w, 24.0),
                )
            });
        (close, action)
    }

    /// Called every frame: runs timers and motion; returns a pressed
    /// action's tag.
    pub fn tick(&self) -> Option<u64> {
        let t = now();
        let dt = (t - self.ivars().last_tick.replace(t)).min(0.1);
        let hovered = self.ivars().hovered.get();
        let shown = self.shown();
        let mut timed_out = Vec::new();
        let mut moving = false;
        {
            let mut toasts = self.ivars().toasts.borrow_mut();
            // Where each belongs: fanned one under another, or stacked.
            let mut y_fanned = 0.0;
            let order: Vec<u64> = shown.clone();
            for (depth, id) in order.iter().enumerate() {
                let Some(toast) = toasts.iter_mut().find(|x| x.id == *id) else {
                    continue;
                };
                if toast.leaving.is_none() {
                    // The timer pauses on hover, and while waiting off screen.
                    if !hovered {
                        toast.ran += dt;
                    }
                    if toast.ran >= toast.duration {
                        timed_out.push(toast.id);
                    }
                }
                let (y, shrink, alpha) = match toast.leaving {
                    Some(_) => (toast.y, toast.shrink, 0.0),
                    None if hovered => {
                        let y = y_fanned;
                        y_fanned += toast.height() + GAP;
                        (y, 0.0, 1.0)
                    }
                    None => {
                        let d = depth as f64;
                        (
                            d * 9.0,
                            d * 0.05,
                            if depth < VISIBLE { 1.0 - d * 0.15 } else { 0.0 },
                        )
                    }
                };
                let k = if reduce_motion() { 1.0 } else { 0.22 };
                for (now_v, target) in [
                    (&mut toast.y, y),
                    (&mut toast.shrink, shrink),
                    (&mut toast.alpha, alpha),
                ] {
                    if (*now_v - target).abs() > 0.002 {
                        *now_v += (target - *now_v) * k;
                        moving = true;
                    }
                }
                if toast.leaving.is_some() {
                    toast.swipe += 6.0;
                }
            }
            // Gone once faded out.
            toasts.retain(|x| !(x.leaving.is_some_and(|at| t - at > 0.3)));
            if toasts.iter().any(|x| x.leaving.is_none()) {
                moving = true; // the hairline runs
            }
        }
        for id in timed_out {
            self.dismiss(id);
        }
        if moving || !shown.is_empty() {
            self.setNeedsDisplay(true);
        }
        self.ivars().pressed.take()
    }

    fn draw(&self) {
        let t = now();
        let shown = self.shown();
        let under = self.ivars().under.get();
        // Back to front.
        for id in shown.iter().rev() {
            let rect = self.rect_of(*id);
            let toasts = self.ivars().toasts.borrow();
            let Some(toast) = toasts.iter().find(|x| x.id == *id) else {
                continue;
            };
            let alpha = toast.alpha * (1.0 - (toast.swipe / 140.0).min(1.0));
            if alpha <= 0.01 {
                continue;
            }
            // The card, with a soft shadow.
            NSGraphicsContext::saveGraphicsState_class();
            let shadow = NSShadow::new();
            shadow.setShadowBlurRadius(16.0);
            shadow.setShadowOffset(NSSize::new(0.0, -4.0));
            shadow.setShadowColor(Some(
                &NSColor::blackColor().colorWithAlphaComponent(0.22 * alpha),
            ));
            shadow.set();
            round_rect(
                rect,
                12.0,
                &NSColor::windowBackgroundColor().colorWithAlphaComponent(alpha),
            );
            NSGraphicsContext::restoreGraphicsState_class();
            let edge = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 12.0, 12.0);
            edge.setLineWidth(1.0);
            NSColor::separatorColor()
                .colorWithAlphaComponent(alpha)
                .setStroke();
            edge.stroke();

            // The words crossfade in when they change.
            let fresh = if reduce_motion() {
                1.0
            } else {
                ((t - toast.changed) / 0.2).clamp(0.0, 1.0)
            };
            let ink = alpha * fresh;
            let mut x = rect.origin.x + 14.0;
            let mid = rect.origin.y + rect.size.height / 2.0;
            let icon = match toast.kind {
                Kind::Success => Some(("checkmark.circle.fill", NSColor::systemGreenColor())),
                Kind::Error => Some(("exclamationmark.circle.fill", NSColor::systemRedColor())),
                Kind::Info => Some(("info.circle.fill", NSColor::systemBlueColor())),
                Kind::Loading | Kind::Plain => None,
            };
            if let Some((name, color)) = icon {
                if let Some(image) = symbol(name, 13.0, &color.colorWithAlphaComponent(ink)) {
                    let size = image.size();
                    image.drawInRect(NSRect::new(NSPoint::new(x, mid - size.height / 2.0), size));
                    x += size.width + 10.0;
                }
            } else if toast.kind == Kind::Loading {
                spinner(NSPoint::new(x + 7.0, mid), t, ink);
                x += 24.0;
            }
            let (close, action) = self.buttons(*id, rect);
            let right = if action.size.width > 0.0 {
                action.origin.x - 10.0
            } else {
                rect.origin.x + rect.size.width - 14.0
            };
            let title_font = NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium });
            let small = NSFont::systemFontOfSize(12.0);
            let title = fit(&toast.title, &title_font, right - x);
            if toast.detail.is_empty() {
                draw_text(
                    &title,
                    NSPoint::new(x, mid - 8.5),
                    &title_font,
                    &NSColor::labelColor().colorWithAlphaComponent(ink),
                );
            } else {
                draw_text(
                    &title,
                    NSPoint::new(x, mid - 17.0),
                    &title_font,
                    &NSColor::labelColor().colorWithAlphaComponent(ink),
                );
                let detail = fit(&toast.detail, &small, right - x);
                draw_text(
                    &detail,
                    NSPoint::new(x, mid + 1.0),
                    &small,
                    &NSColor::secondaryLabelColor().colorWithAlphaComponent(ink),
                );
            }
            if let Some((words, _)) = &toast.action {
                round_rect(
                    action,
                    6.0,
                    &NSColor::labelColor().colorWithAlphaComponent(0.9 * alpha),
                );
                let font = NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium });
                draw_text(
                    words,
                    NSPoint::new(action.origin.x + 10.0, action.origin.y + 4.5),
                    &font,
                    &NSColor::windowBackgroundColor().colorWithAlphaComponent(alpha),
                );
            }
            // The close button shows on the toast under the pointer.
            if under == Some(*id) {
                NSColor::windowBackgroundColor().setFill();
                let oval = NSBezierPath::bezierPathWithOvalInRect(close);
                oval.fill();
                NSColor::separatorColor().setStroke();
                oval.setLineWidth(1.0);
                oval.stroke();
                if let Some(x_mark) = symbol("xmark", 7.5, &NSColor::secondaryLabelColor()) {
                    let size = x_mark.size();
                    x_mark.drawInRect(NSRect::new(
                        NSPoint::new(
                            close.origin.x + (18.0 - size.width) / 2.0,
                            close.origin.y + (18.0 - size.height) / 2.0,
                        ),
                        size,
                    ));
                }
            }
            // The hairline runs down with the timer.
            if toast.duration.is_finite() && toast.leaving.is_none() {
                let left = (1.0 - toast.ran / toast.duration).clamp(0.0, 1.0);
                let line = NSRect::new(
                    NSPoint::new(rect.origin.x + 12.0, rect.origin.y + rect.size.height - 1.5),
                    NSSize::new((rect.size.width - 24.0) * left, 1.0),
                );
                round_rect(
                    line,
                    0.5,
                    &NSColor::labelColor().colorWithAlphaComponent(0.25 * alpha),
                );
            }
        }
    }
}

fn spinner(center: NSPoint, t: f64, alpha: f64) {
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
        NSColor::labelColor()
            .colorWithAlphaComponent(alpha * (0.15 + 0.75 * fade))
            .setStroke();
        path.stroke();
    }
}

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

/// Reads a new toast out with VoiceOver: politely, errors first.
fn announce(view: &NSView, words: &str, urgent: bool) {
    let priority = if urgent {
        NSAccessibilityPriorityLevel::High
    } else {
        NSAccessibilityPriorityLevel::Medium
    };
    let keys: [&NSString; 2] =
        unsafe { [NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey] };
    let number = NSNumber::new_isize(priority.0);
    let message = NSString::from_str(words);
    let values: [&objc2::runtime::AnyObject; 2] = [message.as_ref(), number.as_ref()];
    let info = NSDictionary::from_slices(&keys, &values);
    unsafe {
        NSAccessibilityPostNotificationWithUserInfo(
            view,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}
