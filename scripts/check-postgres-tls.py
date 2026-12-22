"""Verify PostgreSQL TLS on disposable local fixtures.

From the checkout, run python3 scripts/check-postgres-tls.py for direct TLS.
This needs Docker Compose, OpenSSL and the workspace Rust toolchain. Add --ssh
to exercise the same constructor through a pinned system OpenSSH tunnel and
reject a replaced bastion. The fixture manages the OpenSSH process. Desktop
tunnel setup, reuse and reconnect behavior require separate product tests.
"""

import argparse
from contextlib import contextmanager
import ipaddress
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]
DATABASE_HOST = "postgres.datastratum.test"


def run(*args, **kwargs):
    if kwargs.get("text"):
        kwargs.setdefault("encoding", "utf-8")
    return subprocess.run(args, check=True, **kwargs)


def output(*args):
    return run(*args, cwd=ROOT, capture_output=True, text=True, encoding="utf-8").stdout.strip()


def pinned_image(profile, service, repository):
    image = output("docker", "compose", "--profile", profile, "config", "--images", service)
    name, _, digest = image.partition("@sha256:")
    if (name.split(":")[0] != repository or len(digest) != 64
            or any(character not in "0123456789abcdef" for character in digest)):
        raise RuntimeError(f"Expected one pinned {service} fixture image")
    return image


def certificates(root, assets):
    def openssl(*args):
        run("openssl", *args, cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    for stem in ("ca", "unrelated"):
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "2",
                "-subj", f"/CN=DataStratum fixture {stem}", "-keyout", f"{stem}.key",
                "-out", f"{stem}.crt")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={DATABASE_HOST}",
            "-keyout", str(assets / "server.key"), "-out", "server.csr")
    (root / "extensions").write_text(
        f"subjectAltName=DNS:{DATABASE_HOST},DNS:localhost,DNS:postgres-dev\nextendedKeyUsage=serverAuth\n",
        encoding="utf-8")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
            "-CAcreateserial", "-days", "2", "-sha256", "-extfile", "extensions",
            "-out", str(assets / "server.crt"))


@contextmanager
def container(*args):
    instance = output("docker", "run", "-d", "--rm", "--label", "org.datastratum.test=postgres-tls", *args)
    try:
        yield instance
    finally:
        run("docker", "rm", "-f", "-v", instance, stdout=subprocess.DEVNULL)


def published_port(instance, port):
    address = output("docker", "port", instance, f"{port}/tcp")
    host, number = address.rsplit(":", 1)
    if host != "127.0.0.1":
        raise RuntimeError("Expected one loopback-only fixture port")
    return int(number)


def wait_container(instance, *command):
    deadline = time.monotonic() + 75
    while time.monotonic() < deadline:
        result = subprocess.run(["docker", "exec", instance, *command], capture_output=True, text=True,
                                encoding="utf-8")
        if result.returncode == 0:
            return result.stdout.strip()
        time.sleep(0.5)
    raise RuntimeError("Fixture service did not become ready")


def rust_test(name, env):
    if env.get("DS_VERIFIED_TLS_TEST"):
        runner = Path(env["DS_VERIFIED_TLS_TEST"]).resolve(strict=True)
        inventory = output(str(runner), "--list", "--ignored").splitlines()
        if name + ": test" not in inventory:
            raise ValueError(f"The supplied executable has no ignored test named {name}")
        run(str(runner), name, "--ignored", "--exact", cwd=ROOT, env=env)
        return
    run("cargo", "test", "--locked", "-p", "datastratum-postgres", "--test", "verified_tls",
        name, "--", "--ignored", "--exact", cwd=ROOT, env=env)


def prepare_desktop_reader(database, *, device_keyring=False):
    # Only the owner connection on the temporary server creates these fixtures.
    # The desktop gets a separate login that has SELECT on one synthetic table.
    password = secrets.token_hex(32)
    role = "ds_keyring_reader" if device_keyring else "ds_shell_reader"
    setup = "" if device_keyring else (
        "REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;\n"
        "REVOKE CREATE ON SCHEMA public FROM PUBLIC;\n"
        "CREATE TABLE public.desktop_tls_sample (sample_id integer);\n"
        "INSERT INTO public.desktop_tls_sample VALUES (74041);\n"
    )
    query = (
        f"{setup}CREATE ROLE {role} LOGIN PASSWORD '{password}';\n"
        f"ALTER ROLE {role} SET default_transaction_read_only = on;\n"
        f"GRANT SELECT ON public.desktop_tls_sample TO {role};\n"
    )
    run("docker", "exec", "-i", database, "psql", "-X", "-v", "ON_ERROR_STOP=1",
        "-U", "postgres", input=query, capture_output=True, text=True)
    return password


def verify_desktop(executable, password, root, port, mac_sql_ui=False, screenshot=None, parameters=False):
    state = root / "desktop-state"
    env = dict(os.environ, PGHOST=DATABASE_HOST, PGHOSTADDR="127.0.0.1", PGPORT=port,
               PGUSER="ds_shell_reader", PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"),
               PGPASSWORD=password, DATASTRATUM_STATE_DIR=str(state))
    run("node", "apps/desktop/scripts/native-smoke.mjs", str(executable.resolve()),
        "--connect-env", cwd=ROOT, env=env)
    with sqlite3.connect(f"file:{state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
        count, = journal.execute("SELECT count(*) FROM operation WHERE actor='desktop' "
                                 "AND action='metadata' AND state='completed'").fetchone()
        if not count:
            raise RuntimeError("The packaged desktop did not record completed metadata inspection")
    print("Verified the packaged explorer over TLS with a restricted native login.")
    if mac_sql_ui:
        sql_state = root / "mac-sql-state"
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve())]
        if screenshot:
            command.extend(["--screenshot", str(screenshot.resolve())])
        run(*command, cwd=ROOT, env=dict(env, DATASTRATUM_STATE_DIR=str(sql_state)), timeout=240)
        with sqlite3.connect(f"file:{sql_state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
            events = journal.execute("SELECT count(*), count(DISTINCT session_id), "
                                     "count(*) FILTER (WHERE state='completed') FROM operation "
                                     "WHERE actor='desktop' AND action='sql'").fetchone()
            if events != (6, 1, 6):
                raise RuntimeError(f"Expected six completed SQL statements in one editor session, observed {events}.")
        print("The macOS SQL workspace recorded exactly six completed statements in one editor session.")
    if parameters:
        state = root / "mac-parameters-state"
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--parameters"]
        if screenshot:
            command.extend(["--screenshot", str(screenshot.resolve())])
        run(*command, cwd=ROOT, env=dict(env, DATASTRATUM_STATE_DIR=str(state)), timeout=240)
        with sqlite3.connect(f"file:{state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
            events = journal.execute("SELECT count(*), count(DISTINCT session_id), "
                                     "count(*) FILTER (WHERE state='completed') FROM operation "
                                     "WHERE actor='desktop' AND action='sql'").fetchone()
            if events != (2, 1, 2):
                raise RuntimeError(f"Expected two reviewed statements on the original editor session, observed {events}.")
            if any("9007199254740993.0700" in line for line in journal.iterdump()):
                raise RuntimeError("A supplied parameter was retained in the activity journal.")
        print("Verified exact numeric, empty and NULL results, two explicit statements, and fresh editor inputs in the macOS package.")


def verify_mac_builder(executable, password, root, port, database, screenshot):
    run("docker", "exec", database, "createdb", "-U", "postgres", "ds_builder_fixture")
    setup = """
        CREATE TABLE public.customers (id bigint PRIMARY KEY, name text NOT NULL);
        CREATE TABLE public.orders (id bigint PRIMARY KEY, customer_id bigint REFERENCES public.customers,
                                    status text NOT NULL, total numeric(18,2) NOT NULL);
        INSERT INTO public.customers VALUES (16,'Customer 16'),(27,'Customer 27');
        INSERT INTO public.orders VALUES (1,16,'paid',14.01),(2,16,'paid',14.51),(3,16,'open',8.70),
                                         (4,27,'paid',9.90),(5,NULL,'paid',42.42);
        GRANT SELECT ON public.orders, public.customers TO ds_shell_reader;
    """
    run("docker", "exec", "-i", database, "psql", "-X", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "ds_builder_fixture",
        input=setup, capture_output=True, text=True)
    state = root / "mac-builder-state"
    env = dict(os.environ, PGHOST=DATABASE_HOST, PGHOSTADDR="127.0.0.1", PGPORT=port,
               PGUSER="ds_shell_reader", PGDATABASE="ds_builder_fixture", PGSSLROOTCERT=str(root / "ca.crt"),
               PGPASSWORD=password, DATASTRATUM_STATE_DIR=str(state))
    command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--builder"]
    if screenshot:
        command.extend(["--screenshot", str(screenshot.resolve())])
    run(*command, cwd=ROOT, env=env, timeout=240)
    with sqlite3.connect(f"file:{state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
        runs = journal.execute("SELECT state FROM operation WHERE actor='desktop' AND action='sql'").fetchall()
        if runs != [("completed",)]:
            raise RuntimeError(f"Expected a single explicitly run SQL statement across both drafts, observed {runs}.")
    print("Verified two independent SQL drafts, one explicit execution and exact paid totals in the packaged workbench.")


def verify_mac_table(executable, root, port, database, screenshot):
    password = secrets.token_hex(32)
    setup = f"""
        CREATE ROLE ds_table_writer LOGIN PASSWORD '{password}';
        CREATE TABLE public.customers (id bigint PRIMARY KEY, name text NOT NULL);
        CREATE TABLE public.orders (id bigint PRIMARY KEY, customer_id bigint REFERENCES public.customers,
            status text NOT NULL, total numeric(18,2), placed_at timestamptz);
        INSERT INTO public.customers VALUES (1044, 'Fixture customer');
        INSERT INTO public.orders SELECT n,1044,'open',68.81,'2024-01-01'::timestamptz + n * interval '1 second'
            FROM generate_series(1041,1240) n;
        CREATE SCHEMA ds_table_evidence;
        CREATE TABLE ds_table_evidence.row_event (
            seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, verb text NOT NULL,
            order_id bigint NOT NULL, before_status text NOT NULL, after_status text);
        CREATE FUNCTION ds_table_evidence.record_order() RETURNS trigger
            LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $fixture$
        BEGIN
            INSERT INTO ds_table_evidence.row_event(verb,order_id,before_status,after_status)
                VALUES (TG_OP,OLD.id,OLD.status,CASE WHEN TG_OP='UPDATE' THEN NEW.status END);
            RETURN NULL;
        END;
        $fixture$;
        REVOKE EXECUTE ON FUNCTION ds_table_evidence.record_order() FROM PUBLIC;
        CREATE TRIGGER record_committed_order AFTER UPDATE OR DELETE ON public.orders
            FOR EACH ROW EXECUTE FUNCTION ds_table_evidence.record_order();
        GRANT SELECT ON public.orders, public.customers TO ds_table_writer;
        GRANT INSERT, UPDATE, DELETE ON public.orders TO ds_table_writer;
    """
    run("docker", "exec", "-i", database, "psql", "-X", "-v", "ON_ERROR_STOP=1", "-U", "postgres",
        input=setup, capture_output=True, text=True)
    def observe(sql):
        return output("docker", "exec", database, "psql", "-XAt", "-v", "ON_ERROR_STOP=1",
                      "-U", "postgres", "-c", sql)

    if observe("SELECT count(*), count(*) FILTER (WHERE id=1041 AND status='open') FROM public.orders") != "200|1":
        raise RuntimeError("Expected 200 original orders, including the open order 1041.")
    state = root / "mac-table-state"
    env = dict(os.environ, PGHOST=DATABASE_HOST, PGHOSTADDR="127.0.0.1", PGPORT=port,
               PGUSER="ds_table_writer", PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"),
               PGPASSWORD=password, DATASTRATUM_STATE_DIR=str(state))
    command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--table"]
    if screenshot:
        command += ["--screenshot", str(screenshot.resolve())]
    run(*command, cwd=ROOT, env=env, timeout=180)
    found = observe("SELECT count(*), count(*) FILTER (WHERE id=1041), "
                    "count(*) FILTER (WHERE status='open') FROM public.orders")
    if found != "199|0|199":
        raise RuntimeError("The packaged table editor did not apply exactly the reviewed fixture deletion.")
    changes = observe("SELECT verb,order_id,before_status,coalesce(after_status,'<deleted>') "
                      "FROM ds_table_evidence.row_event ORDER BY seq").splitlines()
    if changes != ["UPDATE|1041|open|paid", "DELETE|1041|paid|<deleted>"]:
        raise RuntimeError(f"PostgreSQL observed unexpected committed order changes: {changes!r}")
    with sqlite3.connect(f"file:{state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
        terminals = journal.execute(
            "SELECT o.action,o.state,e.affected_rows,o.session_id,o.connection_id,o.revision FROM operation o "
            "JOIN event e ON o.id=e.operation_id AND e.state=o.state "
            "WHERE o.actor='desktop' AND o.action IN ('sql','table_apply') ORDER BY e.seq"
        ).fetchall()
        expected = [("sql", "completed", "1"), ("table_apply", "failed", None), ("table_apply", "completed", "1")]
        if [row[:3] for row in terminals] != expected:
            raise RuntimeError(f"The desktop journal recorded unexpected editing outcomes: {[row[:3] for row in terminals]!r}")
        writer, conflict, rebased = terminals
        if writer[3] == conflict[3] or conflict[3] != rebased[3] or len({row[4:] for row in terminals}) != 1:
            raise RuntimeError("Expected a separate SQL writer and two reviews in one Data session on the same target.")
    print("Packaged macOS Table Data detected a real concurrent update, rolled back the stale deletion, "
          "and committed the explicitly rebased deletion. PostgreSQL and the local journal confirmed both attempts.")


def verify_linux_deb(package, password, root, database, profile_ui=None, screenshot=None, estimate_screenshot=None,
                     history_screenshot=None, drafts_screenshot=None):
    def reader_tls_sessions(role):
        result = run("docker", "logs", database, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        return re.findall(rf"connection authorized: user={re.escape(role)} database=postgres [^\n]*"
                          r"SSL enabled \(protocol=(TLSv[0-9.]+),", result.stdout)

    # Snapshot the selected build before Docker mounts it. A later package build
    # can replace the original path while this smoke is running.
    snapshot = root / "desktop-amd64.deb"
    shutil.copyfile(package, snapshot)
    label = "org.datastratum.test=postgres-tls"
    network = output("docker", "network", "create", "--internal", "--label", label,
                     "datastratum-deb-tls-" + uuid.uuid4().hex)
    try:
        run("docker", "network", "connect", "--alias", DATABASE_HOST, network, database)
        try:
            docker = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64",
                "--user", "smoketest", "--network", network, "--label", label, "--shm-size=256m",
                "--mount", f"type=bind,src={snapshot},dst=/input/desktop.deb,readonly",
                "--mount", f"type=bind,src={root / 'ca.crt'},dst=/input/ca.crt,readonly",
                "--mount", f"type=bind,src={ROOT / 'apps/desktop/scripts/native-smoke.mjs'},"
                           "dst=/input/native-smoke.mjs,readonly",
                "--mount", f"type=bind,src={ROOT / 'infrastructure/linux-smoke/connected-deb.sh'},"
                           "dst=/input/connected-deb.sh,readonly",
                "--mount", f"type=bind,src={ROOT / 'infrastructure/linux-smoke/profile-ui.py'},"
                           "dst=/input/profile-ui.py,readonly",
                "-e", f"PGHOST={DATABASE_HOST}", "-e", "PGPORT=5432", "-e", "PGDATABASE=postgres",
                "-e", "PGSSLROOTCERT=/input/ca.crt"]

            def launch(mode, role, secret, expected):
                previous = len(reader_tls_sessions(role))
                capture = []
                if mode == "session" and (screenshot or estimate_screenshot or history_screenshot or drafts_screenshot):
                    directory = root / "linux-capture"
                    directory.mkdir()
                    directory.chmod(0o777)  # writable by the unprivileged guest inside this private temporary directory
                    capture = ["--mount", f"type=bind,src={directory},dst=/capture"]
                    if screenshot:
                        capture.extend(["-e", "DATASTRATUM_UI_SCREENSHOT=/capture/parameters.png"])
                    if estimate_screenshot:
                        capture.extend(["-e", "DATASTRATUM_ESTIMATE_SCREENSHOT=/capture/estimate.png"])
                    if history_screenshot:
                        capture.extend(["-e", "DATASTRATUM_HISTORY_SCREENSHOT=/capture/history.png"])
                    if drafts_screenshot:
                        capture.extend(["-e", "DATASTRATUM_DRAFTS_SCREENSHOT=/capture/drafts.png"])
                run(*docker, *capture, "-e", f"PGUSER={role}", "datastratum-linux-smoke-env:1.96.1-amd64",
                    "/bin/bash", "/input/connected-deb.sh", mode, input=secret + "\n", text=True, timeout=420)
                connections = reader_tls_sessions(role)[previous:]
                if len(connections) != expected:
                    raise RuntimeError(f"Expected {expected} PostgreSQL TLS session(s) for {mode}, observed {len(connections)}")
                noun = "connection" if len(connections) == 1 else "connections"
                print(f"The {mode} check made {len(connections)} PostgreSQL {noun} authenticated as {role} "
                      f"using {', '.join(sorted(set(connections)))}.", flush=True)
                if capture:
                    if screenshot:
                        shutil.copyfile(directory / "parameters.png", screenshot)
                    if estimate_screenshot:
                        shutil.copyfile(directory / "estimate.png", estimate_screenshot)
                    if history_screenshot:
                        shutil.copyfile(directory / "history.png", history_screenshot)
                    if drafts_screenshot:
                        shutil.copyfile(directory / "drafts.png", drafts_screenshot)

            launch("launcher", "ds_shell_reader", password, 1)
            if profile_ui in ("session", "both"):
                launch("session", "ds_shell_reader", password, 10)
            if profile_ui in ("device", "both"):
                device_secret = prepare_desktop_reader(database, device_keyring=True)
                launch("device", "ds_keyring_reader", device_secret, 5)
        finally:
            run("docker", "network", "disconnect", network, database)
    finally:
        run("docker", "network", "rm", network, stdout=subprocess.DEVNULL)


def bastion(image, network, public_key, port=""):
    return container("--network", network, "-p", f"127.0.0.1:{port}:2222",
                     "-e", "USER_NAME=dsfixture", "-e", "PASSWORD_ACCESS=false",
                     "-e", "SUDO_ACCESS=false", "-e", "PUBLIC_KEY_FILE=/run/secrets/client_pub",
                     "--mount", f"type=bind,src={public_key},dst=/run/secrets/client_pub,readonly",
                     "--mount", f"type=bind,src={ROOT / 'fixtures/network/forwarding.conf'},"
                                "dst=/config/sshd/sshd_config.d/10-fixture.conf,readonly", image)


def host_key(instance):
    # Read the pin through our Docker control plane before the first SSH connection.
    parts = wait_container(instance, "sh", "-ec", "nc -z 127.0.0.1 2222 && "
                           "cat /config/ssh_host_keys/ssh_host_ed25519_key.pub").split()
    if len(parts) < 2 or parts[0] != "ssh-ed25519":
        raise RuntimeError("Unexpected fixture bastion host key")
    return " ".join(parts[:2])


@contextmanager
def forward(ssh):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    with tempfile.TemporaryFile() as errors:
        tunnel = subprocess.Popen([*ssh, "-N", "-L", f"127.0.0.1:{port}:postgres-dev:5432",
                                   "dsfixture@127.0.0.1"], stdin=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL, stderr=errors)
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if tunnel.poll() is not None:
                    errors.seek(0)
                    raise RuntimeError(f"Fixture SSH tunnel exited: {errors.read().decode(errors='replace')}")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1) as client:
                        client.sendall(struct.pack("!II", 8, 80877103))
                        if client.recv(1) == b"S":
                            break
                except OSError:
                    pass
                time.sleep(0.1)
            else:
                raise RuntimeError("PostgreSQL did not offer TLS through the fixture tunnel")
            yield port
        finally:
            if tunnel.poll() is None:
                tunnel.terminate()
                try:
                    tunnel.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    tunnel.kill()
                    tunnel.wait()


@contextmanager
def isolated_agent(root, identity, env):
    # A distinct socket and foreground process keep the user's SSH agent untouched.
    address = str(root / "agent.sock")
    agent = subprocess.Popen(["ssh-agent", "-D", "-a", address], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    test_env = dict(env, SSH_AUTH_SOCK=address)
    try:
        deadline = time.monotonic() + 5
        while not Path(address).exists():
            if agent.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("Isolated SSH agent did not start")
            time.sleep(0.05)
        run("ssh-add", str(identity), env=test_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        yield test_env
    finally:
        agent.terminate()
        agent.wait(timeout=5)


def profile_test(name, env):
    run("cargo", "test", "--locked", "-p", "datastratum-desktop", "--bin", "datastratum-desktop",
        name, "--", "--ignored", "--exact", cwd=ROOT, env=env)


def verify_ssh(root, network, env, profiles=False):
    image = pinned_image("network", "bastion", "lscr.io/linuxserver/openssh-server")
    identity = root / "ssh_client"
    public_key = root / "ssh_client.pub"
    run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "datastratum-tls-fixture", "-f", identity)
    known_hosts = root / "known_hosts"
    with bastion(image, network, public_key) as original:
        port = published_port(original, 2222)
        trusted = host_key(original)
        known_hosts.write_text(f"[127.0.0.1]:{port} {trusted}\n", encoding="utf-8")
        ssh = ["ssh", "-F", os.devnull, "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes",
               "-o", "IdentityAgent=none", "-o", "StrictHostKeyChecking=yes", "-o", "UpdateHostKeys=no",
               "-o", "HostKeyAlgorithms=ssh-ed25519", "-o", "ExitOnForwardFailure=yes",
               "-o", "ConnectTimeout=5", "-o", f"UserKnownHostsFile={known_hosts}",
               "-o", f"GlobalKnownHostsFile={os.devnull}", "-i", str(identity), "-p", str(port)]
        bastion_ip = ipaddress.ip_address(output("docker", "inspect", "-f",
            "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", original))
        if profiles:
            with isolated_agent(root, identity, env) as test_env:
                profile_test("profile_fixture::saved_profile_through_pinned_ssh", dict(test_env,
                             DS_PROFILE_SSH_PORT=str(port), DS_PROFILE_TRUSTED_KEY=trusted,
                             DS_PROFILE_STATE=str(root / "profile-network")))
        with forward(ssh) as local_port:
            rust_test("validates_database_identity_through_the_pinned_bastion",
                      dict(env, DS_TLS_FIXTURE_TUNNEL_PORT=str(local_port),
                           DS_TLS_FIXTURE_BASTION_IP=str(bastion_ip)))

    # Present a fresh host identity at the same address. Keep the original trusted pin.
    with bastion(image, network, public_key, port) as replacement:
        if host_key(replacement) == trusted:
            raise RuntimeError("Replacement fixture unexpectedly reused the trusted host key")
        check = subprocess.run([*ssh, "dsfixture@127.0.0.1", "true"], capture_output=True,
                               text=True, encoding="utf-8", timeout=15, env=dict(os.environ, LC_ALL="C"))
        if check.returncode != 255 or "Host key verification failed" not in check.stderr:
            raise RuntimeError("SSH did not reject the replacement specifically for its host key")
        if profiles:
            profile_test("profile_fixture::replacement_bastion_blocks_saved_profile", dict(env,
                         DS_PROFILE_SSH_PORT=str(port), DS_PROFILE_STATE=str(root / "profile-network")))
    print("Strict OpenSSH rejected the replacement host at the original address.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ssh", action="store_true", help="also test TLS through a pinned, disposable SSH bastion")
    parser.add_argument("--ssh-backup", action="store_true", help="also run pg_dump through the pinned bastion with matching utilities installed")
    parser.add_argument("--profiles", action="store_true", help="also exercise durable native profiles and verified session lifecycle")
    parser.add_argument("--desktop", type=Path, help="also launch this product executable with a verified TLS reader")
    parser.add_argument("--mac-sql-ui", action="store_true",
                        help="drive the packaged macOS SQL workspace through Accessibility on the fixture connection")
    parser.add_argument("--mac-table-ui", action="store_true", help="exercise the packaged Data tab on disposable TLS tables")
    parser.add_argument("--mac-builder-ui", action="store_true", help="compose and run a query through the packaged macOS builder")
    parser.add_argument("--mac-parameters-ui", action="store_true", help="review and execute bound SQL through the packaged macOS inspector")
    parser.add_argument("--mac-estimate-ui", action="store_true", help="verify a selected bound plan, PostgreSQL metrics and prior results through the packaged Mac window")
    parser.add_argument("--mac-history-ui", action="store_true", help="verify opt-in history, a sanitized template and an unsent SQL draft in the packaged Mac window")
    parser.add_argument("--mac-drafts-ui", action="store_true", help="verify a temporary SQL editor and a fresh restart in the packaged Mac environment launcher")
    parser.add_argument("--mac-export-ui", action="store_true",
                        help="exercise packaged Save As, CSV/JSON/Parquet and cancellation (requires PyArrow)")
    parser.add_argument("--mac-screenshot", type=Path, help="capture the selected macOS workspace check")
    parser.add_argument("--linux-deb", type=Path,
                        help="also launch this amd64 DEB in the cached Debian desktop smoke image")
    parser.add_argument("--linux-scale-deb", type=Path,
                        help="exercise the million-order edit and export scenario through this packaged Debian app")
    parser.add_argument("--verified-tls-test", type=Path, help="Reuse a verified_tls test binary built for the source revision being checked")
    parser.add_argument("--scale-evidence", type=Path,
                        help="save the scale measurements and conflict screenshot in a new run subdirectory")
    parser.add_argument("--linux-profile-ui", nargs="?", const="both", choices=("session", "device", "both"),
                        help="with --linux-deb, drive the packaged GTK profile for session-only and/or persistent keyring storage")
    parser.add_argument("--linux-screenshot", type=Path, help="capture the Parameters review in the isolated Debian desktop")
    parser.add_argument("--linux-estimate-screenshot", type=Path, help="capture the estimated plan in the isolated Debian desktop")
    parser.add_argument("--linux-history-screenshot", type=Path, help="capture the history detail in the isolated Debian desktop")
    parser.add_argument("--linux-drafts-screenshot", type=Path, help="capture the restored private draft in the isolated Debian desktop")
    args = parser.parse_args()
    if args.scale_evidence and not args.linux_scale_deb:
        parser.error("--scale-evidence requires --linux-scale-deb")
    mac_checks = sum([args.mac_sql_ui, args.mac_table_ui, args.mac_export_ui, args.mac_builder_ui,
                      args.mac_parameters_ui, args.mac_estimate_ui, args.mac_history_ui, args.mac_drafts_ui])
    if mac_checks and (sys.platform != "darwin" or not args.desktop):
        parser.error("macOS UI checks require macOS and --desktop")
    if args.mac_screenshot and mac_checks != 1:
        parser.error("--mac-screenshot requires exactly one macOS UI check")
    if args.mac_export_ui:
        try:
            import pyarrow.parquet  # verify the independent reader before launching the packaged app
        except ImportError:
            parser.error("--mac-export-ui requires a Python interpreter with PyArrow and Parquet available")
        import mac_export_acceptance
    if args.linux_profile_ui and not args.linux_deb:
        parser.error("--linux-profile-ui requires --linux-deb")
    screenshots = [p for p in (args.linux_screenshot, args.linux_estimate_screenshot, args.linux_history_screenshot,
                               args.linux_drafts_screenshot) if p]
    for destination in screenshots:
        if destination and (args.linux_profile_ui not in ("session", "both") or destination.suffix.lower() != ".png"):
            parser.error("Linux screenshots require PNG paths and the session-only profile UI check")
    if len({p.resolve() for p in screenshots}) != len(screenshots):
        parser.error("Choose a separate PNG path for each requested screenshot")
    if args.ssh_backup and not (args.ssh and args.profiles):
        parser.error("--ssh-backup requires --ssh and --profiles")
    image = pinned_image("core", "postgres-dev", "postgres")
    with tempfile.TemporaryDirectory(prefix="datastratum-tls-") as work:
        root = Path(work)
        assets = root / "server"
        assets.mkdir()
        certificates(root, assets)
        password = secrets.token_urlsafe(32)
        (assets / "password").write_text(password + "\n", encoding="utf-8")
        (assets / "password").chmod(0o600)
        startup = """
set -eu
install -d -m 0700 -o postgres -g postgres /run/ds-tls
install -m 0600 -o postgres -g postgres /fixture/password /run/ds-tls/password
install -m 0600 -o postgres -g postgres /fixture/server.key /run/ds-tls/server.key
install -m 0644 -o postgres -g postgres /fixture/server.crt /run/ds-tls/server.crt
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/run/ds-tls/server.crt -c ssl_key_file=/run/ds-tls/server.key
"""
        if args.linux_deb or args.linux_scale_deb:
            # The local socket provisions the fixture. Every TCP login must negotiate TLS.
            (assets / "pg_hba.conf").write_text(
                "local all all trust\nhostssl all all all scram-sha-256\n", encoding="utf-8")
            startup = startup.rstrip() + " -c hba_file=/fixture/pg_hba.conf -c log_connections=on\n"
        name = "datastratum-tls-" + uuid.uuid4().hex
        network = output("docker", "network", "create", "--label", "org.datastratum.test=postgres-tls", name)
        try:
            with container("--network", network, "--network-alias", "postgres-dev", "--name", name,
                           "-p", "127.0.0.1::5432", "--mount", f"type=bind,src={assets},dst=/fixture,readonly",
                           "-e", "POSTGRES_PASSWORD_FILE=/run/ds-tls/password",
                           "--entrypoint", "sh", image, "-c", startup) as database:
                wait_container(database, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
                env = dict(os.environ, DS_TLS_FIXTURE_PORT=str(published_port(database, 5432)),
                           DS_TLS_FIXTURE_PASSWORD=password, DS_TLS_FIXTURE_NAME=DATABASE_HOST,
                           DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                           DS_TLS_FIXTURE_UNRELATED_CA=str(root / "unrelated.crt"))
                if args.verified_tls_test:
                    env["DS_VERIFIED_TLS_TEST"] = str(args.verified_tls_test.resolve(strict=True))
                rust_test("validates_server_identity_with_the_native_connector", env)
                if args.linux_scale_deb:
                    import linux_scale_acceptance
                    linux_scale_acceptance.verify(args.linux_scale_deb, root, database, network,
                                                  "postgres-dev", args.scale_evidence)
                if args.desktop or args.linux_deb or args.profiles:
                    reader_password = prepare_desktop_reader(database)
                    if args.ssh_backup:
                        run("docker", "exec", database, "psql", "-X", "-v", "ON_ERROR_STOP=1",
                            "-U", "postgres", "-c", "GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_shell_reader",
                            stdout=subprocess.DEVNULL)
                        env["DS_TLS_SSH_BACKUP"] = "1"
                    if args.profiles:
                        env["DS_PROFILE_READER_PASSWORD"] = reader_password
                        profile_test("profile_fixture::saved_direct_profile_connects_and_disconnects", env)
                        profile_test("workbench::history_tests::saved_profile_recovers_only_its_own_history_after_restart", env)
                        profile_test("workbench::draft_tests::private_drafts_survive_restart_without_replaying_the_editor", env)
                    if args.desktop:
                        verify_desktop(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"],
                                       args.mac_sql_ui, args.mac_screenshot, args.mac_parameters_ui)
                    if args.mac_table_ui:
                        verify_mac_table(args.desktop, root, env["DS_TLS_FIXTURE_PORT"], database, args.mac_screenshot)
                    if args.mac_builder_ui:
                        verify_mac_builder(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"], database,
                                           args.mac_screenshot)
                    if args.mac_estimate_ui:
                        import mac_estimate_acceptance
                        mac_estimate_acceptance.verify(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"],
                            database, args.mac_screenshot, run=run, repo=ROOT, host=DATABASE_HOST)
                    if args.mac_history_ui:
                        import mac_history_acceptance
                        mac_history_acceptance.verify(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"],
                            args.mac_screenshot, run=run, repo=ROOT, host=DATABASE_HOST)
                    if args.mac_drafts_ui:
                        import mac_drafts_acceptance
                        mac_drafts_acceptance.verify(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"],
                            args.mac_screenshot, run=run, repo=ROOT, host=DATABASE_HOST)
                    if args.mac_export_ui:
                        mac_export_acceptance.verify(args.desktop, reader_password, root, env["DS_TLS_FIXTURE_PORT"],
                            database, args.mac_screenshot, run=run, output=output, repo=ROOT, host=DATABASE_HOST)
                    if args.linux_deb:
                        verify_linux_deb(args.linux_deb, reader_password, root, database, args.linux_profile_ui,
                                         args.linux_screenshot, args.linux_estimate_screenshot, args.linux_history_screenshot,
                                         args.linux_drafts_screenshot)
                if args.ssh:
                    verify_ssh(root, network, env, args.profiles)
        finally:
            run("docker", "network", "rm", network, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
