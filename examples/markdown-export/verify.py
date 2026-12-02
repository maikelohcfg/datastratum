"""Build a standalone Go plugin and export a real immutable PostgreSQL result via desktop IPC."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT=Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/'scripts'))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql

with tempfile.TemporaryDirectory(prefix='datastratum-plugin-check-') as tmp:
    root=Path(tmp); package=root/'markdown.dsplugin'
    subprocess.run([sys.executable,str(Path(__file__).with_name('package.py')),str(package)],check=True)
    with database_fixture(root,False) as (db,_):
        password=secrets.token_hex(32)
        sql(db,f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
        sql(db,"""CREATE TABLE public.plugin_example(id int PRIMARY KEY, amount numeric(24,4), label text, payload bytea);
            INSERT INTO public.plugin_example VALUES(1,9007199254740993.0100,'a|b',decode('00ff','hex')),(2,NULL,'',decode('','hex'));
            GRANT SELECT ON public.plugin_example TO ds_shell_reader;
            ALTER ROLE ds_shell_reader SET default_transaction_read_only=on;
            ALTER ROLE ds_shell_reader SET log_statement='all';""")
        result=subprocess.run(['cargo','test','--offline','--locked','-p','datastratum-desktop','--features','fixtures','plugins::tests::installed_formatter_exports_a_real_reviewed_query_page','--','--ignored','--exact'],cwd=ROOT,env=dict(os.environ,DS_LOCAL_FORMATTER=str(package),DS_TLS_FIXTURE_PORT=str(tls.published_port(db,5432)),DS_TLS_FIXTURE_CA=str(root/'ca.crt'),DS_PROFILE_READER_PASSWORD=password),stdout=subprocess.PIPE,text=True)
        print(result.stdout,end='');result.check_returncode()
        assert '1 passed' in result.stdout
        logs=subprocess.run(['docker','logs',db],check=True,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True).stdout
        assert logs.count('SELECT amount, label, payload FROM public.plugin_example ORDER BY id')==1
        print('PostgreSQL',sql(db,'SHOW server_version'),'executed one query. Its two retained rows produced the exact Markdown file.')
