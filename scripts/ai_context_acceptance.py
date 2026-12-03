"""Verify two native disclosure decisions with disposable TLS PostgreSQL and a loopback provider."""

import argparse
import hashlib
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time

from ai_context_provider_fixture import ProviderFixture
from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql
from private_fixture_acceptance import seed, source_hash, SOURCE_MARKER

COMMENT = "unshared-column-comment-469d"


def seed_ai(db):
    password = seed(db)
    sql(db, f"""
        CREATE ROLE ds_ai_meta NOLOGIN;
        GRANT USAGE ON SCHEMA public TO ds_ai_meta;
        GRANT REFERENCES(id,customer_id,placed_at) ON public.orders TO ds_ai_meta;
        GRANT ds_ai_meta TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
        CREATE SCHEMA reports;
        CREATE TABLE reports.orders (archived_key uuid NOT NULL);
        GRANT USAGE ON SCHEMA reports TO ds_shell_reader, ds_ai_meta;
        GRANT SELECT (archived_key) ON reports.orders TO ds_shell_reader;
        GRANT REFERENCES (archived_key) ON reports.orders TO ds_ai_meta;
        COMMENT ON COLUMN public.orders.customer_id IS '{COMMENT}';
    """)
    can_read = sql(db, "SELECT has_any_column_privilege('ds_ai_meta','public.orders','SELECT')")
    assert can_read == "f"
    return password


@contextmanager
def provider(upstream, db, root):
    def revoke():
        sql(db, "REVOKE REFERENCES (placed_at) ON public.orders FROM ds_ai_meta")
    def pause():
        (root / "received-slow").touch()
        end = time.monotonic() + 15
        while not (root / "stopped-slow").exists() and time.monotonic() < end:
            time.sleep(0.025)
    with ProviderFixture(upstream=upstream, revoke=revoke, pause=pause) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        stop = threading.Event()

        def observe_fixture():
            # An isolated PostgreSQL server and one active saved profile let us identify
            # the Explorer backend independently of the desktop's native state.
            explorer = None
            query = """SELECT pid, query_start FROM pg_stat_activity
                       WHERE usename='ds_shell_reader' AND backend_type='client backend'
                       ORDER BY backend_start, pid LIMIT 1"""
            for name, stmt in [("explorer-before", query), ("explorer-after", query),
                               ("revoke", "REVOKE REFERENCES (placed_at) ON public.orders FROM ds_ai_meta"),
                               ("restore", "GRANT REFERENCES (placed_at) ON public.orders TO ds_ai_meta")]:
                while not (root / (name + "-requested")).exists():
                    if stop.wait(0.02):
                        return
                result = sql(db, stmt)
                if name == "explorer-before":
                    assert result and "|" in result
                    explorer = result
                if name == "explorer-after":
                    assert result == explorer, "The AI turn issued SQL on, or retired, the Explorer backend"
                (root / (name + "-observed")).touch()
        acl = threading.Thread(target=observe_fixture, daemon=True)
        if not upstream:
            acl.start()
        try:
            yield server
        finally:
            stop.set()
            if not upstream:
                acl.join()
            server.shutdown()
            worker.join()


def run(upstream, model):
    case = "ai_context_integration::saved_profile_two_disclosures"
    with tempfile.TemporaryDirectory(prefix="ds-ai-turn-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _), provider(upstream, db, root) as observer:
            password = seed_ai(db)
            before = source_hash(db)
            env = dict(os.environ, DS_AI_ACCEPTANCE_ROOT=str(root), DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)), DS_PROFILE_READER_PASSWORD=password,
                       DATASTRATUM_AI_LOCAL_ENDPOINT=f"http://127.0.0.1:{observer.server_port}",
                       DATASTRATUM_AI_LOCAL_MODEL=model)
            for name in ("DATASTRATUM_AI_REMOTE_MODEL", "DATASTRATUM_AI_REMOTE_ENDPOINT", "DATASTRATUM_AI_REMOTE_BEARER", "DS_AI_SCRIPTED"):
                env.pop(name, None)
            if not upstream:
                env["DS_AI_SCRIPTED"] = "1"
            result = subprocess.run(
                ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures",
                 case, "--", "--ignored", "--exact"], cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE)
            print(result.stdout, end="", flush=True)
            result.check_returncode()
            assert "1 passed" in result.stdout
            draft = json.loads((root / "draft-outcome.json").read_text())
            reviewed = [name for name in ("first", "second", "draft-first", "draft-second")
                        if (root / f"{name}-reviewed.json").exists()]
            # The scripted run adds a draft turn, a refused write draft and an explain turn at two requests
            # each, and a draft answered without the metadata read at one. A real model may skip the read too.
            # The scripted run also sends one request that the provider refuses with HTTP 429.
            assert len(observer.chat) == (len(reviewed) if upstream else 17)
            assert reviewed[:3] == ["first", "second", "draft-first"]
            for name, sent in zip(reviewed, observer.chat):
                assert (root / f"{name}-reviewed.json").read_bytes() == sent
            system = json.loads(observer.chat[2])["messages"][0]["content"]
            assert "write one PostgreSQL SELECT statement" in system
            assert system != json.loads(observer.chat[0])["messages"][0]["content"]
            if not upstream:
                assert draft["phase"] == "completed" and draft["sqlDraft"].startswith('SELECT "id"')
                assert "tools" not in json.loads(observer.chat[3]) or not json.loads(observer.chat[3])["tools"]
            for sent in observer.chat:
                assert all(marker.encode() not in sent for marker in (COMMENT, SOURCE_MARKER, password))
            assert all(m["role"] != "tool" for m in json.loads(observer.chat[0])["messages"])
            tool = json.loads(json.loads(observer.chat[1])["messages"][-1]["content"])
            assert [c["name"] for c in tool["columns"]] == ["id", "customer_id", "placed_at"]
            assert before == source_hash(db)
            state = root / "state"
            with sqlite3.connect((state / "activity.sqlite").as_uri()+"?mode=ro", uri=True) as journal:
                events = {r[0] for r in journal.execute("SELECT event FROM ai_turn_event")}
                assert {"first_authorized", "tool_authorized", "metadata_authorized", "completed"} <= events
                # The draft turn leaves the same receipts as any reviewed turn, and no others.
                drafted = [r[0] for r in journal.execute(
                    "SELECT event FROM ai_turn_event WHERE turn_id=? ORDER BY seq", (draft["turnId"],))]
                if not upstream:
                    assert drafted == ["first_reviewed", "first_authorized", "first_dispatched", "tool_requested",
                                       "tool_authorized", "metadata_reviewed", "metadata_authorized",
                                       "metadata_dispatched", "completed"], drafted
                print("Draft turn activity: " + ", ".join(drafted) + ".")
                endpoint = f"http://127.0.0.1:{observer.server_port}/api/chat"
                digest = hashlib.sha256(endpoint.encode() + b"\0" + model.encode()).digest()
                recipients = journal.execute(
                    "SELECT DISTINCT local_only_endpoint,endpoint_model_digest FROM ai_turn_recipient").fetchall()
                assert recipients == [(1, digest)]
                assert not journal.execute(
                    "SELECT 1 FROM ai_turn_event LEFT JOIN ai_turn_recipient USING(turn_id) "
                    "WHERE endpoint_model_digest IS NULL LIMIT 1").fetchone()
            for file in state.rglob("*"):
                if file.is_file():
                    assert all(x.encode() not in file.read_bytes() for x in
                               [password, COMMENT, SOURCE_MARKER, "Explain their native types", "assistant\",\"content"])
            stream = json.loads((root / "stream-outcome.json").read_text())
            print(f"Explain answer streamed to the window in {stream['fragments']} fragments. "
                  f"Usage reported: {json.dumps(stream['usage'])}. Rate limit reported: {json.dumps(stream['rateLimit'])}.")
            print(f"Draft turn: {draft['phase']}. "
                  + (f"Statement offered to an SQL editor ({len(draft['sqlDraft'].encode())} bytes): {draft['sqlDraft']!r}. "
                     if draft["sqlDraft"] else f"No statement offered. Reply: {draft['message']!r}. ")
                  + "Draft bodies reviewed and received: "
                  + ", ".join(str(len(observer.chat[i])) for i in range(2, len(reviewed))) + " UTF-8 bytes.")
            print(f"PostgreSQL {sql(db, 'SHOW server_version')}. "
                  f"Reviewed and received bodies matched at {len(observer.chat[0])} and {len(observer.chat[1])} UTF-8 bytes. "
                  f"{len(observer.chat)} total chat requests. Both source tables retained their original rows. "
                  f"Provider: {model} ({'real local inference' if upstream else 'scripted loopback fixture'}).")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ollama", help="Disposable loopback Ollama base URL for real inference")
    parser.add_argument("--model", default="fixture-tools")
    opts = parser.parse_args()
    run(opts.ollama, opts.model)
