import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ProfileCheck, ProfileDraft, ProfileEngine, ProfileFields, WorkbenchContext } from "../../../packages/contracts/src/index";
import { ConnectionPath, ProfilePanel, TransportPanel, validateFields, type SettingsTab } from "./connection-fields";
import { MongoTransportPanel } from "./mongo-profile-fields";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { closedProfileMessage, type SessionContext, type Target } from "./native";
import { profileApi } from "./profiles";
import "./connection-sheet.css";

type SheetProps = {
  profileId: string | null; context: SessionContext; close: () => void; reload: () => Promise<void>;
  accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
};
type Note = { title: string; message: string; tone: "info" | "pass" | "warn" | "error"; code?: string; action?: SettingsTab | "credential" };
const safeMessage = (error: unknown) => typeof error === "string" ? error : "The native operation could not be completed.";
function hostIdentity(host: string) {
  if (!host.includes(":")) return host.toLowerCase();
  const bare = host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
  if (/^[a-f\d:.]+$/i.test(bare)) {
    try { return new URL("http://[" + bare + "]").hostname; } catch { /* Incomplete IP while editing. */ }
  }
  return host;
}
const sshScope = (v: ProfileFields) => v.ssh ? JSON.stringify([hostIdentity(v.ssh.host), v.ssh.port, v.ssh.username]) : null;
const credentialScope = (v: ProfileFields) => JSON.stringify([hostIdentity(v.host), v.port, v.database, v.username, v.storage, sshScope(v),
  v.mongo ? [v.mongo.authDatabase ?? v.database, v.mongo.ca?.sha256 ?? null] : null]);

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

export function ConnectionSheet({ profileId, close, ...props }: SheetProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const lease = useRef<string | null>(null);
  const [draft, setDraft] = useState<ProfileDraft | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [selection, setSelection] = useState<{ id: string | null; engine?: ProfileEngine }>({ id: profileId });
  const choosing = !selection.id && !selection.engine;

  useLayoutEffect(() => {
    const previous = document.activeElement;
    const panel = dialog.current!;
    panel.showModal();
    document.getElementById("close-profile")?.focus();
    return () => {
      panel.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus();
      else (document.getElementById("new-connection") ?? document.getElementById("open-commands"))?.focus();
    };
  }, []);
  useEffect(() => {
    if (choosing) return;
    let current = true;
    setError(null);
    void profileApi.open(selection.id, selection.engine).then(value => {
      if (!current) { void profileApi.discard(value.draftId).catch(() => {}); return; }
      if (value.profileId !== selection.id || (selection.engine && (value.fields.mongo ? "mongodb" : "postgresql") !== selection.engine)) {
        void profileApi.discard(value.draftId).catch(() => {});
        setError("The native draft belongs to a different profile.");
        return;
      }
      lease.current = value.draftId;
      setDraft(value);
    }, (reason: unknown) => { if (current) setError(safeMessage(reason)); });
    return () => {
      current = false;
      if (lease.current) { void profileApi.discard(lease.current).catch(() => {}); lease.current = null; }
    };
  }, [selection, choosing, attempt]);

  async function release() {
    if (lease.current) { await profileApi.discard(lease.current); lease.current = null; }
  }
  async function openSelection(id: string | null, engine?: ProfileEngine) {
    await release();
    setDraft(null); setError(null); setSelection({ id, engine });
  }
  useLayoutEffect(() => { if (choosing) document.getElementById("postgres-engine")?.focus(); }, [choosing]);
  const mongo = draft ? !!draft.fields.mongo : selection.engine === "mongodb";
  return <dialog className={`profile-sheet${choosing ? " engine-chooser" : mongo ? " mongo-profile" : ""}`} ref={dialog} aria-labelledby="sheet-title"
    onCancel={event => { event.preventDefault(); document.getElementById("close-profile")?.click(); }}>
    {choosing ? <>
      <header className="sheet-head"><div className="title-icon"><Icon name="plug" /></div>
        <div><h1 id="sheet-title">New connection</h1><p>Select a database engine.</p></div>
        <button id="close-profile" className="icon-button" aria-label="Close engine selection" onClick={close}><Icon name="close" /></button></header>
      <div className="engine-list" aria-label="Database engines">
        {(["postgresql", "mongodb"] as const).map(engine => {
          const pg = engine === "postgresql", label = pg ? "PostgreSQL" : "MongoDB";
          return <button key={engine} id={pg ? "postgres-engine" : "mongo-engine"} className="engine-card"
            aria-label={label} aria-describedby={engine + "-description"} onClick={() => setSelection({ id: null, engine })}>
            <span className="engine-icon"><Icon name={pg ? "table" : "collection"} /></span><span><strong>{label}</strong>
              <small id={engine + "-description"}>{pg ? "Relational database" : "Document database"}</small></span><Icon name="chevron" /></button>;
        })}
      </div></> : draft ? <SheetContents key={draft.draftId} initial={draft} {...props}
      close={async () => { await release(); close(); }} select={openSelection} /> : <>
      <header className="sheet-head"><div className="title-icon"><Icon name="database" /></div>
        <div>{selection.engine && <div className="eyebrow">{mongo ? "MongoDB" : "PostgreSQL"}</div>}<h1 id="sheet-title">{selection.id ? "Edit connection" : "New connection"}</h1></div>
        <button id="close-profile" className="icon-button" aria-label="Close connection setup" onClick={close}><Icon name="close" /></button></header>
      <div className="sheet-pending" role="status">{error ?? "Opening connection profile…"}
        {error && <button className="btn small" onClick={() => setAttempt(n => n + 1)}>Try again</button>}</div>
    </>}
  </dialog>;
}

function SheetContents({ initial, context, close, reload, accept, disconnect, select }: {
  initial: ProfileDraft; context: SessionContext; close: () => Promise<void>;
  reload: () => Promise<void>; accept: (context: WorkbenchContext) => void; disconnect: (target: Target) => Promise<boolean>;
  select: (id: string | null) => Promise<void>;
}) {
  const [draft, setDraft] = useState(initial);
  const [fields, setFields] = useState(initial.fields);
  const [savedFields, setSavedFields] = useState(initial.fields);
  const [savedCredential, setSavedCredential] = useState({ attached: initial.credentialAttached, override: initial.credentialSessionOverride });
  const [tab, setTab] = useState<SettingsTab>("profile");
  const [storageOpen, setStorageOpen] = useState(!initial.vaultAvailable && initial.fields.storage === "native");
  const [check, setCheck] = useState<ProfileCheck | null>(null);
  const [observation, setObservation] = useState<ProfileCheck | null>(null);
  const [observedPin, setObservedPin] = useState<{ scope: string | null; fingerprint: string } | null>(null);
  const [expected, setExpected] = useState("");
  const [note, setNote] = useState<Note | null>(null);
  const [invalidField, setInvalidField] = useState<string>();
  const [busy, setBusy] = useState("");
  const [stale, setStale] = useState(false);
  const [confirmation, setConfirmation] = useState<"close" | "engine" | "reload" | null>(null);
  const working = useRef(false);
  const wasActive = useRef(false);
  const confirm = useRef<HTMLDialogElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const activeTarget = context.state === "connected" ? context.target : null;
  const active = !!draft.profileId && activeTarget?.connectionId === draft.profileId;
  const unknown = context.state === "loading" || context.state === "unavailable";
  const differentActive = !!activeTarget && !active;
  const locked = active || stale || !!busy || (unknown && !!draft.profileId);
  const fieldsEdited = JSON.stringify(savedFields) !== JSON.stringify(fields);
  const dirty = draft.credentialPending || fieldsEdited;
  const needsSave = !draft.profileId || dirty;
  const mongo = !!fields.mongo;
  const matchesDraft = credentialScope(draft.fields) === credentialScope(fields);
  const matchesSaved = !!draft.profileId && credentialScope(savedFields) === credentialScope(fields);
  const attached = matchesDraft ? draft.credentialAttached : matchesSaved && savedCredential.attached;
  const previousCredential = !!draft.profileId && savedCredential.attached && !attached;
  const scope = sshScope(fields);
  const pinned = observation?.pinnedFingerprint ?? (observedPin?.scope === scope ? observedPin.fingerprint : null)
    ?? (scope && scope === sshScope(draft.fields) ? draft.pinnedFingerprint : null);
  const failedCheck = !!check && check.status !== "ok";
  const trustBlocked = !!fields.ssh && (observation?.status === "needs_host_key" || observation?.status === "changed_host_key");
  const sessionOverride = attached && (matchesDraft ? draft.credentialSessionOverride : savedCredential.override);
  const noVault = fields.storage === "native" && !draft.vaultAvailable && !sessionOverride;
  const unconfirmed = draft.credentialOutcomeUnconfirmed;

  useLayoutEffect(() => {
    document.getElementById(initial.fields.mongo ? initial.profileId ? "tab-profile" : "profile-name" : "close-profile")?.focus();
  }, [initial]);
  useLayoutEffect(() => {
    if (confirmation && !confirm.current?.open) confirm.current?.showModal();
    if (!confirmation && confirm.current?.open) confirm.current.close();
  }, [confirmation]);
  useEffect(() => { if (scroller.current) scroller.current.scrollTop = 0; }, [tab]);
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
    if (!fields.mongo || credentialScope(fields) !== credentialScope(next)) setCheck(null);
    setFields(next); setNote(null); setInvalidField(undefined);
  }
  function showTab(next: SettingsTab, focus?: string) {
    setTab(next);
    if (focus) requestAnimationFrame(() => document.getElementById(focus)?.focus());
  }
  function valid() {
    const problem = validateFields(fields);
    setInvalidField(problem?.id);
    if (!problem) return true;
    setNote({ title: "Check the connection fields", message: problem.message, tone: "warn" });
    showTab(problem.tab, problem.id);
    return false;
  }
  async function perform(label: string, operation: () => Promise<void>) {
    if (working.current) return;
    working.current = true; setBusy(label);
    try { await operation(); } catch (reason) {
      const message = safeMessage(reason);
      if (draft.profileId && /profile changed|profile revision changed/i.test(message)) {
        setStale(true); setNote(null);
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
    void perform("Test connection", async () => {
      const result = await profileApi.test(draft.draftId, fields);
      setCheck(result); rememberCheck(result); setNote(checkNote(result, false));
    });
  }
  function requireCredential() {
    if (!mongo || attached) return true;
    setNote({ title: "Credential required", message: "Enter a credential for the current MongoDB target.", tone: "warn", action: "credential" });
    return false;
  }
  function selectCa() {
    if (locked || !fields.mongo) return;
    void perform("Select certificate authority", async () => {
      const next = await profileApi.selectCA(draft.draftId, fields);
      const returned = next.fields.mongo && { ...next.fields, mongo: { ...next.fields.mongo, ca: fields.mongo?.ca ?? null } };
      if (next.draftId !== draft.draftId || next.profileId !== draft.profileId || next.revision !== draft.revision
        || !returned || credentialScope(returned) !== credentialScope(fields)) {
        throw "The selected certificate authority belongs to a different profile draft.";
      }
      setDraft(next); setFields(next.fields);
      if (next.fields.mongo?.ca?.sha256 !== fields.mongo?.ca?.sha256) { setCheck(null); setNote(null); }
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
    if (locked || (reconciling ? !unconfirmed : unconfirmed || !valid())) return;
    const requested = reconciling ? draft.fields : fields;
    void perform(reconciling ? "Check status" : "Native credential entry", async () => {
      const next = await (reconciling ? profileApi.reconcile : profileApi.credential)(draft.draftId, requested);
      const adoptedNewProfile = reconciling && draft.profileId === null && next.profileId !== null && !next.credentialOutcomeUnconfirmed;
      if (next.draftId !== draft.draftId || (next.profileId !== draft.profileId && !adoptedNewProfile) || next.revision < draft.revision
        || credentialScope(next.fields) !== credentialScope({ ...requested, storage: next.fields.storage })) {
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
          setNote(previous => previous?.title === "Connection test passed" ? null : previous);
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
  function primary() {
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
      void perform("Save profile", async () => {
        const next = await profileApi.save(draft.draftId, fields);
        if (next.draftId !== draft.draftId || (!next.profileId && !next.credentialOutcomeUnconfirmed) || (draft.profileId && next.profileId !== draft.profileId)) {
          await reload();
          setNote({ title: "Save result unavailable", message: "Reopen this profile to verify its saved revision.", tone: "error" });
          return;
        }
        setDraft(next); setFields(next.fields);
        if (next.credentialOutcomeUnconfirmed) { setNote(null); return; }
        setSavedFields(next.fields);
        setSavedCredential({ attached: next.credentialAttached, override: next.credentialSessionOverride });
        await reload();
        setNote({ title: "Profile saved on this device", message: differentActive ? "Disconnect the active session before connecting this profile."
          : failedCheck || trustBlocked || noVault ? "Resolve the connection issue and test again." : "Choose Connect to open a database session.", tone: "info" });
      });
    } else if (!needsSave && !unconfirmed && !unknown && !differentActive && !failedCheck && !trustBlocked && !noVault) {
      if (!requireCredential()) return;
      void perform("Connect", async () => {
        const next = await profileApi.connect(draft.draftId, fields);
        if (next.state === "connected" && next.target.connectionId === draft.profileId && next.target.connectionRevision === draft.revision
          && (mongo ? next.target.engine === "MongoDB" : /^PostgreSQL(?: |$)/.test(next.target.engine))) {
          if (mongo) {
            try { await close(); } finally { accept(next); }
          } else {
            accept(next);
            setNote({ title: "Session connected", message: next.target.connectionName + " · " + next.target.database, tone: "pass" });
          }
        } else setNote({ title: "Session not confirmed", message: "The native session does not match this saved profile revision.", tone: "warn" });
        await reload();
      });
    }
  }
  const shared = { fields, change, locked, invalidField, reject: () => setNote({ title: "Use individual connection fields",
    message: "Enter a hostname and database user separately. Use trusted native entry for the credential.", tone: "warn" }) };
  const feedback: Note | null = stale ? { title: "Profile revision changed", message: "Another save changed this profile. Reload the saved revision and review its target before continuing.", tone: "warn" }
    : note ?? (mongo && previousCredential ? { title: "Credential belongs to the saved target", message: "Enter a credential for these authentication and trust settings before testing or connecting.", tone: "warn", action: "credential" } : null);
  const primaryText = active ? "Disconnect" : needsSave ? "Save profile" : "Connect";
  const preventsConnect = !needsSave && !active && (differentActive || unknown || failedCheck || trustBlocked || noVault);
  return <>
    <header className="sheet-head"><div className="title-icon"><Icon name={mongo ? "collection" : "database"} /></div>
      <div><div className="eyebrow">{mongo ? "MongoDB" : "PostgreSQL"}</div><h1 id="sheet-title">{draft.profileId ? "Edit connection" : "New connection"}</h1></div>
      {!draft.profileId && <button className="text-button change-engine" disabled={locked} onClick={() => leave("engine")}>Change engine</button>}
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
          toggleStorage={() => setStorageOpen(open => !open)} credential={() => credential()} /></section>
      <section id="panel-trust" role="tabpanel" aria-labelledby="tab-trust" hidden={tab !== "trust"}>
        {fields.mongo ? <MongoTransportPanel fields={fields} locked={locked} pick={selectCa}
          reset={() => change({ ...fields, mongo: { ...fields.mongo!, ca: null } })} />
          : <TransportPanel {...shared} pinned={pinned} check={observation} expected={expected} setExpected={setExpected} pin={pin} />}</section>
    </div><ConnectionPath fields={fields} active={active} unknown={unknown} tested={check?.status === "ok"} pinned={pinned} check={observation} /></div>
    {unconfirmed && <div className="profile-feedback" data-tone="warn" role="status"><Icon name="warning" /><div>
      <strong>Credential outcome unconfirmed</strong><p>Check the original native item to confirm the outcome before another credential update.</p></div>
      <button className="text-button" disabled={locked} onClick={() => credential(true)}>Check status</button></div>}
    {(feedback || !unconfirmed && (differentActive || noVault)) && <div className="profile-feedback" data-tone={feedback?.tone ?? "warn"} role="status">
      <Icon name={feedback?.tone === "pass" ? "check" : feedback?.tone === "info" ? "info" : "warning"} /><div>
        <strong>{feedback?.title ?? (noVault ? "System keychain unavailable" : "Another session is active")}</strong>
        <p id="profile-note-message">{feedback?.message ?? (noVault ? "Choose session-only storage in native entry or restore access to the system keychain."
          : "Disconnect the active session before connecting this profile.")}{feedback?.code && <span className="error-code">{feedback.code}</span>}</p></div>
      {stale ? <button className="text-button" disabled={!!busy} onClick={() => setConfirmation("reload")}>Reload revision</button> :
        feedback?.action && <button className="text-button" disabled={locked} onClick={() => {
          const action = feedback.action;
          if (action === "credential" || mongo && action === "profile") credential();
          else if (action) showTab(action, "tab-" + action);
        }}>{feedback.action === "trust" ? "Inspect transport" : mongo ? "Enter credential" : "Inspect credential"}</button>}
    </div>}
    <footer className="sheet-foot"><div className="profile-state"><Icon name="laptop" /><div>
      <strong>{busy ? busy + "…" : !draft.profileId ? "Unsaved profile" : dirty ? "Unsaved changes" : "Saved on this device"}</strong>
      {mongo && draft.profileId ? <small className="show-revision">Profile revision {draft.revision}</small>
        : needsSave && <small>Profile settings stay on this device</small>}</div></div>
      <button className="btn" disabled={locked || (mongo && unconfirmed)} onClick={test}><Icon name="activity" />Test connection</button>
      <button className="btn primary" disabled={!!busy || stale || preventsConnect || (unconfirmed && !active) || (unknown && !!draft.profileId)}
        onKeyDown={event => { if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault(); }}
        onClick={event => { if (event.detail < 2) primary(); }}>{primaryText}</button></footer>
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
