"""Decide whether a change needs the native package builds.

Reads changed paths, one per line, on standard input and prints `package=true`
unless every path is documentation that no build or test reads: Markdown files
and GitHub community files. An empty list, an unreadable list or anything else
means `package=true`, so a mistake here costs CI time rather than coverage.

    gh api --paginate repos/OWNER/NAME/pulls/N/files --jq '.[].filename' | python3 scripts/ci/changed-scope.py
"""

import re
import sys

DOCUMENTATION = re.compile(
    r"(?:[^\n]*\.md|\.github/ISSUE_TEMPLATE/[^/\n]+\.ya?ml|\.github/CODEOWNERS)",
    re.ASCII,
)
# The pull request files API stops listing at 3000 files.
LIMIT = 3000


def needs_packages(paths):
    paths = [path for path in paths if path]
    if not paths or len(paths) >= LIMIT:
        return True
    return not all(DOCUMENTATION.fullmatch(path) for path in paths)


if __name__ == "__main__":
    try:
        changed = sys.stdin.read().split("\n")
    except UnicodeDecodeError:
        changed = []
    print(f"package={str(needs_packages(changed)).lower()}")
