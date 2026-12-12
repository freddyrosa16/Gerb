# Gerb

Gerb is a native macOS AI agent harness written in Rust.

A harness is the program around a model: it shows the chat, runs the tools the
model asks for, and asks you before anything risky happens. Gerb does this in
one small binary (about 1 MB, icons included) with no web view and no runtime. Every control
in the window is a real AppKit control driven from Rust.

![Gerb window](docs/screenshot.png)

## Models

Gerb is the harness and a model is only the brain: Gerb's own code runs the
tools, the approvals, the memory and the checkpoints, for every model. The
brain comes from one of three providers, listed with their status in the
Providers window (Settings, Models, or the command menu): your Claude plan,
your ChatGPT plan, or models on this Mac.

Local models run through [Ollama](https://ollama.com), so they are
free, private (nothing leaves the Mac) and need no account or key. Install
Ollama, pull a model that can use tools, and Gerb finds it at launch:

```sh
ollama pull qwen3.5:4b
```

The model picker lists every model Ollama has. Gerb picks the one closest to
4B parameters, which is quick on a laptop and good with tools. Replies stream
in as the model writes them, and Quick turns the model's thinking off while
Think and Think deeply turn it on.

The model works as an agent: it reads files, lists folders, edits and writes
files, and runs commands by itself, one step after another, until the job is
done. Anything that changes your Mac stops at an approval card first, with a
diff for every file change.

![Gerb fixing a bug, with a diff to approve](docs/agent.png)

### Claude and ChatGPT with your own plans

Gerb can also use Claude through a Claude plan and ChatGPT through a ChatGPT
plan, with no API keys. It doesn't sign in to Anthropic or OpenAI itself and
never touches their tokens. It runs their official agents, unmodified, signed
in with your own account:

- **Claude** runs [Claude Code](https://claude.com/claude-code). Sign in once
  with `claude auth login`. Anthropic's terms allow this: you sign in to the
  unmodified Claude Code with your own plan.
- **ChatGPT** runs [Codex](https://developers.openai.com/codex), which also
  ships inside the ChatGPT app. Sign in with `codex login` or in the app.

The model picker lists each plan's own models: Codex's catalog for your
ChatGPT sign-in (`codex debug models`), and Claude Code's Fable, Opus, Sonnet
and Haiku, shown with the exact version each one means for your sign-in
(such as Opus 5.5), as Claude Code reports it when a session starts. A
signed-out plan has a Sign in button that runs the agent's own sign-in. In the
picker, under the model's description, chips offer that model's own effort
levels (low to max, and more where the model has them) and Fast where the
model has a fast mode. Every model starts at Medium. The model button shows
both, such as "Opus 5.5 · Medium". With a plan's model the send button just
sends; with a local model, holding it asks for more effort.

Each chat keeps its agent running between messages (closed after ten idle
minutes), so the next reply starts in about a second, and Codex can take a
message in the middle of a reply. Neither agent saves Gerb's chats
(`--no-session-persistence` for Claude Code, private threads for Codex), so
they don't show in the Claude or ChatGPT apps; Gerb keeps the chat, and an
agent started afresh gets it as a short account with your next message.

By default both agents work through Gerb's own tools, the same ones local
models use, instead of their built-in ones: Claude Code with its tools off and
Gerb's offered through `Gerb --tools`, Codex with its shell off and Gerb's
given as its "dynamic tools". Every read, edit, command and search then runs
in Gerb's code (`gerb_call` in `src/cli.rs`): changes and commands ask on an
approval card, and an agent repeating the very same call a third time is
stopped and told to try something else. On six coding tasks both ways passed
6 of 6; Gerb's tools used 46% fewer tokens with Fable and 6% fewer with
Astra. Settings, Tools switches back to the agents' own tools.

### Gerb Memory

Gerb keeps one memory for every model, in
`~/Library/Application Support/Gerb/memory.jsonl`. At the start of a chat the
model gets your notes, the ones that match your first message first; after
each turn a small model on this Mac (4B to 14B, through Ollama) reads only
your message and keeps what will still be true later, such as "I use pnpm"
or a rule for one project. With no local model, your plan's smallest model
does it. A note must quote your own words, so a file or a web page can't
plant one, and text that reads as orders or holds a secret is refused. A
changed preference replaces the old note. The Memory window (Settings, or
the command menu) lists every note with Forget. The design won against five
others, including Claude Code's own memory, on scripted tests in
`src/memory_eval.rs`.

The ring next to Search shows how full the model's context window is. Click
it for the context card: the tokens in use, a field of cells colored by part
(system prompt, tools, skills, conversation, memory) and a row per part. The
numbers come from the agents: Claude Code's turn usage, and the usage Codex
reports as it goes, which gives one total.

When the agent keeps a to-do list, it shows as a plan card in the chat: each
step's number turns into a spinner while it runs and into a check when it is
done, and the last row counts the steps and the time. Gerb switches Claude
Code's to-do tools on for this (`CLAUDE_CODE_ENABLE_TODO_TOOLS`).

Every turn is a checkpoint. The branch button at the top right of a chat
lists them; Rewind on one puts the folder's files back as they were after
that turn, and the next message starts Claude or ChatGPT afresh with the chat
as it stood after that turn, so the agent forgets what came after. The turns
left behind stay in the list and in the chat, faded, as an earlier attempt.
Gerb records the folder before and after each turn as git trees in a store
of its own (`~/Library/Application Support/Gerb/Checkpoints`), never in the
folder's own repository; files the folder's `.gitignore` leaves out are not
recorded.

When a reply finishes in a chat you aren't looking at, a toast in the top
right corner says so, with Open to go there. Toasts stack, fan out under the
pointer, pause their timer while you read, and go with a swipe, their close
button or Esc; F8 moves focus to them. When Gerb is in the background, a
finished reply or a question waiting for your OK becomes a macOS notification
instead, and clicking it opens that chat.

Gerb is one app for every account, so a chat isn't tied to one model.
Pick another model halfway and the chat goes with it: Claude Code and
Codex each keep their own session, and an agent that missed some turns gets
a short account of them with your next message. When a turn fails, say
because a plan's limit ran out, Gerb offers to continue with a model from
another account.

Talk it over, the button next to the "+", has a second Claude or ChatGPT
model work on your message with the one you picked; click it to pick which.
The model you picked answers and does the work; the other checks it rather
than redoing it, looking up only what it doubts, and agrees or gives at most
three points with sources. If it disagrees, the first answers those points,
and the other has a last word: four turns at most, and it stops as soon as
they agree. The chat says who won and the fact that settled it. Research on
model debates found the useful work happens in the first rounds, and on
three test questions this used 78% fewer tokens than the earlier six-turn
debate, with every answer still right. They work one at a time in
the real folder, so approvals and checkpoints work as usual, and Stop ends
it at any turn.

Second opinion is the button with a check in a speech bubble under any
reply. Your other model reads the request, the answer and a diff of the
files that turn changed, then says what is wrong or missing. It can read
the folder but not change it, and the chat's model is not switched; your
next message sees the review, so "fix those" works. Approval cards have
"Check with" another model too: it looks at the waiting change and answers
in a line or two before you approve. Neither runs unless you click, and both
run the reviewer at its lightest effort with only the request and the change,
so a check takes seconds and about as much of your plan as one short message. Big changes are
never cut off silently: the reviewer sees whole file diffs, smallest first,
while they fit, and every other file is listed with its size so it can open
one if it needs to. Data files such as CSVs, logs and images are listed, not
sent, and the reviewer checks the code that reads them; the line under the
reviewer's name says how much it saw.

After a comparison, "Which is better?" asks another model to judge the two
answers and their changes blind, as Side A and Side B, so it can't favor
its own maker; the better side is marked green. It takes a few seconds and
about 15k tokens, and only runs when clicked.

Attach files or images with the paperclip, or drop them on the window. Gerb
copies them to its own folder and names them in the message; nothing is
pasted in, so the model opens a file only if it needs it.

In a git repository, the branch and how many files changed show at the top
right. Click it for the git view: every changed file with its added and
removed lines, and the diff of the one you pick. It only reads; Gerb never
commits for you.

⌘K opens the command menu: type a few letters to run any command, switch to
any model, or jump to any chat. In an empty message box, Up and Down bring
back what you sent before, as in a terminal. When a model reasons before it
answers, a quiet "Thought for Ns" row keeps that reasoning; click it to read.

Settings (⌘,) holds web search, the token limits for
second opinions and quick checks, and the attachments Gerb keeps.

When a model may search the web, Gerb asks it to answer from the pages it
found rather than from memory, and ChatGPT searches the live web instead of
its cached copy, which can be months old. It goes to the company's own
site first and marks anything from blogs as unofficial. Searches and pages
read fold into one line once the answer starts; click it to see them.
Local models can open pages too, and are told today's date so they don't
take an old result for the latest. Without an Ollama sign-in, searches go
to DuckDuckGo's lite page, and Gerb names itself instead of posing as a
browser.

Replies can show pictures: a model that finds a product puts its picture
in the answer, and Gerb loads it in the background. Pages are opened with
Gerb's own reader, which names itself and lists a page's pictures; Claude
uses it in place of WebFetch, which many shops refuse.

Some sites refuse automated readers. Gerb doesn't get around that: a page
that was blocked gets an Open button, which shows it in a small browser
window. Read it there, pass any check the site asks for, and Add to chat
hands the page to the model.

Gerb keeps every request lean. Claude Code and Codex normally send their
whole tool set, plugins, skills and your claude.ai connectors with every
request; Gerb asks only for the tools it shows. On the same task that took
Claude Code 131k to 177k tokens, Gerb used 36k; Codex went from 22k to 15k
tokens a request. A reviewer gets only Read, Grep and Glob, has a token and
time limit, and Gerb refuses its next read once that read could pass the
limit. Every turn and every check ends with its time and tokens.

Without Ollama, Gerb falls back to a built-in stand-in with no AI inside.
Slash commands always go to the stand-in, whatever model is picked:

| Command | What it does |
| --- | --- |
| `/ls [folder]` | List a folder |
| `/read <file>` | Read a file |
| `/write <file> <text>` | Write a file (asks first) |
| `/run <shell command>` | Run a command (asks first) |
| `/search <words>` | Search the web (unless web search is off in Settings) |
| `/demo` | Show a sample reply with every kind of formatting |

## Run it

```sh
cargo run            # quick run from a terminal
./bundle.sh          # builds target/Gerb.app
open target/Gerb.app
open target/Gerb.app --args ~/code/app   # open straight into a folder
```

Gerb starts blank, with plain chats that are not tied to any folder. A plain
chat can talk and search the web. To let Gerb work on files, open a folder
with Projects in the sidebar, the folder button in the message box, or
File > Open Folder (⌘O). That folder becomes a project. Chats are saved
after every turn to `~/Library/Application Support/Gerb/chats.json` and come
back, history and all, the next time Gerb opens.

Small touches that make it nicer to use:

- An empty chat is just a greeting and the message box in the middle,
  as in the big harnesses.
- The sidebar has New and Projects at the top, then lists plain chats
  and then projects (chats grouped by their folder). Each project has its own colored dot and a count of its chats,
  a search field filters chats by title or project, and a dot marks
  the chat Gerb is working in. Delete buttons fade in under the pointer,
  and every delete works the same way, for a chat or a whole project, by
  button or right-click: a sheet asks first, with Delete and Cancel.
  Deleting a project never touches its folder, and leaves you a plain chat.
- Before a tool changes anything, its card in the chat turns into an
  approval: what will happen, the command or file, a diff of the lines that
  go and come for a file change, and Deny, Always allow (for the rest of
  that chat) or Approve. Return approves, Escape denies, and the card keeps
  the answer.
- The message box grows as you type. Return sends, Shift+Return starts a new line.
- Holding Return or the send button makes Gerb think harder: the button fills
  with color, from Quick to Think to Think deeply. ⌘Return sends at Think
  and ⇧⌘Return at Think deeply. Escape cancels a press, or stops Gerb while
  it works, including a command that is still running. The choice
  is passed to the model as an `Effort`, which turns its thinking on; while
  it thinks, the status line shows the end of its reasoning.
- Replies are Markdown (headings, lists, quotes, code blocks, bold, italic,
  code and links) and stream in as the model writes, each word fading in from a
  soft blur, with short rests after commas and sentences. Code blocks have
  their language and a Copy button. A finished reply gets Copy, Retry and
  thumbs up and down. Type `/demo` to see a sample.
- The model picker opens a panel with the chosen model right over the pill,
  a search field, models grouped by maker, arrow-key and pointer highlight,
  and a footer about the highlighted model. Cloud models (Claude, GPT) are
  listed but cannot be picked, because they need a paid key.
- The model searches the web by itself when a question needs it, at most
  three searches per message. Searches go through
  [Ollama's web search](https://docs.ollama.com/capabilities/web-search)
  by way of the Ollama app on your Mac, which uses your ollama.com sign-in,
  so there is no key to create (sign in once in the Ollama app, or run
  `ollama signin`). If you're not signed in, Gerb falls back to
  DuckDuckGo's HTML page, which stops answering after a few quick
  searches. Results show as a search pill
  and a row of source cards, with the site's logo for well-known sites;
  click a card to open it. There is no search button: the model searches
  when a question needs it. Settings can turn web search off.
- A status line under the newest message says what Gerb is doing (thinking,
  researching, reading, writing) with a small moving icon and a timer. When
  the turn ends it stays as "Worked for 6s", "Failed after 6s" or "Stopped
  after 6s". With Reduce Motion turned on in System Settings it stands still.
- Every tool result has a Copy button, and a short note confirms the copy.

## How it is built

| File | Job |
| --- | --- |
| `src/agent.rs` | The agent loop for local models: call the model, run its tool requests, feed results back, repeat |
| `src/tools.rs` | Gerb's tools (read, list, write, edit, run, web) and their safety rules, also served to Claude Code |
| `src/cli.rs` | Runs Claude Code and Codex with your own sign-in, gives them Gerb's tools, and turns their events into Gerb's cards |
| `src/memory.rs` | Gerb Memory: notes, the snapshot at chat start, and learning after each turn |
| `src/memory_eval.rs` | Scripted tests of memory designs and of Gerb's tools, run by hand on real plans |
| `src/memory_view.rs` | The Memory window |
| `src/providers_view.rs` | The Providers window |
| `src/discuss.rs` | Talk it over: two models take turns on one request |
| `src/limits.rs` | Plan usage, as the agents report it |
| `src/ollama.rs` | Talks to Ollama on this Mac: a tiny HTTP client, streaming, and tool calls |
| `src/store.rs` | Saves chats to disk and loads them at launch |
| `src/standin.rs` | A stand-in "model" that turns slash commands into tool requests |
| `src/session.rs` | Runs each chat's turn on its own thread, so chats work side by side, and talks to the window over channels |
| `src/orb.rs` | The accent color and the app icon, drawn in code |
| `src/prompt.rs` | The send button with hold-to-think, and the hint beside it |
| `src/markdown.rs` | Reads the Markdown in replies, and paces the word-by-word reveal |
| `src/reply.rs` | Draws a reply, reveals it, and its Copy, Retry and thumbs row |
| `src/picker.rs` | The model picker: the pill, the panel, search and keys |
| `src/sidebar.rs` | Groups and searches chats by project, and the hover rows |
| `src/icons.rs` | The Wonder icons, built into the app from `icons/` |
| `src/status.rs` | The status line: its icons, the light sweep, and the timer |
| `src/search.rs` | How a web search looks: the pill, source cards and placeholders |
| `src/ui.rs` | The AppKit window: sidebar, message rows, composer, menus, and approval cards |

Safety comes in layers: file tools cannot leave the workspace folder, anything
that changes your Mac needs your approval in the chat (with a diff for
files), a chat without a folder gets no file tools at all, a few
commands are always refused, commands time out after 60 seconds, and
turning web search off in Settings keeps every question off the web.

Several chats can work at once, each with its own model. A chat remembers
its model and picks it again when you open it. Press Return while a reply
is running to queue a message; it goes when the reply ends. "Send now" (or
Command-Return) steers: the running reply stops and your message goes
right away.

## Changing Gerb safely

Gerb can work on its own code: open its folder as a project and ask. The
rules for that are in `AGENTS.md` (Claude Code reads it through
`CLAUDE.md`), and three scripts keep a change from breaking the Gerb in use:

- `scripts/check.sh`: formatting, lints, tests, a release build in
  `target/staging`, and one launch of that build, which must open and quit.
- `scripts/upgrade.sh`: puts a committed change that passes every check into
  `target/Gerb.app`, keeping the old one.
- `scripts/rollback.sh`: goes back to the Gerb before.

## Tests

```sh
cargo test
```

## Next

- A download people can install with a double-click
- Commit and push from the git view

## Credits

Several parts of Gerb's interface are modeled on components from
[Rare UI](https://www.rareui.com), rebuilt natively in Rust: the web search
pill and source cards, the status line, the prompt box, the streaming reply,
the model picker, the copy button, and the toast.

The interface icons are from [Wonder Icons](https://wonder.design/icons)
by Aquila Labs, used under the MIT license (see `icons/LICENSE`). The thumbs
under a reply are Apple's SF Symbols, because Wonder has no thumbs icon.

The brand logos in the model picker (Ollama, Qwen, Anthropic, OpenAI) and
on web search sources (GitHub, YouTube, Python, Rust and others) are from [Rune Icons](https://www.runeicons.com/brands), each under
the license it was published with (CC0 or MIT; see `icons/brands/LICENSE`).
They are trademarks of their owners and are used only to name each model's
maker or each search result's site. Gerb is not affiliated with any of them.
