//! The window. Everything here is a real AppKit control driven from Rust
//! through the objc2 bindings: no web view and no custom-drawn widgets.
//!
//! Layout: a sidebar of chats on the left; on the right a scrolling column of
//! message rows with a rounded composer under it. Auto Layout constraints
//! keep it all in place when the window is resized.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::agent::{Block, Effort, Event, Role};
use crate::orb::ember;
use crate::picker::Picker;
use crate::prompt::{Hint, Press, SendButton, PLACEHOLDERS};
use crate::reply::{Reply, Wiring};
use crate::search::SearchCard;
use crate::session::{self, Command, Session, UiEvent};
use crate::sidebar::{
    arrange, dot, hue_color, project_hue, project_name, Arrange, HoverCell, SideRow,
};
use crate::status::{self, Kind, StatusIcon, StatusLine};
use crate::status::{now, reduce_motion};
use crate::tools::{self, Source, SEARCH_PREFIX, WEB_SEARCH_ON};

const SIDEBAR_WIDTH: f64 = 230.0;
const COLUMN_WIDTH: f64 = 720.0; // widest the message column gets
const TITLE_BAR: f64 = 52.0;
const MAX_OUTPUT_LINES: usize = 14;
const NEW_CHAT: &str = "New chat";
const INPUT_LINE: f64 = 18.0; // height of one line in the message box
const INPUT_MAX_HEIGHT: f64 = 192.0; // the message box grows to about ten lines

/// One conversation as the window sees it. The agent thread keeps the
/// matching message history under the same `id`.
struct Chat {
    id: u64,
    title: String,
    /// False until the first message; an unstarted chat shows the greeting.
    started: bool,
    /// The folder this chat works in, if one was picked. Chats in one
    /// folder make a project; a chat with none is a plain conversation.
    folder: Option<PathBuf>,
    rows: Vec<Retained<NSView>>,
    /// Tool cards still waiting for their output, oldest first, with the
    /// words on each and whether it was asked about. The agent can run
    /// several tools at once; their outputs come back in order.
    last_tool: Vec<(String, Retained<NSStackView>, bool)>,
    /// Everything started and not yet answered, oldest first: answers come
    /// back in this order.
    waiting: Vec<Waiting>,
    /// The research going on now (thinking, searches, pages read), kept
    /// together in one group that folds into a single line when it ends.
    activity: Option<Activity>,
    /// How full the model's context window is, after the last turn.
    context: Option<crate::agent::ContextUse>,
    /// The model the chat last ran on (its picker key), and its tag.
    model: Option<String>,
    tag: Option<(String, String)>,
    /// The agent's plan for the turn that is running, once it makes one.
    plan: Option<Retained<crate::plan::PlanCard>>,
    /// One checkpoint per turn, and where each turn's rows start.
    history: crate::checkpoints::History,
    turn_rows: Vec<usize>,
}

/// One web search in the transcript, kept so its buttons keep working.
/// One stretch of research between a question and the words of the reply.
struct Activity {
    header: Retained<NSButton>,
    body: Retained<NSStackView>,
    began: Instant,
    thought: u64,
    searches: usize,
    pages: usize,
    /// Pages the sites would not give Gerb.
    blocked: usize,
    /// Attached files read.
    files: usize,
}

/// What a started tool's answer goes to.
enum Waiting {
    /// A tool card, the oldest in `Chat::last_tool`.
    Tool,
    /// A search card, as a place in `Ivars::searches`.
    Search(usize),
    /// A page being read.
    Page(crate::search::FetchRow),
}

struct Search {
    card: SearchCard,
    sources: Vec<Source>,
    /// Where this search's links start in `Ivars::links`.
    first_link: usize,
}

/// One chat's turn, while another chat's is loaded in the window's fields.
#[derive(Default)]
struct TurnState {
    running: Option<u64>,
    started_at: Option<Instant>,
    animating: Option<usize>,
    live: Option<usize>,
    thinking: String,
    thinking_since: Option<Instant>,
    turn_reply: Option<usize>,
    stopped_turn: bool,
    spent: Option<crate::agent::Spent>,
    pending: Option<Pending>,
    last_prompt: (String, Effort),
    status: Option<(Kind, String, String)>,
    send_effort: Option<Effort>,
    discussing: bool,
}

/// A message waiting for the turn before it to end, and its row in the chat.
struct Queued {
    id: isize,
    chat: u64,
    text: String,
    effort: Effort,
    row: Retained<NSView>,
}

/// A tool call waiting on the person's answer in its card.
struct Pending {
    reply: std::sync::mpsc::Sender<bool>,
    tool: String,
    chat: u64,
    /// The reason, details and buttons, replaced by the answer once given.
    panel: Retained<NSStackView>,
    card: Option<Retained<NSBox>>,
    /// The change in words, for a check by another model.
    change: String,
}

type Check = (
    std::sync::mpsc::Receiver<(Result<String, String>, crate::agent::Spent, u64)>,
    Retained<NSTextField>,
);

/// A chat's delete button in the sidebar, and the row that shows it.
type RowTrash = (u64, Retained<NSButton>, Retained<HoverCell>);

struct Ivars {
    session: Session,
    /// The tool call waiting for Approve or Deny, if any.
    pending: RefCell<Option<Pending>>,
    /// The folder's changes as the git view last read them, and the view's
    /// popover and the place its diff goes.
    git: RefCell<Option<crate::git::Changes>>,
    git_diff: RefCell<Option<Retained<NSStackView>>>,
    /// The git view's commit message field, its status line, and the
    /// popover, while it is open; and a message being written or a push
    /// running, off the main thread.
    git_controls: RefCell<Option<GitControls>>,
    git_job: RefCell<Option<std::sync::mpsc::Receiver<GitJob>>>,
    /// Where Up and Down are in the sent messages (None: the person's own
    /// words), and those words, kept while they look back.
    history_at: Cell<Option<usize>>,
    draft: RefCell<String>,
    /// Pictures in replies still on their way.
    pictures: RefCell<Vec<crate::reply::Picture>>,
    /// Addresses of pages that would not open, by the tag on their Open button.
    blocked_pages: RefCell<Vec<String>>,
    /// The page window, while one is open.
    page: RefCell<Option<crate::page::Page>>,
    /// The body of every activity group, by the tag on its header.
    activity_bodies: RefCell<Vec<Retained<NSStackView>>>,
    /// Searches waiting for their sites' logos, by search.
    favicons: RefCell<Vec<(usize, std::sync::mpsc::Receiver<()>)>>,
    /// The command menu (⌘K), made the first time it opens.
    palette: RefCell<Option<crate::palette::Palette>>,
    /// The Settings window, made the first time it opens.
    settings: OnceCell<crate::settings::Settings>,
    memory_window: OnceCell<crate::memory_view::MemoryWindow>,
    providers_window: OnceCell<crate::providers_view::ProvidersWindow>,
    /// A provider check running off the main thread, and what the last one
    /// found; `refresh` says to work out the picker's models again.
    providers_check: RefCell<Option<crate::providers_view::Checking>>,
    providers_found: RefCell<[crate::providers_view::Status; 3]>,
    /// Files added to the next message, as picked or dropped.
    attached: RefCell<Vec<PathBuf>>,
    /// Tools the person chose "Always allow" for, chat by chat.
    always: RefCell<Vec<(u64, String)>>,
    /// The open chat's folder, if it has one.
    workspace: RefCell<Option<PathBuf>>,
    /// A check of the waiting change by another model: its answer comes on
    /// the receiver and goes in the label.
    check: RefCell<Option<Check>>,
    /// What the running turn has used so far, for the line at its end.
    spent: Cell<Option<crate::agent::Spent>>,
    chats: RefCell<Vec<Chat>>, // newest first, the order the sidebar shows
    current: Cell<u64>,
    /// Set while the sidebar is redrawn: the table keeps its selected row
    /// number as rows shift, which isn't the person choosing a chat.
    reloading: Cell<bool>,
    next_id: Cell<u64>,
    /// Chats saved last time, until the window is up to draw them.
    restore: RefCell<Vec<crate::store::Saved>>,
    /// The open chat, if a turn is running in it. Chats run side by side:
    /// this and the other per-turn fields below hold the state of one chat's
    /// turn at a time (`loaded`, the open chat except while another chat's
    /// event is handled), and `turns` keeps the others'. See `focus`.
    running: Cell<Option<u64>>,
    loaded: Cell<u64>,
    turns: RefCell<HashMap<u64, TurnState>>,
    /// Every chat with a turn running.
    busy: RefCell<std::collections::HashSet<u64>>,
    /// The chat that comparisons, discussions, second opinions and compacts
    /// report on: they run one at a time and their events carry no chat.
    inline: Cell<Option<u64>>,
    /// What the status line says for the loaded turn, and the send button's
    /// effort while it runs.
    status_now: RefCell<(Kind, String, String)>,
    send_effort: Cell<Option<Effort>>,
    /// When the running turn started, for the seconds shown in the status line.
    started_at: Cell<Option<Instant>>,
    /// Check marks and crosses that are still drawing themselves.
    fresh_icons: RefCell<Vec<Retained<StatusIcon>>>,
    /// Every reply shown so far; their buttons' tags are places in here.
    replies: RefCell<Vec<Reply>>,
    /// The reply still moving on screen, if any. See `stream_more`.
    animating: Cell<Option<usize>>,
    /// The reply the model is writing right now, if any.
    live: Cell<Option<usize>>,
    /// The model's reasoning so far this step, for the status line, and
    /// when it began.
    thinking: RefCell<String>,
    thinking_since: Cell<Option<Instant>>,
    /// The words of each "Thought for Ns" row, hidden until clicked.
    thoughts: RefCell<Vec<Retained<NSTextField>>>,
    /// The newest reply of the running turn, which gets the action row.
    turn_reply: Cell<Option<usize>>,
    /// Set when Stop is pressed while a reply is still being revealed.
    stopped_turn: Cell<bool>,
    /// Messages typed while a turn runs, sent in order once it ends.
    queued: RefCell<Vec<Queued>>,
    next_queued: Cell<isize>,
    /// The reply whose Retry button is spinning, if any.
    spinning: Cell<Option<usize>>,
    /// The message the running turn answers, and its effort, for Retry.
    last_prompt: RefCell<(String, Effort)>,
    /// Labels of code blocks, for their Copy buttons.
    code_labels: RefCell<Vec<Retained<NSTextField>>>,
    /// Full tool outputs for the Copy buttons; a button's tag is its index.
    copies: RefCell<Vec<String>>,
    searches: RefCell<Vec<Search>>,
    /// Plan cards that are still moving, redrawn each tick.
    plans: RefCell<Vec<Retained<crate::plan::PlanCard>>>,
    /// The model to compare with (its place in the picker's list), or None
    /// while Compare is off.
    compare_with: Cell<Option<usize>>,
    /// A discussion is running, so turn changes say who speaks.
    discussing: Cell<bool>,
    /// Links of the source cards; a card's tag is its index.
    links: RefCell<Vec<String>>,
    /// Counts toasts, so an old toast's timer cannot hide a newer one.
    /// What the sidebar shows, row by row: project headings and chats.
    side: RefCell<Vec<SideRow>>,
    /// Each chat's delete button in the sidebar; only the open chat's shows.
    row_trash: RefCell<Vec<RowTrash>>,
    /// What is typed in the sidebar's search field.
    filter: RefCell<String>,
    /// The role words of the debate turn running now.
    speaker_role: RefCell<Option<Retained<NSTextField>>>,
    /// How much of each plan is used, as the agents last reported it.
    limits: RefCell<HashMap<&'static str, crate::limits::PlanLimit>>,
    /// Chats pinned to the top of the sidebar, in the order pinned, and the
    /// groups opened with "Show more".
    pinned: RefCell<Vec<u64>>,
    opened: RefCell<Vec<Option<PathBuf>>>,
    /// The model the send button was last set up for.
    plan_model: RefCell<String>,
    views: OnceCell<Views>,
}

/// The controls the delegate needs to reach after the window is built.
struct Views {
    window: Retained<NSWindow>,
    table: Retained<NSTableView>,
    title: Retained<NSTextField>,
    document: Retained<FlippedView>,
    rows: Retained<NSStackView>,
    input: Retained<NSTextField>,
    /// Grows with the text so the message box can show several lines.
    input_height: Retained<NSLayoutConstraint>,
    globe: Retained<NSButton>,
    compare: Retained<NSButton>,
    send: Retained<SendButton>,
    /// "Hold to think harder" beside the send button.
    hint: Retained<Hint>,
    picker: Rc<Picker>,
    /// The context ring in the message box, and the card it opens.
    meter: Rc<crate::context::Meter>,
    /// The checkpoints button at the top right, and its card.
    checkpoints: Rc<crate::rewind::Checkpoints>,
    /// The line under the newest message saying what the agent is doing.
    status: StatusLine,
    toaster: Retained<crate::toaster::Toaster>,
    folder: Retained<NSButton>,
    search: Retained<NSSearchField>,
    /// One chip per attached file, in the row under the message.
    chips: Retained<NSStackView>,
    /// The branch and how many files changed, at the top right; it opens
    /// the git view.
    git: Retained<NSButton>,
    /// The picked model's plan, how much of it is used: "Week: 26% used".
    plan_use: Retained<NSTextField>,
    /// An empty chat has the message box in the middle, with the greeting
    /// above it, as the big harnesses do; a chat with messages has it at
    /// the bottom.
    /// The strip along the top of the box for a chat with a folder: the
    /// folder, its branch and the lines changed, and the line under it.
    strip: Retained<NSView>,
    strip_line: Retained<NSView>,
    strip_branch: Retained<NSButton>,
    strip_lines: Retained<NSTextField>,
    input_top_plain: Retained<NSLayoutConstraint>,
    input_top_strip: Retained<NSLayoutConstraint>,
    composer_low: Retained<NSLayoutConstraint>,
    composer_mid: Retained<NSLayoutConstraint>,
    hero: Retained<NSTextField>,
}

define_class!(
    /// A plain view whose y axis points down, so the transcript starts at the
    /// top of the scroll view the way text does.
    // SAFETY: NSView allows subclassing and `FlippedView` has no `Drop`.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Delegate` has no `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            self.build_window();
            crate::notify::start();
            self.restore_chats();
            self.new_chat_now();
            self.watch_return_key();
            // Poll the agent thread's events about 30 times a second.
            unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.03,
                    self,
                    sel!(tick:),
                    None,
                    true,
                );
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quit_after_last_window(&self, _app: &NSApplication) -> bool {
            true
        }

        /// The agents kept running for chats close with Gerb.
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            crate::cli::close_all();
        }
    }

    // The sidebar asks these two protocols what to show and reports clicks.
    unsafe impl NSTableViewDataSource for Delegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            self.ivars().side.borrow().len() as NSInteger
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {
        /// Typing in the message box: make it as tall as its text.
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, notification: &NSNotification) {
            let search = &self.views().search;
            let from_search = notification
                .object()
                .is_some_and(|object| std::ptr::eq(&*object, search.as_ref() as &AnyObject));
            let palette_field = self
                .ivars()
                .palette
                .borrow()
                .as_ref()
                .map(|p| p.field.clone());
            let from_palette = palette_field.as_ref().is_some_and(|field| {
                notification
                    .object()
                    .is_some_and(|object| std::ptr::eq(&*object, field.as_ref() as &AnyObject))
            });
            if from_palette {
                let typed = palette_field.map(|f| f.stringValue().to_string()).unwrap_or_default();
                if let Some(palette) = self.ivars().palette.borrow_mut().as_mut() {
                    palette.filter(&typed, self);
                }
            } else if from_search {
                *self.ivars().filter.borrow_mut() = search.stringValue().to_string();
                self.reload_sidebar();
            } else {
                // Typing over a message brought back makes it the person's own.
                self.ivars().history_at.set(None);
                self.fit_input();
            }
        }

        /// Return sends. Shift+Return or Option+Return starts a new line.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, control: &NSControl, editor: &NSTextView, command: Sel) -> bool {
            // In the command menu: arrows move, Return runs, Escape closes.
            // Up and Down in an empty message box bring back what was sent.
            if let Some(handled) = self.palette_command(control, command) {
                handled
            } else if self.history_command(command) {
                true
            } else {
            // The keys held down for the key press being handled.
            let keys = NSApplication::sharedApplication(self.mtm())
                .currentEvent()
                .map(|event| event.modifierFlags())
                .unwrap_or(NSEventModifierFlags(0));
            let extra = keys.contains(NSEventModifierFlags::Shift)
                || keys.contains(NSEventModifierFlags::Option);
            let new_line = command == sel!(insertNewline:) && extra;
            if new_line {
                unsafe { editor.insertNewlineIgnoringFieldEditor(None) };
            }
            new_line
            }
        }
    }

    unsafe impl NSTextFieldDelegate for Delegate {}

    unsafe impl NSSearchFieldDelegate for Delegate {}

    unsafe impl NSTableViewDelegate for Delegate {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            _table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            match self.side_row(row) {
                Some(SideRow::Project(folder)) => self.project_cell(&folder, row as usize),
                Some(SideRow::Chat(id)) => self.chat_cell(id),
                Some(SideRow::Heading(name)) => self.heading_cell(name),
                Some(SideRow::More(_, hidden)) => self.more_cell(hidden, row),
                None => None,
            }
        }

        /// Only chats can be selected, not the headings.
        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select_row(&self, _table: &NSTableView, row: NSInteger) -> bool {
            matches!(self.side_row(row), Some(SideRow::Chat(_)))
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, _notification: &NSNotification) {
            if self.ivars().reloading.get() {
                return;
            }
            let row = self.views().table.selectedRow();
            if let Some(SideRow::Chat(id)) = self.side_row(row) {
                if id != self.ivars().current.get() {
                    self.show_chat(id);
                    // A message queued here while another chat ran.
                    self.send_queued();
                }
            }
        }
    }

    // The sidebar's right-click menu is filled in for the row clicked.
    // The window passes files dropped on it to its delegate; the command
    // menu closes when it loses the keyboard.
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, notification: &NSNotification) {
            // While the menu is opening it is borrowed, and the main
            // window giving up the keyboard lands here; nothing to do then.
            let Ok(palette) = self.ivars().palette.try_borrow() else {
                return;
            };
            if let Some(palette) = palette.as_ref() {
                let is_palette = notification
                    .object()
                    .is_some_and(|object| std::ptr::eq(&*object, palette.panel.as_ref() as &AnyObject));
                // Only when Gerb is in use: a menu opened while Gerb is in
                // the background never got the keyboard to lose.
                let active = NSApplication::sharedApplication(self.mtm()).isActive();
                if is_palette && active {
                    palette.close();
                }
            }
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            menu.removeAllItems();
            let row = self.views().table.clickedRow();
            if let Some(SideRow::Chat(id)) = self.side_row(row) {
                let words = if self.ivars().pinned.borrow().contains(&id) {
                    "Unpin"
                } else {
                    "Pin"
                };
                let pin = menu_item(self.mtm(), words, Some(sel!(pinFromMenu:)), "");
                pin.setTag(row);
                unsafe { pin.setTarget(Some(self)) };
                menu.addItem(&pin);
                menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
            }
            let item = match self.side_row(row) {
                Some(SideRow::Chat(_)) => "Delete Chat",
                Some(SideRow::Project(_)) => "Delete Project",
                Some(SideRow::Heading(_) | SideRow::More(..)) | None => return,
            };
            let item = menu_item(self.mtm(), item, Some(sel!(deleteFromMenu:)), "");
            item.setTag(row);
            unsafe { item.setTarget(Some(self)) };
            menu.addItem(&item);
        }
    }

    impl Delegate {
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            // While a reply is still being revealed, later events wait, so
            // the transcript stays in order.
            while !self.revealing() {
                let Ok(event) = self.ivars().session.events.try_recv() else {
                    break;
                };
                // Each event is handled with its chat's turn loaded, and
                // the open chat's comes back after.
                let (chat, event) = match event {
                    UiEvent::For(chat, event) => (chat, *event),
                    other => (
                        self.ivars().inline.get().unwrap_or(self.ivars().current.get()),
                        other,
                    ),
                };
                self.focus(chat);
                self.handle(event);
                self.focus(self.ivars().current.get());
            }
            self.refresh_status();
            self.stream_more();
            self.spin_retry();
            self.views().picker.tick();
            if let Some(request) = self.views().meter.tick() {
                self.meter_asked(request);
            }
            if let Some(to) = self.views().checkpoints.tick() {
                let chat = self.ivars().current.get();
                let _ = self
                    .ivars()
                    .session
                    .commands
                    .send(Command::Rewind { chat, to });
            }
            self.sync_effort();
            self.tick_prompt();
            self.tick_check();
            self.tick_providers();
            self.tick_git();
            self.tick_favicons();
            self.ivars().pictures.borrow_mut().retain(|picture| !picture.arrived());
            if let Some(chat) = self.views().toaster.tick() {
                self.open_chat(chat);
            }
            if let Some(chat) = crate::notify::clicked() {
                NSApplication::sharedApplication(self.mtm()).activate();
                self.views().window.makeKeyAndOrderFront(None);
                self.open_chat(chat);
            }
            self.ivars().plans.borrow_mut().retain(|plan| {
                plan.tick();
                plan.animating()
            });
        }

        /// Files dragged over the window can be dropped to attach them.
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if dropped_files(sender).is_empty() {
                NSDragOperation::None
            } else {
                NSDragOperation::Copy
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            let files = dropped_files(sender);
            let any = !files.is_empty();
            self.attach(files);
            Bool::new(any)
        }

        /// The git view: what differs from the last commit, file by file.
        #[unsafe(method(gitView:))]
        fn git_view(&self, sender: &NSButton) {
            let mtm = self.mtm();
            self.refresh_git();
            let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
            let Some(changes) = crate::git::changes(&folder) else {
                return;
            };
            // The head, then the files on the left and the picked file's
            // changes on the right.
            let stack = NSStackView::new(mtm);
            stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            stack.setAlignment(NSLayoutAttribute::Leading);
            stack.setSpacing(10.0);
            stack.setEdgeInsets(NSEdgeInsets {
                top: 12.0,
                left: 12.0,
                bottom: 12.0,
                right: 12.0,
            });
            let head = match changes.files.len() {
                0 => format!("On {} · nothing changed since the last commit", changes.branch),
                1 => format!("On {} · 1 file changed since the last commit", changes.branch),
                n => format!("On {} · {n} files changed since the last commit", changes.branch),
            };
            let head = text(
                mtm,
                &head,
                &NSFont::systemFontOfSize_weight(12.0, unsafe { NSFontWeightSemibold }),
                &NSColor::labelColor(),
            );
            stack.addArrangedSubview(&head);
            let list = NSStackView::new(mtm);
            list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            list.setAlignment(NSLayoutAttribute::Leading);
            list.setSpacing(2.0);
            for (n, file) in changes.files.iter().enumerate() {
                let counts = match file.lines {
                    Some((0, 0)) | None => String::new(),
                    Some((a, 0)) => format!("  +{a}"),
                    Some((0, r)) => format!("  −{r}"),
                    Some((a, r)) => format!("  +{a} −{r}"),
                };
                let mark = match file.status {
                    "New" | "Added" => "A",
                    "Deleted" => "D",
                    "Renamed" => "R",
                    _ => "M",
                };
                let words = format!("{mark}  {}{counts}", file.path);
                let row = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(&words),
                        Some(self),
                        Some(sel!(gitFile:)),
                        mtm,
                    )
                };
                row.setBordered(false);
                row.setTag(n as isize);
                row.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.0, unsafe {
                    NSFontWeightRegular
                })));
                row.setContentTintColor(Some(&NSColor::labelColor()));
                row.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
                row.setToolTip(Some(&NSString::from_str(&format!("{} · {}", file.status, file.path))));
                row.widthAnchor().constraintLessThanOrEqualToConstant(250.0).setActive(true);
                list.addArrangedSubview(&row);
            }
            let document: Retained<FlippedView> =
                unsafe { msg_send![super(FlippedView::alloc(mtm).set_ivars(())), init] };
            document.setTranslatesAutoresizingMaskIntoConstraints(false);
            add(&document, &list);
            pin_x(&list, &document, 0.0);
            pin_y(&list, &document, 0.0);
            let files = NSScrollView::new(mtm);
            files.setDrawsBackground(false);
            files.setHasVerticalScroller(true);
            files.setDocumentView(Some(&document));
            let clip = files.contentView();
            document.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
            document.trailingAnchor().constraintEqualToAnchor(&clip.trailingAnchor()).setActive(true);
            document.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
            files.widthAnchor().constraintEqualToConstant(260.0).setActive(true);
            files.heightAnchor().constraintEqualToConstant(380.0).setActive(true);
            let diff = NSStackView::new(mtm);
            diff.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            diff.setAlignment(NSLayoutAttribute::Leading);
            diff.widthAnchor().constraintEqualToConstant(520.0).setActive(true);
            let body = NSStackView::new(mtm);
            body.setAlignment(NSLayoutAttribute::Top);
            body.setSpacing(12.0);
            body.addArrangedSubview(&files);
            body.addArrangedSubview(&diff);
            stack.addArrangedSubview(&body);
            // Commit and push, run only when clicked, with the person's own
            // git name and sign-in.
            let message = NSTextField::new(mtm);
            message.setPlaceholderString(Some(ns_string!("Commit message")));
            message.widthAnchor().constraintEqualToConstant(420.0).setActive(true);
            let write = push_button(mtm, "Write it", self, sel!(gitWriteMessage:));
            write.setToolTip(Some(ns_string!(
                "A model on this Mac, or your plan's smallest one, writes the message from the changes"
            )));
            let commit = push_button(mtm, "Commit all", self, sel!(gitCommit:));
            commit.setEnabled(!changes.files.is_empty());
            let push = push_button(mtm, "Push", self, sel!(gitPush:));
            let ahead = crate::git::ahead(&folder);
            push.setEnabled(ahead != Some(0));
            push.setToolTip(Some(&NSString::from_str(&match ahead {
                Some(0) => "Nothing to push".to_string(),
                Some(1) => "1 commit to push".to_string(),
                Some(n) => format!("{n} commits to push"),
                None => "Push this branch, setting where it goes".to_string(),
            })));
            let actions = NSStackView::new(mtm);
            actions.setSpacing(8.0);
            for view in [&*message as &NSView, &write, &commit, &push] {
                actions.addArrangedSubview(view);
            }
            stack.addArrangedSubview(&actions);
            let status = text(mtm, "", &NSFont::systemFontOfSize(11.0), &NSColor::secondaryLabelColor());
            stack.addArrangedSubview(&status);
            *self.ivars().git_diff.borrow_mut() = Some(diff);
            *self.ivars().git.borrow_mut() = Some(changes);
            let controller = NSViewController::new(mtm);
            controller.setView(&stack);
            let popover = NSPopover::new(mtm);
            popover.setContentViewController(Some(&controller));
            popover.setBehavior(NSPopoverBehavior::Transient);
            popover.showRelativeToRect_ofView_preferredEdge(sender.bounds(), sender, NSRectEdge::MaxY);
            *self.ivars().git_controls.borrow_mut() = Some(GitControls {
                message,
                status,
                popover,
            });
            // The first file's changes show right away.
            if self.ivars().git.borrow().as_ref().is_some_and(|c| !c.files.is_empty()) {
                self.show_git_file(0);
            }
        }

        /// A model writes the commit message from the changes: a model on
        /// this Mac when there is one, else the plan's smallest model.
        #[unsafe(method(gitWriteMessage:))]
        fn git_write_message(&self, sender: &NSButton) {
            if self.ivars().git_job.borrow().is_some() {
                return;
            }
            sender.setEnabled(false);
            self.git_status("Writing a message…");
            let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
            let plan = self.views().picker.chosen().and_then(|m| {
                crate::cli::plan_model(&m).map(|(agent, name)| (agent, name.to_string()))
            });
            let (tell, heard) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tell.send(GitJob::Message(write_commit_message(&folder, plan)));
            });
            *self.ivars().git_job.borrow_mut() = Some(heard);
        }

        #[unsafe(method(gitCommit:))]
        fn git_commit(&self, sender: &NSButton) {
            let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
            let message = self
                .ivars()
                .git_controls
                .borrow()
                .as_ref()
                .map(|c| c.message.stringValue().to_string())
                .unwrap_or_default();
            match crate::git::commit_all(&folder, &message) {
                Ok(head) => {
                    sender.setEnabled(false);
                    if let Some(controls) = self.ivars().git_controls.borrow_mut().take() {
                        controls.popover.close();
                    }
                    self.toast(&format!("Committed {head}"));
                    self.refresh_git();
                }
                Err(problem) => self.git_status(&format!("Couldn't commit: {problem}")),
            }
        }

        #[unsafe(method(gitPush:))]
        fn git_push(&self, sender: &NSButton) {
            if self.ivars().git_job.borrow().is_some() {
                return;
            }
            sender.setEnabled(false);
            self.git_status("Pushing…");
            let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
            let (tell, heard) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tell.send(GitJob::Pushed(crate::git::push(&folder)));
            });
            *self.ivars().git_job.borrow_mut() = Some(heard);
        }

        #[unsafe(method(gitFile:))]
        fn git_file(&self, sender: &NSButton) {
            self.show_git_file(sender.tag() as usize);
        }

        /// File › Command Menu (⌘K).
        #[unsafe(method(showPalette:))]
        fn show_palette(&self, _sender: Option<&AnyObject>) {
            let items = self.palette_items();
            let mut palette = self.ivars().palette.borrow_mut();
            let palette = palette.get_or_insert_with(|| crate::palette::Palette::new(self.mtm(), self));
            palette.open(&self.views().window, items, self);
        }

        #[unsafe(method(paletteRun:))]
        fn palette_run(&self, sender: &NSButton) {
            self.run_palette(Some(sender.tag() as usize));
        }

        /// Opens a page the site would not give Gerb, for the person to read.
        #[unsafe(method(openPage:))]
        fn open_page(&self, sender: &NSButton) {
            let url = self.ivars().blocked_pages.borrow().get(sender.tag() as usize).cloned();
            if let Some(url) = url {
                self.show_page(&url);
            }
        }

        /// Hands the page in the page window to the chat, as an attachment.
        #[unsafe(method(addPage:))]
        fn add_page(&self, _sender: Option<&AnyObject>) {
            let Some(web) = self.ivars().page.borrow().as_ref().map(|page| page.web.clone()) else {
                return;
            };
            let this = self.retain();
            let done = block2::RcBlock::new(move |result: *mut AnyObject, _error: *mut NSError| {
                let words = unsafe { result.as_ref() }
                    .and_then(|object| object.downcast_ref::<NSString>())
                    .map(|words| words.to_string())
                    .unwrap_or_default();
                match crate::page::save(&words, &crate::page::dir()) {
                    Some(file) => {
                        this.attach(vec![file]);
                        if let Some(page) = this.ivars().page.borrow_mut().take() {
                            page.window.close();
                        }
                        this.views().window.makeKeyAndOrderFront(None);
                        this.views().window.makeFirstResponder(Some(&this.views().input));
                    }
                    None => {
                        let alert = NSAlert::new(this.mtm());
                        alert.setMessageText(ns_string!("There's nothing on this page to add yet"));
                        alert.setInformativeText(ns_string!(
                            "Wait for the page to finish loading, or pass the site's check first."
                        ));
                        alert.runModal();
                    }
                }
            });
            unsafe {
                web.evaluateJavaScript_completionHandler(
                    &NSString::from_str(crate::page::READ_PAGE),
                    Some(&done),
                )
            };
        }

        /// Opens or folds a group of research.
        #[unsafe(method(toggleActivity:))]
        fn toggle_activity(&self, sender: &NSButton) {
            if let Some(body) = self.ivars().activity_bodies.borrow().get(sender.tag() as usize) {
                let open = body.isHidden();
                body.setHidden(!open);
                let title = sender.title().to_string();
                let title = match open {
                    true => title.replace('›', "⌄"),
                    false => title.replace('⌄', "›"),
                };
                sender.setTitle(&NSString::from_str(&title));
            }
        }

        /// Shows or hides the reasoning under a "Thought for Ns" row.
        #[unsafe(method(toggleThought:))]
        fn toggle_thought(&self, sender: &NSButton) {
            if let Some(words) = self.ivars().thoughts.borrow().get(sender.tag() as usize) {
                let open = words.isHidden();
                words.setHidden(!open);
                let title = sender.title().to_string();
                let title = match open {
                    true => title.replace('›', "⌄"),
                    false => title.replace('⌄', "›"),
                };
                sender.setTitle(&NSString::from_str(&title));
            }
        }

        /// Gerb › Settings… (⌘,).
        #[unsafe(method(showSettings:))]
        fn show_settings(&self, _sender: Option<&AnyObject>) {
            let settings = self
                .ivars()
                .settings
                .get_or_init(|| crate::settings::Settings::new(self.mtm(), self));
            settings.show(WEB_SEARCH_ON.load(Ordering::Relaxed));
        }

        /// The Providers window: Claude, ChatGPT and local models, each
        /// with its status and the one thing to do next.
        #[unsafe(method(showProviders:))]
        fn show_providers(&self, _sender: Option<&AnyObject>) {
            let window = self
                .ivars()
                .providers_window
                .get_or_init(|| crate::providers_view::ProvidersWindow::new(self.mtm(), self));
            window.update(&self.ivars().providers_found.borrow());
            window.show();
            self.check_providers(None);
        }

        /// A provider's button: get it, sign in, or open Ollama.
        #[unsafe(method(providerAction:))]
        fn provider_action(&self, sender: &NSButton) {
            use crate::providers_view::Status;
            let row = sender.tag().max(0) as usize;
            let status = self.ivars().providers_found.borrow()[row.min(2)].clone();
            match (row, status) {
                (_, Status::Missing) => {
                    let url = crate::providers_view::ProvidersWindow::download(row);
                    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
                        NSWorkspace::sharedWorkspace().openURL(&url);
                    }
                }
                (2, _) => {
                    NSWorkspace::sharedWorkspace()
                        .openURL(&NSURL::fileURLWithPath(ns_string!("/Applications/Ollama.app")));
                    self.check_providers(None);
                }
                (0 | 1, _) => {
                    let agent = if row == 0 {
                        crate::cli::Agent::Claude
                    } else {
                        crate::cli::Agent::Codex
                    };
                    sender.setEnabled(false);
                    self.toast("Sign in on the page that opened in your browser");
                    self.check_providers(Some(agent));
                }
                _ => {}
            }
        }

        /// The Memory window: every note, with Forget.
        #[unsafe(method(showMemory:))]
        fn show_memory(&self, _sender: Option<&AnyObject>) {
            let window = self
                .ivars()
                .memory_window
                .get_or_init(|| crate::memory_view::MemoryWindow::new(self.mtm()));
            window.show(self);
        }

        #[unsafe(method(forgetNote:))]
        fn forget_note(&self, sender: &NSButton) {
            if let Some(path) = crate::memory::file() {
                match crate::memory::forget(&path, sender.tag() as u64) {
                    Ok(()) => self.toast("Forgotten"),
                    Err(problem) => self.toast(&format!("Couldn't forget it: {problem}")),
                }
            }
            if let Some(window) = self.ivars().memory_window.get() {
                window.reload(self);
            }
        }

        #[unsafe(method(settingOwnTools:))]
        fn setting_own_tools(&self, sender: &NSButton) {
            let on = sender.state() == NSControlStateValueOn;
            crate::cli::OWN_TOOLS.store(on, Ordering::Relaxed);
            NSUserDefaults::standardUserDefaults().setBool_forKey(!on, ns_string!("BuiltInTools"));
            // A chat's running agent is started afresh with its next
            // message, as the tools are part of how it was started.
            self.toast(if on {
                "Agents now work through Gerb's tools"
            } else {
                "Agents now use their own tools"
            });
        }

        #[unsafe(method(settingWeb:))]
        fn setting_web(&self, sender: &NSButton) {
            let on = sender.state() == NSControlStateValueOn;
            if on != WEB_SEARCH_ON.load(Ordering::Relaxed) {
                let _: () = unsafe { msg_send![self, toggleWeb: std::ptr::null::<AnyObject>()] };
            }
        }

        #[unsafe(method(settingLook:))]
        fn setting_look(&self, sender: &NSPopUpButton) {
            NSUserDefaults::standardUserDefaults()
                .setInteger_forKey(sender.selectedTag(), ns_string!("Appearance"));
            crate::settings::apply_look(self.mtm());
        }

        #[unsafe(method(settingReviewLimit:))]
        fn setting_review_limit(&self, sender: &NSPopUpButton) {
            let tokens = sender.selectedTag() * 1000;
            NSUserDefaults::standardUserDefaults().setInteger_forKey(tokens, ns_string!("ReviewLimit"));
        }

        #[unsafe(method(settingCheckLimit:))]
        fn setting_check_limit(&self, sender: &NSPopUpButton) {
            let tokens = sender.selectedTag() * 1000;
            NSUserDefaults::standardUserDefaults().setInteger_forKey(tokens, ns_string!("CheckLimit"));
        }

        /// Attached files go to the Trash, after a yes.
        #[unsafe(method(clearAttachments:))]
        fn clear_attachments(&self, _sender: Option<&AnyObject>) {
            let (count, bytes) = crate::settings::attachments_size();
            if count == 0 {
                return;
            }
            let alert = NSAlert::new(self.mtm());
            alert.setMessageText(&NSString::from_str(&format!(
                "Move {count} attached file{} ({}) to the Trash?",
                if count == 1 { "" } else { "s" },
                crate::attach::size(bytes)
            )));
            alert.setInformativeText(ns_string!(
                "These are Gerb's copies. Your own files stay where they are, \
                 but old chats can no longer open their attachments."
            ));
            alert.addButtonWithTitle(ns_string!("Move to Trash"));
            alert.addButtonWithTitle(ns_string!("Cancel"));
            if alert.runModal() != NSAlertFirstButtonReturn {
                return;
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(
                &crate::attach::dir().display().to_string(),
            ));
            let moved = NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(&url, None)
                .is_ok();
            if let Some(settings) = self.ivars().settings.get() {
                settings.refresh();
            }
            self.toast(if moved {
                "Attachments moved to the Trash"
            } else {
                "Couldn't move the attachments"
            });
        }

        /// Shows where Gerb keeps chats, in Finder.
        #[unsafe(method(showData:))]
        fn show_data(&self, _sender: Option<&AnyObject>) {
            let Some(file) = crate::store::path() else {
                return;
            };
            let url = NSURL::fileURLWithPath(&NSString::from_str(&file.display().to_string()));
            NSWorkspace::sharedWorkspace()
                .activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
        }

        /// The paperclip: pick files to attach.
        #[unsafe(method(attachFiles:))]
        fn attach_files(&self, _sender: Option<&AnyObject>) {
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(true);
            panel.setPrompt(Some(ns_string!("Attach")));
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let files = panel
                .URLs()
                .iter()
                .filter_map(|url| url.path())
                .map(|path| PathBuf::from(path.to_string()))
                .collect();
            self.attach(files);
        }

        /// A chip was clicked: that file is no longer attached.
        #[unsafe(method(removeAttachment:))]
        fn remove_attachment(&self, sender: &NSButton) {
            let index = sender.tag() as usize;
            {
                let mut attached = self.ivars().attached.borrow_mut();
                if index < attached.len() {
                    attached.remove(index);
                }
            }
            self.show_chips();
        }

        #[unsafe(method(toggleCheckpoints:))]
        fn toggle_checkpoints(&self, _sender: Option<&AnyObject>) {
            self.views().checkpoints.toggle();
        }

        /// Talk it over on, with the usual other model, or off.
        #[unsafe(method(toggleCompare:))]
        fn toggle_compare(&self, _sender: Option<&AnyObject>) {
            let views = self.views();
            let next = match self.ivars().compare_with.get() {
                Some(_) => None,
                // The last model talked with, if it is from another maker;
                // otherwise one that is, so ChatGPT talks with Claude by
                // default, whichever is picked.
                None => {
                    let partners = partners(&views.picker);
                    remembered_compare()
                        .filter(|i| partners.contains(i) && views.picker.other_maker(*i))
                        .or_else(|| partners.iter().copied().find(|&i| views.picker.other_maker(i)))
                        .or_else(|| remembered_compare().filter(|i| partners.contains(i)))
                        .or_else(|| partners.first().copied())
                }
            };
            if self.ivars().compare_with.get().is_none() && next.is_none() {
                self.toast("Talk it over needs a second Claude or ChatGPT model");
                return;
            }
            self.set_compare(next);
        }

        /// The other model, picked from Talk it over's menu.
        #[unsafe(method(chooseCompare:))]
        fn choose_compare(&self, sender: &NSMenuItem) {
            let entry = sender.tag() as usize;
            let key = crate::picker::favorite_key(&crate::picker::entries()[entry]);
            // SAFETY: a string is a property-list value.
            unsafe {
                NSUserDefaults::standardUserDefaults()
                    .setObject_forKey(Some(&NSString::from_str(&key)), ns_string!("CompareWith"));
            }
            self.set_compare(Some(entry));
        }

        /// Back to one model.
        #[unsafe(method(compareOff:))]
        fn compare_off(&self, _sender: Option<&AnyObject>) {
            self.set_compare(None);
        }

        /// The "+" in the message box: add files, or pick a folder.
        #[unsafe(method(addMenu:))]
        fn add_menu(&self, sender: &NSButton) {
            let mtm = self.mtm();
            let menu = NSMenu::new(mtm);
            for (words, action) in [
                ("Add photos and files…", sel!(attachFiles:)),
                ("Work in a folder…", sel!(openFolder:)),
                ("Run in the background", sel!(runInBackground:)),
            ] {
                let item = menu_item(mtm, words, Some(action), "");
                unsafe { item.setTarget(Some(self)) };
                menu.addItem(&item);
            }
            let below = NSPoint::new(0.0, sender.bounds().size.height + 4.0);
            menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(sender));
        }

        /// Hands what is typed to the picked model as a background task: it
        /// runs in its own copy of the project, in a chat of its own, while
        /// this chat stays free. Gerb says when it is done.
        #[unsafe(method(runInBackground:))]
        fn run_in_background(&self, _sender: Option<&AnyObject>) {
            let Some(folder) = self.ivars().workspace.borrow().clone() else {
                self.toast("Open a project folder first: a background task works on a copy of it.");
                return;
            };
            if crate::tasks::is_task(&folder) {
                self.toast("This chat already is a background task.");
                return;
            }
            let typed = self.views().input.stringValue().to_string();
            if typed.trim().is_empty() {
                self.toast("Type what the background task should do first.");
                return;
            }
            let n = self.ivars().next_id.get();
            let copy = match crate::tasks::start(&folder, n) {
                Ok(copy) => copy,
                Err(problem) => {
                    self.toast(&problem);
                    return;
                }
            };
            let Some(text) = self.take_input() else {
                return;
            };
            let back = self.ivars().current.get();
            // A chat of its own in the copy, started like any chat, then
            // back to where the person was.
            let id = self.ivars().next_id.replace(n + 1);
            let chat = Chat {
                id,
                title: NEW_CHAT.into(),
                started: false,
                folder: Some(copy),
                rows: Vec::new(),
                last_tool: Vec::new(),
                waiting: Vec::new(),
                activity: None,
                context: None,
                model: None,
                tag: None,
                plan: None,
                history: Default::default(),
                turn_rows: Vec::new(),
            };
            self.ivars().chats.borrow_mut().insert(0, chat);
            self.show_chat(id);
            self.send_text(&text, Effort::Quick);
            self.show_chat(back);
            self.reload_sidebar();
            self.toast("Started in the background. Gerb tells you when it's done.");
        }

        /// Brings a finished background task's changes into its project,
        /// as changes to look over in the git view, and closes the task.
        #[unsafe(method(bringInTask:))]
        fn bring_in_task(&self, _sender: Option<&AnyObject>) {
            let Some(copy) = self.ivars().workspace.borrow().clone() else {
                return;
            };
            if self.ivars().running.get().is_some() {
                self.toast("The task is still working.");
                return;
            }
            let origin = crate::tasks::origin(&copy);
            match crate::tasks::bring_in(&copy) {
                Ok(files) => {
                    let words = match files {
                        0 => "The task changed nothing; its copy is gone.".to_string(),
                        1 => "1 file brought into your folder, to look over in the git view.".to_string(),
                        n => format!("{n} files brought into your folder, to look over in the git view."),
                    };
                    self.toast(&words);
                    self.back_to_project(origin);
                }
                Err(problem) => self.toast(&format!("Couldn't bring the changes in: {problem}")),
            }
        }

        /// Throws a background task's copy away.
        #[unsafe(method(discardTask:))]
        fn discard_task(&self, _sender: Option<&AnyObject>) {
            let Some(copy) = self.ivars().workspace.borrow().clone() else {
                return;
            };
            if self.ivars().running.get().is_some() {
                self.toast("The task is still working; stop it first.");
                return;
            }
            let origin = crate::tasks::origin(&copy);
            match crate::tasks::discard(&copy) {
                Ok(()) => {
                    self.toast("The task's copy is gone; your folder is as it was.");
                    self.back_to_project(origin);
                }
                Err(problem) => self.toast(&format!("Couldn't discard it: {problem}")),
            }
        }

        /// A click on the Compare button opens its menu, where the other
        /// model and the way they work together are picked.
        #[unsafe(method(compareMenu:))]
        fn compare_menu(&self, _sender: Option<&AnyObject>) {
            let views = self.views();
            if views.picker.others().is_empty() {
                self.toast("Sign in to a second plan to work with two models.");
                return;
            }
            // Made fresh, as the picked model may have changed.
            self.set_compare(self.ivars().compare_with.get());
            if let Some(menu) = views.compare.menu() {
                let below = NSPoint::new(0.0, views.compare.bounds().size.height + 4.0);
                menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(&views.compare));
            }
        }


        #[unsafe(method(toggleWeb:))]
        fn toggle_web(&self, _sender: Option<&AnyObject>) {
            let on = !WEB_SEARCH_ON.load(Ordering::Relaxed);
            WEB_SEARCH_ON.store(on, Ordering::Relaxed);
            // Remembered for next time.
            NSUserDefaults::standardUserDefaults().setBool_forKey(!on, ns_string!("WebSearchOff"));
            globe_look(&self.views().globe, on);
            self.toast(if on {
                "Gerb can search the web"
            } else {
                "Web search off"
            });
        }

        /// A source card was clicked: open the page in the browser.
        #[unsafe(method(openSource:))]
        fn open_source(&self, sender: &NSButton) {
            let links = self.ivars().links.borrow();
            let Some(link) = links.get(sender.tag() as usize) else {
                return;
            };
            if !link.starts_with("https://") && !link.starts_with("http://") {
                return;
            }
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(link)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }

        /// The arrow on a search pill shows or hides its cards.
        #[unsafe(method(toggleSources:))]
        fn toggle_sources(&self, sender: &NSButton) {
            if let Some(search) = self.ivars().searches.borrow().get(sender.tag() as usize) {
                search.card.toggle();
            }
        }

        /// The "more sources" card shows every source of that search.
        #[unsafe(method(moreSources:))]
        fn more_sources(&self, sender: &NSButton) {
            let index = sender.tag() as usize;
            if let Some(search) = self.ivars().searches.borrow().get(index) {
                let card = &search.card;
                card.show(self.mtm(), &search.sources, self, index, search.first_link, true);
            }
            self.scroll_to_bottom();
        }

        /// The Copy button on a code block.
        #[unsafe(method(copyCode:))]
        fn copy_code(&self, sender: &NSButton) {
            let label = self.ivars().code_labels.borrow().get(sender.tag() as usize).cloned();
            if let Some(label) = label {
                let code = label.stringValue().to_string();
                copy_text(code.trim_end_matches(['\u{2009}', '●']));
                flash_check(sender);
            }
        }

        /// Copy under a reply: the Markdown of what was shown.
        #[unsafe(method(copyReply:))]
        fn copy_reply(&self, sender: &NSButton) {
            let replies = self.ivars().replies.borrow();
            if let Some(reply) = replies.get(sender.tag() as usize) {
                copy_text(reply.shown_text());
                flash_check(sender);
            }
        }

        /// Retry under a reply: asks the same message again. With the
        /// stand-in the answer is the same, but it is revealed afresh.
        #[unsafe(method(retryReply:))]
        fn retry_reply(&self, sender: &NSButton) {
            if self.ivars().running.get().is_some() {
                return;
            }
            let index = sender.tag() as usize;
            let prompt = self.ivars().replies.borrow().get(index).map(|r| r.prompt.clone());
            if let Some((message, effort)) = prompt {
                self.ivars().spinning.set(Some(index));
                self.send_text(&message, effort);
            }
        }

        /// Another model looks at the change waiting for an OK.
        #[unsafe(method(checkChange:))]
        fn check_change(&self, sender: &NSButton) {
            let Some((change, panel)) = self
                .ivars()
                .pending
                .borrow()
                .as_ref()
                .map(|p| (p.change.clone(), p.panel.clone()))
            else {
                return;
            };
            let lane = crate::picker::reviewer_for(sender.tag() as usize);
            sender.setEnabled(false);
            let (_, left) = crate::discuss::trim_change(&change, 8_000);
            let looking = if left == 0 {
                format!("{} is looking at this change…", lane.name)
            } else {
                format!(
                    "{} is looking at this change: the start in full, {left} more lines only if it needs them…",
                    lane.name
                )
            };
            let label = text(
                self.mtm(),
                &looking,
                &NSFont::systemFontOfSize(12.0),
                &NSColor::secondaryLabelColor(),
            );
            // Above the buttons.
            let at = panel.arrangedSubviews().count().saturating_sub(1);
            panel.insertArrangedSubview_atIndex(&label, at as isize);
            let author = self.views().picker.current_lane().name;
            let request = self.ivars().last_prompt.borrow().0.clone();
            let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
            let prompt = crate::discuss::change_check_prompt(&author, &request, &change);
            let (tell, answer) = std::sync::mpsc::channel();
            let cancel = self.ivars().session.cancel.clone();
            std::thread::spawn(move || {
                let began = std::time::Instant::now();
                let (words, spent) = crate::discuss::quiet_review(&lane, &folder, &prompt, &cancel);
                let _ = tell.send((words, spent, began.elapsed().as_secs().max(1)));
            });
            *self.ivars().check.borrow_mut() = Some((answer, label));
        }

        /// Another model reviews this reply and the files its turn changed.
        #[unsafe(method(secondOpinion:))]
        fn second_opinion(&self, sender: &NSButton) {
            if self.ivars().running.get().is_some() {
                return;
            }
            let index = sender.tag() as usize;
            let Some((question, answer)) = self
                .ivars()
                .replies
                .borrow()
                .get(index)
                .map(|r| (r.prompt.0.clone(), r.words().to_string()))
            else {
                return;
            };
            let views = self.views();
            // The reviewer comes from another maker when there is one: a
            // ChatGPT answer is checked by Claude, and the other way round.
            let chosen = self.ivars().compare_with.get();
            let Some(other) = chosen
                .filter(|&i| views.picker.other_maker(i))
                .or_else(|| views.picker.alternative())
                .or(chosen)
            else {
                self.toast("Sign in to a second plan to get a second opinion.");
                return;
            };
            let author = views.picker.current_lane().name;
            let lane = crate::picker::reviewer_for(other);
            let id = self.ivars().current.get();
            self.finish_reveal();
            self.ivars().stopped_turn.set(false);
            self.ivars().turn_reply.set(None);
            self.ivars().live.set(None);
            self.ivars().spent.set(None);
            // No checkpoint: a second opinion changes nothing.
            self.ivars().discussing.set(true);
            self.set_running(Some(id));
            self.ivars().inline.set(Some(id));
            let _ = self.ivars().session.commands.send(Command::SecondOpinion {
                chat: id,
                question,
                answer,
                author,
                lane,
            });
        }

        /// Moves the chat to another model and asks again.
        /// "Send now" on a queued message: it goes first, and the turn
        /// that is running stops so it can go right away.
        #[unsafe(method(steerQueued:))]
        fn steer_queued(&self, sender: &NSButton) {
            self.steer(sender.tag());
        }

        #[unsafe(method(handOff:))]
        fn hand_off(&self, sender: &NSButton) {
            if self.ivars().running.get().is_some() {
                return;
            }
            self.views().picker.choose_entry(sender.tag() as usize);
            sender.setEnabled(false);
            let (message, effort) = self.ivars().last_prompt.borrow().clone();
            if !message.is_empty() {
                self.send_text(&message, effort);
            }
        }

        #[unsafe(method(thumbUp:))]
        fn thumb_up(&self, sender: &NSButton) {
            if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(sender.tag() as usize) {
                reply.set_thumb(true);
            }
        }

        #[unsafe(method(thumbDown:))]
        fn thumb_down(&self, sender: &NSButton) {
            if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(sender.tag() as usize) {
                reply.set_thumb(false);
            }
        }

        /// The Copy button on a tool card.
        #[unsafe(method(copyOutput:))]
        fn copy_output(&self, sender: &NSButton) {
            let Some(output) = self.ivars().copies.borrow().get(sender.tag() as usize).cloned()
            else {
                return;
            };
            copy_text(&output);
            self.toast("Copied");
        }

        /// The trash button on a chat in the sidebar.
        #[unsafe(method(deleteChat:))]
        fn delete_chat(&self, sender: &NSButton) {
            self.ask_delete(SideRow::Chat(sender.tag() as u64));
        }

        /// The trash button on a project in the sidebar.
        #[unsafe(method(deleteProject:))]
        fn delete_project(&self, sender: &NSButton) {
            if let Some(row) = self.side_row(sender.tag()) {
                self.ask_delete(row);
            }
        }

        /// "Delete" in the sidebar's right-click menu, for a chat or a
        /// project. It asks on the row's own button, like a click on it.
        /// Pins a chat to the top of the sidebar, or lets it go back.
        #[unsafe(method(pinFromMenu:))]
        fn pin_from_menu(&self, sender: &NSMenuItem) {
            if let Some(SideRow::Chat(id)) = self.side_row(sender.tag()) {
                {
                    let mut pinned = self.ivars().pinned.borrow_mut();
                    match pinned.iter().position(|p| *p == id) {
                        Some(at) => {
                            pinned.remove(at);
                        }
                        None => pinned.push(id),
                    }
                    save_pinned(&pinned);
                }
                self.reload_sidebar();
            }
        }

        /// "Show more" under a group lists the rest of its chats.
        #[unsafe(method(showMore:))]
        fn show_more(&self, sender: &NSButton) {
            if let Some(SideRow::More(group, _)) = self.side_row(sender.tag()) {
                self.ivars().opened.borrow_mut().push(group);
                self.reload_sidebar();
            }
        }

        #[unsafe(method(deleteFromMenu:))]
        fn delete_from_menu(&self, sender: &NSMenuItem) {
            if let Some(row) = self.side_row(sender.tag()) {
                self.ask_delete(row);
            }
        }

        #[unsafe(method(approveTool:))]
        fn approve_tool(&self, _sender: Option<&AnyObject>) {
            self.decide(true, false);
        }

        #[unsafe(method(alwaysAllowTool:))]
        fn always_allow_tool(&self, _sender: Option<&AnyObject>) {
            self.decide(true, true);
        }

        #[unsafe(method(denyTool:))]
        fn deny_tool(&self, _sender: Option<&AnyObject>) {
            self.decide(false, false);
        }

        #[unsafe(method(newChat:))]
        fn new_chat(&self, _sender: Option<&AnyObject>) {
            self.new_chat_now();
        }

        #[unsafe(method(openFolder:))]
        fn open_folder(&self, _sender: Option<&AnyObject>) {
            if self.ivars().running.get().is_some() {
                return;
            }
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setPrompt(Some(ns_string!("Open")));
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let Some(path) = panel.URL().and_then(|url| url.path()) else {
                return;
            };
            // A new folder is a new project: a chat that has started stays
            // in its own folder, and a fresh chat opens in the new one.
            *self.ivars().workspace.borrow_mut() = Some(PathBuf::from(path.to_string()));
            self.new_chat_now();
            self.toast("Folder opened");
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // Chats saved last time come back; the newest id comes after theirs.
        let file = crate::store::path();
        let saved = file.as_deref().map(crate::store::load).unwrap_or_default();
        let next_id = saved.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let this = Self::alloc(mtm).set_ivars(Ivars {
            // Gerb starts blank: no folder until one is picked.
            session: session::spawn(PathBuf::new(), saved.clone(), file),
            restore: RefCell::new(saved),
            pending: RefCell::new(None),
            attached: RefCell::new(Vec::new()),
            settings: OnceCell::new(),
            memory_window: OnceCell::new(),
            providers_window: OnceCell::new(),
            providers_check: RefCell::new(None),
            providers_found: RefCell::new(std::array::from_fn(|_| {
                crate::providers_view::Status::Checking
            })),
            palette: RefCell::new(None),
            favicons: RefCell::new(Vec::new()),
            activity_bodies: RefCell::new(Vec::new()),
            blocked_pages: RefCell::new(Vec::new()),
            pictures: RefCell::new(Vec::new()),
            page: RefCell::new(None),
            history_at: Cell::new(None),
            draft: RefCell::new(String::new()),
            git: RefCell::new(None),
            git_diff: RefCell::new(None),
            git_controls: RefCell::new(None),
            git_job: RefCell::new(None),
            always: RefCell::new(Vec::new()),
            workspace: RefCell::new(start_folder()),
            check: RefCell::new(None),
            spent: Cell::new(None),
            chats: RefCell::new(Vec::new()),
            current: Cell::new(0),
            reloading: Cell::new(false),
            next_id: Cell::new(next_id),
            running: Cell::new(None),
            loaded: Cell::new(0),
            turns: RefCell::new(HashMap::new()),
            busy: RefCell::new(Default::default()),
            inline: Cell::new(None),
            status_now: RefCell::new((Kind::Thinking, String::new(), String::new())),
            send_effort: Cell::new(None),
            started_at: Cell::new(None),
            replies: RefCell::new(Vec::new()),
            animating: Cell::new(None),
            turn_reply: Cell::new(None),
            live: Cell::new(None),
            thinking: RefCell::new(String::new()),
            thinking_since: Cell::new(None),
            thoughts: RefCell::new(Vec::new()),
            stopped_turn: Cell::new(false),
            queued: RefCell::new(Vec::new()),
            next_queued: Cell::new(1),
            spinning: Cell::new(None),
            last_prompt: RefCell::new((String::new(), Effort::Quick)),
            code_labels: RefCell::new(Vec::new()),
            fresh_icons: RefCell::new(Vec::new()),
            copies: RefCell::new(Vec::new()),
            searches: RefCell::new(Vec::new()),
            plans: RefCell::new(Vec::new()),
            compare_with: Cell::new(None),
            discussing: Cell::new(false),
            links: RefCell::new(Vec::new()),
            side: RefCell::new(Vec::new()),
            plan_model: RefCell::new(String::new()),
            row_trash: RefCell::new(Vec::new()),
            filter: RefCell::new(String::new()),
            pinned: RefCell::new(load_pinned()),
            limits: RefCell::new(load_limits()),
            speaker_role: RefCell::new(None),
            opened: RefCell::new(Vec::new()),
            views: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// One sidebar row: the chat's title, cut off with "…" if it is long.
    fn side_row(&self, row: NSInteger) -> Option<SideRow> {
        let side = self.ivars().side.borrow();
        usize::try_from(row)
            .ok()
            .and_then(|row| side.get(row).cloned())
    }

    /// A chat in the sidebar, set in under its project: the title, a dot
    /// while Gerb works in it, and a delete button that fades in under the
    /// pointer and stays on the open chat.
    fn chat_cell(&self, id: u64) -> Option<Retained<NSView>> {
        let mtm = self.mtm();
        let (title, started) = {
            let chats = self.ivars().chats.borrow();
            let chat = chats.iter().find(|chat| chat.id == id)?;
            (chat.title.clone(), chat.started)
        };
        let cell = HoverCell::new(mtm);
        let name = NSTextField::labelWithString(&NSString::from_str(&title), mtm);
        name.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setTranslatesAutoresizingMaskIntoConstraints(false);
        // A long title gets cut short; the delete button never does.
        name.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        add(&cell, &name);
        unsafe { cell.setTextField(Some(&name)) };
        name.leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 22.0)
            .setActive(true);
        name.centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor())
            .setActive(true);
        let mut last: Retained<NSView> = Retained::into_super(Retained::into_super(name.clone()));
        let mut end = |view: &NSView, cell: &HoverCell| {
            add(cell, view);
            view.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor())
                .setActive(true);
            view.trailingAnchor()
                .constraintEqualToAnchor_constant(&cell.trailingAnchor(), -8.0)
                .setActive(true);
            last = view.into();
        };
        if self.ivars().busy.borrow().contains(&id) {
            let working = dot(mtm, &ember(), 6.0);
            working.setToolTip(Some(ns_string!("Gerb is working here")));
            end(&working, &cell);
        } else if started {
            let trash = symbol_button(mtm, "trash", "", self, sel!(deleteChat:));
            trash.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            trash.setTag(id as NSInteger);
            trash.setToolTip(Some(ns_string!("Delete this chat")));
            trash.setAccessibilityLabel(Some(ns_string!("Delete this chat")));
            trash.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            // Its full size always: before, a long title squeezed it to
            // nothing, so those chats couldn't be deleted from the row.
            trash
                .widthAnchor()
                .constraintEqualToConstant(20.0)
                .setActive(true);
            end(&trash, &cell);
            cell.reveal(&trash);
            cell.set_pinned(id == self.ivars().current.get());
            let mut buttons = self.ivars().row_trash.borrow_mut();
            buttons.retain(|(other, _, _)| *other != id);
            buttons.push((id, trash, cell.clone()));
        }
        if !std::ptr::eq(&*last, name.as_ref() as &NSView) {
            name.trailingAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&last.leadingAnchor(), -6.0)
                .setActive(true);
        } else {
            name.trailingAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&cell.trailingAnchor(), -8.0)
                .setActive(true);
        }
        Some(Retained::into_super(Retained::into_super(cell)))
    }

    /// A section's name in the sidebar, such as "Chats".
    fn heading_cell(&self, name: &str) -> Option<Retained<NSView>> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let label = text(
            mtm,
            name,
            &NSFont::systemFontOfSize_weight(11.0, unsafe { NSFontWeightMedium }),
            &NSColor::tertiaryLabelColor(),
        );
        label.setSelectable(false);
        add(&cell, &label);
        label
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 6.0)
            .setActive(true);
        label
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&cell.bottomAnchor(), -4.0)
            .setActive(true);
        Some(Retained::into_super(cell))
    }

    /// "Show N more" under a group that is folded.
    fn more_cell(&self, hidden: usize, row: NSInteger) -> Option<Retained<NSView>> {
        let mtm = self.mtm();
        let cell = NSTableCellView::new(mtm);
        let words = format!("Show {hidden} more");
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(&words),
                Some(self),
                Some(sel!(showMore:)),
                mtm,
            )
        };
        button.setBordered(false);
        button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        // SAFETY: the attribute is a color, as the key names.
        let title = unsafe {
            NSAttributedString::new_with_attributes(
                &NSString::from_str(&words),
                &NSDictionary::from_slices(
                    &[NSForegroundColorAttributeName],
                    &[&*NSColor::secondaryLabelColor() as &AnyObject],
                ),
            )
        };
        button.setAttributedTitle(&title);
        button.setTag(row);
        add(&cell, &button);
        // Lined up with the chat titles above it.
        button
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 20.0)
            .setActive(true);
        button
            .centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor())
            .setActive(true);
        Some(Retained::into_super(cell))
    }

    /// A project in the sidebar: its colored dot, the folder's name, and how
    /// many chats it has. Under the pointer the count gives way to a button
    /// that deletes all of them.
    fn project_cell(&self, folder: &Path, row: usize) -> Option<Retained<NSView>> {
        let mtm = self.mtm();
        let cell = HoverCell::new(mtm);
        let count = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .filter(|chat| chat.folder.as_deref() == Some(folder) && chat.started)
            .count();
        let mark = dot(mtm, &hue_color(project_hue(folder)), 8.0);
        let name = text(
            mtm,
            &project_name(folder),
            &NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium }),
            &NSColor::labelColor(),
        );
        name.setSelectable(false);
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setMaximumNumberOfLines(1);
        name.setToolTip(Some(&NSString::from_str(&folder.display().to_string())));
        let tally = text(
            mtm,
            &if count == 0 {
                String::new()
            } else {
                count.to_string()
            },
            &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular }),
            &NSColor::tertiaryLabelColor(),
        );
        tally.setSelectable(false);
        let trash = symbol_button(mtm, "trash", "", self, sel!(deleteProject:));
        trash.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        trash.setTag(row as NSInteger);
        trash.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        trash.setToolTip(Some(ns_string!("Delete every chat in this project")));
        trash.setAccessibilityLabel(Some(ns_string!("Delete every chat in this project")));
        trash
            .widthAnchor()
            .constraintEqualToConstant(20.0)
            .setActive(true);
        for view in [&*mark, &*name as &NSView, &*tally, &*trash] {
            add(&cell, view);
            view.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor())
                .setActive(true);
        }
        mark.leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 6.0)
            .setActive(true);
        name.leadingAnchor()
            .constraintEqualToAnchor_constant(&mark.trailingAnchor(), 8.0)
            .setActive(true);
        name.trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&trash.leadingAnchor(), -6.0)
            .setActive(true);
        for end in [&*tally as &NSView, &*trash] {
            end.trailingAnchor()
                .constraintEqualToAnchor_constant(&cell.trailingAnchor(), -8.0)
                .setActive(true);
        }
        cell.reveal(&trash);
        cell.rest(&tally);
        Some(Retained::into_super(Retained::into_super(cell)))
    }

    /// Works out the sidebar's rows again from the chats, and redraws it.
    fn reload_sidebar(&self) {
        let rows = {
            let chats = self.ivars().chats.borrow();
            let list: Vec<(u64, Option<&Path>, &str)> = chats
                .iter()
                .map(|chat| (chat.id, chat.folder.as_deref(), chat.title.as_str()))
                .collect();
            let pinned = self.ivars().pinned.borrow();
            let opened = self.ivars().opened.borrow();
            let how = Arrange {
                pinned: &pinned,
                opened: &opened,
                open_chat: self.ivars().current.get(),
            };
            arrange(&list, &self.ivars().filter.borrow(), &how)
        };
        *self.ivars().side.borrow_mut() = rows;
        self.ivars().row_trash.borrow_mut().clear();
        self.ivars().reloading.set(true);
        self.views().table.reloadData();
        let current = self.ivars().current.get();
        let row = self
            .ivars()
            .side
            .borrow()
            .iter()
            .position(|r| *r == SideRow::Chat(current));
        if let Some(row) = row {
            let table = &self.views().table;
            table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        }
        self.ivars().reloading.set(false);
    }

    /// Every delete in the sidebar, for a chat or a whole project, by its
    /// trash button or its menu, works the same way: a sheet asks first. A
    /// project's folder and files are never touched.
    fn ask_delete(&self, target: SideRow) {
        let ids: Vec<u64> = match &target {
            SideRow::Chat(id) => vec![*id],
            SideRow::Project(folder) => self
                .ivars()
                .chats
                .borrow()
                .iter()
                .filter(|chat| chat.folder.as_deref() == Some(folder.as_path()))
                .map(|chat| chat.id)
                .collect(),
            SideRow::Heading(_) | SideRow::More(..) => return,
        };
        if ids.iter().any(|id| self.ivars().busy.borrow().contains(id)) {
            return self.toast(match target {
                SideRow::Chat(_) => "Gerb is still working in this chat",
                _ => "Gerb is still working in this project",
            });
        }
        let (question, done) = match &target {
            SideRow::Chat(id) => {
                let title = self
                    .ivars()
                    .chats
                    .borrow()
                    .iter()
                    .find(|chat| chat.id == *id)
                    .map(|chat| chat.title.clone())
                    .unwrap_or_default();
                (format!("Delete “{title}”?"), "Chat deleted")
            }
            SideRow::Heading(_) | SideRow::More(..) => return,
            SideRow::Project(folder) => {
                let chats = if ids.len() == 1 { "chat" } else { "chats" };
                (
                    format!(
                        "Delete the {} {chats} in “{}”?",
                        ids.len(),
                        project_name(folder)
                    ),
                    "Project deleted",
                )
            }
        };
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&NSString::from_str(&question));
        alert.setInformativeText(match target {
            SideRow::Chat(_) => ns_string!("This can’t be undone."),
            _ => ns_string!("This can’t be undone. The folder and its files stay as they are."),
        });
        let delete = alert.addButtonWithTitle(ns_string!("Delete"));
        delete.setHasDestructiveAction(true);
        alert.addButtonWithTitle(ns_string!("Cancel"));
        let gone = match &target {
            SideRow::Project(folder) => Some(folder.clone()),
            _ => None,
        };
        let this = self.retain();
        let answer = RcBlock::new(move |response: NSModalResponse| {
            if response == NSAlertFirstButtonReturn {
                // A deleted project's folder is let go, so the fresh chat
                // that follows is a plain one instead of bringing it back.
                if let Some(folder) = &gone {
                    let mut workspace = this.ivars().workspace.borrow_mut();
                    if workspace.as_ref() == Some(folder) {
                        *workspace = None;
                    }
                }
                this.forget_chats(&ids);
                this.toast(done);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&self.views().window, Some(&answer));
    }

    /// Deletes chats, then shows another chat, or a new one if none is left.
    fn forget_chats(&self, ids: &[u64]) {
        self.ivars()
            .chats
            .borrow_mut()
            .retain(|chat| !ids.contains(&chat.id));
        for id in ids {
            let _ = self.ivars().session.commands.send(Command::Forget(*id));
        }
        self.ivars()
            .always
            .borrow_mut()
            .retain(|(chat, _)| !ids.contains(chat));
        let open_gone = ids.contains(&self.ivars().current.get());
        let next = self.ivars().chats.borrow().first().map(|chat| chat.id);
        match next {
            None => {
                self.reload_sidebar();
                self.new_chat_now();
            }
            Some(next) if open_gone => {
                self.show_chat(next);
                self.reload_sidebar();
            }
            Some(_) => self.reload_sidebar(),
        }
    }

    fn views(&self) -> &Views {
        self.ivars()
            .views
            .get()
            .expect("the window is built at launch")
    }

    /// The workspace folder, with the home folder shown as "~" the way
    /// Finder and the shell do.
    /// The working folder's own name, short enough for the message box.
    /// The full path is in the button's tooltip.
    fn folder_name(&self) -> String {
        match &*self.ivars().workspace.borrow() {
            Some(folder) => project_name(folder),
            None => "Open folder".into(),
        }
    }

    /// The working folder's full path, with the home folder as `~`.
    fn folder_path(&self) -> Option<String> {
        let folder = self
            .ivars()
            .workspace
            .borrow()
            .as_ref()?
            .display()
            .to_string();
        Some(match std::env::var("HOME") {
            Ok(home) if folder.starts_with(&home) => folder.replacen(&home, "~", 1),
            _ => folder,
        })
    }

    fn folder_tip(&self) -> String {
        match self.folder_path() {
            Some(path) => format!("Gerb works in {path}. Click to change it."),
            None => "This chat has no folder. Pick one to let Gerb work on its files.".into(),
        }
    }

    fn build_window(&self) {
        crate::settings::apply_look(self.mtm());
        let mtm = self.mtm();
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(980.0, 680.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // Needed for windows created in code rather than by a window controller.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        window.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
        window.setTitle(ns_string!("Gerb"));
        // Let the content run under a see-through title bar, so the sidebar
        // reaches the top of the window like in other modern Mac apps. The
        // empty toolbar makes the title bar taller.
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setToolbar(Some(&NSToolbar::new(mtm)));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setContentMinSize(NSSize::new(680.0, 420.0));
        window.setBackgroundColor(Some(&crate::orb::window_color()));
        let content = window.contentView().unwrap();

        // ---- Sidebar: translucent, with a New Chat button and the chat list.
        let sidebar = NSVisualEffectView::new(mtm);
        sidebar.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        add(&content, &sidebar);
        // A flat color over the frosted glass, a step apart from the chat,
        // as in Codex.
        let flat = NSBox::new(mtm);
        flat.setBoxType(NSBoxType::Custom);
        flat.setTitlePosition(NSTitlePosition::NoTitle);
        flat.setBorderWidth(0.0);
        flat.setFillColor(&crate::orb::sidebar_color());
        add(&sidebar, &flat);
        pin_x(&flat, &sidebar, 0.0);
        pin_y(&flat, &sidebar, 0.0);
        pin_y(&sidebar, &content, 0.0);
        sidebar
            .leadingAnchor()
            .constraintEqualToAnchor(&content.leadingAnchor())
            .setActive(true);
        sidebar
            .widthAnchor()
            .constraintEqualToConstant(SIDEBAR_WIDTH)
            .setActive(true);

        // Search first, then New, then Projects.
        let search = NSSearchField::new(mtm);
        search.setPlaceholderString(Some(ns_string!("Search chats")));
        search.setFont(Some(&NSFont::systemFontOfSize(12.5)));
        search.setControlSize(NSControlSize::Regular);
        // The system focus ring stays, so a keyboard user can see where
        // typing goes.
        unsafe { search.setDelegate(Some(ProtocolObject::from_ref(self))) };
        add(&sidebar, &search);
        pin_x(&search, &sidebar, 12.0);
        search
            .topAnchor()
            .constraintEqualToAnchor_constant(&sidebar.topAnchor(), TITLE_BAR + 2.0)
            .setActive(true);

        let new_chat = symbol_button(mtm, "square.and.pencil", " New", self, sel!(newChat:));
        new_chat.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        new_chat.setAccessibilityLabel(Some(ns_string!("New Chat")));
        add(&sidebar, &new_chat);
        new_chat
            .topAnchor()
            .constraintEqualToAnchor_constant(&search.bottomAnchor(), 12.0)
            .setActive(true);
        new_chat
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&sidebar.leadingAnchor(), 17.0)
            .setActive(true);
        let shortcut = text(
            mtm,
            "⌘N",
            &NSFont::systemFontOfSize(11.0),
            &NSColor::tertiaryLabelColor(),
        );
        shortcut.setSelectable(false);
        add(&sidebar, &shortcut);
        shortcut
            .centerYAnchor()
            .constraintEqualToAnchor(&new_chat.centerYAnchor())
            .setActive(true);
        shortcut
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&sidebar.trailingAnchor(), -20.0)
            .setActive(true);

        // A folder makes a project; chats without one are plain chats.
        let new_project = symbol_button(
            mtm,
            "folder.badge.plus",
            " Projects",
            self,
            sel!(openFolder:),
        );
        new_project.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        new_project.setToolTip(Some(ns_string!(
            "Open a folder as a project, so Gerb can work on its files"
        )));
        new_project.setAccessibilityLabel(Some(ns_string!("Projects")));
        add(&sidebar, &new_project);
        new_project
            .topAnchor()
            .constraintEqualToAnchor_constant(&new_chat.bottomAnchor(), 8.0)
            .setActive(true);
        new_project
            .leadingAnchor()
            .constraintEqualToAnchor(&new_chat.leadingAnchor())
            .setActive(true);
        let open_key = text(
            mtm,
            "⌘O",
            &NSFont::systemFontOfSize(11.0),
            &NSColor::tertiaryLabelColor(),
        );
        open_key.setSelectable(false);
        add(&sidebar, &open_key);
        open_key
            .centerYAnchor()
            .constraintEqualToAnchor(&new_project.centerYAnchor())
            .setActive(true);
        open_key
            .trailingAnchor()
            .constraintEqualToAnchor(&shortcut.trailingAnchor())
            .setActive(true);

        let table = NSTableView::new(mtm);
        let column =
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), ns_string!("chat"));
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setStyle(NSTableViewStyle::SourceList);
        table.setRowHeight(28.0);
        table.setBackgroundColor(&NSColor::clearColor());
        let side_menu = NSMenu::new(mtm);
        side_menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        unsafe { table.setMenu(Some(&side_menu)) };
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(self)));
            table.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        let table_scroll = NSScrollView::new(mtm);
        table_scroll.setDocumentView(Some(&table));
        table_scroll.setDrawsBackground(false);
        table_scroll.setHasVerticalScroller(true);
        add(&sidebar, &table_scroll);
        pin_x(&table_scroll, &sidebar, 0.0);
        table_scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&new_project.bottomAnchor(), 10.0)
            .setActive(true);
        table_scroll
            .bottomAnchor()
            .constraintEqualToAnchor(&sidebar.bottomAnchor())
            .setActive(true);

        // ---- Main pane: chat title, message column, composer.
        let main = NSView::new(mtm);
        add(&content, &main);
        pin_y(&main, &content, 0.0);
        main.leadingAnchor()
            .constraintEqualToAnchor(&sidebar.trailingAnchor())
            .setActive(true);
        main.trailingAnchor()
            .constraintEqualToAnchor(&content.trailingAnchor())
            .setActive(true);

        let title = text(
            mtm,
            NEW_CHAT,
            &NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightSemibold }),
            &NSColor::labelColor(),
        );
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        add(&main, &title);
        title
            .topAnchor()
            .constraintEqualToAnchor_constant(&main.topAnchor(), 18.0)
            .setActive(true);
        title
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&main.leadingAnchor(), 20.0)
            .setActive(true);

        title
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&main.trailingAnchor(), -20.0)
            .setActive(true);

        let checkpoints = crate::rewind::Checkpoints::new(mtm, &content, self);
        add(&main, &checkpoints.button);
        checkpoints
            .button
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&main.trailingAnchor(), -18.0)
            .setActive(true);
        checkpoints
            .button
            .centerYAnchor()
            .constraintEqualToAnchor(&title.centerYAnchor())
            .setActive(true);
        // The git view's button, left of the checkpoints.
        let git = symbol_button(mtm, "arrow.triangle.branch", "", self, sel!(gitView:));
        git.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        git.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        git.setHidden(true);
        add(&main, &git);
        git.trailingAnchor()
            .constraintEqualToAnchor_constant(&checkpoints.button.leadingAnchor(), -12.0)
            .setActive(true);
        git.centerYAnchor()
            .constraintEqualToAnchor(&title.centerYAnchor())
            .setActive(true);
        title
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&git.leadingAnchor(), -10.0)
            .setActive(true);

        // Composer: a rounded box holding the input, the folder, and Send.
        let composer = card(mtm, 22.0);
        composer.setFillColor(&crate::orb::composer_color());
        // A soft shadow lifts the message box off the page.
        let lift = NSShadow::new();
        lift.setShadowColor(Some(&NSColor::blackColor().colorWithAlphaComponent(0.08)));
        lift.setShadowBlurRadius(12.0);
        lift.setShadowOffset(NSSize::new(0.0, -2.0));
        composer.setShadow(Some(&lift));
        add(&main, &composer);
        column_width(&composer, &main);
        let composer_low = composer
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&main.bottomAnchor(), -18.0);
        composer_low.setActive(true);
        let composer_mid = composer
            .centerYAnchor()
            .constraintEqualToAnchor_constant(&main.centerYAnchor(), 10.0);
        // The greeting over the message box.
        let hero = text(
            mtm,
            "What can Gerb help with?",
            &NSFont::systemFontOfSize_weight(26.0, unsafe { NSFontWeightSemibold }),
            &NSColor::labelColor(),
        );
        hero.setSelectable(false);
        hero.setAlignment(NSTextAlignment::Center);
        add(&main, &hero);
        hero.centerXAnchor()
            .constraintEqualToAnchor(&composer.centerXAnchor())
            .setActive(true);
        hero.bottomAnchor()
            .constraintEqualToAnchor_constant(&composer.topAnchor(), -26.0)
            .setActive(true);
        let inside = composer.contentView().unwrap();

        let input = NSTextField::textFieldWithString(ns_string!(""), mtm);
        input.setPlaceholderString(Some(ns_string!("Message Gerb, or try /ls")));
        // Wrap onto new lines instead of scrolling sideways.
        input.setUsesSingleLineMode(false);
        input.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        if let Some(cell) = input.cell() {
            cell.setWraps(true);
            cell.setScrollable(false);
        }
        unsafe { input.setDelegate(Some(ProtocolObject::from_ref(self))) };
        let input_height = input.heightAnchor().constraintEqualToConstant(INPUT_LINE);
        input_height.setActive(true);
        input.setBezeled(false);
        input.setDrawsBackground(false);
        input.setFocusRingType(NSFocusRingType::None);
        input.setFont(Some(&NSFont::systemFontOfSize(14.0)));
        add(&inside, &input);
        pin_x(&input, &inside, 14.0);
        let input_top_plain = input
            .topAnchor()
            .constraintEqualToAnchor_constant(&inside.topAnchor(), 12.0);
        input_top_plain.setActive(true);

        // The row under the text: the folder, the model picker and the web
        // switch on the left; the hint and the send button on the right.
        let folder = symbol_button(mtm, "folder", &self.folder_name(), self, sel!(openFolder:));
        folder.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        folder.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        folder.setToolTip(Some(&NSString::from_str(&self.folder_tip())));
        folder.setHidden(self.ivars().workspace.borrow().is_none());

        // The strip along the top of the box when the chat has a folder,
        // after Hermes: the folder, its branch, and the lines changed since
        // the last commit. A plain chat has none of it.
        let strip = NSStackView::new(mtm);
        strip.setSpacing(12.0);
        let strip_branch = symbol_button(mtm, "arrow.triangle.branch", "", self, sel!(gitView:));
        strip_branch.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        strip_branch.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        strip_branch.setToolTip(Some(ns_string!("What changed since the last commit")));
        let strip_gap = NSView::new(mtm);
        strip_gap.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let strip_lines = text(
            mtm,
            "",
            &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular }),
            &NSColor::secondaryLabelColor(),
        );
        strip_lines.setSelectable(false);
        strip.addArrangedSubview(&folder);
        strip.addArrangedSubview(&strip_branch);
        strip.addArrangedSubview(&strip_gap);
        strip.addArrangedSubview(&strip_lines);
        add(&inside, &strip);
        pin_x(&strip, &inside, 12.0);
        strip
            .topAnchor()
            .constraintEqualToAnchor_constant(&inside.topAnchor(), 7.0)
            .setActive(true);
        let strip_line = NSBox::new(mtm);
        strip_line.setBoxType(NSBoxType::Custom);
        strip_line.setTitlePosition(NSTitlePosition::NoTitle);
        strip_line.setBorderWidth(0.0);
        strip_line.setFillColor(&crate::orb::line_color());
        add(&inside, &strip_line);
        pin_x(&strip_line, &inside, 0.0);
        strip_line
            .heightAnchor()
            .constraintEqualToConstant(1.0)
            .setActive(true);
        strip_line
            .topAnchor()
            .constraintEqualToAnchor_constant(&strip.bottomAnchor(), 7.0)
            .setActive(true);
        let input_top_strip = input
            .topAnchor()
            .constraintEqualToAnchor_constant(&strip_line.bottomAnchor(), 10.0);
        let strip_line: Retained<NSView> = Retained::into_super(strip_line);
        let strip_lines: Retained<NSTextField> = strip_lines;

        // Model picker. It opens over the whole window, so it is given the
        // window's content view.
        let picker = Picker::new(mtm, &content);
        let models = picker.pill.clone();

        // The switches are icons only, to keep the message box's row short;
        // their names are in the tooltip and for VoiceOver.
        let globe = symbol_button(mtm, "globe", "", self, sel!(toggleWeb:));
        globe.setAccessibilityLabel(Some(ns_string!("Search the web")));
        globe.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        globe.setToolTip(Some(ns_string!(
            "While this is on, Gerb searches the web by itself when a question \
             needs it. Searches go to DuckDuckGo. Click to turn it off."
        )));
        let on = !NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("WebSearchOff"));
        WEB_SEARCH_ON.store(on, Ordering::Relaxed);
        globe_look(&globe, on);
        crate::cli::OWN_TOOLS.store(
            !NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("BuiltInTools")),
            Ordering::Relaxed,
        );

        let compare = symbol_button(mtm, "square.split.2x1", "", self, sel!(compareMenu:));
        compare.setAccessibilityLabel(Some(ns_string!("Talk it over")));
        compare.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        compare.setToolTip(Some(ns_string!(
            "Talk it over with a second model: one answers, the other checks it and \
             pushes back. Click to pick the model."
        )));
        globe_look(&compare, false);

        // One "+" for what can go with a message: files and photos, or a
        // folder to work in. A chat needs neither, as in ChatGPT and Claude.
        let clip = symbol_button(mtm, "plus", "", self, sel!(addMenu:));
        clip.setAccessibilityLabel(Some(ns_string!("Add files or a folder")));
        clip.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        // An icon this small still gets a click area of a normal control.
        for side in [clip.widthAnchor(), clip.heightAnchor()] {
            side.constraintGreaterThanOrEqualToConstant(24.0)
                .setActive(true);
        }
        clip.setToolTip(Some(ns_string!(
            "Add files or photos, or pick a folder for Gerb to work in. \
             You can also drop files on the window."
        )));
        let chips = NSStackView::new(mtm);
        chips.setSpacing(4.0);

        let hint = Hint::new(mtm);
        let this = self.retain();
        let send = SendButton::new(mtm, move |press| this.pressed(press));
        send.setToolTip(Some(ns_string!(
            "Send. Hold to make Gerb think harder, or press ⌘Return to think and ⇧⌘Return to think deeply."
        )));

        // An empty view that soaks up the spare room in the middle.
        let gap = NSView::new(mtm);
        gap.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let bar = NSStackView::new(mtm);
        bar.setSpacing(8.0);
        let meter = crate::context::Meter::new(mtm, &content);
        let plan_use = text(
            mtm,
            "",
            &NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular }),
            &NSColor::secondaryLabelColor(),
        );
        plan_use.setSelectable(false);
        plan_use.setHidden(true);
        // What the message goes with on the left (folder, files, compare),
        // who answers it on the right, next to Send. Web search has no
        // button: it is a tool the model uses when a question needs it,
        // and Settings can turn it off.
        let parts: [&NSView; 9] = [
            &clip,
            &compare,
            &chips,
            &gap,
            &hint,
            &models,
            &plan_use,
            &meter.ring,
            &send,
        ];
        for part in parts {
            bar.addArrangedSubview(part);
        }
        add(&inside, &bar);
        pin_x(&bar, &inside, 10.0);
        bar.topAnchor()
            .constraintEqualToAnchor_constant(&input.bottomAnchor(), 10.0)
            .setActive(true);
        bar.bottomAnchor()
            .constraintEqualToAnchor_constant(&inside.bottomAnchor(), -8.0)
            .setActive(true);

        // Transcript: a scroll view whose document is a stack of message rows.
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        add(&main, &scroll);
        pin_x(&scroll, &main, 0.0);
        scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&main.topAnchor(), TITLE_BAR)
            .setActive(true);
        scroll
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&composer.topAnchor(), -12.0)
            .setActive(true);

        let document: Retained<FlippedView> =
            unsafe { msg_send![super(FlippedView::alloc(mtm).set_ivars(())), init] };
        document.setTranslatesAutoresizingMaskIntoConstraints(false);
        scroll.setDocumentView(Some(&document));
        let clip = scroll.contentView();
        pin_x(&document, &clip, 0.0);
        document
            .topAnchor()
            .constraintEqualToAnchor(&clip.topAnchor())
            .setActive(true);

        let rows = NSStackView::new(mtm);
        rows.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        rows.setAlignment(NSLayoutAttribute::Leading);
        rows.setSpacing(14.0);
        add(&document, &rows);
        column_width(&rows, &document);
        rows.topAnchor()
            .constraintEqualToAnchor_constant(&document.topAnchor(), 12.0)
            .setActive(true);
        rows.bottomAnchor()
            .constraintEqualToAnchor_constant(&document.bottomAnchor(), -12.0)
            .setActive(true);

        // Status line: what the agent is doing right now. It is put under
        // the newest message while a turn runs.
        let status = StatusLine::new(mtm);

        // Toasts: short notes in the top right corner, over everything.
        let toaster = crate::toaster::Toaster::new(mtm, &content);

        window.center();
        // Remembers the window's size and position between launches.
        window.setFrameAutosaveName(ns_string!("GerbWindow"));
        window.makeKeyAndOrderFront(None);
        window.makeFirstResponder(Some(&input));

        let _ = self.ivars().views.set(Views {
            window,
            table,
            title,
            document,
            rows,
            input,
            input_height,
            globe,
            compare,
            send,
            hint,
            picker,
            meter,
            checkpoints,
            status,
            toaster,
            folder,
            search,
            chips,
            git,
            composer_low,
            composer_mid,
            hero,
            plan_use,
            strip: Retained::into_super(strip),
            strip_line,
            strip_branch,
            strip_lines,
            input_top_plain,
            input_top_strip,
        });
        // GERB_SMOKE: started by scripts/check.sh to prove a new build opens
        // its window; it quits by itself a moment later.
        if std::env::var_os("GERB_SMOKE").is_some() {
            let mtm = self.mtm();
            after(3.0, move || {
                NSApplication::sharedApplication(mtm).terminate(None)
            });
        }
        // Talk it over as it was left: on with its model, or off.
        let on = NSUserDefaults::standardUserDefaults().boolForKey(ns_string!("CompareOn"));
        let with = on
            .then(|| {
                let views = self.views();
                let partners = partners(&views.picker);
                remembered_compare()
                    .filter(|i| partners.contains(i))
                    .or_else(|| {
                        partners
                            .iter()
                            .copied()
                            .find(|&i| views.picker.other_maker(i))
                    })
                    .or_else(|| partners.first().copied())
            })
            .flatten();
        self.set_compare(with);
        self.refresh_git();
    }

    /// Starts a fresh chat, unless the current one is still unused.
    fn new_chat_now(&self) {
        // An unused chat at the top is reused, moved to the current folder.
        let unused = {
            let mut chats = self.ivars().chats.borrow_mut();
            match chats.first_mut() {
                Some(chat) if !chat.started => {
                    chat.folder = self.ivars().workspace.borrow().clone();
                    Some(chat.id)
                }
                _ => None,
            }
        };
        let id = unused.unwrap_or_else(|| {
            let id = self.ivars().next_id.replace(self.ivars().next_id.get() + 1);
            let chat = Chat {
                id,
                title: NEW_CHAT.into(),
                started: false,
                folder: self.ivars().workspace.borrow().clone(),
                rows: self.greeting(),
                last_tool: Vec::new(),
                waiting: Vec::new(),
                activity: None,
                context: None,
                model: None,
                tag: None,
                plan: None,
                history: Default::default(),
                turn_rows: Vec::new(),
            };
            self.ivars().chats.borrow_mut().insert(0, chat);
            id
        });
        self.show_chat(id);
        self.reload_sidebar();
        self.views()
            .window
            .makeFirstResponder(Some(&self.views().input));
    }

    /// Draws the chats saved last time, finished: their messages, replies
    /// with their actions, and tool cards with their output.
    fn restore_chats(&self) {
        let mtm = self.mtm();
        let saved = std::mem::take(&mut *self.ivars().restore.borrow_mut());
        for chat in saved {
            let mut rows: Vec<Retained<NSView>> = Vec::new();
            let mut cards: Vec<(String, Retained<NSStackView>)> = Vec::new();
            let mut prompt = String::new();
            let mut turn_rows = Vec::new();
            // Each turn's plan, rebuilt from its to-do tool calls.
            let mut plan: Option<(Retained<crate::plan::PlanCard>, crate::agent::PlanTracker)> =
                None;
            let end_plan = |plan: &mut Option<(
                Retained<crate::plan::PlanCard>,
                crate::agent::PlanTracker,
            )>| {
                if let Some((card, tracker)) = plan.take() {
                    card.set_steps(&tracker.steps);
                    card.finish(0);
                }
            };
            for message in &chat.messages {
                for block in &message.blocks {
                    match block {
                        Block::Text(words)
                            if message.role == Role::User
                                && crate::discuss::parse(words).is_some() =>
                        {
                            let (name, asked) = crate::discuss::parse(words).unwrap_or_default();
                            let logo = crate::picker::entries()
                                .iter()
                                .find(|e| e.name == name)
                                .map(|e| e.icon.clone())
                                .unwrap_or_default();
                            rows.push(speaker_row(mtm, &logo, name, &crate::discuss::role(asked)));
                        }
                        Block::Text(words) if message.role == Role::User => {
                            end_plan(&mut plan);
                            turn_rows.push(rows.len());
                            prompt = words.clone();
                            rows.push(user_row(mtm, words));
                        }
                        Block::Text(words) if !words.trim().is_empty() => {
                            let wiring = self.wiring();
                            let mut reply = Reply::new(mtm, words, (prompt.clone(), Effort::Quick));
                            reply.finish(&wiring);
                            let index = self.ivars().replies.borrow().len();
                            reply.show_actions(&wiring, index);
                            rows.push(Retained::into_super(reply.row.clone()));
                            self.ivars().replies.borrow_mut().push(reply);
                        }
                        Block::Text(_) => {}
                        Block::ToolUse { name, input, .. }
                            if crate::agent::PlanTracker::is_plan_tool(name) =>
                        {
                            let (_, tracker) = plan.get_or_insert_with(|| {
                                let card = crate::plan::PlanCard::new(mtm, &prompt);
                                rows.push(Retained::into_super(card.clone()));
                                (card, crate::agent::PlanTracker::default())
                            });
                            tracker.apply(name, input);
                        }
                        Block::ToolUse { id, name, input } => {
                            let (card, list) = tool_card(mtm, &crate::tools::describe(name, input));
                            cards.push((id.clone(), list));
                            rows.push(card);
                        }
                        Block::ToolResult {
                            id,
                            content,
                            is_error,
                        } => {
                            let Some((_, list)) = cards.iter().find(|(card, _)| card == id) else {
                                continue;
                            };
                            let denied = content == "Denied by the user.";
                            if !denied {
                                self.add_copy_button(list, content);
                            }
                            let color = if *is_error {
                                NSColor::systemRedColor()
                            } else {
                                NSColor::secondaryLabelColor()
                            };
                            let words = if denied {
                                "Denied".to_string()
                            } else {
                                first_lines(content, MAX_OUTPUT_LINES)
                            };
                            list.addArrangedSubview(&text(mtm, &words, &mono(11.5), &color));
                        }
                    }
                }
            }
            end_plan(&mut plan);
            self.ivars().chats.borrow_mut().push(Chat {
                id: chat.id,
                title: chat.title,
                started: true,
                folder: chat.folder,
                rows,
                last_tool: Vec::new(),
                waiting: Vec::new(),
                activity: None,
                context: chat.context,
                model: chat.model,
                tag: None,
                plan: None,
                history: chat.checkpoints,
                turn_rows,
            });
        }
        self.reload_sidebar();
    }

    /// What an unused chat shows in its transcript: nothing. The greeting
    /// sits over the message box instead; see
    /// `place_composer`.
    fn greeting(&self) -> Vec<Retained<NSView>> {
        Vec::new()
    }

    /// The usage beside the message box, for the picked model's plan: one
    /// place, updated after every reply, and said as a total for the week
    /// so it doesn't read as what one reply cost.
    fn show_plan_use(&self) {
        let views = self.views();
        let plan = views
            .picker
            .chosen()
            .as_deref()
            .and_then(crate::cli::plan_model)
            .map(|(agent, _)| match agent {
                crate::cli::Agent::Claude => "Claude",
                crate::cli::Agent::Codex => "ChatGPT",
            });
        let limit = plan.and_then(|p| self.ivars().limits.borrow().get(p).cloned());
        // Only when it matters: past the warning mark, as the apps do.
        let Some(limit) = limit.filter(|l| l.percent >= crate::limits::WARN_AT) else {
            views.plan_use.setHidden(true);
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let period = match limit.window.as_str() {
            "weekly" => "Week".to_string(),
            "5-hour" => "5 h".to_string(),
            other => other.to_string(),
        };
        views.plan_use.setStringValue(&NSString::from_str(&format!(
            "{period}: {:.0}% used",
            limit.percent.clamp(0.0, 100.0)
        )));
        let resets = limit.resets(now);
        views.plan_use.setToolTip(Some(&NSString::from_str(&format!(
            "Your {plan} plan: {:.0}% of its {} limit is used so far, by everything you do with {plan}, not just Gerb.{}",
            limit.percent,
            limit.window,
            if resets.is_empty() { String::new() } else { format!(" It {resets}.") },
            plan = limit.plan,
        ))));
        views.plan_use.setHidden(false);
    }

    /// The plan the chat's model belongs to, as its agent last reported it.
    fn plan_limit(&self, chat: u64) -> Option<crate::limits::PlanLimit> {
        let model = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .find(|c| c.id == chat)
            .and_then(|c| c.model.clone())?;
        let plan = match crate::cli::plan_model(&model)?.0 {
            crate::cli::Agent::Claude => "Claude",
            crate::cli::Agent::Codex => "ChatGPT",
        };
        self.ivars().limits.borrow().get(plan).cloned()
    }

    /// A row under a turn near the plan's limit: how much is used, when it
    /// resets, and a button to go on with a model from another plan.
    fn warn_limit(&self, chat: u64, limit: &crate::limits::PlanLimit) {
        let mtm = self.mtm();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let resets = limit.resets(now);
        let words = if resets.is_empty() {
            format!("You've used {}.", limit.short())
        } else {
            format!("You've used {}; it {resets}.", limit.short())
        };
        let row = NSStackView::new(mtm);
        row.setSpacing(10.0);
        let label = text(
            mtm,
            &words,
            &NSFont::systemFontOfSize(12.5),
            &NSColor::secondaryLabelColor(),
        );
        row.addArrangedSubview(&label);
        let other = self.views().picker.alternative().filter(|&i| {
            let entry = &crate::picker::entries()[i];
            let plan = entry
                .model
                .as_deref()
                .and_then(crate::cli::plan_model)
                .map(|p| p.0);
            let theirs = match limit.plan {
                "Claude" => Some(crate::cli::Agent::Claude),
                _ => Some(crate::cli::Agent::Codex),
            };
            plan != theirs
        });
        if let Some(other) = other {
            let name = &crate::picker::entries()[other].name;
            let button = symbol_button(
                mtm,
                "arrow.triangle.swap",
                &format!(" Continue with {name}"),
                self,
                sel!(handOff:),
            );
            button.setTag(other as isize);
            row.addArrangedSubview(&button);
        }
        self.add_row(chat, Retained::into_super(row));
    }

    /// Puts the message box in the middle of an empty chat, under the
    /// greeting, or at the bottom of one with messages.
    fn place_composer(&self, empty: bool) {
        let views = self.views();
        views.composer_low.setActive(!empty);
        views.composer_mid.setActive(empty);
        views.hero.setHidden(!empty);
    }

    /// The context ring and card show the open chat's numbers.
    fn show_context(&self) {
        let views = self.views();
        let id = self.ivars().current.get();
        let (usage, model, tag) = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .find(|chat| chat.id == id)
            .map(|chat| (chat.context.clone(), chat.model.clone(), chat.tag.clone()))
            .unwrap_or((None, None, None));
        let (tag_id, logo) = tag.unwrap_or_else(|| views.picker.chosen_tag());
        views.meter.set_model(&tag_id, &logo);
        // Compacting asked Claude Code to shorten a saved session; Gerb's
        // sessions aren't saved any more (so they stay out of Claude Code's
        // lists), and a running Claude Code compacts on its own.
        let _ = model;
        views.meter.set_can_compact(false);
        views.meter.set_usage(usage);
    }

    /// The checkpoints card shows the open chat's turns, and the rows of
    /// turns a rewind left behind fade back.
    fn show_checkpoints(&self) {
        let views = self.views();
        let id = self.ivars().current.get();
        let chats = self.ivars().chats.borrow();
        let Some(chat) = chats.iter().find(|c| c.id == id) else {
            return;
        };
        views.checkpoints.set_history(&chat.history, &chat.title);
        views
            .checkpoints
            .set_busy(self.ivars().running.get() == Some(id));
        // Only when every turn has its checkpoint do rows and turns line up.
        if chat.turn_rows.len() != chat.history.list.len() {
            return;
        }
        let path = chat.history.path_to(chat.history.head);
        for (turn, start) in chat.turn_rows.iter().enumerate() {
            let end = chat
                .turn_rows
                .get(turn + 1)
                .copied()
                .unwrap_or(chat.rows.len());
            let alpha = if path.contains(&turn) { 1.0 } else { 0.4 };
            for row in chat.rows.iter().take(end).skip(*start) {
                row.setAlphaValue(alpha);
            }
        }
    }

    /// The context card asked for a compact or a new chat.
    fn meter_asked(&self, request: crate::context::Request) {
        match request {
            crate::context::Request::NewChat => self.new_chat_now(),
            crate::context::Request::Compact => {
                let chat = self.ivars().current.get();
                let model = self
                    .ivars()
                    .chats
                    .borrow()
                    .iter()
                    .find(|c| c.id == chat)
                    .and_then(|c| c.model.clone())
                    .or_else(|| self.views().picker.chosen());
                let _ = self
                    .ivars()
                    .session
                    .commands
                    .send(Command::Compact { chat, model });
                self.ivars().inline.set(Some(chat));
            }
        }
    }

    /// Swaps the message column over to the given chat.
    fn show_chat(&self, id: u64) {
        let views = self.views();
        self.ivars().current.set(id);
        self.focus(id);
        for old in views.rows.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        let (title, rows, folder, model) = {
            let chats = self.ivars().chats.borrow();
            let Some(chat) = chats.iter().find(|chat| chat.id == id) else {
                return;
            };
            (
                chat.title.clone(),
                chat.rows.clone(),
                chat.folder.clone(),
                chat.model.clone(),
            )
        };
        // Each chat keeps the model it was talking to: opening it picks
        // that model again. A new chat keeps whatever is picked now.
        if let Some(model) = model {
            let entry = crate::picker::entries()
                .iter()
                .position(|e| e.model.as_deref() == Some(model.as_str()));
            if let Some(entry) = entry {
                if views.picker.chosen().as_deref() != Some(model.as_str()) {
                    views.picker.choose_entry(entry);
                    self.sync_effort();
                }
            }
        }
        let started = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .any(|chat| chat.id == id && chat.started);
        // The message box shows the folder of the chat that is open.
        *self.ivars().workspace.borrow_mut() = folder;
        views
            .folder
            .setTitle(&NSString::from_str(&self.folder_name()));
        // The folder shows only when the chat has one; "+" picks one.
        views
            .folder
            .setHidden(self.ivars().workspace.borrow().is_none());
        views
            .folder
            .setToolTip(Some(&NSString::from_str(&self.folder_tip())));
        self.refresh_git();
        for (chat, _, cell) in self.ivars().row_trash.borrow().iter() {
            cell.set_pinned(*chat == id && started);
        }
        views.title.setStringValue(&NSString::from_str(&title));
        self.place_composer(!started);
        self.show_context();
        self.show_checkpoints();
        for row in &rows {
            self.show_row(row);
        }
        self.place_status();
    }

    /// Puts one row at the bottom of the visible column and scrolls to it.
    fn show_row(&self, row: &NSView) {
        let views = self.views();
        views.rows.addArrangedSubview(row);
        row.widthAnchor()
            .constraintEqualToAnchor(&views.rows.widthAnchor())
            .setActive(true);
        self.scroll_to_bottom();
    }

    fn scroll_to_bottom(&self) {
        let document = &self.views().document;
        document.layoutSubtreeIfNeeded();
        document.scrollPoint(NSPoint::new(0.0, document.frame().size.height));
    }

    /// Keeps the status line under the newest row of the chat that is
    /// running, and off screen otherwise.
    fn place_status(&self) {
        let views = self.views();
        views.status.row.removeFromSuperview();
        let running = self.ivars().running.get();
        if running.is_some() && running == Some(self.ivars().current.get()) {
            views.rows.addArrangedSubview(&views.status.row);
            self.scroll_to_bottom();
        }
    }

    fn set_status(&self, kind: Kind, label: &str, detail: &str) {
        *self.ivars().status_now.borrow_mut() = (kind, label.to_string(), detail.to_string());
        // Another chat's turn doesn't write over the open chat's line.
        if self.ivars().loaded.get() == self.ivars().current.get() {
            self.views().status.set(kind, label, detail);
        }
    }

    /// The send button's look: Stop while the loaded turn runs.
    fn set_send_running(&self, effort: Option<Effort>) {
        self.ivars().send_effort.set(effort);
        if self.ivars().loaded.get() == self.ivars().current.get() {
            self.views().send.set_running(effort);
        }
    }

    /// Loads `chat`'s turn into the window's per-turn fields, keeping the
    /// loaded one's aside. When it is the open chat, the send button, the
    /// status line and the checkpoints card show its state again.
    fn focus(&self, chat: u64) {
        let ivars = self.ivars();
        if ivars.loaded.get() == chat {
            return;
        }
        {
            let out = TurnState {
                running: ivars.running.take(),
                started_at: ivars.started_at.take(),
                animating: ivars.animating.take(),
                live: ivars.live.take(),
                thinking: ivars.thinking.take(),
                thinking_since: ivars.thinking_since.take(),
                turn_reply: ivars.turn_reply.take(),
                stopped_turn: ivars.stopped_turn.take(),
                spent: ivars.spent.take(),
                pending: ivars.pending.take(),
                last_prompt: ivars.last_prompt.take(),
                status: Some(ivars.status_now.replace((
                    Kind::Thinking,
                    String::new(),
                    String::new(),
                ))),
                send_effort: ivars.send_effort.take(),
                discussing: ivars.discussing.take(),
            };
            let back = ivars.turns.borrow_mut().remove(&chat).unwrap_or_default();
            ivars.turns.borrow_mut().insert(ivars.loaded.get(), out);
            ivars.running.set(back.running);
            ivars.started_at.set(back.started_at);
            ivars.animating.set(back.animating);
            ivars.live.set(back.live);
            *ivars.thinking.borrow_mut() = back.thinking;
            ivars.thinking_since.set(back.thinking_since);
            ivars.turn_reply.set(back.turn_reply);
            ivars.stopped_turn.set(back.stopped_turn);
            ivars.spent.set(back.spent);
            *ivars.pending.borrow_mut() = back.pending;
            *ivars.last_prompt.borrow_mut() = back.last_prompt;
            *ivars.status_now.borrow_mut() =
                back.status
                    .unwrap_or((Kind::Thinking, String::new(), String::new()));
            ivars.send_effort.set(back.send_effort);
            ivars.discussing.set(back.discussing);
            ivars.loaded.set(chat);
        }
        if chat == ivars.current.get() {
            let views = self.views();
            views.send.set_running(ivars.send_effort.get());
            let (kind, label, detail) = ivars.status_now.borrow().clone();
            if !label.is_empty() {
                views.status.set(kind, &label, &detail);
            }
            views
                .checkpoints
                .set_busy(ivars.running.get() == Some(chat));
            self.place_status();
        }
    }

    /// The send button was pressed and let go, or pressed while Gerb works.
    fn pressed(&self, press: Press) {
        match press {
            Press::Send(effort) => self.send_input(effort),
            Press::Stop => {
                self.ivars().session.stop(self.ivars().loaded.get());
                // A tool waiting for approval is denied, so the turn can end.
                self.decide(false, false);
                // A reply still being revealed stops where it is.
                if self.reply_moving() {
                    self.ivars().stopped_turn.set(true);
                    let wiring = self.wiring();
                    let index = self.ivars().animating.get().unwrap_or_default();
                    if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                        reply.stop(&wiring);
                    }
                }
            }
        }
    }

    /// Return works like the send button: tap it to send, hold it to charge.
    /// This watches key presses before the message box sees them, because a
    /// text field only hears about Return going down, never coming up.
    fn watch_return_key(&self) {
        let this = self.retain();
        let watcher = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            if this.return_key(unsafe { event.as_ref() }) {
                std::ptr::null_mut() // handled here; the text field never sees it
            } else {
                event.as_ptr()
            }
        });
        let keys = NSEventMask::KeyDown | NSEventMask::KeyUp;
        // The watcher lives as long as the app, so it is never removed.
        let handle =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(keys, &watcher) };
        std::mem::forget(handle);
    }

    /// Returns true when the key press was used up here.
    fn return_key(&self, event: &NSEvent) -> bool {
        let views = self.views();
        let down = event.r#type() == NSEventType::KeyDown;
        const ESCAPE: u16 = 53;
        const RETURN: u16 = 36;
        const ENTER: u16 = 76;
        const F8: u16 = 100;
        // F8 moves focus to the newest toast and fans the stack out.
        if event.keyCode() == F8 {
            if down {
                views.toaster.focus();
            }
            return true;
        }
        // While the model list is open, it gets the arrow keys, Return,
        // Escape and Tab; letters go on to its search field.
        if views.picker.is_open() {
            let code = event.keyCode();
            return if down {
                views.picker.key(code)
            } else {
                matches!(code, 126 | 125 | 115 | 119 | 36 | 76 | 53 | 48)
            };
        }
        // While a tool waits for approval, Return approves and Escape denies.
        if self.ivars().pending.borrow().is_some() {
            match event.keyCode() {
                RETURN | ENTER => {
                    if down && !event.isARepeat() {
                        self.decide(true, false);
                    }
                    return true;
                }
                ESCAPE => {
                    if down {
                        self.decide(false, false);
                    }
                    return true;
                }
                _ => {}
            }
        }
        match event.keyCode() {
            ESCAPE if down => {
                // Escape cancels a held press, or stops Gerb while it works.
                if views.send.cancel() {
                    return true;
                }
                let working = self.ivars().running.get().is_some();
                if working {
                    self.pressed(Press::Stop);
                }
                working
            }
            RETURN | ENTER if views.input.currentEditor().is_some() => {
                let flags = event.modifierFlags();
                // Shortcuts for the efforts, for people who would rather not
                // hold a key: Command+Return thinks, add Shift to think deeply.
                if flags.contains(NSEventModifierFlags::Command) {
                    // While a turn runs, Command+Return steers: the turn
                    // stops and this message goes right away.
                    if down && self.ivars().running.get().is_some() {
                        self.queue_input(Effort::Quick, true);
                        return true;
                    }
                    if down && self.ivars().running.get().is_none() {
                        let deeply = flags.contains(NSEventModifierFlags::Shift);
                        self.send_input(if deeply {
                            Effort::ThinkDeeply
                        } else {
                            Effort::Think
                        });
                    }
                    return true;
                }
                if flags.contains(NSEventModifierFlags::Shift)
                    || flags.contains(NSEventModifierFlags::Option)
                {
                    return false; // a new line; see `do_command`
                }
                if self.ivars().running.get().is_some() {
                    // While Gerb works, Return queues the message.
                    if down && !event.isARepeat() {
                        self.queue_input(Effort::Quick, false);
                    }
                    return true;
                }
                if !down {
                    views.send.release();
                } else if !event.isARepeat() {
                    views.send.press();
                }
                true
            }
            _ => false,
        }
    }

    /// Moves the send button and hint on, and changes the empty box's hint
    /// text every few seconds.
    fn tick_prompt(&self) {
        let views = self.views();
        views.send.animate();
        // While held: the effort being charged. While working: the one picked.
        views
            .hint
            .show(views.send.charging().or(views.send.running()));
        let pick = (crate::status::now() / 4.0) as usize % PLACEHOLDERS.len();
        let wanted = PLACEHOLDERS[pick];
        let shown = views.input.placeholderString().map(|p| p.to_string());
        if shown.as_deref() != Some(wanted) {
            views
                .input
                .setPlaceholderString(Some(&NSString::from_str(wanted)));
        }
    }

    /// The sent words rise out of the box and fade, toward the chat above.
    fn float_away(&self, typed: &str) {
        let views = self.views();
        if crate::status::reduce_motion() {
            return;
        }
        let Some(content) = views.window.contentView() else {
            return;
        };
        let frame = views
            .input
            .convertRect_toView(views.input.bounds(), Some(&content));
        let ghost = NSTextField::wrappingLabelWithString(&NSString::from_str(typed), self.mtm());
        ghost.setFont(views.input.font().as_deref());
        ghost.setTranslatesAutoresizingMaskIntoConstraints(true);
        ghost.setFrame(frame);
        content.addSubview(&ghost);
        let higher = NSPoint::new(frame.origin.x, frame.origin.y + 30.0);
        ghost.animator().setFrameOrigin(higher);
        ghost.animator().setAlphaValue(0.0);
        after(0.4, move || ghost.removeFromSuperview());
    }

    /// Makes the message box as tall as its text, up to a few lines.
    fn fit_input(&self) {
        let views = self.views();
        let Some(cell) = views.input.cell() else {
            return;
        };
        cell.setStringValue(&views.input.stringValue()); // what is typed so far
        let room = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(views.input.frame().size.width, 10_000.0),
        );
        let height = cell
            .cellSizeForBounds(room)
            .height
            .clamp(INPUT_LINE, INPUT_MAX_HEIGHT);
        if height != views.input_height.constant() {
            // `animator` makes the box ease to its new height.
            views.input_height.animator().setConstant(height);
        }
        let typed = views.input.stringValue().to_string();
        views.send.set_enabled(!typed.trim().is_empty());
    }

    fn wiring(&self) -> Wiring<'_> {
        Wiring {
            mtm: self.mtm(),
            target: self,
            code_labels: &self.ivars().code_labels,
            pictures: &self.ivars().pictures,
        }
    }

    /// Whether a reply is still showing its words.
    /// True while a reply is still being shown and all its words are here.
    /// Events wait until it is done, so the next card comes after it. While
    /// the model is still writing, events must flow, because they bring the
    /// words.
    fn revealing(&self) -> bool {
        let replies = self.ivars().replies.borrow();
        self.ivars()
            .animating
            .get()
            .and_then(|i| replies.get(i))
            .is_some_and(|reply| reply.is_streaming() && !reply.waiting_for_words())
    }

    /// True while a reply is on its way to the screen, from the model or
    /// from the reveal.
    fn reply_moving(&self) -> bool {
        let replies = self.ivars().replies.borrow();
        self.ivars()
            .animating
            .get()
            .and_then(|i| replies.get(i))
            .is_some_and(|reply| reply.is_streaming())
    }

    /// Streaming: a reply is shown a few words at a time. Today the whole
    /// reply is already here and only the reveal is gradual. When a real
    /// model streams, its words will be added as they arrive and this same
    /// code shows them.
    fn stream_more(&self) {
        let Some(index) = self.ivars().animating.get() else {
            return;
        };
        let wiring = self.wiring();
        let moving = match self.ivars().replies.borrow_mut().get_mut(index) {
            Some(reply) => reply.advance(&wiring),
            None => false,
        };
        if !moving {
            self.ivars().animating.set(None);
        }
        self.scroll_to_bottom();
    }

    /// Shows the rest of the reply being revealed, at once.
    fn finish_reveal(&self) {
        if let Some(index) = self.ivars().animating.take() {
            let wiring = self.wiring();
            if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                reply.finish(&wiring);
            }
        }
    }

    /// Turns the Retry icon while its new answer is on the way.
    fn spin_retry(&self) {
        let Some(index) = self.ivars().spinning.get() else {
            return;
        };
        let replies = self.ivars().replies.borrow();
        if let Some(actions) = replies.get(index).and_then(|r| r.actions.as_ref()) {
            let turning = !reduce_motion() && self.ivars().running.get().is_some();
            let angle = if turning {
                -(now() * 360.0).rem_euclid(360.0)
            } else {
                0.0
            };
            actions
                .retry
                .setImage(Some(&turned("arrow.clockwise", 12.0, angle)));
            if !turning {
                self.ivars().spinning.set(None);
            }
        }
    }

    /// Moves the status animations on and updates the timer.
    fn refresh_status(&self) {
        if let Some(started) = self.ivars().started_at.get() {
            self.views().status.tick(started.elapsed().as_secs());
        }
        self.ivars()
            .fresh_icons
            .borrow_mut()
            .retain(|icon| icon.animate());
    }

    /// Shows a short note over the transcript for about two seconds.
    fn toast(&self, message: &str) {
        self.views()
            .toaster
            .show(crate::toaster::Kind::Plain, message, "", None);
    }

    /// Turns Compare on with another model, or off; the button says which,
    /// and its right-click menu lists the models it could use.
    fn set_compare(&self, with: Option<usize>) {
        let mtm = self.mtm();
        let views = self.views();
        self.ivars().compare_with.set(with);
        NSUserDefaults::standardUserDefaults()
            .setBool_forKey(with.is_some(), ns_string!("CompareOn"));
        let entries = crate::picker::entries();
        let title = match with {
            Some(i) => format!(" Talk with {}", entries[i].name),
            None => String::new(),
        };
        views.compare.setTitle(&NSString::from_str(&title));
        match with {
            Some(_) => globe_look(&views.compare, true),
            None => globe_look(&views.compare, false),
        }
        // The menu a click on the button opens: which model talks it over
        // with the picked one (other makers first, for other eyes), and off.
        let menu = NSMenu::new(mtm);
        let heading = |words: &str| {
            let item = menu_item(mtm, words, None, "");
            item.setEnabled(false);
            item
        };
        menu.addItem(&heading("Work with"));
        // The other maker's models come first.
        let mut others = partners(&views.picker);
        others.sort_by_key(|&i| !views.picker.other_maker(i));
        for i in others {
            let item = menu_item(mtm, &entries[i].name, Some(sel!(chooseCompare:)), "");
            item.setTag(i as isize);
            if with == Some(i) {
                item.setState(NSControlStateValueOn);
            }
            menu.addItem(&item);
        }
        if with.is_some() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            menu.addItem(&menu_item(
                mtm,
                "Just one model",
                Some(sel!(compareOff:)),
                "",
            ));
        }
        // SAFETY: the menu is a fresh NSMenu that the button keeps.
        unsafe { views.compare.setMenu(Some(&menu)) };
    }

    /// Closes the reply being written, as the end of a turn would, so the
    /// next words start a new one.
    fn end_reply(&self) {
        if let Some(index) = self.ivars().live.take() {
            if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                reply.close();
            }
        }
        if let Some(index) = self.ivars().turn_reply.take() {
            let wiring = self.wiring();
            if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                reply.show_actions(&wiring, index);
            }
        }
    }

    /// Whether the person is looking at Gerb right now.
    fn in_front(&self) -> bool {
        NSApplication::sharedApplication(self.mtm()).isActive()
    }

    /// A turn ended in a chat the person isn't looking at: a toast if Gerb
    /// is in front, a macOS notification if not.
    fn tell_finished(&self, chat: u64, ok: bool, words: &str) {
        let title = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .find(|c| c.id == chat)
            .map(|c| c.title.clone())
            .unwrap_or_default();
        let reply = self
            .ivars()
            .replies
            .borrow()
            .last()
            .map(|r| {
                r.words()
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();
        if !self.in_front() {
            let body = if ok && !reply.is_empty() {
                reply
            } else {
                words.to_string()
            };
            crate::notify::post(chat, &title, &body);
            NSApplication::sharedApplication(self.mtm())
                .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
            return;
        }
        if chat == self.ivars().current.get() {
            return;
        }
        let kind = if ok {
            crate::toaster::Kind::Success
        } else {
            crate::toaster::Kind::Error
        };
        self.views()
            .toaster
            .show(kind, &title, words, Some(("Open", chat)));
    }

    /// Opens a chat from a toast or a notification.
    fn open_chat(&self, chat: u64) {
        if !self.ivars().chats.borrow().iter().any(|c| c.id == chat) {
            return;
        }
        self.show_chat(chat);
        self.reload_sidebar();
    }

    /// Adds a row to a chat, and to the screen if that chat is showing.
    fn add_row(&self, chat_id: u64, row: Retained<NSView>) {
        {
            let mut chats = self.ivars().chats.borrow_mut();
            let Some(chat) = chats.iter_mut().find(|chat| chat.id == chat_id) else {
                return;
            };
            chat.rows.push(row.clone());
        }
        if self.ivars().current.get() == chat_id {
            self.show_row(&row);
        }
        // Queued messages stay at the bottom, under whatever the running
        // turn adds.
        let waiting: Vec<Retained<NSView>> = self
            .ivars()
            .queued
            .borrow()
            .iter()
            .filter(|q| q.chat == chat_id && !std::ptr::eq(&*q.row, &*row))
            .map(|q| q.row.clone())
            .collect();
        for queued in waiting {
            if let Some(chat) = self
                .ivars()
                .chats
                .borrow_mut()
                .iter_mut()
                .find(|chat| chat.id == chat_id)
            {
                chat.rows.retain(|r| !std::ptr::eq(&**r, &*queued));
                chat.rows.push(queued.clone());
            }
            if self.ivars().current.get() == chat_id {
                queued.removeFromSuperview();
                self.show_row(&queued);
            }
        }
        if self.ivars().current.get() == chat_id {
            self.place_status();
        }
    }

    /// When the picked model changes: for Claude and ChatGPT, whose effort
    /// is set in the picker, a press just sends; for the others, holding
    /// the send button asks for more effort.
    fn sync_effort(&self) {
        let views = self.views();
        let plan = views.picker.chosen_plan();
        let id = views.picker.chosen().unwrap_or_default();
        if *self.ivars().plan_model.borrow() == id {
            return;
        }
        *self.ivars().plan_model.borrow_mut() = id;
        self.show_plan_use();
        views.send.set_holdable(plan.is_none());
        views.hint.setHidden(plan.is_some());
        views.send.setToolTip(Some(if plan.is_some() {
            ns_string!("Send. Set the effort in the model picker.")
        } else {
            ns_string!(
                "Send. Hold to make Gerb think harder, or press ⌘Return to think and ⇧⌘Return to think deeply."
            )
        }));
    }

    /// Sends what is typed in the input field to the agent.
    fn send_input(&self, effort: Effort) {
        if self.ivars().running.get().is_some() {
            return;
        }
        if let Some(full) = self.take_input() {
            self.send_text(&full, effort);
        }
    }

    /// Return while a turn runs: the message waits in the chat and goes
    /// when the turn ends. With `now`, the running turn stops first, which
    /// is how to steer it.
    fn queue_input(&self, effort: Effort, now: bool) {
        let Some(message) = self.take_input() else {
            return;
        };
        let mtm = self.mtm();
        let id = self.ivars().next_queued.get();
        self.ivars().next_queued.set(id + 1);
        let chat = self.ivars().current.get();
        let row = NSView::new(mtm);
        let shown: String = message.chars().take(160).collect();
        let words = text(
            mtm,
            &format!("Queued · {shown}"),
            &NSFont::systemFontOfSize(13.0),
            &NSColor::secondaryLabelColor(),
        );
        let button = symbol_button(
            mtm,
            "arrow.up.circle",
            " Send now",
            self,
            sel!(steerQueued:),
        );
        button.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        button.setTag(id);
        button.setContentTintColor(Some(&ember()));
        button.setToolTip(Some(ns_string!(
            "Stop the reply that is running and send this instead (Command-Return)."
        )));
        for part in [&*words as &NSView, &*button] {
            add(&row, part);
            pin_y(part, &row, 2.0);
        }
        words
            .leadingAnchor()
            .constraintEqualToAnchor(&row.leadingAnchor())
            .setActive(true);
        words
            .trailingAnchor()
            .constraintLessThanOrEqualToAnchor_constant(&button.leadingAnchor(), -10.0)
            .setActive(true);
        button
            .trailingAnchor()
            .constraintEqualToAnchor(&row.trailingAnchor())
            .setActive(true);
        self.add_row(chat, row.clone());
        self.ivars().queued.borrow_mut().push(Queued {
            id,
            chat,
            text: message,
            effort,
            row,
        });
        if now {
            self.steer(id);
        }
    }

    /// Moves a queued message to the front, and stops the running turn if
    /// it is the message's chat that is running. A chat with ChatGPT takes
    /// the message into the reply it is writing instead, with no stop.
    fn steer(&self, id: isize) {
        let item = self
            .ivars()
            .queued
            .borrow()
            .iter()
            .find(|q| q.id == id)
            .map(|q| (q.chat, q.text.clone()));
        if let Some((chat, words)) = item {
            if self.ivars().running.get() == Some(chat) && crate::cli::steer(chat, &words) {
                let gone = {
                    let mut queued = self.ivars().queued.borrow_mut();
                    let at = queued.iter().position(|q| q.id == id);
                    at.map(|at| queued.remove(at))
                };
                if let Some(gone) = gone {
                    gone.row.removeFromSuperview();
                    if let Some(c) = self
                        .ivars()
                        .chats
                        .borrow_mut()
                        .iter_mut()
                        .find(|c| c.id == chat)
                    {
                        c.rows.retain(|r| !std::ptr::eq(&**r, &*gone.row));
                    }
                }
                // The reply so far ends where the message goes in.
                self.end_reply();
                self.add_row(chat, user_row(self.mtm(), &words));
                return;
            }
        }
        {
            let mut queued = self.ivars().queued.borrow_mut();
            if let Some(at) = queued.iter().position(|q| q.id == id) {
                let item = queued.remove(at);
                queued.insert(0, item);
            }
        }
        let chat = self.ivars().queued.borrow().first().map(|q| q.chat);
        match self.ivars().running.get() {
            Some(running) if Some(running) == chat => self.pressed(Press::Stop),
            None => self.send_queued(),
            _ => {}
        }
    }

    /// Sends the open chat's next queued message, if nothing is running.
    fn send_queued(&self) {
        if self.ivars().running.get().is_some()
            || self.ivars().loaded.get() != self.ivars().current.get()
        {
            return;
        }
        let current = self.ivars().current.get();
        let next = {
            let mut queued = self.ivars().queued.borrow_mut();
            queued
                .iter()
                .position(|q| q.chat == current)
                .map(|at| queued.remove(at))
        };
        let Some(next) = next else {
            return;
        };
        // Its waiting row gives way to the message itself.
        next.row.removeFromSuperview();
        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == next.chat)
        {
            chat.rows.retain(|r| !std::ptr::eq(&**r, &*next.row));
        }
        self.send_text(&next.text, next.effort);
    }

    /// Takes what is typed in the message box, with the attached files
    /// named at the end, and clears the box. None when it is empty.
    fn take_input(&self) -> Option<String> {
        let views = self.views();
        let typed = views.input.stringValue().to_string();
        let typed = typed.trim();
        if typed.is_empty() {
            return None;
        }
        // Attachments are copied to Gerb's folder and named at the end.
        let mut copies = Vec::new();
        for file in self.ivars().attached.borrow().iter() {
            match crate::attach::keep(file) {
                Ok(copy) => copies.push(copy),
                Err(problem) => {
                    self.toast(&problem);
                    return None;
                }
            }
        }
        self.ivars().attached.borrow_mut().clear();
        self.show_chips();
        crate::settings::remember(typed);
        self.ivars().history_at.set(None);
        let full = format!("{typed}{}", crate::attach::note(&copies));
        let typed = full.as_str();
        self.float_away(typed);
        views.input.setStringValue(ns_string!(""));
        views.send.set_enabled(false);
        // The box keeps its height while the words rise out of it.
        let height = views.input_height.clone();
        after(0.3, move || height.animator().setConstant(INPUT_LINE));
        Some(typed.to_string())
    }

    /// Everything the command menu offers, as things stand now.
    fn palette_items(&self) -> Vec<crate::palette::Item> {
        use crate::palette::{Action, Item};
        let item = |title: &str, detail: &str, action| Item {
            title: title.to_string(),
            detail: detail.to_string(),
            action,
        };
        let web = WEB_SEARCH_ON.load(Ordering::Relaxed);
        let comparing = self.ivars().compare_with.get().is_some();
        let mut items = vec![
            item("New chat", "⌘N", Action::NewChat),
            item("Open folder…", "⌘O", Action::OpenFolder),
            item("Attach files…", "", Action::Attach),
            item(
                if web {
                    "Turn web search off"
                } else {
                    "Turn web search on"
                },
                "",
                Action::Web,
            ),
            item(
                if comparing {
                    "Turn Talk it over off"
                } else {
                    "Turn Talk it over on"
                },
                "",
                Action::Compare,
            ),
            item("Show checkpoints", "", Action::Checkpoints),
            item("Settings…", "⌘,", Action::Settings),
            item("Memory…", "", Action::Memory),
            item("Providers…", "", Action::Providers),
        ];
        if !self.views().git.isHidden() {
            items.insert(3, item("Show git changes", "", Action::Git));
        }
        let folder = self.ivars().workspace.borrow().clone();
        match folder {
            Some(folder) if crate::tasks::is_task(&folder) => {
                items.insert(
                    0,
                    item(
                        "Bring this task's changes into the project",
                        "",
                        Action::BringIn,
                    ),
                );
                items.insert(1, item("Discard this task", "", Action::Discard));
            }
            Some(_) => items.insert(3, item("Run in the background", "", Action::Background)),
            None => {}
        }
        for (n, entry) in crate::picker::entries().iter().enumerate() {
            if entry.ready && (entry.model.is_some() || entry.plan.is_some()) {
                items.push(item(
                    &format!("Use {}", entry.name),
                    &entry.provider,
                    Action::Model(n),
                ));
            }
        }
        let current = self.ivars().current.get();
        for chat in self.ivars().chats.borrow().iter() {
            if chat.started && chat.id != current {
                let place = chat.folder.as_deref().map(project_name).unwrap_or_default();
                items.push(item(
                    &format!("Go to: {}", chat.title),
                    &place,
                    Action::Chat(chat.id),
                ));
            }
        }
        items
    }

    /// When the model's reasoning gives way to words or a tool, it stays in
    /// the chat as one quiet "Thought for Ns" row that opens to show it.
    fn keep_thought(&self, chat: u64) {
        let since = self.ivars().thinking_since.take();
        let words = std::mem::take(&mut *self.ivars().thinking.borrow_mut());
        let words = words.trim();
        if words.is_empty() {
            return;
        }
        let mtm = self.mtm();
        let seconds = since.map_or(0, |s| s.elapsed().as_secs());
        let title = match seconds {
            0 => "Thought briefly  ›".to_string(),
            n => format!("Thought for {n}s  ›"),
        };
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(&title),
                Some(self),
                Some(sel!(toggleThought:)),
                mtm,
            )
        };
        button.setBordered(false);
        button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        button.setToolTip(Some(ns_string!("Show the model's reasoning")));
        let body = text(
            mtm,
            words,
            &NSFont::systemFontOfSize(12.0),
            &NSColor::secondaryLabelColor(),
        );
        body.setHidden(true);
        let mut thoughts = self.ivars().thoughts.borrow_mut();
        button.setTag(thoughts.len() as isize);
        thoughts.push(body.clone());
        drop(thoughts);
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        row.setAlignment(NSLayoutAttribute::Leading);
        row.setSpacing(4.0);
        row.addArrangedSubview(&button);
        row.addArrangedSubview(&body);
        body.widthAnchor()
            .constraintEqualToAnchor(&row.widthAnchor())
            .setActive(true);
        self.activity_row(chat, &row, |activity| activity.thought += seconds);
    }

    /// Up or Down in the message box, while it is empty or shows a message
    /// brought back: the one sent before or after. False for other keys.
    fn history_command(&self, command: Sel) -> bool {
        let up = command == sel!(moveUp:);
        if !up && command != sel!(moveDown:) {
            return false;
        }
        let input = &self.views().input;
        let at = self.ivars().history_at.get();
        if at.is_none() && !input.stringValue().to_string().is_empty() {
            return false;
        }
        let list = crate::settings::history();
        let Some(next) = crate::settings::history_step(at, up, list.len()) else {
            return false;
        };
        if at.is_none() {
            *self.ivars().draft.borrow_mut() = input.stringValue().to_string();
        }
        let words = match next {
            Some(n) => list[n].clone(),
            None => self.ivars().draft.borrow().clone(),
        };
        self.ivars().history_at.set(next);
        input.setStringValue(&NSString::from_str(&words));
        if let Some(editor) = input.currentEditor() {
            unsafe { editor.moveToEndOfDocument(None) };
        }
        self.fit_input();
        self.views().send.set_enabled(!words.trim().is_empty());
        true
    }

    /// A key in the command menu's field: Some(handled) there, None
    /// for any other field.
    fn palette_command(&self, control: &NSControl, command: Sel) -> Option<bool> {
        let in_palette = self
            .ivars()
            .palette
            .borrow()
            .as_ref()
            .is_some_and(|p| std::ptr::eq(control, p.field.as_ref() as &NSControl));
        if !in_palette {
            return None;
        }
        if command == sel!(moveUp:) || command == sel!(moveDown:) {
            let by = if command == sel!(moveUp:) { -1 } else { 1 };
            if let Some(palette) = self.ivars().palette.borrow_mut().as_mut() {
                palette.step(by, self);
            }
            return Some(true);
        }
        if command == sel!(insertNewline:) {
            self.run_palette(None);
            return Some(true);
        }
        if command == sel!(cancelOperation:) {
            if let Some(palette) = self.ivars().palette.borrow().as_ref() {
                palette.close();
            }
            return Some(true);
        }
        Some(false)
    }

    /// Runs what was picked in the command menu, after closing it.
    fn run_palette(&self, row: Option<usize>) {
        use crate::palette::Action;
        let action = {
            let palette = self.ivars().palette.borrow();
            let Some(palette) = palette.as_ref() else {
                return;
            };
            palette.close();
            palette.action(row)
        };
        let Some(action) = action else {
            return;
        };
        let views = self.views();
        views.window.makeKeyAndOrderFront(None);
        let none = std::ptr::null::<AnyObject>();
        unsafe {
            match action {
                Action::NewChat => msg_send![self, newChat: none],
                Action::OpenFolder => msg_send![self, openFolder: none],
                Action::Settings => msg_send![self, showSettings: none],
                Action::Memory => msg_send![self, showMemory: none],
                Action::Providers => msg_send![self, showProviders: none],
                Action::Background => msg_send![self, runInBackground: none],
                Action::BringIn => msg_send![self, bringInTask: none],
                Action::Discard => msg_send![self, discardTask: none],
                Action::Web => msg_send![self, toggleWeb: none],
                Action::Compare => msg_send![self, toggleCompare: none],
                Action::Attach => msg_send![self, attachFiles: none],
                Action::Checkpoints => msg_send![self, toggleCheckpoints: none],
                Action::Git => msg_send![self, gitView: &*views.git],
                Action::Model(n) => views.picker.choose_entry(n),
                Action::Chat(id) => self.open_chat(id),
            }
        }
    }

    /// The git button says the branch and how many files changed, and
    /// hides outside a git repository.
    fn refresh_git(&self) {
        let Some(views) = self.ivars().views.get() else {
            return;
        };
        let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
        let has_folder = self.ivars().workspace.borrow().is_some();
        // The strip on top of the message box shows only with a folder.
        views.strip.setHidden(!has_folder);
        views.strip_line.setHidden(!has_folder);
        views.input_top_plain.setActive(!has_folder);
        views.input_top_strip.setActive(has_folder);
        let changes = has_folder.then(|| crate::git::changes(&folder)).flatten();
        match &changes {
            Some(changes) => {
                views
                    .strip_branch
                    .setTitle(&NSString::from_str(&format!(" {}", changes.branch)));
                views.strip_branch.setHidden(false);
                let (added, removed) = changes
                    .files
                    .iter()
                    .filter_map(|f| f.lines)
                    .fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
                let lines = NSMutableAttributedString::new();
                if added + removed > 0 {
                    let font = NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe {
                        NSFontWeightRegular
                    });
                    for (words, color) in [
                        (format!("+{added} "), NSColor::systemGreenColor()),
                        (format!("−{removed}"), NSColor::systemRedColor()),
                    ] {
                        // SAFETY: the attributes are a font and a color, as their keys say.
                        let part = unsafe {
                            NSAttributedString::new_with_attributes(
                                &NSString::from_str(&words),
                                &NSDictionary::from_slices(
                                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                                    &[&*font as &AnyObject, &*color as &AnyObject],
                                ),
                            )
                        };
                        lines.appendAttributedString(&part);
                    }
                }
                views.strip_lines.setAttributedStringValue(&lines);
            }
            None => {
                views.strip_branch.setHidden(true);
                views.strip_lines.setStringValue(ns_string!(""));
            }
        }
        match changes {
            Some(changes) => {
                let words = match changes.files.len() {
                    0 => format!(" {}", changes.branch),
                    n => format!(" {} · {n}", changes.branch),
                };
                views.git.setTitle(&NSString::from_str(&words));
                views
                    .git
                    .setToolTip(Some(ns_string!("What changed since the last commit")));
                // The strip in the message box shows the branch now.
                views.git.setHidden(true);
            }
            None => views.git.setHidden(true),
        }
    }

    /// One file's changes in the git view.
    fn show_git_file(&self, index: usize) {
        let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
        let lines = match self
            .ivars()
            .git
            .borrow()
            .as_ref()
            .and_then(|c| c.files.get(index))
        {
            Some(file) => crate::git::file_diff(&folder, file),
            None => return,
        };
        let Some(holder) = self.ivars().git_diff.borrow().clone() else {
            return;
        };
        for old in holder.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        let view = if lines.is_empty() {
            text(
                self.mtm(),
                "No text changes to show (a binary file, or only its mode changed).",
                &NSFont::systemFontOfSize(11.5),
                &NSColor::secondaryLabelColor(),
            )
            .into_super()
            .into_super()
        } else {
            diff_view(self.mtm(), &lines)
        };
        holder.addArrangedSubview(&view);
        view.widthAnchor()
            .constraintEqualToAnchor(&holder.widthAnchor())
            .setActive(true);
    }

    /// Adds files to the next message.
    fn attach(&self, files: Vec<PathBuf>) {
        {
            let mut attached = self.ivars().attached.borrow_mut();
            for file in files {
                if file.is_file() && !attached.contains(&file) {
                    attached.push(file);
                }
            }
        }
        self.show_chips();
    }

    /// One chip per attached file; clicking a chip takes it off.
    fn show_chips(&self) {
        let views = self.views();
        for old in views.chips.arrangedSubviews().iter() {
            old.removeFromSuperview();
        }
        for (n, file) in self.ivars().attached.borrow().iter().enumerate() {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let icon = if crate::attach::kind(file) == "image" {
                "photo"
            } else {
                "doc"
            };
            let chip = symbol_button(
                self.mtm(),
                icon,
                &format!(" {name} ✕"),
                self,
                sel!(removeAttachment:),
            );
            chip.setFont(Some(&NSFont::systemFontOfSize(11.0)));
            chip.setContentTintColor(Some(&NSColor::controlAccentColor()));
            chip.setTag(n as isize);
            chip.setToolTip(Some(&NSString::from_str(&format!(
                "{}\nClick to remove.",
                file.display()
            ))));
            views.chips.addArrangedSubview(&chip);
        }
    }

    /// Starts a turn with this message, typed or asked again by Retry.
    fn send_text(&self, typed: &str, effort: Effort) {
        let views = self.views();
        self.finish_reveal();
        self.ivars().stopped_turn.set(false);
        self.ivars().turn_reply.set(None);
        self.ivars().live.set(None);
        self.ivars().spent.set(None);
        self.ivars().thinking.borrow_mut().clear();
        self.ivars().thinking_since.set(None);
        *self.ivars().last_prompt.borrow_mut() = (typed.to_string(), effort);
        let id = self.ivars().current.get();

        // The first message names the chat and replaces the greeting.
        let first_message = {
            let mut chats = self.ivars().chats.borrow_mut();
            let Some(chat) = chats.iter_mut().find(|chat| chat.id == id) else {
                return;
            };
            let first = !chat.started;
            if first {
                chat.started = true;
                chat.title = typed.chars().take(40).collect();
                chat.rows.clear();
            }
            first
        };
        if first_message {
            // The greeting goes, and the chat takes its new title.
            self.show_chat(id);
            self.reload_sidebar();
        }

        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == id)
        {
            chat.turn_rows.push(chat.rows.len());
        }
        self.add_row(id, user_row(self.mtm(), typed));
        self.set_running(Some(id));
        self.set_send_running(Some(effort));
        // The status line says which effort was picked.
        match effort {
            Effort::Quick => {}
            Effort::Think => self.set_status(Kind::Thinking, "Thinking harder", ""),
            Effort::ThinkDeeply => self.set_status(Kind::Thinking, "Thinking deeply", ""),
        }
        // Each chat works in its own folder.
        // An empty path tells the agent this chat has no folder.
        let folder = self.ivars().workspace.borrow().clone().unwrap_or_default();
        let _ = self
            .ivars()
            .session
            .commands
            .send(Command::SetWorkspace(folder));
        // The context card's tag follows the model this chat runs on.
        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == id)
        {
            chat.model = views.picker.chosen();
            chat.tag = Some(views.picker.chosen_tag());
            chat.plan = None;
        }
        // Only Claude and ChatGPT models can talk it over; a model on this
        // Mac answers on its own.
        let talks = views
            .picker
            .chosen()
            .as_deref()
            .and_then(crate::cli::plan_model)
            .is_some();
        let other = self.ivars().compare_with.get();
        if let Some(other) = other.filter(|_| talks && !typed.starts_with('/')) {
            let lanes = vec![views.picker.current_lane(), crate::picker::lane_for(other)];
            let title = self
                .ivars()
                .chats
                .borrow()
                .iter()
                .find(|chat| chat.id == id)
                .map(|chat| chat.title.clone())
                .unwrap_or_default();
            self.ivars().discussing.set(true);
            self.ivars().inline.set(Some(id));
            let _ = self.ivars().session.commands.send(Command::Discuss {
                chat: id,
                text: typed.to_string(),
                title,
                lanes,
            });
            return;
        }
        let _ = self.ivars().session.commands.send(Command::Send {
            chat: id,
            text: typed.to_string(),
            effort,
            model: views.picker.chosen(),
            choice: views.picker.choice(),
            logo: views.picker.chosen_tag().1,
            title: self
                .ivars()
                .chats
                .borrow()
                .iter()
                .find(|chat| chat.id == id)
                .map(|chat| chat.title.clone())
                .unwrap_or_default(),
        });
    }

    fn handle(&self, event: UiEvent) {
        let mtm = self.mtm();
        if let UiEvent::Approval { ask, reply } = event {
            return self.ask_approval(ask, reply);
        }
        if let UiEvent::Checkpoints { chat, history } = event {
            if let Some(c) = self
                .ivars()
                .chats
                .borrow_mut()
                .iter_mut()
                .find(|c| c.id == chat)
            {
                c.history = history;
            }
            if chat == self.ivars().current.get() {
                self.show_checkpoints();
            }
            return;
        }
        if let UiEvent::Rewound { chat, result } = event {
            match result {
                Ok(files) => {
                    let title = self
                        .ivars()
                        .chats
                        .borrow()
                        .iter()
                        .find(|c| c.id == chat)
                        .and_then(|c| c.history.head.and_then(|h| c.history.list.get(h)))
                        .map(|c| c.title.clone())
                        .unwrap_or_default();
                    let files = match files {
                        0 => String::new(),
                        1 => " · put back 1 file".to_string(),
                        n => format!(" · put back {n} files"),
                    };
                    let words = format!("Rewound to “{title}”{files}");
                    self.add_row(chat, rewound_row(self.mtm(), &words));
                    self.views().checkpoints.close();
                }
                Err(problem) => self.toast(&problem),
            }
            return;
        }
        if let UiEvent::Speaker {
            chat,
            name,
            logo,
            turn,
            note,
        } = event
        {
            self.end_reply();
            let role = match turn {
                0 => "answers".to_string(),
                usize::MAX if note.is_empty() => "gives a second opinion".to_string(),
                usize::MAX => format!("gives a second opinion · {note}"),
                n => format!(
                    "Round {n} of {} · looking into it",
                    crate::discuss::MOST_TURNS - 1
                ),
            };
            let (row, label) = speaker_line(self.mtm(), &logo, &name, &role);
            *self.ivars().speaker_role.borrow_mut() = Some(label);
            self.add_row(chat, row);
            self.set_status(Kind::Thinking, "Thinking", "");
            return;
        }
        if let UiEvent::Stance { turn, agrees, .. } = event {
            // The turn's line says where it came out.
            if let Some(label) = self.ivars().speaker_role.borrow().as_ref() {
                let (words, color) = if agrees {
                    ("agrees", NSColor::systemGreenColor())
                } else {
                    ("pushes back", NSColor::labelColor())
                };
                label.setStringValue(&NSString::from_str(&format!(
                    "Round {turn} of {} · {words}",
                    crate::discuss::MOST_TURNS - 1
                )));
                label.setTextColor(Some(&color));
            }
            return;
        }
        if let UiEvent::Settled {
            chat,
            agreed,
            turns,
            winner,
            loser,
            reason,
        } = event
        {
            self.ivars().discussing.set(false);
            self.end_reply();
            let words = if agreed && turns <= 2 {
                format!("{loser} agreed with {winner} right away")
            } else if agreed {
                format!("{winner} won · {loser} came round after {turns} turns")
            } else if turns == crate::discuss::MOST_TURNS {
                format!(
                    "No winner after {turns} turns · both views stand, {loser} had the last word"
                )
            } else if turns > 1 {
                format!("Stopped after {turns} turns · no winner")
            } else {
                String::new()
            };
            if !words.is_empty() {
                let icon = if agreed {
                    "checkmark"
                } else {
                    "arrow.triangle.swap"
                };
                self.add_row(chat, divider_row(self.mtm(), icon, &words));
                // And what settled it, in the loser's own words.
                if agreed && !reason.is_empty() {
                    let why = text(
                        self.mtm(),
                        &format!("What settled it: {reason}"),
                        &NSFont::systemFontOfSize(12.5),
                        &NSColor::secondaryLabelColor(),
                    );
                    why.setAlignment(NSTextAlignment::Center);
                    self.add_row(chat, Retained::into_super(Retained::into_super(why)));
                }
            }
            return;
        }
        // In a discussion, each turn change already says who speaks.
        if matches!(event, UiEvent::HandedOff { .. }) && self.ivars().discussing.get() {
            return;
        }
        if let UiEvent::HandedOff { chat, turns } = event {
            let name = self
                .ivars()
                .chats
                .borrow()
                .iter()
                .find(|c| c.id == chat)
                .and_then(|c| crate::picker::name_of(c.model.as_deref()))
                .unwrap_or_else(|| "This model".to_string());
            let turns = match turns {
                1 => "the last turn".to_string(),
                n => format!("{n} earlier turns"),
            };
            let words = format!("Handed off to {name} · caught up on {turns}");
            self.add_row(chat, divider_row(self.mtm(), "arrow.triangle.swap", &words));
            return;
        }
        if let UiEvent::Remembered { chat, note } = event {
            let words = format!("Remembered: {note}");
            self.add_row(chat, divider_row(self.mtm(), "brain", &words));
            return;
        }
        if let UiEvent::Compacted { chat, result } = event {
            match result {
                Ok(usage) => {
                    if let Some(c) = self
                        .ivars()
                        .chats
                        .borrow_mut()
                        .iter_mut()
                        .find(|c| c.id == chat)
                    {
                        c.context = Some(usage);
                    }
                    if chat == self.ivars().current.get() {
                        self.show_context();
                    }
                }
                Err(problem) => {
                    self.views().meter.compact_failed();
                    self.toast(&problem);
                }
            }
            return;
        }
        let Some(id) = self.ivars().running.get() else {
            return;
        };
        match event {
            UiEvent::Agent(Event::Thinking(more)) => {
                if self.ivars().thinking_since.get().is_none() {
                    self.ivars().thinking_since.set(Some(Instant::now()));
                }
                let mut thinking = self.ivars().thinking.borrow_mut();
                thinking.push_str(&more);
                // The last few words of its reasoning, on one line.
                let flat: String = thinking.split_whitespace().collect::<Vec<_>>().join(" ");
                let start = flat.char_indices().rev().nth(70).map_or(0, |(at, _)| at);
                let tail = flat[start..].to_string();
                drop(thinking);
                self.set_status(Kind::Thinking, "Thinking", &tail);
            }
            UiEvent::Agent(Event::TextDelta(more)) => {
                let index = match self.ivars().live.get() {
                    Some(index) => index,
                    None => {
                        self.set_status(Kind::Writing, "Writing", "");
                        self.keep_thought(id);
                        self.finish_reveal();
                        self.close_activity(id);
                        let prompt = self.ivars().last_prompt.borrow().clone();
                        let reply = Reply::live(mtm, prompt);
                        let row = reply.row.clone();
                        let index = {
                            let mut replies = self.ivars().replies.borrow_mut();
                            replies.push(reply);
                            replies.len() - 1
                        };
                        self.ivars().live.set(Some(index));
                        self.ivars().animating.set(Some(index));
                        self.ivars().turn_reply.set(Some(index));
                        self.add_row(id, Retained::into_super(row));
                        index
                    }
                };
                if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                    reply.extend(&more);
                }
                self.stream_more();
            }
            UiEvent::Agent(Event::Text(_)) if self.ivars().live.get().is_some() => {
                // The words already came in pieces; now they are complete.
                let index = self.ivars().live.take().unwrap_or_default();
                if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                    reply.close();
                }
            }
            UiEvent::Agent(Event::Text(words)) => {
                self.set_status(Kind::Writing, "Writing", "");
                self.keep_thought(id);
                self.close_activity(id);
                self.finish_reveal();
                let prompt = self.ivars().last_prompt.borrow().clone();
                let reply = Reply::new(mtm, &words, prompt);
                let row = reply.row.clone();
                let index = {
                    let mut replies = self.ivars().replies.borrow_mut();
                    replies.push(reply);
                    replies.len() - 1
                };
                self.ivars().animating.set(Some(index));
                self.ivars().turn_reply.set(Some(index));
                self.add_row(id, Retained::into_super(row));
                self.stream_more();
            }
            UiEvent::Agent(Event::ToolStarted(description)) => {
                self.keep_thought(id);
                let (kind, label, detail) = activity(&description);
                self.set_status(kind, label, detail);
                if let Some(query) = description.strip_prefix(SEARCH_PREFIX) {
                    self.start_search(id, query);
                    return;
                }
                // Reading an attached file is part of the research too.
                let attached = description
                    .strip_prefix("Read ")
                    .filter(|path| path.starts_with(&*crate::attach::dir().to_string_lossy()));
                if let Some(path) = attached {
                    let page = crate::search::FetchRow::file(mtm, path);
                    let row = page.row.clone();
                    self.wait_for(id, Waiting::Page(page));
                    self.activity_row(id, &row, |activity| activity.files += 1);
                    return;
                }
                if let Some(url) = description.strip_prefix(tools::FETCH_PREFIX) {
                    let page = crate::search::FetchRow::new(mtm, url);
                    let row = page.row.clone();
                    self.wait_for(id, Waiting::Page(page));
                    self.activity_row(id, &row, |activity| activity.pages += 1);
                    return;
                }
                // Other tools show as their own cards, after the research.
                self.close_activity(id);
                let (card, list) = tool_card(mtm, &description);
                if let Some(chat) = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|chat| chat.id == id)
                {
                    chat.last_tool.push((description.clone(), list, false));
                    chat.waiting.push(Waiting::Tool);
                }
                self.add_row(id, card);
            }
            UiEvent::Agent(Event::ToolFinished { output, is_error }) => {
                self.set_status(Kind::Thinking, "Thinking", "");
                let waiting = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|chat| chat.id == id)
                    .and_then(|chat| (!chat.waiting.is_empty()).then(|| chat.waiting.remove(0)));
                match waiting {
                    Some(Waiting::Search(index)) => {
                        self.finish_search(index, &output, is_error);
                        return;
                    }
                    Some(Waiting::Page(page)) => {
                        let failed = is_error || page_failed(&output);
                        page.done(failed.then_some(output.as_str()), &output);
                        if failed {
                            let tag = {
                                let mut blocked = self.ivars().blocked_pages.borrow_mut();
                                blocked.push(page.url.clone());
                                blocked.len() - 1
                            };
                            page.offer_open(mtm, self, sel!(openPage:), tag);
                            if let Some(activity) = self
                                .ivars()
                                .chats
                                .borrow_mut()
                                .iter_mut()
                                .find(|chat| chat.id == id)
                                .and_then(|chat| chat.activity.as_mut())
                            {
                                activity.blocked += 1;
                            }
                        }
                        return;
                    }
                    Some(Waiting::Tool) | None => {}
                }
                let list = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|chat| chat.id == id)
                    .and_then(|chat| {
                        (!chat.last_tool.is_empty()).then(|| chat.last_tool.remove(0).1)
                    });
                // A denied tool already says "Denied" in its card.
                let list = list.filter(|_| output != "Denied by the user.");
                if let Some(list) = list {
                    self.add_copy_button(&list, &output);
                    let color = if is_error {
                        NSColor::systemRedColor()
                    } else {
                        NSColor::secondaryLabelColor()
                    };
                    list.addArrangedSubview(&text(
                        mtm,
                        &first_lines(&output, MAX_OUTPUT_LINES),
                        &mono(11.5),
                        &color,
                    ));
                }
            }
            UiEvent::Finished(result) => {
                self.close_activity(id);
                // Nothing still spins once the turn is over.
                let left = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|chat| chat.id == id)
                    .map(|chat| std::mem::take(&mut chat.waiting))
                    .unwrap_or_default();
                for waiting in left {
                    match waiting {
                        Waiting::Search(index) => {
                            if let Some(search) = self.ivars().searches.borrow().get(index) {
                                search.card.fail(mtm, "The search didn't finish.");
                            }
                        }
                        Waiting::Page(page) => page.done(Some("stopped"), ""),
                        Waiting::Tool => {}
                    }
                }
                // A reply the model was still writing ends here.
                if let Some(index) = self.ivars().live.take() {
                    let wiring = self.wiring();
                    if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                        match &result {
                            Ok(()) => reply.close(),
                            Err(_) => reply.stop(&wiring),
                        }
                    }
                }
                // Stopped while the last words were still being revealed.
                let result = match result {
                    Ok(()) if self.ivars().stopped_turn.get() => Err("Stopped.".to_string()),
                    other => other,
                };
                if let Some(index) = self.ivars().turn_reply.take() {
                    let wiring = self.wiring();
                    if let Some(reply) = self.ivars().replies.borrow_mut().get_mut(index) {
                        reply.show_actions(&wiring, index);
                    }
                }
                let seconds = self
                    .ivars()
                    .started_at
                    .get()
                    .map_or(1, |started| started.elapsed().as_secs().max(1));
                let time = status::elapsed_text(seconds);
                let plan = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|c| c.id == id)
                    .and_then(|c| c.plan.take());
                if let Some(plan) = plan {
                    plan.finish(seconds);
                    self.ivars().plans.borrow_mut().push(plan);
                }
                let mut words = match &result {
                    Ok(()) => format!("Worked for {time}"),
                    Err(problem) if problem.starts_with("Stopped") => {
                        format!("Stopped after {time}")
                    }
                    Err(_) => format!("Failed after {time}"),
                };
                // What the turn used of the plan, as the agent counted it.
                if let Some(spent) = self.ivars().spent.take() {
                    words.push_str(&format!(" · {}", spent.words()));
                }
                let limit = self.plan_limit(id);
                if !result.as_ref().is_err_and(|p| p.starts_with("Stopped")) {
                    self.tell_finished(id, result.is_ok(), &words);
                }
                let (row, icon) = status::finished_row(mtm, result.is_ok(), &words);
                self.ivars().fresh_icons.borrow_mut().push(icon);
                self.add_row(id, row);
                // A stop is already said by the status row; other problems
                // are spelled out under it.
                let problem = result.err().filter(|p| !p.starts_with("Stopped"));
                if let Some(problem) = problem {
                    let label = text(
                        mtm,
                        &problem,
                        &NSFont::systemFontOfSize(13.0),
                        &NSColor::systemRedColor(),
                    );
                    self.add_row(id, Retained::into_super(Retained::into_super(label)));
                    // Another account can pick the chat up where it stopped.
                    if let Some(other) = self.views().picker.alternative() {
                        let name = &crate::picker::entries()[other].name;
                        let words = if crate::handoff::out_of_limit(&problem) {
                            format!(" Continue with {name}")
                        } else {
                            format!(" Try {name} instead")
                        };
                        let button =
                            symbol_button(mtm, "arrow.triangle.swap", &words, self, sel!(handOff:));
                        button.setTag(other as isize);
                        button.setContentTintColor(Some(&NSColor::controlAccentColor()));
                        let row = NSView::new(mtm);
                        add(&row, &button);
                        pin_y(&button, &row, 2.0);
                        button
                            .leadingAnchor()
                            .constraintEqualToAnchor(&row.leadingAnchor())
                            .setActive(true);
                        self.add_row(id, row);
                    }
                }
                // Close to the plan's limit: say so, and offer the other plan.
                if let Some(limit) = limit.filter(|l| l.percent >= crate::limits::WARN_AT) {
                    self.warn_limit(id, &limit);
                }
                self.set_running(None);
                // A message typed meanwhile goes now.
                self.send_queued();
            }
            UiEvent::Agent(Event::Spent(spent)) => {
                // A discussion has several turns; the line gives their sum.
                let before = self.ivars().spent.get().unwrap_or_default();
                self.ivars().spent.set(Some(crate::agent::Spent {
                    input: before.input + spent.input,
                    cached: before.cached + spent.cached,
                    output: before.output + spent.output,
                }));
            }
            UiEvent::Agent(Event::Plan(steps)) => {
                let existing = self
                    .ivars()
                    .chats
                    .borrow()
                    .iter()
                    .find(|c| c.id == id)
                    .and_then(|c| c.plan.clone());
                let card = existing.unwrap_or_else(|| {
                    let goal = self.ivars().last_prompt.borrow().0.clone();
                    let card = crate::plan::PlanCard::new(mtm, &goal);
                    if let Some(c) = self
                        .ivars()
                        .chats
                        .borrow_mut()
                        .iter_mut()
                        .find(|c| c.id == id)
                    {
                        c.plan = Some(card.clone());
                    }
                    self.add_row(id, Retained::into_super(card.clone()));
                    card
                });
                card.set_steps(&steps);
                let mut plans = self.ivars().plans.borrow_mut();
                if !plans
                    .iter()
                    .any(|p| Retained::as_ptr(p) == Retained::as_ptr(&card))
                {
                    plans.push(card);
                }
            }
            UiEvent::Agent(Event::Context(usage)) => {
                if let Some(c) = self
                    .ivars()
                    .chats
                    .borrow_mut()
                    .iter_mut()
                    .find(|c| c.id == id)
                {
                    c.context = Some(usage);
                }
                if id == self.ivars().current.get() {
                    self.show_context();
                }
            }
            UiEvent::Approval { .. }
            | UiEvent::Compacted { .. }
            | UiEvent::Checkpoints { .. }
            | UiEvent::Rewound { .. }
            | UiEvent::HandedOff { .. }
            | UiEvent::Remembered { .. }
            | UiEvent::Speaker { .. }
            | UiEvent::Settled { .. }
            | UiEvent::Stance { .. }
            // Unwrapped in `tick` before it gets here.
            | UiEvent::For(..) => {}
            UiEvent::Agent(Event::Limit(limit)) => {
                // SAFETY: a string is a property-list value.
                unsafe {
                    NSUserDefaults::standardUserDefaults().setObject_forKey(
                        Some(&NSString::from_str(&limit.saved())),
                        &NSString::from_str(&format!("PlanUse{}", limit.plan)),
                    );
                }
                self.ivars().limits.borrow_mut().insert(limit.plan, limit);
                self.show_plan_use();
            }
        }
    }

    /// A web search began: show its pill and placeholder cards.
    fn start_search(&self, chat_id: u64, query: &str) {
        let index = self.ivars().searches.borrow().len();
        let card = SearchCard::new(self.mtm(), query, self, index);
        let row = card.row.clone();
        self.ivars().searches.borrow_mut().push(Search {
            card,
            sources: Vec::new(),
            first_link: 0,
        });
        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|chat| chat.id == chat_id)
        {
            chat.waiting.push(Waiting::Search(index));
        }
        self.activity_row(chat_id, &row, |activity| activity.searches += 1);
    }

    /// Puts a row of research in the chat's open activity group, starting
    /// one if there is none, and gives the group to count what it holds.
    fn activity_row(&self, chat_id: u64, row: &NSView, count: impl FnOnce(&mut Activity)) {
        let mtm = self.mtm();
        let open = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .any(|chat| chat.id == chat_id && chat.activity.is_some());
        if !open {
            let index = self.ivars().activity_bodies.borrow().len();
            let header = unsafe {
                NSButton::buttonWithTitle_target_action(
                    ns_string!(""),
                    Some(self),
                    Some(sel!(toggleActivity:)),
                    mtm,
                )
            };
            header.setBordered(false);
            header.setFont(Some(&NSFont::systemFontOfSize(12.5)));
            header.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            header.setTag(index as isize);
            header.setToolTip(Some(ns_string!("Show or hide what the model looked at")));
            header.setHidden(true);
            let body = NSStackView::new(mtm);
            body.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            body.setAlignment(NSLayoutAttribute::Leading);
            body.setSpacing(8.0);
            let group = NSStackView::new(mtm);
            group.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
            group.setAlignment(NSLayoutAttribute::Leading);
            group.setSpacing(8.0);
            group.addArrangedSubview(&header);
            group.addArrangedSubview(&body);
            body.widthAnchor()
                .constraintEqualToAnchor(&group.widthAnchor())
                .setActive(true);
            self.ivars().activity_bodies.borrow_mut().push(body.clone());
            if let Some(chat) = self
                .ivars()
                .chats
                .borrow_mut()
                .iter_mut()
                .find(|chat| chat.id == chat_id)
            {
                chat.activity = Some(Activity {
                    header,
                    body,
                    began: Instant::now(),
                    thought: 0,
                    searches: 0,
                    pages: 0,
                    blocked: 0,
                    files: 0,
                });
            }
            self.add_row(chat_id, Retained::into_super(group));
        }
        {
            let mut chats = self.ivars().chats.borrow_mut();
            let Some(activity) = chats
                .iter_mut()
                .find(|chat| chat.id == chat_id)
                .and_then(|chat| chat.activity.as_mut())
            else {
                return;
            };
            activity.body.addArrangedSubview(row);
            row.widthAnchor()
                .constraintEqualToAnchor(&activity.body.widthAnchor())
                .setActive(true);
            count(activity);
        }
        if self.ivars().current.get() == chat_id {
            self.scroll_to_bottom();
        }
    }

    /// The research is over: its group folds into one line that says what
    /// was done, and opens again on a click.
    fn close_activity(&self, chat_id: u64) {
        let activity = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|chat| chat.id == chat_id)
            .and_then(|chat| chat.activity.take());
        let Some(activity) = activity else {
            return;
        };
        let mut parts = Vec::new();
        match activity.searches {
            0 => {}
            1 => parts.push("Searched the web".to_string()),
            n => parts.push(format!("Searched the web {n} times")),
        }
        let pages = |n: usize| match n {
            1 => "1 page".to_string(),
            n => format!("{n} pages"),
        };
        let read = activity.pages - activity.blocked.min(activity.pages);
        if read > 0 {
            parts.push(format!("read {}", pages(read)));
        }
        if activity.blocked > 0 {
            parts.push(format!("{} blocked", pages(activity.blocked)));
        }
        match activity.files {
            0 => {}
            1 => parts.push("read the attached file".to_string()),
            n => parts.push(format!("read {n} attached files")),
        }
        if parts.is_empty() {
            parts.push("Thought".to_string());
        }
        let seconds = activity.began.elapsed().as_secs().max(activity.thought);
        let mut words = parts.join(", ");
        if let Some(first) = words.get(..1) {
            words = first.to_uppercase() + &words[1..];
        }
        if seconds > 0 {
            words.push_str(&format!(" · {seconds}s"));
        }
        activity
            .header
            .setTitle(&NSString::from_str(&format!("{words}  ›")));
        activity.header.setHidden(false);
        activity.body.setHidden(true);
    }

    /// Shows a page in the page window, opening it if needed.
    fn show_page(&self, url: &str) {
        if let Some(old) = self.ivars().page.borrow_mut().take() {
            old.window.close();
        }
        let page = crate::page::Page::open(self.mtm(), url, self, sel!(addPage:));
        *self.ivars().page.borrow_mut() = Some(page);
    }

    /// Notes something started whose answer is still to come.
    fn wait_for(&self, chat_id: u64, waiting: Waiting) {
        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|chat| chat.id == chat_id)
        {
            chat.waiting.push(waiting);
        }
    }

    /// A tool finished. If it was a web search, fill in its cards.
    fn finish_search(&self, index: usize, output: &str, is_error: bool) {
        let mut searches = self.ivars().searches.borrow_mut();
        let search = &mut searches[index];
        if is_error {
            search.card.fail(self.mtm(), output);
            return;
        }
        search.sources = tools::read_sources(output);
        let mut links = self.ivars().links.borrow_mut();
        search.first_link = links.len();
        links.extend(search.sources.iter().map(|source| source.link.clone()));
        let card = &search.card;
        card.show(
            self.mtm(),
            &search.sources,
            self,
            index,
            search.first_link,
            false,
        );
        let sites: Vec<String> = search
            .sources
            .iter()
            .map(|s| s.site().to_string())
            .collect();
        drop(searches);
        drop(links);
        if let Some(answer) = crate::favicon::fetch(&sites) {
            self.ivars().favicons.borrow_mut().push((index, answer));
        }
        self.scroll_to_bottom();
    }

    /// Turns the newest tool card into an approval card: what will happen,
    /// the facts, and Deny, Always allow and Approve. Return approves and
    /// Escape denies. The agent waits until one is picked.
    fn ask_approval(&self, ask: tools::Ask, reply: std::sync::mpsc::Sender<bool>) {
        let mtm = self.mtm();
        let Some(chat) = self.ivars().running.get() else {
            let _ = reply.send(false);
            return;
        };
        // A background task edits its own copy of the project, which you
        // look over before anything reaches your folder, so its file
        // changes don't wait for you. Its commands still ask.
        let in_task = self
            .ivars()
            .chats
            .borrow()
            .iter()
            .find(|c| c.id == chat)
            .and_then(|c| c.folder.clone())
            .is_some_and(|f| crate::tasks::is_task(&f));
        if in_task && matches!(ask.tool.as_str(), "write_file" | "edit_file") {
            let _ = reply.send(true);
            return;
        }
        // Away from Gerb, the agent would wait unseen.
        if !self.in_front() {
            crate::notify::post(chat, "Gerb needs your OK", &ask.reason);
            NSApplication::sharedApplication(mtm)
                .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
        } else if chat != self.ivars().current.get() {
            self.views().toaster.show(
                crate::toaster::Kind::Info,
                "Gerb needs your OK",
                &ask.reason,
                Some(("Open", chat)),
            );
        }
        // The card this ask is for: the oldest waiting one with its words,
        // or else the oldest not yet asked about.
        let list = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == chat)
            .and_then(|c| {
                let open = &mut c.last_tool;
                let at = open
                    .iter()
                    .position(|(words, _, asked)| !asked && *words == ask.card)
                    .or_else(|| open.iter().position(|(_, _, asked)| !asked))?;
                open[at].2 = true;
                Some(open[at].1.clone())
            });
        let Some(list) = list else {
            let _ = reply.send(false);
            return;
        };
        let allowed = self
            .ivars()
            .always
            .borrow()
            .iter()
            .any(|(c, tool)| *c == chat && *tool == ask.tool);
        if allowed {
            let _ = reply.send(true);
            self.answer_line(&list, true, "Allowed for this chat");
            return;
        }
        let panel = NSStackView::new(mtm);
        panel.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        panel.setAlignment(NSLayoutAttribute::Leading);
        panel.setSpacing(10.0);
        panel.addArrangedSubview(&text(
            mtm,
            &ask.reason,
            &NSFont::systemFontOfSize(12.5),
            &NSColor::secondaryLabelColor(),
        ));

        // The facts, in a quiet inset box: a label column and a value column.
        let facts = NSStackView::new(mtm);
        facts.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        facts.setAlignment(NSLayoutAttribute::Leading);
        facts.setSpacing(6.0);
        for (key, value) in &ask.details {
            let line = NSStackView::new(mtm);
            line.setAlignment(NSLayoutAttribute::FirstBaseline);
            line.setSpacing(10.0);
            let key = text(
                mtm,
                key,
                &NSFont::systemFontOfSize(11.5),
                &NSColor::tertiaryLabelColor(),
            );
            key.setSelectable(false);
            key.widthAnchor()
                .constraintEqualToConstant(56.0)
                .setActive(true);
            line.addArrangedSubview(&key);
            line.addArrangedSubview(&text(mtm, value, &mono(11.5), &NSColor::labelColor()));
            facts.addArrangedSubview(&line);
        }
        let inset = card(mtm, 8.0);
        inset.setBorderWidth(0.0);
        inset.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.05));
        let inside = inset.contentView().unwrap();
        add(&inside, &facts);
        pin_x(&facts, &inside, 10.0);
        pin_y(&facts, &inside, 8.0);
        panel.addArrangedSubview(&inset);
        inset
            .widthAnchor()
            .constraintEqualToAnchor(&panel.widthAnchor())
            .setActive(true);

        // What the file will look like: removed lines in red, added in green.
        if !ask.diff.is_empty() {
            let view = diff_view(mtm, &ask.diff);
            panel.addArrangedSubview(&view);
            view.widthAnchor()
                .constraintEqualToAnchor(&panel.widthAnchor())
                .setActive(true);
        }

        // Deny on the left, the ways to say yes on the right.
        let button = |title: &str, action: Sel, tip: &str| {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(self),
                    Some(action),
                    mtm,
                )
            };
            button.setBezelStyle(NSBezelStyle::Push);
            button.setControlSize(NSControlSize::Small);
            button.setToolTip(Some(&NSString::from_str(tip)));
            button
        };
        let deny = button("Deny", sel!(denyTool:), "Don’t let it run (Esc)");
        let checker = self
            .ivars()
            .compare_with
            .get()
            .or_else(|| self.views().picker.alternative());
        let check = checker.map(|entry| {
            let name = &crate::picker::entries()[entry].name;
            let check = button(
                &format!("Check with {name}"),
                sel!(checkChange:),
                "Another model looks at this change first; it can't change anything",
            );
            check.setBordered(false);
            check.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            check.setTag(entry as isize);
            check
        });
        let always = button(
            "Always allow",
            sel!(alwaysAllowTool:),
            "Approve this, and don’t ask again in this chat",
        );
        always.setBordered(false);
        always.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        let approve = button("Approve  ↩", sel!(approveTool:), "Let it run (Return)");
        approve.setAccessibilityLabel(Some(ns_string!("Approve")));
        let gap = NSView::new(mtm);
        gap.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let buttons = NSStackView::new(mtm);
        buttons.setSpacing(8.0);
        buttons.addArrangedSubview(&deny);
        if let Some(check) = &check {
            buttons.addArrangedSubview(check);
        }
        for view in [&gap as &NSView, &always, &approve] {
            buttons.addArrangedSubview(view);
        }
        panel.addArrangedSubview(&buttons);
        buttons
            .widthAnchor()
            .constraintEqualToAnchor(&panel.widthAnchor())
            .setActive(true);

        list.addArrangedSubview(&panel);
        panel
            .widthAnchor()
            .constraintEqualToAnchor(&list.widthAnchor())
            .setActive(true);
        // The card's edge darkens while it waits.
        let card = unsafe { list.superview().and_then(|inside| inside.superview()) }
            .and_then(|view| view.downcast::<NSBox>().ok());
        if let Some(card) = &card {
            card.setBorderColor(&NSColor::secondaryLabelColor());
        }
        let first = ask.details.first().map(|(_, v)| v.as_str()).unwrap_or("");
        self.views().status.wait(first);
        let mut change = ask.reason.clone();
        for (key, value) in &ask.details {
            change.push_str(&format!("\n{key}: {value}"));
        }
        if !ask.diff.is_empty() {
            change.push('\n');
            for line in &ask.diff {
                let (mark, words) = match line {
                    tools::DiffLine::Same(w) => (' ', w),
                    tools::DiffLine::Out(w) => ('-', w),
                    tools::DiffLine::In(w) => ('+', w),
                    tools::DiffLine::Skip(_) => {
                        change.push_str("\n…");
                        continue;
                    }
                };
                change.push_str(&format!("\n{mark}{words}"));
            }
        }
        *self.ivars().pending.borrow_mut() = Some(Pending {
            reply,
            tool: ask.tool,
            chat,
            panel,
            card,
            change,
        });
        self.scroll_to_bottom();
    }

    /// Draws a search's cards again once its sites' logos are in.
    fn tick_favicons(&self) {
        let ready: Vec<usize> = {
            let mut waiting = self.ivars().favicons.borrow_mut();
            let mut ready = Vec::new();
            waiting.retain(|(index, answer)| match answer.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => true,
                _ => {
                    ready.push(*index);
                    false
                }
            });
            ready
        };
        for index in ready {
            if let Some(search) = self.ivars().searches.borrow().get(index) {
                search
                    .card
                    .redraw(self.mtm(), &search.sources, self, index, search.first_link);
            }
        }
    }

    /// Works out every provider's status off the main thread, after first
    /// running `sign_in`'s official sign-in when given.
    fn check_providers(&self, sign_in: Option<crate::cli::Agent>) {
        if self.ivars().providers_check.borrow().is_some() {
            return;
        }
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Some(agent) = sign_in {
                let _ = crate::cli::sign_in(agent);
            }
            let _ = tell.send((crate::providers_view::check(), sign_in.is_some()));
        });
        *self.ivars().providers_check.borrow_mut() = Some(heard);
    }

    /// After a task ends, its chat goes on in the project it came from.
    fn back_to_project(&self, origin: Option<PathBuf>) {
        let id = self.ivars().current.get();
        if let Some(chat) = self
            .ivars()
            .chats
            .borrow_mut()
            .iter_mut()
            .find(|c| c.id == id)
        {
            chat.folder = origin.clone();
        }
        *self.ivars().workspace.borrow_mut() = origin.clone();
        let _ = self.ivars().session.commands.send(Command::Move {
            chat: id,
            folder: origin,
        });
        // Shown again, so the folder in the message box says the project.
        self.show_chat(id);
        self.refresh_git();
        self.reload_sidebar();
    }

    /// The git view's status line, while it is open.
    fn git_status(&self, words: &str) {
        if let Some(controls) = self.ivars().git_controls.borrow().as_ref() {
            controls.status.setStringValue(&NSString::from_str(words));
        }
    }

    fn tick_git(&self) {
        let done = match &*self.ivars().git_job.borrow() {
            Some(heard) => match heard.try_recv() {
                Ok(done) => Some(done),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => None,
            },
            None => return,
        };
        self.ivars().git_job.take();
        match done {
            Some(GitJob::Message(Some(words))) => {
                if let Some(controls) = self.ivars().git_controls.borrow().as_ref() {
                    controls.message.setStringValue(&NSString::from_str(&words));
                }
                self.git_status("Read it over, change it if you like, then Commit all.");
            }
            Some(GitJob::Message(None)) | None => {
                self.git_status("No model could write it; write the message yourself.");
            }
            Some(GitJob::Pushed(Ok(words))) => {
                if let Some(controls) = self.ivars().git_controls.borrow_mut().take() {
                    controls.popover.close();
                }
                self.toast(&words);
                self.refresh_git();
            }
            Some(GitJob::Pushed(Err(problem))) => {
                self.git_status(&format!("Couldn't push: {problem}"));
            }
        }
    }

    fn tick_providers(&self) {
        let done = match &*self.ivars().providers_check.borrow() {
            Some(heard) => match heard.try_recv() {
                Ok(done) => Some(Some(done)),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => Some(None),
            },
            None => None,
        };
        let Some(done) = done else {
            return;
        };
        self.ivars().providers_check.take();
        if let Some((found, signed)) = done {
            if signed {
                // New models for the picker after a sign-in.
                crate::picker::refresh_entries();
            }
            if let Some(window) = self.ivars().providers_window.get() {
                window.update(&found);
            }
            *self.ivars().providers_found.borrow_mut() = found;
        }
    }

    fn tick_check(&self) {
        let done = match &*self.ivars().check.borrow() {
            Some((answer, label)) => match answer.try_recv() {
                Ok(done) => Some((done, label.clone())),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => Some((
                    (Err("The check stopped.".into()), Default::default(), 0),
                    label.clone(),
                )),
            },
            None => None,
        };
        if let Some(((result, spent, seconds), label)) = done {
            // What the check cost, said every time.
            let cost = if spent.total() > 0 {
                format!("\n{seconds}s · {}", spent.words())
            } else {
                String::new()
            };
            let result = result.map(|w| w + &cost).map_err(|p| p + &cost);
            self.ivars().check.take();
            match result {
                Ok(words) => {
                    let color = if words.starts_with("Looks right") {
                        NSColor::systemGreenColor()
                    } else {
                        NSColor::systemOrangeColor()
                    };
                    label.setStringValue(&NSString::from_str(&words));
                    label.setTextColor(Some(&color));
                }
                Err(problem) => {
                    label.setStringValue(&NSString::from_str(&problem));
                    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                }
            }
        }
    }

    /// Answers the waiting tool call, and leaves the answer in its card.
    fn decide(&self, allow: bool, always: bool) {
        let Some(pending) = self.ivars().pending.take() else {
            return;
        };
        let _ = pending.reply.send(allow);
        if always {
            self.ivars()
                .always
                .borrow_mut()
                .push((pending.chat, pending.tool.clone()));
        }
        if let Some(card) = &pending.card {
            card.setBorderColor(&NSColor::separatorColor());
        }
        let list = unsafe { pending.panel.superview() }
            .and_then(|view| view.downcast::<NSStackView>().ok());
        pending.panel.removeFromSuperview();
        let words = match (allow, always) {
            (false, _) => "Denied",
            (true, false) => "Approved",
            (true, true) => "Approved, and allowed for the rest of this chat",
        };
        if let Some(list) = list {
            self.answer_line(&list, allow, words);
        }
        self.views().status.resume();
    }

    /// A check or a cross and a few words, under a tool card's header.
    fn answer_line(&self, list: &NSStackView, ok: bool, words: &str) {
        let (row, icon) = status::finished_row(self.mtm(), ok, words);
        self.ivars().fresh_icons.borrow_mut().push(icon);
        list.addArrangedSubview(&row);
    }

    /// Puts a Copy button at the right end of a tool card's header.
    fn add_copy_button(&self, list: &NSStackView, output: &str) {
        let Some(header) = list.arrangedSubviews().firstObject() else {
            return;
        };
        let Ok(header) = header.downcast::<NSStackView>() else {
            return;
        };
        let copy = symbol_button(self.mtm(), "doc.on.doc", "", self, sel!(copyOutput:));
        copy.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        copy.setToolTip(Some(ns_string!("Copy the output")));
        copy.setAccessibilityLabel(Some(ns_string!("Copy the output")));
        let mut copies = self.ivars().copies.borrow_mut();
        copy.setTag(copies.len() as NSInteger);
        copies.push(output.to_string());
        header.addArrangedSubview(&copy);
    }

    /// Flips the round button between Send and Stop and shows the status line.
    fn set_running(&self, chat: Option<u64>) {
        let views = self.views();
        let loaded = self.ivars().loaded.get();
        self.ivars().running.set(chat);
        if chat.is_some() {
            self.ivars().busy.borrow_mut().insert(loaded);
        } else {
            self.ivars().busy.borrow_mut().remove(&loaded);
            if self.ivars().inline.get() == Some(loaded) {
                self.ivars().inline.set(None);
            }
            // A turn may have changed files.
            self.refresh_git();
        }
        // The sidebar's "working" dots follow the running chats.
        self.reload_sidebar();
        if chat.is_none() {
            self.set_send_running(None);
        }
        if loaded == self.ivars().current.get() {
            views
                .checkpoints
                .set_busy(chat.is_some() && chat == Some(self.ivars().current.get()));
        }
        if chat.is_some() {
            // A new turn: the timer starts again from zero.
            self.ivars().started_at.set(Some(Instant::now()));
            self.set_status(Kind::Thinking, "Thinking", "");
            self.refresh_status();
        }
        self.place_status();
    }
}

/// Turns a tool's description, such as "Read notes.txt", into what the
/// status line shows: an icon, a verb, and what it is working on.
fn activity(description: &str) -> (Kind, &'static str, &str) {
    let (verb, rest) = description.split_once(' ').unwrap_or((description, ""));
    if let Some(query) = description.strip_prefix(SEARCH_PREFIX) {
        return (Kind::Researching, "Researching", query);
    }
    match verb {
        "Read" | "List" => (Kind::Analyzing, "Reading", rest),
        "Run" => (Kind::Analyzing, "Running", rest),
        "Write" | "Edit" => (Kind::Writing, "Writing", rest),
        _ => (Kind::Thinking, "Working", description),
    }
}

// ---- Small builders for the pieces the window is made of.

fn mono(size: f64) -> Retained<NSFont> {
    unsafe { NSFont::monospacedSystemFontOfSize_weight(size, NSFontWeightRegular) }
}

/// A selectable label that wraps onto more lines instead of widening the window.
pub(crate) fn text(
    mtm: MainThreadMarker,
    string: &str,
    font: &NSFont,
    color: &NSColor,
) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(string.trim_end()), mtm);
    label.setFont(Some(font));
    label.setTextColor(Some(color));
    label.setSelectable(true);
    label.setTranslatesAutoresizingMaskIntoConstraints(false);
    label.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    label
}

/// Whether a page read came back as a failure in so many words: Claude
/// Code reports a blocked page as an ordinary answer.
fn page_failed(output: &str) -> bool {
    let start: String = output
        .chars()
        .take(200)
        .collect::<String>()
        .to_ascii_lowercase();
    start.starts_with("the server returned http")
        || start.starts_with("failed to fetch")
        || start.starts_with("error")
        || start.contains("request failed with status code")
}

/// An SF Symbol, Apple's built-in icon set, at the given point size.
pub(crate) fn symbol(name: &str, size: f64) -> Retained<NSImage> {
    crate::icons::icon(name, size)
}

/// The files in a drag, if it carries any.
fn dropped_files(drag: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let board = drag.draggingPasteboard();
    board
        .pasteboardItems()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.stringForType(unsafe { NSPasteboardTypeFileURL }))
                .filter_map(|url| NSURL::URLWithString(&url))
                .filter_map(|url| url.path())
                .map(|path| PathBuf::from(path.to_string()))
                .filter(|path| path.is_file())
                .collect()
        })
        .unwrap_or_default()
}

/// A borderless button with an icon in front of its title.
fn symbol_button(
    mtm: MainThreadMarker,
    icon: &str,
    title: &str,
    target: &Delegate,
    action: Sel,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_image_target_action(
            &NSString::from_str(title),
            &symbol(icon, 13.0),
            Some(target),
            Some(action),
            mtm,
        )
    };
    button.setBordered(false);
    button.setImagePosition(NSCellImagePosition::ImageLeading);
    button.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    button.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    button
}

/// A rounded, softly filled box. The fill and border are system colors, so
/// light and dark mode both work without extra code.
pub(crate) fn card(mtm: MainThreadMarker, radius: f64) -> Retained<NSBox> {
    let card = NSBox::new(mtm);
    card.setBoxType(NSBoxType::Custom);
    card.setTitlePosition(NSTitlePosition::NoTitle);
    card.setCornerRadius(radius);
    card.setBorderWidth(1.0);
    card.setBorderColor(&crate::orb::line_color());
    card.setFillColor(&crate::orb::card_color());
    card.setContentViewMargins(NSSize::new(0.0, 0.0));
    card
}

/// Who speaks next in a discussion: the model's logo, name and part.
fn speaker_row(mtm: MainThreadMarker, logo: &str, name: &str, role: &str) -> Retained<NSView> {
    speaker_line(mtm, logo, name, role).0
}

/// A speaker row, and its role words, which a debate updates when the turn
/// ends.
fn speaker_line(
    mtm: MainThreadMarker,
    logo: &str,
    name: &str,
    role: &str,
) -> (Retained<NSView>, Retained<NSTextField>) {
    let row = NSView::new(mtm);
    let line = NSStackView::new(mtm);
    line.setSpacing(6.0);
    if !logo.is_empty() {
        let icon = NSImageView::imageViewWithImage(
            &crate::icons::colored(logo, 13.0, &NSColor::labelColor()),
            mtm,
        );
        line.addArrangedSubview(&icon);
    }
    let who = text(
        mtm,
        name,
        &NSFont::systemFontOfSize_weight(12.5, unsafe { NSFontWeightSemibold }),
        &NSColor::labelColor(),
    );
    who.setSelectable(false);
    let what = text(
        mtm,
        role,
        &NSFont::systemFontOfSize(12.5),
        &NSColor::secondaryLabelColor(),
    );
    what.setSelectable(false);
    line.addArrangedSubview(&who);
    line.addArrangedSubview(&what);
    add(&row, &line);
    pin_y(&line, &row, 4.0);
    line.leadingAnchor()
        .constraintEqualToAnchor(&row.leadingAnchor())
        .setActive(true);
    (row, what)
}

/// A quiet line across the column where a chat was rewound.
fn rewound_row(mtm: MainThreadMarker, words: &str) -> Retained<NSView> {
    divider_row(mtm, "arrow.counterclockwise", words)
}

/// A thin line across the chat with a few words in the middle, for
/// something that happened to the chat rather than in it.
fn divider_row(mtm: MainThreadMarker, symbol_name: &str, words: &str) -> Retained<NSView> {
    let row = NSView::new(mtm);
    let icon = NSImageView::imageViewWithImage(&symbol(symbol_name, 10.0), mtm);
    icon.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
    let label = text(
        mtm,
        words,
        &NSFont::systemFontOfSize(11.5),
        &NSColor::secondaryLabelColor(),
    );
    label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let middle = NSStackView::new(mtm);
    middle.setSpacing(6.0);
    middle.addArrangedSubview(&icon);
    middle.addArrangedSubview(&label);
    let left = NSBox::new(mtm);
    left.setBoxType(NSBoxType::Separator);
    let right = NSBox::new(mtm);
    right.setBoxType(NSBoxType::Separator);
    let line = NSStackView::new(mtm);
    line.setSpacing(10.0);
    line.addArrangedSubview(&left);
    line.addArrangedSubview(&middle);
    line.addArrangedSubview(&right);
    left.widthAnchor()
        .constraintEqualToAnchor(&right.widthAnchor())
        .setActive(true);
    middle
        .setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    label.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    add(&row, &line);
    pin_x(&line, &row, 0.0);
    pin_y(&line, &row, 6.0);
    row
}

/// The user's message: a tinted bubble on the right side of the column.
fn user_row(mtm: MainThreadMarker, message: &str) -> Retained<NSView> {
    let row = NSView::new(mtm);
    let bubble = card(mtm, 14.0);
    bubble.setBorderWidth(0.0);
    // A light wash of whatever accent color the person chose in System Settings.
    bubble.setFillColor(&crate::orb::bubble_color());
    add(&row, &bubble);
    pin_y(&bubble, &row, 0.0);
    bubble
        .trailingAnchor()
        .constraintEqualToAnchor(&row.trailingAnchor())
        .setActive(true);
    bubble
        .leadingAnchor()
        .constraintGreaterThanOrEqualToAnchor_constant(&row.leadingAnchor(), 80.0)
        .setActive(true);

    let shown = crate::attach::shown(message);
    let label = text(
        mtm,
        &shown,
        &NSFont::systemFontOfSize(14.0),
        &NSColor::labelColor(),
    );
    let inside = bubble.contentView().unwrap();
    add(&inside, &label);
    pin_x(&label, &inside, 12.0);
    pin_y(&label, &inside, 8.0);
    row
}

/// A card for one tool call: an icon and what the tool is doing. The tool's
/// output is added to the returned stack when it finishes.
fn tool_card(
    mtm: MainThreadMarker,
    description: &str,
) -> (Retained<NSView>, Retained<NSStackView>) {
    let icon = match description.split(' ').next().unwrap_or("") {
        "Read" => "doc.text",
        "List" => "folder",
        "Write" | "Edit" => "pencil",
        "Run" => "terminal.card",
        "Search" => "globe",
        _ => "wrench.and.screwdriver",
    };
    let image = NSImageView::imageViewWithImage(&symbol(icon, 12.0), mtm);
    image.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    let medium = unsafe { NSFont::monospacedSystemFontOfSize_weight(12.0, NSFontWeightMedium) };
    let title = text(mtm, description, &medium, &NSColor::labelColor());
    let header = NSStackView::new(mtm);
    header.setSpacing(6.0);
    header.addArrangedSubview(&image);
    header.addArrangedSubview(&title);

    let list = NSStackView::new(mtm);
    list.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    list.setAlignment(NSLayoutAttribute::Leading);
    list.setSpacing(6.0);
    list.addArrangedSubview(&header);
    // The header spans the card and the title soaks up the spare width, so a
    // Copy button added later lands at the right edge.
    header
        .widthAnchor()
        .constraintEqualToAnchor(&list.widthAnchor())
        .setActive(true);
    title.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    image
        .setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);

    let card = card(mtm, 10.0);
    let inside = card.contentView().unwrap();
    add(&inside, &list);
    pin_x(&list, &inside, 12.0);
    pin_y(&list, &inside, 9.0);
    (Retained::into_super(card), list)
}

/// A switch in the message box (Search, Compare): the text color while
/// on, the plain grey of the other controls while off. Off used to be a
/// fainter grey, too close to on to tell apart, and too faint to read.
/// VoiceOver hears "on" or "off", so the state isn't told by color alone.
fn globe_look(globe: &NSButton, on: bool) {
    let tint = if on {
        crate::orb::ember()
    } else {
        NSColor::secondaryLabelColor()
    };
    globe.setContentTintColor(Some(&tint));
    let state = NSString::from_str(if on { "on" } else { "off" });
    // SAFETY: a string is a valid accessibility value for a button.
    unsafe { globe.setAccessibilityValue(Some(&state)) };
}

/// The model Compare last used, by its place in the picker's list.
/// The models that can talk it over with the picked one: Claude and
/// ChatGPT models, as models on this Mac can't.
fn partners(picker: &crate::picker::Picker) -> Vec<usize> {
    let entries = crate::picker::entries();
    picker
        .others()
        .into_iter()
        .filter(|&i| {
            entries[i]
                .model
                .as_deref()
                .and_then(crate::cli::plan_model)
                .is_some()
        })
        .collect()
}

fn remembered_compare() -> Option<usize> {
    let key = NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("CompareWith"))?;
    let key = key.to_string();
    crate::picker::entries()
        .iter()
        .position(|e| crate::picker::favorite_key(e) == key)
}

fn copy_text(words: &str) {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    pasteboard.setString_forType(&NSString::from_str(words), unsafe {
        NSPasteboardTypeString
    });
}

/// An SF Symbol turned by `degrees` around its middle, for the spinning
/// Retry icon. It stays a template, so the button can still tint it.
fn turned(name: &str, size: f64, degrees: f64) -> Retained<NSImage> {
    let icon = symbol(name, size);
    let bounds = icon.size();
    let draw = RcBlock::new(move |rect: NSRect| -> Bool {
        let turn = NSAffineTransform::transform();
        turn.translateXBy_yBy(rect.size.width / 2.0, rect.size.height / 2.0);
        turn.rotateByDegrees(degrees);
        turn.translateXBy_yBy(-rect.size.width / 2.0, -rect.size.height / 2.0);
        turn.concat();
        icon.drawInRect(rect);
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(bounds, false, &draw);
    image.setTemplate(true);
    image
}

/// A Copy button shows a check mark for a moment.
fn flash_check(button: &NSButton) {
    let size = 12.0;
    button.setImage(Some(&symbol("checkmark", size)));
    let button = button.retain();
    after(1.6, move || {
        button.setImage(Some(&symbol("doc.on.doc", size)))
    });
}

/// Runs `action` once on the main thread after a delay.
fn after(seconds: f64, action: impl Fn() + 'static) {
    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| action());
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, false, &block) };
}

/// Keeps long tool output from taking over the transcript.
fn first_lines(output: &str, max: usize) -> String {
    let total = output.lines().count();
    if total <= max {
        return output.to_string();
    }
    let shown: Vec<&str> = output.lines().take(max).collect();
    format!("{}\n… {} more lines", shown.join("\n"), total - max)
}

// ---- Auto Layout helpers. A constraint is a rule such as "this view's left
// edge sits 12 points inside that view's left edge".

pub(crate) fn add(parent: &NSView, child: &NSView) {
    child.setTranslatesAutoresizingMaskIntoConstraints(false);
    parent.addSubview(child);
}

/// Pins the left and right edges of `view` inside `outer`.
pub(crate) fn pin_x(view: &NSView, outer: &NSView, inset: f64) {
    view.leadingAnchor()
        .constraintEqualToAnchor_constant(&outer.leadingAnchor(), inset)
        .setActive(true);
    view.trailingAnchor()
        .constraintEqualToAnchor_constant(&outer.trailingAnchor(), -inset)
        .setActive(true);
}

/// Pins the top and bottom edges of `view` inside `outer`.
pub(crate) fn pin_y(view: &NSView, outer: &NSView, inset: f64) {
    view.topAnchor()
        .constraintEqualToAnchor_constant(&outer.topAnchor(), inset)
        .setActive(true);
    view.bottomAnchor()
        .constraintEqualToAnchor_constant(&outer.bottomAnchor(), -inset)
        .setActive(true);
}

/// Centers `view` in `outer` as a readable column: as wide as the space
/// allows (minus margins), but never wider than `COLUMN_WIDTH`.
fn column_width(view: &NSView, outer: &NSView) {
    view.centerXAnchor()
        .constraintEqualToAnchor(&outer.centerXAnchor())
        .setActive(true);
    view.widthAnchor()
        .constraintLessThanOrEqualToConstant(COLUMN_WIDTH)
        .setActive(true);
    view.widthAnchor()
        .constraintLessThanOrEqualToAnchor_constant(&outer.widthAnchor(), -48.0)
        .setActive(true);
    // As wide as those two allow. It stays under 500, the level at which a
    // constraint may resize the window: tied to the window's width at 750,
    // it held the window at the column's width, so it couldn't be stretched.
    let fill = view.widthAnchor().constraintEqualToConstant(COLUMN_WIDTH);
    fill.setPriority(490.0);
    fill.setActive(true);
    // A stack view hugs its contents harder than that by default.
    view.setContentHuggingPriority_forOrientation(100.0, NSLayoutConstraintOrientation::Horizontal);
}

// ---- Menus and startup.

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: &str,
) -> Retained<NSMenuItem> {
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}

/// Adds one top-level menu (such as "File") with its items to the menu bar.
fn add_menu(
    mtm: MainThreadMarker,
    bar: &NSMenu,
    title: &str,
    items: &[(&str, Option<Sel>, &str)],
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    for (item_title, action, key) in items {
        if item_title.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        } else {
            menu.addItem(&menu_item(mtm, item_title, *action, key));
        }
    }
    let holder = menu_item(mtm, title, None, "");
    holder.setSubmenu(Some(&menu));
    bar.addItem(&holder);
    menu
}

/// The standard Mac menu bar. Items with no target travel the responder
/// chain, which is how Copy and Paste reach whichever view has focus.
fn build_menus(mtm: MainThreadMarker, app: &NSApplication) {
    let bar = NSMenu::new(mtm);
    add_menu(
        mtm,
        &bar,
        "Gerb",
        &[
            ("About Gerb", Some(sel!(orderFrontStandardAboutPanel:)), ""),
            ("", None, ""),
            ("Settings…", Some(sel!(showSettings:)), ","),
            ("", None, ""),
            ("Hide Gerb", Some(sel!(hide:)), "h"),
            ("Quit Gerb", Some(sel!(terminate:)), "q"),
        ],
    );
    add_menu(
        mtm,
        &bar,
        "File",
        &[
            ("New Chat", Some(sel!(newChat:)), "n"),
            ("Open Folder…", Some(sel!(openFolder:)), "o"),
            ("Command Menu…", Some(sel!(showPalette:)), "k"),
            ("", None, ""),
            ("Close Window", Some(sel!(performClose:)), "w"),
        ],
    );
    add_menu(
        mtm,
        &bar,
        "Edit",
        &[
            ("Undo", Some(sel!(undo:)), "z"),
            ("Redo", Some(sel!(redo:)), "Z"),
            ("", None, ""),
            ("Cut", Some(sel!(cut:)), "x"),
            ("Copy", Some(sel!(copy:)), "c"),
            ("Paste", Some(sel!(paste:)), "v"),
            ("Select All", Some(sel!(selectAll:)), "a"),
        ],
    );
    let window_menu = add_menu(
        mtm,
        &bar,
        "Window",
        &[
            ("Minimize", Some(sel!(performMiniaturize:)), "m"),
            ("Zoom", Some(sel!(performZoom:)), ""),
        ],
    );
    app.setWindowsMenu(Some(&window_menu));
    app.setMainMenu(Some(&bar));
}

/// A file change as a diff, in a quiet box: one mono line per row, with a
/// tinted band for lines that go or come. Long diffs scroll.
fn diff_view(mtm: MainThreadMarker, diff: &[crate::tools::DiffLine]) -> Retained<NSView> {
    use crate::tools::DiffLine;
    const MAX_ROWS: usize = 400;
    let rows = NSStackView::new(mtm);
    rows.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    rows.setAlignment(NSLayoutAttribute::Leading);
    rows.setSpacing(0.0);
    for line in diff.iter().take(MAX_ROWS) {
        let (sign, words, tint) = match line {
            DiffLine::Same(t) => (" ", t.clone(), None),
            DiffLine::Out(t) => ("\u{2212}", t.clone(), Some(NSColor::systemRedColor())),
            DiffLine::In(t) => ("+", t.clone(), Some(NSColor::systemGreenColor())),
            DiffLine::Skip(n) => (
                " ",
                match n {
                    1 => "\u{22EF} 1 line".to_string(),
                    n => format!("\u{22EF} {n} lines"),
                },
                None,
            ),
        };
        let color = match (&tint, line) {
            (Some(tint), _) => tint.clone(),
            (None, DiffLine::Skip(_)) => NSColor::tertiaryLabelColor(),
            _ => NSColor::secondaryLabelColor(),
        };
        let band = card(mtm, 0.0);
        band.setBorderWidth(0.0);
        let fill: Retained<NSColor> = match &tint {
            Some(tint) => tint.colorWithAlphaComponent(0.12),
            None => NSColor::clearColor(),
        };
        band.setFillColor(&fill);
        let label = text(mtm, &format!("{sign} {words}"), &mono(11.5), &color);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label.setMaximumNumberOfLines(1);
        let inside = band.contentView().unwrap();
        add(&inside, &label);
        pin_x(&label, &inside, 10.0);
        pin_y(&label, &inside, 1.0);
        rows.addArrangedSubview(&band);
        band.widthAnchor()
            .constraintEqualToAnchor(&rows.widthAnchor())
            .setActive(true);
    }
    if diff.len() > MAX_ROWS {
        rows.addArrangedSubview(&text(
            mtm,
            &format!("  and {} more lines", diff.len() - MAX_ROWS),
            &NSFont::systemFontOfSize(11.0),
            &NSColor::secondaryLabelColor(),
        ));
    }
    let flipped: Retained<FlippedView> =
        unsafe { msg_send![super(FlippedView::alloc(mtm).set_ivars(())), init] };
    flipped.setTranslatesAutoresizingMaskIntoConstraints(false);
    add(&flipped, &rows);
    pin_x(&rows, &flipped, 0.0);
    pin_y(&rows, &flipped, 6.0);
    let scroll = NSScrollView::new(mtm);
    scroll.setDocumentView(Some(&flipped));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
    flipped
        .widthAnchor()
        .constraintEqualToAnchor(&scroll.contentView().widthAnchor())
        .setActive(true);
    // As tall as the diff, up to about 16 lines.
    let tall = scroll
        .heightAnchor()
        .constraintEqualToAnchor_multiplier(&flipped.heightAnchor(), 1.0);
    tall.setPriority(250.0);
    tall.setActive(true);
    scroll
        .heightAnchor()
        .constraintLessThanOrEqualToConstant(300.0)
        .setActive(true);
    let box_ = card(mtm, 8.0);
    box_.setBorderWidth(0.0);
    box_.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.05));
    let inside = box_.contentView().unwrap();
    add(&inside, &scroll);
    pin_x(&scroll, &inside, 0.0);
    pin_y(&scroll, &inside, 0.0);
    Retained::into_super(box_)
}

/// `gerb <folder>` opens straight into that folder, like `code .`.
/// Otherwise Gerb starts blank.
fn start_folder() -> Option<PathBuf> {
    let arg = std::env::args().nth(1)?;
    let path = std::fs::canonicalize(arg).ok()?;
    path.is_dir().then_some(path)
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("the UI must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    build_menus(mtm, &app);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.run();
}

/// Pinned chats, kept between launches.
fn load_pinned() -> Vec<u64> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(ns_string!("PinnedChats"))
        .map(|s| s.to_string())
        .unwrap_or_default()
        .split(',')
        .filter_map(|id| id.trim().parse().ok())
        .collect()
}

fn save_pinned(pinned: &[u64]) {
    let list: Vec<String> = pinned.iter().map(u64::to_string).collect();
    // SAFETY: a string is a property-list value.
    unsafe {
        NSUserDefaults::standardUserDefaults().setObject_forKey(
            Some(&NSString::from_str(&list.join(","))),
            ns_string!("PinnedChats"),
        );
    }
}

/// The plan usage the agents last reported, kept between launches. A limit
/// that has reset since is left out.
fn load_limits() -> HashMap<&'static str, crate::limits::PlanLimit> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut limits = HashMap::new();
    for plan in ["Claude", "ChatGPT"] {
        let saved = NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str(&format!("PlanUse{plan}")))
            .map(|s| s.to_string());
        if let Some(limit) = saved.and_then(|s| crate::limits::PlanLimit::from_saved(plan, &s)) {
            if limit.resets_at > now {
                limits.insert(plan, limit);
            }
        }
    }
    limits
}

/// The git view's controls while it is open.
struct GitControls {
    message: Retained<NSTextField>,
    status: Retained<NSTextField>,
    popover: Retained<NSPopover>,
}

/// Git work done off the main thread.
enum GitJob {
    Message(Option<String>),
    Pushed(Result<String, String>),
}

/// A commit message for the folder's changes, written by a model on this
/// Mac when there is one (free), else by the picked plan's smallest model.
fn write_commit_message(
    folder: &std::path::Path,
    plan: Option<(crate::cli::Agent, String)>,
) -> Option<String> {
    let changes = crate::git::summary_for_message(folder);
    let ask = format!(
        "Write a git commit message for these changes: one short line in the imperative, \
         under 72 characters, saying what changed and why if it's clear. No prefix such as \
         feat:, no quotes, no period at the end. Answer only with JSON: \
         {{\"message\": \"...\"}}\n\n{changes}"
    );
    let from_json = |text: &str| -> Option<String> {
        let json = &text[text.find('{')?..=text.rfind('}')?];
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let line = value["message"].as_str()?.lines().next()?.trim();
        // Starting with a capital, as commit messages do.
        let mut chars = line.chars();
        let first = chars.next()?;
        Some(first.to_uppercase().chain(chars).collect())
    };
    if let Some(model) = crate::memory::local_model() {
        let answer = crate::ollama::ask_json(
            &model,
            "You write git commit messages.",
            &ask,
            std::time::Duration::from_secs(60),
        );
        if let Some(line) = answer.and_then(|v| from_json(&v.to_string())) {
            return Some(line);
        }
    }
    let (agent, name) = plan?;
    let small = crate::cli::smallest_model(agent, &name);
    from_json(&crate::cli::ask_once(agent, &small, &ask)?)
}

/// A plain push button that sends `action` to `target`.
fn push_button(
    mtm: MainThreadMarker,
    title: &str,
    target: &AnyObject,
    action: Sel,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    button.setBezelStyle(NSBezelStyle::Push);
    button
}
