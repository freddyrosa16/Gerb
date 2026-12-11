//! Gerb: a native macOS AI agent harness.

mod agent;
mod attach;
mod checkpoints;
mod cli;
mod compare;
mod compare_view;
mod context;
mod discuss;
mod favicon;
mod git;
mod handoff;
mod icons;
mod limits;
mod markdown;
mod notify;
mod ollama;
mod orb;
mod page;
mod palette;
mod picker;
mod picture;
mod plan;
mod prompt;
mod reply;
mod rewind;
mod search;
mod session;
mod settings;
mod sidebar;
mod standin;
mod status;
mod store;
mod toaster;
mod tools;
mod ui;

fn main() {
    // `gerb --icon <file>` draws the app icon and exits; bundle.sh uses it.
    let args: Vec<String> = std::env::args().collect();
    // `Gerb --approve <socket>` is Claude Code's approval hook; see cli.rs.
    if let [_, flag, socket] = args.as_slice() {
        if flag == "--approve" {
            cli::approve_hook(socket);
        }
    }
    // `Gerb --reader` is Gerb's page reader as a tool server, for Codex.
    if let [_, flag] = args.as_slice() {
        if flag == "--reader" {
            tools::serve_reader();
        }
    }
    if let [_, flag, url] = args.as_slice() {
        if flag == "--read-page" {
            tools::read_page_command(url);
        }
    }
    if let [_, flag, path] = args.as_slice() {
        if flag == "--icon" {
            if let Err(error) = orb::write_icon(path) {
                eprintln!("{error}");
                std::process::exit(1);
            }
            return;
        }
    }
    ui::run();
}
