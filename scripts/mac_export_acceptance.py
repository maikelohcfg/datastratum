"""Independent readback of the packaged macOS export workflow on a disposable TLS fixture."""
import csv
from datetime import datetime, timedelta, timezone
from decimal import Decimal
import json
import os
from pathlib import Path
import sqlite3
import tempfile


COLUMNS = ["bucket", "id", "amount", "captured", "note", "payload", "active"]
PREVIOUS = b"DataStratum fixture: previously selected file\n"


def read_files(directory, reference):
    import pyarrow as pa
    import pyarrow.csv as arrow_csv
    import pyarrow.parquet as pq

    def instant(value):
        return datetime.fromisoformat(value).astimezone(timezone.utc)

    def binary(value):
        return None if value is None else bytes.fromhex(value.removeprefix("\\x"))

    # The independent PostgreSQL query returns exact textual numerics, UTC instants and hexadecimal bytes.
    wanted = [(bucket, int(key), Decimal(amount), instant(captured), note, binary(payload), active)
              for bucket, key, amount, captured, note, payload, active in reference]
    filtered = [row for row in wanted if row[0] == "selected"]
    assert len(wanted) == 513 and len(filtered) == 171
    assert {row[4] for row in wanted} >= {None, "", 'quoted, "text"\r\nλ'}
    assert {row[5] for row in wanted} >= {None, b"", b"\x00\xff"}

    csv_path = directory / "export_records.csv"
    with csv_path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle)
        assert reader.fieldnames == COLUMNS
        csv_rows = list(reader)
    assert len(csv_rows) == len(wanted)
    # The standard reader decodes RFC-style quoting. Arrow also distinguishes an unquoted
    # NULL field from quoted empty text in the same bytes.
    arrow = arrow_csv.read_csv(csv_path,
        convert_options=arrow_csv.ConvertOptions(column_types={n: pa.string() for n in COLUMNS},
            null_values=[""], strings_can_be_null=True, quoted_strings_can_be_null=False),
        parse_options=arrow_csv.ParseOptions(newlines_in_values=True))
    assert arrow["note"].to_pylist() == [row[4] for row in wanted]
    assert arrow["payload"].to_pylist() == [None if row[5] is None else "\\x" + row[5].hex() for row in wanted]
    for row, (bucket, key, amount, captured, note, payload, active) in zip(csv_rows, wanted, strict=True):
        assert [row["bucket"], row["id"], row["amount"], instant(row["captured"]), row["note"],
                row["payload"], row["active"]] == [
                    bucket, str(key), str(amount), captured, note or "",
                    "" if payload is None else "\\x" + payload.hex(), "true" if active else "false"]

    encoded = json.loads((directory / "export_records-filtered.json").read_text("utf-8"))
    assert len(encoded) == len(filtered)
    for row, (bucket, key, amount, captured, note, payload, active) in zip(encoded, filtered, strict=True):
        assert list(row) == COLUMNS
        assert [row["bucket"], row["id"], row["amount"], instant(row["captured"]), row["note"],
                row["payload"], row["active"]] == [bucket, str(key), str(amount), captured, note,
                    None if payload is None else "\\x" + payload.hex(), active]

    parquet = pq.read_table(directory / "export_records.parquet")
    assert parquet.column_names == COLUMNS
    assert [f.type for f in parquet.schema] == [pa.string(), pa.int64(), pa.decimal128(30, 10),
        pa.timestamp("us", tz="UTC"), pa.string(), pa.binary(), pa.bool_()]
    assert [f.nullable for f in parquet.schema] == [False, False, False, False, True, True, False]
    assert [tuple(row[name] for name in COLUMNS) for row in parquet.to_pylist()] == wanted
    print(f"Independent CSV/JSON/PyArrow {pa.__version__} read back all 513 whole-table "
          "rows and 171 filtered rows with exact types and values.")


def verify(executable, password, root, port, database, screenshot, *, run, output, repo, host):
    setup = r"""
        CREATE TABLE public.export_records (
            bucket text NOT NULL, id bigint PRIMARY KEY, amount numeric(30,10) NOT NULL,
            captured timestamptz NOT NULL, note text, payload bytea, active boolean NOT NULL);
        INSERT INTO public.export_records SELECT
            CASE WHEN g % 3 = 0 THEN 'selected' ELSE 'other' END, 9007199254740993::bigint + g,
            123456789012345678.1234567890::numeric + g * 0.0000000001::numeric,
            '2024-11-03T05:30:00.123456Z'::timestamptz + g * interval '1 microsecond',
            CASE g % 4 WHEN 0 THEN NULL WHEN 1 THEN '' WHEN 2 THEN E'quoted, "text"\r\nλ' ELSE 'plain' END,
            CASE g % 3 WHEN 0 THEN NULL WHEN 1 THEN ''::bytea ELSE decode('00ff','hex') END,
            g % 2 = 0 FROM generate_series(1,513) AS g;
        -- The first preview page finishes immediately. The independent whole-view export reaches
        -- a known PostgreSQL wait so a short desktop job cannot publish before Cancel is exercised.
        CREATE VIEW public.export_wait AS SELECT n + CASE WHEN n=200 THEN length(pg_sleep(20)::text)
            ELSE 0 END AS sequence FROM generate_series(1,300) AS n;
        CREATE TABLE public.export_million(id bigint PRIMARY KEY, customer_id bigint NOT NULL,
            status text NOT NULL, placed_at timestamptz NOT NULL, total numeric(18,2) NOT NULL,
            row_version integer NOT NULL DEFAULT 1);
        -- Same six types and row formulas as the large development orders fixture.
        INSERT INTO public.export_million
            SELECT n, 1 + (n-1)%100000, (ARRAY['open','paid','shipped'])[1+n%3],
                timestamptz '2024-01-01T00:00:00Z' + n * interval '1 second',
                (SELECT SUM((1+(n+ln)%3) * (100+1+(n+ln)%10000))::numeric/100
                    FROM generate_series(1,3) ln), 1 FROM generate_series(1,1000000) n;
        ANALYZE public.export_million;
        GRANT SELECT ON public.export_records, public.export_wait, public.export_million TO ds_shell_reader;
    """
    run("docker", "exec", "-i", database, "psql", "-X", "-v", "ON_ERROR_STOP=1", "-U", "postgres",
        input=setup, capture_output=True, text=True)
    truth = json.loads(output("docker", "exec", database, "psql", "-XAt", "-v", "ON_ERROR_STOP=1",
        "-U", "postgres", "-c", """SELECT json_agg(json_build_array(bucket,id::text,amount::text,
            to_char(captured AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),note,
            encode(payload,'hex'),active) ORDER BY id) FROM public.export_records"""))
    directory = Path(tempfile.mkdtemp(prefix="exports-", dir=root)).resolve()
    marker = directory / ("folder-proof-" + directory.name)
    marker.mkdir()
    state = root / "mac-export-state"
    (directory / "export_wait.csv").write_bytes(PREVIOUS)
    env = dict(os.environ, PGHOST=host, PGHOSTADDR="127.0.0.1", PGPORT=port, PGUSER="ds_shell_reader",
               PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"), PGPASSWORD=password,
               DATASTRATUM_STATE_DIR=str(state), DATASTRATUM_EXPORT_TEST_DIRECTORY=str(directory))
    command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--export"]
    if screenshot:
        command.extend(["--screenshot", str(screenshot.resolve())])
    run(*command, cwd=repo, env=env, timeout=260)
    expected = {"export_records.csv": ("csv", 513), "export_records-filtered.json": ("json", 171),
                "export_records.parquet": ("parquet", 513), "export_wait.csv": ("csv", None),
                "export_million.csv": ("csv", 1_000_000)}
    assert {p.name for p in directory.iterdir()} == set(expected) | {marker.name} and not list(marker.iterdir())
    assert all((directory / name).is_file() and not (directory / name).is_symlink() for name in expected)
    assert (directory / "export_wait.csv").read_bytes() == PREVIOUS
    read_files(directory, truth)
    native_count = output("docker", "exec", database, "psql", "-XAt", "-U", "postgres", "-c",
                          "SELECT count(*),min(id),max(id) FROM public.export_million")
    assert native_count == "1000000|1|1000000"
    with (directory / "export_million.csv").open(encoding="utf-8", newline="") as handle:
        reader = csv.reader(handle)
        assert next(reader) == ["id", "customer_id", "status", "placed_at", "total", "row_version"]
        statuses = ["open", "paid", "shipped"]
        origin = datetime(2024, 1, 1, tzinfo=timezone.utc)
        count = 0
        for count, row in enumerate(reader, 1):
            cents = sum((1 + (count+ln)%3) * (101 + (count+ln)%10000) for ln in (1, 2, 3))
            assert row[:3] == [str(count), str(1+(count-1)%100000), statuses[count%3]]
            assert datetime.fromisoformat(row[3]) == origin + timedelta(seconds=count)
            assert row[4:] == [f"{cents//100}.{cents%100:02d}", "1"], f"Unexpected order {count}"
        assert count == 1_000_000
    with sqlite3.connect(f"file:{state / 'exports.sqlite'}?mode=ro", uri=True) as journal:
        runs = [json.loads(record)["job"] for (record,) in journal.execute("SELECT record FROM job ORDER BY started")]
    assert len(runs) == 5 and len({r["id"] for r in runs}) == 5
    assert len({r["sessionId"] for r in runs}) == 5 and all(
        r["sessionId"] and r["sessionId"] != r["sourceTabId"] and r["role"] == "ds_shell_reader" for r in runs)
    assert len({(r["connectionId"], r["connectionRevision"]) for r in runs}) == 1
    assert len({r["sourceTabId"] for r in runs if r["table"] == "export_records"}) == 1
    for record in runs:
        name = Path(record["destination"]).name
        path = directory / name
        assert Path(record["destination"]) == path
        fmt, count = expected.pop(name)
        assert record["format"] == fmt
        if count is None:
            assert record["phase"] == "cancelled" and record["table"] == "export_wait"
        else:
            assert record["phase"] == "published" and int(record["rows"]) == count
            assert int(record["bytes"]) == path.stat().st_size and path.stat().st_size > 0
            assert record["scope"] == ("bucket = ?" if fmt == "json" else "Entire table")
            print(f"Packaged {fmt.upper()}: {count} rows, {path.stat().st_size} file bytes, "
                  f"published in {int(record['elapsedMs'])} ms.")
    assert not expected
    print("Cancellation preserved the existing file and removed temporary output.")
