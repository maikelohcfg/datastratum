#!/bin/bash
# Drive only the packaged DataStratum process started by this invocation.
set -eu
test "$(uname -s)" = Darwin
script_dir=$(cd "$(dirname "$0")" && pwd)
work_dir=$(mktemp -d "${TMPDIR:-/private/tmp}/datastratum-macos-ax.XXXXXXXX")
trap 'rm -rf -- "$work_dir"' EXIT
xcrun clang -fobjc-arc -Wall -Wextra -Werror -framework Cocoa -framework ApplicationServices \
  "$script_dir/macos-sql-ui.m" -o "$work_dir/macos-sql-ui"
"$work_dir/macos-sql-ui" "$@"
