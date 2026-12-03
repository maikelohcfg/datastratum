"""Verify the multi-step assistant's catalog reads against a disposable PostgreSQL server."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql

with tempfile.TemporaryDirectory(prefix="ds-ai-explore-") as temp:
    root = Path(temp)
    with database_fixture(root, False) as (db, _):
        password = secrets.token_urlsafe(30)
        path = root / "login"
        path.touch(mode=0o600)
        path.write_text(password)
        sql(db, f"""
            CREATE ROLE ds_ai_meta NOLOGIN;
            CREATE ROLE explore_login LOGIN NOINHERIT PASSWORD '{password}';
            GRANT ds_ai_meta TO explore_login WITH INHERIT FALSE, SET TRUE;
            CREATE SCHEMA s; CREATE SCHEMA other; CREATE SCHEMA hidden; CREATE SCHEMA wide;
            GRANT USAGE ON SCHEMA s, other, wide TO ds_ai_meta, explore_login;

            CREATE TABLE s.a (id bigint PRIMARY KEY, code text NOT NULL, UNIQUE (id, code));
            CREATE TABLE s.b (a_id bigint NOT NULL REFERENCES s.a(id), note text);
            CREATE TABLE s.c (a_id bigint REFERENCES s.a(id));
            CREATE TABLE s.pair (a_id bigint, a_code text, FOREIGN KEY (a_id, a_code) REFERENCES s.a(id, code));
            CREATE TABLE s.payroll_2027_layoffs (a_id bigint REFERENCES s.a(id));
            GRANT REFERENCES (id, code) ON s.a TO ds_ai_meta;
            GRANT SELECT (id, code) ON s.a TO explore_login;
            GRANT REFERENCES (a_id) ON s.b, s.c, s.payroll_2027_layoffs TO ds_ai_meta;
            GRANT SELECT (a_id) ON s.b, s.c, s.payroll_2027_layoffs TO explore_login;
            GRANT REFERENCES (a_id, a_code) ON s.pair TO ds_ai_meta;
            GRANT SELECT (a_id, a_code) ON s.pair TO explore_login;

            -- No privileges for either role.
            CREATE TABLE s.secret (a_id bigint REFERENCES s.a(id));
            -- A schema neither role can use, and another schema both can use.
            CREATE TABLE hidden.audit (a_id bigint REFERENCES s.a(id));
            CREATE TABLE other.audit (a_id bigint REFERENCES s.a(id));
            GRANT REFERENCES (a_id) ON other.audit TO ds_ai_meta;
            GRANT SELECT (a_id) ON other.audit TO explore_login;
            -- Only one of the two roles holds a privilege.
            CREATE TABLE s.login_only (a_id bigint REFERENCES s.a(id));
            GRANT SELECT (a_id) ON s.login_only TO explore_login;
            CREATE TABLE s.meta_only (a_id bigint REFERENCES s.a(id));
            GRANT REFERENCES (a_id) ON s.meta_only TO ds_ai_meta;
            -- The metadata role must not be able to read data.
            CREATE TABLE s.readable (a_id bigint REFERENCES s.a(id));
            GRANT SELECT, REFERENCES ON s.readable TO ds_ai_meta;
            GRANT SELECT ON s.readable TO explore_login;
            -- Listed, but the key column itself is not granted to the metadata role.
            CREATE TABLE s.partial (a_id bigint REFERENCES s.a(id), x integer);
            GRANT REFERENCES (x) ON s.partial TO ds_ai_meta;
            GRANT SELECT (a_id, x) ON s.partial TO explore_login;
            -- Listed, but its key is not validated.
            CREATE TABLE s.pending (a_id bigint);
            ALTER TABLE s.pending ADD CONSTRAINT pending_a_id_fkey FOREIGN KEY (a_id) REFERENCES s.a(id) NOT VALID;
            GRANT REFERENCES (a_id) ON s.pending TO ds_ai_meta;
            GRANT SELECT (a_id) ON s.pending TO explore_login;
            CREATE VIEW s.v AS SELECT id FROM s.a;
            GRANT REFERENCES (id) ON s.v TO ds_ai_meta;
            GRANT SELECT (id) ON s.v TO explore_login;

            DO $$ BEGIN FOR n IN 1..260 LOOP
                EXECUTE format('CREATE TABLE wide.%I (id bigint)', 't' || lpad(n::text, 3, '0'));
                EXECUTE format('GRANT REFERENCES (id) ON wide.%I TO ds_ai_meta', 't' || lpad(n::text, 3, '0'));
                EXECUTE format('GRANT SELECT (id) ON wide.%I TO explore_login', 't' || lpad(n::text, 3, '0'));
            END LOOP; END $$;
        """)
        print("PostgreSQL", sql(db, "SHOW server_version"), flush=True)
        subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "datastratum-postgres",
                        "--test", "ai_explore", "--", "--ignored", "--exact", "tables_and_keys_stay_within_the_grant"],
                       cwd=ROOT, check=True, env=dict(os.environ, DS_AI_EXPLORE_ROOT=temp,
                       DS_AI_EXPLORE_PORT=str(tls.published_port(db, 5432))))
