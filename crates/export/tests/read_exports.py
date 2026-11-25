"""Independent reader for the synthetic Rust integration-test exports."""
import csv
import json
import sys
from datetime import datetime, timezone
from decimal import Decimal
from pathlib import Path

import pyarrow as pa
import pyarrow.csv as arrow_csv
import pyarrow.parquet as parquet

directory = Path(sys.argv[1])
names = ["id", "customer_id", "status", "placed_at", "total", "row_version", 'note, "α"', "binary", "wide"]
fields = [
    pa.int64(), pa.int64(), pa.string(), pa.timestamp("us", tz="UTC"),
    pa.decimal128(18, 2), pa.int32(), pa.string(), pa.binary(), pa.decimal128(38, 18),
]
expected_ids = [2**63-1, -(2**63), 0]
expected_times = [
    datetime(2024, 11, 3, 5, 30, 0, 123456, tzinfo=timezone.utc),
    datetime(1969, 12, 31, 23, 59, 59, 999999, tzinfo=timezone.utc),
    datetime(1970, 1, 1, tzinfo=timezone.utc),
]
expected_amounts = [Decimal("9999999999999999.99"), Decimal("-0.10"), Decimal("0.00")]
expected_wide = [
    Decimal("99999999999999999999.999999999999999999"),
    Decimal("-12345678901234567890.000000000000000010"), Decimal("0.000000000000000000"),
]

typed = parquet.read_table(directory / "records.parquet")
assert typed.column_names == names
assert [field.type for field in typed.schema] == fields
assert [field.nullable for field in typed.schema] == [False] * 6 + [True, True, False]
assert typed["id"].to_pylist() == expected_ids
assert typed["customer_id"].to_pylist() == [9007199254740993] * 3
assert typed["total"].to_pylist() == expected_amounts
assert typed["wide"].to_pylist() == expected_wide
assert typed["placed_at"].to_pylist() == expected_times
assert typed["binary"].to_pylist() == [b"\x00\xff", None, b""]
assert typed[names[6]].to_pylist() == [None, "", "🧪\ttext"]
assert typed["status"].to_pylist() == ["sent", "", 'a,\r\n"b"']
assert parquet.read_table(directory / "empty.parquet").schema == typed.schema
assert parquet.read_table(directory / "empty.parquet").num_rows == 0

csv_types = dict(zip(names, fields))
csv_types["binary"] = pa.string()
options = arrow_csv.ConvertOptions(column_types=csv_types, strings_can_be_null=True,
                                  quoted_strings_can_be_null=False, null_values=[""])
csv_table = arrow_csv.read_csv(directory / "records.csv", convert_options=options,
                              parse_options=arrow_csv.ParseOptions(newlines_in_values=True))
for name in names:
    if name != "binary":
        assert csv_table[name].to_pylist() == typed[name].to_pylist(), name
assert csv_table["binary"].to_pylist() == [r"\x00ff", None, "\\x"]
with (directory / "empty.csv").open(encoding="utf-8", newline="") as empty:
    assert list(csv.reader(empty)) == [names]

records = json.loads((directory / "records.json").read_text("utf-8"))
assert [int(row["id"]) for row in records] == expected_ids
assert [row["customer_id"] for row in records] == ["9007199254740993"] * 3
assert [row["total"] for row in records] == [str(n) for n in expected_amounts]
assert [Decimal(row["wide"]) for row in records] == expected_wide
assert [datetime.fromisoformat(row["placed_at"].replace("Z", "+00:00")) for row in records] == expected_times
assert [row["row_version"] for row in records] == [2**31-1, -(2**31), 0]
assert [row[names[6]] for row in records] == [None, "", "🧪\ttext"]
assert (directory / "empty.json").read_bytes() == b"[]"
print(f"PyArrow {pa.__version__} verified typed Parquet, CSV casts, JSON values and empty files")
