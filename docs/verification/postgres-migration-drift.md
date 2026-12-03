# Resolving the seeded PostgreSQL drift

The seeded development fixture differs from staging in three ways. Development has `customers.phone text`, a fourth status in `orders_status_check` (`refunded`), and `orders_customer_lookup` on `(customer_id, placed_at DESC)`. Staging's index covers only `customer_id`. This record shows how the desktop compares the two fixtures, plans the change from development (the reference) to staging (the target), applies it, verifies it, and confirms that no differences remain. [Desktop guide](../../apps/desktop/README.md#review-a-postgresql-migration-plan) · [Earlier apply record](postgres-migration-apply.md)

## What the planner proposes

Captures now record CHECK, UNIQUE and EXCLUDE constraints with their native `pg_get_constraintdef` text. The snapshot keeps format 1 and adds `tableConstraints: true` to the canonical content, so the fingerprints of new captures change and older digests still verify. Before planning, recapture any target saved before this change. A comparison where only one side recorded table constraints classifies those keys as uncertain and plans no constraint step for them. [Canonical content](../../crates/postgres/src/snapshot/canonical.rs)

The plan runs its steps in this order: drop CHECK constraints, drop indexes, drop columns, add columns, change defaults, create or replace indexes, add CHECK constraints, then validate them.

- **Columns.** A new column can use any supported built-in scalar type. Array columns are not planned. It is either nullable or NOT NULL with a constant default. Defaults are regenerated from the catalog as typed literals such as `'x'::pg_catalog.text`. A target-only column is dropped. The drop is refused when another captured object depends on the column.
- **Indexes.** Multi-column B-tree indexes with ASC/DESC, NULLS FIRST/LAST and UNIQUE are supported. A changed index is replaced in three steps: build `<name>_ds_replacement`, drop the old index, then rename the replacement.
- **CHECK constraints.** These are added, dropped or replaced. A new constraint is added `NOT VALID` in the first transaction. `VALIDATE CONSTRAINT` runs in a second transaction after the first commits.
- **Risk labels.** Every step carries labels in text: "Blocks reads and writes", "Blocks writes" or "Blocks schema changes"; "Scans table data" or "Validates existing rows"; and "Destructive".
- **Direction.** The review states it: the plan changes the target to match the reference and only reads the reference.
- **Not planned.** Any other difference is listed as not planned, with a reason, and is not changed. This covers primary and foreign keys, UNIQUE and EXCLUDE constraints, expression, partial and INCLUDE indexes, unsupported CHECK expressions, type changes and column order. [Planner](../../crates/application/src/comparison/migration.rs) · [Grammar](../../crates/application/src/comparison/migration/grammar.rs)

The plan does not use `CREATE INDEX CONCURRENTLY`. PostgreSQL refuses CONCURRENTLY inside a transaction block, and each migration transaction must stay atomic so it can be rechecked under lock and rolled back as a whole. The replacement's `DROP INDEX` already takes ACCESS EXCLUSIVE on the table in the same transaction, so a concurrent build would not shorten the time writers are blocked. The review describes that lock and says it is held through the index build and the commit.

A desktop apply includes destructive steps only after the operator confirms them. The dialog lists every such step and takes one confirmation for the list. `migration_apply_start` takes `destructiveSteps`. It refuses to apply unless the list matches the plan's destructive step numbers exactly. The review dialog lists those steps and keeps **Apply** disabled until the operator ticks the confirmation.

## Two transactions and their outcomes

The first transaction holds the structural steps and every `ADD CONSTRAINT … NOT VALID`. After its COMMIT, the driver opens a second transaction on the same writer session. That transaction sets the same timeouts, takes SHARE UPDATE EXCLUSIVE on each table being validated, and runs `VALIDATE CONSTRAINT`. The outcomes are:

- **Validation fails.** The result is **Partial**, a definite outcome. It carries PostgreSQL's SQLSTATE and message. The first transaction's changes remain in place, and the constraint stays NOT VALID while still checking new and updated rows. Correct the rows, recapture the target and review the new comparison. It proposes only the validation, as a single-transaction plan under SHARE UPDATE EXCLUSIVE.
- **Either COMMIT reply is lost.** The result is **Unknown**. There is no automatic retry. Verification uses a fresh connection after the original writer has ended.
- **The desktop stops during validation.** The journal reopens the run as Partial.
- **Cancel.** It is unavailable while validation runs. The statement timeout bounds the wait. [Native transaction](../../crates/postgres/src/migration.rs) · [Desktop worker](../../apps/desktop/src-tauri/src/workbench/snapshots/apply/worker.rs)

## Live desktop evidence

**Environment.** macOS 27.2.1 (Darwin 27.2.0) on arm64. The project fixtures ran `postgres:16.16-bookworm@sha256:ce3efec6…`, which reports `PostgreSQL 16.16 (Debian 16.16-1.pgdg12+1) on aarch64-unknown-linux-gnu`. Both fixtures were reset, started with the core profile, seeded at size small and verified (100 customers, 20 products, 1,000 orders each) before the run.

**Setup.** The desktop requires verified TLS, and the compose fixtures speak plaintext. The runner therefore terminates TLS on loopback ports 29048 and 29049 with a disposable CA and forwards to this checkout's development and staging fixtures. On request, the staging relay withholds exactly one `COMMIT` CommandComplete, so the desktop sees a real lost acknowledgement. Independent catalog reads run inside the fixture containers.

**Entry points.** The Rust test calls the Tauri commands: `snapshot_compare_page`, `migration_plan_page`, `migration_plan_sql`, `migration_apply_prepare`, `migration_apply_connect`, `migration_apply_check`, `migration_apply_start`, `migration_apply_status` and `migration_apply_verify`. Captures enter the desktop store through `store::publish`, the same path the existing apply fixture uses. [Runner](../../apps/desktop/src-tauri/tests/postgres_migration_drift.py) · [Command test](../../apps/desktop/src-tauri/src/workbench/snapshots/apply/tests/drift.rs)

The run observed the following.

1. **Before.** Staging had `CHECK (status = ANY (ARRAY['open','paid','shipped']))` validated, `orders_customer_lookup` on `(customer_id)`, and no `phone` column.
2. **Compare.** The comparison found 2 changed and 1 reference-only: `customers.phone`, `orders_status_check` and `orders_customer_lookup`.
3. **Plan.** The plan had seven steps across two transactions, with destructive steps 1 and 4 and no not-planned items:
   - Steps 1 to 6 were drop CHECK, add column, build replacement index, drop index, rename index and add CHECK NOT VALID.
   - All six block reads and writes. Step 3 is labelled "Scans table data".
   - Step 7 validates the CHECK in transaction 2. It blocks schema changes and is labelled "Validates existing rows".
   - The reviewed SQL quotes every identifier and casts each array element as `'refunded'::pg_catalog.text`.
4. **Stale plan.** After the review, an index was created on staging. Applying the plan returned **stale**: "The live target or its schema no longer matches the reviewed plan. PostgreSQL acknowledged ROLLBACK." The staging catalog was unchanged.
5. **Destructive confirmation.** Starting with `[]`, `[1]` or `[4, 1]` was refused. `[1, 4]` committed.
   - A fresh catalog read showed staging matching development. The table relfilenodes were unchanged, so neither table was rewritten, and no `_ds_replacement` index remained.
   - Verification reported **expected**. A second comparison found zero differences.
6. **Lost acknowledgement.** Staging was restored to its seeded definitions and the relay was set to withhold one COMMIT reply.
   - The apply reported **unknown**: "PostgreSQL did not acknowledge the commit. Verify from a fresh connection." The run was not retried and kept the same run ID.
   - The first transaction had committed, so the constraint was NOT VALID. Verification reported **different**, and the comparison listed one changed key.
   - The proposed plan contained only the validation, in one transaction under SHARE UPDATE EXCLUSIVE. It committed, verification reported **expected**, and a comparison found zero differences.
7. **Validation fails on existing rows.** A staging row was given status `void`, and a CHECK-only plan was applied with destructive step 1 confirmed.
   - The outcome was **partial** with SQLSTATE `23514` and PostgreSQL's message: `check constraint "orders_status_check" of relation "orders" is violated by some row`.
   - The catalog showed the new definition `NOT VALID`. Verification reported **different**.
   - After the row was corrected and staging recaptured, the validation-only plan committed. Verification reported **expected** and the final comparison found zero differences.
8. **After.** Independent reads on staging matched development: the four-status CHECK validated, the index on `(customer_id, placed_at DESC)`, and `phone text`.

```sh
python3 scripts/fixtures/manage.py reset --confirm delete-fixture-volumes
python3 scripts/fixtures/manage.py up --profile core
python3 scripts/fixtures/manage.py seed --size small
python3 scripts/fixtures/manage.py verify --size small
python3 apps/desktop/src-tauri/tests/postgres_migration_drift.py
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --offline --locked -p datastratum-postgres --features fixtures --test migration_apply --test schema_snapshot -- --ignored --test-threads=1
```

## Driver, unit and renderer checks

Three live driver tests passed against the same PostgreSQL 16.16 development fixture, with the four existing apply tests and the eleven snapshot tests:

- All ten step kinds applied with the reply to COMMIT 0, 1 or 2 dropped.
- A failed validation returned 23514 and was then recovered with a validation-only plan, after which the old plan was refused as stale.
- A stale drift plan kept every target object.

[Driver fixture](../../crates/postgres/tests/support/migration_drift.rs)

Unit tests in `datastratum-application` refuse the following inputs:

- unsupported types, defaults and arrays
- expressions and function calls in CHECK constraints
- hash, operator-class, collation, expression, partial, INCLUDE, NULLS NOT DISTINCT and storage-parameter index shapes
- emitted identifiers that do not appear in the exact SQL
- one-sided constraint knowledge
- column drops with dependent objects

[Planner tests](../../crates/application/src/comparison/migration/tests.rs)

Desktop tests cover:

- the per-transaction lock summary
- refused destructive confirmations
- Partial journal recovery
- the plan's `destructiveSteps` and `transactionCount`

On Chromium 149.0.7827.55 (darwin/arm64), the `migration-plan` and `migration-apply` browser groups passed. They cover risk labels, the direction line, the two-transaction notice, the destructive notice and checkbox, the validating and partial phases, and seven viewport sizes. The `schema-comparison`, `schema-snapshots`, `mcp-comparison`, `table-designer`, `customer-comparison`, `physical-er` and `multi-connection` groups also passed. [Plan renderer](../../apps/desktop/tests/migration-plan-browser.mjs) · [Apply renderer](../../apps/desktop/tests/migration-apply-browser.mjs)

## Not exercised

- No installed package was built or run.
- Windows and Linux were not exercised.
- PostgreSQL versions other than 16.16 were not exercised.
- The live run reached the fixtures through the local TLS terminator rather than a TLS-enabled server.
- Captures were stored with `store::publish` rather than through the interactive snapshot command.
