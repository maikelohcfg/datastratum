"""Check DCO trailers on commits introduced by a pull request."""

import re
import subprocess
import sys


def git(*args):
    return subprocess.check_output(["git", *args], text=True, errors="replace")


def main(base, head):
    # Resolve the inputs first so that they can only name commit objects in the range.
    base, head = [git("rev-parse", "--verify", "--end-of-options", rev + "^{commit}").strip()
                  for rev in (base, head)]
    missing = []
    for commit in git("rev-list", f"{base}..{head}").splitlines():
        trailers = git("show", "-s", "--format=%(trailers:key=Signed-off-by,valueonly)", commit)
        if not any(re.fullmatch(r"[^<>\s][^<>]*\s+<[^<>\s@]+@[^<>\s@]+>", line.strip())
                   for line in trailers.splitlines()):
            missing.append(commit[:12])
    if missing:
        print("Missing DCO sign-off on " + ", ".join(missing), file=sys.stderr)
        print("See CONTRIBUTING.md under Sign your commits (DCO).", file=sys.stderr)
    return bool(missing)


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
