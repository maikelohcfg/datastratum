#!/usr/bin/env python3
"""Run a named DataStratum release fixture and record exactly what was exercised."""

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[2]
DEB = "{deb}"
DMG = "{dmg}"


@dataclass(frozen=True)
class Check:
    scenario: str
    name: str
    scope: str
    command: tuple[str, ...]


def script(scenario, name, scope, path, *args):
    return Check(scenario, name, scope, ("python3", path, *args))


CHECKS = (
    script(
        "01",
        "postgres-sql",
        "desktop launched from extracted Debian package",
        "scripts/check-postgres-tls.py",
        "--linux-deb",
        DEB,
    ),
    script(
        "01",
        "mysql-catalog",
        "desktop launched from extracted Debian package",
        "scripts/mysql_catalog_acceptance.py",
        DEB,
        "--engine",
        "mysql",
    ),
    script(
        "01",
        "mariadb-catalog",
        "desktop launched from extracted Debian package",
        "scripts/mysql_catalog_acceptance.py",
        DEB,
        "--engine",
        "mariadb",
    ),
    script(
        "01",
        "mongodb-catalog",
        "desktop launched from extracted Debian package",
        "scripts/linux_mongo_acceptance.py",
        DEB,
    ),
    script(
        "01",
        "redis-valkey",
        "live native driver fixtures",
        "scripts/check-key-hash-native.py",
    ),
    script(
        "01",
        "sqlite-catalog",
        "installed Debian workbench",
        "scripts/sqlite_catalog_acceptance.py",
        DEB,
    ),
    script(
        "01",
        "duckdb-sources",
        "installed Debian workbench",
        "scripts/duckdb_source_acceptance.py",
        DEB,
    ),
    Check(
        "01",
        "sqlserver-tls",
        "native driver on separately provisioned x64 fixture",
        (
            "cargo",
            "test",
            "--locked",
            "-p",
            "datastratum-sqlserver",
            "--test",
            "conformance",
            "--",
            "--ignored",
        ),
    ),
    script(
        "02",
        "million-orders",
        "desktop launched from extracted Debian package",
        "scripts/check-postgres-tls.py",
        "--linux-scale-deb",
        DEB,
        "--scale-evidence",
        "{run}/scale",
    ),
    script(
        "03",
        "migration-stale",
        "installed Debian workbench",
        "scripts/postgres_migration_apply_acceptance.py",
        DEB,
    ),
    script(
        "03",
        "migration-uncertain",
        "installed Debian workbench",
        "scripts/postgres_migration_commit_recovery.py",
        DEB,
    ),
    script(
        "04",
        "transfer-100k",
        "installed Debian workbench",
        "scripts/customer_transfer_acceptance.py",
        DEB,
    ),
    script(
        "04",
        "transfer-recovery",
        "native TLS driver fixtures",
        "crates/mysql/tests/customer_transfer_fixture.py",
    ),
    script(
        "05",
        "local-model-index",
        "Ollama and live native desktop commands",
        "scripts/ai_index_acceptance.py",
        "--ollama",
        "http://127.0.0.1:11434",
        "--model",
        "qwen2.5:7b",
    ),
    script(
        "05",
        "installed-index",
        "installed Debian workbench with scripted model",
        "scripts/ai_context_desktop.py",
        DEB,
        "--index",
    ),
    script(
        "05",
        "installed-model-index",
        "installed Debian workbench with local Ollama and live PostgreSQL",
        "scripts/ai_context_desktop.py",
        DEB,
        "--index",
        "--ollama",
        "http://127.0.0.1:11434",
        "--model",
        "qwen2.5:7b",
    ),
    script(
        "06",
        "codex-comparison",
        "stock Codex and live native desktop commands",
        "scripts/mcp_comparison_codex.py",
    ),
    script(
        "06",
        "codex-catalog",
        "stock Codex and live PostgreSQL catalog and foreign-key disclosure",
        "scripts/mcp_catalog_codex.py",
    ),
    script(
        "06",
        "codex-proposal",
        "stock Codex and live native desktop commands",
        "scripts/mcp_change_codex.py",
    ),
    script(
        "06",
        "installed-comparison",
        "installed Debian workbench and companion",
        "scripts/mcp_desktop_acceptance.py",
        DEB,
        "--comparison",
    ),
    script(
        "07",
        "staging-guards",
        "live native PostgreSQL fixture",
        "crates/postgres/tests/row_proposal_fixture.py",
    ),
    Check(
        "07",
        "stdio-revocation",
        "source-built companion process and local test host",
        (
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-mcp-bridge",
            "--test",
            "stdio",
        ),
    ),
    script(
        "07",
        "installed-approval",
        "installed Debian workbench and companion",
        "scripts/mcp_desktop_acceptance.py",
        DEB,
        "--change",
    ),
    script(
        "08",
        "debian-chart",
        "installed Debian workbench",
        "scripts/duckdb_analytics_acceptance.py",
        DEB,
    ),
    script(
        "08",
        "macos-chart",
        "mounted Apple Silicon DMG",
        "scripts/duckdb_analytics_acceptance.py",
        DMG,
    ),
    Check(
        "08",
        "duckdb-native",
        "native DuckDB adapter and fixture cases",
        (
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-duckdb",
            "--",
            "--include-ignored",
        ),
    ),
    script(
        "09",
        "go-formatter",
        "independently built Go package and live desktop commands",
        "examples/markdown-export/verify.py",
    ),
    script(
        "09",
        "installed-plugin",
        "installed Debian workbench, independent Go formatter and real PostgreSQL result page",
        "scripts/release/debian_plugin.py",
        DEB,
        "--output",
        "{run}/plugin",
    ),
    Check(
        "09",
        "plugin-boundaries",
        "source-built host and fixture workers",
        ("cargo", "test", "--locked", "--offline", "-p", "datastratum-plugin-host"),
    ),
    script(
        "10",
        "debian-workspace",
        "installed Debian workbench",
        "scripts/portable_workspace_desktop.py",
        DEB,
    ),
    script(
        "10",
        "macos-workspace",
        "mounted Apple Silicon DMG",
        "scripts/macos_portable_workspace.py",
        DMG,
    ),
    script(
        "10",
        "scheduled-backup",
        "native Tauri handler, live PostgreSQL and utility processes",
        "apps/desktop/src-tauri/src/schedules/acceptance.py",
    ),
    script(
        "10",
        "installed-schedule",
        "installed Debian workbench, wall-clock triggers, offline restart and independent restore",
        "scripts/release/debian_schedule.py",
        DEB,
        "--output",
        "{run}/schedules",
    ),
    Check(
        "10",
        "schedule-restart",
        "private SQLite recovery and due-clock state machine",
        (
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-desktop",
            "--features",
            "fixtures",
            "schedules::tests::ledger_claims_once_logs_sleep_and_recovers_unknown_without_replay",
            "--",
            "--exact",
        ),
    ),
)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def file_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def source():
    """Bind receipts to the commit and to any unstaged, staged or untracked inputs."""
    head = git("rev-parse", "HEAD").decode().strip()
    status = git("status", "--porcelain", "-z", "--untracked-files=all")
    if not status:
        return {"revision": head, "clean": True}
    digest = hashlib.sha256(git("diff", "--binary", "--no-ext-diff", "HEAD"))
    for relative in sorted(
        git("ls-files", "-z", "--others", "--exclude-standard").split(b"\x00")
    ):
        if relative:
            path = ROOT / os.fsdecode(relative)
            value = (
                os.fsencode(os.readlink(path))
                if path.is_symlink()
                else file_digest(path).encode()
            )
            digest.update(relative + b"\x00" + value + b"\x00")
    return {"revision": head, "clean": False, "changesSha256": digest.hexdigest()}


def utc():
    return datetime.now(timezone.utc).isoformat()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "check", nargs="?", choices=[c.name for c in CHECKS], help="Run this check"
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="Print the command and execution scope for each check",
    )
    parser.add_argument("--deb", type=Path, help="Exact candidate DEB")
    parser.add_argument("--dmg", type=Path, help="Exact candidate DMG")
    parser.add_argument(
        "--sha256",
        help="Expected SHA-256 from the release manifest for the selected package",
    )
    args = parser.parse_args()
    if len(set(c.name for c in CHECKS)) != len(CHECKS) or set(
        c.scenario for c in CHECKS
    ) != {f"{n:02}" for n in range(1, 11)}:
        raise SystemExit("The scenario inventory is incomplete.")
    for item in CHECKS:
        if item.command[0] == "python3" and not (ROOT / item.command[1]).is_file():
            raise SystemExit(f"Missing fixture script for {item.name}")
    if args.list or not args.check:
        for item in CHECKS:
            print(
                f"POC-{item.scenario}  {item.name:21s}  {item.scope}\n        {shlex.join(item.command)}"
            )
        return
    check = next(item for item in CHECKS if item.name == args.check)
    folder = ROOT / "target" / "verification" / "release" / str(uuid.uuid4())
    values = {
        "{run}/scale": str(folder / "scale"),
        "{run}/schedules": str(folder / "schedules"),
        "{run}/plugin": str(folder / "plugin"),
    }
    artifact = None
    metadata = None
    for token, value in ((DEB, args.deb), (DMG, args.dmg)):
        if token in check.command:
            if (
                value is None
                or not value.is_file()
                or value.suffix.lower() != "." + token[1:-1]
            ):
                parser.error(
                    f"{check.name} requires an existing --{token[1:-1]} package"
                )
            artifact = value.resolve()
            digest = file_digest(artifact)
            if args.sha256 and args.sha256.lower() != digest:
                parser.error(
                    "The supplied package SHA-256 differs from the release manifest."
                )
            metadata = {
                "name": artifact.name,
                "bytes": artifact.stat().st_size,
                "sha256": digest,
                "matchedSuppliedChecksum": bool(args.sha256),
            }
            values[token] = str(artifact)
        elif value:
            parser.error(
                f"This fixture does not exercise the provided --{token[1:-1]} package."
            )
    if args.sha256 and not artifact:
        parser.error("--sha256 requires a package fixture.")
    if check.name == "sqlserver-tls" and os.environ.get("DS_SQLSERVER_FIXTURE") != "1":
        parser.error(
            "Provision the project-owned TLS SQL Server fixture and its explicit environment first."
        )
    argv = [values.get(part, part) for part in check.command]
    if argv[0] == "python3":
        argv[0] = sys.executable
    folder.mkdir(mode=0o700, parents=True)
    receipt = folder / "receipt.json"
    record = {
        "formatVersion": 1,
        "scenario": f"POC-{check.scenario}",
        "check": check.name,
        "scope": check.scope,
        "host": platform.platform(),
        "architecture": platform.machine(),
        "command": argv,
        "package": metadata,
        "source": source(),
        "startedAt": utc(),
        "status": "started",
    }

    def save():
        pending = receipt.with_suffix(".tmp")
        pending.write_text(
            json.dumps(record, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        os.replace(pending, receipt)

    save()
    print(f"Receipt {receipt}", flush=True)
    result = 1
    try:
        result = subprocess.run(argv, cwd=ROOT, check=False).returncode
    finally:
        record["endedAt"] = utc()
        record["returnCode"] = result
        record["sourceAfter"] = source()
        same_source = record["source"] == record["sourceAfter"]
        same_package = not artifact or file_digest(artifact) == metadata["sha256"]
        record["status"] = (
            "inputs-changed"
            if not same_source or not same_package
            else "passed"
            if result == 0
            else "failed"
        )
        save()
    if record["status"] != "passed":
        raise SystemExit(result if result > 0 else 1)


if __name__ == "__main__":
    main()
