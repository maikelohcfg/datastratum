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
import shutil
import socket
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
WORKSPACE = ROOT / "examples/workspaces/ecommerce-jobs"
USERS = "*S-1-5-32-545"  # BUILTIN\Users, independent of the OS display language
# Generated values that must never reach the log, such as the CLI role's password.
MASKED = []
# Bounds for each PostgreSQL tool and CLI call, so that no step can wait for ever.
TOOL_TIMEOUT = 120
START_TIMEOUT = 60


def scrub(text):
    """Remove the account's folder name and generated secrets from text that is printed."""
    text = re.sub(r"(?i)([A-Z]:[\\/]Users[\\/])[^\\/\s'\"]+", r"\1<user>", text)
    account = os.environ.get("USERNAME", "")
    if len(account) >= 3:  # initdb also names the account outside a path
        text = re.sub(re.escape(account), "<user>", text, flags=re.IGNORECASE)
    for value in MASKED:
        text = text.replace(value, "[redacted]")
    return text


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
        # PowerShell writes to a pipe in the console's OEM code page; an SDDL string is ASCII.
        env=env, text=True, encoding="oem", errors="replace").strip()


def dacl(descriptor):
    """Return (flags, [ace, ...]) for the D: part of an SDDL string."""
    match = re.search(r"D:([A-Z]*)((?:\([^)]*\))*)", descriptor)
    if not match:
        raise AssertionError(f"No DACL in {descriptor}")
    return match.group(1), re.findall(r"\(([^)]*)\)", match.group(2))


def current_sid():
    # whoami prints DOMAIN\user in the console's OEM code page. Only the SID is used,
    # and it is ASCII, so an account name that does not decode cannot fail the check.
    line = subprocess.check_output(["whoami", "/user", "/fo", "csv", "/nh"], text=True,
                                   encoding="oem", errors="replace").strip()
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

    def tool(self, name, *args, timeout=TOOL_TIMEOUT, capture=True):
        """Run one PostgreSQL tool with a time limit and print what it said if it fails.

        The runner sets PGDATA, PGUSER and PGPASSWORD for its own server, so the
        tools see no PG* variable. psql writes the database's UTF-8; the other
        tools write ASCII messages here. `capture=False` is for `pg_ctl start`: on
        Windows the server inherits pg_ctl's handles through cmd, so a captured
        pipe would never close and the call would wait for ever.
        """
        command = [str(self.bin / (name + ".exe")), *map(str, args)]
        env = {key: value for key, value in os.environ.items() if not key.upper().startswith("PG")}
        output = subprocess.PIPE if capture else subprocess.DEVNULL
        try:
            return subprocess.run(command, check=True, stdin=subprocess.DEVNULL, stdout=output, stderr=output,
                                  env=env, encoding="utf-8", errors="replace", timeout=timeout).stdout
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            outcome = f"timed out after {timeout} s" if isinstance(error, subprocess.TimeoutExpired) \
                else f"exited with {error.returncode}"
            said = [text if isinstance(text, str) else (text or b"").decode("utf-8", "replace")
                    for text in (error.stdout, error.stderr)]
            print(scrub(f"{name} {outcome}\n--- stdout\n{said[0]}\n--- stderr\n{said[1]}"), file=sys.stderr, flush=True)
            # The command line can hold a generated password: name the tool, not its arguments.
            raise RuntimeError(f"PostgreSQL {name} {outcome}") from None

    def log(self):
        path = self.work / "postgres.log"
        if path.is_file():
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()[-60:]
            print(scrub("--- postgres.log (last lines)\n" + "\n".join(lines)), file=sys.stderr, flush=True)

    def sql(self, statement, database="postgres"):
        return self.tool("psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-p", self.port,
                         "-U", "postgres", "-d", database, "-c", statement).strip()

    def __enter__(self):
        assets = self.work / "server"
        assets.mkdir()
        load_tls().certificates(self.work, assets)
        self.tool("initdb", "-D", self.data, "-U", "postgres", "-E", "UTF8", "--no-locale", "--auth=trust")
        (self.data / "pg_hba.conf").write_text(
            "host all postgres 127.0.0.1/32 trust\nhostssl cli_fixture cli_workflow 127.0.0.1/32 scram-sha-256\n",
            encoding="utf-8")
        conf = {"listen_addresses": "127.0.0.1", "port": self.port, "ssl": "on",
                "ssl_cert_file": (assets / "server.crt").as_posix(), "ssl_key_file": (assets / "server.key").as_posix(),
                "password_encryption": "scram-sha-256"}
        with (self.data / "postgresql.conf").open("a", encoding="utf-8") as out:
            out.writelines(f"{key} = '{value}'\n" for key, value in conf.items())
        try:
            self.tool("pg_ctl", "-D", self.data, "-l", self.work / "postgres.log", "-w", "-t", START_TIMEOUT,
                      "start", timeout=START_TIMEOUT + 30, capture=False)
        except RuntimeError:
            self.log()
            self.stop()  # A server that started late would otherwise outlive the check.
            raise
        return self

    def stop(self):
        try:
            subprocess.run([str(self.bin / "pg_ctl.exe"), "-D", str(self.data), "-m", "fast", "-w", "stop"],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           timeout=TOOL_TIMEOUT)
        except subprocess.TimeoutExpired:
            print(f"pg_ctl stop timed out after {TOOL_TIMEOUT} s", file=sys.stderr, flush=True)

    def __exit__(self, *exc):
        if exc[0] is not None:
            self.log()
        self.stop()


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
    record = dict(cli=scrub(str(cli)), user=sid)
    # Not tempfile.mkdtemp: since Python 3.12.4 (CVE-2024-4030) its 0o700 folder on Windows
    # grants only SYSTEM, Administrators and the folder's owner, and an elevated account's
    # new objects are owned by the Administrators group. initdb drops that group when an
    # administrator runs it, so it could not create its data folder there. A plain mkdir
    # inherits the user's Temp ACL, which grants the user. resolve() gives the long path,
    # not the 8.3 short name (C:\Users\RUNNER~1\...) that the temporary folder can have.
    work = Path(tempfile.gettempdir()).resolve() / f"ds-portability-{secrets.token_hex(8)}"
    work.mkdir()
    try:
        with Postgres(work) as db:
            password = secrets.token_hex(24)
            MASKED.append(password)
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
                                      env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=180)
                if done.returncode != 0:
                    said = scrub(done.stderr.decode(errors="replace"))[:2000]
                    raise AssertionError(f"datastratum {argv[0]} failed: {said}")
                return json.loads(done.stdout)

            record["cliVersion"] = subprocess.check_output([str(cli), "--version"], text=True, encoding="utf-8",
                                                           timeout=TOOL_TIMEOUT).strip()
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
            probe.write_text("created without DataStratum\n", encoding="utf-8")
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
    finally:
        # A server or file that is still open must not replace the real error with a cleanup error.
        shutil.rmtree(work, ignore_errors=True)
    assert digests(WORKSPACE) == before, "The shared workspace changed"
    record["workspaceUnchanged"] = len(before)
    print(json.dumps(record, indent=2))


if __name__ == "__main__":
    main()
