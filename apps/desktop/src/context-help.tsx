import { useEffect, useState } from "react";
import { Icon } from "./icons";
import { invoke } from "./native";
import { TableDialog } from "./table-dialog";
import topics from "./help-topics.json";
import "./context-help.css";

export type GuideTopic = keyof typeof topics;
const request = "datastratum:help";
const choices = (Object.keys(topics) as GuideTopic[]).sort((a, b) => topics[a].title.localeCompare(topics[b].title));

export function showGuide() {
  window.dispatchEvent(new Event(request));
}

export function HelpButton({ rail = false }: { rail?: boolean }) {
  return <button type="button" className={rail ? "rail-button rail-help" : "icon-button"}
    title="Help for this view (F1)" aria-label="Help" aria-keyshortcuts="F1" aria-haspopup="dialog" onClick={showGuide}>
    <Icon name="help"/>{rail && <span>Help</span>}
  </button>;
}

export function connectionTopic(engine?: string): GuideTopic {
  const name = engine?.split(/[ ·]/)[0].toLowerCase();
  switch (name) {
    case "sql": return "sqlserver";
    case "postgresql": case "mysql": case "mariadb": case "mongodb": case "redis": case "valkey":
    case "sqlite": case "duckdb": case "parquet": return name;
    default: return "home";
  }
}

// Read only explicit topic markers. Never derive links from tab text, engine
// identifiers, database values or error messages. Inactive panes stay mounted.
function currentTopic(): GuideTopic {
  // A completed action can replace the focused button with a receipt. Focus
  // may briefly be on the body, even while a modal is still on screen.
  const dialog = document.activeElement?.closest<HTMLDialogElement>("dialog[open]")
    ?? Array.from(document.querySelectorAll<HTMLDialogElement>("dialog[open]"))
      .filter(node => node.getClientRects().length).at(-1);
  const visible = (root: ParentNode, selector: string) => Array.from(root.querySelectorAll<HTMLElement>(selector))
    .find(node => !node.closest("[hidden], [inert]") && node.getClientRects().length);
  const key = (dialog && (visible(dialog, "[data-guide]")?.dataset.guide || dialog.dataset.guide))
    || visible(document, "[data-guide-panel]")?.dataset.guidePanel
    || visible(document, "[data-guide]")?.dataset.guide;
  return key && Object.hasOwn(topics, key) ? key as GuideTopic : "home";
}

export function ContextHelp() {
  const [topic, setTopic] = useState<GuideTopic | null>(null);
  useEffect(() => {
    function open() {
      if (!document.querySelector(".context-help[open]")) setTopic(currentTopic());
    }
    function key(event: KeyboardEvent) {
      if (event.key !== "F1" || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) open();
    }
    // F1 also works inside the SQL editor and on open connection sheets.
    window.addEventListener("keydown", key, true);
    window.addEventListener(request, open);
    return () => {
      window.removeEventListener("keydown", key, true);
      window.removeEventListener(request, open);
    };
  }, []);
  return topic && <Guide initial={topic} close={() => setTopic(null)}/>;
}

function Guide({ initial, close }: { initial: GuideTopic; close: () => void }) {
  const [topic, select] = useState(initial);
  const [opening, setOpening] = useState(false);
  const [failed, setFailed] = useState(false);
  const { title, path, steps } = topics[topic];
  async function launch() {
    setOpening(true);
    setFailed(false);
    try {
      await invoke("open_user_guide", { topic });
    } catch {
      setFailed(true);
    } finally {
      setOpening(false);
    }
  }
  return <TableDialog title="Workbench guide" compact className="context-help" close={close} footer={<>
    <button type="button" className="port-button" onClick={close}>Close</button>
    <button type="button" className="port-button td-primary" disabled={opening} onClick={launch}>Open guide in browser</button>
  </>}>
    <label>Help topic
      <select data-dialog-autofocus disabled={opening} value={topic} onChange={event => {
        select(event.target.value as GuideTopic);
        setFailed(false);
      }}>{choices.map(id => <option key={id} value={id}>{topics[id].title}</option>)}</select>
    </label>
    <section aria-live="polite">
      <h3>{title}</h3>
      <ol>{steps.map(step => <li key={step}>{step}</li>)}</ol>
    </section>
    {topic !== "recovery" && <button type="button" className="text-action" disabled={opening}
      onClick={() => { select("recovery"); setFailed(false); }}>Troubleshooting and recovery</button>}
    <p>The full guide opens on GitHub Pages. Only the public help link goes to your browser.</p>
    {failed && <p role="alert">Could not open a browser. Copy the link below.</p>}
    <code>https://maikelohcfg.github.io/datastratum/{path}</code>
  </TableDialog>;
}
