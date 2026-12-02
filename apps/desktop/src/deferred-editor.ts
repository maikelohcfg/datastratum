import {invoke} from "@tauri-apps/api/core";
import type {EditorSnapshot} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {checkEditor,editorApi} from "./sql-native";

export class DeferredEditor {
  readonly documentId=crypto.randomUUID();
  readonly initial:EditorSnapshot;
  opened:EditorSnapshot|null=null;
  private requestId:string|null=null;
  private active:Promise<EditorSnapshot>|null=null;
  private releasing=false;
  constructor(readonly target:Target,private attached:()=>void){
    this.initial={editorId:this.documentId,connectionId:target.connectionId,connectionRevision:target.connectionRevision,transaction:"idle",batch:null};
  }
  async ensure():Promise<EditorSnapshot>{
    if(this.releasing)throw "This SQL document is closing.";
    if(this.opened)return this.opened;
    if(this.active)return this.active;
    const id=this.requestId ?? crypto.randomUUID();this.requestId=id;
    this.active=editorApi.open(this.target.sessionId,id).then(reply=>{
      checkEditor(reply,this.target);
      if(this.releasing)throw "This SQL document is closing.";
      if(reply.transaction!=="idle" || reply.batch)throw "The fresh editor session could not be confirmed.";
      this.opened=reply;this.attached();return reply;
    }).catch(e=>{
      if(e && typeof e==="object" && e.kind==="rejected"){
        this.requestId=null;
        throw typeof e.message==="string"?e.message:"The native editor session could not be opened.";
      }
      throw typeof e==="string"?e:"The native editor opening was not confirmed. Try again to check the same request.";
    }).finally(()=>{this.active=null;});
    return this.active;
  }
  async close(){
    this.releasing=true;
    try{
      if(this.opened){await editorApi.close({sessionId:this.target.sessionId,editorId:this.opened.editorId});return;}
      if(this.requestId && !await invoke<boolean>("editor_release_open",{sessionId:this.target.sessionId,requestId:this.requestId}))
        throw "The native session was already in use. Check the editor status.";
    }catch(e){this.releasing=false;throw e;}
  }
  async stillAttached(){
    if(this.opened)return editorApi.attached({sessionId:this.target.sessionId,editorId:this.opened.editorId});
    await this.close();return false;
  }
}
