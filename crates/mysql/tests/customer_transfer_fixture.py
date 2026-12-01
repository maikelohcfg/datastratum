"""Exercise the native transfer adapters with isolated TLS databases and an interrupted COMMIT."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from fixtures.customer_transfer import start, tls


def main():
    with tempfile.TemporaryDirectory(prefix="ds-transfer-adapters-") as d:
        temp = Path(d).resolve()
        with start(temp, linux=False) as fixture:
            secret = temp / "transfer.secret"
            secret.write_text(fixture.password)
            secret.chmod(0o600)
            fixture.source("UPDATE customers SET credit_limit=-9999999999999999.99999999, "
                           "name='東京 🍐', joined_at='2024-03-10 00:00:00.123456-05' WHERE id=1")
            env = {**os.environ, "DS_TRANSFER_TEST_DIR": str(temp),
                   "DS_TRANSFER_PG_PORT": str(tls.published_port(fixture.pg, 5432)),
                   "DS_TRANSFER_MY_PORT": str(tls.published_port(fixture.mysql, 3306)),
                   "DS_TRANSFER_SOURCE_OID": fixture.source("SELECT 'public.customers'::regclass::oid")}
            subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "datastratum-mysql",
                            "--test", "customer_transfer", "--", "--ignored", "--test-threads=1"],
                           check=True, cwd=ROOT, env=env)
            fixture.reconcile(temp, 100_000)


if __name__ == "__main__":
    main()
