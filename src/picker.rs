//! The model picker: a small pill in the message box that opens a panel of
//! models, grouped by who makes them, with a search field, a highlight that
//! follows the pointer and the arrow keys, and a footer about the
//! highlighted model.
//!
//! The models Ollama has on this Mac work, and so does the stand-in. Cloud
//! models are listed but say "Not connected" and cannot be picked, rather
//! than pretending to work.
//!
//! The design follows the Model Picker component from Rare UI (rareui.com),
//! rebuilt here by drawing with AppKit.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::orb::ember;
use crate::status::{now, reduce_motion};

pub struct Entry {
    pub name: String,
    pub provider: String,
    /// An icon name; see `icons`.
    pub icon: String,
    pub ready: bool,
    pub about: String,
    /// Out of five. Only shown for a model that works.
    pub speed: u8,
    pub smarts: u8,
    /// The model's name in Ollama, or None for the stand-in.
    pub model: Option<String>,
    /// For a Claude or ChatGPT plan's model: its effort levels and Fast.
    pub plan: Option<crate::cli::PlanModel>,
    /// For a plan that isn't signed in: the agent its Sign in button runs.
    pub sign_in: Option<crate::cli::Agent>,
}

static ENTRIES: std::sync::Mutex<Option<&'static [Entry]>> = std::sync::Mutex::new(None);

/// The models to choose from, worked out once at launch: the ones Ollama
/// has on this Mac (the middle-sized one first, as the default), the
/// stand-in, and the cloud models Gerb does not connect to yet.
pub fn entries() -> &'static [Entry] {
    let mut cached = ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
    cached.get_or_insert_with(|| Vec::leak(fresh_entries()))
}

/// Works the list out again, after a sign-in. The old list is kept (a
/// few hundred bytes), since views may still hold on to it.
pub fn refresh_entries() {
    let list = Vec::leak(fresh_entries());
    *ENTRIES.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
}

fn fresh_entries() -> Vec<Entry> {
    // Tests get the same list on every machine: no Ollama.
    #[cfg(test)]
    return build_entries(&[], &[]);
    #[cfg(not(test))]
    {
        use crate::cli::{ready, Agent};
        let plan = |agent| ready(agent).map(|()| crate::cli::models(agent));
        build_entries(
            &crate::ollama::installed(),
            &[
                (Agent::Claude, plan(Agent::Claude)),
                (Agent::Codex, plan(Agent::Codex)),
            ],
        )
    }
}

/// A plan that can't be used yet, saying what is missing.
fn unready(
    name: &str,
    provider: &str,
    icon: &str,
    problem: &str,
    agent: Option<crate::cli::Agent>,
) -> Entry {
    Entry {
        name: name.into(),
        provider: provider.into(),
        icon: icon.into(),
        ready: false,
        about: problem.into(),
        speed: 0,
        smarts: 0,
        model: Some(String::new()),
        plan: None,
        sign_in: agent,
    }
}

/// A local model shows its maker's logo when Gerb knows it, and Ollama's
/// otherwise, since Ollama is what runs it.
fn local_icon(name: &str) -> &'static str {
    if name.to_lowercase().starts_with("qwen") {
        "brand.qwen"
    } else {
        "brand.ollama"
    }
}

/// `plans` gives, for Claude Code and Codex, the models each offers once
/// installed and signed in, or what is missing; one left out of it counts
/// as not installed.
pub fn build_entries(
    local: &[crate::ollama::Installed],
    plans: &[(
        crate::cli::Agent,
        Result<Vec<crate::cli::PlanModel>, String>,
    )],
) -> Vec<Entry> {
    let mut out = Vec::new();
    // Bigger models are smarter and slower. Around 4B is a good default on
    // a laptop: quick enough to feel live, and able to use tools.
    let mut order: Vec<&crate::ollama::Installed> = local.iter().collect();
    let default = local
        .iter()
        .min_by(|a, b| {
            let off = |m: &crate::ollama::Installed| (crate::ollama::billions(&m.size) - 4.0).abs();
            off(a).total_cmp(&off(b))
        })
        .map(|m| m.name.clone());
    order.sort_by_key(|m| Some(&m.name) != default.as_ref());
    for model in order {
        let size = crate::ollama::billions(&model.size);
        let (speed, smarts) = match size {
            s if s < 3.0 => (5, 2),
            s if s < 6.0 => (4, 3),
            s if s < 15.0 => (3, 4),
            _ => (2, 5),
        };
        out.push(Entry {
            name: model.name.clone(),
            provider: "On this Mac".into(),
            icon: local_icon(&model.name).into(),
            ready: true,
            about: format!(
                "{} with {} parameters, run by Ollama. Free and private: nothing leaves your Mac.",
                if model.family.is_empty() {
                    "A model"
                } else {
                    &model.family
                },
                if model.size.is_empty() {
                    "unknown"
                } else {
                    &model.size
                },
            ),
            speed,
            smarts,
            model: Some(model.name.clone()),
            plan: None,
            sign_in: None,
        });
    }
    if local.is_empty() {
        out.push(Entry {
            name: "Local model".into(),
            provider: "On this Mac".into(),
            icon: "brand.ollama".into(),
            ready: false,
            about:
                "Ollama isn't running. Install it from ollama.com and open it, then reopen Gerb."
                    .into(),
            speed: 0,
            smarts: 0,
            model: None,
            plan: None,
            sign_in: None,
        });
    }
    let stand_in = Entry {
        name: "Stand-in".into(),
        provider: "Built in".into(),
        icon: "terminal".into(),
        ready: true,
        about:
            "Turns slash commands into tool calls. No AI inside, so it is instant but not clever."
                .into(),
        speed: 5,
        smarts: 1,
        model: None,
        plan: None,
        sign_in: None,
    };
    // With no local model, the stand-in is the default.
    if local.is_empty() {
        out.insert(0, stand_in);
    } else {
        out.push(stand_in);
    }
    use crate::cli::Agent;
    for agent in [Agent::Claude, Agent::Codex] {
        let state = plans
            .iter()
            .find(|(a, _)| *a == agent)
            .map(|(_, state)| state.clone())
            .unwrap_or_else(|| Err("Not installed on this Mac.".into()));
        let (name, provider, icon, prefix) = match agent {
            Agent::Claude => (
                "Claude Code",
                "Claude",
                "brand.anthropic",
                crate::cli::CLAUDE,
            ),
            Agent::Codex => ("Codex", "ChatGPT", "brand.openai", crate::cli::CODEX),
        };
        let models = match state {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                out.push(unready(
                    name,
                    provider,
                    icon,
                    "It lists no models right now.",
                    None,
                ));
                continue;
            }
            Err(problem) => {
                // Installed but signed out: Gerb can start the sign-in.
                let can_sign_in = crate::cli::find(agent).is_some();
                out.push(unready(
                    name,
                    provider,
                    icon,
                    &problem,
                    can_sign_in.then_some(agent),
                ));
                continue;
            }
        };
        for (n, model) in models.into_iter().enumerate() {
            out.push(Entry {
                name: model.name.clone(),
                provider: provider.into(),
                icon: icon.into(),
                ready: true,
                about: format!("{} Uses your {provider} plan, not a paid key.", model.about)
                    .trim()
                    .to_string(),
                // The agent lists its best default first.
                speed: if model.id.contains("luna") || model.id == "haiku" {
                    5
                } else {
                    3
                },
                smarts: if n == 0 { 5 } else { 4 },
                model: Some(format!("{prefix}{}", model.id)),
                plan: Some(model),
                sign_in: None,
            });
        }
    }
    out
}

const WIDTH: f64 = 288.0;
const MARGIN: f64 = 8.0; // the panel keeps this far from the window's edges
const HEADING: f64 = 28.0;
const ROW: f64 = 30.0;
const SEARCH: f64 = 28.0;
/// The footer with one row of effort chips; a second row adds `CHIP_ROW`.
const FOOTER: f64 = 74.0;
const CHIP_ROW: f64 = 24.0;
/// The tallest the list gets before it scrolls, so the panel never covers
/// the whole window.
const MAX_LIST: f64 = 300.0;
const PAD: f64 = 8.0;

/// The entries whose name or maker contains the search words.
pub fn matches(query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    (0..entries().len())
        .filter(|&i| {
            let entry = &entries()[i];
            entry.name.to_lowercase().contains(&query)
                || entry.provider.to_lowercase().contains(&query)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    /// A group's heading: "Favorites" or a maker. A click folds it.
    Heading(&'static str),
    Row(usize),
}

pub const FAVORITES: &str = "Favorites";

/// A model's name as the list shows it, from what `Picker::chosen` gave.
pub fn name_of(model: Option<&str>) -> Option<String> {
    entries()
        .iter()
        .find(|e| e.model.as_deref() == model)
        .map(|e| e.name.clone())
}

/// Another model, as the other side of a comparison, at its usual effort.
pub fn lane_for(entry: usize) -> crate::compare::Lane {
    let e = &entries()[entry];
    crate::compare::Lane {
        model: e.model.clone(),
        choice: crate::cli::Choice {
            effort: e.plan.as_ref().and_then(starting_effort),
            fast: false,
            ..Default::default()
        },
        name: e.name.clone(),
        logo: e.icon.clone(),
    }
}

/// Another model as a reviewer: at its lightest effort and looking only,
/// so a check is quick and light on the person's plan.
pub fn reviewer_for(entry: usize) -> crate::compare::Lane {
    let mut lane = lane_for(entry);
    let order = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];
    lane.choice.effort = entries()[entry].plan.as_ref().and_then(|plan| {
        plan.efforts
            .iter()
            .filter(|level| order.contains(&level.as_str()) && level.as_str() != "minimal")
            .min_by_key(|level| order.iter().position(|l| l == level))
            .cloned()
    });
    lane.choice.read_only = true;
    // A ceiling on what one check can cost and take. One look at the
    // change is about 25k tokens, most of it the agent's own setup; this
    // leaves room to open two or three files, and no more.
    lane.choice.budget = Some(crate::settings::limit("ReviewLimit", REVIEW_BUDGET));
    lane.choice.time_limit = Some(std::time::Duration::from_secs(120));
    lane
}

/// The most tokens a Second opinion may use.
pub const REVIEW_BUDGET: u64 = 100_000;
/// The most tokens a check on an approval card may use.
pub const CHECK_BUDGET: u64 = 60_000;

/// What names a model in the favorites list, kept across launches.
pub fn favorite_key(entry: &Entry) -> String {
    entry.model.clone().unwrap_or_else(|| entry.name.clone())
}

/// The list's lines from the top, each with where it starts: favorites
/// first, then each maker's models. A folded group keeps its heading.
/// While searching, nothing is folded and favorites aren't repeated.
pub fn lines(
    shown: &[usize],
    favorites: &[String],
    folded: &[String],
    searching: bool,
) -> Vec<(Line, f64)> {
    let mut out = Vec::new();
    let mut top = 4.0;
    let is_folded = |group: &str| !searching && folded.iter().any(|f| f == group);
    if !searching {
        let starred: Vec<usize> = shown
            .iter()
            .copied()
            .filter(|&i| entries()[i].ready && favorites.contains(&favorite_key(&entries()[i])))
            .collect();
        if !starred.is_empty() {
            out.push((Line::Heading(FAVORITES), top));
            top += HEADING;
            if !is_folded(FAVORITES) {
                for i in starred {
                    out.push((Line::Row(i), top));
                    top += ROW;
                }
            }
        }
    }
    let mut provider = "";
    for &i in shown {
        let group: &'static str = &entries()[i].provider;
        if group != provider {
            provider = group;
            out.push((Line::Heading(group), top));
            top += HEADING;
        }
        if !is_folded(group) {
            out.push((Line::Row(i), top));
            top += ROW;
        }
    }
    out
}

fn list_height_of(lines: &[(Line, f64)]) -> f64 {
    match lines.last() {
        Some((Line::Row(_), top)) => top + ROW + 4.0,
        Some((Line::Heading(_), top)) => top + HEADING + 4.0,
        None => 40.0, // room for "No models match"
    }
}

/// The logo a group's heading shows.
fn group_icon(group: &str) -> &'static str {
    match group {
        FAVORITES => "star.fill",
        "On this Mac" => "brand.ollama",
        _ => entries()
            .iter()
            .find(|e| e.provider == group)
            .map_or("cpu", |e| e.icon.as_str()),
    }
}

/// How many models a group has, said beside a folded heading.
fn group_count(group: &str, favorites: &[String]) -> usize {
    entries()
        .iter()
        .filter(|e| {
            if group == FAVORITES {
                e.ready && favorites.contains(&favorite_key(e))
            } else {
                e.provider == group
            }
        })
        .count()
}

/// Remembered lists, one item per line, in the app's settings.
fn load_list(key: &str) -> Vec<String> {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults
        .stringForKey(&NSString::from_str(key))
        .map(|s| s.to_string().lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn save_list(key: &str, list: &[String]) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let value = NSString::from_str(&list.join("\n"));
    unsafe { defaults.setObject_forKey(Some(&value), &NSString::from_str(key)) };
}

fn toggle(list: &mut Vec<String>, item: &str) {
    if let Some(at) = list.iter().position(|x| x == item) {
        list.remove(at);
    } else {
        list.push(item.to_string());
    }
}

/// Moves through `shown` by `step`, wrapping from the end to the start.
pub fn step(shown: &[usize], current: Option<usize>, step: i64) -> Option<usize> {
    if shown.is_empty() {
        return None;
    }
    let len = shown.len() as i64;
    let at = current.and_then(|c| shown.iter().position(|&i| i == c));
    let next = match at {
        Some(at) => (at as i64 + step).rem_euclid(len),
        None if step < 0 => len - 1,
        None => 0,
    };
    Some(shown[next as usize])
}

type Callback = Rc<dyn Fn(Act)>;

/// What a view inside the picker tells the picker.
#[derive(Clone, Copy)]
enum Act {
    Open,
    Close,
    Hover(usize),
    Pick(usize),
    Star(usize),
    Fold(&'static str),
    /// An effort chip was clicked for this model; the level is pending.
    Effort(usize),
    Fast(usize),
    Search,
}

/// What is under the pointer in the list.
enum Hit {
    Row(usize),
    Star(usize),
    Heading(&'static str),
}

fn tinted(name: &str, size: f64, color: &NSColor) -> Retained<NSImage> {
    crate::icons::colored(name, size, color)
}

fn attributes(font: &NSFont, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [font, color];
    NSDictionary::from_slices(&keys, &values)
}

fn draw_text(words: &str, at: NSPoint, font: &NSFont, color: &NSColor) -> f64 {
    let attributes = attributes(font, color);
    let words = NSString::from_str(words);
    unsafe { words.drawAtPoint_withAttributes(at, Some(&attributes)) };
    unsafe { words.sizeWithAttributes(Some(&attributes)) }.width
}

fn text_width(words: &str, font: &NSFont) -> f64 {
    let attributes = attributes(font, &NSColor::labelColor());
    unsafe { NSString::from_str(words).sizeWithAttributes(Some(&attributes)) }.width
}

fn round_rect(rect: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
}

// ---- The pill in the message box.

pub struct PillIvars {
    name: RefCell<String>,
    icon: RefCell<String>,
    /// When the name last changed, for the letters rolling into place.
    since: Cell<f64>,
    open: Cell<bool>,
    act: RefCell<Option<Callback>>,
}

define_class!(
    /// Shows the chosen model; a click opens the panel.
    // SAFETY: NSView allows subclassing and `Pill` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PillIvars]
    pub struct Pill;

    impl Pill {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let act = self.ivars().act.borrow().clone();
            if let Some(act) = act {
                act(if self.ivars().open.get() { Act::Close } else { Act::Open });
            }
        }

        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            let name = text_width(&self.ivars().name.borrow(), &NSFont::systemFontOfSize(11.0));
            NSSize::new(8.0 + 14.0 + 5.0 + name + 5.0 + 9.0 + 8.0, 22.0)
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            if self.ivars().open.get() {
                let fill = NSColor::labelColor().colorWithAlphaComponent(0.08);
                round_rect(bounds, bounds.size.height / 2.0, &fill);
            }
            let grey = NSColor::secondaryLabelColor();
            let middle = bounds.size.height / 2.0;
            let icon = tinted(&self.ivars().icon.borrow(), 11.0, &grey);
            icon.drawInRect(NSRect::new(
                NSPoint::new(8.0, middle - 7.0),
                NSSize::new(14.0, 14.0),
            ));
            // Each letter rolls up into place, a moment after the one before.
            let font = NSFont::systemFontOfSize(11.0);
            let since = self.ivars().since.get();
            let mut x = 27.0;
            // The model's name in full ink, its effort and Fast quieter, as
            // in Codex: "GPT-6.2 Sol · Medium".
            let name = self.ivars().name.borrow().clone();
            let quiet_from = name
                .find(" · ")
                .map_or(usize::MAX, |at| name[..at].chars().count());
            for (i, letter) in name.chars().enumerate() {
                let t = ((now() - since - i as f64 * 0.025) / 0.22).clamp(0.0, 1.0);
                let eased = t * (2.0 - t);
                let y = middle - 7.0 - 8.0 * (1.0 - eased);
                let ink = if i >= quiet_from { 0.5 } else { 0.9 };
                let color = NSColor::labelColor().colorWithAlphaComponent(ink * eased);
                x += draw_text(&letter.to_string(), NSPoint::new(x, y), &font, &color);
            }
            let chevrons = tinted("chevron.up.chevron.down", 8.0, &grey);
            chevrons.drawInRect(NSRect::new(
                NSPoint::new(x + 5.0, middle - 5.0),
                NSSize::new(8.0, 10.0),
            ));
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
            Some(NSString::from_str(&format!("Model: {}", self.ivars().name.borrow())))
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_press(&self) -> bool {
            let act = self.ivars().act.borrow().clone();
            if let Some(act) = act {
                act(Act::Open);
            }
            true
        }
    }
);

impl Pill {
    fn new(mtm: MainThreadMarker, entry: &Entry) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PillIvars {
            name: RefCell::new(entry.name.clone()),
            icon: RefCell::new(entry.icon.clone()),
            since: Cell::new(0.0),
            open: Cell::new(false),
            act: RefCell::new(None),
        });
        let pill: Retained<Self> = unsafe { msg_send![super(this), init] };
        pill.setTranslatesAutoresizingMaskIntoConstraints(false);
        pill.setToolTip(Some(ns_string!("The model Gerb talks to")));
        pill
    }

    fn show_label(&self, label: &str, icon: &str) {
        if *self.ivars().name.borrow() != label {
            *self.ivars().name.borrow_mut() = label.to_string();
            *self.ivars().icon.borrow_mut() = icon.to_string();
            let start = if reduce_motion() { 0.0 } else { now() };
            self.ivars().since.set(start);
            self.invalidateIntrinsicContentSize();
        }
        self.setNeedsDisplay(true);
    }

    fn set_open(&self, open: bool) {
        self.ivars().open.set(open);
        self.setNeedsDisplay(true);
    }

    fn animate(&self) {
        // Until the last letter is in place, however long the label is,
        // plus one more frame so it lands exactly level.
        let letters = self.ivars().name.borrow().chars().count() as f64;
        let rolling = now() - self.ivars().since.get() < letters * 0.025 + 0.22 + 0.05;
        if rolling {
            self.setNeedsDisplay(true);
        }
    }
}

// ---- The list of models in the panel.

pub struct ListIvars {
    lines: RefCell<Vec<(Line, f64)>>,
    selected: Cell<usize>,
    highlight: Cell<Option<usize>>,
    /// Where the highlight is drawn now; it glides toward its row.
    glide: Cell<f64>,
    /// Starred models, kept in the app's settings.
    favorites: RefCell<Vec<String>>,
    /// While a sign-in started from the list is waiting for the browser.
    signing_in: Cell<bool>,
    /// Groups folded to their heading, kept too.
    folded: RefCell<Vec<String>>,
    searching: Cell<bool>,
    act: RefCell<Option<Callback>>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `List` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ListIvars]
    pub struct List;

    impl List {
        /// Counts from the top, like the list reads.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if let Some(Hit::Row(entry) | Hit::Star(entry)) = self.hit(event) {
                self.send(Act::Hover(entry));
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            match self.hit(event) {
                Some(Hit::Row(entry)) => self.send(Act::Pick(entry)),
                Some(Hit::Star(entry)) => self.send(Act::Star(entry)),
                Some(Hit::Heading(group)) => self.send(Act::Fold(group)),
                None => {}
            }
        }

        /// The search field calls this as letters are typed.
        #[unsafe(method(searchChanged:))]
        fn search_changed(&self, _sender: Option<&AnyObject>) {
            self.send(Act::Search);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let width = self.bounds().size.width;
            let lines = self.ivars().lines.borrow();
            if lines.is_empty() {
                let font = NSFont::systemFontOfSize(12.0);
                let words = "No models match";
                let x = (width - text_width(words, &font)) / 2.0;
                draw_text(words, NSPoint::new(x, 12.0), &font, &NSColor::secondaryLabelColor());
                return;
            }
            // No highlight when its row is folded away.
            let visible = self.ivars().highlight.get().is_some_and(|h| {
                lines.iter().any(|&(line, _)| line == Line::Row(h))
            });
            if visible {
                let rect = NSRect::new(
                    NSPoint::new(6.0, self.ivars().glide.get()),
                    NSSize::new(width - 12.0, ROW),
                );
                round_rect(rect, 8.0, &NSColor::labelColor().colorWithAlphaComponent(0.08));
            }
            for &(line, top) in lines.iter() {
                match line {
                    Line::Heading(group) => self.draw_heading(group, top, width),
                    Line::Row(i) => self.draw_row(&entries()[i], top, width, i),
                }
            }
        }
    }
);

impl List {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ListIvars {
            lines: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            highlight: Cell::new(None),
            glide: Cell::new(0.0),
            favorites: RefCell::new(load_list("FavoriteModels")),
            signing_in: Cell::new(false),
            folded: RefCell::new(load_list("FoldedModelGroups")),
            searching: Cell::new(false),
            act: RefCell::new(None),
        });
        let list: Retained<Self> = unsafe { msg_send![super(this), init] };
        // Hear about the pointer moving anywhere over the list.
        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&list),
                None,
            )
        };
        list.addTrackingArea(&area);
        list
    }

    fn send(&self, act: Act) {
        let callback = self.ivars().act.borrow().clone();
        if let Some(callback) = callback {
            callback(act);
        }
    }

    fn hit(&self, event: &NSEvent) -> Option<Hit> {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let (x, y) = (point.x, point.y);
        let width = self.bounds().size.width;
        self.ivars()
            .lines
            .borrow()
            .iter()
            .find_map(|&(line, top)| match line {
                Line::Row(i) if y >= top && y < top + ROW => {
                    Some(if x >= width - 40.0 && entries()[i].ready {
                        Hit::Star(i)
                    } else {
                        Hit::Row(i)
                    })
                }
                Line::Heading(group) if y >= top && y < top + HEADING => Some(Hit::Heading(group)),
                _ => None,
            })
    }

    /// A group's logo and name, with a chevron that says if it is folded.
    fn draw_heading(&self, group: &'static str, top: f64, width: f64) {
        let grey = NSColor::secondaryLabelColor();
        let icon_color = if group == FAVORITES {
            ember()
        } else {
            grey.clone()
        };
        let icon = tinted(group_icon(group), 12.0, &icon_color);
        icon.drawInRect(NSRect::new(
            NSPoint::new(14.0, top + 9.0),
            NSSize::new(14.0, 14.0),
        ));
        let font = unsafe { NSFont::systemFontOfSize_weight(12.0, NSFontWeightSemibold) };
        draw_text(group, NSPoint::new(36.0, top + 7.0), &font, &grey);
        let searching = self.ivars().searching.get();
        let folded = !searching && self.ivars().folded.borrow().iter().any(|f| f == group);
        let faint = NSColor::tertiaryLabelColor();
        if !searching {
            let chevron = tinted(
                if folded {
                    "chevron.right"
                } else {
                    "chevron.down"
                },
                9.0,
                &faint,
            );
            chevron.drawInRect(NSRect::new(
                NSPoint::new(width - 28.0, top + 10.0),
                NSSize::new(11.0, 11.0),
            ));
        }
        if folded {
            let count = group_count(group, &self.ivars().favorites.borrow()).to_string();
            let small = NSFont::systemFontOfSize(11.0);
            let x = width - 36.0 - text_width(&count, &small);
            draw_text(&count, NSPoint::new(x, top + 8.0), &small, &faint);
        }
    }

    fn row_top(&self, entry: usize) -> Option<f64> {
        self.ivars()
            .lines
            .borrow()
            .iter()
            .find_map(|&(line, top)| (line == Line::Row(entry)).then_some(top))
    }

    fn draw_row(&self, entry: &Entry, top: f64, width: f64, index: usize) {
        let alpha = if entry.ready { 1.0 } else { 0.45 };
        let grey = NSColor::secondaryLabelColor().colorWithAlphaComponent(alpha);
        let icon = tinted(&entry.icon, 12.0, &grey);
        icon.drawInRect(NSRect::new(
            NSPoint::new(14.0, top + 7.0),
            NSSize::new(16.0, 16.0),
        ));
        let name_color = NSColor::labelColor().colorWithAlphaComponent(alpha);
        draw_text(
            &entry.name,
            NSPoint::new(38.0, top + 7.0),
            &NSFont::systemFontOfSize(13.0),
            &name_color,
        );
        if entry.ready {
            // A star to keep the model in Favorites: filled when it is,
            // faint when it isn't.
            let starred = self
                .ivars()
                .favorites
                .borrow()
                .contains(&favorite_key(entry));
            let (name, color) = if starred {
                ("star.fill", ember())
            } else {
                ("star", NSColor::secondaryLabelColor())
            };
            tinted(name, 11.0, &color).drawInRect(NSRect::new(
                NSPoint::new(width - 30.0, top + 8.0),
                NSSize::new(14.0, 14.0),
            ));
        }
        if index == self.ivars().selected.get() {
            let check = tinted("checkmark", 11.0, &ember());
            check.drawInRect(NSRect::new(
                NSPoint::new(width - 52.0, top + 8.0),
                NSSize::new(14.0, 14.0),
            ));
        } else if !entry.ready {
            let font = NSFont::systemFontOfSize(11.0);
            let (words, color) = match entry.sign_in {
                Some(_) if self.ivars().signing_in.get() => {
                    ("Signing in…", NSColor::secondaryLabelColor())
                }
                Some(_) => ("Sign in", ember()),
                None if entry.model.is_some() => ("Not installed", NSColor::secondaryLabelColor()),
                None => ("Not connected", NSColor::secondaryLabelColor()),
            };
            let font = if entry.sign_in.is_some() {
                unsafe { NSFont::systemFontOfSize_weight(11.0, NSFontWeightSemibold) }
            } else {
                font
            };
            let x = width - 16.0 - text_width(words, &font);
            if entry.sign_in.is_some() {
                // A small rounded button around the words.
                let button = NSRect::new(
                    NSPoint::new(x - 8.0, top + 5.0),
                    NSSize::new(text_width(words, &font) + 16.0, 20.0),
                );
                round_rect(button, 10.0, &color.colorWithAlphaComponent(0.15));
            }
            draw_text(words, NSPoint::new(x, top + 8.0), &font, &color);
        }
    }

    /// Moves the highlight a good part of the way to its row on each tick,
    /// so it keeps up with the pointer without jumping.
    fn animate(&self) {
        let Some(entry) = self.ivars().highlight.get() else {
            return;
        };
        let Some(target) = self.row_top(entry) else {
            return;
        };
        let glide = self.ivars().glide.get();
        if (target - glide).abs() > 0.3 {
            let next = if reduce_motion() {
                target
            } else {
                glide + (target - glide) * 0.55
            };
            self.ivars().glide.set(next);
            self.setNeedsDisplay(true);
        }
    }
}

// ---- The footer about the highlighted model.

impl Footer {
    /// The model's effort levels, and Fast, as chips to click. The picked
    /// model's choice is lit; another model shows where it would start.
    fn draw_chips(&self, index: usize, plan: &crate::cli::PlanModel) {
        let picked = index == self.ivars().selected.get();
        let effort = if picked {
            self.ivars().effort.borrow().clone()
        } else {
            starting_effort(plan)
        };
        let fast = picked && self.ivars().fast.get();
        let font = NSFont::systemFontOfSize(11.0);
        let entry = &entries()[index];
        let words = chip_words(entry);
        let rects = chip_rects(&words);
        let mut kinds: Vec<(Chip, bool)> = plan
            .efforts
            .iter()
            .map(|level| {
                let on = effort.as_deref() == Some(level.as_str());
                (Chip::Effort(level.clone()), on)
            })
            .collect();
        if plan.fast.is_some() {
            kinds.push((Chip::Fast, fast));
        }
        let mut chips = Vec::new();
        for ((word, rect), (chip, on)) in words.into_iter().zip(rects).zip(kinds) {
            let fill = if on {
                NSColor::labelColor().colorWithAlphaComponent(0.16)
            } else {
                NSColor::labelColor().colorWithAlphaComponent(0.05)
            };
            round_rect(rect, 10.0, &fill);
            let color = if on {
                NSColor::labelColor()
            } else {
                NSColor::secondaryLabelColor()
            };
            draw_text(
                &word,
                NSPoint::new(rect.origin.x + 6.0, rect.origin.y + 3.0),
                &font,
                &color,
            );
            chips.push((rect, chip));
        }
        *self.ivars().chips.borrow_mut() = chips;
    }
}

pub struct FooterIvars {
    entry: Cell<Option<usize>>,
    /// Set when the highlighted model was picked but cannot be used yet.
    refused: Cell<bool>,
    /// Said instead of the model's description, such as how a sign-in went.
    notice: RefCell<Option<String>>,
    /// The picked model's effort (its agent's name for it) and Fast.
    effort: RefCell<Option<String>>,
    fast: Cell<bool>,
    /// The model the effort belongs to, an index into `entries()`.
    selected: Cell<usize>,
    /// Where each effort chip was drawn, for clicks.
    chips: RefCell<Vec<(NSRect, Chip)>>,
    /// The level just clicked, for `Act::Effort`.
    pending: RefCell<Option<String>>,
    act: RefCell<Option<Callback>>,
}

/// A chip in the footer of a Claude or ChatGPT model.
#[derive(Clone, Debug, PartialEq)]
enum Chip {
    Effort(String),
    Fast,
}

/// Every model starts at Medium, or the level nearest it.
pub fn starting_effort(plan: &crate::cli::PlanModel) -> Option<String> {
    let order = ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];
    let rank = |level: &str| order.iter().position(|l| *l == level).unwrap_or(2) as i64;
    plan.efforts
        .iter()
        .min_by_key(|level| (rank(level) - 2).abs())
        .cloned()
}

/// An effort level in the words its own maker's app uses: ChatGPT's Codex
/// says Light and Extra High, Claude Code says Low and xHigh.
pub fn effort_word(provider: &str, level: &str) -> String {
    match (provider, level) {
        ("ChatGPT", "low") => "Light".into(),
        ("ChatGPT", "xhigh") => "Extra High".into(),
        (_, "xhigh") => "xHigh".into(),
        (_, other) => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

/// The chips' words for a model: its effort levels, then Fast.
fn chip_words(entry: &Entry) -> Vec<String> {
    let Some(plan) = &entry.plan else {
        return Vec::new();
    };
    let mut words: Vec<String> = plan
        .efforts
        .iter()
        .map(|level| effort_word(&entry.provider, level))
        .collect();
    if plan.fast.is_some() {
        words.push("Fast".into());
    }
    words
}

/// Where each chip goes, wrapping onto a new row before the panel's edge.
fn chip_rects(words: &[String]) -> Vec<NSRect> {
    let font = NSFont::systemFontOfSize(11.0);
    let (mut x, mut y) = (12.0, 46.0);
    words
        .iter()
        .map(|word| {
            let width = text_width(word, &font) + 12.0;
            if x > 12.0 && x + width > WIDTH - 12.0 {
                x = 12.0;
                y += CHIP_ROW;
            }
            let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(width, 20.0));
            x += width + 4.0;
            rect
        })
        .collect()
}

/// The footer's height: room for as many chip rows as any model needs, so
/// it stays the same height while the pointer moves between models.
fn footer_height() -> f64 {
    let rows = entries()
        .iter()
        .map(|entry| {
            chip_rects(&chip_words(entry))
                .last()
                .map_or(1, |rect| ((rect.origin.y - 46.0) / CHIP_ROW) as usize + 1)
        })
        .max()
        .unwrap_or(1);
    FOOTER + (rows.max(1) - 1) as f64 * CHIP_ROW
}

define_class!(
    // SAFETY: NSView allows subclassing and `Footer` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = FooterIvars]
    pub struct Footer;

    impl Footer {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit = self.ivars().chips.borrow().iter().find_map(|(rect, chip)| {
                let inside = point.x >= rect.origin.x
                    && point.x < rect.origin.x + rect.size.width
                    && point.y >= rect.origin.y - 4.0
                    && point.y < rect.origin.y + rect.size.height + 4.0;
                inside.then(|| chip.clone())
            });
            let (Some(chip), Some(entry)) = (hit, self.ivars().entry.get()) else {
                return;
            };
            let callback = self.ivars().act.borrow().clone();
            if let Some(callback) = callback {
                match chip {
                    Chip::Effort(level) => {
                        *self.ivars().pending.borrow_mut() = Some(level);
                        callback(Act::Effort(entry));
                    }
                    Chip::Fast => callback(Act::Fast(entry)),
                }
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let Some(index) = self.ivars().entry.get() else {
                return;
            };
            let entry = &entries()[index];
            let width = self.bounds().size.width;
            NSColor::separatorColor().setFill();
            NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, 1.0)));
            let font = NSFont::systemFontOfSize(11.0);
            let color = if self.ivars().refused.get() {
                ember()
            } else {
                NSColor::secondaryLabelColor()
            };
            let notice = self.ivars().notice.borrow().clone();
            let color = if notice.is_some() { ember() } else { color };
            let attributes = attributes(&font, &color);
            let about = NSString::from_str(notice.as_deref().unwrap_or(&entry.about));
            let room = NSRect::new(NSPoint::new(14.0, 9.0), NSSize::new(width - 28.0, 32.0));
            unsafe { about.drawInRect_withAttributes(room, Some(&attributes)) };
            self.ivars().chips.borrow_mut().clear();
            if !entry.ready {
                return; // no made-up numbers for a model Gerb cannot use
            }
            if let Some(plan) = &entry.plan {
                if !plan.efforts.is_empty() || plan.fast.is_some() {
                    self.draw_chips(index, plan);
                    return;
                }
            }
            meter("Speed", entry.speed, NSPoint::new(14.0, 48.0));
            meter("Intelligence", entry.smarts, NSPoint::new(width / 2.0 + 4.0, 48.0));
        }
    }
);

/// A name and five small bars, the first `level` of them lit.
fn meter(name: &str, level: u8, at: NSPoint) {
    let font = NSFont::systemFontOfSize(11.0);
    let width = draw_text(name, at, &font, &NSColor::tertiaryLabelColor());
    for i in 0..5 {
        let lit = i < level;
        let color = if lit {
            ember()
        } else {
            NSColor::labelColor().colorWithAlphaComponent(0.12)
        };
        let rect = NSRect::new(
            NSPoint::new(at.x + width + 8.0 + i as f64 * 12.0, at.y + 5.0),
            NSSize::new(9.0, 4.0),
        );
        round_rect(rect, 2.0, &color);
    }
}

// ---- A see-through cover behind the panel: a click on it closes the panel.

pub struct CatcherIvars {
    act: RefCell<Option<Callback>>,
}

define_class!(
    // SAFETY: NSView allows subclassing and `Catcher` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = CatcherIvars]
    pub struct Catcher;

    impl Catcher {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let callback = self.ivars().act.borrow().clone();
            if let Some(callback) = callback {
                callback(Act::Close);
            }
        }
    }
);

// ---- The picker itself.

pub struct Picker {
    pub pill: Retained<Pill>,
    content: Retained<NSView>,
    panel: Retained<NSBox>,
    catcher: Retained<Catcher>,
    search: Retained<NSSearchField>,
    list: Retained<List>,
    /// Holds the list, so a long list scrolls instead of growing the panel.
    scroll: Retained<NSScrollView>,
    footer: Retained<Footer>,
    shown: RefCell<Vec<usize>>,
    open: Cell<bool>,
    /// The window size when the panel opened; a resize closes it.
    size: Cell<NSSize>,
    /// The panel's top edge, which stays put while a search changes its height.
    top: Cell<f64>,
    /// A sign-in running in the background, until it reports back.
    signing: RefCell<Option<std::sync::mpsc::Receiver<Result<(), String>>>>,
}

impl Picker {
    /// `content` is the window's content view, which the panel opens over.
    pub fn new(mtm: MainThreadMarker, content: &NSView) -> Rc<Picker> {
        let picker = Rc::new_cyclic(|me: &Weak<Picker>| {
            let me = me.clone();
            let act: Callback = Rc::new(move |act| {
                if let Some(picker) = me.upgrade() {
                    picker.act(act);
                }
            });
            // The model picked last time, if it can still be used.
            let last = load_list("LastModel");
            let start = entries()
                .iter()
                .position(|e| e.ready && last.first() == Some(&favorite_key(e)))
                .unwrap_or(0);
            let pill = Pill::new(mtm, &entries()[start]);
            *pill.ivars().act.borrow_mut() = Some(act.clone());

            let list = List::new(mtm);
            list.ivars().selected.set(start);
            *list.ivars().act.borrow_mut() = Some(act.clone());
            let search = NSSearchField::new(mtm);
            search.setPlaceholderString(Some(ns_string!("Search models")));
            search.setSendsSearchStringImmediately(true);
            search.setFocusRingType(NSFocusRingType::None);
            unsafe {
                search.setTarget(Some(&list));
                search.setAction(Some(sel!(searchChanged:)));
            }
            let footer = Footer::alloc(mtm).set_ivars(FooterIvars {
                entry: Cell::new(None),
                refused: Cell::new(false),
                notice: RefCell::new(None),
                effort: RefCell::new(None),
                fast: Cell::new(false),
                selected: Cell::new(0),
                chips: RefCell::new(Vec::new()),
                pending: RefCell::new(None),
                act: RefCell::new(Some(act.clone())),
            });
            let footer: Retained<Footer> = unsafe { msg_send![super(footer), init] };

            let panel = NSBox::new(mtm);
            panel.setBoxType(NSBoxType::Custom);
            panel.setTitlePosition(NSTitlePosition::NoTitle);
            panel.setCornerRadius(16.0);
            panel.setBorderWidth(1.0);
            panel.setBorderColor(&NSColor::separatorColor());
            panel.setFillColor(&NSColor::windowBackgroundColor());
            panel.setContentViewMargins(NSSize::new(0.0, 0.0));
            panel.setWantsLayer(true);
            let shadow = NSShadow::new();
            shadow.setShadowBlurRadius(18.0);
            shadow.setShadowOffset(NSSize::new(0.0, -6.0));
            shadow.setShadowColor(Some(&NSColor::blackColor().colorWithAlphaComponent(0.3)));
            panel.setShadow(Some(&shadow));
            let inside = panel.contentView().unwrap();
            let scroll = NSScrollView::new(mtm);
            scroll.setDrawsBackground(false);
            scroll.setHasVerticalScroller(true);
            scroll.setAutohidesScrollers(true);
            scroll.setScrollerStyle(NSScrollerStyle::Overlay);
            scroll.setBorderType(NSBorderType::NoBorder);
            scroll.contentView().setDrawsBackground(false);
            scroll.setDocumentView(Some(&list));
            for part in [&*search as &NSView, &scroll, &footer] {
                inside.addSubview(part);
            }

            let catcher = Catcher::alloc(mtm).set_ivars(CatcherIvars {
                act: RefCell::new(Some(act)),
            });
            let catcher: Retained<Catcher> = unsafe { msg_send![super(catcher), init] };
            catcher.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );

            Picker {
                pill,
                content: content.retain(),
                panel,
                catcher,
                search,
                list,
                scroll,
                footer,
                shown: RefCell::new(Vec::new()),
                open: Cell::new(false),
                size: Cell::new(NSSize::new(0.0, 0.0)),
                top: Cell::new(0.0),
                signing: RefCell::new(None),
            }
        });
        // The pill and the effort start from the model picked last time.
        let start = picker.selected();
        picker.footer.ivars().selected.set(start);
        *picker.footer.ivars().effort.borrow_mut() =
            entries()[start].plan.as_ref().and_then(starting_effort);
        picker.show_pill();
        picker
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// The Ollama model picked, or None for the stand-in.
    pub fn chosen(&self) -> Option<String> {
        entries().get(self.selected()).and_then(|e| e.model.clone())
    }

    /// The picked plan model's effort levels and Fast, if it is one.
    pub fn chosen_plan(&self) -> Option<&'static crate::cli::PlanModel> {
        entries().get(self.selected()).and_then(|e| e.plan.as_ref())
    }

    fn selected(&self) -> usize {
        self.list.ivars().selected.get()
    }

    /// Whether a model comes from another maker than the picked one, so it
    /// can check the picked one's work with other eyes.
    pub fn other_maker(&self, entry: usize) -> bool {
        entries()
            .get(entry)
            .is_some_and(|e| e.provider != entries()[self.selected()].provider)
    }

    /// Another model to hand a chat to when the picked one can't go on:
    /// a ready one from a different maker, favorites first.
    pub fn alternative(&self) -> Option<usize> {
        let now = &entries()[self.selected()];
        let favorites = self.list.ivars().favorites.borrow();
        let usable = |e: &Entry| {
            e.ready && e.model.is_some() && e.provider != now.provider && e.provider != "Built in"
        };
        let all = entries();
        (0..all.len())
            .filter(|&i| usable(&all[i]))
            .min_by_key(|&i| {
                let favorite = favorites.contains(&favorite_key(&all[i]));
                // Plans before local models, which are smaller.
                (!favorite, all[i].plan.is_none(), i)
            })
    }

    /// The picked model as one side of a comparison.
    pub fn current_lane(&self) -> crate::compare::Lane {
        let entry = &entries()[self.selected()];
        crate::compare::Lane {
            model: entry.model.clone(),
            choice: self.choice(),
            name: entry.name.clone(),
            logo: entry.icon.clone(),
        }
    }

    /// Models that could be the other side: ready ones besides the picked.
    pub fn others(&self) -> Vec<usize> {
        let now = self.selected();
        (0..entries().len())
            .filter(|&i| {
                let e = &entries()[i];
                i != now && e.ready && e.model.is_some() && e.provider != "Built in"
            })
            .collect()
    }

    /// Picks a model by its place in the list, as a click on it would.
    pub fn choose_entry(&self, entry: usize) {
        if entry < entries().len() {
            self.choose(entry);
        }
    }

    /// The picked model as the context card's tag shows it: its id (such
    /// as claude-opus-5-5) and its logo.
    pub fn chosen_tag(&self) -> (String, String) {
        let entry = &entries()[self.selected()];
        let id = match (&entry.plan, &entry.model) {
            (Some(plan), _) => plan.id.clone(),
            (None, Some(model)) => model.clone(),
            (None, None) => entry.name.clone(),
        };
        (id, entry.icon.clone())
    }

    fn act(&self, act: Act) {
        match act {
            Act::Open => self.open(),
            Act::Close => self.close(),
            Act::Hover(entry) => self.highlight(Some(entry)),
            Act::Pick(entry) => self.pick(entry),
            Act::Star(entry) => {
                let key = favorite_key(&entries()[entry]);
                let mut favorites = self.list.ivars().favorites.borrow_mut();
                toggle(&mut favorites, &key);
                save_list("FavoriteModels", &favorites);
                drop(favorites);
                self.layout();
            }
            Act::Effort(entry) => {
                let level = self.footer.ivars().pending.borrow_mut().take();
                self.choose(entry);
                *self.footer.ivars().effort.borrow_mut() = level;
                self.show_pill();
            }
            Act::Fast(entry) => {
                self.choose(entry);
                let fast = !self.footer.ivars().fast.get();
                self.footer.ivars().fast.set(fast);
                self.show_pill();
            }
            Act::Fold(group) => {
                if self.list.ivars().searching.get() {
                    return;
                }
                let mut folded = self.list.ivars().folded.borrow_mut();
                toggle(&mut folded, group);
                save_list("FoldedModelGroups", &folded);
                drop(folded);
                self.layout();
            }
            Act::Search => {
                let query = self.search.stringValue().to_string();
                self.list.ivars().searching.set(!query.trim().is_empty());
                *self.shown.borrow_mut() = matches(&query);
                let first = self.shown.borrow().first().copied();
                self.highlight(first);
                self.layout();
            }
        }
    }

    fn open(&self) {
        if self.open.replace(true) {
            return;
        }
        self.search.setStringValue(ns_string!(""));
        self.list.ivars().searching.set(false);
        *self.shown.borrow_mut() = (0..entries().len()).collect();
        self.highlight(Some(self.selected()));
        self.catcher.setFrame(self.content.bounds());
        self.content.addSubview(&self.catcher);
        self.content.addSubview(&self.panel);
        self.size.set(self.content.bounds().size);

        // Place the panel so the chosen model's row sits right over the pill.
        let pill = self
            .pill
            .convertRect_toView(self.pill.bounds(), Some(&self.content));
        let height = self.layout_height();
        let row = self.list.row_top(self.selected()).unwrap_or(0.0);
        let full = list_height_of(&self.list.ivars().lines.borrow());
        let shown = self.visible_list(full);
        // Scrolled so the chosen row sits in the middle when it can.
        let offset = (row + ROW / 2.0 - shown / 2.0).clamp(0.0, (full - shown).max(0.0));
        let row_middle = PAD + footer_height() + PAD + shown - (row - offset) - ROW / 2.0;
        let middle = pill.origin.y + pill.size.height / 2.0;
        self.top.set(middle - row_middle + height);
        self.place(pill.origin.x - 8.0);
        self.scroll_to(offset);
        if let Some(top) = self.list.row_top(self.selected()) {
            self.list.ivars().glide.set(top);
        }

        self.pill.set_open(true);
        if !reduce_motion() {
            self.panel.setAlphaValue(0.0);
            self.panel.animator().setAlphaValue(1.0);
        }
        if let Some(window) = self.content.window() {
            window.makeFirstResponder(Some(&self.search));
        }
    }

    pub fn close(&self) {
        if !self.open.replace(false) {
            return;
        }
        self.catcher.removeFromSuperview();
        self.panel.removeFromSuperview();
        self.pill.set_open(false);
    }

    fn pick(&self, entry: usize) {
        let model = &entries()[entry];
        if let Some(agent) = model.sign_in {
            self.start_sign_in(agent);
            return;
        }
        if !model.ready {
            // Said in the footer, in the accent color, right under the row.
            self.footer.ivars().refused.set(true);
            self.footer.setNeedsDisplay(true);
            return;
        }
        self.choose(entry);
        self.close();
    }

    /// Makes this model the picked one, without closing the panel. A new
    /// model starts at Medium effort, with Fast off.
    fn choose(&self, entry: usize) {
        let model = &entries()[entry];
        if !model.ready {
            return;
        }
        if self.list.ivars().selected.replace(entry) != entry
            || self.footer.ivars().selected.get() != entry
        {
            self.footer.ivars().selected.set(entry);
            *self.footer.ivars().effort.borrow_mut() =
                model.plan.as_ref().and_then(starting_effort);
            self.footer.ivars().fast.set(false);
        }
        save_list("LastModel", &[favorite_key(model)]);
        self.show_pill();
    }

    /// The pill shows the model, and for Claude and ChatGPT its effort.
    fn show_pill(&self) {
        let model = &entries()[self.selected()];
        let mut label = model.name.clone();
        if let Some(effort) = self.footer.ivars().effort.borrow().as_deref() {
            label.push_str(" · ");
            label.push_str(&effort_word(&model.provider, effort));
        }
        if self.footer.ivars().fast.get() {
            label.push_str(" · Fast");
        }
        self.pill.show_label(&label, &model.icon);
        self.list.setNeedsDisplay(true);
        self.footer.setNeedsDisplay(true);
    }

    /// Effort and Fast for the picked model, to pass to its agent.
    pub fn choice(&self) -> crate::cli::Choice {
        crate::cli::Choice {
            effort: self.footer.ivars().effort.borrow().clone(),
            fast: self.footer.ivars().fast.get(),
            ..Default::default()
        }
    }

    /// Runs the agent's own sign-in, which opens the browser. The list
    /// updates by itself when it is done; see `tick`.
    fn start_sign_in(&self, agent: crate::cli::Agent) {
        if self.signing.borrow().is_some() {
            return;
        }
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(crate::cli::sign_in(agent));
        });
        *self.signing.borrow_mut() = Some(result);
        self.list.ivars().signing_in.set(true);
        *self.footer.ivars().notice.borrow_mut() = Some(
            "Sign in on the page that opened in your browser. Gerb adds the models when you're done."
                .into(),
        );
        self.list.setNeedsDisplay(true);
        self.footer.setNeedsDisplay(true);
    }

    /// A sign-in ended: the models are worked out again, keeping the pick.
    fn signed_in(&self, result: Result<(), String>) {
        let picked = favorite_key(&entries()[self.selected()]);
        refresh_entries();
        let selected = entries()
            .iter()
            .position(|e| favorite_key(e) == picked)
            .unwrap_or(0);
        self.list.ivars().selected.set(selected);
        self.footer.ivars().selected.set(selected);
        self.list.ivars().signing_in.set(false);
        self.list.ivars().highlight.set(None);
        let failed = result.err();
        self.footer
            .ivars()
            .entry
            .set(failed.is_some().then_some(selected));
        *self.footer.ivars().notice.borrow_mut() = failed;
        let query = self.search.stringValue().to_string();
        *self.shown.borrow_mut() = matches(&query);
        if self.is_open() {
            self.layout();
        }
        self.footer.setNeedsDisplay(true);
    }

    /// Scrolls the list so `offset` points down from its top is at the top.
    fn scroll_to(&self, offset: f64) {
        let clip = self.scroll.contentView();
        clip.scrollToPoint(NSPoint::new(0.0, offset));
        self.scroll.reflectScrolledClipView(&clip);
    }

    /// Scrolls just enough to show this model's row.
    fn reveal(&self, entry: usize) {
        if let Some(top) = self.list.row_top(entry) {
            let rect = NSRect::new(NSPoint::new(0.0, top), NSSize::new(WIDTH, ROW));
            self.list.scrollRectToVisible(rect);
        }
    }

    fn highlight(&self, entry: Option<usize>) {
        self.list.ivars().highlight.set(entry);
        if self.footer.ivars().entry.replace(entry) != entry {
            self.footer.ivars().refused.set(false);
            if !self.list.ivars().signing_in.get() {
                *self.footer.ivars().notice.borrow_mut() = None;
            }
        }
        self.list.setNeedsDisplay(true);
        self.footer.setNeedsDisplay(true);
    }

    fn layout_height(&self) -> f64 {
        let ivars = self.list.ivars();
        let lines = lines(
            &self.shown.borrow(),
            &ivars.favorites.borrow(),
            &ivars.folded.borrow(),
            ivars.searching.get(),
        );
        let height =
            PAD + SEARCH + PAD + self.visible_list(list_height_of(&lines)) + PAD + footer_height();
        *self.list.ivars().lines.borrow_mut() = lines;
        height
    }

    /// Lays the panel out for the models shown, keeping its top edge still.
    fn layout(&self) {
        let x = self.panel.frame().origin.x;
        self.place(x);
    }

    /// How much of a list this tall shows at once: all of it, up to
    /// `MAX_LIST`, and less in a short window.
    fn visible_list(&self, full: f64) -> f64 {
        let room = self.content.bounds().size.height
            - 2.0 * MARGIN
            - (PAD + SEARCH + PAD + PAD + footer_height());
        full.min(MAX_LIST).min(room.max(ROW * 3.0))
    }

    fn place(&self, x: f64) {
        let height = self.layout_height();
        let footer = footer_height();
        let list_height = height - PAD - SEARCH - PAD - PAD - footer;
        let full = list_height_of(&self.list.ivars().lines.borrow());
        let bounds = self.content.bounds();
        let x = x.clamp(MARGIN, (bounds.size.width - WIDTH - MARGIN).max(MARGIN));
        let y = (self.top.get() - height)
            .clamp(MARGIN, (bounds.size.height - height - MARGIN).max(MARGIN));
        self.panel
            .setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH, height)));
        self.footer.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH, footer),
        ));
        self.scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, footer + PAD),
            NSSize::new(WIDTH, list_height),
        ));
        self.list.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH, full.max(list_height)),
        ));
        self.search.setFrame(NSRect::new(
            NSPoint::new(10.0, height - PAD - SEARCH + 4.0),
            NSSize::new(WIDTH - 20.0, SEARCH - 6.0),
        ));
        self.list.setNeedsDisplay(true);
    }

    /// Keys while the panel is open. Returns true when the key was used.
    pub fn key(&self, code: u16) -> bool {
        if !self.is_open() {
            return false;
        }
        // The rows on screen, so the arrows skip folded groups.
        let mut shown: Vec<usize> = Vec::new();
        for &(line, _) in self.list.ivars().lines.borrow().iter() {
            if let Line::Row(i) = line {
                if !shown.contains(&i) {
                    shown.push(i);
                }
            }
        }
        let current = self.list.ivars().highlight.get();
        match code {
            126 => self.highlight(step(&shown, current, -1)), // up
            125 => self.highlight(step(&shown, current, 1)),  // down
            115 => self.highlight(shown.first().copied()),    // home
            119 => self.highlight(shown.last().copied()),     // end
            36 | 76 => {
                if let Some(entry) = current {
                    self.pick(entry);
                }
            }
            53 | 48 => self.close(), // escape, tab
            _ => return false,
        }
        if let Some(entry) = self.list.ivars().highlight.get() {
            self.reveal(entry);
        }
        true
    }

    /// Moves animations on, and closes the panel if the window was resized.
    pub fn tick(&self) {
        self.pill.animate();
        let finished = self
            .signing
            .borrow()
            .as_ref()
            .and_then(|result| result.try_recv().ok());
        if let Some(result) = finished {
            *self.signing.borrow_mut() = None;
            self.signed_in(result);
        }
        if self.is_open() {
            if self.content.bounds().size != self.size.get() {
                self.close();
                return;
            }
            self.list.animate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_names_and_makers() {
        assert_eq!(matches(""), vec![0, 1, 2, 3]);
        assert_eq!(matches("claude"), vec![2]);
        assert_eq!(matches("chatgpt"), vec![3]);
        assert_eq!(matches("LOCAL"), vec![1]);
        assert!(matches("zzz").is_empty());
    }

    #[test]
    fn rows_are_grouped_under_their_maker() {
        let all = lines(&[0, 1], &[], &[], false);
        assert_eq!(all[0].0, Line::Heading("Built in"));
        assert_eq!(all[1].0, Line::Row(0));
        assert_eq!(all[2].0, Line::Heading("On this Mac"));
        assert!(all[3].1 > all[1].1);
    }

    #[test]
    fn every_model_starts_at_medium_or_nearest() {
        let plan = |levels: &[&str]| crate::cli::PlanModel {
            id: "m".into(),
            name: "M".into(),
            about: String::new(),
            efforts: levels.iter().map(|l| l.to_string()).collect(),
            default_effort: Some("low".into()),
            fast: None,
        };
        assert_eq!(
            starting_effort(&plan(&["low", "medium", "high"])).as_deref(),
            Some("medium")
        );
        assert_eq!(
            starting_effort(&plan(&["high", "max"])).as_deref(),
            Some("high")
        );
        assert_eq!(starting_effort(&plan(&[])), None);
        assert_eq!(effort_word("Claude", "xhigh"), "xHigh");
        assert_eq!(effort_word("Claude", "low"), "Low");
        assert_eq!(effort_word("ChatGPT", "xhigh"), "Extra High");
        assert_eq!(effort_word("ChatGPT", "low"), "Light");
        assert_eq!(effort_word("ChatGPT", "ultra"), "Ultra");
    }

    #[test]
    fn favorites_come_first_and_groups_fold() {
        let stand_in = favorite_key(&entries()[0]);
        let all = lines(
            &[0, 1],
            std::slice::from_ref(&stand_in),
            &["On this Mac".into()],
            false,
        );
        assert_eq!(
            all.iter().map(|l| l.0).collect::<Vec<_>>(),
            vec![
                Line::Heading(FAVORITES),
                Line::Row(0),
                Line::Heading("Built in"),
                Line::Row(0),
                Line::Heading("On this Mac"), // folded: no rows under it
            ]
        );
        // A search shows everything, once.
        let found = lines(&[1], &[stand_in], &["On this Mac".into()], true);
        assert_eq!(found[1].0, Line::Row(1));
    }

    #[test]
    fn the_local_model_nearest_4b_comes_first() {
        let model = |name: &str, size: &str| crate::ollama::Installed {
            name: name.into(),
            size: size.into(),
            family: "qwen".into(),
        };
        let list = build_entries(
            &[
                model("small", "2.3B"),
                model("mid", "4.7B"),
                model("big", "9.7B"),
            ],
            &[(
                crate::cli::Agent::Codex,
                Ok(vec![crate::cli::PlanModel {
                    id: "gpt-x".into(),
                    name: "GPT-X".into(),
                    about: "Good.".into(),
                    efforts: vec!["low".into(), "high".into()],
                    default_effort: Some("low".into()),
                    fast: None,
                }]),
            )],
        );
        assert_eq!(list[0].model.as_deref(), Some("mid"));
        assert!(list.iter().any(|e| e.name == "Stand-in" && e.ready));
        assert!(list.iter().all(|e| e.name != "Local model"));
        // Without Ollama, the stand-in is the default.
        assert_eq!(build_entries(&[], &[])[0].name, "Stand-in");
        // A signed-in plan can be chosen; one that isn't installed says so.
        let chatgpt = list.iter().find(|e| e.name == "GPT-X").unwrap();
        assert!(chatgpt.ready && chatgpt.provider == "ChatGPT");
        assert_eq!(chatgpt.model.as_deref(), Some("subscription:codex:gpt-x"));
        let claude = list.iter().find(|e| e.name == "Claude Code").unwrap();
        assert!(!claude.ready && claude.about.contains("Not installed"));
    }

    #[test]
    fn arrow_keys_wrap_around() {
        let shown = [0, 2, 3];
        assert_eq!(step(&shown, Some(3), 1), Some(0));
        assert_eq!(step(&shown, Some(0), -1), Some(3));
        assert_eq!(step(&shown, None, 1), Some(0));
        assert_eq!(step(&[], None, 1), None);
    }
}
