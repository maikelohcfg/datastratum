<script setup lang="ts">
import { withBase } from "vitepress";
import { engines, youtube } from "../../pages.mjs";
import GuideShot from "./GuideShot.vue";

const groups = [
  ["SQL servers", engines.slice(0, 4), "M4 5C4 1 20 1 20 5S4 9 4 5M4 5v14c0 4 16 4 16 0V5M4 12c0 4 16 4 16 0"],
  ["Documents and keys", engines.slice(4, 7), "M12 3 2 8l10 5 10-5-10-5M2 12l10 5 10-5M2 16l10 5 10-5"],
  ["Local files", engines.slice(7), "M5 3h9l5 5v13H5V3ZM14 3v6h5M9 13h6M9 17h4"],
] as const;
const tasks = [
  ["Find and edit a Redis key", "guide/documents-and-keys.html#edit-a-redis-or-valkey-string"],
  ["Search a wide MongoDB collection", "guide/documents-and-keys.html#browse-a-mongodb-collection"],
  ["Run SQL and export results", "guide/sql-editor.html"],
  ["Filter a table and change a cell", "guide/table-data.html"],
  ["Join DuckDB and Parquet data", "guide/local-files.html#join-a-duckdb-table-with-a-parquet-file"],
  ["Check a transfer before writing", "guide/data-movement.html"],
  ["Back up a PostgreSQL database", "guide/postgresql-schema.html#back-up-and-restore-a-postgresql-database"],
  ["Give an assistant read access", "ai-integrations.html#choose-database-access"],
];
</script>

<template>
  <main class="guide-home">
    <header class="guide-intro">
      <div>
        <p class="guide-eyebrow">Desktop user guide</p>
        <h1>Explore DataStratum</h1>
        <p class="guide-lead">Find an order in the sample shop, run your first query or connect to your own database.</p>
        <div class="guide-actions">
          <a :href="withBase('/getting-started.html')">Try the sample shop <span aria-hidden="true">→</span></a>
          <a :href="withBase('/guide/connections.html')">Connect a database</a>
        </div>
        <div class="guide-install">
          <a :href="withBase('/guide/install.html')">Install DataStratum</a>
          <a :href="youtube" target="_blank" rel="noopener noreferrer">Watch tutorials on YouTube <span aria-hidden="true">↗</span></a>
        </div>
      </div>
      <GuideShot name="sample-shop-orders" :width="2560" :height="1600" hero alt="The sample shop filtered to the two shipped orders, 101 and 103."/>
    </header>
    <section>
      <h2>Choose your engine or file</h2>
      <div class="engine-groups">
        <div v-for="[name, links, path] in groups" :key="name">
          <h3><svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" aria-hidden="true"><path :d="path"/></svg>{{ name }}</h3>
          <ul>
            <li v-for="[slug, title] in links" :key="slug">
              <a :href="withBase('/' + slug + '.html')">{{ title }}</a>
            </li>
          </ul>
        </div>
      </div>
    </section>
    <section>
      <h2>Common tasks</h2>
      <ul class="task-links">
        <li v-for="[task, path] in tasks" :key="path">
          <a :href="withBase('/' + path)">{{ task }} <span aria-hidden="true">→</span></a>
        </li>
      </ul>
    </section>
    <div class="guide-end">
      <a :href="withBase('/guide/tasks.html')">Browse all desktop tasks →</a>
      <a :href="withBase('/guide/troubleshooting.html')">Troubleshoot a problem →</a>
    </div>
  </main>
</template>
