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
# A pull request must not be able to exempt its own secret. Each plant below
# hides a new secret from a plain scan; the workflow's own scan steps must
# still find it.
workflow="$scripts/../../.github/workflows/contributor-checks.yml"
python3 "$scripts/workflow-step.py" "$workflow" "Scan the pull request's commits for secrets" | tail -n +2 > "$sandbox/pr-scan.sh"
python3 "$scripts/workflow-step.py" "$workflow" "Scan the full history for secrets" | tail -n +2 > "$sandbox/main-scan.sh"
mkdir -p "$sandbox/runner"
token() { python3 -c 'from secrets import token_hex; print("ghp_" + token_hex(18))'; }
# Start from a history without the fixture above, so that only the plant can
# make a scan fail.
git checkout -q --orphan clean
git rm -rqf .
# Like the repository, the base marks images binary.
printf '*.png binary\n*.ico binary\n' > .gitattributes
git add .gitattributes
git -c commit.gpgsign=false commit -qsm 'Clean base'
clean=$(git rev-parse HEAD)
for plant in config ignore allow attributes subattributes nul ico; do
    git checkout -q -b "plant-$plant" "$clean"
    case $plant in
        config)
            printf '[extend]\nuseDefault = true\n[[allowlists]]\npaths = ["planted.txt"]\n' > .gitleaks.toml
            echo "github_token = $(token)" > planted.txt
            git add .gitleaks.toml planted.txt ;;
        ignore)
            echo "github_token = $(token)" > planted.txt
            git add planted.txt
            git -c commit.gpgsign=false commit -qsm 'Planted secret'
            secret=$(git rev-parse HEAD)
            # Every rule that could match the line, so that a plain scan is clean.
            printf '%s:planted.txt:%s:1\n' "$secret" github-pat "$secret" generic-api-key > .gitleaksignore
            git add .gitleaksignore ;;
        allow)
            echo "github_token = $(token) # gitleaks:allow" > planted.txt
            git add planted.txt ;;
        attributes)
            # git log -p prints "Binary files differ" instead of the line.
            printf '* binary\n' > .gitattributes
            echo "github_token = $(token)" > planted.txt
            git add .gitattributes planted.txt ;;
        subattributes)
            mkdir -p sub
            printf '* -diff\n' > sub/.gitattributes
            echo "github_token = $(token)" > sub/planted.txt
            git add sub/.gitattributes sub/planted.txt ;;
        nul)
            # A NUL byte makes git treat the file as binary on its own.
            python3 -c 'import sys; open("planted.txt", "wb").write(b"\0\n" + sys.argv[1].encode() + b"\n")' \
                "github_token = $(token)"
            git add planted.txt ;;
        ico)
            # A file type the base itself marks binary. (Gitleaks skips .png
            # and other image paths by its own default rules; see
            # docs/release-setup.md.)
            echo "github_token = $(token)" > planted.ico
            git add planted.ico ;;
    esac
    git -c commit.gpgsign=false commit -qsm "Plant: $plant"
    if ! gitleaks git --redact=100 --no-banner --log-opts="--full-history -m $clean..HEAD" . > /dev/null 2>&1; then
        echo "The $plant plant does not hide the secret from a plain scan, so it tests nothing" >&2
        exit 1
    fi
    for scan in pr-scan main-scan; do
        # On main, a root .gitleaksignore or .gitattributes that is part of
        # main's history has been reviewed, so it applies there, and binary
        # types were scanned in their pull request. A pull request's own copy
        # never applies, and nor does any .gitattributes below the root.
        expected=found
        if [[ $scan == main-scan && ( $plant == ignore || $plant == attributes || $plant == ico ) ]]; then
            expected=clean
        fi
        result=found
        if BASE=$clean HEAD=$(git rev-parse HEAD) RUNNER_TEMP="$sandbox/runner" bash -e "$sandbox/$scan.sh" > "$sandbox/scan.log" 2>&1; then
            result=clean
        elif ! grep -Fq 'leaks found' "$sandbox/scan.log"; then
            cat "$sandbox/scan.log" >&2; exit 1
        fi
        if [[ $result != "$expected" ]]; then
            echo "The workflow's $scan step reported $result with the $plant plant, expected $expected" >&2
            exit 1
        fi
        # The steps delete the planted files and write info/attributes; undo both.
        git checkout -q -- .
        rm -f "$(git rev-parse --git-path info/attributes)"
    done
    git checkout -q clean
done
# The clean history itself passes both steps.
for scan in pr-scan main-scan; do
    BASE=$clean HEAD=$clean RUNNER_TEMP="$sandbox/runner" bash -e "$sandbox/$scan.sh" > "$sandbox/scan.log" 2>&1 ||
        { echo "The $scan step failed on a clean history" >&2; cat "$sandbox/scan.log" >&2; exit 1; }
done
