import { useEffect, useId, useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { MetadataPage, ObjectSummary } from "../../../packages/contracts/src/index";
import { Icon, type IconName } from "./icons";
import { nativeSqlstate, schemaObjects, signalReady, type Target } from "./native";
import { OtherSchemas } from "./snapshot-schema-choices";
import { NewConnection, type ExplorerProfiles } from "./profiles";

type Cursor = { after: string | null; previous: (string | null)[] };
type Reply = { cursor: Cursor; page: MetadataPage } | { cursor: Cursor; error: true; sqlstate?: string };
export type CatalogRead = { sessionId: string; revision: number; operation: string; schema: string; count: number; objects: ObjectSummary[] };

export function SideHeading({ name, children }: { name: string; children?: ReactNode }) {
  return <div className="side-heading"><h1>{name}</h1>{children}</div>;
}

function Branch({ name, open, toggle, icon, children, connection, caption, count, inspect }: {
  name: string; open: boolean; toggle: () => void; icon: IconName; children: ReactNode;
  connection?: boolean; caption?: string; count?: number; inspect?: () => void;
}) {
  const id = useId();
  return (
    <li className={connection ? "tree-connection" : "tree-branch"}>
      {inspect ? <div className="schema-tree-line">
        <button className="tree-line schema-disclosure" aria-expanded={open} aria-controls={id} aria-label={(open ? "Collapse " : "Expand ") + (icon === "database" ? "database" : "schema")}
          onClick={toggle} data-tree-node><Icon name="chevron" className="branch-arrow" /></button>
        <button className="tree-line" onClick={inspect} data-tree-node><Icon name={icon} /><span className="tree-label" title={name}>{name}</span></button>
      </div> : <button className={`tree-line ${connection ? "connection-line" : ""}`} aria-expanded={open}
        aria-controls={id} onClick={toggle} data-tree-node>
        <Icon name="chevron" className="branch-arrow" />
        {connection ? <span className="server-icon"><Icon name={icon} /></span> : <Icon name={icon} />}
        {connection ? <span className="server-name"><strong>{name}</strong><small>{caption}</small></span>
          : <span className="tree-label" title={name}>{name}</span>}
        {connection && <span className="connection-dot" aria-hidden="true" />}
        {count !== undefined && <span className="tree-count" title="Objects on this page">{count}</span>}
      </button>}
      <ul className="branch-children" id={id} hidden={!open}>{children}</ul>
    </li>
  );
}

function navigateTree(event: KeyboardEvent<HTMLUListElement>) {
  const current = event.target;
  if (!(current instanceof HTMLButtonElement) || !current.hasAttribute("data-tree-node")) return;
  const nodes = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("[data-tree-node]"))
    .filter(node => !node.closest("[hidden]"));
  const index = nodes.indexOf(current);
  if (index < 0) return;
  let dest: HTMLButtonElement | undefined | null;
  switch (event.key) {
    case "ArrowDown": dest = nodes[Math.min(index + 1, nodes.length - 1)]; break;
    case "ArrowUp": dest = nodes[Math.max(index - 1, 0)]; break;
    case "Home": dest = nodes[0]; break;
    case "End": dest = nodes.at(-1); break;
    case "ArrowRight":
      if (current.getAttribute("aria-expanded") === "false") current.click();
      else if (current.getAttribute("aria-expanded") === "true") {
        dest = document.getElementById(current.getAttribute("aria-controls") || "")?.querySelector<HTMLButtonElement>("[data-tree-node]");
      }
      break;
    case "ArrowLeft":
      if (current.getAttribute("aria-expanded") === "true") current.click();
      else dest = current.closest("li")?.parentElement?.closest("li")?.querySelector<HTMLButtonElement>("[data-tree-node]");
      break;
    default: return;
  }
  event.preventDefault();
  dest?.focus();
}

const categoryLabels = new Map([
  ["BASE TABLE", "Tables"], ["VIEW", "Views"], ["FOREIGN", "Foreign tables"], ["LOCAL TEMPORARY", "Temporary tables"],
]);

export function CatalogExplorer({ target, visible, selected, inspect, inspectSchema, newTable, reload = 0, inspectDatabase, openDiagram, openAdministration, fixture, onRead, checkCurrent, profiles }: {
  fixture?: { active: boolean; open: () => void };
  target: Target; visible: boolean; openAdministration: () => void; inspectDatabase: () => void; openDiagram: () => void; inspectSchema: (schema: string) => void; newTable?: () => void; reload?: number; selected: string | null; inspect: (object: ObjectSummary) => void;
  onRead: (read: CatalogRead) => void; checkCurrent: () => void; profiles: ExplorerProfiles;
}) {
  const [visited, setVisited] = useState(visible);
  const [cursor, setCursor] = useState<Cursor>({ after: null, previous: [] });
  const [reply, setReply] = useState<Reply | null>(null);
  const [collapsed, setCollapsed] = useState(new Set<string>());
  const [filter, setFilter] = useState("");
  const firstRow = useRef<HTMLButtonElement>(null);
  const reportedReady = useRef(false);
  const page = reply?.cursor === cursor && "page" in reply ? reply.page : null;
  const failure = reply?.cursor === cursor && "error" in reply ? reply : null;
  const pending = !page && !failure;

  useEffect(() => { if (visible) setVisited(true); }, [visible]);
  // A table the designer just created appears without leaving the current page.
  useEffect(() => { if (reload) setCursor(c => ({ ...c })); }, [reload]);
  useEffect(() => {
    if (!visited) return;
    let current = true;
    void schemaObjects(target, cursor.after).then(result => {
      if (!current) return;
      if (result.nextAfter !== null && (result.nextAfter === cursor.after || cursor.previous.includes(result.nextAfter))) {
        setReply({ cursor, error: true });
        return;
      }
      setReply({ cursor, page: result });
      onRead({ sessionId: target.sessionId, revision: target.connectionRevision, operation: result.context.operationId, schema: result.schema, count: result.objects.length, objects: result.objects });
    }, (error: unknown) => {
      if (!current) return;
      setReply({ cursor, error: true, sqlstate: nativeSqlstate(error) });
      checkCurrent();
    });
    return () => { current = false; };
  }, [visited, cursor, target, onRead, checkCurrent]);

  useEffect(() => {
    if (reportedReady.current || !visible || cursor.previous.length || !page?.objects.length) return;
    if (firstRow.current?.getClientRects().length) {
      reportedReady.current = true;
      signalReady(target.sessionId, page.objects[0].name);
    }
  }, [visible, cursor, page, filter, collapsed, target]);

  const term = filter.trim().toLowerCase();
  const groups = new Map<string, ObjectSummary[]>();
  for (const object of page?.objects ?? []) {
    if (!object.name.toLowerCase().includes(term)) continue;
    const group = groups.get(object.kind);
    if (group) group.push(object);
    else groups.set(object.kind, [object]);
  }
  const branchKeys = ["connection", "database", "schemas", "schema", ...Array.from(groups.keys(), key => "kind-" + key)];
  function branch(key: string) {
    return {
      open: !collapsed.has(key),
      toggle: () => setCollapsed(previous => {
        const result = new Set(previous);
        if (result.has(key)) result.delete(key); else result.add(key);
        return result;
      }),
    };
  }
  const expandAll = collapsed.size > 0;
  const first = page?.objects[0]?.name;
  const previousPage = () => {
    const previous = cursor.previous.slice();
    setCursor({ after: previous.pop() ?? null, previous });
  };

  return (
    <div hidden={!visible}>
      <SideHeading name="Explorer"><div className="side-actions"><NewConnection profiles={profiles} /><button className="icon-button" aria-label={expandAll ? "Expand all branches" : "Collapse all branches"}
        title={expandAll ? "Expand all branches" : "Collapse all branches"} onClick={() => setCollapsed(new Set(expandAll ? [] : branchKeys))}>
        <Icon name="fold" /></button></div></SideHeading>
      <label className="object-filter"><Icon name="search" /><input type="search" value={filter} aria-label="Filter objects on this page"
        placeholder="Filter objects on this page" onChange={event => { setFilter(event.target.value); setCollapsed(new Set()); }} /></label>
      <h2 className="side-section">Connections</h2>
      <ul className="catalog-tree" aria-label="Database objects" onKeyDown={navigateTree}>
        <Branch name={target.connectionName} icon="database" connection caption={target.engine} {...branch("connection")}>
          <Branch name={target.database} icon="database" inspect={inspectDatabase} {...branch("database")}>
            <li><button className="tree-item" data-tree-node onClick={openDiagram}><Icon name="schema"/><span>Database diagram</span></button></li>
            {fixture && <li><button className="tree-item" data-tree-node aria-current={fixture.active || undefined} onClick={fixture.open}><Icon name="table" /><span>Private fixture</span></button></li>}
            <li><button className="tree-item" data-tree-node onClick={openAdministration}><Icon name="activity" /><span>Administration</span></button></li>
            <Branch name="Schemas" icon="folder" {...branch("schemas")}>
            <Branch name={target.schema} icon="schema" inspect={() => inspectSchema(target.schema)} {...branch("schema")}>
              {Array.from(groups, ([kind, objects]) =>
                <Branch key={kind} name={categoryLabels.get(kind) ?? kind} count={objects.length} icon="folder" {...branch("kind-" + kind)}>
                  {objects.map(object => <li key={object.name}><button className="tree-item" data-tree-node
                    ref={object.name === first ? firstRow : undefined} aria-current={selected === object.name ? "true" : undefined}
                    title={object.name} onClick={() => inspect(object)}><Icon name="table" /><span>{object.name}</span></button></li>)}
                </Branch>)}
              {newTable && <li><button className="tree-item" data-tree-node onClick={newTable}><Icon name="table" /><span>New table…</span></button></li>}
              {pending && <li className="tree-note"><span role="status">Loading objects…</span></li>}
              {failure && <li className="tree-note"><span role="status">Couldn’t load schema objects.
                {failure.sqlstate && <small className="error-code">SQLSTATE {failure.sqlstate}</small>}</span>{" "}
                <button className="text-action" onClick={() => setCursor({ ...cursor })}>Try again</button></li>}
              {page && !groups.size && <li className="tree-note"><span role="status">{term ? "No matches on this page." : "No visible objects."}</span></li>}
            </Branch>
            <OtherSchemas target={target} select={inspectSchema} />
            </Branch>
          </Branch>
        </Branch>
      </ul>
      {(cursor.previous.length > 0 || page?.nextAfter != null) && <nav className="catalog-pages" aria-label="Object pages">
        <button className="text-action" disabled={!cursor.previous.length} onClick={previousPage}>Previous</button>
        <span aria-live="polite">Page {cursor.previous.length + 1}</span>
        <button className="text-action" disabled={page?.nextAfter == null}
          onClick={() => page?.nextAfter != null && setCursor({ after: page.nextAfter, previous: [...cursor.previous, cursor.after] })}>Next</button>
      </nav>}
    </div>
  );
}
