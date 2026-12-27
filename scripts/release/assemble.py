"""Assemble the files of a draft release and write its notes.

The release workflow downloads one artifact per platform into a folder such as

    dist/release-macos-arm64/DataStratum_0.1.0_aarch64.dmg
    dist/release-macos-arm64/DataStratum_0.1.0_aarch64.dmg.sha256
    dist/release-macos-arm64/DataStratum_0.1.0_aarch64.dmg.spdx.json
    dist/release-macos-arm64/macos-arm64.signing.json
    ...

and then runs

    python3 scripts/release/assemble.py collect --dist dist --output release --version 0.1.0
    python3 scripts/release/assemble.py notes --release release --version 0.1.0 \
        --commit SHA --repository OWNER/NAME --run-url URL [--attested] --output notes.md
    gh api --paginate --slurp repos/OWNER/NAME/releases | \
        python3 scripts/release/assemble.py uploaded --release release --tag v0.1.0

`collect` refuses anything unexpected: a missing or extra platform, a missing
or extra installer, a checksum that does not match the file, an inventory that
is not SPDX 2.3, or two platforms producing the same file name. It writes
SHA256SUMS. `notes` writes the release notes, including what each platform's
signing means for the person installing it.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from version import VersionError, describe  # noqa: E402

# Platform -> installer suffixes the platform must produce, one file each.
PLATFORMS = {
    "macos-arm64": [".dmg"],
    "macos-x64": [".dmg"],
    "windows-x64": [".exe"],
    "linux-x64": [".deb", ".rpm"],
}
LABELS = {
    "macos-arm64": "macOS, Apple silicon",
    "macos-x64": "macOS, Intel",
    "windows-x64": "Windows x64",
    "linux-x64": "Linux x64 (DEB and RPM)",
}
SIGNING = {"unsigned", "ad-hoc", "signed", "signed-notarized"}
SAFE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._+-]{0,200}", re.ASCII)


class AssemblyError(Exception):
    pass


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def collect(dist, output, version):
    describe(version)
    if output.exists():
        raise AssemblyError(f"{output} already exists")
    folders = sorted(p for p in dist.iterdir() if p.is_dir())
    names = {p.name for p in folders}
    expected = {"release-" + platform for platform in PLATFORMS}
    if names != expected:
        raise AssemblyError(
            f"Expected exactly the artifacts {sorted(expected)}, found {sorted(names)}"
        )
    stray = [p.name for p in dist.iterdir() if not p.is_dir()]
    if stray:
        raise AssemblyError(f"Unexpected files next to the artifacts: {stray}")

    files = {}
    signing = {}
    for platform, suffixes in PLATFORMS.items():
        folder = dist / ("release-" + platform)
        entries = sorted(folder.iterdir())
        for entry in entries:
            if not entry.is_file() or entry.is_symlink() or not SAFE_NAME.fullmatch(entry.name):
                raise AssemblyError(f"Unexpected entry {entry}")
        marker = folder / f"{platform}.signing.json"
        if not marker.is_file():
            raise AssemblyError(f"{folder.name} has no {marker.name}")
        record = json.loads(marker.read_text(encoding="utf-8"))
        if record.get("platform") != platform or record.get("status") not in SIGNING:
            raise AssemblyError(f"{marker} is not a valid signing record")
        signing[platform] = record["status"]

        installers = [e for e in entries if e.suffix in suffixes]
        found = sorted(e.suffix for e in installers)
        if found != sorted(suffixes):
            raise AssemblyError(f"{folder.name} must contain one {' and one '.join(suffixes)}, found {found}")
        for installer in installers:
            # The version must be a whole token: DataStratum_0.1.0_x64-setup.exe or
            # DataStratum-0.1.0-1.x86_64.rpm, not 10.1.0 or 0.1.0-rc.1.
            if not re.search(rf"(?<=[_-]){re.escape(version)}(?=_|-[0-9])", installer.name):
                raise AssemblyError(f"{installer.name} does not carry version {version}")
            checksum = folder / (installer.name + ".sha256")
            inventory = folder / (installer.name + ".spdx.json")
            if not checksum.is_file() or not inventory.is_file():
                raise AssemblyError(f"{installer.name} needs both .sha256 and .spdx.json")
            digest = sha256(installer)
            if checksum.read_text(encoding="ascii") != f"{digest}  {installer.name}\n":
                raise AssemblyError(f"{checksum.name} does not match {installer.name}")
            document = json.loads(inventory.read_text(encoding="utf-8"))
            if document.get("spdxVersion") != "SPDX-2.3":
                raise AssemblyError(f"{inventory.name} is not an SPDX 2.3 document")
            for item in (installer, checksum, inventory):
                if item.name in files:
                    raise AssemblyError(f"Two platforms produced {item.name}")
                files[item.name] = (item, digest if item is installer else None)
        allowed = {marker.name} | {n for i in installers for n in (i.name, i.name + ".sha256", i.name + ".spdx.json")}
        extra = sorted(e.name for e in entries if e.name not in allowed)
        if extra:
            raise AssemblyError(f"{folder.name} contains unexpected files: {extra}")

    output.mkdir(parents=True)
    sums = []
    for name, (source, digest) in sorted(files.items()):
        shutil.copyfile(source, output / name)
        if digest:
            sums.append(f"{digest}  {name}\n")
    (output / "SHA256SUMS").write_text("".join(sums), encoding="ascii")
    (output.parent / (output.name + ".signing.json")).write_text(json.dumps(signing, indent=2) + "\n")
    return sums, signing


OPEN = {
    "macos-arm64": {
        "unsigned": "Not signed. macOS reports the app as damaged; do not use this build.",
        "ad-hoc": "Ad-hoc signed, not notarized. Expected, not yet tried with a download: macOS refuses "
        "the first launch; then choose System Settings › Privacy & Security › Open Anyway and confirm.",
        "signed": "Signed with a Developer ID, not notarized. Expected, not yet tried: macOS asks for "
        "confirmation in System Settings › Privacy & Security › Open Anyway.",
        "signed-notarized": "Signed with a Developer ID and notarized by Apple.",
    },
    "windows-x64": {
        "unsigned": "Not signed. Expected, not yet tried with a download: SmartScreen shows \"Windows "
        "protected your PC\"; choose More info › Run anyway.",
        "signed": "Signed with the project's code-signing certificate. SmartScreen may still warn "
        "until the certificate builds reputation.",
    },
    "linux-x64": {
        "unsigned": "Packages are not signed. Check the SHA-256 before installing.",
    },
}
OPEN["macos-x64"] = OPEN["macos-arm64"]


def notes(release, version, commit, repository, run_url, attested, signing):
    info = describe(version)
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise AssemblyError("The commit must be a full 40-character SHA")
    if not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9._-]+", repository):
        raise AssemblyError("The repository must be OWNER/NAME")
    if not re.fullmatch(r"https://github\.com/[A-Za-z0-9-]+/[A-Za-z0-9._-]+/actions/runs/[0-9]+(/attempts/[0-9]+)?", run_url):
        raise AssemblyError("The run URL must point to a GitHub Actions run")
    sums = (release / "SHA256SUMS").read_text(encoding="ascii")
    lines = []
    stage = "technical preview for evaluation. It is not a stable release" if info["prerelease"] else "release"
    lines += [f"DataStratum {version} is a {stage}.", ""]
    lines += [
        "[Illustrated user guide](https://maikelohcfg.github.io/datastratum/) · "
        f"[Guide for this build](https://github.com/{repository}/tree/{commit}/docs/guide)", "",
    ]
    lines += [f"Built from `{commit}` by [this workflow run]({run_url}).", ""]
    lines += ["| Platform | Signing | Opening it the first time |", "| --- | --- | --- |"]
    for platform, label in LABELS.items():
        status = signing[platform]
        advice = OPEN[platform].get(status)
        if advice is None:
            raise AssemblyError(f"No guidance for {platform} with signing status {status}")
        lines.append(f"| {label} | {status} | {advice} |")
    lines.append("")
    if any(status != "signed-notarized" and not (p == "windows-x64" and status == "signed") for p, status in signing.items()):
        lines += [
            "> [!WARNING]",
            "> **Not every installer is signed by a verified publisher.** macOS Gatekeeper and Windows "
            "SmartScreen will warn that the publisher cannot be verified. Install only if you accept that "
            "risk. Before opening a download, compare its SHA-256 with `SHA256SUMS` from this release, and "
            "build from source if you need a verified chain from the code to the binary. "
            f"See [RELEASING.md](https://github.com/{repository}/blob/{commit}/RELEASING.md) and the "
            f"[installation notes](https://github.com/{repository}/blob/{commit}/docs/release-setup.md#what-users-see).",
            "",
        ]
    lines += [
        "On macOS, the bundled `datastratum` command-line client and `datastratum-mcp` companion are inside "
        "`DataStratum.app/Contents/MacOS/` and carry the same signature as the app.",
        "",
        "This build has no automatic updates. Install a newer version over the old one.",
        "",
        "Each installer has a `.sha256` file and an SPDX 2.3 build inventory (`.spdx.json`). Licence texts "
        "for bundled third-party software are installed next to the application (`THIRD-PARTY-RUST.txt`, "
        "`DuckDB-NOTICES.txt`, `third-party-licenses.md`).",
        "",
    ]
    if attested:
        lines += [
            "Every installer has a GitHub build provenance attestation. Verify that a download was built "
            "by this repository's release workflow from `main` with:",
            "",
            "```sh",
            f"gh attestation verify DOWNLOADED-FILE --repo {repository} \\",
            f"  --signer-workflow {repository}/.github/workflows/release.yml --source-ref refs/heads/main",
            "```",
            "",
        ]
    lines += ["```", sums.rstrip("\n"), "```", ""]
    return "\n".join(lines)


def drafts(tag, listing):
    """Return the ids of every draft for TAG in a slurped releases listing."""
    pages = json.loads(listing)
    if not isinstance(pages, list) or not all(isinstance(page, list) for page in pages):
        raise AssemblyError("Unexpected releases listing")
    ids = [r.get("id") for page in pages for r in page
           if isinstance(r, dict) and r.get("draft") is True and r.get("tag_name") == tag]
    # The ids go into an API path, so only plain positive integers pass.
    if not all(type(draft_id) is int and draft_id > 0 for draft_id in ids):
        raise AssemblyError(f"Unexpected draft id in the releases listing: {ids!r}")
    return ids


def uploaded(release, tag, listing):
    """Return the id of the draft for TAG if its assets match RELEASE exactly.

    LISTING is the output of `gh api --paginate --slurp repos/OWNER/NAME/releases`.
    """
    pages = json.loads(listing)
    matching = [r for page in pages for r in page if r.get("draft") is True and r.get("tag_name") == tag]
    if len(matching) != 1:
        raise AssemblyError(f"Expected one draft for {tag}, found {len(matching)}")
    draft = matching[0]
    expected = {p.name: (p.stat().st_size, "sha256:" + sha256(p)) for p in release.iterdir() if p.is_file()}
    # GitHub reports a sha256 digest for each asset; an older API without it
    # leaves the size as the only check.
    found = {a["name"]: (a["size"], a.get("digest")) for a in draft.get("assets", []) if a.get("state") == "uploaded"}
    missing = sorted(set(expected) - set(found))
    extra = sorted(set(found) - set(expected))
    changed = sorted(n for n in set(expected) & set(found)
                     if found[n][0] != expected[n][0] or found[n][1] not in (None, expected[n][1]))
    if missing or extra or changed:
        raise AssemblyError(
            f"Draft {draft['id']} does not match the release files: missing {missing}, extra {extra}, "
            f"size or digest {changed}"
        )
    return draft["id"]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    c = commands.add_parser("collect")
    c.add_argument("--dist", type=Path, required=True)
    c.add_argument("--output", type=Path, required=True)
    c.add_argument("--version", required=True)
    n = commands.add_parser("notes")
    n.add_argument("--release", type=Path, required=True)
    n.add_argument("--version", required=True)
    n.add_argument("--commit", required=True)
    n.add_argument("--repository", required=True)
    n.add_argument("--run-url", required=True)
    n.add_argument("--attested", action="store_true")
    n.add_argument("--output", type=Path, required=True)
    u = commands.add_parser("uploaded", help="check a draft's assets; reads the releases listing on stdin")
    u.add_argument("--release", type=Path, required=True)
    u.add_argument("--tag", required=True)
    d = commands.add_parser("drafts", help="print the ids of the drafts for TAG; reads the releases listing on stdin")
    d.add_argument("--tag", required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == "uploaded":
            print(uploaded(args.release, args.tag, sys.stdin.read()))
        elif args.command == "drafts":
            for draft_id in drafts(args.tag, sys.stdin.read()):
                print(draft_id)
        elif args.command == "collect":
            sums, signing = collect(args.dist, args.output, args.version)
            print("".join(sums), end="")
            print(json.dumps(signing))
        else:
            signing_file = args.release.parent / (args.release.name + ".signing.json")
            signing = json.loads(signing_file.read_text(encoding="utf-8"))
            text = notes(args.release, args.version, args.commit, args.repository, args.run_url,
                         args.attested, signing)
            args.output.write_text(text, encoding="utf-8")
    except (AssemblyError, VersionError, OSError, ValueError, KeyError, TypeError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
