# MySQL and MariaDB adapter

The restricted SQL service consumes a dedicated connection in a native read-only transaction. The approved read and estimated plan entry points compare the server's observed account and privilege summary with the reviewed values before preparing the statement.

Elevated accounts use a limited SELECT grammar with comparisons, arithmetic, COUNT(*), joins, grouping, sorting and LIMIT. A database qualifier must match the reviewed database name exactly, including case. The driver checks that each relation is an ordinary InnoDB base table without generated expressions and keeps its metadata pinned through the read. A dedicated restricted native login retains the wider SQL vocabulary of the standard restricted reader.

Run the native disposable TLS fixture from the workspace root.

```sh
python3 crates/mysql/tests/restricted_read_fixture.py mysql mariadb
```
