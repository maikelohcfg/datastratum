import { useLayoutEffect, useState } from "react";
import { CommandPalette, type Command } from "./layout";
import { Icon } from "./icons";

// Tabs are portaled from separate engine workspaces. Activate the original
// element rather than recreating a document from its (possibly duplicate) name.
export function OpenDocuments({ host }: { host: HTMLElement | null }) {
  const [items, setItems] = useState<Command[]>([]);
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => {
    if (!host) return;
    function update() {
      const tabs = [...host!.querySelectorAll<HTMLButtonElement>('button[role="tab"][id]')];
      if (tabs.length < 2) { setItems([]); setOpen(false); return; }
      setItems(tabs.map(tab => {
        const name = tab.dataset.sqlEditor || tab.querySelector(".window-document-label")?.textContent?.trim() || tab.textContent?.trim();
        const scope = tab.querySelector(":scope > small")?.textContent?.trim();
        const current = tab.getAttribute("aria-selected") === "true";
        const production = tab.dataset.production === "true";
        return {
          identity: tab.id, production,
          label: name || tab.getAttribute("aria-label") || tab.title,
          detail: [scope, production && "Production", current ? "Current tab" : ""].filter(Boolean).join(" · "),
          keywords: tab.title,
          run() {
            if (!host!.contains(tab) || tab.disabled || !tab.isConnected) return;
            tab.click();
            requestAnimationFrame(() => {
              if (tab.isConnected && tab.getAttribute("aria-selected") === "true") {
                tab.scrollIntoView({ block: "nearest", inline: "nearest" });
                const focused = document.activeElement;
                if (!focused || focused === document.body || focused.id === "switch-document") tab.focus();
              }
            });
          },
        };
      }));
    }
    const observer = new MutationObserver(update);
    observer.observe(host, { subtree: true, childList: true, characterData: true,
      attributes: true, attributeFilter: ["aria-selected", "title", "id", "data-sql-editor", "data-production"] });
    update();
    return () => observer.disconnect();
  }, [host]);
  if (!host || !items.length) return null;
  return <>
    <button type="button" id="switch-document" className="switch-document" aria-label="Switch tabs"
      aria-description={items.length + " open tabs"} title="Find an open tab by name or connection"
      aria-haspopup="dialog" aria-expanded={open} onClick={() => setOpen(true)}>
      <Icon name="stack"/> Tabs <strong>{items.length}</strong>
    </button>
    {open && <CommandPalette title="Switch tabs" search="Find an open tab" placeholder="Tab, connection or database…"
      dismiss={() => setOpen(false)} commands={items}/>}
  </>;
}
