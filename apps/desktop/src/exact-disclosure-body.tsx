export function ExactDisclosureBody({body, multiline=false}: {body:string;multiline?:boolean}) {
  // Invisible format characters can reorder text visually. Show their Unicode
  // escapes plus the exact UTF-8 bytes whenever one occurs in the native body.
  const escaped = body.replace(/[\p{Cf}\p{Zl}\p{Zp}\p{Cc}]/gu, c =>
    multiline && c === "\n" ? c : "\\u{" + c.codePointAt(0)!.toString(16).toUpperCase() + "}");
  const changed = escaped !== body;
  return <>
    {changed && <p>Control and formatting characters are shown as Unicode escapes.</p>}
    <pre dir="ltr" tabIndex={0}>{escaped}</pre>
    {changed && <details><summary>Exact UTF-8 bytes</summary><pre tabIndex={0}>
      {Array.from(new TextEncoder().encode(body), b => b.toString(16).padStart(2, "0")).join(" ")}</pre></details>}
  </>;
}
