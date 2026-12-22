"""Installed Windows portability regression (release scenario 10) for an NSIS-installed DataStratum.

Run on Windows after a silent NSIS install, against the installation folder:

    python scripts/release/windows_portability.py C:\\path\\to\\installed\\DataStratum

The check uses the installed datastratum.exe and a disposable PostgreSQL server
started from the host's PostgreSQL binaries (PGBIN, or C:\\Program Files\\PostgreSQL)
with a fresh CA, verified TLS and a generated password. It:

1. opens the shared example workspace with `job inspect` and runs its saved query,
   then confirms every workspace file is byte-for-byte unchanged;
2. creates a disposable folder whose inheritable ACL grants BUILTIN\\Users read,
   and confirms an ordinary new file there does inherit that grant;
3. runs the installed CLI export (CSV and Parquet) and snapshot into that folder
   and reads each created file's actual DACL: it must be protected, with one
   full-access entry for the current user and nothing inherited from the folder;
4. confirms no staging file is left behind.

It prints one JSON record of what ran. It changes nothing outside a temporary folder.
"""

import argparse
import csv
import glob
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
WORKSPACE = ROOT / "examples/workspaces/ecommerce-jobs"
USERS = "*S-1-5-32-545"  # BUILTIN\Users, independent of the OS display language


def load_tls():
    # Reuse the certificate generator of the PostgreSQL TLS fixture. It needs only openssl.
    spec = importlib.util.spec_from_file_location("tls_fixture", ROOT / "scripts/check-postgres-tls.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def digests(folder):
    return {p.relative_to(folder).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(folder.rglob("*")) if p.is_file()}


def sddl(path):
    env = dict(os.environ, DS_ACL_PATH=str(path))
    return subprocess.check_output(
        ["powershell", "-NoProfile", "-NonInteractive", "-Command", "(Get-Acl -LiteralPath $env:DS_ACL_PATH).Sddl"],
        env=env, text=True).strip()


def dacl(descriptor):
    """Return (flags, [ace, ...]) for the D: part of an SDDL string."""
    match = re.search(r"D:([A-Z]*)((?:\([^)]*\))*)", descriptor)
    if not match:
        raise AssertionError(f"No DACL in {descriptor}")
    return match.group(1), re.findall(r"\(([^)]*)\)", match.group(2))


def current_sid():
    line = subprocess.check_output(["whoami", "/user", "/fo", "csv", "/nh"], text=True).strip()
    return next(csv.reader([line]))[1]


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def postgres_bin():
    candidates = [os.environ.get("PGBIN", "")]
    candidates += sorted(glob.glob(r"C:\Program Files\PostgreSQL\*\bin"),
                         key=lambda p: int(re.search(r"\\(\d+)\\bin$", p).group(1)), reverse=True)
    for candidate in candidates:
        if candidate and (Path(candidate) / "pg_ctl.exe").is_file():
            return Path(candidate)
    raise RuntimeError("No PostgreSQL server binaries; set PGBIN to a folder containing pg_ctl.exe")


class Postgres:
    """A throwaway cluster on 127.0.0.1 with TLS and SCRAM for the CLI role."""

    def __init__(self, work):
        self.bin, self.work, self.port = postgres_bin(), work, free_port()
        self.data = work / "data"

    def tool(self, name, *args, **kwargs):
        return subprocess.run([str(self.bin / (name + ".exe")), *map(str, args)], check=True,
                              capture_output=True, text=True, **kwargs).stdout

    def sql(self, statement, database="postgres"):
        return self.tool("psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-p", self.port,
                         "-U", "postgres", "-d", database, "-c", statement).strip()

    def __enter__(self):
        assets = self.work / "server"
        assets.mkdir()
        load_tls().certificates(self.work, assets)
        self.tool("initdb", "-D", self.data, "-U", "postgres", "-E", "UTF8", "--no-locale", "--auth=trust")
        (self.data / "pg_hba.conf").write_text(
            "host all postgres 127.0.0.1/32 trust\nhostssl cli_fixture cli_workflow 127.0.0.1/32 scram-sha-256\n")
        conf = {"listen_addresses": "127.0.0.1", "port": self.port, "ssl": "on",
                "ssl_cert_file": (assets / "server.crt").as_posix(), "ssl_key_file": (assets / "server.key").as_posix(),
                "password_encryption": "scram-sha-256"}
        with (self.data / "postgresql.conf").open("a") as out:
            out.writelines(f"{key} = '{value}'\n" for key, value in conf.items())
        self.tool("pg_ctl", "-D", self.data, "-l", self.work / "postgres.log", "-w", "-t", "60", "start")
        return self

    def __exit__(self, *exc):
        subprocess.run([str(self.bin / "pg_ctl.exe"), "-D", str(self.data), "-m", "fast", "-w", "stop"],
                       capture_output=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("installed", type=Path, help="folder that contains datastratum.exe")
    args = parser.parse_args()
    if os.name != "nt":
        sys.exit("This regression reads Windows ACLs; run it on Windows.")
    cli = args.installed.resolve(strict=True) / "datastratum.exe"
    if not cli.is_file():
        sys.exit(f"{cli} is missing")
    before = digests(WORKSPACE)
    sid = current_sid()
    record = dict(cli=str(cli), user=sid)
    with tempfile.TemporaryDirectory(prefix="ds-portability-") as tmp:
        work = Path(tmp)
        with Postgres(work) as db:
            password = secrets.token_hex(24)
            db.sql("CREATE DATABASE cli_fixture")
            db.sql(f"CREATE ROLE cli_workflow LOGIN PASSWORD '{password}'")
            db.sql("""CREATE TABLE orders(id bigint PRIMARY KEY, amount numeric(24,4), note text,
                       placed_at timestamptz NOT NULL DEFAULT '2026-01-01T00:00:00Z',
                       total numeric(24,4) GENERATED ALWAYS AS (amount) STORED);
                   INSERT INTO orders VALUES (9007199254740993,35.0700,NULL),(9007199254740994,1.0000,'');
                   GRANT SELECT ON orders TO cli_workflow""", "cli_fixture")
            record["postgres"] = db.sql("SHOW server_version")
            env = dict(os.environ, PGHOST="localhost", PGHOSTADDR="127.0.0.1", PGPORT=str(db.port),
                       PGUSER="cli_workflow", PGDATABASE="cli_fixture", PGPASSWORD=password,
                       PGSSLROOTCERT=str(work / "ca.crt"))

            def call(*argv):
                done = subprocess.run([str(cli), "--state-dir", str(work / "state"), *map(str, argv)], cwd=work,
                                      env=env, capture_output=True, timeout=180)
                if done.returncode != 0:
                    raise AssertionError(f"datastratum {argv[0]} failed: {done.stderr.decode(errors='replace')[:2000]}")
                return json.loads(done.stdout)

            record["cliVersion"] = subprocess.check_output([str(cli), "--version"], text=True, encoding="utf-8").strip()
            # 1. Open the shared workspace and run its saved query.
            job = call("job", "inspect", "--workspace", WORKSPACE, "--job", "daily-development-backup")
            assert job["job"] == "daily-development-backup", job
            (saved,) = (WORKSPACE / "queries").glob("*.sql")
            monthly = call("query", "--file", saved)
            assert monthly["columns"][1]["name"] == "revenue" and monthly["rows"][0][1]["value"] == "36.0700", monthly
            record["workspace"] = dict(job=job["job"], fingerprint=job.get("fingerprint"), savedQuery=saved.name)

            # 2. A folder whose inheritable ACL grants Users read, as a shared checkout would.
            shared = work / "shared"
            shared.mkdir()
            subprocess.run(["icacls", str(shared), "/grant", f"{USERS}:(OI)(CI)(RX)"], check=True,
                           capture_output=True)
            probe = shared / "ordinary.txt"
            probe.write_text("created without DataStratum\n")
            inherited = [a for a in dacl(sddl(probe))[1] if "ID" in a.split(";")[1] and a.split(";")[5] == "BU"]
            assert inherited, f"The disposable folder did not pass Users read to a new file: {sddl(probe)}"
            record["folder"] = dict(sddl=sddl(shared), ordinaryFile=sddl(probe))

            # 3. Files the installed CLI creates there must not inherit that grant.
            outputs = {}
            for name in ("orders.csv", "orders.parquet"):
                result = call("export", "--table", "orders", "--output", shared / name)
                assert int(result["rows"]) == 2 and int(result["bytes"]) == (shared / name).stat().st_size, result
                outputs[name] = result
            outputs["snapshot.json"] = call("snapshot", "--output", shared / "snapshot.json")
            assert (shared / "orders.parquet").read_bytes()[:4] == b"PAR1"
            with (shared / "orders.csv").open(encoding="utf-8", newline="") as source:
                assert sorted(r["amount"] for r in csv.DictReader(source)) == ["1.0000", "35.0700"]
            record["created"] = {}
            for name in outputs:
                descriptor = sddl(shared / name)
                flags, aces = dacl(descriptor)
                assert "P" in flags, f"{name} inherits its folder's permissions: {descriptor}"
                # SDDL abbreviates a few well-known accounts, such as the built-in Administrator.
                owner = {sid, "LA"} if sid.endswith("-500") else {sid}
                assert len(aces) == 1 and aces[0].rsplit(";", 1)[0] == "A;;FA;;" and aces[0].rsplit(";", 1)[1] in owner, \
                    f"{name} is not owner-only: {descriptor}"
                record["created"][name] = dict(
                    sddl=descriptor, sha256=hashlib.sha256((shared / name).read_bytes()).hexdigest())

            # 4. Nothing else was left in the shared folder.
            left = sorted(p.name for p in shared.iterdir())
            assert left == sorted([probe.name, *outputs]), f"Unexpected files remain: {left}"
    assert digests(WORKSPACE) == before, "The shared workspace changed"
    record["workspaceUnchanged"] = len(before)
    print(json.dumps(record, indent=2))


if __name__ == "__main__":
    main()
