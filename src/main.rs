//! Gerb: a native macOS AI agent harness.

mod agent;
mod attach;
mod checkpoints;
mod cli;
mod context;
mod discuss;
mod favicon;
mod git;
mod handoff;
mod icons;
mod lane;
mod limits;
mod markdown;
mod memory;
#[cfg(test)]
mod memory_eval;
mod memory_view;
mod notify;
mod ollama;
mod orb;
mod page;
mod palette;
mod picker;
mod picture;
mod plan;
mod prompt;
mod providers_view;
mod reply;
mod rewind;
mod search;
mod session;
mod settings;
mod sidebar;
mod standin;
mod status;
mod store;
mod tasks;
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
    // `Gerb --tools <folder> <web>` is Gerb's own tools as a tool server.
    if let [_, flag, folder, web, rest @ ..] = args.as_slice() {
        if flag == "--tools" {
            let socket = rest.first().map(std::path::Path::new);
            tools::serve_tools(std::path::Path::new(folder), web == "1", socket);
        }
    }
    // `Gerb --memory <chat> <folder> <notes>` is Gerb Memory as a tool server.
    if let [_, flag, chat, folder, notes] = args.as_slice() {
        if flag == "--memory" {
            memory::serve(
                chat.parse().unwrap_or(0),
                std::path::Path::new(folder),
                std::path::Path::new(notes),
            );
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
