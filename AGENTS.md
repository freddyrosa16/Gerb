# Working on Gerb

Gerb is a native macOS app in Rust on AppKit (objc2). The person may be
using Gerb while you change it, often from `target/Gerb.app` itself, so a
change must never break the Gerb in use.

## Checking a change

- `scripts/check.sh` runs every check: `cargo fmt --check`, clippy with
  warnings as errors, `cargo test`, a release build into
  `target/staging/Gerb.app`, and one launch of that build with throwaway
  data, which must open and quit by itself. Run it after every change, and
  don't call a change done until it passes.
- Never run `./bundle.sh` on its own: it writes `target/Gerb.app`, the Gerb
  in use.
- `scripts/upgrade.sh` puts a checked, committed change into use and keeps
  the old Gerb; `scripts/rollback.sh` goes back. Run them only when the
  person asks for the new version.

## Making a change

- Keep changes small and one at a time, with a test for new behavior
  where it can be tested without the window.
- Commit each finished change with a short plain message in the
  repository's own git identity. Don't add co-author lines, tool names or
  links to the message.
- Don't push unless the person asks.
- Write "Gerb" with a capital G. Comments say what the code does and why,
  in plain words.
