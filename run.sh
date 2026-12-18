#!/usr/bin/env bash
# Launch the NEUTRON editor. Builds it on first run.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
if [ -x "$here/neutron" ]; then
  bin="$here/neutron"
else
  bin="$here/app/target/debug/neutron"
  if [ ! -x "$bin" ]; then
    ( cd "$here/app" && cargo build )
  fi
fi
cd "$here"
exec "$bin" "$@"
