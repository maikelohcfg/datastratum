import {useCallback,useEffect,useRef,useState} from "react";
import type {PortableWorkspaceView} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {portableApi} from "./portable-workspace-native";

function message(error:unknown) {
  return catalogText(typeof error==="string" ? error : error instanceof Error ? error.message :
    "DataStratum could not read the reviewed workspace.").text;
}
export function usePortableWorkspace(){
  const [opened,setOpened]=useState(false),[view,setView]=useState<PortableWorkspaceView|null>(null);
  const [notice,setNotice]=useState(""),[available,setAvailable]=useState(true),[busy,setBusy]=useState(false);
  const current=useRef(view),writing=useRef(false),reading=useRef(false),sequence=useRef(0);
  current.current=view;
  useEffect(()=>()=>{sequence.current++;},[]);
  const install=useCallback((v:PortableWorkspaceView)=>{
    current.current=v;setView(v);setAvailable(true);setNotice("");
  },[]);
  const refresh=useCallback(async()=>{
    const id=current.current?.id;
    if(!id || reading.current || writing.current)return;
    const ticket=++sequence.current;reading.current=true;
    try{
      const v=await portableApi.state(id);if(ticket===sequence.current)install(v);
    }catch(e){if(ticket===sequence.current){setAvailable(false);setNotice(message(e));}}
    finally{reading.current=false;}
  },[install]);
  const act=useCallback(async(run:()=>Promise<PortableWorkspaceView|null|void>)=>{
    if(writing.current)return;
    const ticket=++sequence.current;writing.current=true;setBusy(true);setNotice("");
    try{
      const v=await run();if(ticket===sequence.current && v)install(v);
      return ticket===sequence.current;
    }catch(e){
      if(ticket===sequence.current){
        const id=current.current?.id;
        if(id)try{install(await portableApi.state(id));}catch{setAvailable(false);}
        setNotice(message(e));
      }
      return false;
    }finally{writing.current=false;setBusy(false);}
  },[install]);
  const choose=useCallback(()=>{setOpened(true);void act(portableApi.choose);},[act]);
  return {opened,view,busy,notice,available,refresh,act,choose};
}
export type PortableController=ReturnType<typeof usePortableWorkspace>;
