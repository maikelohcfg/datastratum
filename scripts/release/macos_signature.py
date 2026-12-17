"""Check the code signature of the DataStratum app inside a disk image or app bundle.

On Apple silicon a downloaded app must carry a valid signature for its whole
bundle, or macOS reports it as damaged. Rust's linker signs each executable
ad hoc, but that does not seal the bundle. The release workflow therefore
signs the bundle ad hoc when no Developer ID certificate is configured, and
this script confirms the result:

    python3 scripts/release/macos_signature.py DataStratum_0.1.0_aarch64.dmg \
        --expect ad-hoc --platform macos-arm64 --record macos-arm64.signing.json

It verifies the bundle (`codesign --verify --deep --strict`) and every Mach-O
file in Contents/MacOS and Contents/Frameworks, and classifies the app as
`ad-hoc`, `signed` (Developer ID) or `signed-notarized` (stapled ticket and
accepted by Gatekeeper). Anything else fails.
"""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

MACH_O = {
    bytes.fromhex(m)
    for m in ("feedfacf", "cffaedfe", "feedface", "cefaedfe", "cafebabe", "bebafeca")
}
EXECUTABLES = ("datastratum-desktop", "datastratum", "datastratum-mcp")


class SignatureError(Exception):
    pass


def details(path):
    result = subprocess.run(["codesign", "-dv", "--verbose=2", str(path)], capture_output=True, text=True)
    fields = {}
    authorities = []
    for line in result.stderr.splitlines():
        key, _, value = line.partition("=")
        if key == "Authority":
            authorities.append(value)
        elif key in {"Signature", "TeamIdentifier", "Sealed Resources version", "CodeDirectory v"}:
            fields[key] = value
        elif line.startswith("CodeDirectory"):
            fields["flags"] = line
    return result.returncode, fields, authorities


def kind(path):
    code, fields, authorities = details(path)
    if code != 0:
        return "unsigned"
    if fields.get("Signature") == "adhoc":
        return "ad-hoc"
    if authorities and authorities[0].startswith("Developer ID Application:"):
        return "developer-id"
    return "other"


def verify(path, deep=False):
    argv = ["codesign", "--verify", "--strict", *(["--deep"] if deep else []), str(path)]
    result = subprocess.run(argv, capture_output=True, text=True)
    return result.returncode == 0, result.stderr.strip()


def mach_o_files(folder):
    if not folder.is_dir():
        return []
    found = []
    for path in sorted(folder.rglob("*")):
        if path.is_file() and not path.is_symlink():
            with path.open("rb") as source:
                if source.read(4) in MACH_O:
                    found.append(path)
    return found


def check_app(app):
    contents = app / "Contents"
    for name in EXECUTABLES:
        if not (contents / "MacOS" / name).is_file():
            raise SignatureError(f"{app.name} has no Contents/MacOS/{name}")
    ok, message = verify(app, deep=True)
    if not ok:
        raise SignatureError(f"The bundle signature of {app.name} is not valid: {message}")
    _, fields, _ = details(app)
    if "Sealed Resources version" not in fields:
        raise SignatureError(f"{app.name} has no sealed resources; the bundle itself is not signed")
    files = {}
    for path in mach_o_files(contents / "MacOS") + mach_o_files(contents / "Frameworks"):
        ok, message = verify(path)
        if not ok:
            raise SignatureError(f"{path.relative_to(app)} has no valid signature: {message}")
        files[str(path.relative_to(app))] = kind(path)
    bundle = kind(app)
    for name in EXECUTABLES:
        own = files[f"Contents/MacOS/{name}"]
        if own != bundle:
            raise SignatureError(f"Contents/MacOS/{name} is {own} but the bundle is {bundle}")
    if bundle == "ad-hoc":
        status = "ad-hoc"
    elif bundle == "developer-id":
        stapled = subprocess.run(["xcrun", "stapler", "validate", str(app)], capture_output=True).returncode == 0
        assessed = subprocess.run(
            ["spctl", "--assess", "--type", "execute", str(app)], capture_output=True
        ).returncode == 0
        status = "signed-notarized" if stapled and assessed else "signed"
    else:
        raise SignatureError(f"{app.name} carries an unexpected signature ({bundle})")
    return status, files


def check(path):
    if path.suffix == ".app":
        return check_app(path)
    with tempfile.TemporaryDirectory() as mount:
        subprocess.run(
            ["hdiutil", "attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", mount, str(path)],
            check=True,
            capture_output=True,
        )
        try:
            apps = sorted(Path(mount).glob("*.app"))
            if len(apps) != 1:
                raise SignatureError(f"{path.name} must contain exactly one app, found {len(apps)}")
            return check_app(apps[0])
        finally:
            subprocess.run(["hdiutil", "detach", mount, "-force"], check=False, capture_output=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("package", type=Path, help="a .dmg or .app")
    parser.add_argument("--expect", choices=["ad-hoc", "signed", "signed-notarized"])
    parser.add_argument("--platform", help="platform name written into the record")
    parser.add_argument("--record", type=Path, help="write the signing record here")
    args = parser.parse_args(argv)
    try:
        status, files = check(args.package)
        if args.expect and status != args.expect:
            raise SignatureError(f"Expected {args.expect}, found {status}")
    except (SignatureError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    record = {"platform": args.platform, "status": status, "files": files}
    if args.record:
        args.record.write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record))
    return 0


if __name__ == "__main__":
    sys.exit(main())
