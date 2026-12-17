#!/usr/bin/env bash
# The hostile inputs and the breakers below are single-quoted on purpose.
# shellcheck disable=SC2016
# Exercise the release scripts with synthetic inputs: version checks and bumps
# on a copy of the version files, malformed and hostile versions, release
# assembly with dummy installers, the MSIX manifest and staging with a stand-in
# makeappx, and the documentation-only scope decision and result. Runs on
# Linux and macOS.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
python=${PYTHON:-python3}
fail() { echo "FAIL: $*" >&2; exit 1; }
refuse() { if "$@" > "$sandbox/out" 2>&1; then cat "$sandbox/out" >&2; fail "expected a refusal: $*"; fi; }

# --- Version files ---------------------------------------------------------
tree="$sandbox/tree"
(cd "$root" && git ls-files Cargo.toml Cargo.lock package.json apps/desktop/package.json \
  apps/desktop/src-tauri/tauri.conf.json 'apps/*/Cargo.toml' 'apps/desktop/src-tauri/Cargo.toml' 'crates/*/Cargo.toml') |
  while read -r file; do mkdir -p "$tree/$(dirname "$file")"; cp "$root/$file" "$tree/$file"; done
version() { "$python" "$root/scripts/release/version.py" --root "$tree" "$@"; }
current=$(version current)
version check "$current" > /dev/null
for bad in '' 0.1 01.0.0 1.0.0.0 v1.0.0 1.0.0+build 1.0.0-dev.1 1.0.0-rc.0 1.0.0-RC.1 '1.0.0 ' $'1.0.0\n' \
    '1.0.0;id' '$(id)' '`id`' '1.0.0-rc.1 && id' 99999.0.0 1.0.0-rc.1000 '١.0.0'; do
  refuse version check "$bad"
done
next=9.8.7-rc.1
refuse version check "$next"
version bump "$next" > /dev/null
test "$(version current)" = "$next" || fail "bump did not reach every file"
version check "$next" --github-output "$sandbox/output" > /dev/null
refuse version check "$next" --unlabelled
grep -Fq 'refuses for now' "$sandbox/out" || fail "labelled version refused without the reason"
grep -Fxq "tag=v$next" "$sandbox/output" || fail "missing tag output"
grep -Fxq "prerelease=true" "$sandbox/output" || fail "missing prerelease output"
version bump 1.0.0 > /dev/null
version check 1.0.0 --unlabelled > /dev/null || fail "plain version refused by --unlabelled"
grep -Fq '"prerelease": false' <<< "$(version check 1.0.0)" || fail "1.0.0 should not be a prerelease"
version bump "$current" > /dev/null
for file in Cargo.toml Cargo.lock package.json apps/desktop/package.json apps/desktop/src-tauri/tauri.conf.json; do
  cmp -s "$root/$file" "$tree/$file" || fail "round trip changed $file"
done

# --- Release assembly ------------------------------------------------------
assemble() { "$python" "$root/scripts/release/assemble.py" "$@"; }
make_dist() {
  local dist=$1 v=$2
  rm -rf "$dist"
  for entry in macos-arm64:DataStratum_${v}_aarch64.dmg:ad-hoc macos-x64:DataStratum_${v}_x64.dmg:ad-hoc \
      windows-x64:DataStratum_${v}_x64-setup.exe:unsigned linux-x64:DataStratum_${v}_amd64.deb:unsigned \
      linux-x64:DataStratum-${v}-1.x86_64.rpm:unsigned; do
    IFS=: read -r platform name status <<< "$entry"
    folder="$dist/release-$platform"
    mkdir -p "$folder"
    printf 'dummy %s\n' "$name" > "$folder/$name"
    "$python" - "$folder/$name" <<'PY'
import hashlib, json, sys
from pathlib import Path
path = Path(sys.argv[1])
digest = hashlib.sha256(path.read_bytes()).hexdigest()
path.with_name(path.name + ".sha256").write_text(f"{digest}  {path.name}\n")
path.with_name(path.name + ".spdx.json").write_text(json.dumps({"spdxVersion": "SPDX-2.3"}))
PY
    printf '{"platform": "%s", "status": "%s"}\n' "$platform" "$status" > "$folder/$platform.signing.json"
  done
}
v=1.2.3
make_dist "$sandbox/dist" "$v"
assemble collect --dist "$sandbox/dist" --output "$sandbox/release" --version "$v" > /dev/null
test "$(wc -l < "$sandbox/release/SHA256SUMS")" -eq 5 || fail "SHA256SUMS must list five installers"
(cd "$sandbox/release" && if command -v sha256sum > /dev/null; then sha256sum -c --quiet SHA256SUMS; else shasum -a 256 -c --quiet SHA256SUMS; fi)
test "$(find "$sandbox/release" -type f | wc -l)" -eq 16 || fail "expected 5 installers, 10 evidence files and SHA256SUMS"
refuse assemble collect --dist "$sandbox/dist" --output "$sandbox/release" --version "$v"
url=https://github.com/example/datastratum/actions/runs/123
sha=0123456789abcdef0123456789abcdef01234567
assemble notes --release "$sandbox/release" --version "$v" --commit "$sha" --repository example/datastratum \
  --run-url "$url" --attested --output "$sandbox/notes.md"
grep -Fq 'gh attestation verify' "$sandbox/notes.md" || fail "attested notes need the verify command"
grep -Fq -- '--signer-workflow example/datastratum/.github/workflows/release.yml --source-ref refs/heads/main' "$sandbox/notes.md" ||
  fail "the verify command must name the release workflow and main"
grep -Fq 'Open Anyway' "$sandbox/notes.md" || fail "notes must say how to open the ad hoc macOS app"
grep -Fq 'Run anyway' "$sandbox/notes.md" || fail "notes must say how to pass SmartScreen"
assemble notes --release "$sandbox/release" --version "$v" --commit "$sha" --repository example/datastratum \
  --run-url "$url" --output "$sandbox/plain.md"
! grep -Fq 'gh attestation verify' "$sandbox/plain.md" || fail "unattested notes must not offer verification"
refuse assemble notes --release "$sandbox/release" --version "$v" --commit 'abc; id' --repository example/datastratum --run-url "$url" --output "$sandbox/x.md"
refuse assemble notes --release "$sandbox/release" --version "$v" --commit "$sha" --repository 'example/x y' --run-url "$url" --output "$sandbox/x.md"
refuse assemble notes --release "$sandbox/release" --version "$v" --commit "$sha" --repository example/datastratum --run-url https://example.com/x --output "$sandbox/x.md"

# Each of these breaks one rule; collect must refuse every one.
breakers=(
  'rm -r "$d/release-linux-x64"'
  'mkdir "$d/release-extra"'
  'rm "$d/release-linux-x64/DataStratum-1.2.3-1.x86_64.rpm"'
  'echo tampered >> "$d/release-windows-x64/DataStratum_1.2.3_x64-setup.exe"'
  'rm "$d/release-macos-x64/DataStratum_1.2.3_x64.dmg.spdx.json"'
  'echo "{\"spdxVersion\": \"SPDX-2.2\"}" > "$d/release-macos-x64/DataStratum_1.2.3_x64.dmg.spdx.json"'
  'echo extra > "$d/release-macos-arm64/notes.txt"'
  'echo "{\"platform\": \"macos-arm64\", \"status\": \"maybe\"}" > "$d/release-macos-arm64/macos-arm64.signing.json"'
  'cp "$d/release-macos-arm64/DataStratum_1.2.3_aarch64.dmg" "$d/release-macos-x64/DataStratum_1.2.3_aarch64.dmg"'
  'ln -s /etc/passwd "$d/release-linux-x64/passwd"'
  'touch "$d/stray"'
)
for breaker in "${breakers[@]}"; do
  d="$sandbox/broken"
  make_dist "$d" "$v"
  eval "$breaker"
  rm -rf "$sandbox/out-release"
  refuse assemble collect --dist "$d" --output "$sandbox/out-release" --version "$v"
done
make_dist "$sandbox/other" 1.2.4
refuse assemble collect --dist "$sandbox/other" --output "$sandbox/out-release" --version "$v"
# The version must be a whole token in each name.
for other in 11.2.3 1.2.3-rc.1; do
  make_dist "$sandbox/other" "$other"
  rm -rf "$sandbox/out-release"
  refuse assemble collect --dist "$sandbox/other" --output "$sandbox/out-release" --version "$v"
done
make_dist "$sandbox/other" 1.2.3-rc.1
rm -rf "$sandbox/out-release"
assemble collect --dist "$sandbox/other" --output "$sandbox/out-release" --version 1.2.3-rc.1 > /dev/null

# The uploaded draft must hold exactly the release files.
listing() {
  "$python" - "$sandbox/release" "$@" <<'PY'
import hashlib, json, sys
from pathlib import Path
files = sorted(Path(sys.argv[1]).iterdir())
drop = sys.argv[2] if len(sys.argv) > 2 else ""
assets = [{"name": f.name, "size": f.stat().st_size, "state": "uploaded",
           "digest": "sha256:" + hashlib.sha256(f.read_bytes()).hexdigest()} for f in files if f.name != drop]
if drop == "nodigest":
    for asset in assets:
        del asset["digest"]
if drop == "baddigest":
    assets[0]["digest"] = "sha256:" + "0" * 64
drafts = [{"id": 41, "draft": True, "tag_name": "v1.2.3", "assets": assets}]
if drop == "twice":
    drafts.append(dict(drafts[0], id=42))
print(json.dumps([drafts, [{"id": 40, "draft": False, "tag_name": "v1.2.2", "assets": []}]]))
PY
}
test "$(listing | assemble uploaded --release "$sandbox/release" --tag v1.2.3)" = 41 || fail "matching draft"
listing SHA256SUMS > "$sandbox/listing.json"
refuse assemble uploaded --release "$sandbox/release" --tag v1.2.3 < "$sandbox/listing.json"
listing twice > "$sandbox/listing.json"
refuse assemble uploaded --release "$sandbox/release" --tag v1.2.3 < "$sandbox/listing.json"
listing > "$sandbox/listing.json"
refuse assemble uploaded --release "$sandbox/release" --tag v9.9.9 < "$sandbox/listing.json"
listing baddigest > "$sandbox/listing.json"
refuse assemble uploaded --release "$sandbox/release" --tag v1.2.3 < "$sandbox/listing.json"
test "$(listing nodigest | assemble uploaded --release "$sandbox/release" --tag v1.2.3)" = 41 || fail "listing without digests"
# The failure path lists the drafts to delete for a tag, and only those.
test "$(listing twice | assemble drafts --tag v1.2.3 | tr '\n' ' ')" = '41 42 ' || fail "drafts for the tag"
test -z "$(listing | assemble drafts --tag v1.2.2)" || fail "a published release is not a draft"
printf '{"id": 1}' > "$sandbox/listing.json"
refuse assemble drafts --tag v1.2.3 < "$sandbox/listing.json"
# gh refuses --slurp together with --jq or --template before sending anything,
# so no workflow may combine them.
"$python" - "$root"/.github/workflows/*.yml <<'PY' || fail "a workflow combines gh --slurp with --jq or --template"
import re, sys
bad = []
for name in sys.argv[1:]:
    text = re.sub(r"\\\n\s*", " ", open(name, encoding="utf-8").read())
    for number, line in enumerate(text.splitlines(), 1):
        if "gh api" in line and "--slurp" in line and re.search(r"(--jq|--template|\s-q\s|\s-t\s)", line):
            bad.append(f"{name}: {line.strip()}")
if bad:
    sys.exit("\n".join(bad))
PY

# --- MSIX ------------------------------------------------------------------
msix() { "$python" "$root/scripts/release/msix.py" "$@"; }
publisher='CN=12345678-ABCD-4EF0-9876-0123456789AB'
msix store-version 1.1.0.0 > /dev/null
for bad in 0.1.0.0 1.1.0.1 1.1.0 65536.0.0.0 01.1.0.0 '1.1.0.0;id' ''; do refuse msix store-version "$bad"; done
msix manifest --store-version 1.1.0.0 --identity-name Example.DataStratum --publisher "$publisher" \
  --publisher-display-name 'A & B <"c">' --output "$sandbox/AppxManifest.xml"
grep -Fq '<PublisherDisplayName>A &amp; B &lt;"c"&gt;</PublisherDisplayName>' "$sandbox/AppxManifest.xml" || fail "display name not escaped"
grep -Fq 'desktop6:FileSystemWriteVirtualization>disabled' "$sandbox/AppxManifest.xml" || fail "virtualization not disabled"
"$python" -c 'import sys, xml.dom.minidom; xml.dom.minidom.parse(sys.argv[1])' "$sandbox/AppxManifest.xml"
refuse msix manifest --store-version 1.1.0.0 --identity-name 'x"y' --publisher "$publisher" --publisher-display-name A --output "$sandbox/m.xml"
refuse msix manifest --store-version 1.1.0.0 --identity-name Example --publisher 'CN=Evil, O="x"' --publisher-display-name A --output "$sandbox/m.xml"
refuse msix manifest --store-version 1.1.0.0 --identity-name Example --publisher "$publisher" --publisher-display-name $'A\nB' --output "$sandbox/m.xml"

installed="$sandbox/installed"
mkdir -p "$installed" "$sandbox/assets"
for file in datastratum-desktop.exe datastratum.exe datastratum-mcp.exe duckdb.dll uninstall.exe LICENSE NOTICE \
    DuckDB-NOTICES.txt THIRD-PARTY-RUST.txt third-party-licenses.md monaco-third-party-notices.txt sql-format-worker-licenses.txt; do
  echo "$file" > "$installed/$file"
done
for logo in StoreLogo.png Square44x44Logo.png Square150x150Logo.png; do echo png > "$sandbox/assets/$logo"; done
cat > "$sandbox/makeappx" <<'SH'
#!/bin/sh
# Stand-in for makeappx: record the layout and write the output file.
[ "$1" = pack ] && [ "$2" = /d ] && [ "$4" = /p ] || exit 2
ls -R "$3" > "$3/../layout.txt"
cp "$3/../layout.txt" "$(dirname "$5")/layout.txt"
echo package > "$5"
SH
chmod +x "$sandbox/makeappx"
pack() { msix pack --installed "$installed" --assets "$sandbox/assets" --version 1.1.0 --store-version 1.1.0.0 \
  --identity-name Example.DataStratum --publisher "$publisher" --publisher-display-name Example \
  --makeappx "$sandbox/makeappx" "$@"; }
mkdir "$sandbox/store"
pack --output "$sandbox/store/DataStratum.msix" > /dev/null
test -f "$sandbox/store/DataStratum.msix.sha256" || fail "missing MSIX checksum"
! grep -q uninstall.exe "$sandbox/store/layout.txt" || fail "the NSIS uninstaller must not be packaged"
grep -q AppxManifest.xml "$sandbox/store/layout.txt" || fail "missing manifest"
grep -q Square150x150Logo.png "$sandbox/store/layout.txt" || fail "missing logo"
refuse pack --output "$sandbox/store/DataStratum.msix"
touch "$installed/injected.dll"
refuse pack --output "$sandbox/store/second.msix"
rm "$installed/injected.dll" "$installed/duckdb.dll"
refuse pack --output "$sandbox/store/third.msix"

# --- Documentation-only scope ----------------------------------------------
changed="$root/scripts/ci/changed-scope.py"
# Each argument is one changed file; "old=>new" is a rename.
listing() {
  "$python" - "$@" <<'PY'
import json, sys
entries = []
for arg in sys.argv[1:]:
    old, _, new = arg.rpartition("=>")
    entries.append({"filename": new, "previous_filename": old} if old else {"filename": new})
# Two pages, as gh api --paginate --slurp writes them.
print(json.dumps([entries[:1], entries[1:]]))
PY
}
scope() { listing "$@" > "$sandbox/files.json"; "$python" "$changed" decide --event pull_request --files "$sandbox/files.json"; }
test "$(scope README.md docs/guide.md .github/ISSUE_TEMPLATE/bug_report.yml .github/CODEOWNERS)" = package=false || fail "docs-only change"
test "$(scope README.md apps/desktop/src/main.ts)" = package=true || fail "code change"
test "$(scope LICENSE)" = package=true || fail "LICENSE ships in the packages"
test "$(scope docs/design/workspace-schedules-v1/example/workspace.yml)" = package=true || fail "test inputs under docs"
test "$(scope .github/workflows/native.yml)" = package=true || fail "workflow change"
test "$(scope 'apps/desktop/src/main.ts=>apps/desktop/src/main.md')" = package=true || fail "rename of code to Markdown"
test "$(scope 'docs/a.md=>docs/b.md')" = package=false || fail "rename within the docs"
test "$(scope)" = package=true || fail "empty list"
decide() { "$python" "$changed" decide --event "$1" --files "$sandbox/files.json"; }
listing README.md > "$sandbox/files.json"
test "$(decide push)" = package=true || fail "pushes always build"
test "$(decide workflow_dispatch)" = package=true || fail "manual runs always build"
for broken in '' 'not json' '{"filename": "README.md"}' '[{"filename": "README.md"}]' '[[{"name": "README.md"}]]' \
    '[[{"filename": 1}]]' '[[{"filename": "a.md", "previous_filename": 2}]]' '[["README.md"]]'; do
  printf '%s' "$broken" > "$sandbox/files.json"
  test "$(decide pull_request)" = package=true || fail "unexpected listing: $broken"
done
rm "$sandbox/files.json"
test "$(decide pull_request)" = package=true || fail "missing listing"
: > "$sandbox/output"
listing README.md > "$sandbox/files.json"
"$python" "$changed" decide --event pull_request --files "$sandbox/files.json" --github-output "$sandbox/output" > /dev/null
test "$(cat "$sandbox/output")" = package=false || fail "decision not written to the output file"
# The result passes only for successful builds, or for skipped builds after an
# explicit package=false.
judge() { "$python" "$changed" result --scope "$1" --decision "$2" --package "$3" > /dev/null; }
judge success true success || fail "built and passed"
judge success false skipped || fail "documentation only"
judge success false success || fail "built anyway and passed"
for outcome in 'success|true|skipped' 'success|maybe|skipped' 'success||skipped' 'success|maybe|success' 'success||success' 'success|True|skipped' \
    'success|false|failure' 'success|false|cancelled' 'success|true|failure' 'success|true|cancelled' \
    'failure|false|skipped' 'failure|true|success' 'cancelled|false|skipped' 'skipped|false|skipped' '|false|skipped'; do
  IFS='|' read -r s d p <<< "$outcome"
  refuse judge "$s" "$d" "$p"
done
# Both native.yml steps must keep pipefail, which only an explicit bash shell sets.
"$python" - "$root/.github/workflows/native.yml" <<'PY' || fail "native.yml scope or result step lost shell: bash"
import sys
lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
for name in ("Decide from the changed files", "Report the package builds"):
    start = lines.index(f"      - name: {name}")
    step = []
    for line in lines[start + 1:]:
        if line.startswith("      - ") or line.startswith("  ") and not line.startswith("    "):
            break
        step.append(line)
    if "        shell: bash" not in step:
        sys.exit(f"{name}: no shell: bash")
PY

echo "Release script checks passed."
