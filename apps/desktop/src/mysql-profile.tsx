import type { ProfileCheck, ProfileFields } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import type { ProfileNote } from "./key-profile";
import { engineLabels } from "./profiles";

type Identity = NonNullable<ProfileCheck["mysqlIdentity"]>;
type Family = NonNullable<ProfileFields["mysql"]>["engine"];

export function mysqlFamily(label: string): Family | undefined {
  if (/^MySQL(?: |$)/.test(label)) return "mysql";
  if (/^MariaDB(?: |$)/.test(label)) return "mariadb";
}

export function admittedMysqlIdentity(identity: Identity | null | undefined, engine: Family, database: string) {
  return identity?.state === "reported" && identity.family === engine && !!identity.version && !!identity.comment && identity.database === (database || null);
}

// Test resolves with a ProfileCheck. A refused Connect rejects with the same structured diagnostic.
export function isMysqlDiagnostic(error: unknown): error is ProfileCheck {
  return !!error && typeof error === "object" && "status" in error && typeof error.status === "string"
    && ["error", "unavailable", "tls_error", "auth_error"].includes(error.status) && "message" in error && typeof error.message === "string";
}

export function mysqlNote(result: ProfileCheck, engine: Family, database: string): ProfileNote {
  const { mysqlIdentity: identity, status, serverCode, sqlstate, message } = result;
  const withCode = (title: string) => serverCode == null ? title : title + " · " + serverCode;
  const code = sqlstate ? "SQLSTATE " + sqlstate : undefined;
  if (status === "ok" && admittedMysqlIdentity(identity, engine, database)) {
    return { title: "Test passed · " + engineLabels[engine], message, action: "identity", tone: "pass" };
  }
  if (identity?.state === "unavailable") return { title: withCode("Server identity unavailable"), message: "The identity query did not return a usable response. The connection closed.", code, tone: "warn", action: "endpoint" };
  if (serverCode === 1049) return { title: withCode("Unknown database"), message: "The server did not recognize this database. The connection closed.", code, tone: "error", action: "database" };
  if (serverCode === 1044) return { title: withCode("Database access denied"), message: "This account cannot open the target database. The connection closed.", code, tone: "error", action: "database" };
  if (status === "tls_error") return { title: withCode("TLS verification failed"), message: "The TLS endpoint or certificate could not be verified. The connection closed before authentication.", code, tone: "error", action: "trust" };
  if (status === "auth_error" || serverCode === 1045) return { title: withCode("Authentication rejected"),
    message: serverCode == null ? message : "The server rejected the account or credential. The connection closed.", code, tone: "error", action: "credential" };
  switch (identity?.state) {
    case "mismatch": return { title: withCode("Server family does not match"), message: "This profile specifies " + engineLabels[engine] + ". "
      + (identity.family ? "The server reported " + engineLabels[identity.family] + "." : message) + " The connection closed.", code, tone: "error", action: "endpoint" };
    case "database_mismatch": return { title: withCode("Selected database does not match"), message: (identity.database === null ? "The server selected no database."
      : "The server selected " + identity.database + " instead of " + database + ".") + " The connection closed.", code, tone: "error", action: "database" };
    case "unknown": return { title: withCode("Server family unrecognized"), message: "DataStratum could not confirm whether this server is MySQL or MariaDB and closed the connection. Check the version and distribution in Identity details.", code, tone: "warn", action: "identity" };
    case "conflicting": return { title: withCode("Server identity is inconclusive"), message: "The server reports both MySQL and MariaDB. DataStratum closed the connection. Check Identity details and confirm the host and port.", code, tone: "warn", action: "identity" };
  }
  if (status === "ok") return { title: "Server identity unavailable", message: "The native check did not confirm the configured family and database.", tone: "warn", action: "endpoint" };
  return { title: withCode("Connection check failed"), message, code, tone: "error", action: "endpoint" };
}

export function showMysqlIdentity() {
  const details = document.getElementById("identity-evidence");
  if (details instanceof HTMLDetailsElement) {
    details.open = true;
    details.querySelector("summary")?.focus();
  }
}

export function MysqlIdentityCard({ engine, identity }: { engine: Family; identity?: Identity | null }) {
  const label = identity?.family ? engineLabels[identity.family] : !identity ? "Not checked"
    : identity.state === "conflicting" ? "Conflicting reports" : identity.state === "unavailable" ? "Unavailable" : "Unrecognized";
  const evidence = identity && [identity.version, identity.comment, identity.database].some(value => value != null);
  return <section className="mysql-identity-card" data-state={identity?.state ?? "unchecked"} aria-labelledby="identity-title">
    <h3 id="identity-title"><Icon name="identity" />Server identity</h3>
    <dl className="identity-comparison"><dt>Configured</dt><dd id="identity-configured">{engineLabels[engine]}</dd>
      <dt>Reported</dt><dd id="identity-reported">{label}</dd></dl>
    {identity?.family && identity.version && <div id="identity-version"><bdi>{identity.version}</bdi></div>}
    {evidence && <details id="identity-evidence"><summary>Identity details</summary>
      <dl id="identity-observations">{([["VERSION()", identity.version], ["@@version_comment", identity.comment], ["DATABASE()", identity.database]] as const)
        .map(([key, value]) => <div key={key}><dt>{key}</dt><dd><bdi>{value ?? "NULL"}</bdi></dd></div>)}</dl>
    </details>}
  </section>;
}
