import { formatDialect, mariadb, mysql, postgresql } from "sql-formatter";

self.onmessage = (event: MessageEvent<{text:string; dialect:"mysql" | "mariadb" | "postgresql"}>) => {
  try {
    const { text, dialect } = event.data;
    self.postMessage({ candidate: formatDialect(text, {
      dialect: {mysql, mariadb, postgresql}[dialect],
      tabWidth: 2,
      ...(dialect === "postgresql" ? {paramTypes: {named: [":"]}} : {keywordCase:"upper"}),
    }) });
  } catch {
    self.postMessage({ error: true });
  }
};
