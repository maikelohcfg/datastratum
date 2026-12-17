"""Check or change the DataStratum application version in every place that records it.

The version lives in five files that must agree:

- apps/desktop/src-tauri/tauri.conf.json  ("version")
- Cargo.toml                              ([workspace.package] version)
- Cargo.lock                              (every workspace crate)
- package.json and apps/desktop/package.json ("version")

    python3 scripts/release/version.py current
    python3 scripts/release/version.py check 0.1.0
    python3 scripts/release/version.py bump 0.2.0-preview.1

`bump` rewrites the files; commit the result before starting a release.
`check` is what the release workflow runs. It treats the version as data:
nothing here passes it to a shell.
"""

import argparse
import glob
import json
import os
from pathlib import Path
import re
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]

# A deliberately small subset of SemVer: MAJOR.MINOR.PATCH with an optional
# alpha, beta, preview or rc number. No build metadata, no leading zeros, at
# most four digits per part, ASCII only.
VERSION = re.compile(
    r"(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]{0,3})"
    r"(?:-(alpha|beta|preview|rc)\.([1-9][0-9]{0,2}))?",
    re.ASCII,
)

TAURI = "apps/desktop/src-tauri/tauri.conf.json"
PACKAGES = ["package.json", "apps/desktop/package.json"]


class VersionError(Exception):
    pass


def parse(value):
    """Return (major, minor, patch, label, number) or raise VersionError."""
    if not isinstance(value, str) or len(value) > 32 or VERSION.fullmatch(value) is None:
        raise VersionError(
            "Use MAJOR.MINOR.PATCH, optionally followed by -alpha.N, -beta.N, -preview.N or -rc.N "
            "(for example 0.1.0 or 0.1.0-preview.1)."
        )
    major, minor, patch, label, number = VERSION.fullmatch(value).groups()
    return int(major), int(minor), int(patch), label, int(number) if number else None


def describe(value):
    major, _, _, label, _ = parse(value)
    return {
        "version": value,
        "tag": "v" + value,
        # GitHub marks a release as a prerelease for a labelled version and for
        # anything below 1.0.
        "prerelease": bool(label) or major == 0,
    }


def workspace_crates(root):
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    names = set()
    for pattern in manifest["workspace"]["members"]:
        for member in sorted(glob.glob(str(root / pattern))):
            path = Path(member) / "Cargo.toml"
            if not path.is_file():
                continue
            package = tomllib.loads(path.read_text(encoding="utf-8"))["package"]
            if package.get("version") != {"workspace": True}:
                raise VersionError(f"{path.relative_to(root)} must use version.workspace = true")
            names.add(package["name"])
    if not names:
        raise VersionError("Cargo.toml lists no workspace crates")
    return names


def recorded(root):
    """Return {file: version} for every place that records the version."""
    found = {}
    found[TAURI] = json.loads((root / TAURI).read_text(encoding="utf-8")).get("version")
    for name in PACKAGES:
        found[name] = json.loads((root / name).read_text(encoding="utf-8")).get("version")
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    found["Cargo.toml"] = cargo.get("workspace", {}).get("package", {}).get("version")
    crates = workspace_crates(root)
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    locked = {p["version"] for p in lock["package"] if p["name"] in crates and "source" not in p}
    seen = {p["name"] for p in lock["package"] if p["name"] in crates and "source" not in p}
    if seen != crates:
        raise VersionError("Cargo.lock does not list every workspace crate: " + ", ".join(sorted(crates - seen)))
    found["Cargo.lock"] = locked.pop() if len(locked) == 1 else sorted(locked)
    return found


def check(root, expected):
    parse(expected)
    mismatched = {name: value for name, value in recorded(root).items() if value != expected}
    if mismatched:
        details = "; ".join(f"{name} has {value!r}" for name, value in sorted(mismatched.items()))
        raise VersionError(
            f"The requested version {expected} does not match the repository: {details}. "
            "Run scripts/release/version.py bump first and commit the result."
        )
    return describe(expected)


def current(root):
    values = recorded(root)
    distinct = {json.dumps(v) for v in values.values()}
    if len(distinct) != 1:
        raise VersionError("The version files disagree: " + json.dumps(values, sort_keys=True))
    value = values[TAURI]
    parse(value)
    return value


def replace_once(text, pattern, replacement, name):
    result, count = re.subn(pattern, replacement, text, count=0, flags=re.M)
    if count != 1:
        raise VersionError(f"Expected exactly one version entry in {name}, found {count}")
    return result


def bump(root, new):
    parse(new)
    old = current(root)
    if old == new:
        return old
    esc = re.escape(old)
    edits = {}
    for name in [TAURI, *PACKAGES]:
        text = (root / name).read_text(encoding="utf-8")
        edits[name] = replace_once(text, rf'^(  "version": )"{esc}"(,?)$', rf'\g<1>"{new}"\g<2>', name)

    text = (root / "Cargo.toml").read_text(encoding="utf-8")
    section = re.search(r"^\[workspace\.package\]\n(?:(?!^\[).*\n?)*", text, re.M)
    if section is None:
        raise VersionError("Cargo.toml has no [workspace.package] section")
    body = replace_once(section.group(0), rf'^version = "{esc}"$', f'version = "{new}"', "Cargo.toml")
    edits["Cargo.toml"] = text[: section.start()] + body + text[section.end() :]

    crates = workspace_crates(root)
    text = (root / "Cargo.lock").read_text(encoding="utf-8")
    changed = 0

    def lock_entry(match):
        nonlocal changed
        if match.group(1) not in crates:
            return match.group(0)
        changed += 1
        return f'[[package]]\nname = "{match.group(1)}"\nversion = "{new}"\n'

    # Path crates have no "source" line, so the next line after the version is
    # either "dependencies" or the blank line that ends the entry.
    edits["Cargo.lock"] = re.sub(
        rf'^\[\[package\]\]\nname = "([^"\n]+)"\nversion = "{esc}"\n(?!source = )', lock_entry, text, flags=re.M
    )
    if changed != len(crates):
        raise VersionError(f"Updated {changed} of {len(crates)} workspace crates in Cargo.lock")

    for name, content in edits.items():
        path = root / name
        temporary = path.with_name(path.name + ".version-tmp")
        temporary.write_text(content, encoding="utf-8")
        os.replace(temporary, path)
    check(root, new)
    return old


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=ROOT, help=argparse.SUPPRESS)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("current", help="print the version all files agree on")
    checking = commands.add_parser("check", help="confirm every file records VERSION")
    checking.add_argument("version")
    checking.add_argument("--github-output", type=Path, help="append version, tag and prerelease to this file")
    checking.add_argument("--unlabelled", action="store_true", help="refuse -alpha, -beta, -preview and -rc versions")
    bumping = commands.add_parser("bump", help="write VERSION into every file")
    bumping.add_argument("version")
    args = parser.parse_args(argv)
    try:
        if args.command == "current":
            print(current(args.root))
        elif args.command == "check":
            if args.unlabelled and parse(args.version)[3]:
                raise VersionError(
                    f"{args.version} has a label, which the release workflow refuses for now: the DEB, RPM, "
                    "NSIS and MSIX packagers have not been tried with one, and Debian could sort "
                    "0.1.0-preview.1 after 0.1.0. Release a plain version such as 0.1.0; every version "
                    "below 1.0 is already published as a prerelease."
                )
            result = check(args.root, args.version)
            if args.github_output:
                with args.github_output.open("a", encoding="utf-8") as output:
                    for key, value in result.items():
                        output.write(f"{key}={str(value).lower() if isinstance(value, bool) else value}\n")
            print(json.dumps(result))
        else:
            old = bump(args.root, args.version)
            print(f"Changed the version from {old} to {args.version} in {TAURI}, Cargo.toml, Cargo.lock, "
                  f"{' and '.join(PACKAGES)}. Review and commit the change.")
    except VersionError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
