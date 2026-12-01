"""Drive the real Tauri transfer commands against isolated, verified-TLS PostgreSQL and MySQL."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
from fixtures.customer_transfer import start
from postgres_desktop_fixture import tls


def main():
    with tempfile.TemporaryDirectory(prefix="datastratum-transfer-ipc-") as directory:
        root = Path(directory).resolve()
        with start(root, linux=False, size=2007) as fixture:
            for table in ("earlier_drift", "source_drift"):
                fixture.target(f"USE datastratum_fixture; CREATE TABLE {table} LIKE customers; "
                               f"GRANT SELECT, INSERT ON datastratum_fixture.{table} TO 'ds_transfer'@'%'")
            settings = dict(os.environ, DS_TRANSFER_TEST_DIR=str(root),
                            DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                            DS_TLS_FIXTURE_PORT=str(tls.published_port(fixture.pg, 5432)),
                            DS_MYSQL_FIXTURE_PORT=str(tls.published_port(fixture.mysql, 3306)),
                            DS_TRANSFER_FIXTURE_PASSWORD=fixture.password)
            command = ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features",
                       "fixtures", "live_transfer_resume_reconciles_only_verified_chunks", "--", "--ignored", "--nocapture"]
            with subprocess.Popen(command, env=settings, cwd=ROOT) as child:
                try:
                    until = time.monotonic() + 450
                    while child.poll() is None and not (root / "writer").exists():
                        if time.monotonic() >= until:
                            raise TimeoutError("The native transfer did not reach the commit barrier")
                        time.sleep(.1)
                    if child.poll() is None:
                        writer = int((root / "writer").read_text())
                        assert fixture.target("SELECT COUNT(*) FROM information_schema.processlist "
                                              f"WHERE ID={writer} AND USER='ds_transfer' AND DB='datastratum_fixture'") == "1"
                        fixture.target(f"KILL CONNECTION {writer}")
                        (root / "killed").touch()
                    for label in ("earlier", "source"):
                        while child.poll() is None and not (root / (label + "-ready")).exists():
                            if time.monotonic() >= until:
                                raise TimeoutError("The native transfer missed its evidence barrier")
                            time.sleep(.05)
                        if child.poll() is not None:
                            break
                        if label == "earlier":
                            fixture.target("UPDATE datastratum_fixture.earlier_drift SET name='Changed independently' WHERE id=1")
                        else:
                            fixture.source("UPDATE customers SET name=name||' fixture-change' WHERE id=2007")
                            fixture.target("UPDATE datastratum_fixture.source_drift SET notes=REPEAT('x',2048) WHERE id BETWEEN 1001 AND 2000")
                        (root / (label + "-done")).touch()
                    if child.wait(timeout=120):
                        raise RuntimeError("The native transfer regression failed")
                finally:
                    if child.poll() is None:
                        child.terminate()
            fixture.source("UPDATE customers SET name=left(name,length(name)-15) WHERE id=2007 AND right(name,15)=' fixture-change'")
            fixture.reconcile(root, 2007)


if __name__ == "__main__":
    main()
