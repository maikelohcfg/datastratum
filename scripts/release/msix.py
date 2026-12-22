"""Package an installed DataStratum for Windows as an MSIX for Microsoft Store submission.

UNTESTED: no MSIX produced by this script has been installed, certified or
submitted. See docs/release-setup.md before relying on it.

Tauri builds only NSIS and MSI installers. The Store accepts an unsigned MSIX
and signs it itself, so this script repackages the files the NSIS installer
put on disk (desktop application, `datastratum` CLI, `datastratum-mcp`
companion, DuckDB runtime and licence files) without rebuilding them:

    python scripts/release/msix.py store-version 1.1.0.0
    python scripts/release/msix.py pack --installed C:\\...\\datastratum-nsis --assets ICONS \\
        --version 0.1.0 --store-version 1.1.0.0 --identity-name NAME \\
        --publisher "CN=..." --publisher-display-name "NAME" --output DataStratum.msix
    python scripts/release/msix.py manifest ... --output AppxManifest.xml   # no makeappx needed
    python scripts/release/msix.py validate AppxManifest.xml --schemas DIR  # needs xmlschema

Decisions encoded in the manifest:

- Full trust. The desktop is a Win32 application, so every entry point is
  `Windows.FullTrustApplication` and the package declares the restricted
  `runFullTrust` capability, which the Store reviews at submission.
- Execution aliases. The CLI and the companion are separate `Application`
  entries without a Start menu tile (`AppListEntry="none"`), each with a
  `datastratum.exe` / `datastratum-mcp.exe` alias in
  %LOCALAPPDATA%\\Microsoft\\WindowsApps, which is on PATH.
- File-system write virtualization is disabled by default. The desktop and
  the CLI share %LOCALAPPDATA%\\org.datastratum.desktop. A packaged app would
  otherwise write new files there into a private per-package copy that other
  processes cannot see and that Windows deletes on uninstall. Disabling it
  needs the restricted `unvirtualizedResources` capability (Windows 10 1903
  or later), which the Store also reviews. `--virtualization default` keeps
  the Windows behaviour instead.
- WebView2 is not declared. Windows 11 includes the Evergreen runtime and
  most Windows 10 devices have it; the Store listing must say it is needed.
"""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from xml.sax.saxutils import escape, quoteattr

sys.path.insert(0, str(Path(__file__).resolve().parent))
from version import VersionError, parse as parse_version  # noqa: E402

PART = r"(?:0|[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])"
NONZERO = r"(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])"
# Store rule: four parts of 0-65535, the first not 0, the fourth reserved for the Store and left at 0.
STORE_VERSION = re.compile(rf"{NONZERO}\.{PART}\.{PART}\.0", re.ASCII)
IDENTITY_NAME = re.compile(r"[-.A-Za-z0-9]{3,50}", re.ASCII)
# Partner Center shows the publisher as CN=<GUID> under Product identity.
PUBLISHER = re.compile(r"CN=[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}", re.ASCII)
DISPLAY_NAME = re.compile(r"[^\x00-\x1f\x7f]{1,256}")

EXECUTABLES = {
    "datastratum-desktop.exe": None,  # the main application, shown in Start
    "datastratum.exe": "Cli",
    "datastratum-mcp.exe": "Mcp",
}
REQUIRED = [
    *EXECUTABLES,
    "duckdb.dll",
    "LICENSE",
    "NOTICE",
    "DuckDB-NOTICES.txt",
    "THIRD-PARTY-RUST.txt",
    "third-party-licenses.md",
    "monaco-third-party-notices.txt",
    "sql-format-worker-licenses.txt",
]
# Files the NSIS installer adds that do not belong in a Store package.
NSIS_ONLY = {"uninstall.exe"}
ASSETS = ["StoreLogo.png", "Square44x44Logo.png", "Square150x150Logo.png"]
MIN_VERSION = "10.0.19041.0"  # Windows 10 2004
MAX_VERSION_TESTED = "10.0.26100.0"  # Windows 11 24H2, the SDK on the windows-2025 runner
DESCRIPTION = "Local-first database workbench"


class PackageError(Exception):
    pass


def store_version(value):
    if not isinstance(value, str) or STORE_VERSION.fullmatch(value) is None:
        raise PackageError(
            "The Store version must have four parts of 0 to 65535, a first part of at least 1 "
            "and a last part of 0 (for example 1.1.0.0)."
        )
    return value


def identity(name, publisher, display):
    if not isinstance(name, str) or IDENTITY_NAME.fullmatch(name) is None:
        raise PackageError("The package identity name must be 3 to 50 letters, digits, dots or hyphens.")
    if not isinstance(publisher, str) or PUBLISHER.fullmatch(publisher) is None:
        raise PackageError("The publisher must be CN=<GUID> exactly as Partner Center shows it.")
    if not isinstance(display, str) or DISPLAY_NAME.fullmatch(display) is None or display != display.strip():
        raise PackageError("The publisher display name must be 1 to 256 characters without control characters.")


def manifest(version, name, publisher, display, virtualization="disabled"):
    store_version(version)
    identity(name, publisher, display)
    if virtualization not in {"disabled", "default"}:
        raise PackageError("Virtualization must be disabled or default")
    unvirtualized = virtualization == "disabled"
    applications = []
    for executable, app_id in EXECUTABLES.items():
        visual = (
            f'      <uap:VisualElements DisplayName="DataStratum" Description="{DESCRIPTION}" '
            'BackgroundColor="transparent" Square150x150Logo="Assets\\Square150x150Logo.png" '
            'Square44x44Logo="Assets\\Square44x44Logo.png"'
        )
        if app_id is None:
            applications.append(
                f'    <Application Id="DataStratum" Executable="{executable}" '
                'EntryPoint="Windows.FullTrustApplication">\n'
                f"{visual} />\n"
                "    </Application>"
            )
        else:
            applications.append(
                f'    <Application Id="{app_id}" Executable="{executable}" '
                'EntryPoint="Windows.FullTrustApplication">\n'
                f'{visual} AppListEntry="none" />\n'
                "      <Extensions>\n"
                f'        <uap3:Extension Category="windows.appExecutionAlias" Executable="{executable}" '
                'EntryPoint="Windows.FullTrustApplication">\n'
                "          <uap3:AppExecutionAlias>\n"
                f'            <desktop:ExecutionAlias Alias="{executable}" />\n'
                "          </uap3:AppExecutionAlias>\n"
                "        </uap3:Extension>\n"
                "      </Extensions>\n"
                "    </Application>"
            )
    namespaces = ["uap", "uap3", "desktop", "rescap"] + (["desktop6"] if unvirtualized else [])
    return "\n".join(
        [
            '<?xml version="1.0" encoding="utf-8"?>',
            "<!-- Generated by scripts/release/msix.py. Untested: see docs/release-setup.md. -->",
            "<Package",
            '  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"',
            '  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"',
            '  xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3"',
            '  xmlns:desktop="http://schemas.microsoft.com/appx/manifest/desktop/windows10"',
            *(['  xmlns:desktop6="http://schemas.microsoft.com/appx/manifest/desktop/windows10/6"'] if unvirtualized else []),
            '  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"',
            f'  IgnorableNamespaces="{" ".join(namespaces)}">',
            f"  <Identity Name={quoteattr(name)} Publisher={quoteattr(publisher)} Version={quoteattr(version)} "
            'ProcessorArchitecture="x64" />',
            "  <Properties>",
            "    <DisplayName>DataStratum</DisplayName>",
            f"    <PublisherDisplayName>{escape(display)}</PublisherDisplayName>",
            "    <Logo>Assets\\StoreLogo.png</Logo>",
            f"    <Description>{DESCRIPTION}</Description>",
            *(["    <desktop6:FileSystemWriteVirtualization>disabled</desktop6:FileSystemWriteVirtualization>"]
              if unvirtualized else []),
            "  </Properties>",
            "  <Dependencies>",
            f'    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="{MIN_VERSION}" '
            f'MaxVersionTested="{MAX_VERSION_TESTED}" />',
            "  </Dependencies>",
            "  <Resources>",
            '    <Resource Language="en-us" />',
            "  </Resources>",
            "  <Applications>",
            *applications,
            "  </Applications>",
            "  <Capabilities>",
            '    <rescap:Capability Name="runFullTrust" />',
            *(['    <rescap:Capability Name="unvirtualizedResources" />'] if unvirtualized else []),
            "  </Capabilities>",
            "</Package>",
            "",
        ]
    )


def stage(installed, assets, destination):
    installed = installed.resolve(strict=True)
    entries = {p.name: p for p in installed.iterdir()}
    missing = [name for name in REQUIRED if not entries.get(name, Path()).is_file()]
    if missing:
        raise PackageError(f"{installed} is missing {', '.join(missing)}")
    unexpected = sorted(
        name for name, path in entries.items()
        if path.suffix.lower() in {".exe", ".dll"} and name not in REQUIRED and name not in NSIS_ONLY
    )
    if unexpected:
        raise PackageError(f"{installed} contains unexpected executables: {', '.join(unexpected)}")
    for name, path in sorted(entries.items()):
        if name in NSIS_ONLY:
            continue
        if path.is_symlink():
            raise PackageError(f"{path} is a link")
        if path.is_dir():
            shutil.copytree(path, destination / name, symlinks=False)
        else:
            shutil.copy2(path, destination / name)
    (destination / "Assets").mkdir(exist_ok=True)
    for name in ASSETS:
        source = assets / name
        if not source.is_file():
            raise PackageError(f"{assets} has no {name}; generate it with `pnpm tauri icon`")
        shutil.copyfile(source, destination / "Assets" / name)
    if (destination / "AppxManifest.xml").exists():
        raise PackageError("The installed folder already contains an AppxManifest.xml")


def find_makeappx():
    found = shutil.which("makeappx")
    if found:
        return Path(found)
    kits = Path(r"C:\Program Files (x86)\Windows Kits\10\bin")
    candidates = sorted(kits.glob("10.*/x64/makeappx.exe"), key=lambda p: [int(x) for x in p.parent.parent.name.split(".")])
    if not candidates:
        raise PackageError("makeappx.exe was not found; install the Windows SDK")
    return candidates[-1]


def pack(args):
    parse_version(args.version)
    text = manifest(args.store_version, args.identity_name, args.publisher, args.publisher_display_name,
                    args.virtualization)
    if args.output.exists():
        raise PackageError(f"{args.output} already exists")
    makeappx = Path(args.makeappx) if args.makeappx else find_makeappx()
    with tempfile.TemporaryDirectory() as temporary:
        layout = Path(temporary) / "layout"
        layout.mkdir()
        stage(args.installed, args.assets, layout)
        (layout / "AppxManifest.xml").write_text(text, encoding="utf-8", newline="\n")
        # makeappx validates the manifest against its schemas and checks the
        # files it references.
        subprocess.run([str(makeappx), "pack", "/d", str(layout), "/p", str(args.output), "/o"], check=True)
    with args.output.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    # Published next to the package: LF on every platform, like the other .sha256 files.
    args.output.with_name(args.output.name + ".sha256").write_text(f"{digest}  {args.output.name}\n",
                                                                   encoding="ascii", newline="\n")
    (args.output.with_name(args.output.name + ".AppxManifest.xml")).write_text(text, encoding="utf-8", newline="\n")
    print(f"{digest}  {args.output.name}")


def validate(path, schemas):
    """Validate against Microsoft's published manifest schemas.

    The schemas are in the microsoft/msix-packaging repository under
    resources/AppxPackaging/Manifest/Schema. They are written for Microsoft's
    own validator: some pattern facets use lookaheads that standard XSD does
    not allow, and one type reference has a stray space. This check relaxes
    exactly those facets (it reports how many) and validates everything else,
    which covers element structure, enumerations, required attributes and the
    version pattern. makeappx remains the authoritative check.
    """
    import xmlschema  # developer-only dependency
    from elementpath.regex import translate_pattern

    relaxed = []

    def relax(data):
        def facet(match):
            value = match.group(1).decode().replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
            try:
                translate_pattern(value, xsd_version="1.0")
                return match.group(0)
            except Exception:
                relaxed.append(value)
                return b'<xs:pattern value=".*"'

        data = re.sub(rb'type="\s+', b'type="', data)
        return re.sub(rb'<xs:pattern value="([^"]*)"', facet, data)

    namespaces = {}
    for file in sorted(schemas.rglob("*.xsd")):
        match = re.search(rb'targetNamespace="([^"]+)"', file.read_bytes())
        if match and "Bundle" not in file.name:
            namespaces.setdefault(match.group(1).decode(), []).append(file)
    if not namespaces:
        raise PackageError(f"No manifest schemas found in {schemas}")
    with tempfile.TemporaryDirectory() as temporary:
        folder = Path(temporary)
        imports = []
        for index, (namespace, files) in enumerate(sorted(namespaces.items())):
            includes = []
            for number, file in enumerate(files):
                copy = folder / f"source-{index}-{number}.xsd"
                copy.write_bytes(relax(file.read_bytes()))
                includes.append(f'<xs:include schemaLocation="{copy.name}"/>')
            part = folder / f"namespace-{index}.xsd"
            part.write_text(
                f'<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{namespace}" '
                f'elementFormDefault="qualified">{"".join(includes)}</xs:schema>', encoding="utf-8"
            )
            imports.append(f'<xs:import namespace="{namespace}" schemaLocation="{part.name}"/>')
        wrapper = folder / "manifest.xsd"
        wrapper.write_text('<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">' + "".join(imports) + "</xs:schema>",
                           encoding="utf-8")
        schema = xmlschema.XMLSchema10(str(wrapper))
        errors = [f"{error.reason} at {error.path}" for error in schema.iter_errors(str(path))]
    if errors:
        raise PackageError("\n".join(errors))
    print(f"{path} is valid against {len(namespaces)} manifest namespaces "
          f"({len(relaxed)} non-standard pattern facets not checked)")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("store-version", help="validate a Store package version").add_argument("value")

    def identity_options(command):
        command.add_argument("--store-version", required=True)
        command.add_argument("--identity-name", required=True)
        command.add_argument("--publisher", required=True)
        command.add_argument("--publisher-display-name", required=True)
        command.add_argument("--virtualization", choices=["disabled", "default"], default="disabled")
        command.add_argument("--output", type=Path, required=True)

    identity_options(commands.add_parser("manifest", help="write AppxManifest.xml only"))
    packing = commands.add_parser("pack", help="stage the installed files and run makeappx")
    identity_options(packing)
    packing.add_argument("--installed", type=Path, required=True, help="folder the NSIS installer wrote")
    packing.add_argument("--assets", type=Path, required=True, help="folder with the Store logos")
    packing.add_argument("--version", required=True, help="application version, for the record")
    packing.add_argument("--makeappx", help="path to makeappx.exe")
    validating = commands.add_parser("validate", help="validate a manifest against XSD files")
    validating.add_argument("manifest", type=Path)
    validating.add_argument("--schemas", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == "store-version":
            print(store_version(args.value))
        elif args.command == "manifest":
            args.output.write_text(
                manifest(args.store_version, args.identity_name, args.publisher, args.publisher_display_name,
                         args.virtualization),
                encoding="utf-8", newline="\n",
            )
        elif args.command == "pack":
            pack(args)
        else:
            validate(args.manifest, args.schemas)
    except (PackageError, VersionError, OSError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
