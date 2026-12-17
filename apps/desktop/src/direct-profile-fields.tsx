import type { ProfileFields } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";

export function DirectCredentialCard({ attached, previous, pending, session, locked, open, kind }: {
  attached: boolean; previous: boolean; pending: boolean; session: boolean; locked: boolean; open: () => void; kind: "key" | "mysql" | "mongo" | "sqlserver";
}) {
  const store = /Mac/i.test(navigator.platform) ? "macOS Keychain"
    : /Win/i.test(navigator.platform) ? "Windows Credential Manager" : "Linux Secret Service";
  const title = attached ? (pending ? "Credential ready for this draft" : session ? "Session credential attached" : "Device credential attached")
    : previous ? "Entry needed for this target" : "No credential attached";
  const detail = !attached ? (previous ? "The saved credential belongs to the earlier target." : kind === "key" ? "Enter the ACL password in the native window." : "Enter the database password in the native window.")
    : session ? "Available in native memory for this app session." : pending ? `Held in native memory. Saves to ${store} with this profile.` : `Stored in ${store} for this target.`;
  return <div className="credential-card"><span className="credential-icon"><Icon name="key" /></span>
    <div><strong>{title}</strong><p className="caption">{detail}</p></div>
    <button id={kind + "-native-entry"} className="btn small" aria-haspopup="dialog" disabled={locked} onClick={open}>
      <Icon name="external" />Open native entry</button>
  </div>;
}

export function DirectTransportPanel({ fields, locked, pick, reset }: {
  fields: ProfileFields; locked: boolean; pick: () => void; reset: () => void;
}) {
  if (fields.transport === "plain") return null;
  const ca = fields.key?.ca ?? fields.mysql?.ca ?? fields.mongo?.ca ?? fields.sqlserver?.ca;
  const publicRoots = !!(fields.key || fields.mysql);
  return <>
    <div className="section-title"><h2>{fields.ssh ? "Database TLS" : "Direct connection"}</h2></div>
    <div className="trust-box"><span className="credential-icon"><Icon name="shield" /></span>
      <div><strong>Verified TLS</strong><p>The driver verifies the certificate chain and the database hostname before authentication.
        {fields.ssh && " Through the bastion, the certificate must still match this database host."}</p></div></div>
    <div className="field-readonly mongo-host"><span>Certificate hostname</span>
      <div className="static-value mono"><bdi>{fields.host || "Enter a database host"}</bdi></div></div>
    <div className="section-title ruled"><h2>Certificate authority</h2></div>
    <div className="trust-box ca-box"><span className="credential-icon"><Icon name="file" /></span>
      <div><strong><bdi>{ca?.name ?? (publicRoots ? "Public certificate authorities" : "Default trusted roots")}</bdi></strong>
        <p>{publicRoots ? ca ? "Only the certificates in this selected file supply trust roots." : fields.mysql ? "Trusts publicly issued certificates. Choose a file for a private certificate authority." : "The driver uses Mozilla public roots. Choose a file to trust a private CA."
          : ca ? "Private certificate authority selected by the desktop." : "Choose a private CA when your server uses one."}</p></div>
      <button id="pick-ca" className="btn small" aria-haspopup="dialog" disabled={locked} onClick={pick}>Choose CA file…</button></div>
    {ca && <>
      <details className="ca-details"><summary>Certificate authority details</summary><dl>
        <dt>SHA-256 of selected contents</dt>
        {/* Replacing a CA while collapsed can leave a cached, empty WebKit text node. */}
        <dd key={ca.sha256} id="ca-fingerprint" aria-label={ca.sha256}>{ca.sha256}</dd>
      </dl></details>
      <button className="text-button" disabled={locked} onClick={reset}>{publicRoots ? "Use public certificate authorities" : "Use default trusted roots"}</button></>}
  </>;
}
