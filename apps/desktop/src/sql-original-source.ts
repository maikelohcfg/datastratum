import {editor,Position,type IPosition} from "monaco-editor/editor/editor.api.js";

// Monaco stores one EOL convention per model. A reviewed workspace file may use
// a different separator on each line. Keep those bytes alongside its line model.
class SourceLines {
  readonly starts:number[];
  readonly visible:string;
  readonly bomLength:number;
  constructor(readonly source:string){
    this.bomLength=source.startsWith("\uFEFF") ? 1 : 0;
    this.starts=[this.bomLength];
    for(const end of source.matchAll(/\r\n|\r|\n/g))this.starts.push(end.index!+end[0].length);
    this.visible=source.replace(/\r\n|\r/g,"\n");
  }
  offset(position:IPosition){
    return this.starts[position.lineNumber-1]+position.column-1;
  }
  position(offset:number,model:editor.ITextModel){
    let low=0,high=this.starts.length;
    while(low+1<high){
      const middle=(low+high)>>>1;
      if(this.starts[middle]<=offset)low=middle;else high=middle;
    }
    return new Position(low+1,Math.min(model.getLineMaxColumn(low+1),Math.max(1,offset-this.starts[low]+1)));
  }
}
const originals=new WeakMap<editor.ITextModel,SourceLines>();
export function originalLines(model:editor.ITextModel){return originals.get(model);}
export function readEditorFile(model:editor.ITextModel){
  const exact=originals.get(model);
  return exact && exact.visible===model.getValue(editor.EndOfLinePreference.LF,true) ? exact.source : model.getValue(undefined,true);
}
export function preserveOriginalLines(model:editor.ITextModel,initial:string){
  const initialVersion=model.getAlternativeVersionId(),original=new SourceLines(initial);
  if(original.visible!==model.getValue(editor.EndOfLinePreference.LF,true))return;
  originals.set(model,original);
  return model.onDidChangeContent(event=>{
    const previous=originals.get(model)!;
    const visible=model.getValue(editor.EndOfLinePreference.LF,true);
    if(model.getAlternativeVersionId()===initialVersion && visible===original.visible){
      originals.set(model,original);
      return;
    }
    let text=previous.source;
    if(event.isFlush || event.isEolChange){
      text=model.getValue(undefined,true);
    }else{
      // Monaco supplies pre-edit ranges in reverse document order.
      for(const change of event.changes){
        const r=change.range;
        const from=previous.offset({lineNumber:r.startLineNumber,column:r.startColumn});
        const to=previous.offset({lineNumber:r.endLineNumber,column:r.endColumn});
        text=text.slice(0,from)+change.text+text.slice(to);
      }
    }
    const next=new SourceLines(text);
    originals.set(model,next.visible===visible ? next : new SourceLines(model.getValue(undefined,true)));
  });
}
