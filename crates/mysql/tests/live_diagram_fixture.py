"""Prove diagram catalog reads and guarded DDL on disposable TLS databases."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import fixtures.mysql_profile as profile  # noqa: E402


def check(engine, image):
    artifact_dir = ROOT / "target"
    artifact_dir.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ds-live-diagram-", dir=artifact_dir) as work:
        with profile.start(Path(work), engine, image=image) as fixture:
            db = profile.DATABASE
            statements = [
                f"GRANT ALL PRIVILEGES ON {db}.* TO '{profile.USER}'@'%'",
                f"CREATE TABLE {db}.diagram_parent (b BIGINT NOT NULL, a BIGINT NOT NULL, PRIMARY KEY(a,b))",
                f"CREATE TABLE {db}.diagram_child (v BIGINT, u BIGINT, CONSTRAINT fixture_pairs "
                f"FOREIGN KEY(v,u) REFERENCES {db}.diagram_parent(a,b))",
                f"CREATE TABLE {db}.diagram_another (v BIGINT, u BIGINT)",
                f"CREATE TABLE {db}.diagram_isolated (n VARCHAR(37))",
            ]
            statements.extend(f"CREATE TABLE {db}.diagram_number_{n:03}(v INTEGER)" for n in range(129))
            fixture._admin(";\n".join(statements))
            subprocess.run(
                ["cargo", "test", "--locked", "-p", "datastratum-mysql", "--test", "live_diagram",
                 "--", "--ignored", "--nocapture"],
                cwd=ROOT, check=True,
                env=dict(os.environ, DS_DIAGRAM_FIXTURE_ROOT=work,
                         DS_DIAGRAM_FIXTURE_ENGINE=engine, DS_DIAGRAM_FIXTURE_PORT=str(fixture.port)),
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=profile.IMAGES)
    parser.add_argument("--image", help="Override the pinned default with an explicit image digest")
    args = parser.parse_args()
    check(args.engine, args.image)
