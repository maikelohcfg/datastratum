import {invoke} from "@tauri-apps/api/core";
import {listen} from "@tauri-apps/api/event";
import {getCurrentWindow} from "@tauri-apps/api/window";
import {useEffect,useRef,useState} from "react";
import {TableDialog} from "./table-forms";
import {nativeMessage} from "./sql-native";

export function ScheduleClose(){
  const [count,setCount]=useState<number|null>(null),[issue,setIssue]=useState(""),[busy,setBusy]=useState(false),pending=useRef(false);
  useEffect(()=>{let live=true;
    const registration=listen("schedule-close-request",async()=>{
      if(!live || pending.current)return;
      try{const runs=await invoke<string[]>("schedule_closing");if(!live)return;
        if(!runs.length){await getCurrentWindow().close();return;}
        setCount(runs.length);setIssue("");}
      catch{if(live){setCount(0);setIssue("DataStratum could not read the current job status.");}}
    },{target:"main"}).catch(()=>null);
    return ()=>{live=false;void registration.then(remove=>remove?.());};
  },[]);
  const decide=async(mode:"keep_open"|"cancel_wait"|"leave_uncertain")=>{if(pending.current)return;pending.current=true;setBusy(true);
    try{await invoke("schedule_shutdown",{mode});if(mode!=="keep_open")await getCurrentWindow().close();setCount(null);setIssue("");}
    catch(e){setIssue(nativeMessage(e,"Shutdown was not confirmed. Check the current job receipts."));}finally{setBusy(false);pending.current=false;}};
  return count!==null ? <TableDialog compact title="Close with a running scheduled job?" close={()=>void decide("keep_open")}
    footer={<><button className="port-button" autoFocus disabled={busy} onClick={()=>void decide("keep_open")}>Keep desktop open</button>
    <button className="port-button" disabled={busy} onClick={()=>void decide("cancel_wait")}>Cancel and wait</button>
    <button className="port-button" disabled={busy} onClick={()=>void decide("leave_uncertain")}>Exit now</button></>}>
    <p>{count>0 && <>{count} scheduled {count===1?"job is":"jobs are"} active. </>}Cancelling waits for the workers. Exiting now can leave their outcomes unconfirmed.</p>
    {issue && <p role="status">{issue}</p>}</TableDialog> : null;
}
