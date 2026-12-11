#!/bin/sh
# Every check a change to Gerb must pass before it may replace the Gerb in
# use: formatting, lints, tests, a release build in its own place, and one
# launch of that build with throwaway data, which must open and quit cleanly.
set -e
cd "$(dirname "$0")/.."

echo "== Formatting"
cargo fmt --check
echo "== Lints"
cargo clippy --all-targets --quiet -- -D warnings
echo "== Tests"
cargo test --quiet
echo "== Build"
APP=target/staging/Gerb.app ./bundle.sh >/dev/null
echo "== Launch"
home=$(mktemp -d)
GERB_HOME="$home" GERB_SMOKE=1 target/staging/Gerb.app/Contents/MacOS/Gerb >/dev/null 2>&1 &
pid=$!
# A build that hangs instead of quitting is stopped after 30 seconds.
(
    n=0
    while kill -0 "$pid" 2>/dev/null && [ "$n" -lt 30 ]; do
        sleep 1
        n=$((n + 1))
    done
    kill -9 "$pid" 2>/dev/null || true
) &
watchdog=$!
status=0
wait "$pid" || status=$?
wait "$watchdog" 2>/dev/null || true
rm -rf "$home"
if [ "$status" -ne 0 ]; then
    echo "The new build didn't open and quit cleanly (exit $status)."
    exit 1
fi
echo "All checks passed. The checked build is target/staging/Gerb.app."
