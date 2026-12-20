"""Qualify the already-running SQL Server service owned by this checkout."""

import argparse
import json
import os
from pathlib import Path
import platform
import secrets
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts" / "fixtures"))
import manage  # noqa: E402  (share the checkout-specific Compose project guard)


DATABASE = "datastratum_driver_fixture"
STAGING = "/var/opt/mssql/.datastratum-driver-qualification"
CONFIG = "/var/opt/mssql/mssql.conf"


def command(args, *, data=None, quiet=False, timeout=120):
    result = subprocess.run(
        args, cwd=ROOT, text=True, input=data, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, timeout=timeout, check=False,
    )
    if result.returncode:
        # SQL setup can contain the throwaway password. Keep all engine output
        # private, including failed sqlcmd batches.
        raise RuntimeError(f"{args[0]} exited with status {result.returncode}")
    return "" if quiet else result.stdout.strip()


def certificates(directory):
    def openssl(*args):
        command(["openssl", *map(str, args)], quiet=True)

    ca, ca_key = directory / "ca.crt", directory / "ca.key"
    key, csr, cert = directory / "tls.key", directory / "server.csr", directory / "tls.crt"
    openssl("req", "-x509", "-newkey", "rsa:2048", "-sha256", "-nodes", "-days", "2",
            "-subj", "/CN=DataStratum disposable fixture CA", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-keyout", ca_key, "-out", ca)
    openssl("req", "-newkey", "rsa:2048", "-sha256", "-nodes", "-subj", "/CN=localhost",
            "-keyout", key, "-out", csr)
    extension = directory / "extensions"
    extension.write_text("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
                         "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n")
    openssl("x509", "-req", "-sha256", "-in", csr, "-CA", ca, "-CAkey", ca_key,
            "-CAcreateserial", "-days", "2", "-extfile", extension, "-out", cert)
    openssl("verify", "-purpose", "sslserver", "-verify_hostname", "localhost", "-CAfile", ca, cert)
    return ca, cert, key


def running_service():
    def is_x64(arch):
        return arch.lower() in {"amd64", "x86_64", "x86-64"}

    if not is_x64(platform.machine()) or not is_x64(command(["docker", "info", "--format", "{{.Architecture}}"])):
        raise ValueError("This runner requires a supported x64 host and x64 Docker engine.")
    cid = manage.compose("--profile", "sqlserver-x64", "ps", "-q", "sqlserver", capture=True).strip()
    if not cid:
        raise ValueError("Start this checkout's licensed sqlserver-x64 fixture first.")
    labels = json.loads(command(["docker", "inspect", "-f", "{{json .Config.Labels}}", cid]))
    ports = json.loads(command(["docker", "inspect", "-f", "{{json .NetworkSettings.Ports}}", cid]))
    mapping = ports.get("1433/tcp") or []
    if (labels.get("com.docker.compose.project") != manage.PROJECT
            or labels.get("com.docker.compose.service") != "sqlserver"
            or len(mapping) != 1 or mapping[0]["HostIp"] != "127.0.0.1"):
        raise ValueError("The running service is not this checkout's loopback-only SQL Server fixture.")
    return cid, int(mapping[0]["HostPort"])


def qualify(directory, major, desktop):
    cid, port = running_service()
    ca, cert, key = certificates(directory)
    login = "ds_qualify_" + secrets.token_hex(8)
    readonly = "ds_read_" + secrets.token_hex(8)
    # Owns the disposable database, so it is its dbo, for the cases that create schemas,
    # functions, security policies and users. It has no server role and no other database.
    owner = "ds_owner_" + secrets.token_hex(8)
    # Two logins with no server role and no database user, each with its own password,
    # that the transfer-guard case maps to users it grants and denies.
    guard = "ds_guard_" + secrets.token_hex(8)
    denied = "ds_denied_" + secrets.token_hex(8)

    def password_in(name):
        secret = "Ds8!" + secrets.token_hex(24)
        path = directory / name
        path.write_text(secret)
        path.chmod(0o600)
        return secret, path

    password, password_file = password_in("login")
    guard_password, guard_password_file = password_in("guard")
    denied_password, denied_password_file = password_in("denied")

    def root(*args):
        return command(["docker", "exec", "--user", "0", cid, *args])

    def sql(script):
        # sqlcmd's trust override is confined to the existing container bootstrap.
        # The production adapter runs separately and requires the verified leaf.
        command(["docker", "exec", "-i", cid, "/bin/bash", "-ec",
                 'export SQLCMDPASSWORD="$(cat /run/secrets/password)"; '
                 'exec /opt/mssql-tools18/bin/sqlcmd -b -C -l 2 -t 10 -S tcp:localhost,1433 -U sa -d master'],
                data=script, quiet=True, timeout=15)

    def restart():
        command(["docker", "restart", cid], quiet=True)
        deadline = time.monotonic() + 100
        while time.monotonic() < deadline:
            try:
                sql("SELECT 1;\nGO\n")
                return
            except (RuntimeError, subprocess.TimeoutExpired):
                time.sleep(2)
        raise RuntimeError("SQL Server did not become ready after restarting the fixture service.")

    # Never replace an earlier interrupted run, database, or saved config.
    sql(f"IF DB_ID(N'{DATABASE}') IS NOT NULL THROW 51000, 'Existing fixture database', 1;\nGO\n")
    root("mkdir", "-m", "0700", STAGING)
    backup_ready = changed = created = login_created = readonly_created = owner_created = False
    guard_created = denied_created = False
    try:
        root("bash", "-ec", f'if [ -e "{CONFIG}" ]; then cp -p "{CONFIG}" "{STAGING}/previous.conf"; '
             f'else touch "{STAGING}/previously-absent"; fi')
        backup_ready = True
        for source in (cert, key):
            command(["docker", "cp", str(source), f"{cid}:{STAGING}/{source.name}"])
        uid, gid = root("id", "-u", "mssql"), root("id", "-g", "mssql")
        if not uid.isdecimal() or not gid.isdecimal():
            raise ValueError("The fixture SQL Server account has no local UID/GID.")
        root("chown", f"0:{gid}", STAGING)
        root("chmod", "0710", STAGING)
        root("chown", f"{uid}:{gid}", f"{STAGING}/tls.crt", f"{STAGING}/tls.key")
        root("chmod", "0600", f"{STAGING}/tls.key")
        changed = True
        for setting, value in (("tlscert", f"{STAGING}/tls.crt"), ("tlskey", f"{STAGING}/tls.key"),
                               ("forceencryption", "1")):
            root("/opt/mssql/bin/mssql-conf", "set", f"network.{setting}", value)
        restart()
        sql(f"CREATE DATABASE [{DATABASE}];\nGO\n")
        created = True
        sql(f"CREATE LOGIN [{login}] WITH PASSWORD=N'{password}', DEFAULT_DATABASE=[{DATABASE}];\nGO\n")
        login_created = True
        sql(f"CREATE LOGIN [{readonly}] WITH PASSWORD=N'{password}', DEFAULT_DATABASE=[{DATABASE}];\nGO\n")
        readonly_created = True
        sql(f"CREATE LOGIN [{owner}] WITH PASSWORD=N'{password}', DEFAULT_DATABASE=[{DATABASE}];\nGO\n")
        owner_created = True
        sql(f"ALTER AUTHORIZATION ON DATABASE::[{DATABASE}] TO [{owner}];\nGO\n")
        sql(f"CREATE LOGIN [{guard}] WITH PASSWORD=N'{guard_password}', DEFAULT_DATABASE=[{DATABASE}];\nGO\n")
        guard_created = True
        sql(f"CREATE LOGIN [{denied}] WITH PASSWORD=N'{denied_password}', DEFAULT_DATABASE=[{DATABASE}];\nGO\n")
        denied_created = True
        sql(f"USE [{DATABASE}];\nGO\nCREATE USER [{login}] FOR LOGIN [{login}];\n"
            f"GRANT CREATE TABLE TO [{login}];\n"
            f"GRANT ALTER, SELECT, INSERT, UPDATE, DELETE, REFERENCES, VIEW DEFINITION ON SCHEMA::dbo TO [{login}];\n"
            f"CREATE USER [{readonly}] FOR LOGIN [{readonly}];\nGRANT SELECT ON SCHEMA::dbo TO [{readonly}];\nGO\n")
        env = dict(os.environ, DS_SQLSERVER_FIXTURE="1", DS_SQLSERVER_FIXTURE_MAJOR=str(major),
                   DS_SQLSERVER_FIXTURE_USER=login, DS_SQLSERVER_FIXTURE_READONLY_USER=readonly,
                   DS_SQLSERVER_FIXTURE_OWNER_USER=owner, DS_SQLSERVER_FIXTURE_PORT=str(port),
                   DS_SQLSERVER_FIXTURE_CA_FILE=str(ca), DS_SQLSERVER_FIXTURE_PASSWORD_FILE=str(password_file),
                   DS_SQLSERVER_FIXTURE_GUARD_USER=guard, DS_SQLSERVER_FIXTURE_GUARD_PASSWORD_FILE=str(guard_password_file),
                   DS_SQLSERVER_FIXTURE_DENIED_USER=denied,
                   DS_SQLSERVER_FIXTURE_DENIED_PASSWORD_FILE=str(denied_password_file))
        subprocess.run(["cargo", "test", "--locked", "-p", "datastratum-sqlserver", "--test", "conformance",
                        "--", "--ignored", "--nocapture"], cwd=ROOT, env=env, check=True)
        if desktop:
            for case in (
                "sqlserver_exports_retained_files_and_acknowledges_explicit_tds_batch_before_publish",
                "sqlserver_saved_profile_reuses_login_for_databases_and_windows",
                "sqlserver_editors_and_data_tabs_stop_on_cancel_time_limit_reload_and_close",
            ):
                subprocess.run(["cargo", "test", "--locked", "-p", "datastratum-desktop", "--bin", "datastratum-desktop",
                                case, "--", "--ignored", "--nocapture"], cwd=ROOT, env=env, check=True)
    finally:
        try:
            # Each drop runs on its own, so one that fails does not leave the rest; the
            # first failure is raised once all have been tried.
            failures = []
            for done, statement in (
                (created, f"DROP DATABASE [{DATABASE}];"),
                (login_created, f"DROP LOGIN [{login}];"),
                (readonly_created, f"DROP LOGIN [{readonly}];"),
                (owner_created, f"DROP LOGIN [{owner}];"),
                (guard_created, f"DROP LOGIN [{guard}];"),
                (denied_created, f"DROP LOGIN [{denied}];"),
            ):
                if done:
                    try:
                        sql(statement + "\nGO\n")
                    except (RuntimeError, subprocess.SubprocessError) as error:
                        failures.append(error)
            if failures:
                raise failures[0]
        finally:
            if backup_ready and changed:
                root("bash", "-ec", f'if [ -f "{STAGING}/previous.conf" ]; then cp -p "{STAGING}/previous.conf" "{CONFIG}"; '
                     f'elif [ -f "{STAGING}/previously-absent" ]; then rm -f "{CONFIG}"; else exit 1; fi')
                restart()
            # Only the exclusive staging directory created by this process is removed.
            root("rm", "-r", STAGING)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--major", type=int, choices=(16, 17), default=16,
                        help="expected major version of the already-running fixture")
    parser.add_argument("--desktop", action="store_true", help="also run the native desktop file export test")
    args = parser.parse_args()
    try:
        with tempfile.TemporaryDirectory(prefix="datastratum-tds-") as temporary:
            qualify(Path(temporary), args.major, args.desktop)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
