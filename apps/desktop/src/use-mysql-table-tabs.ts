import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { EditorCloseError, MysqlCatalogSource, MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import { mysqlObjects, type SourceStatus } from "./mysql-catalog-data";
import { checkedTable, dataError, mysqlTable } from "./mysql-table-native";

type Document = { snapshot: MysqlTableSnapshot; atRisk: boolean; busy: boolean };
type Opening = { id: string; name: string; pageId: string; selectedAtOpen?: string | null; freshFrom?: string; explorerAfter?: string | null; explorerSearch?:string; exact?:boolean; expectedType?:string; available?:()=>boolean };

export function useMysqlTableTabs(source: MysqlCatalogSource, status: SourceStatus, panel: string, show: (id: string) => void, selectedPage?: string, selectedName?: string) {
  const [documents, setDocuments] = useState<Document[]>([]);
  const [busy, setBusy] = useState(false), [error, setError] = useState("");
  const [toClose, setToClose] = useState<Document | null>(null);
  const [retry, setRetry] = useState<Opening | null>(null);
  const latest = useRef({ documents, status, panel, show, selectedPage, selectedName }), sequence = useRef(0);
  latest.current = { documents, status, panel, show, selectedPage, selectedName };
  const mounted = useRef(true), inFlight = useRef(false);
  useLayoutEffect(() => { sequence.current++; }, [panel, status]);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      for (const { snapshot } of latest.current.documents) {
        void mysqlTable.close({ source, dataId: snapshot.dataId }).catch(() => {});
      }
    };
  }, [source]);
  async function open(request: Opening) {
    if (inFlight.current || status !== "active" || request.available?.() === false) return;
    const existing = !request.freshFrom && !request.expectedType && documents.find(doc => doc.snapshot.objectName === request.name &&
      doc.snapshot.readError?.kind !== "closed" &&
      !["archived", "outcome_unknown"].includes(doc.snapshot.receipt?.state ?? ""));
    if (existing) { show(existing.snapshot.dataId); return; }
    inFlight.current = true; setBusy(true); setError(""); setRetry(null);
    const issued = sequence.current;
    try {
      if (request.explorerAfter !== undefined && !request.pageId) {
        // The catalog document can supersede Explorer’s page while both views stay open.
        let after = request.explorerAfter;
        while (true) {
          const page = await mysqlObjects(source, after, undefined, request.explorerSearch, "open");
          if (!mounted.current || latest.current.status !== "active" || issued !== sequence.current || request.available?.() === false) return;
          if (page.objects.some(object => object.name === request.name && (!request.expectedType || object.objectType === request.expectedType))) {
            request = { ...request, pageId: page.pageId };
            break;
          }
          if (!request.exact || !page.nextAfter) throw "This object moved or is no longer listed. Reload the database objects.";
          after = page.nextAfter;
        }
      }
      const response = request.freshFrom ? await mysqlTable.fresh({ source, dataId:request.freshFrom }, request.id)
        : await mysqlTable.open(source, request.pageId, request.name, request.id);
      const snapshot = checkedTable(response, source, request.name);
      // A list action uses the current page grant without first selecting a column inspector.
      const selection = request.selectedAtOpen === undefined ? request.name : request.selectedAtOpen;
      const changed = !request.freshFrom && request.explorerAfter === undefined &&
        (latest.current.selectedPage !== request.pageId || (latest.current.selectedName ?? null) !== selection);
      if (!mounted.current || latest.current.status !== "active" || issued !== sequence.current || request.available?.() === false || changed || document.querySelector("dialog[open]")) {
        await mysqlTable.close({ source, dataId:snapshot.dataId }); return;
      }
      setDocuments(docs => docs.some(doc => doc.snapshot.dataId === snapshot.dataId) ? docs : [...docs, {snapshot, atRisk:false, busy:false}]);
      latest.current.show(snapshot.dataId);
    } catch (cause) {
      if (mounted.current && issued === sequence.current) { setError(dataError(cause)); setRetry(request); }
    } finally { inFlight.current = false; if (mounted.current) setBusy(false); }
  }
  async function close(doc: Document) {
    if (inFlight.current || latest.current.documents.find(item=>item.snapshot.dataId===doc.snapshot.dataId)?.busy) return;
    setToClose(null); setBusy(true); inFlight.current = true; setError(""); setRetry(null);
    function remove() {
      setDocuments(list => list.filter(item => item.snapshot.dataId !== doc.snapshot.dataId));
      if (latest.current.panel === doc.snapshot.dataId) latest.current.show("catalog");
    }
    try {
      if (status !== "closed" && status !== "revised") await mysqlTable.close({ source, dataId:doc.snapshot.dataId });
      if (mounted.current) remove();
    } catch (cause) {
      if (!mounted.current) return;
      setError(dataError(cause));
      if ((cause as Partial<EditorCloseError> | null)?.kind==="released") remove();
    }
    finally { inFlight.current = false; if (mounted.current) setBusy(false); }
  }
  const update = useCallback((snapshot: MysqlTableSnapshot, atRisk: boolean, busy: boolean) => {
    setDocuments(list => {
      const current = list.find(doc => doc.snapshot.dataId === snapshot.dataId);
      if (!current || (snapshot === current.snapshot && atRisk === current.atRisk && busy === current.busy)) return list;
      return list.map(doc => doc === current ? {snapshot, atRisk, busy} : doc);
    });
  }, []);
  return { documents, error, busy, toClose, close, update, cancelClose:() => setToClose(null),
    open:(pageId:string, name:string, fromList = false) => open({
      id:retry?.name === name && retry.pageId === pageId ? retry.id : crypto.randomUUID(), name, pageId,
      selectedAtOpen:fromList ? selectedName ?? null : undefined,
    }),
    openReviewed:(name:string, expectedType:string, available:()=>boolean) => open({id:crypto.randomUUID(), name, pageId:"", explorerAfter:null,
      explorerSearch:name, exact:true, expectedType, available}),
    openNamed:(name:string) => open({id:crypto.randomUUID(), name, pageId:"", explorerAfter:null, explorerSearch:name, exact:true}),
    openExplorer:(after:string|null, name:string, search:string) => open(retry?.explorerAfter === after && retry.name === name && retry.explorerSearch === search ? retry
      : {id:crypto.randomUUID(), name, pageId:"", explorerAfter:after, explorerSearch:search}),
    fresh:(snapshot:MysqlTableSnapshot) => open({id:crypto.randomUUID(), name:snapshot.objectName, pageId:"", freshFrom:snapshot.dataId}),
    retry:retry ? () => open(retry) : null,
    askClose:(doc:Document) => { if (!inFlight.current && !doc.busy) { if (doc.atRisk) setToClose(doc); else void close(doc); } },
    atRisk:busy || documents.some(doc => doc.atRisk),
  };
}
