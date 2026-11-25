// Monaco has already escaped the SQL text. Parse the generated line markup in
// an inert template, then apply only the editor's layout geometry via CSSOM
// before attaching it. This keeps the native style-src-attr policy in force.
const lengths = new Set(["top", "left", "right", "bottom", "width", "height", "line-height", "padding-left", "padding-right", "text-indent"]);
const keywords: Record<string, string> = { "unicode-bidi": "isolate", "box-sizing": "border-box", "white-space": "nowrap",
  position: "absolute", display: "inline-block" };
export function editorLineFragment(markup: string): DocumentFragment {
  const template = document.createElement("template");
  template.innerHTML = markup;
  for (const node of template.content.querySelectorAll<HTMLElement | SVGElement>("[data-editor-geometry]")) {
    const declarations = node.getAttribute("data-editor-geometry") ?? "";
    node.removeAttribute("data-editor-geometry");
    for (const entry of declarations.split(";")) {
      const separator = entry.indexOf(":");
      if (separator < 1) continue;
      const property = entry.slice(0, separator).trim();
      const value = entry.slice(separator + 1).trim();
      if ((lengths.has(property) && /^-?(?:\d+\.?\d*|\.\d+)(?:px|em|%)?$/.test(value)) || keywords[property] === value) {
        node.style.setProperty(property, value);
      }
    }
  }
  return template.content;
}
