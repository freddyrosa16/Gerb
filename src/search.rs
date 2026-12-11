//! How a web search looks in the transcript: a pill that says what is being
//! searched, and under it a row of source cards. The design follows the Web
//! Search component from Rare UI (rareui.com), rebuilt here with AppKit.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::sel;
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::tools::Source;
use crate::ui::{add, card, pin_x, pin_y, symbol, text};

const CARDS_PER_ROW: usize = 4;
const CARD_HEIGHT: f64 = 74.0;

/// The views of one search that change after it is first shown.
pub struct SearchCard {
    pub row: Retained<NSView>,
    label: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
    globe: Retained<NSImageView>,
    faces: Retained<NSStackView>,
    chevron: Retained<NSButton>,
    grid: Retained<NSStackView>,
    /// Whether every source shows, after "more sources" was clicked.
    expanded: std::cell::Cell<bool>,
}

impl SearchCard {
    /// A search that has just started: a spinner, the query, and grey
    /// placeholder cards where the results will go. `index` is stored in the
    /// buttons' tags so the window knows which search was clicked.
    pub fn new(mtm: MainThreadMarker, query: &str, target: &AnyObject, index: usize) -> Self {
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        unsafe { spinner.startAnimation(None) };
        let globe = NSImageView::imageViewWithImage(&symbol("globe", 13.0), mtm);
        globe.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        globe.setHidden(true);

        let label = text(
            mtm,
            &format!("Searching “{query}”"),
            &NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightMedium }),
            &NSColor::secondaryLabelColor(),
        );
        label.setSelectable(false);
        label.setMaximumNumberOfLines(1);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);

        let faces = NSStackView::new(mtm);
        faces.setSpacing(-5.0); // the little site circles overlap

        let chevron = unsafe {
            NSButton::buttonWithImage_target_action(
                &symbol("chevron.up", 10.0),
                Some(target),
                Some(sel!(toggleSources:)),
                mtm,
            )
        };
        chevron.setBordered(false);
        chevron.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        chevron.setTag(index as NSInteger);
        chevron.setToolTip(Some(ns_string!("Show or hide the sources")));

        let line = NSStackView::new(mtm);
        line.setSpacing(8.0);
        line.addArrangedSubview(&spinner);
        line.addArrangedSubview(&globe);
        line.addArrangedSubview(&label);
        line.addArrangedSubview(&faces);
        line.addArrangedSubview(&chevron);
        let pill = card(mtm, 15.0);
        let inside = pill.contentView().unwrap();
        add(&inside, &line);
        pin_x(&line, &inside, 10.0);
        pin_y(&line, &inside, 6.0);

        let grid = NSStackView::new(mtm);
        grid.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        grid.setSpacing(8.0);

        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        row.setAlignment(NSLayoutAttribute::Leading);
        row.setSpacing(8.0);
        row.addArrangedSubview(&pill);
        row.addArrangedSubview(&grid);
        grid.widthAnchor()
            .constraintEqualToAnchor(&row.widthAnchor())
            .setActive(true);

        let this = Self {
            row: Retained::into_super(row),
            label,
            spinner,
            globe,
            faces,
            chevron,
            grid,
            expanded: std::cell::Cell::new(false),
        };
        let skeletons = (0..CARDS_PER_ROW).map(|_| skeleton_card(mtm)).collect();
        this.set_cards(mtm, skeletons);
        this
    }

    /// The search finished: fill in the cards. Only the first three sources
    /// are shown, with a "more sources" card, until `expanded`. A card's tag
    /// is `first_link` plus its place, which is where the window keeps its link.
    pub fn show(
        &self,
        mtm: MainThreadMarker,
        sources: &[Source],
        target: &AnyObject,
        index: usize,
        first_link: usize,
        expanded: bool,
    ) {
        self.expanded.set(expanded);
        self.done(&format!("Searched {} sites", sources.len()));
        for old in self.faces.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        // Up to three different sites, as in the design.
        let mut sites: Vec<&str> = Vec::new();
        for source in sources {
            if sites.len() < 3 && !sites.contains(&source.site()) {
                sites.push(source.site());
            }
        }
        for site in sites {
            self.faces.addArrangedSubview(&face(mtm, site, 15.0));
        }

        let shown = if expanded || sources.len() <= CARDS_PER_ROW {
            sources.len()
        } else {
            CARDS_PER_ROW - 1
        };
        let mut cards: Vec<Retained<NSView>> = sources[..shown]
            .iter()
            .enumerate()
            .map(|(i, source)| source_card(mtm, source, i + 1, target, first_link + i))
            .collect();
        if shown < sources.len() {
            cards.push(more_card(mtm, &sources[shown..], target, index));
        }
        self.set_cards(mtm, cards);
    }

    /// Draws the finished cards again, as open as they were: after the
    /// sites' logos arrive.
    pub fn redraw(
        &self,
        mtm: MainThreadMarker,
        sources: &[Source],
        target: &AnyObject,
        index: usize,
        first_link: usize,
    ) {
        self.show(mtm, sources, target, index, first_link, self.expanded.get());
    }

    /// The search did not work: say why in place of the cards.
    pub fn fail(&self, mtm: MainThreadMarker, problem: &str) {
        self.done("Search failed");
        let note = text(
            mtm,
            problem,
            &NSFont::systemFontOfSize(12.0),
            &NSColor::systemRedColor(),
        );
        self.set_cards(mtm, vec![Retained::into_super(Retained::into_super(note))]);
    }

    /// Shows or hides the cards and turns the arrow to match.
    pub fn toggle(&self) {
        let hide = !self.grid.isHidden();
        self.grid.setHidden(hide);
        let arrow = if hide { "chevron.down" } else { "chevron.up" };
        self.chevron.setImage(Some(&symbol(arrow, 10.0)));
    }

    fn done(&self, label: &str) {
        unsafe { self.spinner.stopAnimation(None) };
        self.spinner.setHidden(true);
        self.globe.setHidden(false);
        self.label.setStringValue(&NSString::from_str(label));
    }

    /// Lays the cards out in rows of four, all the same width.
    fn set_cards(&self, mtm: MainThreadMarker, cards: Vec<Retained<NSView>>) {
        for old in self.grid.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        for chunk in cards.chunks(CARDS_PER_ROW) {
            let line = NSStackView::new(mtm);
            line.setDistribution(NSStackViewDistribution::FillEqually);
            line.setSpacing(8.0);
            for card in chunk {
                line.addArrangedSubview(card);
            }
            // Empty slots keep a short last row from stretching its cards.
            for _ in chunk.len()..CARDS_PER_ROW.min(cards.len().max(2)) {
                line.addArrangedSubview(&NSView::new(mtm));
            }
            self.grid.addArrangedSubview(&line);
            line.widthAnchor()
                .constraintEqualToAnchor(&self.grid.widthAnchor())
                .setActive(true);
        }
    }
}

/// A small circle for a site: its logo if Gerb has one (see
/// `icons::site_logo`), otherwise its first letter on a color that is
/// always the same for that site.
fn face(mtm: MainThreadMarker, site: &str, size: f64) -> Retained<NSBox> {
    let colors = [
        NSColor::systemBlueColor(),
        NSColor::systemGreenColor(),
        NSColor::systemOrangeColor(),
        NSColor::systemPurpleColor(),
        NSColor::systemPinkColor(),
        NSColor::systemTealColor(),
        NSColor::systemIndigoColor(),
    ];
    let pick = site.bytes().map(usize::from).sum::<usize>() % colors.len();
    let circle = card(mtm, size / 2.0);
    circle.setBorderWidth(0.0);
    circle.setFillColor(&colors[pick]);
    // A site shows its own logo on a white circle: one Gerb carries, or the
    // one the site gave (see `favicon`).
    let logo = crate::icons::site_logo(site, (size * 0.62).round()).or_else(|| {
        let image = crate::favicon::cached(site)?;
        image.setSize(NSSize::new((size * 0.72).round(), (size * 0.72).round()));
        Some(image)
    });
    if logo.is_some() {
        circle.setFillColor(&NSColor::whiteColor());
        circle.setBorderWidth(0.5);
        circle.setBorderColor(&NSColor::blackColor().colorWithAlphaComponent(0.12));
    }
    circle.setTranslatesAutoresizingMaskIntoConstraints(false);
    circle
        .widthAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);
    circle
        .heightAnchor()
        .constraintEqualToConstant(size)
        .setActive(true);

    if let Some(logo) = logo {
        let view = NSImageView::imageViewWithImage(&logo, mtm);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        let inside = circle.contentView().unwrap();
        inside.addSubview(&view);
        view.centerXAnchor()
            .constraintEqualToAnchor(&inside.centerXAnchor())
            .setActive(true);
        view.centerYAnchor()
            .constraintEqualToAnchor(&inside.centerYAnchor())
            .setActive(true);
        return circle;
    }
    let letter: String = site.chars().take(1).flat_map(char::to_uppercase).collect();
    let label = text(
        mtm,
        &letter,
        &NSFont::systemFontOfSize_weight(size * 0.58, unsafe { NSFontWeightBold }),
        &NSColor::whiteColor(),
    );
    label.setSelectable(false);
    let inside = circle.contentView().unwrap();
    add(&inside, &label);
    label
        .centerXAnchor()
        .constraintEqualToAnchor(&inside.centerXAnchor())
        .setActive(true);
    label
        .centerYAnchor()
        .constraintEqualToAnchor(&inside.centerYAnchor())
        .setActive(true);
    circle
}

/// An empty card of the standard height.
fn blank_card(mtm: MainThreadMarker) -> Retained<NSBox> {
    let card = card(mtm, 10.0);
    card.heightAnchor()
        .constraintEqualToConstant(CARD_HEIGHT)
        .setActive(true);
    card
}

/// An invisible button over a whole card, so clicking anywhere on it works.
fn cover(mtm: MainThreadMarker, card: &NSBox, target: &AnyObject, action: Sel, tag: usize) {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(ns_string!(""), Some(target), Some(action), mtm)
    };
    button.setTransparent(true);
    button.setTag(tag as NSInteger);
    let inside = card.contentView().unwrap();
    add(&inside, &button);
    pin_x(&button, &inside, 0.0);
    pin_y(&button, &inside, 0.0);
}

/// One result: its title, then the site and its number. Clicking opens it.
fn source_card(
    mtm: MainThreadMarker,
    source: &Source,
    number: usize,
    target: &AnyObject,
    link: usize,
) -> Retained<NSView> {
    let card = blank_card(mtm);
    let inside = card.contentView().unwrap();

    let title = text(
        mtm,
        &source.title,
        &NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium }),
        &NSColor::labelColor(),
    );
    title.setSelectable(false);
    title.setMaximumNumberOfLines(2);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    add(&inside, &title);
    pin_x(&title, &inside, 10.0);
    title
        .topAnchor()
        .constraintEqualToAnchor_constant(&inside.topAnchor(), 9.0)
        .setActive(true);

    let small = NSFont::systemFontOfSize(11.0);
    let site = text(mtm, source.site(), &small, &NSColor::secondaryLabelColor());
    site.setSelectable(false);
    site.setMaximumNumberOfLines(1);
    site.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    site.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let count = text(
        mtm,
        &number.to_string(),
        &small,
        &NSColor::tertiaryLabelColor(),
    );
    count.setSelectable(false);
    let foot = NSStackView::new(mtm);
    foot.setSpacing(6.0);
    foot.addArrangedSubview(&face(mtm, source.site(), 15.0));
    foot.addArrangedSubview(&site);
    foot.addArrangedSubview(&count);
    add(&inside, &foot);
    pin_x(&foot, &inside, 10.0);
    foot.bottomAnchor()
        .constraintEqualToAnchor_constant(&inside.bottomAnchor(), -9.0)
        .setActive(true);

    cover(mtm, &card, target, sel!(openSource:), link);
    // Hovering shows a preview of the page, the way the web version does.
    let preview = format!("{}\n{}", source.snippet, source.link);
    card.setToolTip(Some(&NSString::from_str(preview.trim())));
    Retained::into_super(card)
}

/// The last card when there are too many sources: clicking shows the rest.
fn more_card(
    mtm: MainThreadMarker,
    rest: &[Source],
    target: &AnyObject,
    index: usize,
) -> Retained<NSView> {
    let card = blank_card(mtm);
    let inside = card.contentView().unwrap();
    let faces = NSStackView::new(mtm);
    faces.setSpacing(-5.0);
    for source in rest.iter().take(3) {
        faces.addArrangedSubview(&face(mtm, source.site(), 15.0));
    }
    add(&inside, &faces);
    faces
        .leadingAnchor()
        .constraintEqualToAnchor_constant(&inside.leadingAnchor(), 10.0)
        .setActive(true);
    faces
        .topAnchor()
        .constraintEqualToAnchor_constant(&inside.topAnchor(), 11.0)
        .setActive(true);

    let plural = if rest.len() == 1 { "" } else { "s" };
    let label = text(
        mtm,
        &format!("{} more source{plural}", rest.len()),
        &NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightMedium }),
        &NSColor::labelColor(),
    );
    label.setSelectable(false);
    add(&inside, &label);
    pin_x(&label, &inside, 10.0);
    label
        .bottomAnchor()
        .constraintEqualToAnchor_constant(&inside.bottomAnchor(), -9.0)
        .setActive(true);

    cover(mtm, &card, target, sel!(moreSources:), index);
    Retained::into_super(card)
}

/// A placeholder shown while results are on the way: two grey bars.
fn skeleton_card(mtm: MainThreadMarker) -> Retained<NSView> {
    let card = blank_card(mtm);
    let inside = card.contentView().unwrap();
    for (top, share) in [(12.0, 0.75), (28.0, 0.5)] {
        let bar = NSBox::new(mtm);
        bar.setBoxType(NSBoxType::Custom);
        bar.setBorderWidth(0.0);
        bar.setCornerRadius(4.0);
        bar.setFillColor(&NSColor::tertiarySystemFillColor());
        add(&inside, &bar);
        bar.heightAnchor()
            .constraintEqualToConstant(8.0)
            .setActive(true);
        bar.leadingAnchor()
            .constraintEqualToAnchor_constant(&inside.leadingAnchor(), 10.0)
            .setActive(true);
        bar.topAnchor()
            .constraintEqualToAnchor_constant(&inside.topAnchor(), top)
            .setActive(true);
        bar.widthAnchor()
            .constraintEqualToAnchor_multiplier(&inside.widthAnchor(), share)
            .setActive(true);
    }
    Retained::into_super(card)
}

/// A page the model opens, as one quiet pill in the style of the search
/// pill: the site's logo and its address, "Reading" while it loads, then
/// "Read" or why it could not be opened. The page's text stays out of
/// sight; the model has it.
pub struct FetchRow {
    pub row: Retained<NSView>,
    label: Retained<NSTextField>,
    spinner: Retained<NSProgressIndicator>,
    line: Retained<NSStackView>,
    place: String,
    pub url: String,
}

/// "x.ai/pricing" for "https://www.x.ai/pricing?ref=1".
pub fn short_address(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = rest.trim_end_matches('/');
    if rest.chars().count() > 60 {
        format!("{}…", rest.chars().take(59).collect::<String>())
    } else {
        rest.to_string()
    }
}

impl FetchRow {
    pub fn new(mtm: MainThreadMarker, url: &str) -> Self {
        let place = short_address(url);
        let site = place.split('/').next().unwrap_or("").to_string();
        let icon = face(mtm, &site, 15.0);
        Self::build(mtm, place, &icon, url)
    }

    /// A file the person attached, such as a page added from the page
    /// window, being read by the model.
    pub fn file(mtm: MainThreadMarker, path: &str) -> Self {
        let place = path.rsplit('/').next().unwrap_or(path).to_string();
        let icon = NSImageView::imageViewWithImage(&symbol("doc.text", 12.0), mtm);
        icon.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        Self::build(mtm, place, &icon, path)
    }

    fn build(mtm: MainThreadMarker, place: String, icon: &NSView, url: &str) -> Self {
        let spinner = NSProgressIndicator::new(mtm);
        spinner.setStyle(NSProgressIndicatorStyle::Spinning);
        spinner.setControlSize(NSControlSize::Small);
        unsafe { spinner.startAnimation(None) };
        let label = text(
            mtm,
            &format!("Reading {place}"),
            &NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightMedium }),
            &NSColor::secondaryLabelColor(),
        );
        label.setSelectable(false);
        label.setMaximumNumberOfLines(1);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        let line = NSStackView::new(mtm);
        line.setSpacing(8.0);
        line.addArrangedSubview(&spinner);
        line.addArrangedSubview(icon);
        line.addArrangedSubview(&label);
        let pill = card(mtm, 15.0);
        let inside = pill.contentView().unwrap();
        add(&inside, &line);
        pin_x(&line, &inside, 10.0);
        pin_y(&line, &inside, 6.0);
        pill.setToolTip(Some(&NSString::from_str(url)));
        FetchRow {
            row: Retained::into_super(pill),
            label,
            spinner,
            line,
            place,
            url: url.to_string(),
        }
    }

    /// For a page the site would not give Gerb: a button to open it in
    /// Gerb's page window, where the person can read it themselves.
    pub fn offer_open(&self, mtm: MainThreadMarker, target: &AnyObject, action: Sel, tag: usize) {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Open"),
                Some(target),
                Some(action),
                mtm,
            )
        };
        button.setBordered(false);
        button.setFont(Some(&NSFont::systemFontOfSize_weight(12.5, unsafe {
            NSFontWeightMedium
        })));
        button.setContentTintColor(Some(&crate::orb::ember()));
        button.setTag(tag as isize);
        button.setToolTip(Some(ns_string!(
            "Open the page here, then add it to the chat"
        )));
        self.line.addArrangedSubview(&button);
    }

    /// The page came back, or did not (`problem` is the tool's words).
    /// Finishes the pill. A page that was read shows its own title, the
    /// proof that the reader got in and not a refusal page.
    pub fn done(&self, problem: Option<&str>, output: &str) {
        unsafe { self.spinner.stopAnimation(None) };
        self.spinner.setHidden(true);
        let title = output
            .lines()
            .next()
            .map(str::trim)
            .filter(|t| !t.is_empty() && !t.starts_with("http") && !t.starts_with('#'));
        let words = match (problem, title) {
            (None, Some(title)) => {
                let short: String = title.chars().take(70).collect();
                let more = if short.len() < title.len() { "…" } else { "" };
                format!("Read {} · {short}{more}", self.place)
            }
            (None, None) => format!("Read {}", self.place),
            (Some(problem), _) => format!("Couldn't open {} · {}", self.place, why(problem)),
        };
        self.label.setStringValue(&NSString::from_str(&words));
        if problem.is_some() {
            // Why a page couldn't be read is worth reading: secondary
            // grey, not the faint tertiary, which is too low in contrast.
            self.label
                .setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
    }
}

/// A fetch failure in a few words.
pub fn why(problem: &str) -> String {
    let lower = problem.to_ascii_lowercase();
    if lower.contains("429") || lower.contains("too many") {
        "the site asked to slow down".into()
    } else if lower.contains("503") {
        "the site refused it for now".into()
    } else if lower.contains("403") || lower.contains("forbidden") {
        "the site blocks automated reading".into()
    } else if lower.contains("404") || lower.contains("not found") {
        "page not found".into()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "it took too long".into()
    } else if lower.contains("401") || lower.contains("sign") || lower.contains("auth") {
        "it needs a sign-in".into()
    } else {
        "it didn't load".into()
    }
}
