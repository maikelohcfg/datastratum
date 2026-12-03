import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./native";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ProfileCheck, ProfileDraft, ProfileEngine, ProfileFields, ProfileSummary, WorkbenchContext } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";

export const profileApi = {
  open: (profileId: string | null, engine?: ProfileEngine) => invoke<ProfileDraft>("profile_open", { profileId, engine }),
  selectCA: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_select_ca", { draftId, fields }),
  save: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_save", { draftId, fields }),
  credential: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_credential", { draftId, fields }),
  reconcile: (draftId: string, fields: ProfileFields) => invoke<ProfileDraft>("profile_reconcile", { draftId, fields }),
  test: (draftId: string, fields: ProfileFields) => invoke<ProfileCheck>("profile_test", { draftId, fields }),
  pin: (draftId: string, fields: ProfileFields, fingerprint: string) => invoke<ProfileCheck>("profile_pin", { draftId, fields, fingerprint }),
  connect: (draftId: string, fields: ProfileFields) => invoke<WorkbenchContext>("profile_connect", { draftId, fields }),
  disconnect: (profileId: string, sessionId: string) => invoke<void>("profile_disconnect", { profileId, sessionId }),
  discard: (draftId: string) => invoke<void>("profile_discard", { draftId }),
};

export function useProfileList() {
  const available = isTauri();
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
export const environmentLabels = { development: "Development", staging: "Staging", production: "Production" };
export const engineLabels = { postgresql: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey" } as const;
export function profileEngine(fields: ProfileFields): ProfileEngine {
  return fields.key?.engine ?? fields.mysql?.engine ?? (fields.mongo ? "mongodb" : "postgresql");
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
    {profiles.list.map(profile => <button className="saved-profile" key={profile.id}
      aria-label={`Open profile ${profile.fields.name}`} title={`Open profile ${profile.fields.name}`} onClick={() => profiles.open(profile.id)}>
      <span className="server-icon"><Icon name={profile.fields.key ? "stack" : profile.fields.mongo ? "collection" : "database"} /></span>
      <span className="server-name"><strong>{profile.fields.name}</strong><small>{profile.fields.key || profile.fields.mongo || profile.fields.mysql ? engineLabels[profileEngine(profile.fields)] + " · " : ""}{environmentLabels[profile.fields.environment]}
        {profile.id === activeId ? " · Connected" : ""}</small></span><Icon name="edit" />
    </button>)}
    {profiles.after && <button className="text-action more-profiles" disabled={profiles.loading} onClick={profiles.more}>Load more profiles</button>}
  </section>;
}
