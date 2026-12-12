//! Talk it over: two models take turns on one request in the same chat.
//! The first answers and does the work; the other reviews it and fixes
//! what is wrong; they go back and forth until one agrees with the other,
//! or the turns run out. They work one at a time in the real folder, so
//! approvals and checkpoints work as in any turn.

/// The most turns in one discussion, counting the first answer: an answer,
/// a check, a reply to the check, and a last word. Research on model
/// debates finds the useful work happens in the first rounds and later
/// ones mostly add cost ("Debate or Vote", NeurIPS 2025, and the
/// early-stopping work after it), so Gerb stops at four, and sooner as
/// soon as they agree.
pub const MOST_TURNS: usize = 4;

/// The earlier, longer debate (six turns, every turn researching again,
/// the first check arguing the other side), kept only to measure the new
/// one against: `GERB_DEBATE=old`.
pub fn old_style() -> bool {
    std::env::var("GERB_DEBATE").is_ok_and(|v| v == "old")
}

/// The most turns, in the style in use.
pub fn most_turns() -> usize {
    if old_style() {
        6
    } else {
        MOST_TURNS
    }
}

/// The longest one turn of a debate may take, researching included.
pub const TURN_TIME: std::time::Duration = std::time::Duration::from_secs(600);

/// Starts a message Gerb wrote to one of the models, as the chat keeps it:
/// the mark, the model's name, a new line, then the words.
pub const MARK: &str = "\u{2063}gerb-discuss\u{2063}";

/// What Gerb asks the model whose turn it is, after the first answer:
/// turn 1 checks the answer, turn 2 answers the check's points, turn 3
/// gives the last word. Each is short and looks up only what is in
/// doubt, so a talk costs a little more than one answer, not several.
pub fn turn_prompt(other: &str, turn: usize) -> String {
    if old_style() {
        let last = turn + 1 == most_turns();
        return review_prompt(other, last, turn == 1);
    }
    match turn {
        1 => format!(
            "{other} answered the request above. Check its answer; don't redo the whole \
             task. Verify the claims the answer depends on, and look something up only \
             when you doubt a claim or it isn't backed, opening two pages at most. Start your reply with \"I \
             agree.\" on its own when the answer holds (small additions don't count), \
             then say in one line why. Otherwise start with \"I disagree.\" and give at \
             most three numbered points, each a concrete fact with its source as a link, \
             and what the answer should say instead. Keep it short."
        ),
        2 => format!(
            "{other} checked your answer; its points are above. Answer only those \
             points. Start with \"I agree.\" if its points are right and give the \
             corrected answer for the person. If you still disagree, start with \"I \
             disagree.\", answer each point with one fact and its source, and give your \
             final answer. Look up only what the points need, two pages at most. Keep it short."
        ),
        _ => format!(
            "{other} answered your points above. This is the last turn. Start with \"I \
             agree.\" if its answer now holds, or \"I disagree.\" if not, say why in a \
             line or two, and end with the final answer for the person."
        ),
    }
}

/// The earlier style's prompt after the first answer.
fn review_prompt(other: &str, last_turn: bool, first_reply: bool) -> String {
    let close = if last_turn {
        " This is the last turn, so end with your final answer for the person."
    } else {
        ""
    };
    // Two models often land on the same pick at once, and a debate that
    // never starts tests nothing: on a choice, the first reply argues the
    // strongest other option, and the evidence settles it from there.
    let side = if first_reply {
        format!(
            " If the request is a choice between options, take the side of the \
             strongest option {other} did not pick and argue it as well as the evidence \
             allows; say I agree at once only if the evidence leaves it no real case."
        )
    } else {
        String::new()
    };
    format!(
        "You are debating this request with {other}, another AI assistant. Its reply \
         is above, and it may have changed files in the folder. Start your reply with \
         \"I agree.\" or \"I disagree.\" on its own, then make your case. This is a \
         debate on evidence, not opinion: before you answer, look for new information \
         yourself (search the web and open the pages, or read the files that matter), \
         check the facts {other} gave, and state the facts that back your side, each \
         with its source as a link. Answer {other}'s strongest fact directly. Hold your \
         position while your evidence is stronger; say I agree as soon as theirs is \
         better, and name the fact that convinced you. A small addition doesn't make \
         it a disagreement.{side} Keep it short.{close}"
    )
}

/// Added to the first answer of a discussion: it opens a debate on facts.
pub fn opening(request: &str, other: &str) -> String {
    if !old_style() {
        return format!(
            "{request}\n\n({other} will check your answer. Back the facts it rests \
             on with sources as links, opening only the pages you need.)"
        );
    }
    format!(
        "{request}\n\n(You answer first; {other} will check your answer and may push \
         back. Look things up before you answer, search the web and open the pages or \
         read the files that matter, and back your answer with facts, each with its \
         source as a link.)"
    )
}

/// What the chat keeps of a second-opinion ask; the full ask is long and
/// repeats the answer.
pub const SECOND_OPINION: &str =
    "Give a second opinion on the last answer, without changing files.";

/// The speaker line's words for one of Gerb's turn changes.
pub fn role(words: &str) -> String {
    match words.strip_prefix(SECOND_OPINION) {
        Some(rest) if !rest.trim().is_empty() => {
            format!("gives a second opinion · {}", rest.trim())
        }
        Some(_) => "gives a second opinion".to_string(),
        None => "reviews".to_string(),
    }
}

/// How much of a turn's changes a second opinion was shown, for the
/// speaker line; empty when it saw them all.
pub fn coverage(diff: &crate::checkpoints::ReviewDiff) -> String {
    if diff.shown == diff.files {
        String::new()
    } else {
        format!("saw {} of {} changed files in full", diff.shown, diff.files)
    }
}

/// What Gerb asks a model for a second opinion on one answer: the
/// person's request, the answer, and the files that turn changed.
pub fn second_opinion_prompt(
    author: &str,
    question: &str,
    answer: &str,
    diff: &crate::checkpoints::ReviewDiff,
) -> String {
    let changes = if diff.files == 0 {
        String::new()
    } else if diff.shown == diff.files {
        format!(
            "\n\nThe changes it made to files, as a diff:\n\n<diff>\n{}\n</diff>",
            diff.text
        )
    } else {
        format!(
            "\n\nIt changed {} files. {} are shown in full below; the rest are listed by \
             size. Open a listed file only where the code or the answer points to a \
             likely problem. For data files, check the code that reads or writes them \
             and look at a few lines at most, never the whole file.\n\n<diff>\n{}\n</diff>",
            diff.files, diff.shown, diff.text
        )
    };
    format!(
        "You are giving a second opinion on another AI assistant's work ({author}). \
         Don't change any files. Read the folder if it helps.\n\n\
         The person asked:\n<request>\n{question}\n</request>\n\n\
         {author} answered:\n<answer>\n{answer}\n</answer>{changes}\n\n\
         Find what is wrong, missing or risky: bugs, wrong facts, edge cases, \
         changes beyond what was asked. Work from what is here and open a file only \
         when you must. Start with a one-line verdict (\"Looks right\", \
         \"Minor issues\" or \"Problems found\"), then at most five issues, most \
         important first, a line each, with the file and line. If it is right, say \
         so in a sentence. No preamble."
    )
}

/// A waiting change cut to about `most` bytes at a line end, and how many
/// of its lines were left out.
pub fn trim_change(change: &str, most: usize) -> (String, usize) {
    if change.len() <= most {
        return (change.to_string(), 0);
    }
    let mut kept = String::new();
    let mut left = 0;
    for line in change.lines() {
        if left == 0 && kept.len() + line.len() < most {
            kept.push_str(line);
            kept.push('\n');
        } else {
            left += 1;
        }
    }
    (kept, left)
}

/// What Gerb asks a model about a change waiting for the person's OK.
pub fn change_check_prompt(author: &str, request: &str, change: &str) -> String {
    let (change, left) = trim_change(change, 8_000);
    let change = if left == 0 {
        change
    } else {
        format!(
            "{change}… and {left} more lines, not shown to keep this short. If the file \
             is data, judge the code around it, not the rows; otherwise open the file \
             read-only only if what is shown points to a problem."
        )
    };
    format!(
        "Another AI assistant ({author}) wants to make this change while working on \
         the person's request, and the person must approve it first. Don't change \
         any files.\n\nThe request:\n<request>\n{request}\n</request>\n\n\
         The change:\n<change>\n{change}\n</change>\n\n\
         Is it safe and right? Answer in at most three short lines, starting with \
         \"Looks right\", \"Minor issues\" or \"Problems found\". Name a real \
         problem only. No preamble."
    )
}

/// Runs a reviewer with nothing shown and nothing allowed, and gives back
/// its last words.
pub fn quiet_review(
    lane: &crate::lane::Lane,
    folder: &std::path::Path,
    prompt: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> (Result<String, String>, crate::agent::Spent) {
    struct Quiet(crate::agent::Spent);
    impl crate::agent::Host for Quiet {
        fn emit(&mut self, event: crate::agent::Event) {
            if let crate::agent::Event::Spent(spent) = event {
                self.0 = spent;
            }
        }
        fn approve(&mut self, _ask: &crate::tools::Ask) -> bool {
            false
        }
    }
    let Some((which, name)) = lane.model.as_deref().and_then(crate::cli::plan_model) else {
        let problem = format!(
            "{} can't check changes; Claude and ChatGPT models can.",
            lane.name
        );
        return (Err(problem), Default::default());
    };
    let mut choice = lane.choice.clone();
    choice.budget = Some(crate::settings::limit(
        "CheckLimit",
        crate::picker::CHECK_BUDGET,
    ));
    choice.time_limit = Some(std::time::Duration::from_secs(60));
    let mut messages = Vec::new();
    let mut host = Quiet(Default::default());
    let result = crate::cli::run_turn(
        which,
        name,
        &choice,
        folder,
        prompt,
        &mut None,
        &mut messages,
        &mut host,
        cancel,
        &mut crate::cli::Fork::default(),
    );
    (result.and_then(|()| last_words(&messages)), host.0)
}

/// The last thing a reply said.
fn last_words(messages: &[crate::agent::Message]) -> Result<String, String> {
    messages
        .iter()
        .rev()
        .flat_map(|m| m.blocks.iter().rev())
        .find_map(|b| match b {
            crate::agent::Block::Text(words) if !words.trim().is_empty() => {
                Some(words.trim().to_string())
            }
            _ => None,
        })
        .ok_or_else(|| "The check came back empty.".to_string())
}

/// The message as the chat keeps it, so it can be shown as a turn change
/// rather than as something the person wrote.
pub fn kept(name: &str, prompt: &str) -> String {
    format!("{MARK}{name}\n{prompt}")
}

/// The speaker's name and Gerb's words, if a message is one of Gerb's.
pub fn parse(message: &str) -> Option<(&str, &str)> {
    let rest = message.strip_prefix(MARK)?;
    Some(rest.split_once('\n').unwrap_or((rest, "")))
}

/// Whether a reply agrees with the one before it.
/// What a reply that came round says after "I agree.", cut to a sentence
/// or two, for the line that ends the debate.
pub fn why_agreed(reply: &str) -> String {
    let rest = reply.trim_start();
    let rest = rest
        .split_once(['.', '\n'])
        .map_or(rest, |(_, after)| after)
        .trim();
    let plain: String = rest
        .replace("**", "")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // A sentence that names a fact settles more than one that only
    // restates the position, so quote the first such sentence if there is one.
    if let Some(fact) = plain.split_inclusive(". ").find(|s| names_a_fact(s)) {
        return shorten(fact.trim());
    }
    let mut out = String::new();
    for sentence in plain.split_inclusive(". ") {
        if out.len() + sentence.len() > 240 && !out.is_empty() {
            break;
        }
        out.push_str(sentence);
    }
    shorten(out.trim())
}

/// Whether a sentence gives a reason: a number, a source, or words like
/// "because" or "convinced".
fn names_a_fact(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    sentence.chars().any(|c| c.is_ascii_digit())
        || [
            "because",
            "convinced",
            "source",
            "according to",
            "benchmark",
        ]
        .iter()
        .any(|w| lower.contains(w))
}

/// Cuts text to a length that fits on the closing line.
fn shorten(text: &str) -> String {
    if text.chars().count() > 260 {
        format!("{}…", text.chars().take(259).collect::<String>())
    } else {
        text.to_string()
    }
}

pub fn agreed(reply: &str) -> bool {
    // The first line that takes a side decides: a model may first say
    // what it is about to check ("I'll verify the dates...").
    reply
        .lines()
        .map(|line| {
            line.trim_start()
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .to_uppercase()
        })
        .find_map(|line| {
            let line = line.strip_prefix("I ").unwrap_or(&line).to_string();
            if line.starts_with("DISAGREE") {
                Some(false)
            } else if line.starts_with("AGREED")
                || line.starts_with("AGREE.")
                || line.starts_with("AGREE,")
                || line == "AGREE"
            {
                Some(true)
            } else {
                None
            }
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_taken_after_a_preamble_still_counts() {
        assert!(agreed(
            "I’ll check the dates on Apple's site.\n\nI agree.\nIt was 2008."
        ));
        assert!(!agreed("I’ll check.\nI disagree.\n1. It was 2009."));
        assert!(!agreed("I'll look at it."));
    }

    #[test]
    fn a_long_change_is_cut_at_a_line_and_says_how_much() {
        let change: String = (0..2000).map(|i| format!("+line {i}\n")).collect();
        let (kept, left) = trim_change(&change, 8_000);
        assert!(kept.len() <= 8_000 && kept.ends_with('\n'));
        assert_eq!(kept.lines().count() + left, 2000);
        let prompt = change_check_prompt("Sonnet", "do it", &change);
        assert!(prompt.contains(&format!("and {left} more lines")));
        assert_eq!(trim_change("short", 8_000), ("short".to_string(), 0));
    }

    #[test]
    fn the_speaker_line_says_how_much_a_review_saw() {
        let some = crate::checkpoints::ReviewDiff {
            text: String::new(),
            files: 3,
            shown: 1,
        };
        let all = crate::checkpoints::ReviewDiff {
            text: String::new(),
            files: 2,
            shown: 2,
        };
        assert_eq!(coverage(&some), "saw 1 of 3 changed files in full");
        assert_eq!(coverage(&all), "");
        let kept = format!("{SECOND_OPINION} {}", coverage(&some));
        assert_eq!(
            role(&kept),
            "gives a second opinion · saw 1 of 3 changed files in full"
        );
        assert_eq!(role(SECOND_OPINION), "gives a second opinion");
        assert_eq!(role("anything else"), "reviews");
    }

    #[test]
    fn a_partial_review_tells_the_reviewer_what_is_left_out() {
        let diff = crate::checkpoints::ReviewDiff {
            text: "- data.csv (data, +50000 −0 lines)".into(),
            files: 2,
            shown: 1,
        };
        let prompt = second_opinion_prompt("Sonnet", "q", "a", &diff);
        assert!(prompt.contains("It changed 2 files. 1 are shown in full"));
        assert!(prompt.contains("never the whole file"));
    }

    #[test]
    fn spent_reads_in_thousands() {
        let spent = crate::agent::Spent {
            input: 23_409,
            cached: 21_120,
            output: 104,
        };
        assert_eq!(spent.words(), "24k tokens (21k cached)");
        let small = crate::agent::Spent {
            input: 800,
            cached: 0,
            output: 20,
        };
        assert_eq!(small.words(), "820 tokens");
    }

    #[test]
    fn an_ask_names_its_card() {
        let ask = crate::tools::ask(
            std::path::Path::new("/tmp"),
            "run_command",
            &serde_json::json!({"command": "python3 report.py"}),
        );
        assert_eq!(
            ask.card,
            crate::tools::describe(
                "run_command",
                &serde_json::json!({"command": "python3 report.py"})
            )
        );
    }

    #[test]
    fn gerbs_own_messages_come_back_apart() {
        let stored = kept("GPT-6.2-Sol", "Review it.");
        assert_eq!(parse(&stored), Some(("GPT-6.2-Sol", "Review it.")));
        assert_eq!(parse("Review it."), None);
    }

    #[test]
    fn agreement_is_read_from_the_start() {
        assert!(agreed("AGREED. The fix is right."));
        assert!(agreed("I agree. Go is the gentler start."));
        assert_eq!(
            why_agreed("I agree.\n\n**Go wins:** the Centrifugo benchmark held 1M sockets. More detail follows here."),
            "Go wins: the Centrifugo benchmark held 1M sockets."
        );
        assert_eq!(
            why_agreed("I agree. That is a fair position. I was convinced because the 2024 survey found Go ships faster. Thanks."),
            "I was convinced because the 2024 survey found Go ships faster."
        );
        assert_eq!(
            why_agreed("I agree. Go is the gentler start. It reads simply."),
            "Go is the gentler start. It reads simply."
        );
        assert!(!agreed("I disagree. Rust teaches more."));
        assert!(agreed("**Agreed** – nothing to add."));
        assert!(!agreed("I don't agree: the empty case is wrong."));
        assert!(!agreed("Disagreed."));
    }

    #[test]
    fn the_last_turn_asks_for_a_final_answer() {
        assert!(review_prompt("Sonnet 5.5", true, false).contains("last turn"));
        assert!(review_prompt("Sonnet 5.5", false, true).contains("did not pick"));
        assert!(!review_prompt("Sonnet 5.5", false, false).contains("last turn"));
        // The leaner talk: a check, a reply to its points, a last word.
        assert!(turn_prompt("Astra", 1).contains("don't redo the whole"));
        assert!(turn_prompt("Astra", 2).contains("Answer only those"));
        assert!(turn_prompt("Astra", 3).contains("last turn"));
    }
}
