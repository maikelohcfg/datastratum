// Generated from datastratum-sqlserver. Run cargo run -p datastratum-sqlserver --example bindings.
import type { Column, Value, TableApplyState, TableDataInfo, TableDataRow } from "./index";

export const SQL_SERVER_GRID_EDIT_LIMIT = 50;

export type SqlServerIdentity = { spid: number, database: string, login: string, databaseUser: string, version: string, edition: string, };

export type SqlServerTransaction = { depth: number, state: number, };

export type SqlServerErrorKind = "invalid" | "connection" | "tls" | "server" | "target_changed" | "closed" | "busy" | "limit" | "unsupported_type" | "money_projection_required" | "cancelled" | "timed_out" | "outcome_unknown";

export type SqlServerNativeError = { kind: SqlServerErrorKind, number: number | null, state: number | null, severity: number | null, line: number | null, transaction: SqlServerTransaction | null, connectionRetired: boolean, mayHaveEffects: boolean, completedBatches: number, };

export type SqlServerCatalogObject = { id: number, schema: string, name: string, kind: string, };

export type SqlServerCatalogColumn = { ordinal: number, name: string, typeSchema: string, nativeType: string, maxLength: number, precision: number, scale: number, nullable: boolean, };

export type SqlServerObjects = { items: Array<SqlServerCatalogObject>, after: number | null, };

export type SqlServerResultSet = { batchIndex: number, columns: Array<Column>, rows: Array<Array<Value>>, truncated: boolean, };

export type SqlServerBatch = { sets: Array<SqlServerResultSet>, completedBatches: number, transaction: SqlServerTransaction, };

export type SqlServerSetSummary = { batchIndex: number, rows: string, pages: number, limited: boolean, };

export type SqlServerExecution = { runId: string, sets: Array<SqlServerSetSummary>, completedBatches: number, transaction: SqlServerTransaction, };

export type SqlServerOpened = { sessionId: string, identity: SqlServerIdentity, };

export type SqlServerGridDirection = "first" | "refresh" | "next" | "previous" | "seek" | "last" | "key";

export type SqlServerGridPage = { version: number, rows: Array<TableDataRow>, hasNext: boolean, hasPrevious: boolean, limited: boolean, 
/**
 * The page's first row number, when known. A page reached from the end or by
 * going to a key value has none.
 */
rowStart: number | null, 
/**
 * The page was reached from the end of the table.
 */
fromEnd: boolean, 
/**
 * The table's row count from partition statistics, shown as "about".
 */
estimate?: string, seekLimit: number | null, table?: TableDataInfo, valueTypes?: Array<string>, };

export type SqlServerGridOpened = { table: TableDataInfo, identity: SqlServerIdentity, page: SqlServerGridPage, valueTypes: Array<string>, columnOptions: Array<string>, columnLimit: number, };

export type SqlServerGridReceipt = { reviewId: string, state: TableApplyState, affectedRows: number, error: SqlServerNativeError | null, connectionRetired: boolean, canVerify: boolean, journalError: boolean, };

export type SqlServerGridVerification = { matching: number, missing: number, differing: number, spid: number, };
