import { formatDialect, postgresql } from "sql-formatter";

self.onmessage = (event: MessageEvent<string>) => {
  try {
    self.postMessage({ candidate: formatDialect(event.data, { dialect: postgresql, tabWidth: 2 }) });
  } catch {
    self.postMessage({ error: true });
  }
};
