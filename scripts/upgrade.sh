#!/bin/sh
# Puts a checked change into use: only a committed change (so it can be
# undone), only if every check passes, and the Gerb it replaces is kept as
# target/Gerb.previous.app for scripts/rollback.sh.
set -e
cd "$(dirname "$0")/.."

if [ -n "$(git status --porcelain)" ]; then
    echo "Commit the change first, so it can be undone."
    exit 1
fi
./scripts/check.sh
rm -rf target/Gerb.previous.app
if [ -d target/Gerb.app ]; then
    mv target/Gerb.app target/Gerb.previous.app
fi
mv target/staging/Gerb.app target/Gerb.app
git rev-parse HEAD > target/Gerb.app/Contents/Resources/commit
echo "Gerb is now at $(git log -1 --format='%h %s')."
echo "Quit and reopen Gerb to use it. scripts/rollback.sh goes back to the one before."
