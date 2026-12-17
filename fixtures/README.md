# DataStratum development fixtures

These fixtures run version-pinned databases under Docker Compose and generate small local database and exchange files. Every published port binds to loopback. Each checkout gets its own Compose project name, volumes and randomly generated credentials under `fixtures/.local/`. The default ports are listed below. Keep this private directory out of commits, backups intended for sharing, and screenshots.

## Start a PostgreSQL workstation

Use Python 3, Docker with Compose supporting `up --wait`, and free local ports. Run commands at the repository root. On Windows, `py -3` can launch the Python scripts.

```sh
python3 scripts/fixtures/manage.py init
python3 scripts/fixtures/manage.py up --profile core
python3 scripts/fixtures/manage.py seed --size small
python3 scripts/fixtures/manage.py verify --size small
python3 scripts/fixtures/manage.py exec --target development --role reader -- psql -X -c "SELECT id, total FROM public.orders ORDER BY id LIMIT 3"
```

The final command uses a locally installed PostgreSQL client. The first four use the clients in the images. `exec` supplies `PGHOST`, `PGPORT`, `PGDATABASE`, `PGUSER` and `PGPASSWORD` to the specified local process. Applications that use libpq-compatible environment variables can exercise either target with any of the three roles.

Use `init --port dev=25432 --port staging=25433` on first initialization to choose other ports. See `PORTS` in the fixture manager for all available names. Repeated initialization preserves existing credentials and ports. Keeping the private directory with this checkout keeps the credentials matched to its volumes.

| Profile | Services | Host ports by default |
|---|---|---|
| `core` | PostgreSQL development and staging | 15432, 15433 |
| `relational` | Core plus MySQL and MariaDB | 13306, 13307 for the extra services |
| `nosql` | MongoDB, Redis and Valkey | 27028, 16379, 16380 |
| `full` | Core, MySQL, MariaDB, MongoDB, Redis and Valkey | Same as above |
| `sqlserver-x64` | Optional SQL Server Developer on a supported x64 Docker engine | 11433 |
| `network` | SSH bastion, Toxiproxy API and PostgreSQL proxy | 12222, 18474, 15434 |
| `ai` | Optional local Ollama service | 11435 |

Use `up --profile full`, then `seed --profile full --size small` and `verify --profile full --size small` for the combined container suite. The individual `relational` and `nosql` profiles support the same commands. Compose profiles can run alongside one another.

## PostgreSQL seed

Both servers use database `datastratum_fixture` and the `public` schema. `ds_fixture` owns the fixture. `ds_reader` has select privileges and read-only transactions by default. `ds_writer` can edit fixture rows. Each role and target has its own generated password. Verification authenticates as the roles over TCP, checks a denied reader update, and rolls back a writer insert.

| Size | Customers | Products | Orders | Order items | Payments | Inventory | MongoDB events | Data keys per Redis / Valkey |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| small | 100 | 20 | 1,000 | 3,000 | 1,000 | 100 | 250 | 100 |
| medium | 10,000 | 1,000 | 100,000 | 300,000 | 100,000 | 5,000 | 25,000 | 1,000 |
| large | 100,000 | 10,000 | 1,000,000 | 3,000,000 | 1,000,000 | 50,000 | 250,000 | 10,000 |

Seeding each PostgreSQL database commits atomically. Retrying verifies a completed seed and can finish the other database after an interruption. A request for a different size stops and preserves the populated fixture. Use a separate checkout and ports for a parallel size, or deliberately reset the disposable volumes first.

- Development has a nullable `customers.phone` column, a two-column `orders_customer_lookup` index and an `orders_status_check` constraint that allows `refunded`. Staging lacks the column, indexes only the customer ID, and permits the three common statuses. The two targets share deterministic data for their common columns.
- `type_cases` demonstrates values beyond JavaScript’s safe integer range, exact decimal scale, null and empty text, byte arrays, JSONB, arrays, a quoted column name, and the repeated hour during a timezone transition.
- `order_items` and `inventory` use composite identities. `ambiguous_rows` contains duplicate rows without a key. Two writer sessions can exercise a real concurrent update on the same order. `customer_totals` is a view and `order_total(id)` is a native function.
- A repeatable query for plan analysis is `SELECT lower(email) FROM customers WHERE lower(email) = 'customer42@example.invalid'`. At scale, compare estimated plans and measurements before and after adding a reviewed expression index on a disposable staging copy.

## Other engines and file formats

MySQL and MariaDB each expose `datastratum_fixture`. The fixture login is `root` with the service's generated `fixtures/.local/<service>-owner` credential. The seed adds `fixture_type_samples` for native unsigned integers, decimals, binary data and temporal precision, leaving the customer destination available for transfer. Verification checks each server’s identity and reads back the exact values.

The MySQL and MariaDB transfer driver tests need accounts the fixture login cannot create: a writer without TRIGGER, accounts with PROCESS, and accounts with global privileges through active and inactive roles. On MySQL they also need partial revokes. Each command below starts its own disposable TLS container with Docker, creates these accounts with the container's generated secret, runs `crates/mysql/tests/movement.rs`, and removes the container. Add exact test names to run only those tests.

```sh
python3 scripts/check-mysql-movement-native.py --engine mysql
python3 scripts/check-mysql-movement-native.py --engine mariadb
```

MongoDB authenticates `ds_fixture` against `admin`, using `fixtures/.local/mongo-owner`. Synthetic events live in `datastratum_fixture.activity` and exercise ObjectId, Decimal128, binary, date, null and empty-string values. Redis and Valkey each use their default ACL user and a separate generated password. Keys under `ds:fixture:data:` cover string, hash, list, set, sorted set and stream. The first key has a TTL. There is one additional fixture-size marker per server. For independent contract probes, use a separate MongoDB collection and a separate key prefix.

SQLite and DuckDB use separate, locally generated files. Run the SQLite command using a Python build with SQLite 3.37 or newer. The DuckDB command uses `uv` and a pinned Python dependency. Docker is optional for these commands.

```sh
python3 scripts/fixtures/manage.py init
python3 scripts/fixtures/manage.py files --engine sqlite
uv run --no-project --python 3.13 --with duckdb==1.4.2 python scripts/fixtures/manage.py files --engine duckdb
```

`fixtures/.local/files-sqlite/` contains `ecommerce.sqlite3`, CSV and JSON. CSV uses `\N` for null and preserves empty text. JSON encodes wide integers and exact decimals as strings. `fixtures/.local/files-duckdb/` contains a DuckDB database and a typed Parquet sample. Verification reads the files back and joins the two local tables. Re-running checks existing files and preserves their contents.

On an x64 Docker engine, use `up --profile sqlserver-x64 --accept-sqlserver-eula` if you accept the SQL Server Developer terms. The image uses the `sa` login and the generated `fixtures/.local/mssql-owner` password. The explicit profile keeps ARM desktop development usable and requires native x64 for SQL Server coverage. For a local AI endpoint use `up --profile ai`. The image starts without downloading a model.

## Network fixtures and lifecycle

Start the core PostgreSQL services, then run `up --profile network` followed by `verify --profile network`. This requires host `ssh` and `ssh-keygen`. The helper generates an isolated Ed25519 client key. On initial verification it obtains the bastion’s public key from the project container and pins it under `fixtures/.local/ssh/known_hosts`. Later verifications check the same identity. The verifier performs a PostgreSQL handshake through both forwarded paths.

The SSH login is `dsfixture`. The key file is `fixtures/.local/ssh/id_ed25519`. Local TCP forwarding permits `postgres-dev:5432` and `postgres-staging:5432`. Toxiproxy exposes a preconfigured proxy named `postgres-dev` that forwards port 15434 to development PostgreSQL. Point a fixture client at that port to simulate network faults independently of direct database clients. [Toxiproxy configuration and CLI](https://github.com/Shopify/toxiproxy)

```sh
python3 scripts/fixtures/manage.py exec --target development --role reader -- psql -p 15434 -X -c "SELECT count(*) FROM public.orders"
python3 scripts/fixtures/manage.py down
```

`down` stops this checkout's services and retains named volumes. `reset --confirm delete-fixture-volumes` explicitly deletes this checkout's fixture containers and volumes, including saved edits and downloaded fixture models, and clears its pinned bastion identity. Generated credentials, client keys and local file samples remain under the private fixture directory.

## Test models and inputs

`fixtures/probes/` holds Python models for PostgreSQL and cross-engine workflows. Each `fixture_probe.py` builds its own throwaway databases inside a fixture container, records the expected native result and, where present, compares it with the expected values in `fixture.js` next to it. Integration tests and acceptance scripts load these models with `runpy`. Their names describe the workflow they cover, such as `postgres-backup-restore` or `postgres-mysql-transfer`.

`fixtures/mcp/` holds the exact SQL text that the MCP row proposal and query review checks expect. Change it only together with the code that produces that text.

Example workspaces that tests open live under [`examples/workspaces`](../examples/workspaces).
