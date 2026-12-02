const paths = {
  appearance: "M12 2a10 10 0 1 1 0 20 10 10 0 0 1 0-20Zm0 1v18a9 9 0 0 0 0-18Z",
  database: "M4 6C4 2 20 2 20 6S4 10 4 6ZM4 6v11c0 4 16 4 16 0V6M4 11.5c0 4 16 4 16 0",
  table: "M4 4h16v16H4zM4 9h16M10 9v11",
  view: "M2 12q10-12 20 0-10 12-20 0Zm13 0a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
  collection: "M4 7 12 3 20 7 12 11ZM4 12l8 4 8-4M4 17l8 4 8-4",
  stack: "M3 7l9-4 9 4-9 4zM3 11l9 4 9-4M3 15l9 4 9-4",
  schema: "M9 3h6v5H9zM3 16h6v5H3zM15 16h6v5h-6zM12 8v4M6 16v-4h12v4",
  folder: "M3 6q0-2 2-2h5l2 3h7q2 0 2 2v8q0 2-2 2H5q-2 0-2-2z",
  code: "M8 7l-5 5 5 5M16 7l5 5-5 5M14 4l-4 16",
  plan: "M3 3h5v5H3zM13 10h7v4h-7zM13 18h7v4h-7zM5.5 8v12H13m-7.5-8H13",
  activity: "M2 12h4l3-7 4 14 3-9 2 2h4",
  history: "M4 7a9 9 0 1 1-1 7M4 3v5h5m3-1v5l4 2",
  refresh: "M20 4v5h-5M4 20v-5h5M4.8 9a8 8 0 0 1 13.8-3L20 9M4 15l1.4 3a8 8 0 0 0 13.8-3",
  skip: "M4 12h11m-4-4 4 4-4 4m8-10v12",
  trash: "M3 6h18M9 6V3h6v3M6 6l1 15h10l1-15m-8 4v7m4-7v7",
  search: "M15.5 15.5L21 21M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0",
  workspace: "M3 6q0-2 2-2h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2zM8 4v16",
  chevron: "M8 4l8 8-8 8",
  side: "M3 4h18v16H3zM9 4v16",
  bottom: "M3 4h18v16H3zM3 14h18",
  fold: "M7 9l5-5 5 5M7 15l5 5 5-5",
  message: "M3 4h18v12H9l-4 4v-4H3zM7 8h10M7 12h7",
  plug: "M8 3v5M16 3v5M6 8h12v3c0 4-3 6-6 6s-6-2-6-6zM12 17v4",
  session: "M3 5h18v14H3zM7 10l2 2-2 2M12 14h4",
  identity: "M3 5h18v14H3zM7 9h5M7 13h4m3 0 2 2 3-4",
  check: "M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0M8.5 12l2.5 2.5 4.5-5",
  close: "M6 6l12 12M18 6L6 18",
  plus: "M12 4v16M4 12h16",
  edit: "M4 20l5-1L20 8l-4-4L5 15zM14 6l4 4",
  sliders: "M3 7h4m4 0h10M3 17h9m4 0h5M11 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0m5 10a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  shield: "M12 3l8 3v5c0 5-4 8-8 10-4-2-8-5-8-10V6zM8.5 12l2.5 2.5 4.5-5",
  key: "M14 3a5.3 5.3 0 0 0-4 8.7L3 18.8V22h3.5l1-1v-2.1h2.2l2-2v-1.7l1.5-1.5A5.4 5.4 0 1 0 14 3Zm2 3.5h.01",
  keys: "M14 3a5 5 0 1 1-2 9.6l-5.9 5.9H3V15l6.1-6A5 5 0 0 1 14 3Zm1.5 3 1 1M12 17l3 3h4v-3l-3-3",
  scan: "M3 9V4h5m8 0h5v5m0 6v5h-5m-8 0H3v-5m1-3h16",
  clock: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 6v6l4 2",
  nativeType: "M3 5h14l4 4v10H3Zm4 5h6m-3 0v5",
  arrowLeft: "M19 12H5m6-6-6 6 6 6",
  arrowRight: "M4 12h15m-6-6 6 6-6 6",
  external: "M13 3h8v8m0-8L10 14m0-9H5a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5",
  lock: "M6 10h12v11H6zM8 10V7a4 4 0 1 1 8 0v3m-4 4v3",
  route: "M6 3a3 3 0 1 0 .01 0ZM18 15a3 3 0 1 0 .01 0ZM6 9v5a4 4 0 0 0 4 4h5",
  flag: "M5 21V4m0 0c4-4 8 4 14 0v9c-6 4-10-4-14 0",
  laptop: "M4 5h16v12H4Zm-2 14h20l-1 2H3l-1-2Z",
  server: "M4 3h16v7H4Zm0 11h16v7H4Zm3-7h.01M7 17.5h.01M16 7h1m-1 10.5h1",
  fingerprint: "M4 10a8 8 0 0 1 16 1m-13 1c0-7 10-7 10 0 0 5 2 7 3 8M4 14c0 4-1 6-2 7m8-9c0-3 4-3 4 0 0 5 1 8 3 10m-6-7c.1 4 0 6-1 8m-4-7c0 3-.5 5-1.5 7",
  info: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 11v6m0-9h.01",
  export: "M5 11v8h14v-8M12 15V3M8 7l4-4 4 4",
  file: "M6 3h8l5 5v13H6zM14 3v6h5M9 13h6m-6 3h5",
  json: "M9 3H7q-2 0-2 3v3q0 3-3 3 3 0 3 3v3q0 3 2 3h2m6-18h2q2 0 2 3v3q0 3 3 3-3 0-3 3v3q0 3-2 3h-2",
  columns: "M3 4h5v16H3zM10 4h5v16h-5zM17 4h5v16h-5zM3 11h5m2-3h5m-5 7h5m2-2h5",
  format: "M3 5h18M3 10h12M3 15h16M3 20h9",
  transaction: "M3 7h15m-4-4 4 4-4 4M21 17H6m4-4-4 4 4 4",
  run: "M7 3l13 9-13 9z",
  runAll: "M3 4l9 8-9 8zM12 4l9 8-9 8z",
  stop: "M5 5h14v14H5z",
  warning: "m12 3 10 17H2L12 3Zm0 6v5m0 3h.01",
};

export type IconName = keyof typeof paths;

export function Icon({ name, className = "" }: { name: IconName; className?: string }) {
  return (
    <svg aria-hidden="true" focusable="false" className={`icon ${className}`} viewBox="0 0 24 24"
      fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round">
      <path d={paths[name]} />
    </svg>
  );
}
