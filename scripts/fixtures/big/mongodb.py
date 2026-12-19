#!/usr/bin/env python3
"""Create or remove the large MongoDB browsing fixture in this checkout's fixture server.

Database `datastratum_big` gets four collections of 10 million narrow documents each:
`numeric_key` (Int64 _id), `uuid_key` (UUID _id in a scattered order), `composite_key`
(embedded {tenant, seq} _id) and `no_key` (server ObjectId _id). Every seventh `note` is
null and every eleventh is missing. Rows are generated inside the server with an
aggregation, so nothing large crosses the client.

    python3 scripts/fixtures/big/mongodb.py create [--rows N]
    python3 scripts/fixtures/big/mongodb.py remove

Start the fixture first: python3 scripts/fixtures/manage.py up --profile nosql
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import manage  # noqa: E402

SCRIPT = r"""
const admin = db.getSiblingDB("admin");
require("assert").strictEqual(admin.auth("ds_fixture", require("fs").readFileSync("/run/secrets/password", "utf8").trim()).ok, 1);
const big = db.getSiblingDB("datastratum_big");
if (action === "remove") { big.dropDatabase(); print("removed"); quit(0); }
if (big.getCollectionNames().length) throw new Error("datastratum_big already exists. Remove it first.");
const block = 10000;
const blocks = Math.ceil(rows / block);
big.seed.insertMany(Array.from({length: blocks}, (_, a) => ({a})));
const pad = (expr, width) => ({$let: {vars: {s: {$concat: ["0".repeat(width), {$toString: expr}]}},
  in: {$substrCP: ["$$s", {$subtract: [{$strLenCP: "$$s"}, width]}, width]}}});
const shape = {
  label: {$concat: ["row-", pad("$i", 12)]},
  amount: {$divide: [{$toDecimal: {$mod: ["$i", 100000]}}, {$toDecimal: 100}]},
  created: {$add: [new Date("2020-01-01T00:00:00Z"), {$multiply: [{$mod: ["$i", 157680000]}, 1000]}]},
  flag: {$eq: [{$mod: ["$i", 3]}, 0]},
  note: {$switch: {branches: [
    {case: {$eq: [{$mod: ["$i", 7]}, 0]}, then: null},
    {case: {$eq: [{$mod: ["$i", 11]}, 0]}, then: "$$REMOVE"}],
    default: {$concat: ["n", {$toString: {$mod: ["$i", 997]}}]}}},
};
const base = [
  {$project: {_id: 0, a: 1, b: {$range: [0, block]}}},
  {$unwind: "$b"},
  {$project: {i: {$toLong: {$add: [{$multiply: ["$a", block]}, "$b", 1]}}}},
  {$match: {$expr: {$lte: ["$i", rows]}}},
];
const ids = {
  numeric_key: "$i",
  uuid_key: {$convert: {input: {$concat: [
      pad({$mod: [{$multiply: ["$i", 2654435761]}, 100000000]}, 8), "-0000-4000-8000-", pad("$i", 12)]},
    to: {type: "binData", subtype: 4}, format: "uuid"}},
  composite_key: {tenant: {$toInt: {$mod: ["$i", 1000]}}, seq: {$toLong: {$floor: {$divide: ["$i", 1000]}}}},
  no_key: null,
};
for (const [name, id] of Object.entries(ids)) {
  const started = Date.now();
  const fields = id === null ? shape : {_id: id, ...shape};
  big.seed.aggregate([...base, {$project: {_id: id === null ? 0 : 1, ...fields}}, {$out: name}],
    {allowDiskUse: true});
  print(name, big[name].estimatedDocumentCount(), Math.round((Date.now() - started) / 1000) + " s");
}
big.seed.drop();
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("action", choices=["create", "remove"])
    parser.add_argument("--rows", type=int, default=10_000_000)
    args = parser.parse_args()
    if args.rows < 1:
        sys.exit("--rows must be positive.")
    source = f"const action = {json.dumps(args.action)}; const rows = {args.rows};\n" + SCRIPT
    manage.compose("exec", "-T", "mongo", "mongosh", "--quiet", "--norc", "--file", "/dev/stdin", stdin=source)


if __name__ == "__main__":
    main()
