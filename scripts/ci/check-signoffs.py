"""Check DCO trailers on commits introduced by a pull request.

Every non-merge commit in BASE..HEAD needs a Signed-off-by trailer with the
email address of the commit's author or committer. Merge commits, such as the one GitHub's
"Update branch" button creates, carry no new contribution and are skipped.
"""

import re
import subprocess
import sys

TRAILER = re.compile(r"[^<>\s][^<>]*\s+<([^<>\s@]+@[^<>\s@]+)>")


def git(*args):
    return subprocess.check_output(["git", *args], text=True, errors="replace")


def signed_by_author(commit):
    people = set(git("show", "-s", "--format=%ae%n%ce", commit).strip().lower().splitlines())
    trailers = git("show", "-s", "--format=%(trailers:key=Signed-off-by,valueonly)", commit)
    for line in trailers.splitlines():
        match = TRAILER.fullmatch(line.strip())
        if match and match.group(1).lower() in people:
            return True
    return False


def main(base, head):
    # Resolve the inputs first so that they can only name commit objects in the range.
    base, head = [git("rev-parse", "--verify", "--end-of-options", rev + "^{commit}").strip()
                  for rev in (base, head)]
    missing = [commit[:12] for commit in git("rev-list", "--no-merges", f"{base}..{head}").splitlines()
               if not signed_by_author(commit)]
    if missing:
        print("Missing DCO sign-off by the commit author or committer on " + ", ".join(missing), file=sys.stderr)
        print("See CONTRIBUTING.md under Sign your commits (DCO).", file=sys.stderr)
    return bool(missing)


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
