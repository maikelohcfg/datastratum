import { isTauri } from "@tauri-apps/api/core";
import { invoke, WorkspaceKey } from "./native";
import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ProfileCheck, ProfileDraft, ProfileEngine, ProfileFields, ProfileSummary, WorkbenchContext } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { DescribedChoice } from "./described-choice";

const scopedProfileApi = (workspace?: string | null) => ({
  open: (profileId: string | null, engine?: ProfileEngine) => invoke<ProfileDraft>("profile_open", { profileId, engine }, { workspace }),
  selectCA: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_select_ca", { draftId, fields }, { workspace }),
  save: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_save", { draftId, fields }, { workspace }),
  credential: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_credential", { draftId, fields }, { workspace }),
  reconcile: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_reconcile", { draftId, fields }, { workspace }),
  test: (draftId: string, fields: ProfileFields) => invoke<ProfileCheck>("profile_test", { draftId, fields }, { workspace }),
  pin: (draftId: string, fields: ProfileFields, fingerprint: string) => invoke<ProfileCheck>("profile_pin", { draftId, fields, fingerprint }, { workspace }),
  connect: (draftId: string, fields: ProfileFields) => invoke<WorkbenchContext>("profile_connect", { draftId, fields }, { workspace }),
  disconnect: (profileId: string, sessionId: string) => invoke<void>("profile_disconnect", { profileId, sessionId }, { workspace }),
  discard: (draftId: string) => invoke<void>("profile_discard", { draftId }, { workspace }),
});

export const profileApi = scopedProfileApi();

export function useScopedProfileApi() {
  const workspace = useContext(WorkspaceKey);
  return useMemo(() => scopedProfileApi(workspace), [workspace]);
}

export function useProfileList(enabled = true) {
  const available = isTauri() && enabled;
  const [list, setList] = useState<ProfileSummary[]>([]);
  const [failed, setFailed] = useState(false);
  const [after, setAfter] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const generation = useRef(0);
  const fetchPage = useCallback(async (cursor: string | null) => {
    if (!available) return;
    const ticket = ++generation.current;
    setLoading(true);
    try {
      const result = await invoke<ProfileSummary[]>("profiles_list", { after: cursor });
      if (generation.current !== ticket) return;
      if (result.length > 100 || (cursor !== null && result.some(value => value.id <= cursor))) throw new Error();
      setList(previous => cursor ? [...previous, ...result] : result);
      setAfter(result.length === 100 ? result[result.length - 1].id : null);
      setFailed(false);
    } catch {
      if (generation.current === ticket) {
        if (!cursor) { setList([]); setAfter(null); }
        setFailed(true);
      }
    } finally {
      if (generation.current === ticket) setLoading(false);
    }
  }, [available]);
  const reload = useCallback(() => fetchPage(null), [fetchPage]);
  const more = () => { if (after && !loading) void fetchPage(after); };
  useEffect(() => { void reload(); return () => { generation.current++; }; }, [reload]);
  return { available, list, failed, reload, more, after, loading };
}

export type ExplorerProfiles = ReturnType<typeof useProfileList> & { open: (id: string | null) => void };
export const savedProfileApi = {
  connect: (profile: ProfileSummary, workspace: string) => invoke<WorkbenchContext>("profile_connect_saved",
    { profileId: profile.id, revision: profile.revision }, { workspace }),
  rename: (profile: ProfileSummary, name: string) => invoke<void>("profile_rename",
    { profileId: profile.id, revision: profile.revision, name }),
  remove: (profile: ProfileSummary) => invoke<boolean>("profile_remove", { profileId: profile.id, revision: profile.revision }),
};

export function savedConnectionIssue(message: string, status?: string) {
  if (status === "needs_host_key" || status === "changed_host_key" || status === "tls_error"
    || /^(Compare the presented host fingerprint|The bastion host key changed|TLS verification failed|The TLS handshake failed)/.test(message)) return "trust";
  if (/^(Use native entry to attach a credential|credential does not exist|credential storage is unavailable|System credential storage is unavailable)/i.test(message)) return "credential";
  return null;
}
export const environmentLabels = { development: "Development", staging: "Staging", production: "Production" };
export const engineLabels = { postgresql: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlserver: "SQL Server", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey" } as const;
export function profileEngine(fields: ProfileFields): ProfileEngine {
  return fields.key?.engine ?? fields.mysql?.engine ?? (fields.sqlserver ? "sqlserver" : fields.mongo ? "mongodb" : "postgresql");
}

export function initialDatabase(fields: ProfileFields): string {
  return fields.database || (fields.key ? "0" : fields.mongo ? "admin" : fields.mysql ? "" : fields.sqlserver ? "master" : "postgres");
}

export function profileEndpoint(fields: ProfileFields) {
  const host = fields.host.includes(":") && !fields.host.startsWith("[") ? "[" + fields.host + "]" : fields.host;
  return [host + ":" + fields.port, initialDatabase(fields), fields.username].filter(Boolean).join(" / ");
}

export function savedLabel(profile: ProfileSummary, list: ProfileSummary[]) {
  const { name } = profile.fields;
  return list.some(p => p.id !== profile.id && p.fields.name === name)
    ? name + " · " + profileEndpoint(profile.fields) : name;
}

export function legacyPostgresLogin(fields: ProfileFields): boolean {
  return profileEngine(fields) === "postgresql" && fields.authentication == null
    && fields.transport !== "plain" && fields.credentialScope !== "server";
}

export function NewConnection({ profiles }: { profiles: ExplorerProfiles }) {
  return profiles.available ? <button id="new-connection" className="icon-button" aria-label="New connection" title="New connection"
    onClick={() => profiles.open(null)}><Icon name="plus" /></button> : null;
}

export function SavedProfiles({ profiles, activeId }: { profiles: ExplorerProfiles; activeId?: string }) {
  if (!profiles.available || (!profiles.list.length && !profiles.failed)) return null;
  return <section className="saved-profiles" aria-label="Saved profiles">
    <h2 className="side-section">Saved profiles</h2>
    {profiles.failed && <div className="tree-note" role="status">Couldn’t load saved profiles.{" "}
      <button className="text-action" disabled={profiles.loading} onClick={() => void profiles.reload()}>Reload profiles</button></div>}
    {profiles.list.map(({ fields, id }) => <DescribedChoice className="saved-profile" key={id}
      aria-label={`Open profile ${fields.name}`} title={`Open profile ${fields.name}`} onClick={() => profiles.open(id)}
      icon={<span className="server-icon"><Icon name={fields.key ? "stack" : fields.mongo ? "collection" : "database"} /></span>}
      trailingIcon={<Icon name="edit" />} textClassName="server-name"
      description={[engineLabels[profileEngine(fields)], environmentLabels[fields.environment], id === activeId ? "Connected" : ""].filter(Boolean).join(" · ")}>
      {fields.name}
    </DescribedChoice>)}
    {profiles.after && <button className="text-action more-profiles" disabled={profiles.loading} onClick={profiles.more}>Load more profiles</button>}
  </section>;
}
