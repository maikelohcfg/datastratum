import { HelpButton } from "./context-help";
import {hostIdentity} from "./profile-host";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ProfileCaIdentity, ProfileCheck, ProfileDraft, ProfileEngine, ProfileFields, WorkbenchContext } from "../../../packages/contracts/src/index";
import { ConnectionPath, ProfilePanel, SshRoutePanel, TransportPanel, standaloneHost, validateFields, type SettingsTab } from "./connection-fields";
import { DirectTransportPanel } from "./direct-profile-fields";
import { keyFailure, keyTestNote, type ProfileNote as Note } from "./key-profile";
import { admittedMysqlIdentity, isMysqlDiagnostic, mysqlFamily, mysqlNote, showMysqlIdentity } from "./mysql-profile";
import { DuckdbSourceSheet } from "./duckdb-source-sheet";
import type { DuckdbSourceKind } from "./duckdb-source-native";
import { SqliteFileSheet } from "./sqlite-file-sheet";
import { Icon } from "./icons";
import { DescribedChoice } from "./described-choice";
import { navigateTabs } from "./layout";
import { closedProfileMessage, keyFamily, type SessionContext, type Target } from "./native";
import { engineLabels, initialDatabase, legacyPostgresLogin, profileEngine, savedConnectionIssue, useScopedProfileApi } from "./profiles";
import "./connection-sheet.css";
import "./mysql-profile.css";

type SheetProps = {
  profileId: string | null; startEngine?: ProfileEngine; startSqlite?: boolean; startDuckdb?: DuckdbSourceKind; context: SessionContext; close: () => void; reload: () => Promise<void>;
  accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
  initialMessage?: string;
};
const safeMessage = (error: unknown) => typeof error === "string" ? error : "The native operation could not be completed.";
const sshScope = (v: ProfileFields) => v.ssh ? JSON.stringify([hostIdentity(v.ssh.host), v.ssh.port, v.ssh.username]) : null;
const credentialTarget = (v: ProfileFields) => JSON.stringify([profileEngine(v), hostIdentity(v.host), v.port,
  v.username, v.storage, sshScope(v), caFor(v)?.sha256 ?? null, v.transport ?? "verified_tls",
  v.authentication ?? "password", v.mongo && v.authentication !== "none" ? v.mongo.authDatabase ?? initialDatabase(v) : null]);
const matchesSettings = (a: ProfileFields, b: ProfileFields) =>
  credentialTarget(a) === credentialTarget(b) && a.database === b.database;
function withCa(fields: ProfileFields, ca: ProfileCaIdentity | null): ProfileFields {
  if (fields.key) return { ...fields, key: { ...fields.key, ca } };
  if (fields.mysql) return { ...fields, mysql: { ...fields.mysql, ca } };
  if (fields.sqlserver) return { ...fields, sqlserver: { ...fields.sqlserver, ca } };
  if (fields.mongo) return { ...fields, mongo: { ...fields.mongo, ca } };
  return fields;
}
const caFor = (fields: ProfileFields) => fields.key?.ca ?? fields.mysql?.ca ?? fields.mongo?.ca ?? fields.sqlserver?.ca ?? null;
function confirmsTarget(target: Target, draft: ProfileDraft, fields: ProfileFields) {
  if (target.connectionId !== draft.profileId || target.connectionRevision !== draft.revision || !target.sessionId) return false;
  if (fields.mysql) return !target.environmentLaunched && mysqlFamily(target.engine) === fields.mysql.engine
    && target.engine === engineLabels[fields.mysql.engine] + " " + target.mysqlIdentity?.version
    && admittedMysqlIdentity(target.mysqlIdentity, fields.mysql.engine, fields.database)
    && target.database === fields.database && target.mysqlUsername === fields.username && hostIdentity(target.host) === hostIdentity(fields.host)
    && target.port === fields.port;
  if (fields.key) return !target.environmentLaunched && keyFamily(target.engine) === engineLabels[fields.key.engine]
    && target.database === initialDatabase(fields) && target.keyUsername === fields.username && hostIdentity(target.host) === hostIdentity(fields.host)
    && target.port === fields.port;
  if (fields.sqlserver) return !target.environmentLaunched && /^SQL Server /.test(target.engine)
    && target.database === initialDatabase(fields) && hostIdentity(target.host) === hostIdentity(fields.host) && target.port === fields.port;
  return fields.mongo ? target.engine === "MongoDB" : /^PostgreSQL(?: |$)/.test(target.engine);
}
const engines = [
  { engine: "postgresql", id: "postgres-engine", icon: "table", description: "Relational database" },
  { engine: "mysql", id: "mysql-engine", icon: "table", description: "Relational database" },
  { engine: "mariadb", id: "mariadb-engine", icon: "table", description: "Relational database" },
  { engine: "sqlserver", id: "sqlserver-engine", icon: "table", description: "Relational database" },
  { engine: "mongodb", id: "mongo-engine", icon: "collection", description: "Document database" },
  { engine: "redis", id: "redis-engine", icon: "stack", description: "Key-value database" },
  { engine: "valkey", id: "valkey-engine", icon: "stack", description: "Key-value database" },
] as const;

function checkNote(result: ProfileCheck, pin: boolean): Note {
  const common = { message: result.message, code: result.sqlstate ? "SQLSTATE " + result.sqlstate
    : result.serverCode != null ? "Server code " + result.serverCode : undefined };
  switch (result.status) {
    case "ok": return { ...common, title: pin ? "Host key verified" : "Connection test passed", tone: "pass" };
    case "needs_host_key": return { ...common, title: "SSH host trust required", tone: "warn", action: "trust" };
    case "changed_host_key": return { ...common, title: "Connection blocked · SSH host key changed", tone: "error", action: "trust" };
    case "tls_error": return { ...common, title: "Database TLS verification failed", tone: "error", action: "trust" };
    case "auth_error": return { ...common, title: "Database authentication failed", tone: "error", action: "profile" };
    case "unavailable": return { ...common, title: "Connection check unavailable", tone: "warn" };
    case "error": return { ...common, title: pin ? "Host key verification failed" : "Connection test failed", tone: "error" };
  }
}

const hostKeyStatus = (value: unknown): value is ProfileCheck => typeof value === "object" && value !== null
  && ((value as ProfileCheck).status === "needs_host_key" || (value as ProfileCheck).status === "changed_host_key");
// Engines whose connect command reports only text still name the blocked route.
function routeFailure(message: string): Note | null {
  if (message.startsWith("Compare the presented host fingerprint")) return { title: "SSH host trust required",
    message: "Test the connection to inspect the bastion key, then compare it with an independent source.", tone: "warn", action: "trust" };
  if (message.startsWith("The bastion host key changed.")) return { title: "Connection blocked · SSH host key changed", message, tone: "error", action: "trust" };
  return null;
}

export function ConnectionSheet({ profileId, startEngine, startSqlite = false, startDuckdb, close, ...props }: SheetProps) {
  const profileApi = useScopedProfileApi();
  const dialog = useRef<HTMLDialogElement>(null);
  const lease = useRef<string | null>(null);
  const [draft, setDraft] = useState<ProfileDraft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [selection, setSelection] = useState<{ id: string | null; engine?: ProfileEngine }>({ id: profileId, engine: profileId ? undefined : startEngine });
  const [sqlite, setSqlite] = useState(startSqlite);
  const [duckdb, setDuckdb] = useState<DuckdbSourceKind | undefined>(startDuckdb);
  const occupied = ["connected","sqlite","duckdb","loading","unavailable"].includes(props.context.state);
  const choosing = !sqlite && !duckdb && !selection.id && !selection.engine;

  useLayoutEffect(() => {
    const previous = document.activeElement;
    const panel = dialog.current!;
    panel.showModal();
    document.getElementById(startSqlite ? "sqlite-pick" : startDuckdb ? "duck-source-" + startDuckdb : "close-profile")?.focus();
    return () => {
      panel.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus();
      else (document.getElementById("new-connection") ?? document.getElementById("open-commands"))?.focus();
    };
  }, []);
  useEffect(() => {
    if (choosing || sqlite || duckdb) return;
    let current = true;
    setError(null);
    void profileApi.open(selection.id, selection.engine).then(value => {
      if (!current) { void profileApi.discard(value.draftId).catch(() => {}); return; }
      if (value.profileId !== selection.id || [value.fields.key, value.fields.mongo, value.fields.mysql].filter(Boolean).length > 1
        || (selection.engine && profileEngine(value.fields) !== selection.engine)) {
        void profileApi.discard(value.draftId).catch(() => {});
        setError("The native draft belongs to a different profile.");
        return;
      }
      lease.current = value.draftId;
      const { fields } = value;
      const defaultAcl = !value.profileId && fields.key && !fields.username && fields.authentication !== "none"
        && !value.credentialAttached && !value.credentialPending;
      setDraft(defaultAcl ? { ...value, fields: { ...fields, username: "default" } } : value);
    }, (reason: unknown) => { if (current) setError(safeMessage(reason)); });
    return () => {
      current = false;
      if (lease.current) { void profileApi.discard(lease.current).catch(() => {}); lease.current = null; }
    };
  }, [selection, choosing, sqlite, duckdb, attempt, profileApi]);

  async function release() {
    if (lease.current) { await profileApi.discard(lease.current); lease.current = null; }
  }
  async function openSelection(id: string | null, engine?: ProfileEngine) {
    await release();
    setDraft(null); setError(null); setSelection({ id, engine });
  }
  useLayoutEffect(() => { if (choosing) document.getElementById("postgres-engine")?.focus(); }, [choosing]);
  const engine = draft ? profileEngine(draft.fields) : selection.engine;
  const mysql = engine === "mysql" || engine === "mariadb";
  const direct = !!engine && engine !== "postgresql";
  return <dialog className={`profile-sheet${sqlite || duckdb ? " sqlite-sheet" : ""}${choosing ? " engine-chooser" : direct ? " direct-profile" : ""}${mysql ? " mysql-profile" : engine === "redis" || engine === "valkey" ? " key-profile" : ""}`}
    ref={dialog} aria-labelledby="sheet-title" data-guide={sqlite ? "sqlite" : duckdb ? duckdb === "parquet" ? "parquet" : "duckdb" : engine ?? "connections"}
    onCancel={event => { event.preventDefault(); document.getElementById("close-profile")?.click(); }}>
    {choosing ? <>
      <header className="sheet-head"><div className="title-icon"><Icon name="plug" /></div>
        <div><h1 id="sheet-title">New connection</h1><p>Choose the software your server uses or open a file.</p></div>
        <HelpButton/><button id="close-profile" className="icon-button" aria-label="Close engine selection" onClick={close}><Icon name="close" /></button></header>
      <div className="engine-list" aria-label="Database engines">
        <h2>Connect to a server</h2>
        {engines.map(({ engine, id, icon, description }) => <DescribedChoice key={engine} id={id} className="engine-card"
          icon={<span className="engine-icon"><Icon name={icon} /></span>} description={description} onClick={() => setSelection({ id: null, engine })}>
          {engineLabels[engine]}
        </DescribedChoice>)}
        <h2>Open a local file</h2>
        <DescribedChoice id="sqlite-engine" className="engine-card" icon={<span className="engine-icon"><Icon name="database"/></span>}
          description="Local file database" onClick={() => setSqlite(true)}>SQLite</DescribedChoice>
        <DescribedChoice id="duckdb-engine" className="engine-card" icon={<span className="engine-icon"><Icon name="database"/></span>}
          description="Local database" onClick={() => setDuckdb("database")}>DuckDB</DescribedChoice>
        <DescribedChoice id="parquet-engine" className="engine-card" icon={<span className="engine-icon"><Icon name="file"/></span>}
          description="Read with DuckDB" onClick={() => setDuckdb("parquet")}>Parquet</DescribedChoice>
      </div></> : duckdb ? <DuckdbSourceSheet startKind={duckdb} close={close} back={() => setDuckdb(undefined)} occupied={occupied}
        opened={receipt => { props.accept({ state: "duckdb", receipt }); close(); }}/> : sqlite ? <SqliteFileSheet close={close} back={() => setSqlite(false)}
        occupied={occupied}
        opened={receipt => { props.accept({ state: "sqlite", receipt }); close(); }}/> : draft ? <SheetContents key={draft.draftId} initial={draft} {...props}
      close={async () => { await release(); close(); }} select={openSelection} /> : <>
      <header className="sheet-head"><div className="title-icon"><Icon name="database" /></div>
        <div>{selection.engine && <div className="eyebrow">{engineLabels[selection.engine]}</div>}<h1 id="sheet-title">{selection.id ? "Edit connection" : "New connection"}</h1></div>
        <button id="close-profile" className="icon-button" aria-label="Close connection setup" onClick={close}><Icon name="close" /></button></header>
      <div className="sheet-pending" role="status">{error ?? "Opening connection profile…"}
        {error && <button className="btn small" onClick={() => setAttempt(n => n + 1)}>Try again</button>}</div>
    </>}
  </dialog>;
}

function SheetContents({ initial, context, close, reload, accept, disconnect, select, initialMessage }: {
  initial: ProfileDraft; context: SessionContext; close: () => Promise<void>;
  reload: () => Promise<void>; accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
  select: (id: string | null) => Promise<void>;
  initialMessage?: string;
}) {
  const profileApi = useScopedProfileApi();
  const [draft, setDraft] = useState(initial);
  const [fields, setFields] = useState(initial.fields);
  const suggestName = useRef(!initial.profileId && !initial.fields.name);
  const [savedFields, setSavedFields] = useState(initial.fields);
  const [savedCredential, setSavedCredential] = useState({ attached: initial.credentialAttached, override: initial.credentialSessionOverride });
  const issue = initialMessage && savedConnectionIssue(initialMessage);
  const [tab, setTab] = useState<SettingsTab>(issue === "trust" ? "trust" : "profile");
  const [storageOpen, setStorageOpen] = useState(!initial.vaultAvailable && initial.fields.storage === "native");
  const [check, setCheck] = useState<ProfileCheck | null>(null);
  const [observation, setObservation] = useState<ProfileCheck | null>(null);
  const [observedPin, setObservedPin] = useState<{ scope: string | null; fingerprint: string } | null>(null);
  const [expected, setExpected] = useState("");
  const [note, setNote] = useState<Note | null>(() => initialMessage
    ? routeFailure(initialMessage) ?? { title: "Could not connect", message: initialMessage, tone: "error", action: issue || undefined } : null);
  const [invalidField, setInvalidField] = useState<string>();
  const [busy, setBusy] = useState("");
  const [recoverConnection, setRecoverConnection] = useState(false);
  const [revisionRejected, setStale] = useState(false);
  const [confirmation, setConfirmation] = useState<"close" | "engine" | "reload" | null>(null);
  const working = useRef(false);
  const wasActive = useRef(false);
  const confirm = useRef<HTMLDialogElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const returnFocus = useRef<HTMLElement | null>(null);
  const activeTarget = context.state === "connected" ? context.target : null;
  const latestContext = useRef(context);
  latestContext.current = context;
  const sameProfile = !!draft.profileId && activeTarget?.connectionId === draft.profileId;
  const anotherRevision = !!((fields.key || fields.mysql || fields.sqlserver) && sameProfile && activeTarget.connectionRevision !== draft.revision);
  const active = sameProfile && !anotherRevision;
  const stale = revisionRejected || anotherRevision;
  const unknown = context.state === "loading" || context.state === "unavailable";
  const differentActive = context.state === "sqlite" || context.state === "duckdb" || !!activeTarget && !active;
  const locked = active || stale || !!busy || (unknown && !!draft.profileId);
  const fieldsEdited = JSON.stringify(savedFields) !== JSON.stringify(fields);
  const dirty = draft.credentialPending || fieldsEdited;
  const needsSave = !draft.profileId || dirty;
  const mongo = !!fields.mongo;
  const keyProfile = !!fields.key;
  const mysql = fields.mysql;
  const freshConnect = keyProfile || !!mysql || !!fields.sqlserver;
  const direct = mongo || freshConnect;
  const matchesDraft = credentialTarget(draft.fields) === credentialTarget(fields);
  const matchesSaved = !!draft.profileId && credentialTarget(savedFields) === credentialTarget(fields);
  const usesPassword = fields.authentication !== "none";
  const attached = usesPassword && (matchesDraft ? draft.credentialAttached : matchesSaved && savedCredential.attached);
  const previousCredential = !!draft.profileId && savedCredential.attached && !attached;
  const credentialTransportChanged = usesPassword && !attached && (
    draft.credentialPending && (draft.fields.transport ?? "verified_tls") !== (fields.transport ?? "verified_tls") ||
    previousCredential && (savedFields.transport ?? "verified_tls") !== (fields.transport ?? "verified_tls")
  );
  const transportCredentialNote: Note = { title: "Credential needed for this transport", message: "The previous password entry applies to the earlier transport. Enter the password again for this transport.", tone: "warn", action: "credential" };
  const scope = sshScope(fields);
  const pinned = observation?.pinnedFingerprint ?? (observedPin?.scope === scope ? observedPin.fingerprint : null)
    ?? (scope && scope === sshScope(draft.fields) ? draft.pinnedFingerprint : null);
  const failedCheck = !!check && check.status !== "ok";
  const trustBlocked = !!fields.ssh && (observation?.status === "needs_host_key" || observation?.status === "changed_host_key");
  const sessionOverride = attached && (matchesDraft ? draft.credentialSessionOverride : savedCredential.override);
  const noVault = usesPassword && (!legacyPostgresLogin(fields) || attached)
    && fields.storage === "native" && !draft.vaultAvailable && !sessionOverride;
  const unconfirmed = draft.credentialOutcomeUnconfirmed;

  useLayoutEffect(() => {
    const focus = issue === "trust" ? "tab-trust" : issue === "credential" ? "profile-recovery-action"
      : initial.profileId ? "tab-profile" : "db-host";
    document.getElementById(focus)?.focus();
  }, [initial]);
  useLayoutEffect(() => {
    if (confirmation && !confirm.current?.open) confirm.current?.showModal();
    if (!confirmation && confirm.current?.open) confirm.current.close();
  }, [confirmation]);
  useLayoutEffect(() => {
    if (busy || !returnFocus.current) return;
    const previous = returnFocus.current; returnFocus.current = null;
    if (previous.isConnected && (document.activeElement === document.body || document.activeElement?.matches(".profile-sheet"))) {
      previous.focus({ preventScroll:true });
    }
  }, [busy]);
  useLayoutEffect(() => { if (scroller.current) scroller.current.scrollTop = 0; }, [tab]);
  // Focus with the committed tab. A later animation frame can steal typing
  // from a field the operator has already selected after validation.
  const [focusRequest, setFocusRequest] = useState<{ id: string } | null>(null);
  useLayoutEffect(() => {
    if (focusRequest) document.getElementById(focusRequest.id)?.focus();
  }, [focusRequest]);
  useEffect(() => {
    if (!recoverConnection || busy || context.state === "loading") return;
    setRecoverConnection(false);
    if (context.state === "connected" && confirmsTarget(context.target, draft, fields)) {
      void close().then(() => document.getElementById(fields.mysql || fields.sqlserver ? "workspace-title" : "key-workbench-title")?.focus({ preventScroll:true }),
        () => setNote({ title:"Session connected", message:"Close the profile to return to its workspace.", tone:"pass" }));
    }
  }, [recoverConnection, busy, context, close, draft, fields]);
  useEffect(() => {
    if (active) { wasActive.current = true; return; }
    if (context.state === "disconnected") { wasActive.current = false; return; }
    if (!wasActive.current || context.state !== "profile_closed" || busy) return;
    wasActive.current = false;
    if (!dirty && !unconfirmed) void close().catch(() => setNote({ title: "Session closed", message: closedProfileMessage(context.changed), tone: "warn" }));
    else setNote({ title: "Session closed", message: closedProfileMessage(context.changed), tone: "warn" });
  }, [active, context, busy, dirty, unconfirmed, close]);
  function change(next: ProfileFields) {
    if (locked || working.current) return;
    if (sshScope(next) !== scope) { setObservation(null); setExpected(""); }
    if (!direct || !matchesSettings(fields, next)) setCheck(null);
    if (fields.name !== next.name) suggestName.current = false;
    if (suggestName.current && !draft.profileId && fields.host !== next.host) {
      next = { ...next, name: standaloneHost(next.host) ? next.host.slice(0, 70) : "" };
    }
    setFields(next); setNote(null); setInvalidField(undefined);
  }
  function showTab(next: SettingsTab, focus?: string) {
    setTab(next);
    setFocusRequest(focus ? { id: focus } : null);
  }
  function valid() {
    const problem = validateFields(fields);
    setInvalidField(problem?.id);
    if (!problem) return true;
    setNote({ title: "Check the connection fields", message: problem.message, tone: "warn" });
    showTab(problem.tab, problem.id);
    return false;
  }
  async function perform(label: string, operation: (connecting: () => void) => Promise<void>) {
    if (working.current) return;
    if (freshConnect && document.activeElement instanceof HTMLButtonElement) returnFocus.current = document.activeElement;
    working.current = true; setBusy(label);
    try { await operation(() => { label = "Connect"; setBusy(label); }); } catch (reason) {
      const message = safeMessage(reason);
      if ((draft.profileId || label === "Connect") && /profile changed|profile revision changed/i.test(message)) {
        setStale(true); setCheck(null); setNote(null);
      } else if ((label === "Connect" || label === "Test connection") && hostKeyStatus(reason)) {
        setCheck(reason); rememberCheck(reason); setNote(checkNote(reason, false));
      } else if ((label === "Connect" || label === "Test connection") && fields.ssh && routeFailure(message)) {
        setNote(routeFailure(message));
      } else if (mysql && (label === "Connect" || label === "Test connection") && isMysqlDiagnostic(reason)) {
        setCheck(reason); setNote(mysqlNote(reason, mysql.engine, fields.database));
      } else if (fields.sqlserver && label === "Connect" && reason && typeof reason === "object" && "status" in reason && "message" in reason) {
        const check = reason as ProfileCheck;
        setCheck(check); setNote(checkNote(check, false));
      } else if (keyProfile && (label === "Connect" || label === "Test connection")) {
        const result: ProfileCheck = { status: "error", sqlstate: null, presentedFingerprint: null, pinnedFingerprint: null, message };
        setCheck(result); setNote(keyFailure(message, fields) ?? { title: label + " could not complete", message, tone: "error" });
      } else setNote({ title: label + " could not complete", message, tone: "error" });
    } finally { working.current = false; setBusy(""); }
  }
  function leave(action: "close" | "engine") {
    if (working.current) return;
    if (dirty) setConfirmation(action);
    else void perform("Close profile", action === "engine" ? () => select(null) : close);
  }
  function rememberCheck(result: ProfileCheck) {
    if (result.status === "ok" || result.status === "needs_host_key" || result.status === "changed_host_key" || result.pinnedFingerprint || result.presentedFingerprint) {
      setObservation(result);
    }
  }
  function test() {
    if (locked || !valid() || !requireCredential()) return;
    if (freshConnect) { setCheck(null); setNote(null); }
    void perform("Test connection", async () => {
      const result = await profileApi.test(draft.draftId, fields);
      setCheck(result); rememberCheck(result);
      setNote(hostKeyStatus(result) ? checkNote(result, false) : mysql ? mysqlNote(result, mysql.engine, fields.database) : keyProfile ? keyTestNote(result, fields) : checkNote(result, false));
    });
  }
  function requireCredential() {
    if (!usesPassword || attached || legacyPostgresLogin(fields)) return true;
    setNote(credentialTransportChanged ? transportCredentialNote : { title: "Credential required", message: keyProfile ? "Enter the password for this server and ACL user."
      : "Enter a credential for these account and transport settings.", tone: "warn", action: "credential" });
    return false;
  }
  function selectCa() {
    if (locked || !direct || fields.transport === "plain") return;
    void perform("Select certificate authority", async () => {
      const next = await profileApi.selectCA(draft.draftId, fields);
      const returned = withCa(next.fields, caFor(fields));
      if (next.draftId !== draft.draftId || next.profileId !== draft.profileId || next.revision !== draft.revision
        || !matchesSettings(returned, fields)) {
        throw "The selected certificate authority belongs to a different profile draft.";
      }
      setDraft(next); setFields(next.fields);
      if (caFor(next.fields)?.sha256 !== caFor(fields)?.sha256) { setCheck(null); setNote(null); }
    });
  }
  function pin() {
    if (!expected.trim() || observation?.status !== "needs_host_key" || !valid() || locked) return;
    void perform("Verify host key", async () => {
      const result = await profileApi.pin(draft.draftId, fields, expected.trim());
      if (result.status === "ok" && result.pinnedFingerprint) {
        setObservedPin({ scope, fingerprint: result.pinnedFingerprint });
        setExpected(""); setCheck(null); setObservation(result);
      } else if (result.status !== "error" || result.presentedFingerprint !== observation.presentedFingerprint) {
        rememberCheck(result);
      }
      setNote(checkNote(result, true));
    });
  }
  function credential(reconciling = false) {
    if (locked || (reconciling ? !unconfirmed : unconfirmed || !usesPassword || !valid())) return;
    const requested = reconciling ? draft.fields : fields;
    void perform(reconciling ? "Check status" : "Native credential entry", async () => {
      const next = await (reconciling ? profileApi.reconcile : profileApi.credential)(draft.draftId, requested);
      const adoptedNewProfile = reconciling && draft.profileId === null && next.profileId !== null && !next.credentialOutcomeUnconfirmed;
      if (next.draftId !== draft.draftId || (next.profileId !== draft.profileId && !adoptedNewProfile) || next.revision < draft.revision
        || !matchesSettings(next.fields, { ...requested, storage: next.fields.storage })) {
        setNote({ title: "Credential binding unavailable", message: "The native handoff returned a different profile revision. Reopen this profile.", tone: "error" });
        return;
      }
      const changed = next.revision !== draft.revision || next.credentialAttached !== draft.credentialAttached
        || next.credentialSessionOverride !== draft.credentialSessionOverride || next.credentialPending !== draft.credentialPending
        || next.credentialOutcomeUnconfirmed !== draft.credentialOutcomeUnconfirmed || next.fields.storage !== requested.storage;
      const keepEdits = reconciling && JSON.stringify(fields) !== JSON.stringify(requested);
      setDraft(next);
      if (!keepEdits) setFields(next.fields);
      const savedRevisionChanged = adoptedNewProfile || next.revision > draft.revision;
      if (next.profileId && !next.credentialPending && !next.credentialOutcomeUnconfirmed
        && (savedRevisionChanged || (!fieldsEdited && !keepEdits))) {
        setSavedFields(next.fields);
        setSavedCredential({ attached: next.credentialAttached, override: next.credentialSessionOverride });
      }
      if (!changed) {
        // Replacing a temporary or pending value can leave the public attachment status unchanged.
        if (next.credentialPending || next.credentialSessionOverride) {
          setCheck(previous => previous?.status === "ok" ? null : previous);
          setNote(previous => previous?.title === "Connection test passed" || previous?.title.startsWith("Test passed ·") ? null : previous);
        }
        return;
      }
      setCheck(null);
      if (next.credentialOutcomeUnconfirmed) { setNote(null); return; }
      if (next.credentialPending) {
        setNote(reconciling ? { title: "Credential update still pending", message: "The native draft holds the credential. Choose Save profile to try again.", tone: "info" }
          : { title: "Credential ready for this target", message: "Save the profile to keep the credential in the selected storage.", tone: "info" });
      } else if (next.credentialSessionOverride) {
        setNote({ title: "Session-only credential active", message: "The temporary credential expires when DataStratum exits.", tone: "info" });
      } else {
        setNote({ title: reconciling ? "Credential status confirmed" : "Credential status updated",
          message: next.credentialAttached ? "A credential is attached to this saved target." : "This target has no attached credential.", tone: "info" });
      }
      if (next.profileId && !next.credentialPending) await reload();
    });
  }
  async function connect(saved: ProfileDraft, combined: boolean) {
    let next: WorkbenchContext;
    try { next = await profileApi.connect(saved.draftId, saved.fields); }
    catch (reason) {
      // A lost bridge reply can follow a successful native connection.
      if (keyProfile || fields.sqlserver || mysql && !isMysqlDiagnostic(reason)) { await reload(); setRecoverConnection(true); }
      throw reason;
    }
    const current = latestContext.current;
    if ((mysql || combined) && current.state === "connected" && next.state === "connected" && current.target.sessionId !== next.target.sessionId) {
      setNote({ title: "Another session is active", message: "The current workspace session changed while the profile was connecting.", tone: "warn" });
    } else if (next.state === "connected" && confirmsTarget(next.target, saved, saved.fields)
      && (!combined || !next.target.environmentLaunched && next.target.environment.toLowerCase() === saved.fields.environment
        && hostIdentity(next.target.host) === hostIdentity(saved.fields.host) && next.target.port === saved.fields.port
        && next.target.database === initialDatabase(saved.fields))) {
      if (direct || combined) {
        try { await close(); } finally { accept(next); }
      } else {
        accept(next);
        setNote({ title: "Session connected", message: next.target.connectionName + " · " + next.target.database, tone: "pass" });
      }
    } else setNote({ title: "Session not confirmed", message: "The native session does not match this saved profile revision.", tone: "warn" });
    await reload();
  }
  const blocked = differentActive || unknown || !freshConnect && failedCheck || trustBlocked || noVault;
  function primary(connectAfterSave = false) {
    if (working.current || stale) return;
    if (active && activeTarget && draft.profileId) {
      void perform("Disconnect", async () => {
        try {
          if (!await disconnect(activeTarget)) return;
          setCheck(null);
          setNote({ title: "Session disconnected", message: "The local connection profile is available to edit.", tone: "info" });
        } catch (reason) {
          setNote({ title: "Disconnect confirmation unavailable", message: safeMessage(reason), tone: "warn" });
        }
      });
      return;
    }
    if (!valid()) return;
    if (needsSave && !unconfirmed) {
      if (connectAfterSave && (blocked || !requireCredential())) return;
      void perform("Save profile", async connecting => {
        const next = await profileApi.save(draft.draftId, fields);
        if (next.draftId !== draft.draftId || (!next.profileId && !next.credentialOutcomeUnconfirmed) || (draft.profileId && next.profileId !== draft.profileId)
          || (freshConnect || connectAfterSave) && !matchesSettings(next.fields, fields)) {
          await reload();
          setNote({ title: "Save result unavailable", message: "Reopen this profile to verify its saved revision.", tone: "error" });
          return;
        }
        setDraft(next); setFields(next.fields);
        if (next.credentialOutcomeUnconfirmed) { setNote(null); return; }
        setSavedFields(next.fields);
        setSavedCredential({ attached: next.credentialAttached, override: next.credentialSessionOverride });
        await reload();
        if (connectAfterSave) {
          const current = latestContext.current;
          if (!next.profileId || next.revision <= draft.revision || next.credentialPending
            || next.fields.environment !== fields.environment || next.fields.name !== fields.name
            || usesPassword && !legacyPostgresLogin(fields) && !next.credentialAttached
            || current.state !== "disconnected" && current.state !== "profile_closed" && current.state !== "sqlite_closed" && current.state !== "duckdb_closed") {
            setNote({ title: "Profile saved", message: "Check the saved connection and account before connecting.", tone: "warn" });
            return;
          }
          connecting();
          setCheck(null); setNote(null);
          await connect(next, true);
          return;
        }
        setNote(freshConnect ? { title: "Profile saved", message: "Revision " + next.revision + " is saved on this device. "
          + (differentActive ? "The existing workspace session remains active." : fields.sqlserver ? "Choose Connect to open SQL Server."
            : mysql ? "Connect to verify its target and open a session." : "Connect to open a key workspace."), tone: "pass" }
          : { title: "Profile saved on this device", message: differentActive ? "Disconnect the active session before connecting this profile."
          : failedCheck || trustBlocked || noVault ? "Resolve the connection issue and test again." : "Choose Connect to open a database session.", tone: "info" });
      });
    } else if (!needsSave && !unconfirmed && !blocked) {
      if (!requireCredential()) return;
      if (freshConnect) { setCheck(null); setNote(null); }
      void perform("Connect", () => connect(draft, false));
    }
  }
  const shared = { fields, change, locked, invalidField, reject: () => setNote({ title: "Use individual connection fields",
    message: "Enter a hostname and database user separately. Use trusted native entry for the credential.", tone: "warn" }) };
  const transport = <div className="database-transport">
    <label>Database transport
      <select id="database-transport" value={fields.transport ?? "verified_tls"} disabled={locked || unconfirmed}
        onChange={event => change({ ...(event.target.value === "plain" ? withCa(fields, null) : fields),
          transport: event.target.value as ProfileFields["transport"] })}>
        <option value="verified_tls">Verified TLS</option>
        <option value="plain">Plain text</option>
      </select>
    </label>
    {fields.transport === "plain" && <p className="section-copy">{fields.sqlserver ? "The database connection can use plain text when the server permits it. Others on the network can then read the traffic, and the SQL Server login only obscures the saved password, so they can read it too. If SQL Server requires encryption, its certificate and hostname are verified." : fields.ssh
      ? "SSH encrypts traffic to the bastion. The database connection from the bastion is unencrypted: others on that network can read it and can obtain the saved password."
      : "This connection sends database traffic over unencrypted TCP. Others on the network can read it and can obtain the saved password."}</p>}
  </div>;
  const feedback: Note | null = stale ? { title: "Profile revision changed", message: "Another save changed this profile. Reload the saved revision and review its target before continuing.", tone: "warn" }
    : note ?? (credentialTransportChanged ? transportCredentialNote : previousCredential ? usesPassword
      ? { title: "Credential belongs to the saved target", message: "Enter the password for these server and account settings.", tone: "warn", action: "credential" }
      : { title: "Saved credential will be removed", message: "Saving this authentication choice detaches the previous credential.", tone: "info" } : null);
  const primaryText = active ? "Disconnect" : needsSave ? "Save profile" : "Connect";
  const preventsConnect = !needsSave && !active && blocked;
  const offerBoth = needsSave && !active && !differentActive;
  return <>
    <header className="sheet-head"><div className="title-icon"><Icon name={keyProfile ? "stack" : mongo ? "collection" : "database"} /></div>
      <div><div className="eyebrow">{engineLabels[profileEngine(fields)]}</div><h1 id="sheet-title">{draft.profileId ? "Edit connection" : "New connection"}</h1></div>
      {!draft.profileId && <button className="text-button change-engine" disabled={locked} onClick={() => leave("engine")}>Change engine</button>}
      <HelpButton/>
      <button className="icon-button" id="close-profile" aria-label="Close connection setup" disabled={!!busy} onClick={() => leave("close")}><Icon name="close" /></button></header>
    <div className="profile-tabs" role="tablist" aria-label="Profile settings" onKeyDown={navigateTabs}>
      {(["profile", "trust"] as const).map(key => <button key={key} id={`tab-${key}`} role="tab" aria-selected={tab === key}
        aria-controls={`panel-${key}`} tabIndex={tab === key ? 0 : -1} onClick={() => showTab(key)}>
        <Icon name={key === "profile" ? "sliders" : "shield"} />{key === "profile" ? "Profile" : "Transport & trust"}</button>)}
    </div>
    <div className="sheet-body" ref={scroller}><div className="main-panel">
      <section id="panel-profile" role="tabpanel" aria-labelledby="tab-profile" hidden={tab !== "profile"}>
        <ProfilePanel {...shared} vaultAvailable={draft.vaultAvailable} attached={attached} previousCredential={previousCredential} credentialPending={matchesDraft && draft.credentialPending}
          sessionOverride={sessionOverride} unconfirmed={unconfirmed} storageOpen={storageOpen}
          toggleStorage={() => setStorageOpen(open => !open)} credential={() => credential()} transport={tab === "profile" ? transport : null} /></section>
      <section data-guide="security" id="panel-trust" role="tabpanel" aria-labelledby="tab-trust" hidden={tab !== "trust"}>
        {tab === "trust" && transport}
        {direct ? <><DirectTransportPanel fields={fields} locked={locked} pick={selectCa} reset={() => change(withCa(fields, null))} />
          <SshRoutePanel {...shared} pinned={pinned} check={observation} expected={expected} setExpected={setExpected} pin={pin} /></>
          : <TransportPanel {...shared} pinned={pinned} check={observation} expected={expected} setExpected={setExpected} pin={pin} />}</section>
    </div><ConnectionPath fields={fields} active={active} activeTarget={activeTarget} anotherRevision={anotherRevision}
      unknown={unknown} tested={check?.status === "ok"} pinned={pinned} check={freshConnect ? stale ? null : check : observation} /></div>
    {unconfirmed && <div className="profile-feedback" data-tone="warn" role="status"><Icon name="warning" /><div>
      <strong>Credential outcome unconfirmed</strong><p>Check the original native item to confirm the outcome before another credential update.</p></div>
      <button className="text-button" disabled={locked} onClick={() => credential(true)}>Check status</button></div>}
    {(feedback || !unconfirmed && (differentActive || noVault)) && <div className="profile-feedback" data-guide={feedback?.tone === "error" ? "connectionError" : undefined} data-tone={feedback?.tone ?? "warn"} role="status">
      <Icon name={feedback?.tone === "pass" ? "check" : feedback?.tone === "info" ? "info" : "warning"} /><div>
        <strong id="feedback-title">{feedback?.title ?? (noVault ? "System keychain unavailable" : "Another session is active")}</strong>
        <p id="profile-note-message">{feedback?.message ?? (noVault ? "Choose session-only storage in native entry or restore access to the system keychain."
          : "Disconnect the active session before connecting this profile.")}{feedback?.code && <span className="error-code">{feedback.code}</span>}</p></div>
      {stale ? <button className="text-button" disabled={!!busy} onClick={() => setConfirmation("reload")}>Reload revision</button> :
        feedback?.action && (usesPassword || feedback.action !== "credential") && <button id="profile-recovery-action" className="text-button" disabled={locked} onClick={() => {
          const action = feedback.action;
          if (action === "identity") showMysqlIdentity();
          else if (action === "endpoint" || action === "database") showTab("profile", action === "endpoint" ? "db-host" : "db-name");
          else if (action === "credential" || (mongo || fields.sqlserver) && action === "profile" && usesPassword) credential();
          else if (action) showTab(action, "tab-" + action);
        }}>{feedback.action === "credential" ? "Enter password…" : feedback.action === "identity" ? "Identity details" : freshConnect ? feedback.action === "trust" ? "Review trust" : feedback.action === "endpoint" ? "Review endpoint"
          : feedback.action === "database" ? "Review database" : feedback.action === "profile" && !fields.sqlserver ? "Review authentication" : "Enter password…"
          : feedback.action === "trust" ? "Inspect transport" : mongo && usesPassword ? "Enter credential" : "Review authentication"}</button>}
    </div>}
    <footer className="sheet-foot"><div className="profile-state"><Icon name="laptop" /><div>
      <strong>{busy ? busy + "…" : !draft.profileId ? "Unsaved profile" : dirty ? "Unsaved changes" : "Saved on this device"}</strong>
      {direct && draft.profileId ? <small className="show-revision">Profile revision {draft.revision}</small>
        : needsSave && <small>Profile settings stay on this device</small>}</div></div>
      <button id="profile-test" className="btn" disabled={locked || (direct && unconfirmed)} onClick={test}><Icon name="activity" />Test connection</button>
      <button className={offerBoth ? "btn" : "btn primary"} disabled={!!busy || stale || preventsConnect || (unconfirmed && !active) || (unknown && !!draft.profileId)}
        onKeyDown={event => { if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault(); }}
        onClick={event => { if (event.detail < 2) primary(); }}>{primaryText}</button>
      {offerBoth && <button className="btn primary" disabled={!!busy || stale || unconfirmed || blocked}
        onKeyDown={event => { if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault(); }}
        onClick={event => { if (event.detail < 2) primary(true); }}>Save and connect</button>}</footer>
    <dialog ref={confirm} className="profile-confirm" aria-labelledby="discard-heading"
      onCancel={event => { event.preventDefault(); event.stopPropagation(); setConfirmation(null); }}>
      <div className="confirm-body"><h2 id="discard-heading">{confirmation === "reload" ? "Reload saved revision?" : "Discard profile changes?"}</h2>
        <p>{confirmation === "reload" ? "Reopening loads the current saved target and clears pending entries from this draft."
          : "Discarding clears unsaved settings and any credential staged for this draft."}</p></div>
      <footer className="confirm-foot"><button className="btn" autoFocus onClick={() => setConfirmation(null)}>Keep editing</button>
        <button className="btn primary" onClick={() => {
          setConfirmation(null);
          void perform(confirmation === "reload" ? "Reload revision" : "Discard changes",
            confirmation === "reload" ? () => select(draft.profileId) : confirmation === "engine" ? () => select(null) : close);
        }}>{confirmation === "reload" ? "Reload revision" : "Discard changes"}</button></footer>
    </dialog>
  </>;
}
