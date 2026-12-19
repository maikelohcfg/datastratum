"""Write a large synthetic CSV for the PostgreSQL file import.

Twenty million rows with the header `id,amount,note` by default: a bigint key,
a numeric(20,2) amount and a short text note, about 40 bytes a row. The rows
are deterministic. `--fail-last` repeats the first key in the last row, so the
load fails on its final row. Run from the repository root:

    python3 scripts/fixtures/big/import_file.py /path/to/big.csv
    python3 scripts/fixtures/big/import_file.py /path/to/fail.csv --fail-last

`--rows N` overrides the row count. The file is about 800 MB; check free
disk space first and remove the file when you are done. It never goes in the
repository.
"""

import argparse
import time
from pathlib import Path

DEFAULT_ROWS = 20_000_000
BATCH = 100_000


def write(path: Path, rows: int, fail_last: bool) -> None:
    started = time.monotonic()
    with path.open("w", encoding="utf-8", newline="") as out:
        out.write("id,amount,note\n")
        for start in range(1, rows + 1, BATCH):
            end = min(start + BATCH, rows + 1)
            lines = []
            for n in range(start, end):
                key = 1 if fail_last and n == rows else n
                lines.append(f"{key},{n // 100}.{n % 100:02d},note {n % 997}\n")
            out.write("".join(lines))
    size = path.stat().st_size
    print(f"wrote {rows} rows, {size} bytes in {time.monotonic() - started:.1f} s")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("path", type=Path)
    parser.add_argument("--rows", type=int, default=DEFAULT_ROWS)
    parser.add_argument("--fail-last", action="store_true")
    args = parser.parse_args()
    if args.rows < 1:
        parser.error("--rows must be positive")
    write(args.path, args.rows, args.fail_last)


if __name__ == "__main__":
    main()
