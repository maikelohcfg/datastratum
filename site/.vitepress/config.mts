import { defineConfig } from "vitepress";
import { version } from "../../package.json";
import { base, sections, repository, engines, youtube } from "../pages.mjs";

const links = items => items.map(([slug, text]) => ({ text, link: "/" + slug }));
const versionLabel = process.env.DOCS_RELEASE ? "v" + version : "Development";

export default defineConfig({
  title: "DataStratum",
  description: "Connect a database, explore tables, edit documents and keys, and run queries in DataStratum.",
  lang: "en-US",
  base,
  srcDir: "generated",
  markdown: { theme: { light: "github-light-high-contrast", dark: "github-dark" } },
  head: [
    ["link", { rel: "icon", href: base + "icon.svg", type: "image/svg+xml" }],
    ["meta", { name: "referrer", content: "no-referrer" }],
  ],
  themeConfig: {
    logo: "/icon.svg",
    search: { provider: "local" },
    nav: [
      { text: "Guide", link: "/guide/tasks" },
      { text: "Engines", items: links(engines) },
      { text: "Troubleshooting", link: "/guide/troubleshooting" },
      { text: versionLabel, link: "/guide/versions" },
    ],
    sidebar: sections.map(([text, items]) => ({ text, collapsed: false, items: links(items) })),
    outline: { level: [2, 3], label: "On this page" },
    socialLinks: [
      { icon: "youtube", link: youtube, ariaLabel: "DataStratum on YouTube" },
      { icon: "github", link: repository },
    ],
    footer: { message: "DataStratum · Apache License 2.0" },
  },
});
