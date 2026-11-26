"""Independent checks for the packaged desktop's million-order fixture."""

from contextlib import closing, nullcontext
import csv
from datetime import datetime, timedelta
import hashlib
import json
import os
from pathlib import Path
import sqlite3


ORDER_COUNT = 1_000_000
COLUMNS = ["id", "customer_id", "status", "placed_at", "total", "row_version"]
STATUSES = ("open", "paid", "shipped")
ORIGIN_UTC = datetime(2024, 1, 1)
MAX_RECORD_BYTES = 512


def _check_order(order, row, refunded):
    if order > ORDER_COUNT or len(row) != len(COLUMNS):
        raise ValueError(f"Unexpected CSV shape at order {order}")
    cents = sum((1 + (order + line) % 3) * (101 + (order + line) % 10_000)
                for line in (1, 2, 3))
    placed = ORIGIN_UTC + timedelta(seconds=order)
    status = "refunded" if order in refunded else STATUSES[order % 3]
    expected = [
        str(order), str(1 + (order - 1) % 100_000), status,
        placed.isoformat(timespec="microseconds") + "Z",
        f"{cents // 100}.{cents % 100:02d}", "1",
    ]
    if row != expected:
        wrong = [column for column, actual, wanted in zip(COLUMNS, row, expected) if actual != wanted]
        raise ValueError(f"Order {order} disagrees with its expected snapshot in {', '.join(wrong)}")


def _read_orders(stream, *, extent=None, refunded=(), digest=None):
    count = size = 0
    while extent is None or size < extent:
        limit = MAX_RECORD_BYTES + 1
        if extent is not None:
            limit = min(limit, extent - size)
        raw = stream.readline(limit)
        if not raw:
            break
        if len(raw) > MAX_RECORD_BYTES:
            raise ValueError("An orders CSV record exceeded the fixture's 512-byte read bound")
        if not raw.endswith(b"\r\n"):
            if extent is not None and not raw.endswith(b"\n"):
                break  # The observed file length cuts through the writer's last record.
            raise ValueError("Expected a CRLF-terminated orders CSV record")
        row = next(csv.reader([raw.decode("utf-8")], strict=True))
        if size == 0:
            if row != COLUMNS:
                raise ValueError("Expected the six ordered columns of the large orders fixture")
        else:
            count += 1
            _check_order(count, row, refunded)
        size += len(raw)
        if digest is not None:
            digest.update(raw)
    return {"rows": count, "bytes": size}


def partial_csv_progress(path_or_stream):
    """Count the complete CRLF records and their bytes in the replacement's committed snapshot.

    A caller may retain its own file handle across unlink. Rewind it for each observation
    and cap this pass at its initial descriptor size, even while the writer appends.
    """
    handle = (nullcontext(path_or_stream) if hasattr(path_or_stream, "readline")
              else Path(path_or_stream).open("rb"))
    with handle as stream:
        stream.seek(0)
        return _read_orders(stream, extent=os.fstat(stream.fileno()).st_size, refunded=(1, 2, 999_995))


def verify_csv(path):
    """Check every field in snapshot order, hashing the same bytes as they are read."""
    path = Path(path)
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        progress = _read_orders(stream, digest=digest)
    if progress["rows"] != ORDER_COUNT:
        raise ValueError(f"Expected {ORDER_COUNT} orders in the CSV, found {progress['rows']}")
    if any(path.parent.glob(".datastratum-*.partial")):
        raise ValueError("A temporary export file remained after cancellation")
    return {**progress, "sha256": digest.hexdigest()}


def _journal(directory, filename):
    uri = (Path(directory) / filename).resolve().as_uri()
    return closing(sqlite3.connect(uri + "?mode=ro", uri=True))


def verify_activity(state_dir):
    """Check export file receipts and compare their time window to native Data activity."""
    with _journal(state_dir, "exports.sqlite") as exports:
        rows = exports.execute("SELECT id, active, record FROM job ORDER BY started, id LIMIT 3").fetchall()
    if len(rows) != 2:
        raise ValueError("Expected exactly two export jobs")
    published, cancelled = [json.loads(row[2]) for row in rows]
    first, second = published["job"], cancelled["job"]
    if (first["phase"], second["phase"]) != ("published", "cancelled"):
        raise ValueError("Expected the first export to publish and its replacement to be cancelled")
    for (job_id, active, _), job in zip(rows, (first, second)):
        scope = (job["format"], job["database"], job["schema"], job["table"], job["role"], job["scope"])
        if active != 0 or job["id"] != job_id or scope != (
                "csv", "ds_scale", "public", "orders", "ds_scale_writer", "Entire table"):
            raise ValueError("An export journal entry did not match the requested whole orders CSV")
    binding = ("connectionId", "connectionRevision", "sourceTabId", "destination")
    if any(first[key] != second[key] for key in binding) or first["destination"] != "/capture/orders.csv":
        raise ValueError("The two exports did not retain the same target, Data tab, and chosen file")
    sessions = {first["sourceTabId"], first["sessionId"], second["sessionId"]}
    if len(sessions) != 3 or not all(sessions):
        raise ValueError("Expected a Data tab and two independent export sessions")

    proof = published["proof"]
    size = int(first["bytes"])
    if (int(first["rows"]) != ORDER_COUNT or size <= 0 or proof["stamp"]["length"] != size
            or len(proof["digest"]) != 32):
        raise ValueError("The native publication receipt did not confirm the complete CSV")
    if (published["destination"]["original"] is not None or cancelled["proof"] is not None
            or cancelled["destination"]["original"] != proof["stamp"]):
        raise ValueError("The cancelled job did not select the exact existing file from the first export")
    start = first["startedAtMs"]
    finish = start + first["elapsedMs"]
    if finish > second["startedAtMs"]:
        raise ValueError("The replacement job started before the first publication was confirmed")

    with _journal(state_dir, "activity.sqlite") as activity:
        attempts = activity.execute("""
            SELECT o.id, o.state, e.affected_rows, o.session_id, o.connection_id, o.revision, e.timestamp_ms
            FROM operation o LEFT JOIN event e ON o.id = e.operation_id AND o.state = e.state
            WHERE o.actor = 'desktop' AND o.action = 'table_apply'
            ORDER BY e.seq LIMIT 3
        """).fetchall()
        if [a[1:3] for a in attempts] != [("failed", None), ("completed", "2")]:
            raise ValueError("Expected one failed reviewed batch followed by a confirmed two-row commit")
        owner = (first["sourceTabId"], first["connectionId"], first["connectionRevision"])
        if attempts[0][0] == attempts[1][0] or any(a[3:6] != owner for a in attempts):
            raise ValueError("Both reviews must have distinct operation IDs on the exporting Data tab")
        if not all(start <= a[6] <= finish for a in attempts):
            raise ValueError("Both reviewed edits must reach their terminal states during the export")
        source_reads, other_tabs = activity.execute("""
            SELECT count(CASE WHEN o.session_id = :source THEN 1 END),
                   count(DISTINCT CASE WHEN o.session_id != :source THEN o.session_id END)
            FROM operation o JOIN event e ON o.id = e.operation_id AND o.state = e.state
            WHERE o.actor = 'desktop' AND o.action = 'table_browse' AND o.state = 'completed'
              AND o.connection_id = :connection AND o.revision = :revision
              AND e.timestamp_ms BETWEEN :start AND :finish
        """, {"source": owner[0], "connection": owner[1], "revision": owner[2],
              "start": start, "finish": finish}).fetchone()
    if source_reads < 1 or other_tabs < 1:
        raise ValueError("Expected completed reads on the source and related Data tabs during the export")
    return {
        "publishedRows": int(first["rows"]), "publishedBytes": size,
        "publishedSha256": bytes(proof["digest"]).hex(), "publishedElapsedMs": first["elapsedMs"],
        "cancelledCheckpointRows": int(second["rows"]),
        "cancelledCheckpointBytes": int(second["bytes"]) if second["bytes"] is not None else None,
        "cancelledJobElapsedMs": second["elapsedMs"],
        "exportSessions": 2, "sourceReadsDuringExport": source_reads, "otherDataTabsReadDuringExport": other_tabs,
        "applyOutcomes": [a[1] for a in attempts], "committedRows": int(attempts[1][2]),
    }
