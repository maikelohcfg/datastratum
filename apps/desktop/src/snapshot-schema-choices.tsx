import { invoke } from "./native";
import { useEffect, useState } from "react";
import type { SnapshotSchemasPage } from "../../../packages/contracts/src/index";
import { accessibleIdentifier, displayPgIdentifier } from "./catalog-identifier";
import { Icon } from "./icons";
import type { Target } from "./native";

export function OtherSchemas({ target, select }: { target: Target; select: (schema: string) => void }) {
  const [open, setOpen] = useState(false);
  const [cursors, setCursors] = useState<(string | null)[]>([null]);
  const after = cursors[cursors.length - 1];
  const [retry, setRetry] = useState(0);
  const [result, setResult] = useState<{ key: string; page?: SnapshotSchemasPage } | null>(null);
  const key = JSON.stringify([target.sessionId, after, retry]);
  useEffect(() => {
    if (!open) return;
    let live = true;
    invoke<SnapshotSchemasPage>("snapshot_schemas", { sessionId: target.sessionId, after }).then(page => {
      if (page.sessionId !== target.sessionId || page.after !== after || !Array.isArray(page.names) ||
        (page.nextAfter !== null && (!page.names.length || page.nextAfter !== page.names.at(-1) || page.nextAfter === after))) throw Error();
      if (live) setResult({ key, page });
    }).catch(() => { if (live) setResult({ key }); });
    return () => { live = false; };
  }, [key, open]);
  if (!open) return <li><button className="tree-item browse-schemas" data-tree-node onClick={() => setOpen(true)}><Icon name="folder" />Browse schemas</button></li>;
  const current = result?.key === key ? result : null;
  if (!current) return <li className="tree-note"><span role="status">Reading schemas…</span></li>;
  if (!current.page) return <li className="tree-note"><span role="status">Couldn’t read schemas.</span> <button className="text-action" onClick={() => setRetry(n => n + 1)}>Try again</button></li>;
  const page = current.page, others = page.names.filter(n => n !== target.schema);
  return <>{others.map(n => <li key={n}><button className="tree-item" data-tree-node aria-label={accessibleIdentifier(n)} onClick={() => select(n)}>
    <Icon name="schema" />{displayPgIdentifier(n)}</button></li>)}
    {!others.length && !page.nextAfter && <li className="tree-note"><span role="status">No other schemas on this page.</span></li>}
    {(cursors.length > 1 || page.nextAfter != null) && <li><nav className="catalog-pages" aria-label="Schema pages">
      <button className="text-action" disabled={cursors.length <= 1} onClick={() => setCursors(c => c.slice(0, -1))}>Previous</button>
      <button className="text-action" disabled={page.nextAfter == null} onClick={() => { if (page.nextAfter != null) setCursors(c => [...c, page.nextAfter]); }}>Next</button>
    </nav></li>}</>;
}
