//! Reads the small part of Markdown that replies use: paragraphs, headings,
//! lists, quotes, fenced code, and bold, italic, code and links inside a line.
//!
//! It also knows how to read a reply that is still arriving. With `open` set,
//! a marker that has not been closed yet, such as `**` with no partner, is
//! treated as closed, so the stars never flash on screen before the rest of
//! the words arrive. It turns nothing into HTML; `reply.rs` draws the result.

/// The styles a run of text can have.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

/// A run of text with one style, and a link if it is one.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Vec<Span>),
    /// Level 1 to 3.
    Heading(u8, Vec<Span>),
    /// `start` is the first number of a numbered list, `None` for bullets.
    List {
        start: Option<u32>,
        items: Vec<Vec<Span>>,
    },
    Quote(Vec<Span>),
    Code {
        language: String,
        text: String,
    },
    /// A table: the first row is the header.
    Table(Vec<Vec<Vec<Span>>>),
    /// A picture, `![name](link)` on a line of its own.
    Image {
        name: String,
        link: String,
    },
}

impl Block {
    /// Whether two blocks would be drawn by the same kind of view.
    pub fn same_kind(&self, other: &Block) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// Reads a whole reply, or the part of one that has arrived so far (`open`).
pub fn parse(source: &str, open: bool) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = source.lines().peekable();
    let mut paragraph: Vec<&str> = Vec::new();
    let flush = |paragraph: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(inline(&paragraph.join(" "), open)));
            paragraph.clear();
        }
    };
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(language) = trimmed.strip_prefix("```") {
            flush(&mut paragraph, &mut blocks);
            let mut code = Vec::new();
            for inner in lines.by_ref() {
                if inner.trim_start().starts_with("```") {
                    break;
                }
                code.push(inner);
            }
            blocks.push(Block::Code {
                language: language.trim().to_string(),
                text: code.join("\n"),
            });
        } else if trimmed.starts_with('|') && lines.peek().is_some_and(|next| separator(next)) {
            flush(&mut paragraph, &mut blocks);
            lines.next();
            let mut rows = vec![cells(trimmed, open)];
            while let Some(next) = lines.peek().map(|l| l.trim()) {
                if !next.starts_with('|') {
                    break;
                }
                rows.push(cells(next, open));
                lines.next();
            }
            blocks.push(Block::Table(rows));
        } else if let Some((name, link)) = image(trimmed) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Image { name, link });
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut blocks);
        } else if let Some((level, words)) = heading(trimmed) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading(level, inline(words, open)));
        } else if let Some(words) = trimmed.strip_prefix('>') {
            flush(&mut paragraph, &mut blocks);
            let mut quote = vec![words.trim()];
            while let Some(next) = lines.peek().and_then(|l| l.trim_start().strip_prefix('>')) {
                quote.push(next.trim());
                lines.next();
            }
            blocks.push(Block::Quote(inline(&quote.join(" "), open)));
        } else if let Some((start, words)) = list_item(trimmed) {
            flush(&mut paragraph, &mut blocks);
            let mut items = vec![words.to_string()];
            while let Some(next) = lines.peek() {
                match list_item(next.trim_start()) {
                    Some((kind, words)) if kind.is_some() == start.is_some() => {
                        items.push(words.to_string());
                    }
                    // An indented line carries on the item above it.
                    None if next.starts_with("  ") && !next.trim().is_empty() => {
                        let last = items.last_mut().unwrap();
                        last.push(' ');
                        last.push_str(next.trim());
                    }
                    _ => break,
                }
                lines.next();
            }
            let items = items.iter().map(|item| inline(item, open)).collect();
            blocks.push(Block::List { start, items });
        } else {
            paragraph.push(trimmed);
        }
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

/// `![name](https://…)` filling the whole line.
fn image(line: &str) -> Option<(String, String)> {
    let line = line.trim_end();
    let rest: Vec<char> = line.strip_prefix('!')?.chars().collect();
    if rest.first() != Some(&'[') {
        return None;
    }
    let (name, link, used) = read_link(&rest)?;
    let link: String = link?.into_iter().collect();
    (used == rest.len() && crate::picture::allowed(&link))
        .then(|| (name.into_iter().collect(), link))
}

/// "|---|:--:|" under a table's header.
fn separator(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|')
        && line.contains('-')
        && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// "| a | **b** |" as its cells.
fn cells(line: &str, open: bool) -> Vec<Vec<Span>> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|')
        .map(|cell| inline(cell.trim(), open))
        .collect()
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.chars().take_while(|&c| c == '#').count();
    let words = line[hashes..].strip_prefix(' ')?;
    (1..=6)
        .contains(&hashes)
        .then_some((hashes.min(3) as u8, words.trim()))
}

/// "- item" gives (None, "item"); "3. item" gives (Some(3), "item").
fn list_item(line: &str) -> Option<(Option<u32>, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        if let Some(words) = line.strip_prefix(bullet) {
            return Some((None, words));
        }
    }
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let rest = &line[digits..];
    let words = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((Some(line[..digits].parse().ok()?), words))
}

/// Only these links are made clickable. Anything else, such as
/// `javascript:`, stays plain text.
pub fn safe_link(link: &str) -> bool {
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| link.to_ascii_lowercase().starts_with(scheme))
        || (link.starts_with('/') && !link.starts_with("//"))
        || link.starts_with('#')
}

/// Reads bold, italic, code and links inside one block of text.
pub fn inline(text: &str, open: bool) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans = Vec::new();
    let mut style = Style::default();
    let mut words = String::new();
    let push = |spans: &mut Vec<Span>, words: &mut String, style: Style, link: Option<String>| {
        if !words.is_empty() {
            spans.push(Span {
                text: std::mem::take(words),
                style,
                link,
            });
        }
    };
    // Whether `marker` appears again later, so the one here has a partner.
    let closes =
        |from: usize, marker: &[char]| (from..chars.len()).any(|i| chars[i..].starts_with(marker));
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest = &chars[i..];
        if c == '`' {
            if style.code || open || closes(i + 1, &['`']) {
                push(&mut spans, &mut words, style, None);
                style.code = !style.code;
                i += 1;
                continue;
            }
        } else if style.code {
            // Inside `code`, every other marker is just a character.
        } else if rest.starts_with(&['*', '*']) {
            if style.bold || open || closes(i + 2, &['*', '*']) {
                push(&mut spans, &mut words, style, None);
                style.bold = !style.bold;
                i += 2;
                continue;
            }
        } else if c == '*' || (c == '_' && !inside_word(&chars, i)) {
            if style.italic || open || closes(i + 1, &[c]) {
                push(&mut spans, &mut words, style, None);
                style.italic = !style.italic;
                i += 1;
                continue;
            }
        } else if c == '!' && rest.get(1) == Some(&'[') && read_link(&rest[1..]).is_some() {
            i += 1; // a picture inside a sentence shows as a link to it
            continue;
        } else if c == '[' {
            if let Some((label, link, used)) = read_link(rest) {
                push(&mut spans, &mut words, style, None);
                // Bold or code marks inside a link's words are dropped.
                let mut label: String = label
                    .into_iter()
                    .collect::<String>()
                    .replace("**", "")
                    .replace('`', "");
                let link = link.map(|l| l.into_iter().collect::<String>());
                let link = link.filter(|l| safe_link(l));
                push(&mut spans, &mut label, style, link);
                i += used;
                continue;
            }
            if open && !rest.contains(&']') {
                i += 1; // the rest of a link may still be on its way
                continue;
            }
        }
        words.push(c);
        i += 1;
    }
    push(&mut spans, &mut words, style, None);
    spans
}

/// An underscore inside a word, as in snake_case, is not italic.
fn inside_word(chars: &[char], i: usize) -> bool {
    let before = i > 0 && chars[i - 1].is_alphanumeric();
    let after = chars.get(i + 1).is_some_and(|c| c.is_alphanumeric());
    before && after
}

type Link = (Vec<char>, Option<Vec<char>>, usize);

/// `[label](link)` gives the label, the link and how many characters it used.
/// A link still arriving, as in `[label](htt`, gives the label and no link.
fn read_link(rest: &[char]) -> Option<Link> {
    let close = rest.iter().position(|&c| c == ']')?;
    let label = rest[1..close].to_vec();
    if rest.get(close + 1) != Some(&'(') {
        return None;
    }
    let after = &rest[close + 2..];
    match after.iter().position(|&c| c == ')') {
        Some(end) => Some((label, Some(after[..end].to_vec()), close + 3 + end)),
        None => Some((label, None, rest.len())),
    }
}

/// Where each step of the reveal ends, as byte offsets into `source`. A step
/// is one word with the spaces before it; inside a code block it is a whole
/// line. A marker that starts a line, such as `##` or `-`, joins the word
/// after it so it is never shown alone.
pub fn word_ends(source: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut in_code = false;
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let spaces = rest.len() - rest.trim_start().len();
        if spaces == rest.len() {
            ends.push(source.len()); // only spaces are left
            break;
        }
        let gap = &rest[..spaces];
        let end = if at == 0 || gap.contains('\n') {
            // This step starts a new line.
            let line_at = at + gap.rfind('\n').map_or(0, |n| n + 1);
            let line_end = source[line_at..]
                .find('\n')
                .map_or(source.len(), |n| line_at + n);
            let fence = source[line_at..line_end].trim_start().starts_with("```");
            if fence {
                in_code = !in_code;
            }
            if fence || in_code {
                line_end
            } else {
                let end = next_word(source, at);
                if is_marker(source[at..end].trim()) && end < source.len() {
                    next_word(source, end)
                } else {
                    end
                }
            }
        } else {
            next_word(source, at)
        };
        ends.push(end);
        at = end;
    }
    ends
}

fn next_word(source: &str, from: usize) -> usize {
    let rest = &source[from..];
    let spaces = rest.len() - rest.trim_start().len();
    let word = rest[spaces..]
        .find(char::is_whitespace)
        .unwrap_or(rest.len() - spaces);
    from + spaces + word
}

fn is_marker(word: &str) -> bool {
    matches!(word, "-" | "*" | "+" | ">")
        || (!word.is_empty() && word.chars().all(|c| c == '#'))
        || (word.len() > 1
            && (word.ends_with('.') || word.ends_with(')'))
            && word[..word.len() - 1].chars().all(|c| c.is_ascii_digit()))
}

/// How the reveal is paced: how many words to show next, and how long to
/// wait after them. About eight words a second, in uneven steps of one to
/// three words, with a rest after a sentence or a comma. When many words are
/// waiting, it hurries.
pub fn pace(seed: &mut u64, last_word: &str, waiting: usize) -> (usize, f64) {
    // A small, repeatable random number generator.
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let words = 1 + (*seed >> 33) as usize % 3;
    let mut wait = words as f64 / 8.0;
    let end = last_word.trim_end();
    if end.ends_with(['.', '!', '?', ':']) {
        wait += 0.24;
    } else if end.ends_with([',', ';']) {
        wait += 0.09;
    }
    if waiting > 40 {
        wait *= 40.0 / waiting as f64;
    }
    (words, wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span {
            text: text.into(),
            style: Style::default(),
            link: None,
        }
    }

    #[test]
    fn blocks_are_read() {
        let source = "# Title\n\nSome *words*.\n\n3. three\n4. four\n\n- a\n- b\n\n> wise\n\n```rust\nfn main() {}\n```";
        let blocks = parse(source, false);
        assert_eq!(blocks.len(), 6);
        assert_eq!(blocks[0], Block::Heading(1, vec![plain("Title")]));
        assert!(matches!(&blocks[2], Block::List { start: Some(3), items } if items.len() == 2));
        assert!(matches!(&blocks[3], Block::List { start: None, .. }));
        assert_eq!(blocks[4], Block::Quote(vec![plain("wise")]));
        assert_eq!(
            blocks[5],
            Block::Code {
                language: "rust".into(),
                text: "fn main() {}".into()
            }
        );
    }

    #[test]
    fn a_picture_on_its_own_line() {
        let blocks = parse(
            "Here:\n\n![ATK Mojo Pro](https://m.media-amazon.com/a.jpg)\n\nDone.",
            false,
        );
        assert_eq!(
            blocks[1],
            Block::Image {
                name: "ATK Mojo Pro".into(),
                link: "https://m.media-amazon.com/a.jpg".into()
            }
        );
        // Not a web address, or inside a sentence: no picture.
        assert!(matches!(
            parse("![x](file:///etc/hosts)", false)[0],
            Block::Paragraph(_)
        ));
        let Block::Paragraph(spans) = &parse("See ![it](https://a.b/c.png) now", false)[0] else {
            panic!()
        };
        assert_eq!(spans[1].link.as_deref(), Some("https://a.b/c.png"));
    }

    #[test]
    fn a_table_becomes_rows_of_cells() {
        let source =
            "Plans:\n\n| Plan | Monthly |\n|---|---:|\n| Free | $0 |\n| **Plus** | $8 |\nAfter.";
        let blocks = parse(source, false);
        let Block::Table(rows) = &blocks[1] else {
            panic!("{blocks:?}");
        };
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2][0][0].text, "Plus");
        assert!(rows[2][0][0].style.bold);
        assert!(matches!(blocks[2], Block::Paragraph(_)));
        // A lone pipe line with no separator under it stays text.
        assert!(matches!(
            parse("| not a table |", false)[0],
            Block::Paragraph(_)
        ));
    }

    #[test]
    fn inline_styles_and_links() {
        let spans = inline("a **b** `c*d` [e](https://x.org) snake_case", false);
        let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["a ", "b", " ", "c*d", " ", "e", " snake_case"]);
        assert!(spans[1].style.bold && spans[3].style.code);
        assert_eq!(spans[5].link.as_deref(), Some("https://x.org"));
    }

    #[test]
    fn unsafe_links_are_not_clickable() {
        let spans = inline("[bad](javascript:alert(1))", false);
        assert_eq!(spans[0].link, None);
        assert!(safe_link("/docs") && safe_link("#top") && safe_link("mailto:a@b.c"));
        assert!(!safe_link("//evil.com") && !safe_link("file:///etc"));
    }

    #[test]
    fn unclosed_markers_never_show_while_arriving() {
        let arriving = inline("so **very", true);
        assert_eq!(arriving[1].text, "very");
        assert!(arriving[1].style.bold);
        // Once the reply is complete, a lone marker is just a character.
        assert_eq!(inline("2 * 3", false), vec![plain("2 * 3")]);
        let link = inline("see [the docs](htt", true);
        assert_eq!(link[1].text, "the docs");
        // A code block still arriving is shown as code already.
        assert!(matches!(&parse("```sh\nls", true)[0], Block::Code { text, .. } if text == "ls"));
    }

    #[test]
    fn words_are_revealed_whole_and_markers_join_their_word() {
        let source = "## Big title\nhi there\n```\nline one\nline two\n```";
        let ends = word_ends(source);
        let steps: Vec<&str> = ends
            .iter()
            .scan(0, |at, &end| {
                let step = &source[*at..end];
                *at = end;
                Some(step)
            })
            .collect();
        assert_eq!(steps[0], "## Big");
        assert!(steps.contains(&"\nline one"));
        assert_eq!(*ends.last().unwrap(), source.len());
    }

    #[test]
    fn the_reveal_rests_after_sentences_and_hurries_when_behind() {
        let mut seed = 7;
        let (words, wait) = pace(&mut seed, "end.", 5);
        assert!((1..=3).contains(&words));
        assert!(wait > 0.24);
        let (_, hurried) = pace(&mut seed, "word", 400);
        assert!(hurried < 0.05);
    }
}
