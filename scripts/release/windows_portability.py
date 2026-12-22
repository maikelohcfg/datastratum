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
import itertools
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
WORKSPACE = ROOT / "examples/workspaces/ecommerce-jobs"
USERS = "*S-1-5-32-545"  # BUILTIN\Users, independent of the OS display language
# Generated values that must never reach the log, such as the CLI role's password.
MASKED = []
# Bounds for each PostgreSQL tool and CLI call, so that no step can wait for ever.
TOOL_TIMEOUT = 120
START_TIMEOUT = 60
# Bound for the short Windows queries: whoami, icacls, PowerShell's Get-Acl and taskkill.
QUERY_TIMEOUT = 60
RUNS = itertools.count(1)


def scrub(text):
    """Remove the account's folder name and generated secrets from text that is printed."""
    # [\\/]+ also matches the doubled backslashes of a path inside printed JSON.
    text = re.sub(r"(?i)([A-Z]:[\\/]+Users[\\/]+)[^\\/\s'\"]+", r"\1<user>", text)
    account = os.environ.get("USERNAME", "")
    if len(account) >= 3:  # initdb also names the account outside a path
        text = re.sub(re.escape(account), "<user>", text, flags=re.IGNORECASE)
    for value in MASKED:
        text = text.replace(value, "[redacted]")
    return text


def end_tree(pid):
    """End a process and every process below it, as far as Windows still links them.

    taskkill /T /F follows parent process ids down from `pid`. That reaches what a
    stuck tool started: initdb's copy of itself with a restricted token and the
    postgres --boot or --single it waits for, since each parent is still alive while
    it waits. A job object would also reach a process whose parent has already exited,
    but needs ctypes code that cannot be exercised off Windows, while taskkill ships
    with every Windows version. The POSIX branch exists only for the offline self-test,
    where the commands start in a session of their own.
    """
    if os.name == "nt":
        try:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(pid)], stdin=subprocess.DEVNULL,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=QUERY_TIMEOUT)
        except subprocess.TimeoutExpired:
            print(f"taskkill did not finish within {QUERY_TIMEOUT} s", file=sys.stderr, flush=True)
        return
    for kill in (os.killpg, os.kill):
        try:
            kill(pid, signal.SIGKILL)
            return
        except (ProcessLookupError, PermissionError):
            continue


def bounded(command, name, logs, timeout, env=None, cwd=None):
    """Run a command with its output in files and end its whole tree if it overruns.

    Not subprocess.run(capture_output=True, timeout=...): on Windows, after a timeout
    it kills only the direct child and then waits, without a limit, for the pipes to
    close, and the processes initdb and pg_ctl start inherit them. The files live in
    the work folder and go with it. Returns (failure, stdout, stderr), where failure
    is None for exit code 0 and starts with "timed out" after a timeout. Ending the
    tree by `process.pid` is safe: until it is waited for, the Popen holds the
    process, so Windows cannot give that id to another one.
    """
    number = next(RUNS)
    paths = [logs / f"{number:02}-{name}.{kind}" for kind in ("out", "err")]
    with paths[0].open("wb") as out, paths[1].open("wb") as err:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=out, stderr=err, env=env, cwd=cwd,
                                   start_new_session=os.name != "nt")
        try:
            code = process.wait(timeout=timeout)
            failure = None if code == 0 else f"exited with {code}"
        except BaseException as error:  # a timeout, or Ctrl+C while it runs
            end_tree(process.pid)
            process.kill()
            try:
                process.wait(timeout=QUERY_TIMEOUT)
            except subprocess.TimeoutExpired:
                pass
            if not isinstance(error, subprocess.TimeoutExpired):
                raise
            failure = f"timed out after {timeout} s; its process tree was ended"
    said = [path.read_text(encoding="utf-8", errors="replace") for path in paths]
    return failure, *said


def query(command, name, env=None):
    """Run a short Windows query (whoami, icacls, Windows PowerShell) and return its output.

    These start no processes of their own, so pipes and Python's timeout are enough.
    Their console output is in the OEM code page. A failure prints the scrubbed
    output, as for the PostgreSQL tools, and names the program, not its arguments.
    """
    try:
        return subprocess.run(command, check=True, stdin=subprocess.DEVNULL, capture_output=True, env=env,
                              encoding="oem", errors="replace", timeout=QUERY_TIMEOUT).stdout
    except subprocess.CalledProcessError as error:
        fail(name, f"exited with {error.returncode}", error.stdout or "", error.stderr or "")
    except subprocess.TimeoutExpired as error:
        said = [text.decode("oem", "replace") if isinstance(text, bytes) else (text or "")
                for text in (error.stdout, error.stderr)]
        fail(name, f"timed out after {QUERY_TIMEOUT} s", *said)


def powershell(script, name, **variables):
    """Run a Windows PowerShell 5.1 script, independent of the shell that started Python.

    A workflow step that runs under pwsh (PowerShell 7) puts PowerShell 7's module
    folders first in PSModulePath. A powershell.exe started below it inherits that
    value, autoloads PowerShell 7's Microsoft.PowerShell.Security for Get-Acl and
    cannot load it (seen in run 51122402241). So the child gets Windows PowerShell
    by its full path and PSModulePath set to $PSHOME\\Modules alone, which holds
    every module used here: Microsoft.PowerShell.Security (Get-Acl) and CimCmdlets
    (Get-CimInstance). Windows keeps environment names without regard to case, so
    every spelling of PSModulePath is removed before the one value is set. Values
    reach the script through environment variables, never through its text.
    """
    home = Path(os.environ.get("SYSTEMROOT", r"C:\Windows")) / "System32" / "WindowsPowerShell" / "v1.0"
    env = {key: value for key, value in os.environ.items() if key.upper() != "PSMODULEPATH"}
    env.update(variables, PSModulePath=str(home / "Modules"))
    env.setdefault("SYSTEMROOT", str(home.parents[2]))  # Windows programs need it; os.environ keys are upper case
    return query([str(home / "powershell.exe"), "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script],
                 name, env)


def running(pid):
    """Return (image name, start time in epoch seconds, command line) of process `pid`, or None."""
    if os.name == "nt":
        script = ("$p = Get-CimInstance Win32_Process -Filter ('ProcessId = ' + $env:DS_PID); "
                  "if ($p) { $p.Name; ([DateTimeOffset]$p.CreationDate).ToUnixTimeSeconds(); $p.CommandLine }")
        lines = powershell(script, "Get-CimInstance", DS_PID=str(pid)).splitlines()
        if len(lines) < 3:
            return None
        return lines[0].strip(), int(lines[1]), "\n".join(lines[2:])
    # The offline self-test: ps gives the elapsed time as [[dd-]hh:]mm:ss, and a stand-in server is a script.
    done = subprocess.run(["ps", "-o", "etime=", "-o", "args=", "-p", str(pid)], stdin=subprocess.DEVNULL,
                          capture_output=True, text=True, encoding="utf-8", timeout=QUERY_TIMEOUT)
    if done.returncode != 0 or not done.stdout.strip():
        return None
    elapsed, command = done.stdout.strip().split(None, 1)
    days, _, clock = elapsed.rpartition("-")
    seconds = int(days or 0) * 86400 + sum(int(x) * 60 ** i for i, x in enumerate(reversed(clock.split(":"))))
    words = command.split()
    image = next((Path(w).name for w in words[:2] if w.endswith("postgres.exe")), Path(words[0]).name)
    return image, time.time() - seconds, command


def fail(name, failure, out, err):
    print(scrub(f"{name} {failure}\n--- stdout\n{out}\n--- stderr\n{err}"), file=sys.stderr, flush=True)
    # A command line can hold a generated password: name the program, not its arguments.
    raise RuntimeError(f"{name} {failure}")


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
    # An SDDL string is ASCII, so the OEM code page decodes it whatever the console's language.
    return powershell("(Get-Acl -LiteralPath $env:DS_ACL_PATH).Sddl", "Get-Acl", DS_ACL_PATH=str(path)).strip()


def dacl(descriptor):
    """Return (flags, [ace, ...]) for the D: part of an SDDL string."""
    match = re.search(r"D:([A-Z]*)((?:\([^)]*\))*)", descriptor)
    if not match:
        raise AssertionError(f"No DACL in {descriptor}")
    return match.group(1), re.findall(r"\(([^)]*)\)", match.group(2))


def assert_private(name, descriptor, sid):
    """Assert that a file the CLI created is protected and owned and accessible by `sid` alone."""
    # The CLI writes O:<user>D:P(A;;FA;;;<user>) (crates/workspace/src/windows_acl/private_file.rs).
    # SDDL abbreviates the built-in Administrator (RID 500) as LA, which an elevated runner
    # account can be; any other elevated account keeps its own SID, as the CLI names it.
    owner = {sid, "LA"} if sid.endswith("-500") else {sid}
    flags, aces = dacl(descriptor)
    expected = f"D:P(A;;FA;;;{sid}) or D:PAI(A;;FA;;;{sid}), with nothing inherited from {USERS[1:]}"
    assert "P" in flags, f"{name} inherits its folder's permissions\n  expected {expected}\n  saw {descriptor}"
    assert len(aces) == 1 and aces[0].rsplit(";", 1)[0] == "A;;FA;;" and aces[0].rsplit(";", 1)[1] in owner, \
        f"{name} is not owner-only\n  expected {expected}\n  saw {descriptor}"
    # An elevated administrator's default owner is BUILTIN\Administrators (O:BA), so
    # without the CLI's explicit owner the file would belong to every administrator.
    assert owner_of(descriptor) in owner, \
        f"{name} has the wrong owner\n  expected O:{' or O:'.join(sorted(owner))}\n" \
        f"  saw O:{owner_of(descriptor)} in {descriptor}"


def owner_of(descriptor):
    """Return the O: part of an SDDL string: a SID, or an abbreviation such as BA or LA."""
    match = re.match(r"O:(.*?)(?=G:|D:|S:|$)", descriptor)
    return match.group(1) if match else None


def current_sid():
    # whoami prints DOMAIN\user in the console's OEM code page. Only the SID is used,
    # and it is ASCII, so an account name that does not decode cannot fail the check.
    line = query(["whoami", "/user", "/fo", "csv", "/nh"], "whoami").strip()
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
    """A throwaway cluster on 127.0.0.1 with TLS and SCRAM for every role."""

    def __init__(self, work):
        self.bin, self.work, self.port = postgres_bin(), work, free_port()
        self.data, self.logs = work / "data", work / "logs"
        self.started = None  # when pg_ctl start was called, to recognise our server later
        # Not trust: while the check runs any local account could then connect as the
        # superuser, and COPY ... TO PROGRAM would run its commands as this account.
        self.password = secrets.token_hex(24)
        MASKED.append(self.password)

    def tool(self, name, *args, timeout=TOOL_TIMEOUT, password=False):
        """Run one PostgreSQL tool within a time limit and print what it said if it fails.

        The runner sets PGDATA, PGUSER and PGPASSWORD for its own server, so the
        tools see no PG* variable of the runner's. The superuser's password reaches
        psql only through PGPASSWORD, never a command line. psql writes the
        database's UTF-8; the other tools write ASCII messages here.
        """
        env = {key: value for key, value in os.environ.items() if not key.upper().startswith("PG")}
        if password:
            env["PGPASSWORD"] = self.password
        failure, out, err = bounded([str(self.bin / (name + ".exe")), *map(str, args)], name, self.logs, timeout,
                                    env=env)
        if failure:
            fail(name, failure, out, err)
        return out

    def log(self):
        path = self.work / "postgres.log"
        if path.is_file():
            lines = path.read_text(encoding="utf-8", errors="replace").splitlines()[-60:]
            print(scrub("--- postgres.log (last lines)\n" + "\n".join(lines)), file=sys.stderr, flush=True)

    def sql(self, statement, database="postgres"):
        # From a file, so that a password in the statement is not on a command line either.
        script = self.logs / f"{next(RUNS):02}-statement.sql"
        script.write_text(statement, encoding="utf-8")
        try:
            return self.tool("psql", "-X", "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1",
                             "-p", self.port, "-U", "postgres", "-d", database, "-f", script, password=True).strip()
        finally:
            script.unlink()

    def __enter__(self):
        self.logs.mkdir()
        assets = self.work / "server"
        assets.mkdir()
        load_tls().certificates(self.work, assets)
        secret = self.work / "superuser"
        secret.write_text(self.password + "\n", encoding="utf-8")
        try:
            self.tool("initdb", "-D", self.data, "-U", "postgres", "-E", "UTF8", "--no-locale",
                      "--auth=scram-sha-256", f"--pwfile={secret}")
        finally:
            try:
                secret.unlink()
            except OSError as error:
                # A process that outlived initdb can hold it. Keep initdb's own error; the work
                # folder's cleanup tries again, and the check fails if the folder stays.
                print(f"Could not remove the superuser password file yet: {error.strerror}", file=sys.stderr,
                      flush=True)
        (self.data / "pg_hba.conf").write_text(
            "host all postgres 127.0.0.1/32 scram-sha-256\n"
            "hostssl cli_fixture cli_workflow 127.0.0.1/32 scram-sha-256\n", encoding="utf-8")
        conf = {"listen_addresses": "127.0.0.1", "port": self.port, "ssl": "on",
                "ssl_cert_file": (assets / "server.crt").as_posix(), "ssl_key_file": (assets / "server.key").as_posix(),
                "password_encryption": "scram-sha-256"}
        with (self.data / "postgresql.conf").open("a", encoding="utf-8") as out:
            out.writelines(f"{key} = '{value}'\n" for key, value in conf.items())
        self.started = time.time()
        try:
            self.tool("pg_ctl", "-D", self.data, "-l", self.work / "postgres.log", "-w", "-t", START_TIMEOUT,
                      "start", timeout=START_TIMEOUT + 30)
        except BaseException as error:
            # `with` calls no __exit__ when __enter__ fails, also on Ctrl+C: a server
            # that started late would otherwise outlive the check.
            self.log()
            self.stop_after(error)
            raise
        return self

    def stop(self):
        """Stop the server; if pg_ctl cannot, fail, ending the server only when it is provably ours."""
        pid_file = self.data / "postmaster.pid"
        if not pid_file.is_file():
            return  # It never started, or it has stopped.
        env = {key: value for key, value in os.environ.items() if not key.upper().startswith("PG")}
        # pg_ctl's own wait is longer than our limit, so that a slow stop ends as our timeout.
        failure, out, err = bounded([str(self.bin / "pg_ctl.exe"), "-D", str(self.data), "-m", "fast", "-w",
                                     "-t", str(TOOL_TIMEOUT + 60), "stop"], "pg_ctl", self.logs, TOOL_TIMEOUT,
                                    env=env)
        if failure is None:
            return
        print(scrub(f"pg_ctl stop {failure}\n--- stdout\n{out}\n--- stderr\n{err}"), file=sys.stderr, flush=True)
        problem = f"PostgreSQL did not stop (pg_ctl stop {failure})"
        if not failure.startswith("timed out"):
            # After a crash postmaster.pid is stale, and Windows soon reuses its process id.
            raise RuntimeError(f"{problem}; nothing else was ended")
        try:
            server = int(pid_file.read_text(encoding="utf-8").split()[0])
        except (OSError, IndexError, ValueError):
            raise RuntimeError(f"{problem}; its process id is unknown, so the server may still run") from None
        why_not = self.not_ours(server)
        if why_not:
            raise RuntimeError(f"{problem}; process {server} was left alone: {why_not}")
        end_tree(server)
        raise RuntimeError(f"{problem}; the server's process tree was ended")

    def not_ours(self, pid):
        """Return why process `pid` is not the server this check started, or None if it is.

        Its id comes from a file, not from a process we hold, so before it is ended it
        must be postgres.exe, started after our pg_ctl start, with our data folder on
        its command line (pg_ctl passes -D, with forward slashes on Windows).
        """
        try:
            found = running(pid)
        except (RuntimeError, ValueError) as error:
            # Only the type: a ValueError can quote another process's command line.
            return f"it could not be identified ({type(error).__name__})"
        if found is None:
            return "no process has that id"
        image, started, command = found

        def form(text):
            return text.replace("\\", "/").casefold()
        if image.casefold() != "postgres.exe":
            return f"it is {image}"
        if self.started is None or started < self.started - 2:
            return "it started before this check started its server"
        if form(str(self.data)) not in form(command):
            return "its command line names another data folder"
        return None

    def stop_after(self, error):
        """Stop the server while `error` is on its way out, without replacing it."""
        try:
            self.stop()
        except Exception as failure:
            print(f"While handling {type(error).__name__}: {failure}", file=sys.stderr, flush=True)

    def __exit__(self, kind, error, trace):
        if kind is None:
            self.stop()  # A server that does not stop fails the check.
        else:
            self.log()
            self.stop_after(error)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("installed", type=Path, help="folder that contains datastratum.exe")
    args = parser.parse_args()
    if os.name != "nt":
        sys.exit("This regression reads Windows ACLs; run it on Windows.")
    cli = args.installed.resolve() / "datastratum.exe"
    if not cli.is_file():
        sys.exit(scrub(f"{cli} is missing"))
    before = digests(WORKSPACE)
    sid = current_sid()
    record = dict(cli=str(cli), user=sid)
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

            def call(*argv, state=True):
                command = [str(cli), *(["--state-dir", str(work / "state")] if state else []), *map(str, argv)]
                failure, out, err = bounded(command, "datastratum", db.logs, 180, env=env, cwd=work)
                if failure:
                    raise AssertionError(scrub(f"datastratum {' '.join(map(str, argv[:2]))} {failure}\n"
                                               f"--- stdout\n{out[:2000]}\n--- stderr\n{err[:4000]}"))
                return out

            def answer(*argv):
                out = call(*argv)
                try:
                    return json.loads(out)
                except ValueError:
                    raise AssertionError(scrub(f"datastratum {' '.join(map(str, argv[:2]))} printed no JSON:\n"
                                               f"{out[:2000]}")) from None

            record["cliVersion"] = call("--version", state=False).strip()
            # 1. Open the shared workspace and run its saved query.
            job = answer("job", "inspect", "--workspace", WORKSPACE, "--job", "daily-development-backup")
            assert job["job"] == "daily-development-backup", job
            (saved,) = (WORKSPACE / "queries").glob("*.sql")
            monthly = answer("query", "--file", saved)
            assert monthly["columns"][1]["name"] == "revenue" and monthly["rows"][0][1]["value"] == "36.0700", monthly
            record["workspace"] = dict(job=job["job"], fingerprint=job.get("fingerprint"), savedQuery=saved.name)

            # 2. A folder whose inheritable ACL grants Users read, as a shared checkout would.
            shared = work / "shared"
            shared.mkdir()
            query(["icacls", str(shared), "/grant", f"{USERS}:(OI)(CI)(RX)"], "icacls")
            probe = shared / "ordinary.txt"
            probe.write_text("created without DataStratum\n", encoding="utf-8")
            record["folder"] = dict(sddl=sddl(shared), ordinaryFile=sddl(probe))
            # Our own explicit grant makes the inheritance, so the runner's Temp ACL cannot change it.
            inherited = [a for a in dacl(record["folder"]["ordinaryFile"])[1]
                         if len(a.split(";")) == 6 and "ID" in a.split(";")[1] and a.split(";")[5] == "BU"]
            assert inherited, ("The disposable folder did not pass Users read to a new file: expected an "
                               f"(A;ID;...;;;BU) entry\n  folder: {record['folder']['sddl']}\n"
                               f"  file:   {record['folder']['ordinaryFile']}")

            # 3. Files the installed CLI creates there must not inherit that grant.
            outputs = {}
            for name in ("orders.csv", "orders.parquet"):
                result = answer("export", "--table", "orders", "--output", shared / name)
                assert int(result["rows"]) == 2 and int(result["bytes"]) == (shared / name).stat().st_size, result
                outputs[name] = result
            outputs["snapshot.json"] = answer("snapshot", "--output", shared / "snapshot.json")
            assert (shared / "orders.parquet").read_bytes()[:4] == b"PAR1"
            with (shared / "orders.csv").open(encoding="utf-8", newline="") as source:
                assert sorted(r["amount"] for r in csv.DictReader(source)) == ["1.0000", "35.0700"]
            record["created"] = {}
            for name in outputs:
                descriptor = sddl(shared / name)
                assert_private(name, descriptor, sid)
                record["created"][name] = dict(
                    sddl=descriptor, sha256=hashlib.sha256((shared / name).read_bytes()).hexdigest())

            # 4. Nothing else was left in the shared folder.
            left = sorted(p.name for p in shared.iterdir())
            assert left == sorted([probe.name, *outputs]), \
                f"Unexpected files remain: {sorted(set(left) - {probe.name, *outputs})}; missing: " \
                f"{sorted({probe.name, *outputs} - set(left))}"
    finally:
        # A server or file that is still open must not replace the real error with a cleanup error.
        shutil.rmtree(work, ignore_errors=True)
        stayed = work.exists()
        if stayed:  # It holds raw tool output, which can include the role's password.
            print(scrub(f"Could not remove {work}; delete it by hand"), file=sys.stderr, flush=True)
    if stayed:
        raise RuntimeError("The work folder could not be removed")
    after = digests(WORKSPACE)
    changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
    assert not changed, f"The shared workspace changed: {changed}"
    record["workspaceUnchanged"] = len(before)
    # The SID and the SDDL strings are printed as they are: they identify, but are not secret.
    print(scrub(json.dumps(record, indent=2)))


if __name__ == "__main__":
    main()
