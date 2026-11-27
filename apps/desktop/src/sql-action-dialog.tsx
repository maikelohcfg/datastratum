import {useLayoutEffect,useRef,type ReactNode} from "react";
import {Icon} from "./icons";

export function SqlActionDialog({title,detail,close,children}:{title:string;detail:string;close:()=>void;children:ReactNode}) {
  const element = useRef<HTMLDialogElement>(null);
  useLayoutEffect(()=>{
    const modal=element.current!, previous=document.activeElement;
    modal.showModal();modal.querySelector<HTMLButtonElement>("div button:not(:disabled)")?.focus();
    return ()=>{modal.close();if(previous instanceof HTMLElement && previous.isConnected) previous.focus();};
  },[]);
  return <dialog ref={element} className="sql-dialog mysql-action-dialog" aria-label={title} onCancel={event=>{event.preventDefault();close();}}>
    <header><strong>{title}</strong><button className="icon-button" aria-label="Close menu" onClick={close}><Icon name="close"/></button></header>
    <p>{detail}</p><div>{children}</div></dialog>;
}
