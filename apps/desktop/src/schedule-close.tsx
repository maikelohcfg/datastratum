import { invoke, workbenchWindowLabel } from "./native";
import {listen} from "@tauri-apps/api/event";
import {useEffect,useRef,useState} from "react";
import type {ScheduleCloseQuestion,ScheduleShutdownMode} from "../../../packages/contracts/src/index";
import {TableDialog} from "./table-forms";
import {nativeMessage} from "./sql-native";

// DataStratum asks natively if this page does not confirm the question within a few
// seconds: asking for the runs with the question's ticket is that confirmation. A page
// that starts while a question is open, after a reload, asks for it.
export function ScheduleClose(){
  const [count,setCount]=useState<number|null>(null),[issue,setIssue]=useState(""),[busy,setBusy]=useState(false),pending=useRef(false),ticket=useRef("");
  useEffect(()=>{let live=true;
    const show=async(question:ScheduleCloseQuestion|null)=>{
      if(!question || !live || pending.current)return;
      try{const runs=await invoke<string[]|null>("schedule_closing",{ticket:question.ticket});if(!live)return;
        // Already asked natively, or no longer the open question: show nothing, and take
        // down a dialog this page showed for it before it stopped responding.
        if(runs===null){if(ticket.current===question.ticket)setCount(null);return;}
        ticket.current=question.ticket;
        if(!runs.length){await invoke("workbench_window_close");return;}
        setCount(runs.length);setIssue("");}
      catch{if(live){ticket.current=question.ticket;setCount(0);setIssue("DataStratum could not read the current job status.");}}
    };
    const registration=listen<ScheduleCloseQuestion>("schedule-close-request",event=>void show(event.payload),{target:workbenchWindowLabel()}).catch(()=>null);
    void invoke<ScheduleCloseQuestion|null>("schedule_close_pending").then(show,()=>null);
    return ()=>{live=false;void registration.then(remove=>remove?.());};
  },[]);
  const decide=async(mode:ScheduleShutdownMode)=>{if(pending.current)return;pending.current=true;setBusy(true);
    try{await invoke("schedule_shutdown",{ticket:ticket.current,mode});if(mode!=="keep_open")await invoke("workbench_window_close");setCount(null);setIssue("");}
    catch(e){setIssue(nativeMessage(e,"Shutdown was not confirmed. Check the current job receipts."));}finally{setBusy(false);pending.current=false;}};
  return count!==null ? <TableDialog compact title="Close with a running scheduled job?" close={()=>void decide("keep_open")}
    footer={<><button className="port-button" autoFocus disabled={busy} onClick={()=>void decide("keep_open")}>Keep desktop open</button>
    <button className="port-button" disabled={busy} onClick={()=>void decide("cancel_wait")}>Cancel and wait</button>
    <button className="port-button" disabled={busy} onClick={()=>void decide("leave_uncertain")}>Exit now</button></>}>
    <p>{count>0 && <>{count} scheduled {count===1?"job is":"jobs are"} active. </>}Cancelling waits for the workers. Exiting now can leave their outcomes unconfirmed.</p>
    {issue && <p role="status">{issue}</p>}</TableDialog> : null;
}
