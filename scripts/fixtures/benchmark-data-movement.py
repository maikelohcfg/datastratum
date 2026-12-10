#!/usr/bin/env python3
"""Run the native desktop Insert missing benchmark on a disposable loopback fixture.

Build once with `cargo test --locked -p datastratum-desktop --bin datastratum-desktop
--no-run` and pass the test executable printed by Cargo. For PostgreSQL, provide
PGDATABASE, PGUSER and PGPASSWORD for the owner of the plain loopback fixture.
For SQL Server, provide
DS_SQLSERVER_FIXTURE_USER, DS_SQLSERVER_FIXTURE_PASSWORD_FILE and
DS_SQLSERVER_FIXTURE_CA_FILE for the driver fixture's database owner.

Example with a running project fixture and its exported credentials:
    python3 scripts/fixtures/benchmark-data-movement.py postgres <container> <test-binary>

The command after the container may be a wrapper that passes its arguments to
the test binary. The script creates and drops two uniquely named fixture schemas.
SQL Server uses VARBINARY for the same payload bytes because the desktop does
not offer a verified lossless conversion for non-Unicode VARCHAR columns.
"""

import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import time
from uuid import uuid4


TEST = "data_movement::performance_fixture::reviewed_64_table_insert_missing"
TABLES = tuple(f"scale_{number:02}" for number in range(1, 66))
LARGE_TABLE_ROWS = 16_384
LARGE_PAYLOAD_BYTES = 4_096
LOCAL_EDIT = "local edit surviving an existing source key"
DESTINATION_ONLY = "local row with no matching source key"


def command(args, *, env=None, data=None):
    return subprocess.run(
        args, input=data, text=True, capture_output=True, env=env, check=True, timeout=180,
    ).stdout.strip()


class Fixture:
    def __init__(self, engine, container):
        self.engine = engine
        self.env = os.environ.copy()
        prefix = f"ds_movement_{uuid4().hex[:12]}"
        self.source = f"{prefix}_src"
        self.destination = f"{prefix}_dst"
        self.env.update(
            DS_MOVEMENT_BENCHMARK_ENGINE=engine,
            DS_MOVEMENT_BENCHMARK_SOURCE=self.source,
            DS_MOVEMENT_BENCHMARK_DESTINATION=self.destination,
        )
        ports = json.loads(command([
            "docker", "inspect", "--format", "{{json .NetworkSettings.Ports}}", container,
        ]))
        port = ports.get("5432/tcp" if engine == "postgres" else "1433/tcp")
        if not port or len(port) != 1 or port[0]["HostIp"] != "127.0.0.1":
            raise ValueError("Use the Docker fixture's single IPv4 loopback port")

        if engine == "postgres":
            host = self.env.setdefault("PGHOST", "127.0.0.1")
            if host not in ("localhost", "127.0.0.1"):
                raise ValueError("Use the disposable PostgreSQL fixture on loopback")
            self.env["PGPORT"] = port[0]["HostPort"]
            self.database = self.env["PGDATABASE"]
            self.client = [
                "docker", "exec", "-i", "-e", "PGPASSWORD", container,
                "psql", "-XqAt", "-F", "|", "-v", "ON_ERROR_STOP=1", "-w",
                "-h", "127.0.0.1", "-U", self.env["PGUSER"], "-d", self.database,
            ]
        else:
            self.env["DS_SQLSERVER_FIXTURE_PORT"] = port[0]["HostPort"]
            self.env["SQLCMDPASSWORD"] = Path(
                self.env["DS_SQLSERVER_FIXTURE_PASSWORD_FILE"]
            ).read_text().rstrip("\r\n")
            self.database = "datastratum_driver_fixture"
            self.client = [
                "docker", "exec", "-i", "-e", "SQLCMDPASSWORD", container,
                "/opt/mssql-tools18/bin/sqlcmd", "-C", "-b", "-l", "5", "-h", "-1", "-W", "-s", "|",
                "-S", "localhost", "-U", self.env["DS_SQLSERVER_FIXTURE_USER"],
                "-d", self.database,
            ]

    def sql(self, statements):
        if self.engine == "sqlserver":
            statements = "SET NOCOUNT ON; SET XACT_ABORT ON;\n" + statements + "\nGO"
        try:
            return command(self.client, env=self.env, data=statements + "\n")
        except subprocess.CalledProcessError as error:
            raise RuntimeError(f"Fixture SQL failed\n{error.stderr or error.stdout}") from error

    def transaction(self, statements):
        self.sql("BEGIN TRANSACTION;\n" + ";\n".join(statements) + ";\nCOMMIT;")

    def seed(self):
        schemas = (self.source, self.destination)
        payload_type = "VARCHAR(4096)" if self.engine == "postgres" else "VARBINARY(4096)"
        if self.engine == "postgres":
            statements = [f"CREATE SCHEMA {schema}" for schema in schemas]
        else:
            statements = [f"EXEC(N'CREATE SCHEMA {schema} AUTHORIZATION dbo')" for schema in schemas]
        for number, table in enumerate(TABLES, 1):
            statements.extend(
                f"CREATE TABLE {schema}.{table} (id BIGINT PRIMARY KEY, payload {payload_type} NOT NULL)"
                for schema in schemas
            )
            source = f"{self.source}.{table}"
            if number != 1:
                payload = self.payload_value(f"'{number:q>32}'")
                statements.append(f"INSERT INTO {source} VALUES (1,{payload})")
            elif self.engine == "postgres":
                statements.append(
                    f"INSERT INTO {source} SELECT id,LPAD(id::text,8,'0') || REPEAT('q',4088) "
                    f"FROM generate_series(1,{LARGE_TABLE_ROWS}) AS id"
                )
            else:
                payload = self.payload_value("RIGHT('00000000' + CONVERT(varchar(8),@id),8) + REPLICATE('q',4088)")
                statements.append(
                    f"DECLARE @id bigint=1; WHILE @id<={LARGE_TABLE_ROWS} BEGIN "
                    f"INSERT INTO {source} VALUES (@id,{payload}); SET @id=@id+1; END"
                )
        self.transaction(statements)

    def prepare_repeat(self):
        edited = self.payload_value(f"'{LOCAL_EDIT}'")
        local = self.payload_value(f"'{DESTINATION_ONLY}'")
        new = self.payload_value(
            f"'{LARGE_TABLE_ROWS + 1:08}' {self.concat} {self.repeat_function}('q',4088)"
        )
        self.transaction([
            f"UPDATE {self.destination}.scale_01 SET payload={edited} WHERE id=2",
            f"INSERT INTO {self.destination}.scale_01 VALUES (-1,{local})",
            f"INSERT INTO {self.source}.scale_01 VALUES ({LARGE_TABLE_ROWS + 1},{new})",
        ])

    @property
    def concat(self):
        return "||" if self.engine == "postgres" else "+"

    @property
    def repeat_function(self):
        return "REPEAT" if self.engine == "postgres" else "REPLICATE"

    def payload_value(self, sql_text):
        return sql_text if self.engine == "postgres" else f"CONVERT(VARBINARY(4096),{sql_text})"

    def bytes(self, value):
        return f"convert_to({value},'UTF8')" if self.engine == "postgres" else value

    def length(self, text):
        return f"OCTET_LENGTH({text})" if self.engine == "postgres" else f"DATALENGTH({text})"

    def identical(self, first, second):
        return f"{self.length(first)}={self.length(second)} AND {self.bytes(first)}={self.bytes(second)}"

    def independent_readback(self, case):
        statements = []
        expected = []
        for number, table in enumerate(TABLES, 1):
            source = f"{self.source}.{table}"
            destination = f"{self.destination}.{table}"
            same = self.identical("s.payload", "d.payload")
            edited = self.identical("d.payload", self.payload_value(f"'{LOCAL_EDIT}'"))
            local = self.identical("d.payload", self.payload_value(f"'{DESTINATION_ONLY}'"))
            join_order = "OPTION (MERGE JOIN, MAXDOP 1)" if self.engine == "sqlserver" else ""
            statements.append(f"""
                SELECT {number},COUNT(s.id),COUNT(d.id),COALESCE(SUM({self.length('s.payload')}),0),
                  COUNT(CASE WHEN {same} THEN 1 END),
                  COUNT(CASE WHEN s.id=2 AND {edited} THEN 1 END),
                  COUNT(CASE WHEN s.id IS NULL AND d.id=-1 AND {local} THEN 1 END)
                FROM {source} s FULL OUTER JOIN {destination} d ON d.id=s.id
                {join_order}
            """)
            if number == 1:
                sources = LARGE_TABLE_ROWS + (case == "repeat")
                destinations, matching, edits, local_rows = {
                    "seed": (0, 0, 0, 0),
                    "initial": (LARGE_TABLE_ROWS, LARGE_TABLE_ROWS, 0, 0),
                    "repeat": (sources + 1, sources - 1, 1, 1),
                }[case]
                expected.append((number, sources, destinations, sources * LARGE_PAYLOAD_BYTES,
                                 matching, edits, local_rows))
            else:
                copied = int(number < len(TABLES) and case != "seed")
                expected.append((number, 1, copied, 32, copied, 0, 0))

        start = time.perf_counter()
        result = self.sql(";\n".join(statements) + ";")
        elapsed = time.perf_counter() - start
        actual = [tuple(map(int, line.split("|"))) for line in result.splitlines()]
        if actual != expected:
            raise AssertionError(f"Unexpected independent {case} readback\n{actual}\nExpected\n{expected}")
        selected = actual[:-1]
        print(json.dumps({
            "case": case,
            "independent_sql_seconds": elapsed,
            "source_tables": len(selected),
            "source_rows": sum(row[1] for row in selected),
            "source_payload_bytes": sum(row[3] for row in selected),
            "destination_rows": sum(row[2] for row in selected),
            "matching_payloads": sum(row[4] for row in selected),
            "preserved_duplicate_edits": sum(row[5] for row in selected),
            "preserved_destination_only_rows": sum(row[6] for row in selected),
            "unselected_table_rows": actual[-1][2],
        }), flush=True)

    def run(self, native, case):
        env = {**self.env, "DS_MOVEMENT_BENCHMARK_CASE": case}
        env.pop("SQLCMDPASSWORD", None)
        subprocess.run(
            [*native, TEST, "--exact", "--ignored", "--nocapture", "--test-threads=1"],
            env=env, check=True, timeout=1200,
        )

    def cleanup(self):
        if self.engine == "postgres":
            statements = [f"DROP SCHEMA {schema} CASCADE" for schema in (self.source, self.destination)]
        else:
            statements = []
            for schema in (self.source, self.destination):
                statements.extend(f"DROP TABLE {schema}.{table}" for table in TABLES)
                statements.append(f"DROP SCHEMA {schema}")
        self.transaction(statements)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("engine", choices=("postgres", "sqlserver"))
    parser.add_argument("container", help="Running project-owned Docker fixture container")
    parser.add_argument("native", nargs=argparse.REMAINDER, help="Desktop test binary or execution wrapper")
    args = parser.parse_args()
    if not args.native:
        parser.error("Provide the built desktop test binary or a wrapper")
    fixture = Fixture(args.engine, args.container)
    version_query = ("SHOW server_version;" if args.engine == "postgres"
                     else "SELECT CONVERT(varchar(100),SERVERPROPERTY('ProductVersion'));")
    print(json.dumps({
        "os": platform.system(), "architecture": platform.machine(), "engine": args.engine,
        "version": fixture.sql(version_query),
        "transport": "verified TLS" if args.engine == "sqlserver" else "plaintext loopback",
        "payload_type": "VARBINARY(4096)" if args.engine == "sqlserver" else "VARCHAR(4096)",
    }), flush=True)
    fixture.seed()
    try:
        fixture.independent_readback("seed")
        fixture.run(args.native, "initial")
        fixture.independent_readback("initial")
        fixture.prepare_repeat()
        fixture.run(args.native, "repeat")
        fixture.independent_readback("repeat")
    finally:
        fixture.cleanup()


if __name__ == "__main__":
    main()
