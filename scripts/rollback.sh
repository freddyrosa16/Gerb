#!/bin/sh
# Goes back to the Gerb that scripts/upgrade.sh replaced. The new one is
# kept as target/Gerb.failed.app to look at; the code stays where it is,
# and `git revert HEAD` undoes the change itself.
set -e
cd "$(dirname "$0")/.."

if [ ! -d target/Gerb.previous.app ]; then
    echo "There is no previous Gerb to go back to."
    exit 1
fi
rm -rf target/Gerb.failed.app
mv target/Gerb.app target/Gerb.failed.app
mv target/Gerb.previous.app target/Gerb.app
echo "Back to the previous Gerb. Quit and reopen Gerb to use it."
