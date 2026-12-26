import type { ReactNode } from "react";
import type { ProfileCheck, ProfileDraft, ProfileFields } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { DirectCredentialCard } from "./direct-profile-fields";
import { checkedKeyIdentity, connectedKeyIdentity } from "./key-profile";
import { MysqlIdentityCard } from "./mysql-profile";
import { keyFamily, type Target } from "./native";
import { engineLabels, environmentLabels, initialDatabase, legacyPostgresLogin, profileEngine } from "./profiles";

export type SettingsTab = "profile" | "trust";
export type FieldIssue = { id: string; tab: SettingsTab; message: string };

export function standaloneHost(input: string) {
  if (!input || input.length > 253) return false;
  if (input.includes(":")) {
    const bare = input.startsWith("[") && input.endsWith("]") ? input.slice(1,-1) : input;
    if (!/^[\da-f:.]+$/i.test(bare)) return false;
    try { return !!new URL("http://[" + bare + "]").hostname; } catch { return false; }
  }
  if (/^[.\d]+$/.test(input)) {
    const parts = input.split(".");
    return parts.length === 4 && parts.every(p => /^(?:0|[1-9]\d{0,2})$/.test(p) && Number(p) <= 255);
  }
  return input.replace(/\.$/,"").split(".").every(part => /^[a-z\d](?:[a-z\d_-]{0,61}[a-z\d])?$/i.test(part));
}
export function validateFields(fields: ProfileFields): FieldIssue | undefined {
  const port = (value: number) => Number.isInteger(value) && value >= 1 && value <= 65535;
  const host = (value: string) => !!value.trim() && value === value.trim() && !/[\s/@\\?#]/.test(value);
  const cleanText = (text: string) => text.length > 0 && text.trim() === text && !/[\u0000-\u001f\u007f-\u009f]/.test(text);
  if (fields.key || fields.mysql || fields.sqlserver ? !standaloneHost(fields.host) : !host(fields.host)) return { tab: "profile", id: "db-host", message: "Enter one database hostname or IP address." };
  if (!port(fields.port)) return { tab: "profile", id: "db-port", message: "Enter a database port from 1 to 65535." };
  if (!fields.name.trim() || (fields.key || fields.mysql || fields.sqlserver) && !cleanText(fields.name)) return { tab: "profile", id: "profile-name", message: "Enter a profile name." };
  const needsUser = fields.authentication !== "none" || !(fields.mongo || fields.key);
  if (fields.key) {
    if (fields.database && (!/^(?:0|[1-9]\d{0,9})$/.test(fields.database) || fields.database.length === 10 && fields.database > "2147483647")) {
      return { tab: "profile", id: "db-name", message: "Enter a decimal database index between 0 and 2147483647." };
    }
    if (needsUser && !cleanText(fields.username)) {
      return { tab: "profile", id: "db-user", message: "Enter the ACL username." };
    }
  } else if (fields.sqlserver) {
    if (fields.database && (!cleanText(fields.database) || fields.database.length > 128)) return { tab: "profile", id: "db-name", message: "Enter a valid SQL Server database name." };
    if (!cleanText(fields.username) || fields.username.length > 128) return { tab: "profile", id: "db-user", message: "Enter the SQL login." };
  } else if (fields.mysql) {
    if (fields.database && (!cleanText(fields.database) || Array.from(fields.database).length > 64)) return { tab: "profile", id: "db-name", message: "Enter a database name of up to 64 characters." };
    const limit = fields.mysql.engine === "mysql" ? 32 : 128;
    if (!cleanText(fields.username) || Array.from(fields.username).length > limit) return { tab: "profile", id: "db-user", message: "Enter a database user of up to " + limit + " characters." };
  } else {
    if (needsUser && !fields.username.trim()) return { tab: "profile", id: "db-user", message: "Enter the database user." };
  }
  if (fields.mongo) {
    const database = (name: string) => name.length > 0 && name.trim() === name && new TextEncoder().encode(name).length < 64
      && !/[ .$"/\\\u0000-\u001f\u007f]/.test(name);
    if (fields.database && !database(fields.database)) return { tab: "profile", id: "db-name", message: "Enter a valid MongoDB database name." };
    if (needsUser && !database(fields.mongo.authDatabase ?? initialDatabase(fields))) {
      return { tab: "profile", id: "auth-db", message: "Enter a valid authentication database." };
    }
  }
  if (fields.ssh) {
    if (!host(fields.ssh.host)) return { tab: "trust", id: "ssh-host", message: "Enter one bastion hostname or IP address." };
    if (!port(fields.ssh.port)) return { tab: "trust", id: "ssh-port", message: "Enter an SSH port from 1 to 65535." };
    if (!fields.ssh.username.trim()) return { tab: "trust", id: "ssh-user", message: "Enter the SSH user." };
  }
}

function Field({ label, id, value, change, disabled, readOnly, invalidField, placeholder, maxLength, reject, host, endpoint, mono = true, digits, help, required = true }: {
  label: string; id: string; value: string | number; change: (value: string) => void; disabled: boolean;
  placeholder?: string; maxLength?: number; reject: () => void; host?: boolean; endpoint?: (host: string, port: number) => void; mono?: boolean; readOnly?: boolean; invalidField?: string; digits?: boolean; help?: string; required?: boolean;
}) {
  const numeric = typeof value === "number";
  function unsupported(text: string) {
    return /[a-z][a-z0-9+.-]*:\/\/|[^\s:/]+:[^\s/@]+@/i.test(text) || !!host && /[\s/@\\?#]/.test(text);
  }
  return <label htmlFor={id}>{label}<input id={id} className={mono ? "mono" : undefined} disabled={disabled} readOnly={readOnly}
    aria-invalid={invalidField === id || undefined} aria-describedby={invalidField === id ? "profile-note-message" : help} inputMode={digits ? "numeric" : undefined}
    type={numeric ? "number" : "text"} value={numeric && value === 0 ? "" : value} min={numeric ? 1 : undefined}
    max={numeric ? 65535 : undefined} step={numeric ? 1 : undefined} maxLength={maxLength} required={required} autoComplete="off"
    spellCheck={false} placeholder={placeholder} onPaste={event => {
      const text = event.clipboardData.getData("text/plain");
      if (unsupported(text)) { event.preventDefault(); reject(); return; }
      if (endpoint && event.currentTarget.selectionStart === 0 && event.currentTarget.selectionEnd === String(value).length) {
        const pair = /^(\[[\da-f:.]+\]|[^:]+):(\d{1,5})$/i.exec(text);
        if (pair && standaloneHost(pair[1]) && Number(pair[2]) > 0 && Number(pair[2]) <= 65535) {
          event.preventDefault();
          endpoint(pair[1], Number(pair[2]));
        }
      }
    }} onChange={event => { if (unsupported(event.target.value)) reject(); else change(event.target.value); }} /></label>;
}

type SharedFields = {
  fields: ProfileFields; change: (next: ProfileFields) => void; locked: boolean; invalidField?: string; reject: () => void;
};

export function ProfilePanel({ fields, change, locked, invalidField, reject, vaultAvailable, attached, previousCredential, credentialPending, sessionOverride,
  unconfirmed, storageOpen, toggleStorage, credential, transport }: SharedFields & {
  vaultAvailable: boolean; attached: boolean; previousCredential: boolean; credentialPending: boolean; sessionOverride: boolean; unconfirmed: boolean;
  storageOpen: boolean; toggleStorage: () => void; credential: () => void;
  transport: ReactNode;
}) {
  const entry = { disabled: locked, invalidField, reject };
  const session = fields.storage === "session";
  const missing = !session && !vaultAvailable;
  const usesPassword = fields.authentication !== "none";
  const needsUser = usesPassword || !(fields.mongo || fields.key);
  const legacyPostgres = legacyPostgresLogin(fields);
  const direct = !!(fields.key || fields.mongo || fields.mysql || fields.sqlserver);
  const sameAuthDatabase = fields.mongo?.authDatabase == null;
  return <>
    <div className="fields endpoint-fields">
      <Field {...entry} label="Database host" id="db-host" value={fields.host} change={host => change({ ...fields, host })}
        host endpoint={(host, port) => change({ ...fields, host, port })} maxLength={253} placeholder={fields.key ? "cache.example.test" : fields.mongo ? "mongo.example.test" : fields.mysql ? "reports.example.test" : "db.example.test"} />
      <Field {...entry} label="Port" id="db-port" value={fields.port} change={value => change({ ...fields, port: Number(value) })} />
    </div>
    <div className="fields account-fields">
      <Field {...entry} label={fields.key ? "Logical database" : fields.mysql ? "Target database" : "Database"} id="db-name" value={fields.database}
        digits={!!fields.key} help="db-help" required={false}
        change={value => change({ ...fields, database: fields.key && /^\d+$/.test(value) ? value.replace(/^0+(?=\d)/, "") : value })}
        placeholder={fields.key ? "0" : fields.mongo ? "admin" : fields.mysql ? "No default database" : fields.sqlserver ? "master" : "postgres"} />
      <label>Authentication<select id="authentication-mode" value={legacyPostgres ? "legacy" : fields.authentication ?? "password"} disabled={locked || unconfirmed}
        onChange={event => {
          const authentication = event.target.value as "none" | "password";
          const anonymous = authentication === "none" && (fields.key || fields.mongo);
          change({ ...fields, authentication, username: anonymous ? "" : fields.username,
            ...(anonymous && fields.mongo ? { mongo: { ...fields.mongo, authDatabase: null } } : {}) });
        }}>
        {legacyPostgres && <option value="legacy" disabled>Existing PostgreSQL settings</option>}
        <option value="password">{fields.sqlserver ? "SQL login password" : "Password"}</option>
        {!fields.sqlserver && <option value="none">{fields.key || fields.mongo ? "No authentication" : "Connect without a password"}</option>}
      </select></label>
    </div>
    <p className="db-help" id="db-help">{fields.key ? initialDatabase(fields) === "0" ? "DB 0 is the default on a fresh connection."
      : "Test and Connect request SELECT for the specified database." : fields.mysql ? "Leave the database blank to connect without selecting one."
      : "Leave the database blank to connect to " + (fields.mongo ? "admin." : fields.sqlserver ? "master." : "postgres.")}</p>
    {legacyPostgres && <p className="caption">Uses the attached password when available. PostgreSQL may allow this account without a password.</p>}
    <div className="fields login-fields">
      {needsUser && <Field {...entry} label={fields.key ? "ACL user" : fields.sqlserver ? "SQL login" : "Database user"} id="db-user" value={fields.username}
        change={username => change({ ...fields, username })} placeholder={fields.key ? "ACL username" : fields.mysql ? "report_reader" : fields.mongo ? "Database user" : fields.sqlserver ? "Login name" : "Role name"} />}
      {transport}
    </div>
    {fields.mongo && usesPassword && <div className="auth-row">
      <Field {...entry} label="Authentication database" id="auth-db" value={fields.mongo.authDatabase ?? initialDatabase(fields)}
        readOnly={sameAuthDatabase} change={authDatabase => change({ ...fields, mongo: { ...fields.mongo!, authDatabase } })} />
      <label className="same-database"><input type="checkbox" id="same-auth" disabled={locked} checked={sameAuthDatabase}
        onChange={event => change({ ...fields, mongo: { ...fields.mongo!, authDatabase: event.target.checked ? null : initialDatabase(fields) } })} />Same as database</label>
    </div>}

    {usesPassword && (direct ? <DirectCredentialCard attached={attached} previous={previousCredential} pending={credentialPending}
      kind={fields.key ? "key" : fields.mysql ? "mysql" : fields.sqlserver ? "sqlserver" : "mongo"} session={session || sessionOverride} locked={locked || unconfirmed} open={credential} /> : <>
    <div className="credential-card"><span className="credential-icon"><Icon name="key" /></span>
      <div><strong>{sessionOverride ? "Session-only override" : missing ? "System keychain unavailable" : session ? "Session only" : "System keychain"}</strong>
        <p className="caption">{unconfirmed ? "Credential update awaiting confirmation." : sessionOverride ? "The temporary credential expires at app exit."
          : missing ? "Choose a storage option in native entry." : !attached ? "No credential attached to this target."
          : credentialPending ? "Credential ready for this target." : session ? "Credential available until app exit." : "Credential stored on this device."}</p></div>
      <button className="btn small" disabled={locked || unconfirmed} onClick={credential}>Enter password…<Icon name="external" /></button>
    </div>
    <button className="text-button storage-options" aria-expanded={storageOpen} aria-controls="storage-box" onClick={toggleStorage}>
      Storage options<Icon name="chevron" /></button>
    {storageOpen && <div id="storage-box"><label htmlFor="storage-choice">Credential storage</label>
      <select id="storage-choice" value={fields.storage} disabled={locked}
        onChange={event => change({ ...fields, storage: event.target.value as ProfileFields["storage"] })}>
        <option value="native" disabled={!vaultAvailable}>System keychain · This device</option>
        <option value="session">Session only · Until app exit</option>
      </select><p className="caption">{session ? "The credential is cleared when DataStratum exits. Profile settings stay on this device."
        : missing ? "The system keychain is unavailable. You can explicitly choose session-only storage."
          : "The operating system stores the credential on this device."}</p></div>}</>)}
    <div className="fields identity-fields">
      <Field {...entry} label="Profile name" id="profile-name" value={fields.name} change={name => change({ ...fields, name })}
        maxLength={70} placeholder={fields.key ? "Commerce cache" : fields.mysql ? "Commerce reporting" : "e.g. Commerce staging"} mono={false} />
      <label>Environment<select aria-label="Environment" value={fields.environment} disabled={locked}
        onChange={event => change({ ...fields, environment: event.target.value as ProfileFields["environment"] })}>
        {Object.entries(environmentLabels).map(([key, name]) => <option key={key} value={key}>{name}</option>)}</select></label>
    </div>
  </>;
}

type RouteProps = SharedFields & {
  pinned: string | null; check: ProfileCheck | null; expected: string; setExpected: (value: string) => void; pin: () => void;
};

export function TransportPanel(props: RouteProps) {
  const { fields } = props;
  return <>
    {fields.transport !== "plain" && <>
    <div className="section-title"><h2>Database TLS</h2><span className="plain-status"><Icon name="lock" />Full verification</span></div>
    <p className="section-copy">Verify the server certificate chain and the logical database hostname on every connection.</p>
    <div className="info-list"><div><span>Certificate hostname</span><strong className="mono">{fields.host || "Enter database host"}</strong></div>
      <div><span>Trusted authorities</span><strong>System trust store</strong></div></div>
    <p className="helper">An SSH tunnel changes the route. The certificate must still match the database host.</p>
    </>}
    <SshRoutePanel {...props} />
  </>;
}

/** The pinned bastion route shared by every saved network engine. */
export function SshRoutePanel({ fields, change, locked, invalidField, reject, pinned, check, expected, setExpected, pin }: RouteProps) {
  const ssh = fields.ssh;
  const changed = check?.status === "changed_host_key";
  const first = check?.status === "needs_host_key" && !!check.presentedFingerprint;
  const entry = { disabled: locked, invalidField, reject };
  return <>
    <div className="section-title ruled"><h2>SSH tunnel</h2>
      <label className="route-switch"><input type="checkbox" checked={!!ssh} disabled={locked}
        onChange={event => change({ ...fields, ssh: event.target.checked ? { host: "", port: 22, username: "" } : null })} />
        <span className="switch-track" aria-hidden="true" />Use bastion</label></div>
    {ssh ? <>
      <div className="fields endpoint-fields"><Field {...entry} label="Bastion host" id="ssh-host" value={ssh.host}
        change={host => change({ ...fields, ssh: { ...ssh, host } })} host maxLength={253} />
        <Field {...entry} label="SSH port" id="ssh-port" value={ssh.port}
          change={value => change({ ...fields, ssh: { ...ssh, port: Number(value) } })} /></div>
      <div className="fields"><Field {...entry} label="SSH user" id="ssh-user" value={ssh.username}
        change={username => change({ ...fields, ssh: { ...ssh, username } })} />
        <div className="field-readonly"><span>SSH authentication</span><span className="static-value"><Icon name="key" />Local SSH agent</span></div></div>
      <div className="key-box" data-tone={changed ? "error" : first ? "warn" : "info"}>
        <div className="key-head"><Icon name={changed || first ? "warning" : "fingerprint"} /><strong id="key-heading" tabIndex={-1}>
          {changed ? "SSH host key changed" : first ? "Unknown SSH host key" : pinned ? "Pinned SSH host key" : "No pinned SSH host key"}</strong></div>
        <p className="caption">{changed ? "Connection blocked. Ask the bastion administrator to verify the change independently."
          : first ? "Compare the full public fingerprint with an independent source. A match pins this bastion on this device."
            : pinned ? "This fingerprint is pinned to the bastion." : "Test the connection to inspect the key presented by this bastion."}</p>
        <dl className="fingerprints">{pinned && <><dt>Pinned</dt><dd><code>{pinned}</code></dd></>}
          {check?.presentedFingerprint && <><dt>Presented</dt><dd><code>{check.presentedFingerprint}</code></dd></>}</dl>
        {first && <div className="first-trust"><label htmlFor="expected-fingerprint">Expected SHA256 fingerprint from your administrator</label>
          <input id="expected-fingerprint" className="mono" autoComplete="off" spellCheck={false} value={expected} disabled={locked}
            maxLength={120} placeholder="SHA256:…" onChange={event => setExpected(event.target.value)} />
          <button className="btn small" disabled={locked || !expected.trim()} onClick={pin}>Compare and trust this host</button></div>}
      </div>
      {(fields.key || fields.mysql || fields.mongo) && <p className="helper">Every session this profile opens, including query and data tabs, uses its own channel through this bastion.</p>}
    </> : <p className="helper direct-note">{fields.transport === "plain" ? "Direct connection over unencrypted TCP."
      : "Traffic goes directly to the database endpoint using verified TLS."}</p>}
  </>;
}

export function ConnectionPath({ fields, active, activeTarget, anotherRevision, unknown, tested, pinned, check }: {
  fields: ProfileDraft["fields"]; active: boolean; activeTarget: Target | null; anotherRevision: boolean; unknown: boolean; tested: boolean; pinned: string | null; check: ProfileCheck | null;
}) {
  const database = initialDatabase(fields);
  const usesPassword = fields.authentication !== "none";
  const route = fields.ssh ? "Through bastion" : "Direct";
  const transport = fields.transport === "plain" ? (fields.ssh ? "No database TLS" : "Unencrypted TCP") : "Verified TLS";
  const address = fields.host.includes(":") && !fields.host.startsWith("[") ? `[${fields.host}]` : fields.host;
  const keyIdentity = fields.key && (active && activeTarget ? connectedKeyIdentity(activeTarget.engine) : checkedKeyIdentity(check, fields.key.engine));
  const pinnedTarget = activeTarget && (keyFamily(activeTarget.engine) ? "DB " : "") + activeTarget.database + " · revision " + activeTarget.connectionRevision;
  return <aside className="summary" aria-label="Connection path">
    <div className="summary-heading"><Icon name="route" /><h2>Connection path</h2></div>
    <div className="profile-target-name">{fields.name.trim() || (fields.key || fields.mongo || fields.mysql ? "Untitled connection" : "Untitled profile")}</div>
    <div className="profile-target-tag" data-environment={fields.environment}>
      <Icon name={fields.environment === "production" ? "shield" : "flag"} />{environmentLabels[fields.environment]}</div>
    <ol className="route-list">
      <li><span className="route-point"><Icon name="laptop" /></span><div><strong>This device</strong><small>DataStratum Desktop</small></div></li>
      {fields.ssh && <li><span className="route-point"><Icon name="server" /></span><div><strong>SSH bastion</strong>
        <code>{fields.ssh.host || "Enter bastion host"}</code><small>{check?.status === "changed_host_key" ? "Host key mismatch"
          : pinned ? "Pinned SSH host key" : "Host key trust required"}</small></div></li>}
      <li><span className="route-point end"><Icon name={fields.key ? "stack" : fields.mongo ? "collection" : "database"} /></span><div><strong>{engineLabels[profileEngine(fields)]}</strong>
        <code>{fields.host ? <>{address}<wbr/><span className="route-port">:{fields.port || "…"}</span></> : "Enter database host"}</code><small>{route} · {transport}</small></div></li>
    </ol>
    {fields.mongo && <dl className="mongo-target-summary">
      <dt>Database</dt><dd><bdi>{database}</bdi></dd>
      {usesPassword ? <><dt>Authenticate in</dt><dd><bdi>{fields.mongo.authDatabase ?? database}</bdi></dd>
        <dt>Database user</dt><dd><bdi>{fields.username || "—"}</bdi></dd></> : <><dt>Authentication</dt><dd>No authentication</dd></>}</dl>}
    {keyIdentity && <dl className="key-target-summary"><dt>Logical database</dt><dd><bdi>DB {database}</bdi></dd>
      {usesPassword ? <><dt>ACL user</dt><dd><bdi>{fields.username || "—"}</bdi></dd></> : <><dt>Authentication</dt><dd>No authentication</dd></>}<dt>Server identity</dt><dd id="summary-identity" data-state={keyIdentity.state}>{keyIdentity.text}</dd></dl>}
    {fields.mysql && <>
      <dl className="key-target-summary mysql-target-summary"><dt>Target database</dt><dd id="summary-db"><bdi>{database || "No default database"}</bdi></dd>
        <dt>Database user</dt><dd id="summary-user"><bdi>{fields.username || "—"}</bdi></dd></dl>
      <MysqlIdentityCard engine={fields.mysql.engine} identity={active ? activeTarget?.mysqlIdentity : check?.mysqlIdentity} />
    </>}
    {fields.sqlserver && <dl className="key-target-summary">
      <dt>Database</dt><dd><bdi>{database}</bdi></dd>
      <dt>SQL login</dt><dd><bdi>{fields.username || "—"}</bdi></dd>
      {activeTarget && active && <><dt>Session</dt><dd><bdi>{activeTarget.engine}</bdi></dd></>}
    </dl>}
    <div className="session-card"><span className="session-icon"><Icon name="plug" /></span><div>
      <strong>{active ? "Connected" : unknown ? "Session unavailable" : anotherRevision ? "Another revision is connected" : (fields.key || fields.mysql) && activeTarget ? "Another profile is connected" : "Disconnected"}</strong><p className="caption">
        {unknown ? "The current session could not be confirmed." : fields.key || fields.mysql ? active ? pinnedTarget + ". Disconnect to edit this profile." : activeTarget
          ? activeTarget.connectionName + " · " + pinnedTarget + ". Disconnect that session before connecting here." : fields.mysql ? "No active workspace session." : "Test closes its temporary connection."
          : active ? "Disconnect to edit this profile." : tested ? "Last test passed. Test session closed." : fields.mongo ? "A test closes its temporary session." : "No active session for this profile."}</p></div></div>
  </aside>;
}
