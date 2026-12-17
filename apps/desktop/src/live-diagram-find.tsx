import { useEffect, useId, useRef, useState } from "react";
import type { DiagramObjectRef, DiagramPage, LiveDiagram } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { objectId, qualified } from "./live-diagram-graph";

export const firstPage = { after: null, search: "", includeSystemTables: false };
type Load = (page: DiagramPage) => Promise<LiveDiagram>;

export function diagramFailure(reason: unknown) {
  if (typeof reason === "string" && reason.trim()) return reason.slice(0, 600);
  if (reason instanceof Error && reason.message) return reason.message.slice(0, 600);
  if (typeof reason === "object" && reason && "message" in reason && typeof reason.message === "string") return reason.message.slice(0, 600);
  return "The live catalog could not be read for this database session.";
}

export function nextCursor(page: LiveDiagram, visited: Set<string>) {
  if (!page.nextAfter) return null;
  const id = objectId(page.nextAfter);
  if (!page.objects.length || visited.has(id)) throw Error("Catalog pagination did not advance. Refresh the diagram and try again.");
  visited.add(id);
  return page.nextAfter;
}

type Matches = { query: string; includeSystemTables: boolean; objects: DiagramObjectRef[]; pending: boolean; limited: boolean; problem?: string };
const limit = 256;

export function DiagramFind({ noun, query, setQuery, available, search, local, includeSystemTables, choose }: {
  noun: string; query: string; setQuery: (query: string) => void; available: boolean;
  search?: Load; local: DiagramObjectRef[]; includeSystemTables: boolean; choose: (object: DiagramObjectRef) => void;
}) {
  const listId = useId();
  const input = useRef<HTMLInputElement>(null);
  const newest = useRef(search);
  newest.current = search;
  const [remote, setRemote] = useState<Matches>();
  const [active, setActive] = useState(-1);
  const [focused, setFocused] = useState(false);
  const needle = query.trim();
  const native = !!search;

  useEffect(() => {
    if (!native || !available || !needle) return;
    let current = true;
    const timer = window.setTimeout(async () => {
      const load = newest.current;
      if (!load) return;
      const objects = new Map<string, DiagramObjectRef>();
      const visited = new Set<string>();
      let after: DiagramObjectRef | null = null;
      try {
        do {
          const data = await load({ after, search: needle, includeSystemTables, namesOnly: true });
          if (!current) return;
          for (const { schema, name } of data.objects) objects.set(objectId({ schema, name }), { schema, name });
          after = nextCursor(data, visited);
          const limited = objects.size > limit || (objects.size === limit && !!after);
          setRemote({ query: needle, includeSystemTables, objects: [...objects.values()].slice(0, limit), pending: !!after && !limited, limited });
          if (limited) break;
        } while (after);
      } catch (reason) {
        if (current) setRemote({ query: needle, includeSystemTables, pending: false, limited: false, objects: [...objects.values()], problem: diagramFailure(reason) });
      }
    }, 180);
    return () => { current = false; window.clearTimeout(timer); };
  }, [available, includeSystemTables, native, needle]);

  const returned = remote?.query === needle && remote.includeSystemTables === includeSystemTables ? remote : undefined;
  const candidates = native ? returned?.objects ?? [] : local.filter(object => qualified(object).toLocaleLowerCase().includes(needle.toLocaleLowerCase()));
  const pending = native && (returned?.pending ?? true);
  const open = !!needle && available && focused;
  const optionId = (index: number) => `${listId}-${index}`;
  const activeId = open && active >= 0 && active < candidates.length ? optionId(active) : undefined;
  const label = native && noun === "tables" ? "Find any table" : `Find ${noun}`;
  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  }, [activeId]);

  function update(value: string) {
    setActive(-1);
    if (value.trim() !== needle) setRemote(undefined);
    setQuery(value);
  }
  function select(object: DiagramObjectRef) { update(""); choose(object); }
  return <div className="live-diagram-find">
    <div className="live-diagram-find-controls">
      <label className="live-diagram-search"><Icon name="search"/>
        <input ref={input} type="search" role="combobox" aria-label={label} placeholder={label} maxLength={128} value={query}
          disabled={!available} aria-expanded={open} aria-controls={open ? listId : undefined} aria-autocomplete="list" aria-activedescendant={activeId}
          onFocus={() => setFocused(true)} onBlur={() => setFocused(false)}
          onChange={event => update(event.target.value)} onKeyDown={event => {
            if (!open) return;
            if (event.key === "Escape") { event.preventDefault(); update(""); }
            if (event.key === "Enter" && candidates.length) { event.preventDefault(); select(candidates[active >= 0 ? active : 0]); }
            if (event.key === "ArrowDown" && candidates.length) { event.preventDefault(); setActive(index => Math.min(candidates.length - 1, index + 1)); }
            if (event.key === "ArrowUp" && candidates.length) { event.preventDefault(); setActive(index => index <= 0 ? candidates.length - 1 : index - 1); }
          }}/>
      </label>
      {query && <button className="live-diagram-button" type="button" onClick={() => { update(""); input.current?.focus(); }}>Clear</button>}
    </div>
    {open && <div className="live-diagram-matches">
      <div role="status" className="live-diagram-match-status">
        {returned?.problem ? `${candidates.length ? "Results so far. " : "Search incomplete. "}${returned.problem}` :
          pending ? "Searching the accessible catalog…" :
          returned?.limited ? `Showing the first ${limit} matches. Refine your search to find more.` :
          candidates.length ? `${candidates.length} ${candidates.length === 1 ? "match" : "matches"}${native ? "" : " in this SCAN capture"}` :
          native ? "No matching objects in the accessible catalog." : "No matching key groups in this SCAN capture."}
      </div>
      <ul id={listId} role="listbox" aria-label={label} aria-busy={pending}>{candidates.map((object, index) =>
        <li key={objectId(object)} role="option" id={optionId(index)} aria-selected={active === index}
          onMouseDown={event => event.preventDefault()} onClick={() => select(object)}>{qualified(object)}</li>)}</ul>
    </div>}
  </div>;
}
