"""Resolve and verify a published, attested DataStratum Windows installer."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

from version import parse, VersionError


def release_version(tag):
    if not tag.startswith("v"):
        raise VersionError("Expected a vMAJOR.MINOR.PATCH release tag")
    major, minor, patch, label, _ = parse(tag[1:])
    if label:
        raise VersionError("Labelled builds cannot be submitted to the Store")
    return f"{major + 1}.{minor}.{patch}.0"


def command(*args):
    return subprocess.check_output(args, encoding="utf-8").strip()


def resolve(tag, event_id="", event_sha=""):
    """Bind mutable release and tag names to a reviewed source revision."""
    store_version = release_version(tag)
    repo = os.environ["GITHUB_REPOSITORY"]
    release = json.loads(command("gh", "api", f"repos/{repo}/releases/tags/{tag}"))
    if release["draft"] is not False or not release["published_at"] or release["tag_name"] != tag:
        raise ValueError("Expected a published release")
    # DataStratum deliberately marks v0.x.y as a GitHub prerelease.
    if release["prerelease"] and not tag.startswith("v0."):
        raise ValueError("Unexpected prerelease outside the 0.x preview series")
    revision = command("git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}")
    release_id = str(release["id"])
    if not re.fullmatch("[0-9]+", release_id) or not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Unexpected release ID or revision")
    if (event_id and release_id != event_id) or (event_sha and revision != event_sha):
        raise ValueError("Release or tag changed since publication")
    subprocess.run(["git", "merge-base", "--is-ancestor", revision, "HEAD"], check=True)
    if json.loads(command("git", "show", f"{revision}:package.json"))["version"] != tag[1:]:
        raise ValueError("Release tag does not match the application version")
    name = f"DataStratum_{tag[1:]}_x64-setup.exe"
    asset, = [a for a in release["assets"] if a["name"] == name and a["state"] == "uploaded"]
    return store_version, revision, name, asset["digest"], release_id


def download(tag, event_id, event_sha):
    store_version, revision, name, digest, release_id = resolve(tag, event_id, event_sha)
    repo = os.environ["GITHUB_REPOSITORY"]
    target = Path("windows") / name
    subprocess.run(["gh", "release", "download", tag, "--repo", repo, "--dir", "windows",
                    "--pattern", name, "--pattern", name + ".sha256"], check=True)
    with target.open("rb") as source:
        actual = hashlib.file_digest(source, "sha256").hexdigest()
    if digest != "sha256:" + actual or Path(str(target) + ".sha256").read_text(
        encoding="ascii"
    ).strip() != f"{actual}  {name}":
        raise ValueError("Published installer digest or checksum mismatch")
    subprocess.run(["gh", "attestation", "verify", str(target), "--repo", repo,
                    "--signer-workflow", repo + "/.github/workflows/release.yml",
                    "--source-ref", "refs/heads/main", "--source-digest", revision], check=True)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"version={tag[1:]}\nstore_version={store_version}\nrevision={revision}", file=output)
        print(f"release_id={release_id}\ninstaller_digest={digest}", file=output)
    print(f"Verified {tag} at {revision}, installer SHA-256 {actual}, MSIX {store_version}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("--release-id", default="")
    parser.add_argument("--revision", default="")
    args = parser.parse_args()
    try:
        download(args.tag, args.release_id, args.revision)
    except (OSError, ValueError, VersionError, KeyError, subprocess.CalledProcessError) as error:
        sys.exit(f"Cannot package release: {error}")
