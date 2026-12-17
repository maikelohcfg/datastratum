#!/usr/bin/env bash
# Exercise the checks with a disposable Git repository and synthetic credentials.
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
cd "$sandbox"
git init -q
git config user.name 'Fixture Author'
git config user.email 'fixture@example.test'
git -c commit.gpgsign=false commit --allow-empty -qm 'Historical base'
base=$(git rev-parse HEAD)
git -c commit.gpgsign=false commit --allow-empty -qsm 'Signed contribution'
python3 "$scripts/check-signoffs.py" "$base" HEAD
mkdir docs
printf '%s\n' '# First steps' '## Open' '## Open' > docs/guide.md
printf '%s\n' '[Guide](docs/guide.md#first-steps)' '[Duplicate](docs/guide.md#open-1)' > README.md
printf '%s\n' '```' '[Ignored](example.md)' '```' >> README.md
python3 "$scripts/check-doc-links.py"
printf '%s\n' '[Missing heading](docs/guide.md#missing)' '![Missing image](docs/missing.png)' >> README.md
if python3 "$scripts/check-doc-links.py" > links.log; then
    echo 'Expected the local link check to reject the fixture' >&2
    exit 1
fi
grep -Fq 'Missing anchor for docs/guide.md#missing' links.log
grep -Fq 'Missing file or directory for docs/missing.png' links.log
# A merge commit carries no new contribution and needs no sign-off.
git checkout -q -b topic
git -c commit.gpgsign=false commit --allow-empty -qsm 'Signed topic work'
git checkout -q -
git -c commit.gpgsign=false commit --allow-empty -qsm 'Signed base work'
git -c commit.gpgsign=false merge -q --no-ff --no-edit topic
python3 "$scripts/check-signoffs.py" "$base" HEAD
# A sign-off by the committer counts, for example when a maintainer applies
# someone else's patch.
git -c commit.gpgsign=false -c user.name=Committer -c user.email=committer@example.test \
    commit --allow-empty -q --author='Patch Author <author@example.test>' \
    -m $'Applied patch\n\nSigned-off-by: Committer <committer@example.test>'
python3 "$scripts/check-signoffs.py" HEAD^ HEAD
for message in 'Unsigned contribution' $'Invalid trailer\n\nSigned-off-by: missing-address' \
    $'Someone else signed\n\nSigned-off-by: Someone Else <other@example.test>'; do
    git -c commit.gpgsign=false commit --allow-empty -qm "$message"
    if python3 "$scripts/check-signoffs.py" HEAD^ HEAD; then
        echo 'Expected the DCO check to reject the fixture' >&2
        exit 1
    fi
done
python3 - <<'PY'
from pathlib import Path
from secrets import token_hex
Path("fixture.txt").write_text("github_token = ghp_" + token_hex(18) + "\n")
PY
git add fixture.txt
git -c commit.gpgsign=false commit -qsm 'Synthetic scanner fixture'
status=0
gitleaks git --redact=100 --no-banner --exit-code 42 . || status=$?
if [[ $status != 42 ]]; then
    echo "Expected a synthetic detection, got exit status $status" >&2
    exit 1
fi
# A .gitleaks.toml in the tree, which a pull request could add, must not
# exempt it: the workflow always passes --config, and Gitleaks then ignores it.
printf '[extend]\nuseDefault = true\n[[allowlists]]\npaths = ["fixture.txt"]\n' > .gitleaks.toml
printf '[extend]\nuseDefault = true\n' > "$sandbox/default-gitleaks.toml"
status=0
gitleaks git --config "$sandbox/default-gitleaks.toml" --redact=100 --no-banner --exit-code 42 . || status=$?
if [[ $status != 42 ]]; then
    echo "A planted .gitleaks.toml exempted the fixture (exit status $status)" >&2
    exit 1
fi
rm .gitleaks.toml
