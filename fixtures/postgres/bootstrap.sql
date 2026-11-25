-- Executed by the PostgreSQL image only when initializing a new volume.
\set reader_password `cat /run/secrets/reader`
\set writer_password `cat /run/secrets/writer`
\getenv target DS_TARGET
BEGIN;
REVOKE ALL ON DATABASE datastratum_fixture FROM PUBLIC;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
CREATE ROLE ds_reader LOGIN PASSWORD :'reader_password';
CREATE ROLE ds_writer LOGIN PASSWORD :'writer_password';
ALTER ROLE ds_reader SET default_transaction_read_only = on;
GRANT CONNECT ON DATABASE datastratum_fixture TO ds_reader, ds_writer;
GRANT USAGE ON SCHEMA public TO ds_reader, ds_writer;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO ds_reader;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO ds_writer;
CREATE SCHEMA ds_fixture_control;
CREATE TABLE ds_fixture_control.identity (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    target text NOT NULL CHECK (target IN ('development', 'staging')),
    size text CHECK (size IN ('small', 'medium', 'large'))
);
INSERT INTO ds_fixture_control.identity(target) VALUES (:'target');
COMMIT;
