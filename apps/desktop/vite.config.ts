import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath, pathToFileURL } from "node:url";
import { defineConfig } from "vite";

// Monaco's pinned stylesheet factories do not accept a CSP nonce. Give only
// those factories the document's native, per-load style nonce before insertion.
const factories = new Map([
  ["/vs/base/browser/domStylesheets.js", 1],
  ["/vs/base/browser/ui/contextview/contextview.js", 2],
]);
const renderSinks = new Map([
  ["/vs/editor/browser/view/viewLayer.js", [
    ["this._domNode.innerHTML = newLinesHTML;", "this._domNode.replaceChildren(editorLineFragment(newLinesHTML));"],
    ["lastChild.insertAdjacentHTML('afterend', newLinesHTML);", "lastChild.after(editorLineFragment(newLinesHTML));"],
    ["hugeDomNode.innerHTML = invalidLinesHTML;", "hugeDomNode.replaceChildren(editorLineFragment(invalidLinesHTML));"],
  ]],
  ["/vs/editor/browser/controller/editContext/native/screenReaderContentRich.js", [
    ["domNode.innerHTML = trustedhtml;", "domNode.replaceChildren(editorLineFragment(trustedhtml));"],
  ]],
  ["/vs/editor/browser/view/domLineBreaksComputer.js", [
    ["containerDomNode.innerHTML = trustedhtml;", "containerDomNode.replaceChildren(editorLineFragment(trustedhtml));"],
  ]],
]);
const viewLineLayout = [
  [
    "this._renderedViewLine.domNode = createFastDomNode(domNode);",
    `this._renderedViewLine.domNode = createFastDomNode(domNode);
            this._renderedViewLine.domNode.setPosition('absolute');
            this.layoutLine(...this._renderedGeometry);`,
  ],
  [
    `sb.appendString('style="top:');
        sb.appendString(String(deltaTop));
        sb.appendString('px;height:');
        sb.appendString(String(lineHeight));
        sb.appendString('px;line-height:');
        sb.appendString(String(lineHeight));
        if (lineData.textDirection === TextDirection.RTL) {
            sb.appendString('px;padding-right:');
            sb.appendString(String(options.verticalScrollbarSize));
        }
        sb.appendString('px;" class="');`,
    `this._renderedGeometry = [lineNumber, deltaTop, lineHeight];
        if (lineData.textDirection === TextDirection.RTL) {
            sb.appendString('style="padding-right:');
            sb.appendString(String(options.verticalScrollbarSize));
            sb.appendString('px;" ');
        }
        sb.appendString('class="');`,
  ],
];
export default defineConfig({
  build: { assetsInlineLimit: 0, license: { fileName: "third-party-licenses.md" } },
  optimizeDeps: { include: ["sql-formatter"], exclude: ["monaco-editor"] },
  plugins: [{
    name: "monaco-native-style-nonce",
    enforce: "pre",
    generateBundle() {
      const root = new URL("../../../", import.meta.resolve("monaco-editor/editor/editor.api.js"));
      // Vite's main license manifest covers main chunks only. The formatter
      // worker ships the PostgreSQL formatter and Nearley parser runtime.
      const formatter = new URL(import.meta.resolve("sql-formatter/package.json"));
      const requireFormatter = createRequire(formatter);
      const nearley = pathToFileURL(requireFormatter.resolve("nearley/package.json"));
      const notices = ([[formatter, "LICENSE"], [nearley, "LICENSE.txt"]] as const).map(([manifest, license]) => {
        const pkg = JSON.parse(readFileSync(manifest, "utf8"));
        return pkg.name + " " + pkg.version + "\n\n" + readFileSync(new URL(license, manifest), "utf8");
      });
      this.emitFile({ type: "asset", fileName: "sql-format-worker-licenses.txt", source: notices.join("\n\n") });
      const fontNotice = [
        "Visual Studio Code Codicons · Microsoft and contributors",
        "The Codicon font is distributed unchanged from Monaco Editor.",
        "https://github.com/microsoft/vscode-codicons",
        "Creative Commons Attribution 4.0 International · https://creativecommons.org/licenses/by/4.0/",
        "The Git logo by Jason Long is licensed under CC BY 3.0 · https://creativecommons.org/licenses/by/3.0/",
        "https://github.com/microsoft/vscode-codicons/blob/main/LICENSE",
      ].join("\n");
      this.emitFile({ type: "asset", fileName: "monaco-third-party-notices.txt",
        source: readFileSync(fileURLToPath(new URL("ThirdPartyNotices.txt", root)), "utf8") + "\n\n" + fontNotice + "\n" });
    },
    transformIndexHtml() {
      return [{ tag: "style", attrs: { id: "editor-style-policy" }, injectTo: "head" }];
    },
    transform(code, moduleId) {
      // Vite serves dependency modules with a version query in development.
      const id = moduleId.split("?", 1)[0];
      if (!id.includes("/monaco-editor/esm")) return;
      // Monaco 0.58 ships a second copy of DOMPurify inside its ESM tree.
      // Use the patched dependency pinned by pnpm in both dev and production.
      // Recheck the vendored import before upgrading Monaco.
      if (id.endsWith("/vs/base/browser/domSanitize.js")) {
        const embedded = "'./dompurify/dompurify.js'";
        if (code.split(embedded).length !== 2) this.error("Review Monaco's DOMPurify import for this version.");
        return code.replace(embedded, "'dompurify'");
      }
      if (id.endsWith("/vs/base/browser/dompurify/dompurify.js")) {
        this.error("Monaco must use the patched DOMPurify dependency.");
      }
      if (id.endsWith("/viewLines/viewLine.js")) {
        // Match Monaco's gutter and cursor layout on the first paint of every
        // text row, including rows replaced during asynchronous tokenization.
        for (const [original, replacement] of viewLineLayout) {
          if (code.split(original).length !== 2) this.error("Review Monaco's view-line layout integration for this version.");
          code = code.replace(original, replacement);
        }
      }
      const rendersGeometry = id.includes("/vs/editor/browser/viewParts/") || id.endsWith("/view/viewOverlays.js")
        || id.endsWith("/view/domLineBreaksComputer.js") || id.endsWith("/viewLayout/viewLineRenderer.js");
      const changedGeometry = rendersGeometry && code.includes('style="');
      // Tag the renderer's fixed markup at build time. User SQL never passes
      // through a markup string rewrite, including text that resembles CSS.
      if (changedGeometry) code = code.replaceAll('style="', 'data-editor-geometry="');
      const render = [...renderSinks].find(([path]) => id.endsWith(path));
      if (render) {
        for (const [original, replacement] of render[1]) {
          if (code.split(original).length !== 2) this.error("Review Monaco's line rendering integration for this version.");
          code = code.replace(original, replacement);
        }
        return 'import { editorLineFragment } from "/src/monaco-render-fragment.ts";\n' + code;
      }
      const factory = [...factories].find(([path]) => id.endsWith(path));
      if (!factory) return changedGeometry ? code : undefined;
      let count = 0;
      const result = code.replace(/const style = ([\w.]+)\.createElement\('style'\);/g, (original, owner) => {
        count++;
        return original + "\n    style.nonce = " + owner + ".getElementById('editor-style-policy')?.nonce || '';";
      });
      if (count !== factory[1]) this.error("Review the stylesheet nonce integration for this version of Monaco.");
      return result;
    },
  }],
});
