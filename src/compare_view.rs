//! The comparison card: two columns, one per model, filling in as each
//! works. Under each answer: what it changed in its copy, how long it took,
//! and Keep, which puts that side's changes in the folder.

use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::Event;
use crate::compare::LaneEvent;
use crate::ui::{add, card, pin_x, pin_y, text};

struct Column {
    name: String,
    card: Retained<NSBox>,
    status: Retained<NSTextField>,
    activity: Retained<NSTextField>,
    body: Retained<NSTextField>,
    keep: Retained<NSButton>,
    words: String,
    /// What it changed, for the verdict.
    diff: crate::checkpoints::ReviewDiff,
    started: Instant,
    /// How it ended: worked, files changed, seconds.
    done: Option<(bool, usize, u64)>,
}

pub struct CompareCard {
    pub row: Retained<NSView>,
    columns: Vec<Column>,
    kept: Option<usize>,
    /// The request both sides worked on.
    pub request: String,
    /// "Which is better?", shown once both sides are done.
    judge: Retained<NSButton>,
    verdict: Retained<NSTextField>,
}

impl CompareCard {
    /// `lanes` are each side's name and logo. Keep sends `action` to
    /// `target` with the side's number as the button's tag; "Which is
    /// better?" sends `judge_action`.
    pub fn new(
        mtm: MainThreadMarker,
        lanes: &[(String, String)],
        request: &str,
        target: &AnyObject,
        action: Sel,
        judge_action: Sel,
    ) -> CompareCard {
        let row = NSView::new(mtm);
        let outer = NSStackView::new(mtm);
        outer.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        outer.setAlignment(NSLayoutAttribute::Leading);
        outer.setSpacing(8.0);
        add(&row, &outer);
        pin_x(&outer, &row, 0.0);
        pin_y(&outer, &row, 4.0);
        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        stack.setDistribution(NSStackViewDistribution::FillEqually);
        stack.setAlignment(NSLayoutAttribute::Top);
        stack.setSpacing(10.0);
        outer.addArrangedSubview(&stack);
        stack
            .widthAnchor()
            .constraintEqualToAnchor(&outer.widthAnchor())
            .setActive(true);
        // A blind verdict from another model, only when asked: it costs a
        // little of the person's plan.
        let foot = NSStackView::new(mtm);
        foot.setSpacing(8.0);
        foot.setAlignment(NSLayoutAttribute::FirstBaseline);
        let judge = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Which is better?"),
                Some(target),
                Some(judge_action),
                mtm,
            )
        };
        judge.setBezelStyle(NSBezelStyle::Push);
        judge.setControlSize(NSControlSize::Small);
        judge.setHidden(true);
        let verdict = text(
            mtm,
            "",
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
        );
        verdict.setHidden(true);
        foot.addArrangedSubview(&judge);
        foot.addArrangedSubview(&verdict);
        outer.addArrangedSubview(&foot);
        foot.widthAnchor()
            .constraintEqualToAnchor(&outer.widthAnchor())
            .setActive(true);
        let columns = lanes
            .iter()
            .enumerate()
            .map(|(n, (name, logo))| {
                let column = column(mtm, n, name, logo, target, action);
                stack.addArrangedSubview(&column.card);
                column
            })
            .collect();
        CompareCard {
            row,
            columns,
            kept: None,
            request: request.to_string(),
            judge,
            verdict,
        }
    }

    /// Each side's answer and changes, in order, once all are done and
    /// worked; None while any is working or if one failed.
    pub fn sides(&self) -> Option<Vec<(String, crate::checkpoints::ReviewDiff)>> {
        self.columns
            .iter()
            .map(|c| match c.done {
                Some((true, _, _)) => Some((c.words.clone(), c.diff.clone())),
                _ => None,
            })
            .collect()
    }

    /// The judge is reading: say who.
    pub fn judging(&self, name: &str) {
        self.judge.setHidden(true);
        let words = format!("{name} is comparing them, without knowing which is which…");
        self.verdict.setStringValue(&NSString::from_str(&words));
        self.verdict
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
        self.verdict.setHidden(false);
    }

    /// The verdict, with the side it picked marked. `cost` is its time and
    /// tokens.
    pub fn verdict(&self, words: Result<String, String>, cost: &str) {
        match words {
            Ok(words) => {
                let winner = crate::discuss::winner(&words);
                // A and B become the names the person sees.
                let mut named = words;
                for (n, column) in self.columns.iter().enumerate() {
                    let side = (b'A' + n as u8) as char;
                    named = named
                        .replace(&format!("Side {side}"), &column.name)
                        .replace(&format!("side {side}"), &column.name);
                }
                let shown = format!("{}{cost}", plain(&named));
                self.verdict.setStringValue(&NSString::from_str(&shown));
                self.verdict.setTextColor(Some(&NSColor::labelColor()));
                if let Some(column) = winner.and_then(|n| self.columns.get(n)) {
                    if self.kept.is_none() {
                        column.card.setBorderColor(&NSColor::systemGreenColor());
                        column.status.setStringValue(&NSString::from_str("Better"));
                        column
                            .status
                            .setTextColor(Some(&NSColor::systemGreenColor()));
                    }
                }
            }
            Err(problem) => {
                let shown = format!("{problem}{cost}");
                self.verdict.setStringValue(&NSString::from_str(&shown));
                self.verdict
                    .setTextColor(Some(&NSColor::secondaryLabelColor()));
                if self.kept.is_none() {
                    self.judge.setHidden(false);
                    self.judge.setEnabled(true);
                }
            }
        }
    }

    pub fn event(&mut self, lane: usize, event: LaneEvent) {
        let Some(column) = self.columns.get_mut(lane) else {
            return;
        };
        match event {
            LaneEvent::Agent(Event::TextDelta(more)) => {
                column.words.push_str(&more);
                column.show_words();
            }
            LaneEvent::Agent(Event::Text(words)) => {
                // After deltas this is their sum; otherwise it is new.
                if !column.words.ends_with(words.trim_end()) {
                    if !column.words.is_empty() {
                        column.words.push_str("\n\n");
                    }
                    column.words.push_str(&words);
                }
                column.show_words();
            }
            LaneEvent::Agent(Event::ToolStarted(what)) => {
                column.activity.setStringValue(&NSString::from_str(&what));
                column.activity.setHidden(false);
            }
            LaneEvent::Agent(_) => {}
            LaneEvent::Done {
                result,
                files,
                diff,
            } => {
                column.diff = diff;
                let seconds = column.started.elapsed().as_secs();
                column.done = Some((result.is_ok(), files.len(), seconds));
                match result {
                    Ok(()) => {
                        column.activity.setHidden(files.is_empty());
                        let names: Vec<String> = files
                            .iter()
                            .take(4)
                            .map(|(s, p)| format!("{} {p}", change_word(*s)))
                            .collect();
                        let more = files.len().saturating_sub(4);
                        let mut line = names.join(", ");
                        if more > 0 {
                            line.push_str(&format!(" and {more} more"));
                        }
                        column.activity.setStringValue(&NSString::from_str(&line));
                        column.keep.setEnabled(true);
                    }
                    Err(problem) => {
                        column.activity.setHidden(true);
                        if column.words.is_empty() {
                            column.body.setStringValue(&NSString::from_str(&problem));
                            column.body.setTextColor(Some(&NSColor::systemRedColor()));
                        }
                    }
                }
                column.show_status();
                if self.kept.is_none() && self.columns.len() == 2 && self.sides().is_some() {
                    self.judge.setHidden(false);
                }
            }
        }
    }

    /// Runs the clocks while sides are working.
    pub fn tick(&self) {
        for column in &self.columns {
            if column.done.is_none() {
                column.show_status();
            }
        }
    }

    /// A side was kept: it stays bright with a check, the other fades.
    pub fn kept(&mut self, lane: usize) {
        self.kept = Some(lane);
        self.judge.setHidden(true);
        for (n, column) in self.columns.iter().enumerate() {
            column.keep.setHidden(true);
            if n == lane {
                column.card.setBorderColor(&NSColor::controlAccentColor());
                column.status.setStringValue(&NSString::from_str("Kept"));
                column
                    .status
                    .setTextColor(Some(&NSColor::controlAccentColor()));
            } else {
                column.card.setAlphaValue(0.45);
            }
        }
    }

    /// A side's model name.
    pub fn name(&self, lane: usize) -> String {
        self.columns
            .get(lane)
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }

    /// Keep goes away once the chat moves on without one.
    pub fn close(&self) {
        if self.kept.is_none() {
            for column in &self.columns {
                column.keep.setHidden(true);
            }
            self.judge.setHidden(true);
        }
    }
}

impl Column {
    /// The answer as the chat shows replies: headings, bold, lists, code
    /// and links, not the plain text it used to be.
    fn show_words(&self) {
        self.body.setTextColor(Some(&NSColor::labelColor()));
        self.body.setAllowsEditingTextAttributes(true);
        self.body
            .setAttributedStringValue(&crate::reply::rich_document(&self.words));
    }

    fn show_status(&self) {
        let words = match self.done {
            None => format!("Working · {}", clock(self.started.elapsed().as_secs())),
            Some((false, _, seconds)) => format!("Failed · {}", clock(seconds)),
            Some((true, 0, seconds)) => clock(seconds),
            Some((true, 1, seconds)) => format!("1 file · {}", clock(seconds)),
            Some((true, files, seconds)) => format!("{files} files · {}", clock(seconds)),
        };
        self.status.setStringValue(&NSString::from_str(&words));
    }
}

fn column(
    mtm: MainThreadMarker,
    lane: usize,
    name: &str,
    logo: &str,
    target: &AnyObject,
    action: Sel,
) -> Column {
    let card = card(mtm, 12.0);
    let inside = card.contentView().unwrap();
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setSpacing(8.0);
    add(&inside, &stack);
    pin_x(&stack, &inside, 14.0);
    pin_y(&stack, &inside, 12.0);

    // The model, and how it is doing.
    let head = NSStackView::new(mtm);
    head.setSpacing(6.0);
    let icon = NSImageView::imageViewWithImage(
        &crate::icons::colored(logo, 13.0, &NSColor::labelColor()),
        mtm,
    );
    let title = text(
        mtm,
        name,
        &NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightSemibold }),
        &NSColor::labelColor(),
    );
    title.setSelectable(false);
    title.setMaximumNumberOfLines(1);
    let status = text(
        mtm,
        "Working",
        &NSFont::monospacedDigitSystemFontOfSize_weight(11.5, unsafe { NSFontWeightRegular }),
        &NSColor::secondaryLabelColor(),
    );
    status.setSelectable(false);
    status.setAlignment(NSTextAlignment::Right);
    status
        .setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    status.setContentCompressionResistancePriority_forOrientation(
        760.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    head.addArrangedSubview(&icon);
    head.addArrangedSubview(&title);
    head.addArrangedSubview(&status);
    stack.addArrangedSubview(&head);
    head.widthAnchor()
        .constraintEqualToAnchor(&stack.widthAnchor())
        .setActive(true);

    // What it is doing now; when done, what it changed.
    let activity = text(
        mtm,
        "",
        &NSFont::systemFontOfSize(11.5),
        &NSColor::tertiaryLabelColor(),
    );
    activity.setMaximumNumberOfLines(2);
    activity.setHidden(true);
    stack.addArrangedSubview(&activity);

    let body = text(
        mtm,
        "Waiting for the first words…",
        &NSFont::systemFontOfSize(13.0),
        &NSColor::secondaryLabelColor(),
    );
    stack.addArrangedSubview(&body);
    body.widthAnchor()
        .constraintEqualToAnchor(&stack.widthAnchor())
        .setActive(true);
    activity
        .widthAnchor()
        .constraintEqualToAnchor(&stack.widthAnchor())
        .setActive(true);

    let keep = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("Keep this one"),
            Some(target),
            Some(action),
            mtm,
        )
    };
    keep.setTag(lane as isize);
    keep.setBezelStyle(NSBezelStyle::Push);
    keep.setControlSize(NSControlSize::Small);
    keep.setEnabled(false);
    stack.addArrangedSubview(&keep);

    let started = Instant::now();
    Column {
        name: name.to_string(),
        card,
        status,
        activity,
        body,
        keep,
        words: String::new(),
        diff: Default::default(),
        started,
        done: None,
    }
}

fn change_word(status: char) -> &'static str {
    match status {
        'A' => "Added",
        'D' => "Deleted",
        _ => "Changed",
    }
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The answer without markdown's marks, which a plain label would show.
fn plain(words: &str) -> String {
    let mut out = String::new();
    for line in words.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            continue;
        }
        let line = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
            .map_or(line.to_string(), str::to_string);
        let line = match line.trim_start().strip_prefix("- ") {
            Some(rest) => format!("• {rest}"),
            None => line,
        };
        out.push_str(&unlink(&line).replace("**", "").replace('`', ""));
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// "[main.py](/path/main.py:3)" becomes "main.py".
fn unlink(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|c| open + c) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|e| close + e) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_marks_are_left_out() {
        assert_eq!(
            plain("## Fix\n- use **sum** of `xs`\n```py\nx = 1\n```"),
            "Fix\n• use sum of xs\nx = 1"
        );
        assert_eq!(clock(75), "1:15");
        assert_eq!(plain("in [main.py](/x/main.py:3) now"), "in main.py now");
    }
}
