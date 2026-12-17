"""Decide whether a change needs the native package builds, and judge the result.

The "Native desktop" workflow calls both commands, so the decisions are tested
here rather than written into the workflow's shell.

decide
    Prints `package=true` unless the event is a pull request and every changed
    path is documentation that no build or test reads: Markdown files and
    GitHub community files. The changed files come from

        gh api --paginate --slurp repos/OWNER/NAME/pulls/N/files > files.json

    A renamed file counts under its new and its old name. A missing,
    unreadable or unexpected listing, an empty one or one at the API's limit
    means `package=true`, so a mistake here costs CI time rather than coverage.
    With --github-output the decision is also appended to that file.

result
    Exits 0 only if the scope job succeeded and either the package builds
    succeeded, or they were skipped after an explicit `package=false`.
"""

import argparse
import json
import re
import sys
from pathlib import Path

DOCUMENTATION = re.compile(
    r"(?:[^\n]*\.md|\.github/ISSUE_TEMPLATE/[^/\n]+\.ya?ml|\.github/CODEOWNERS)",
    re.ASCII,
)
# The pull request files API stops listing at 3000 files.
LIMIT = 3000


def changed_paths(pages):
    """Return every filename and previous_filename, or None if the listing is unexpected."""
    if not isinstance(pages, list):
        return None
    paths = []
    for page in pages:
        if not isinstance(page, list):
            return None
        for entry in page:
            if not isinstance(entry, dict) or not isinstance(entry.get("filename"), str):
                return None
            paths.append(entry["filename"])
            previous = entry.get("previous_filename")
            if previous is not None:
                if not isinstance(previous, str):
                    return None
                paths.append(previous)
    return paths


def needs_packages(paths):
    if not paths or len(paths) >= LIMIT:
        return True
    return not all(path and DOCUMENTATION.fullmatch(path) for path in paths)


def decide(event, files):
    if event != "pull_request":
        return True
    try:
        pages = json.loads(files.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, ValueError):
        return True
    paths = changed_paths(pages)
    return paths is None or needs_packages(paths)


def result(scope, decision, package):
    if scope != "success":
        return False, f"the scope job ended with {scope or 'no result'}"
    if decision not in ("true", "false"):
        return False, f"the scope job gave no valid decision ({decision!r})"
    if package == "success":
        return True, "the package builds passed"
    if package == "skipped" and decision == "false":
        return True, "a documentation-only change needs no package builds"
    return False, f"the package builds ended with {package or 'no result'}, scope said package={decision}"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    deciding = commands.add_parser("decide", help="decide whether the package builds run")
    deciding.add_argument("--event", required=True, help="the GitHub event name")
    deciding.add_argument("--files", type=Path, required=True, help="the slurped pull request files listing")
    deciding.add_argument("--github-output", type=Path, help="append the decision to this file")
    judging = commands.add_parser("result", help="judge the workflow's outcome")
    judging.add_argument("--scope", required=True, help="the scope job's result")
    judging.add_argument("--decision", required=True, help="the scope job's package output")
    judging.add_argument("--package", required=True, help="the package jobs' result")
    args = parser.parse_args(argv)
    if args.command == "decide":
        line = f"package={str(decide(args.event, args.files)).lower()}"
        if args.github_output:
            with args.github_output.open("a", encoding="utf-8") as output:
                output.write(line + "\n")
        print(line)
        return 0
    passed, reason = result(args.scope, args.decision, args.package)
    print(("Passed: " if passed else "Failed: ") + reason + ".")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
