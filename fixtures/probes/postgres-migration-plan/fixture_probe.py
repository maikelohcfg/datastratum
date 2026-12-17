"""Replay the migration review against isolated PostgreSQL, then check the offline fixture."""

import argparse
import hashlib
import json
from pathlib import Path
from runpy import run_path
import subprocess

HERE = Path(__file__).resolve().parent
prior = run_path(str(HERE.parent / "postgres-schema-comparison/fixture_probe.py"))
observe = prior["observe"]
reference = (
    prior["REFERENCE"].replace("packing_slot text", "packing_slot smallint")
    + """
CREATE INDEX "Packing slot lookup" ON dispatch."Order Lines" (packing_slot);
"""
)
qualified = '"dispatch"."Order Lines"'
statements = [
    f'ALTER TABLE ONLY {qualified}\n  ADD COLUMN "packing_slot" pg_catalog.int2;',
    f'CREATE INDEX "Packing slot lookup"\n  ON {qualified} USING btree ("packing_slot");',
    f'ALTER TABLE ONLY {qualified}\n  ALTER COLUMN "quantity" SET DEFAULT 1;',
]
batch = "BEGIN;\n\n" + "\n\n".join(statements) + "\n\nCOMMIT;"
locks = """
SELECT string_agg(mode, ',' ORDER BY mode)
FROM pg_locks WHERE pid=pg_backend_pid() AND granted
AND relation='dispatch."Order Lines"'::regclass;
"""


def digest(value):
    data = json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


def collect():
    rows = ["SELECT version();", "CREATE ROLE ds_reader; CREATE ROLE ds_limited;"]
    for db in ("orders_dev", "orders_staging"):
        rows.extend(
            [
                f"CREATE DATABASE {db};\n\\connect {db}",
                prior["BASE"],
                reference,
                observe("ds_reader"),
            ]
        )
    rows.extend(
        [
            prior["DRIFT"],
            observe("ds_reader"),
            observe("ds_limited"),
            'ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 7;',
            observe("ds_reader"),
            'ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 2;',
            """INSERT INTO dispatch.orders VALUES (1);
        INSERT INTO dispatch."Order Lines" ("Order ID","Line No") VALUES (1,1);""",
            # The reference's index cannot be created on this target before its missing column.
            f"""DO $probe$ BEGIN BEGIN {statements[1]} RAISE EXCEPTION 'wrong order unexpectedly worked';
        EXCEPTION WHEN undefined_column THEN NULL; END; END $probe$;""",
            # Check each operation's table lock independently. Leave the original stage intact.
            "BEGIN;",
            statements[0],
            locks,
            "COMMIT;",
            "BEGIN;",
            statements[1],
            locks,
            "ROLLBACK;",
            'ALTER TABLE ONLY dispatch."Order Lines" DROP COLUMN packing_slot;',
            "BEGIN;",
            statements[2],
            locks,
            "ROLLBACK;",
            batch.replace("COMMIT;", "ROLLBACK;"),
            observe("ds_reader"),
            batch,
            observe("ds_reader"),
            """INSERT INTO dispatch."Order Lines" ("Order ID","Line No") VALUES (1,2);
        SELECT json_agg(json_build_array("Line No",quantity,packing_slot) ORDER BY "Line No")
        FROM dispatch."Order Lines";""",
        ]
    )
    launch = (
        "initdb -D /work/db --auth=trust --no-locale >/dev/null && "
        'pg_ctl -D /work/db -l /work/log -o "-k /work -c listen_addresses=" -w start >/dev/null && '
        "exec psql -X -h /work -U postgres -v ON_ERROR_STOP=1 -qAt"
    )
    proc = subprocess.run(
        [
            "docker",
            "run",
            "--pull=never",
            "--rm",
            "-i",
            "--network",
            "none",
            "--user",
            "postgres",
            "--tmpfs",
            "/work:rw,mode=1777",
            "postgres:16.16-bookworm",
            "bash",
            "-ec",
            launch,
        ],
        input="\n".join(rows),
        capture_output=True,
        text=True,
    )
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    (
        version,
        dev,
        same,
        stage,
        limited,
        newer,
        add_lock,
        index_lock,
        default_lock,
        rollback,
        after,
        values,
    ) = proc.stdout.splitlines()
    assert "AccessExclusiveLock" in add_lock.split(",")
    assert "ShareLock" in index_lock.split(",")
    assert "AccessExclusiveLock" in default_lock.split(",")
    assert json.loads(values) == [[1, 2, None], [2, 1, None]]
    captures = [json.loads(row) for row in (dev, same, stage, limited, newer)]
    assert captures[0] == captures[1]
    assert json.loads(rollback) == captures[2]
    return version, captures, json.loads(after)


def differences(ref, target):
    diffs = {}
    aa, bb = ({t["name"]: t for t in side["tables"]} for side in (ref, target))
    for name in sorted(aa.keys() | bb.keys()):
        if name not in aa or name not in bb:
            diffs[name, "table", name] = [aa.get(name), bb.get(name)]
            continue
        for group in ("columns", "keys", "indexes"):
            a, b = (
                {row[0]: row[1:] for row in table[name][group]} for table in (aa, bb)
            )
            for member in sorted(a.keys() | b.keys()):
                if a.get(member) != b.get(member):
                    diffs[name, group, member] = [a.get(member), b.get(member)]
    return diffs


def pack(captures, after):
    dev, same, stage, limited, newer = captures
    diffs = differences(dev, stage)
    resolved = [
        ("Order Lines", "columns", "packing_slot"),
        ("Order Lines", "indexes", "Packing slot lookup"),
        ("Order Lines", "columns", "quantity"),
    ]
    omissions = [
        ("Order Lines", "indexes", "Line price lookup"),
        ("shipments", "keys", "shipments_order_id_line_no_fkey"),
        ("Order Lines", "columns", "tracking_note"),
        ("delivery_zones", "table", "delivery_zones"),
        ("package_tags", "table", "package_tags"),
    ]
    assert set(diffs) == set(resolved + omissions)
    assert differences(dev, after) == {key: diffs[key] for key in omissions}
    assert diffs[resolved[0]] == [["smallint", True, None], None]
    assert diffs[resolved[1]] == [
        [
            'CREATE INDEX "Packing slot lookup" ON dispatch."Order Lines" USING btree (packing_slot)'
        ],
        None,
    ]
    assert diffs[resolved[2]] == [["integer", False, "1"], ["integer", False, "2"]]
    assert differences(dev, newer)[resolved[2]][1][-1] == "7"
    assert limited["coverage"] == "Limited" and len(limited["tables"]) == 1
    limited_fk = next(k for k in limited["tables"][0]["keys"] if k[1] == "Foreign key")
    assert limited_fk[2] is None

    def evidence(key):
        return dict(table=key[0], section=key[1], name=key[2], sides=diffs[key])

    traces = [
        ("ref", dev, "Development", "orders_dev", "ds_reader", 5, 5, "16:10"),
        ("same", same, "Staging", "orders_staging", "ds_reader", 3, 2, "16:12"),
        ("target", stage, "Staging", "orders_staging", "ds_reader", 3, 3, "16:18"),
        ("limited", limited, "Staging", "orders_staging", "ds_limited", 3, 1, "16:22"),
        ("newer", newer, "Staging", "orders_staging", "ds_reader", 3, 4, "16:27"),
        ("deferred", after, "Staging", "orders_staging", "ds_reader", 3, 5, "16:40"),
    ]
    receipts = {
        key: dict(
            label=label,
            db=db,
            schema=data["schema"],
            role=role,
            revision=revision,
            connectionId="local-orders-" + label.lower(),
            number=number,
            time=time,
            receiptId=f"synthetic-{key}-{number}",
            fingerprint=digest(data),
            coverage=data["coverage"],
        )
        for key, data, label, db, role, revision, number, time in traces
    }
    return dict(
        captures=receipts,
        steps=[
            dict(**evidence(key), sql=sql)
            for key, sql in zip(resolved, statements, strict=True)
        ],
        omissions=[evidence(key) for key in omissions],
        fullSql=batch,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true")
    args = parser.parse_args()
    version, captures, after = collect()
    fixture = (
        "const migrationExample = "
        + json.dumps(pack(captures, after), ensure_ascii=False, indent=2)
        + ";\n"
    )
    path = HERE / "fixture.js"
    if args.refresh:
        path.write_text(fixture)
    assert path.read_text() == fixture
    print(version)
    print(
        "Three statements resolved three of eight observed differences. All five omissions persisted."
    )
    print(
        "Reversed dependency, per-step locks, prior rollback, recapture, old/new row defaults and restricted capture verified."
    )


if __name__ == "__main__":
    main()
