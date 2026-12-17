import {useEffect,useRef,useState} from "react";
import type {McpAccessProfile} from "../../../packages/contracts/src/index";
import {invoke} from "./native";
import {text} from "./mcp-grant-review";

export function AccessPreferences({clientId,paused,grants,sets,review}:{
  clientId:string;paused?:boolean;grants:{id:string;label:string}[];sets:{id:string;label:string}[];review:(profile:McpAccessProfile)=>void;
}) {
  const [profiles,setProfiles]=useState<McpAccessProfile[]>([]);
  const [skipped,setSkipped]=useState(new Set<string>());
  const grantIds=grants.filter(g=>!skipped.has(g.id)).map(g=>g.id);
  const setIds=sets.filter(g=>!skipped.has(g.id)).map(g=>g.id);
  const valid=grantIds.length<=4 && setIds.length<=4 && grantIds.length+setIds.length>0;
  const [name,setName]=useState("");
  const [problem,setProblem]=useState("");
  const [message,setMessage]=useState("");
  const [remove,setRemove]=useState("");
  const [busy,setBusy]=useState(false);
  const pending=useRef(false), alive=useRef(false);
  async function reload() {
    const next=await invoke<McpAccessProfile[]>("mcp_preferences_list");
    if(alive.current)setProfiles(next);
  }
  useEffect(()=>{
    alive.current=true;
    void reload().catch(()=>{if(alive.current)setProblem("Could not load saved preferences.");});
    return ()=>{alive.current=false;};
  },[]);
  async function act(kind:"save"|"remove"|"reload") {
    if(pending.current)return;
    pending.current=true;setBusy(true);setProblem("");setMessage("");
    try {
      if(kind==="save") await invoke<McpAccessProfile>("mcp_preferences_save",{clientId,name:name.trim(),grantIds,setIds});
      if(kind==="remove") await invoke<void>("mcp_preferences_remove",{profileId:remove});
      if(!alive.current)return;
      setRemove("");if(kind==="save")setName("");
      await reload();
      if(alive.current && kind!=="reload")setMessage(kind==="save"?"Preferences saved.":"Preferences removed.");
    } catch {if(alive.current)setProblem("Could not confirm the saved preferences. Refresh the list to check their state.");}
    finally {pending.current=false;if(alive.current)setBusy(false);}
  }
  return <section className="mcp-card"><header><h2>Saved access preferences</h2><p>Reuse database choices and permissions after pairing. Each session requires a fresh review.</p></header>
    <div className="mcp-section">{profiles.map(profile=><div className="ai-preference-row" key={profile.id}>
      <strong><bdi>{text(profile.name)}</bdi></strong>
      <button disabled={busy || paused} onClick={()=>review(profile)}>Review saved preferences</button>
      {remove===profile.id ? <><button disabled={busy} onClick={()=>void act("remove")}>Confirm removal</button>
        <button disabled={busy} onClick={()=>setRemove("")}>Cancel</button></> :
        <button aria-label={"Remove preferences "+text(profile.name)} disabled={busy} onClick={()=>setRemove(profile.id)}>Remove…</button>}
    </div>)}
    {grants.length+sets.length>0 && <form className="ai-preference-row" onSubmit={e=>{e.preventDefault();if(name.trim() && valid)void act("save");}}>
      <fieldset disabled={busy}><legend>Save preferences for</legend>
        {[...grants,...sets].map(item=><label className="mcp-check" key={item.id}><input type="checkbox"
          checked={!skipped.has(item.id)} onChange={e=>{const next=new Set(skipped);if(e.target.checked)next.delete(item.id);else next.add(item.id);setSkipped(next);}}/>
          <bdi>{text(item.label)}</bdi></label>)}
        <small>Choose up to four individual databases and four database sets. A set with exclusions is saved as Selected databases. Future databases are left out. SQLite files must be selected again manually.</small>
      </fieldset>
      <label>Preference name<input value={name} disabled={busy} onChange={e=>setName(e.target.value)}/></label>
      <button disabled={busy || !name.trim() || !valid}>Save current database preferences</button>
    </form>}
    {!profiles.length && !grants.length && !sets.length && !problem && <p>Share a database on a saved server connection to save preferences. SQLite files must be selected again manually.</p>}
    {problem && <p role="alert">{problem} <button disabled={busy} onClick={()=>void act("reload")}>Refresh list</button></p>}
    {message && <p role="status">{message}</p>}</div></section>;
}
