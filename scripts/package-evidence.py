"""Write SHA-256 and an SPDX build inventory for one locally built DataStratum installer."""

import argparse
from collections import deque
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tomllib
import urllib.parse
from prepare_duckdb import CHECKSUMS, RELEASE, VERSION, release_files

ROOT = Path(__file__).resolve().parents[1]
ROOT_CRATES = {"datastratum-desktop", "datastratum-cli", "datastratum-mcp-bridge"}


def command(*args):
    # Cargo and git write UTF-8. Without an encoding, Python decodes with the
    # locale's code page, which is cp1252 on Windows runners.
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8")


def read(path):
    return path.read_text(encoding="utf-8")


def write(path, text):
    # The evidence is hashed, compared and published: keep LF on every platform.
    path.write_text(text, encoding="utf-8", newline="\n")


def sha(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def identifier(namespace, value):
    return f"SPDXRef-{namespace}-{hashlib.sha256(value.encode()).hexdigest()[:24]}"


def package(identity, name, version, license_name, location, purl=None):
    # The historical Cargo manifest separator "/" means a choice of licenses.
    if license_name:
        license_name = re.sub(r"\s*/\s*", " OR ", license_name)
    item = dict(
        SPDXID=identity,
        name=name,
        versionInfo=version,
        downloadLocation=location,
        filesAnalyzed=False,
        licenseConcluded="NOASSERTION",
        licenseDeclared=license_name or "NOASSERTION",
        copyrightText="NOASSERTION",
    )
    if purl:
        item["externalRefs"] = [
            dict(
                referenceCategory="PACKAGE-MANAGER",
                referenceType="purl",
                referenceLocator=purl,
            )
        ]
    return item


def native(triple):
    meta = json.loads(
        command(
            "cargo",
            "metadata",
            "--offline",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            triple,
        )
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {p["id"]: p for p in meta["resolve"]["nodes"]}
    roots = [key for key, p in packages.items() if p["name"] in ROOT_CRATES]
    checks = {
        (p["name"], p["version"]): p["checksum"]
        for p in tomllib.loads(read(ROOT / "Cargo.lock"))["package"]
        if "checksum" in p
    }
    todo, known, records, edges = deque(roots), set(), [], set()

    def key(idx):
        p = packages[idx]
        return identifier(
            "Cargo", f"{p['name']}@{p['version']}:{p['source'] or 'DataStratum'}"
        )

    while todo:
        idx = todo.popleft()
        if idx in known:
            continue
        known.add(idx)
        p = packages[idx]
        loc = (
            f"https://crates.io/api/v1/crates/{p['name']}/{p['version']}/download"
            if p["source"] and p["source"].startswith("registry+")
            else "NOASSERTION"
        )
        purl = f"pkg:cargo/{p['name']}@{p['version']}" if loc != "NOASSERTION" else None
        item = package(key(idx), p["name"], p["version"], p.get("license"), loc, purl)
        if loc != "NOASSERTION" and (digest := checks.get((p["name"], p["version"]))):
            item["checksums"] = [dict(algorithm="SHA256", checksumValue=digest)]
        records.append(item)
        for dep in nodes[idx]["deps"]:
            kinds = {d["kind"] for d in dep["dep_kinds"]}
            if None in kinds or "build" in kinds:
                edges.add(
                    (
                        key(idx),
                        "DEPENDS_ON" if None in kinds else "BUILD_DEPENDENCY_OF",
                        key(dep["pkg"]),
                    )
                )
                todo.append(dep["pkg"])
    edges = {
        (b, rel, a) if rel == "BUILD_DEPENDENCY_OF" else (a, rel, b)
        for a, rel, b in edges
    }
    return records, edges, {key(r) for r in roots}


def renderer():
    starting = ROOT / "apps/desktop"
    todo, known, records, edges, direct = (
        deque([(None, starting)]),
        set(),
        [],
        set(),
        set(),
    )
    while todo:
        parent, folder = todo.popleft()
        manifest = json.loads(read(folder / "package.json"))
        # Standard Node resolution walks the caller's module directory and its ancestors.
        for name in set(manifest.get("dependencies", {})) | set(
            manifest.get("peerDependencies", {})
        ):
            candidate = next(
                (
                    a / "node_modules" / name
                    for a in [folder, *folder.parents]
                    if (a / "node_modules" / name / "package.json").is_file()
                ),
                None,
            )
            if candidate is None:
                if (
                    manifest.get("peerDependenciesMeta", {})
                    .get(name, {})
                    .get("optional")
                ):
                    continue
                raise RuntimeError(
                    f"Install locked renderer dependencies before inventory: {name}"
                )
            candidate = candidate.resolve()
            dep = json.loads(read(candidate / "package.json"))
            idx = identifier("npm", f"{name}@{dep['version']}")
            if parent:
                edges.add((parent, "DEPENDS_ON", idx))
            else:
                direct.add(idx)
            if idx in known:
                continue
            known.add(idx)
            encoded = urllib.parse.quote(name, safe="/")
            records.append(
                package(
                    idx,
                    name,
                    dep["version"],
                    dep.get("license"),
                    "NOASSERTION",
                    f"pkg:npm/{encoded}@{dep['version']}",
                )
            )
            todo.append((idx, candidate))
    return records, edges, direct


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", type=Path)
    parser.add_argument(
        "--target", required=True, help="Rust target triple of the artifact"
    )
    parser.add_argument("--output-dir", required=True, type=Path)
    parser.add_argument(
        "--source-revision",
        required=True,
        help="Git commit recorded by the builder before bundling",
    )
    args = parser.parse_args()
    path = args.installer.resolve(strict=True)
    digest = sha(path)
    source = command(
        "git", "rev-parse", "--verify", args.source_revision + "^{commit}"
    ).strip()
    crates, relations, crate_roots = native(args.target)
    modules, links, ui_roots = renderer()
    artifact = package(
        "SPDXRef-Installer",
        path.name,
        json.loads(read(ROOT / "package.json"))["version"],
        "Apache-2.0",
        "NOASSERTION",
    )
    artifact["checksums"] = [dict(algorithm="SHA256", checksumValue=digest)]
    asset, _, _ = release_files(args.target)
    archive = "libduckdb-" + asset + ".zip"
    duckdb = package(
        "SPDXRef-DuckDB",
        "DuckDB native runtime",
        VERSION,
        "MIT",
        f"{RELEASE}/{archive}",
    )
    duckdb["sourceInfo"] = (
        "C library from the digest-pinned upstream archive. Single-architecture macOS installers contain the corresponding Mach-O slice."
    )
    upstream = package(
        "SPDXRef-DuckDB-Archive", archive, VERSION, "MIT", f"{RELEASE}/{archive}"
    )
    upstream["checksums"] = [dict(algorithm="SHA256", checksumValue=CHECKSUMS[asset])]
    relations.add(("SPDXRef-Installer", "CONTAINS", "SPDXRef-DuckDB"))
    relations.add(("SPDXRef-DuckDB", "GENERATED_FROM", "SPDXRef-DuckDB-Archive"))
    relations |= (
        links
        | {("SPDXRef-Installer", "CONTAINS", x) for x in crate_roots}
        | {("SPDXRef-Installer", "DEPENDS_ON", x) for x in ui_roots}
    )
    document = dict(
        spdxVersion="SPDX-2.3",
        dataLicense="CC0-1.0",
        SPDXID="SPDXRef-DOCUMENT",
        name=path.name,
        documentNamespace=f"https://datastratum.org/spdx/{digest}",
        creationInfo=dict(
            creators=["Tool: DataStratum-package-evidence"],
            created=datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        ),
        documentDescribes=["SPDXRef-Installer"],
        packages=[
            artifact,
            duckdb,
            upstream,
            *sorted(crates + modules, key=lambda p: p["SPDXID"]),
        ],
        relationships=[
            dict(spdxElementId=a, relationshipType=r, relatedSpdxElement=b)
            for a, r, b in sorted(relations)
        ],
        comment=f"Build dependency inventory for {args.target}, source revision {source}. Cargo includes reachable native build dependencies. npm records installed production dependency manifests. OS libraries and system WebViews are provided by the platform.",
    )
    args.output_dir.mkdir(parents=True, exist_ok=True)
    out = args.output_dir
    write(out / (path.name + ".spdx.json"), json.dumps(document, indent=2) + "\n")
    write(out / (path.name + ".sha256"), f"{digest}  {path.name}\n")
    print(
        f"{path.name}  {digest}  {len(crates)} native packages  {len(modules)} npm packages"
    )


if __name__ == "__main__":
    main()
