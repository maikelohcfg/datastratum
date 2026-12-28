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

# The isolated Linux package installs the full frozen workspace. Check the
# archive itself so a new pnpm patch cannot silently disappear from the build.
"$python" - "$root" "$sandbox" <<'PY'
import json
from pathlib import Path
import runpy
import sys
import tarfile

root, sandbox = map(Path, sys.argv[1:])
smoke = runpy.run_path(str(root / "infrastructure/linux-smoke/check.py"))
smoke["snapshot"](sandbox)
with tarfile.open(sandbox / "source.tar") as source:
    manifest = json.load(source.extractfile("package.json"))
    for patch in manifest.get("pnpm", {}).get("patchedDependencies", {}).values():
        if patch not in source.getnames() or source.extractfile(patch).read() != (root / patch).read_bytes():
            sys.exit(f"Missing or stale pnpm patch in Linux build: {patch}")
PY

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
# Only "draft": true counts as a draft.
printf '[[{"id": 41, "draft": "yes", "tag_name": "v1.2.3"}, {"id": 42, "draft": 1, "tag_name": "v1.2.3"}]]' > "$sandbox/listing.json"
test -z "$(assemble drafts --tag v1.2.3 < "$sandbox/listing.json")" || fail "a truthy non-boolean draft flag"
for bad_id in '"41"' '"41/../../x"' '41.5' 'true' '0' '-1' 'null'; do
  printf '[[{"id": %s, "draft": true, "tag_name": "v1.2.3"}]]' "$bad_id" > "$sandbox/listing.json"
  refuse assemble drafts --tag v1.2.3 < "$sandbox/listing.json"
done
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

# --- Package evidence -------------------------------------------------------
# Windows decodes text without an explicit encoding with its code page (cp1252),
# which has no character for byte 0x81: "😁" is F0 9F 98 81 in UTF-8. Run the
# inventory on a synthetic tree whose cargo, crate and npm metadata carry it, and
# turn every omitted encoding into an error so this fails on Linux and macOS too.
strict() { "$python" -X warn_default_encoding -W error::EncodingWarning "$@"; }
ev="$sandbox/evidence"
mkdir -p "$ev/scripts" "$ev/bin" "$ev/apps/desktop/node_modules/emoji-parse" "$ev/out"
cp "$root/scripts/package-evidence.py" "$root/scripts/prepare_duckdb.py" "$ev/scripts/"
"$python" - "$ev" <<'PY'
import json, sys
from pathlib import Path
ev = Path(sys.argv[1])
pkg = lambda name, source=None: dict(id=f"{name} 1.0.0", name=name, version="1.0.0", source=source,
                                     license="MIT/Apache-2.0", authors=["Zoë Łukasz 😁 <z@example.org>"],
                                     description="Parses 😁 and 日本語 metadata")
meta = dict(packages=[pkg("datastratum-desktop"), pkg("emoji-crate", "registry+https://github.com/rust-lang/crates.io-index")],
            resolve=dict(nodes=[dict(id="datastratum-desktop 1.0.0", deps=[dict(pkg="emoji-crate 1.0.0", dep_kinds=[dict(kind=None)])]),
                                dict(id="emoji-crate 1.0.0", deps=[])]))
(ev / "metadata.json").write_bytes(json.dumps(meta, ensure_ascii=False).encode("utf-8"))
(ev / "Cargo.lock").write_bytes('version = 4\n\n[[package]]\nname = "emoji-crate"\nversion = "1.0.0"\n'
    'source = "registry+https://github.com/rust-lang/crates.io-index"\nchecksum = "{}"\n# Zoë 😁\n'.format("ab" * 32).encode("utf-8"))
(ev / "package.json").write_bytes(b'{"version": "0.1.0"}')
(ev / "apps/desktop/package.json").write_bytes(b'{"dependencies": {"emoji-parse": "1.0.0"}}')
(ev / "apps/desktop/node_modules/emoji-parse/package.json").write_bytes(
    json.dumps(dict(name="emoji-parse", version="1.0.0", license="MIT", author="Zoë 😁"), ensure_ascii=False).encode("utf-8"))
PY
printf '#!/bin/sh\ncat "%s/metadata.json"\n' "$ev" > "$ev/bin/cargo"
printf '#!/bin/sh\necho 0123456789abcdef0123456789abcdef01234567\n' > "$ev/bin/git"
chmod +x "$ev/bin/cargo" "$ev/bin/git"
printf 'installer\n' > "$ev/DataStratum_0.1.0_x64-setup.exe"
PATH="$ev/bin:$PATH" strict "$ev/scripts/package-evidence.py" "$ev/DataStratum_0.1.0_x64-setup.exe" \
  --target x86_64-pc-windows-msvc --source-revision 0123456789abcdef0123456789abcdef01234567 --output-dir "$ev/out" > /dev/null \
  || fail "package evidence with non-cp1252 metadata"
"$python" - "$ev/out" <<'PY' || fail "package evidence output"
import hashlib, json, sys
from pathlib import Path
out = Path(sys.argv[1])
name = "DataStratum_0.1.0_x64-setup.exe"
digest = hashlib.sha256(b"installer\n").hexdigest()
assert (out / (name + ".sha256")).read_bytes() == f"{digest}  {name}\n".encode(), "checksum line must be exact, with LF"
raw = (out / (name + ".spdx.json")).read_bytes()
assert b"\r" not in raw and raw.endswith(b"}\n"), "SPDX must use LF"
names = {p["name"]: p for p in json.loads(raw)["packages"]}
assert names["emoji-crate"]["licenseDeclared"] == "MIT OR Apache-2.0" and "emoji-parse" in names, names
PY

# --- Windows portability helpers ---------------------------------------------
# bounded() must stop a command at its limit and end its whole process tree, also
# when a child of the command still holds its output open. Off Windows its POSIX
# branch, a process group, stands in for taskkill /T.
strict - "$root" "$sandbox" <<'PY' || fail "bounded() waited past its limit or left a process behind"
import importlib.util, subprocess, sys, time
from pathlib import Path
root, sandbox = Path(sys.argv[1]), Path(sys.argv[2])
spec = importlib.util.spec_from_file_location("portability", root / "scripts/release/windows_portability.py")
portability = importlib.util.module_from_spec(spec)
spec.loader.exec_module(portability)
logs = sandbox / "portability-logs"
logs.mkdir()
child = sandbox / "child.pid"
began = time.monotonic()
failure, out, _ = portability.bounded(
    ["sh", "-c", '(echo started; sleep 300) & echo $! > "$1"; sleep 300', "sh", str(child)], "tree", logs, 2)
took = time.monotonic() - began
assert failure.startswith("timed out after 2 s"), failure
assert out == "started\n", repr(out)
assert took < 30, f"bounded() returned after {took:.0f} s"
pid = child.read_text(encoding="utf-8").strip()
for _ in range(50):
    state = subprocess.run(["ps", "-o", "stat=", "-p", pid], capture_output=True, text=True,
                           encoding="utf-8").stdout.strip()
    if not state or state.startswith("Z"):  # gone, or ended and not yet reaped
        break
    time.sleep(0.1)
else:
    sys.exit(f"the child that held the output still runs: {state}")
PY

# Every Python script a Windows job runs, and every module from scripts/ that
# one of them loads: a static check that each text-mode file or subprocess call
# names its encoding, since the self-tests above exercise only part of them.
# It sees open(), io.open() and os.fdopen() in text mode, where a mode in a
# variable counts as text; Path.open() with a literal text mode; gzip, bz2 and
# lzma .open() with a literal "t" mode; read_text() and write_text(); tempfile's
# NamedTemporaryFile, TemporaryFile and SpooledTemporaryFile with a text mode;
# os.popen(); and subprocess calls with text= or universal_newlines=, also
# through `import subprocess as x` and `from subprocess import run`.
# encoding=None counts as no encoding. It does not see: a mode or text= passed
# through **kwargs; Path.open() or a compressed .open() with a mode in a variable
# (Path.open(mode) cannot be told from archive.open(member)); a call inside a
# wrapper function whose callers pass text=True (check-postgres-tls.py's run()
# adds the encoding itself); or print() to a redirected stdout. A call whose
# lines carry "# encoding: locale" decodes in the locale on purpose, with the
# reason in a comment.
"$python" - "$root" <<'PY' || fail "a script that runs on Windows omits an encoding"
import ast, sys
from pathlib import Path
root = Path(sys.argv[1])
FILES = ["scripts/package-evidence.py", "scripts/prepare_duckdb.py", "scripts/check-postgres-tls.py",
         "scripts/release/notices.py", "scripts/release/installed_sidecars.py", "scripts/release/version.py",
         "scripts/release/windows_portability.py", "scripts/release/msix.py", "scripts/release/store_release.py"]
ARCHIVES = {"tarfile", "zipfile", "webbrowser", "os"}
COMPRESSED = {"gzip", "bz2", "lzma"}  # .open() is binary unless the mode has "t"
TEMPORARY = {"NamedTemporaryFile", "TemporaryFile", "SpooledTemporaryFile"}
SUBPROCESS = {"run", "Popen", "call", "check_call", "check_output", "getoutput", "getstatusoutput"}


def text_mode(mode, default_text=True):
    if mode is None:
        return default_text
    return not (isinstance(mode, ast.Constant) and isinstance(mode.value, str) and "b" in mode.value)


bad = []
for name in FILES:
    source = (root / name).read_text(encoding="utf-8")
    lines = source.splitlines()
    tree = ast.parse(source, name)
    # Names bound to the subprocess module or to its functions, the tempfile classes and io.open.
    modules, functions, temporary, io_open = {"subprocess"}, {}, set(TEMPORARY), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            modules |= {a.asname for a in node.names if a.name == "subprocess" and a.asname}
        elif isinstance(node, ast.ImportFrom) and node.module == "subprocess":
            functions.update({a.asname or a.name: a.name for a in node.names if a.name in SUBPROCESS})
        elif isinstance(node, ast.ImportFrom) and node.module == "tempfile":
            temporary |= {a.asname or a.name for a in node.names if a.name in TEMPORARY}
        elif isinstance(node, ast.ImportFrom) and node.module == "io":
            io_open |= {a.asname or a.name for a in node.names if a.name == "open"}
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        keywords = {k.arg: k.value for k in node.keywords if k.arg}
        encoding = keywords.get("encoding")
        if encoding is not None and not (isinstance(encoding, ast.Constant) and encoding.value is None):
            continue
        f, why = node.func, None
        attr = f.attr if isinstance(f, ast.Attribute) else None
        receiver = f.value.id if isinstance(f, ast.Attribute) and isinstance(f.value, ast.Name) else None
        called = f.id if isinstance(f, ast.Name) else None
        if called == "open" or called in io_open or (receiver in ("io", "os") and attr in ("open", "fdopen")
                                                    and not (receiver == "os" and attr == "open")):
            if text_mode(node.args[1] if len(node.args) > 1 else keywords.get("mode")):
                why = f"{(receiver + '.') if receiver else ''}{attr or called}() in text mode without an explicit encoding"
        elif receiver in COMPRESSED and attr == "open":
            mode = node.args[1] if len(node.args) > 1 else keywords.get("mode")
            if isinstance(mode, ast.Constant) and isinstance(mode.value, str) and "t" in mode.value:
                why = f"{receiver}.open() in text mode without an explicit encoding"
        elif attr == "open":
            literal = not node.args or (isinstance(node.args[0], ast.Constant) and isinstance(node.args[0].value, str))
            # Path.open(mode); archive.open(member) and tarfile.open(fileobj=...) are binary.
            if receiver not in ARCHIVES and receiver not in modules and "fileobj" not in keywords and literal \
                    and text_mode(node.args[0] if node.args else keywords.get("mode")):
                why = ".open() in text mode without an explicit encoding"
        elif attr in ("read_text", "write_text"):
            why = attr + "() without an explicit encoding"
        elif called in temporary or (receiver == "tempfile" and attr in TEMPORARY):
            if text_mode(node.args[0] if node.args else keywords.get("mode"), default_text=False):
                why = "a temporary file in text mode without an explicit encoding"
        elif receiver == "os" and attr == "popen":
            why = "os.popen() decodes in the locale and takes no encoding; use subprocess"
        elif (receiver in modules and attr in SUBPROCESS) or called in functions:
            program = attr if receiver in modules else functions[called]
            if program in ("getoutput", "getstatusoutput"):
                why = f"subprocess.{program}() decodes in the locale and takes no encoding"
            for key in ("text", "universal_newlines"):
                value = keywords.get(key)
                if value is not None and not (isinstance(value, ast.Constant) and value.value in (False, None)):
                    why = f"subprocess.{program}({key}=...) without an explicit encoding"
        if why and not any("# encoding: locale" in lines[i - 1] for i in range(node.lineno, node.end_lineno + 1)):
            bad.append(f"{name}:{node.lineno}: {why}")
if bad:
    sys.exit("\n".join(bad))
PY

# --- MSIX ------------------------------------------------------------------
msix() { strict "$root/scripts/release/msix.py" "$@"; }
publisher='CN=12345678-ABCD-4EF0-9876-0123456789AB'
msix store-version 1.1.0.0 > /dev/null
for bad in 0.1.0.0 1.1.0.1 1.1.0 65536.0.0.0 01.1.0.0 '1.1.0.0;id' ''; do refuse msix store-version "$bad"; done
msix manifest --store-version 1.1.0.0 --identity-name Example.DataStratum --publisher "$publisher" \
  --publisher-display-name 'A & B <"c">' --output "$sandbox/AppxManifest.xml"
grep -Fq '<PublisherDisplayName>A &amp; B &lt;"c"&gt;</PublisherDisplayName>' "$sandbox/AppxManifest.xml" || fail "display name not escaped"
refuse msix manifest --store-version 1.1.0.0 --identity-name Example --publisher "$publisher" \
  --publisher-display-name Example --virtualization disabled --output "$sandbox/m.xml"
# Partner Center rejects hidden applications without a headless-app waiver.
# Keep one visible application and a stable alias for the MCP companion.
"$python" - "$sandbox/AppxManifest.xml" <<'PY'
import sys
import xml.etree.ElementTree as ET

root = ET.parse(sys.argv[1])
assert root.find("./{*}Identity").get("ProcessorArchitecture") == "x64"
runtime, = root.findall("./{*}Dependencies/{*}PackageDependency")
assert runtime.attrib == {
    "Name": "Microsoft.VCLibs.140.00.UWPDesktop",
    "MinVersion": "14.0.33728.0",
    "Publisher": "CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US",
}
capabilities, = root.findall("./{*}Capabilities")
assert [c.get("Name") for c in capabilities] == ["runFullTrust"]
assert root.find(".//{*}FileSystemWriteVirtualization") is None
assert root.find(".//{*}RegistryWriteVirtualization") is None
app, = root.findall("./{*}Applications/{*}Application")
assert app.get("Id") == "DataStratum" and app.get("Executable") == "datastratum-desktop.exe"
visual, = app.findall("{*}VisualElements")
assert visual.get("AppListEntry", "default") == "default"
extension, = app.findall("./{*}Extensions/{*}Extension")
assert extension.get("Category") == "windows.appExecutionAlias"
assert extension.get("EntryPoint") == "Windows.FullTrustApplication"
assert extension.get("Executable") == "datastratum-mcp.exe"
alias, = extension.findall("./{*}AppExecutionAlias/{*}ExecutionAlias")
assert alias.get("Alias") == extension.get("Executable")
PY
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
"$PYTHON" - "$3/AppxManifest.xml" "$5" <<'PY'
from pathlib import Path
import sys
from zipfile import ZipFile

with ZipFile(sys.argv[2], "w") as package:
    manifest = Path(sys.argv[1]).read_bytes()
    if Path(sys.argv[2]).name == "altered.msix":
        manifest = manifest.replace(b"runFullTrust", b"unvirtualizedResources")
    package.writestr("AppxManifest.xml", manifest)
PY
SH
chmod +x "$sandbox/makeappx"
pack() { PYTHON="$python" msix pack --installed "$installed" --assets "$sandbox/assets" --version 1.1.0 --store-version 1.1.0.0 \
  --identity-name Example.DataStratum --publisher "$publisher" --publisher-display-name Example \
  --makeappx "$sandbox/makeappx" "$@"; }
mkdir "$sandbox/store"
pack --output "$sandbox/store/DataStratum.msix" > /dev/null
test -f "$sandbox/store/DataStratum.msix.sha256" || fail "missing MSIX checksum"
! grep -q uninstall.exe "$sandbox/store/layout.txt" || fail "the NSIS uninstaller must not be packaged"
grep -q AppxManifest.xml "$sandbox/store/layout.txt" || fail "missing manifest"
grep -q Square150x150Logo.png "$sandbox/store/layout.txt" || fail "missing logo"
refuse pack --output "$sandbox/store/DataStratum.msix"
refuse pack --virtualization disabled --output "$sandbox/store/disabled.msix"
refuse pack --output "$sandbox/store/altered.msix"
test ! -e "$sandbox/store/altered.msix.sha256" || fail "checksum published for changed manifest"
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
# --- Workflow steps, run as written -----------------------------------------
# The steps below run from the workflow files with a gh stand-in that returns
# canned answers. When a real gh is installed, the stand-in first passes the
# same arguments to it, offline: a proxy on a closed local port stops every
# request, and any answer other than a refused connection (an unknown flag,
# --slurp with --jq) fails the test.
real_gh=$(command -v gh || true)
mkdir -p "$sandbox/bin" "$sandbox/gh-home"
export GH_SANDBOX="$sandbox/gh-home" REAL_GH="$real_gh" GH_LOG="$sandbox/gh.log" GH_ALL="$sandbox/gh-all.log" \
  GH_REJECTED="$sandbox/gh-rejected.log"
cat > "$sandbox/bin/gh" <<'GH'
#!/usr/bin/env bash
if [ -n "$REAL_GH" ]; then
  out=$(env -i PATH="$PATH" HOME="$GH_SANDBOX" GH_CONFIG_DIR="$GH_SANDBOX" GH_TOKEN=offline GH_REPO=owner/name \
    HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9 \
    GH_NO_UPDATE_NOTIFIER=1 GH_PROMPT_DISABLED=1 "$REAL_GH" "$@" 2>&1 < /dev/null) || true
  grep -Eq 'proxyconnect|Sigstore verifier' <<< "$out" || printf 'gh %s\n  %s\n' "$*" "$out" >> "$GH_REJECTED"
fi
printf '%s\n' "$*" >> "$GH_LOG"
printf '%s\n' "$*" >> "$GH_ALL"
case "$*" in
  "api --paginate --slurp repos/"*/pulls/*/files) cat "$GH_FILES" ;;
  "api --paginate --slurp repos/"*/releases)
    # Fail once when asked, as a flaky API would.
    if [ -e "$GH_RELEASES.fail-once" ]; then rm -f "$GH_RELEASES.fail-once"; exit 1; fi
    cat "$GH_RELEASES" ;;
  "api --paginate repos/"*/git/matching-refs/tags/*) printf '%s' "${GH_TAGS:-}" ;;
  "api --paginate repos/"*/releases" "*) printf '%s' "${GH_RELEASE_TAGS:-}" ;;
  "api --method DELETE "*) ;;
  "workflow run store.yml "*) ;;
  "release create "*) [ "$GH_CREATE" = ok ] ;;
  *) echo "gh stand-in: unexpected call: $*" >&2; exit 2 ;;
esac
GH
chmod +x "$sandbox/bin/gh"
# step FILE NAME DIR [VAR=VALUE...]: run a step in DIR with GitHub's shell.
step() {
  local file=$1 name=$2 dir=$3; shift 3
  "$python" "$root/scripts/ci/workflow-step.py" "$root/.github/workflows/$file" "$name" > "$sandbox/step.sh"
  local shell; shell=$(head -1 "$sandbox/step.sh"); shell=${shell#\# shell: }
  # shellcheck disable=SC2086 # the shell and its options are separate words
  (cd "$dir" && env PATH="$sandbox/bin:$PATH" GITHUB_REPOSITORY=owner/name RUNNER_TEMP="$sandbox" "$@" \
    $shell "$sandbox/step.sh" < /dev/null > "$sandbox/step.out" 2>&1)
}
# A numeric 0.x release has the prerelease flag. Exercise the actual dispatch
# command and ensure labelled builds cannot dispatch the privileged workflow.
"$python" -X warn_default_encoding -W error::EncodingWarning "$root/scripts/ci/test-store-submission.py"
for release in 'v0.1.4 true yes' 'v1.0.0 false yes' 'v1.0.0 true no' 'v0.1.4-rc.1 true no' 'main false no'; do
  read -r tag preview dispatch <<< "$release"
  : > "$GH_LOG"
  step store.yml "Dispatch the published release on main" "$sandbox" TAG="$tag" PRERELEASE="$preview" AUTO_SUBMIT=true \
    RELEASE_ID=71 GITHUB_SHA=abc123 || fail "Store release dispatch"
  if [ "$dispatch" = yes ]; then
    test "$(cat "$GH_LOG")" = "workflow run store.yml --repo owner/name --ref main -f tag=$tag -f mode=submit -f release_id=71 -f revision=abc123" ||
      fail "misdirected Store dispatch for $tag"
  else
    test ! -s "$GH_LOG" || fail "unexpected Store dispatch for $tag"
  fi
done
for toggle in '' false; do
  : > "$GH_LOG"
  step store.yml "Dispatch the published release on main" "$sandbox" TAG=v0.1.4 PRERELEASE=true AUTO_SUBMIT="$toggle" \
    RELEASE_ID=71 GITHUB_SHA=abc123 GITHUB_STEP_SUMMARY="$sandbox/store-summary" GITHUB_SERVER_URL=https://github.com ||
    fail "Store package fallback"
  grep -q 'mode=package' "$GH_LOG" && grep -q 'Automatic submission is off' "$sandbox/store-summary" ||
    fail "Store access must stay off until explicitly enabled"
done
# Both native.yml steps must keep pipefail, which only an explicit bash shell sets.
for name in "Decide from the changed files" "Report the package builds"; do
  header=$("$python" "$root/scripts/ci/workflow-step.py" "$root/.github/workflows/native.yml" "$name" | head -1)
  test "$header" = '# shell: bash -eo pipefail' || fail "native.yml step lost shell: bash: $name"
done

# Scope: the current script, and an older one that only prints its decision
# and must not lead to skipped builds.
base="$sandbox/base"
mkdir -p "$base/scripts/ci"
cp "$changed" "$base/scripts/ci/changed-scope.py"
decision() {
  : > "$sandbox/github-output"
  step native.yml "Decide from the changed files" "$base" GITHUB_EVENT_NAME="$1" NUMBER=7 \
    GITHUB_OUTPUT="$sandbox/github-output" GH_FILES="$sandbox/files.json" || return
  grep -E '^package=' "$sandbox/github-output" | tail -1
}
listing README.md 'docs/a.md=>docs/b.md' > "$sandbox/files.json"
test "$(decision pull_request)" = package=false || fail "scope step, docs only"
test "$(decision push)" = package=true || fail "scope step, push"
listing 'src/x.tsx=>src/x.md' > "$sandbox/files.json"
test "$(decision pull_request)" = package=true || fail "scope step, renamed code"
printf 'import sys\nprint("package=true")\n' > "$base/scripts/ci/changed-scope.py"
listing README.md > "$sandbox/files.json"
test "$(decision pull_request)" = package=true || fail "scope step, older script that writes no decision"
printf 'import sys\nsys.exit(3)\n' > "$base/scripts/ci/changed-scope.py"
if decision pull_request > /dev/null; then fail "scope step, crashing script"; fi
rm "$base/scripts/ci/changed-scope.py"
test "$(decision pull_request)" = package=true || fail "scope step, no script"
# Result: the workflow's own guards, with the current script, an older one
# that accepts anything, and none.
# outcome SCOPE DECISION PACKAGE [WALKTHROUGH WINDOWS_TESTS]: the two test jobs
# that run beside the package builds end like them unless given.
outcome() {
  step native.yml "Report the package builds" "$base" SCOPE="$1" DECISION="$2" PACKAGE="$3" \
    WALKTHROUGH="${4-$3}" WINDOWS_TESTS="${5-$3}"
}
for script in current permissive none; do
  case $script in
    current) cp "$changed" "$base/scripts/ci/changed-scope.py" ;;
    permissive) printf 'print("package=true")\n' > "$base/scripts/ci/changed-scope.py" ;;
    none) rm -f "$base/scripts/ci/changed-scope.py" ;;
  esac
  outcome success true success || fail "result step ($script): built and passed"
  [ $script = none ] || outcome success false skipped || fail "result step ($script): documentation only"
  for refused in 'success||skipped' 'success|true|skipped' 'success|maybe|skipped' 'success||success' \
      'success|true|failure' 'success|false|cancelled' 'failure|false|skipped' 'cancelled|true|success' \
      'success|true|success|failure|success' 'success|true|success|success|failure' \
      'success|true|success|cancelled|success' 'success|true|success|success|cancelled' \
      'success|true|success|skipped|success' 'success|true|success|success|skipped' \
      'success|true|success||success' 'success|true|success|success|' \
      'success|false|skipped|success|skipped' 'success|false|skipped|skipped|failure'; do
    IFS='|' read -r s d p w t <<< "$refused"
    if [ "$(tr -cd '|' <<< "$refused")" = '||||' ]; then
      if outcome "$s" "$d" "$p" "$w" "$t"; then fail "result step ($script) passed $refused"; fi
    elif outcome "$s" "$d" "$p"; then fail "result step ($script) passed $refused"; fi
  done
done

# Release: the existence check and the draft, with the real gh checking flags.
work="$sandbox/draft-work"
mkdir -p "$work/draft"
ln -s "$root/scripts" "$work/scripts"
cp -R "$sandbox/release" "$work/draft/release"
echo notes > "$work/notes.md"
releases() {
  "$python" - "$work/draft/release" "$1" > "$sandbox/releases.json" <<'PY'
import hashlib, json, sys
from pathlib import Path
files = sorted(Path(sys.argv[1]).iterdir())
assets = [{"name": f.name, "size": f.stat().st_size, "state": "uploaded",
           "digest": "sha256:" + hashlib.sha256(f.read_bytes()).hexdigest()} for f in files]
mode = sys.argv[2]
if mode == "missing":
    assets = assets[1:]
drafts = [] if mode == "none" else [{"id": 41, "draft": True, "tag_name": "v1.2.3", "assets": assets}]
print(json.dumps([drafts, [{"id": 7, "draft": False, "tag_name": "v1.0.0", "assets": []}]]))
PY
}
existing() { step release.yml "Refuse a tag or release that already exists" "$work" TAG=v1.2.3 "$@"; }
existing || fail "existence check, nothing exists"
if existing GH_TAGS=refs/tags/v1.2.3; then fail "existence check, tag exists"; fi
if existing GH_RELEASE_TAGS=v1.2.3; then fail "existence check, release exists"; fi
# draft CREATE LISTING [listfail]: prints the exit status and the number of
# deletions. With listfail, the first releases listing after create fails.
draft() {
  releases "$2"
  rm -f "$sandbox/releases.json.fail-once"
  if [ "${3:-}" = listfail ]; then touch "$sandbox/releases.json.fail-once"; fi
  : > "$GH_LOG"
  local status=0
  step release.yml "Create the draft release on the built commit" "$work" TAG=v1.2.3 VERSION=1.2.3 PRERELEASE=true \
    GITHUB_SHA=0123456789abcdef0123456789abcdef01234567 GH_CREATE="$1" GH_RELEASES="$sandbox/releases.json" || status=$?
  echo "$status $(grep -c 'method DELETE' "$GH_LOG")"
}
test "$(draft ok all)" = '0 0' || fail "draft, complete upload"
test "$(draft ok missing)" = '1 1' || fail "draft, missing asset must be deleted"
test "$(draft fail missing)" = '1 1' || fail "draft, failed create must be deleted"
test "$(draft fail none)" = '1 0' || fail "draft, failed create without a draft"
test "$(draft ok all listfail)" = '1 1' || fail "draft, a failing listing after create must discard the draft"
grep -q -- '--prerelease' "$GH_LOG" || fail "draft, prerelease flag"
# The attestation command printed in the release notes.
cp "$work/draft/release/SHA256SUMS" "$work/DOWNLOADED-FILE"
"$python" - "$sandbox/notes.md" > "$sandbox/verify.sh" <<'PY'
import sys
lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
start = next(i for i, line in enumerate(lines) if line.startswith("gh attestation verify"))
command = [lines[start]]
while command[-1].endswith("\\"):
    start += 1
    command.append(lines[start])
print("\n".join(command))
PY
(cd "$work" && PATH="$sandbox/bin:$PATH" bash "$sandbox/verify.sh" > /dev/null 2>&1) || true
if [ -n "$real_gh" ]; then
  if [ -s "$GH_REJECTED" ]; then cat "$GH_REJECTED" >&2; fail "gh refused arguments that a workflow passes"; fi
  echo "Checked the arguments of $(wc -l < "$GH_ALL" | tr -d ' ') gh calls offline with $("$real_gh" --version | head -1)."
else
  echo "No gh installed: gh arguments were not checked." >&2
fi

echo "Release script checks passed."
