#!/bin/sh
# Runs ~/.mafold/mafold, which updates itself; the first run puts it there.
bin="$HOME/.mafold/mafold"
[ -x "$bin" ] || install -Dm755 /usr/lib/mafold/mafold "$bin" || exit 1
exec "$bin" "$@"
