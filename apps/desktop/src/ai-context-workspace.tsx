import { ExactDisclosureBody } from "./exact-disclosure-body";
import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { MAX_AI_EXPLORE_BYTES, MAX_AI_EXPLORE_READS, MAX_AI_EXPLORE_REQUESTS, MAX_AI_EXPLORE_TABLES } from "../../../packages/contracts/src/index";
import type { AiColumn, AiDisclosure, AiExplore, AiPhase, AiRecipient, AiTask, AiTool, AiTurn } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";
import { useAiContext } from "./use-ai-context";
import { emptyIndexQuery, IndexFields, SavedProposals, validIndexQuery } from "./ai-index-context";
import { IndexPlan } from "./index-plan";
import AiProviderSettingsDialog, { Badges, forwards, forwardsText } from "./ai-provider-settings";
import "./ai-context.css";

const text = (s: string) => catalogText(s).text;
const eventNames: Record<string, string> = {
  first_reviewed: "First request ready for review", first_authorized: "First request authorized",
  first_dispatched: "First request dispatched", tool_requested: "describe_object requested",
  tool_authorized: "One metadata read authorized", metadata_reviewed: "Metadata ready for review",
  metadata_authorized: "Metadata disclosure authorized", metadata_dispatched: "Reviewed metadata dispatched",
  completed: "Provider replied · turn closed", declined: "Tool declined", kept: "Metadata kept locally",
  denied: "Tool denied", stale: "Context expired", unavailable: "Provider request failed", uncertain: "Delivery unconfirmed",
  withheld: "Content withheld", stopped: "Turn stopped", released: "Context released",
};
const indexEvents: Record<string, string> = {
  tool_requested: "estimate_index_query requested", tool_authorized: "One estimated plan authorized",
  metadata_reviewed: "Estimated plan ready for review", metadata_authorized: "Plan disclosure authorized",
  metadata_dispatched: "Reviewed plan dispatched", kept: "Plan kept locally",
};
const exploreEvents: Record<string, string> = {
  tool_requested: "Metadata tool requested", metadata_reviewed: "Result ready for review",
  metadata_authorized: "Result disclosure authorized", metadata_dispatched: "Reviewed result dispatched",
  answered: "Provider answered · one follow-up available", followup_reviewed: "Follow-up ready for review",
  followup_authorized: "Follow-up authorized", followup_dispatched: "Follow-up dispatched", kept: "Latest result kept locally",
};
const toolNames: Record<AiTool, string> = { listTables: "list_tables", describeTable: "describe_table", listForeignKeys: "list_foreign_keys" };
const indexTitles: Partial<Record<AiPhase,string>> = {
  declined: "Estimated plan declined", kept: "Plan kept on this device", withheld: "Plan withheld",
};
const steps = ["Context", "Request", "Tool", "Disclosure", "Outcome"];
const titles: Partial<Record<AiPhase, string>> = {
  completed: "Provider reply", declined: "Metadata read declined", kept: "Metadata kept on this device",
  denied: "Tool request denied", stale: "Context changed", unavailable: "Provider request failed",
  uncertain: "Delivery unconfirmed", withheld: "Metadata withheld", stopped: "Turn stopped",
};

function Columns({ columns, nullable }: { columns: AiColumn[]; nullable?: boolean }) {
  return <table className="ai-columns"><thead><tr><th>Column</th><th>{nullable ? "Native type" : "PostgreSQL type"}</th>{nullable && <th>Nullable</th>}</tr></thead>
    <tbody>{columns.map(c => <tr key={c.name}><td><code>{text(c.name)}</code></td><td>{text(c.nativeType)}</td>{nullable && <td>{c.nullable ? "Yes" : "No"}</td>}</tr>)}</tbody></table>;
}
function Payload({ disclosure }: { disclosure: AiDisclosure }) {
  return <details className="ai-payload" key={disclosure.id}><summary>Inspect complete disclosure · {disclosure.bytes} UTF-8 bytes</summary>
    <ExactDisclosureBody body={disclosure.body}/></details>;
}
function Panel({ title, body, children }: { title: string; body?: string; children?: ReactNode }) {
  return <section className="ai-panel"><header><h2>{title}</h2>{body && <p>{body}</p>}</header>{children && <div className="ai-part">{children}</div>}</section>;
}
function Facts({ recipient, object, role, revision }: { recipient?: AiRecipient; object: string; role: string; revision: number }) {
  return <div className="ai-facts">
    <div><small>Recipient</small><strong>{recipient ? text(recipient.label) + " · " + text(recipient.model) : "Select a recipient"}</strong>
      {recipient && <code>{text(recipient.endpoint)}</code>}{recipient && <Badges local={recipient.local} experimental={recipient.experimental} endpoint={recipient.endpoint}/>}</div>
    <div><small>Selected object</small><strong>{object}</strong><code>{role} · Revision {revision}</code></div>
  </div>;
}
function RemoteChoice({ close }: { close: (allow: boolean) => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const first = useRef<HTMLButtonElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const d = dialog.current!, opener = document.activeElement;
    d.showModal(); first.current?.focus();
    return () => { d.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  return <dialog ref={dialog} className="ai-remote" aria-labelledby={id} onCancel={e => { e.preventDefault(); close(false); }}>
    <h2 id={id}>Switch to a remote recipient?</h2><p>Disclosures approved for a remote recipient leave this device.</p>
    <div className="ai-actions"><button ref={first} onClick={() => close(false)}>Keep local only</button>
      <button className="ai-primary" onClick={() => close(true)}>Enable remote selection</button></div></dialog>;
}

const amount = (n: number) => n.toLocaleString("en-US");
// What a multi-step turn has read and how much of its fixed budget is left.
function Budget({ explore }: { explore: AiExplore }) {
  return <div className="ai-budget"><p><b>Turn budget</b> · request {explore.requests} of {MAX_AI_EXPLORE_REQUESTS} · {explore.reads.length} of {MAX_AI_EXPLORE_READS} reads · {amount(explore.disclosedBytes)} of {amount(MAX_AI_EXPLORE_BYTES)} result bytes</p>
    {explore.reads.length > 0 && <ol aria-label="Reads in this turn">{explore.reads.map((r, i) => <li key={i}><code>{toolNames[r.tool]}</code> · {text(r.target)} · {amount(r.bytes)} bytes</li>)}</ol>}</div>;
}
function Scope({ explore }: { explore: AiExplore }) {
  return <><p><b>Tables that may be described</b> · {explore.tables.map(text).join(", ")}</p>
    <p className="ai-note"><b>Table list of schema {text(explore.schema)}</b> · {text(explore.listNotice)}</p></>;
}
// One further question can follow the answer. It is rendered for review before anything is sent.
function FollowUp({ busy, ask, close }: { busy: boolean; ask: (prompt: string) => void; close: () => void }) {
  const [question, setQuestion] = useState("");
  const id = useId();
  return <form onSubmit={e => { e.preventDefault(); if (!busy && question.trim()) ask(question); }}>
    <label htmlFor={id}>Follow-up question</label><textarea id={id} maxLength={500} value={question} disabled={busy} onChange={e => setQuestion(e.target.value)}/>
    <p>One follow-up question can be added to this turn. It is shown for review before it is sent, within the same budget and approved scope.</p>
    <div className="ai-actions"><button className="ai-primary" disabled={busy || !question.trim()}>Review follow-up request</button>
      <button type="button" disabled={busy} onClick={close}>Close turn</button></div></form>;
}
// What the provider reported about this turn's requests: token counts, rate limits and, after a
// failure, the HTTP status. These are numbers and a fixed code; provider error text is never kept.
function Telemetry({ turn }: { turn: AiTurn }) {
  const { usage, rateLimit: rate, failure } = turn;
  const tokens = usage && [usage.inputTokens != null && amount(usage.inputTokens) + " input", usage.outputTokens != null && amount(usage.outputTokens) + " output"].filter(Boolean).join(" · ");
  const limit = rate && [rate.requestsRemaining != null && amount(rate.requestsRemaining) + " requests remaining", rate.tokensRemaining != null && amount(rate.tokensRemaining) + " tokens remaining",
    rate.usedPercent != null && rate.usedPercent + "% of the plan window used", rate.reset && "resets " + text(rate.reset),
    rate.retryAfterSeconds != null && !failure && "retry after " + amount(rate.retryAfterSeconds) + " s"].filter(Boolean).join(" · ");
  const failed = failure && [failure.status != null && "HTTP " + failure.status, failure.retryAfterSeconds != null && "retry after " + amount(failure.retryAfterSeconds) + " s"].filter(Boolean).join(" · ");
  if (!tokens && !limit && !failure) return null;
  return <dl className="ai-telemetry" aria-label="Provider report">
    {failure && <div><dt>Provider failure</dt><dd>{failed && failed + " · "}<code>{failure.code}</code></dd></div>}
    {tokens && <div><dt>Tokens</dt><dd>{tokens} · {usage!.requests === 1 ? "1 request" : usage!.requests + " requests"}</dd></div>}
    {limit && <div><dt>Rate limit</dt><dd>{limit}</dd></div>}</dl>;
}

// The statement is model text. It is shown escaped and handed to an ordinary SQL editor as unsent text.
function DraftedQuery({ sql, reply, connection, open }: { sql: string; reply: string; connection: string; open: (sql: string) => Promise<boolean> }) {
  const [state, setState] = useState<"" | "opening" | "opened" | "failed">("");
  async function send() {
    setState("opening");
    setState(await open(sql).catch(() => false) ? "opened" : "failed");
  }
  // The native check already refuses invisible characters. Escape any here too, so the text shown is the text opened.
  const shown = sql.replace(/[\p{Cf}\p{Zl}\p{Zp}\u0000-\u0008\u000b-\u001f\u007f-\u009f]/gu, c => "\\u{" + c.codePointAt(0)!.toString(16).toUpperCase() + "}");
  return <><pre className="ai-sql" dir="ltr" tabIndex={0} aria-label="Drafted SQL"><code>{shown}</code></pre>
    <p>DataStratum has not run or checked this statement against the database. Opening it places this text in a new SQL editor on {connection}. Review it there and run it yourself. A SELECT can still call functions that change data.</p>
    <div className="ai-actions"><button className="ai-primary" disabled={state === "opening"} onClick={() => void send()}>Open in SQL editor</button></div>
    {state === "opened" && <p role="status">Opened as unsent text in a new SQL editor.</p>}
    {state === "failed" && <p role="alert" className="ai-alert">An SQL editor could not be opened on this connection. Check the connection and try again.</p>}
    <details className="ai-payload"><summary>Complete provider reply</summary><p className="ai-plain">{reply}</p></details></>;
}

export default function AiContextWorkspace({ target, schema, table, active, openProposal, openSql }: {target: Target; schema: string; table: string; active: boolean; openProposal: (id:string)=>void; openSql: (sql:string)=>Promise<boolean>}) {
  const m = useAiContext(target.sessionId, schema, table);
  const { turn, entry } = m;
  const object = displayPgIdentifier(schema) + "." + displayPgIdentifier(table);
  const defaultPrompt = "Explain the selected columns of " + object + ".";
  const [task,setTask] = useState<AiTask>("explain"), [indexQuery,setIndexQuery] = useState(emptyIndexQuery);
  const indexMode = task === "index", exploreMode = task === "explore";
  // A multi-step turn starts from the opened table. Further tables are the operator's choice.
  const [approved, setApproved] = useState<string[] | null>(null);
  const listed = m.tables?.tables ?? [];
  const tables = (approved ?? [table]).filter(name => listed.includes(name));
  const explore = turn?.explore;
  const [prompt, setPrompt] = useState(defaultPrompt);
  const [columns, setColumns] = useState<string[] | null>(null);
  const [recipientId, setRecipientId] = useState("");
  const [localOnly, setLocalOnly] = useState(true);
  const [confirmRemote, setConfirmRemote] = useState(false);
  const [managing, setManaging] = useState(false);
  const [refocus, setRefocus] = useState(false);
  const providers = useRef<HTMLButtonElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const phase = turn?.phase;
  const sending = m.busy === "Waiting for the provider" || phase === "firstSending" || phase === "metadataSending" || phase === "followupSending";
  const busy = !!m.busy;
  const recipient = turn?.recipient ?? entry?.recipients.find(r => r.id === recipientId && (!localOnly || r.local)) ?? entry?.recipients.find(r => r.local);
  const estimating = !!turn?.indexQuery || indexMode;
  const title = phase && ((estimating ? indexTitles[phase] : undefined) ?? titles[phase]);
  const formColumns = indexMode ? [indexQuery.projection,indexQuery.equality,indexQuery.ordering].filter(Boolean) : columns;
  const chosen = turn?.columns ?? (formColumns ?? entry?.columns.slice(0, 3).map(c => c.name) ?? []).filter(name => entry?.columns.some(c => c.name === name));
  const role = entry ? text(entry.role) : "Metadata role";
  const selected = entry?.columns.filter(c => chosen.includes(c.name)) ?? [];
  const step = sending ? (phase === "firstReview" || phase === "firstSending" ? 1 : 3) : !phase ? 0 : phase === "firstReview" ? 1 : phase === "toolRequested" ? 2 : phase === "metadataReview" || phase === "followupReview" ? 3 : 4;
  const formId = useId();
  const lastStep = useRef<string | undefined>(undefined);
  const screen = m.unknown ? "unconfirmed" : sending ? "sending" : phase;
  useEffect(() => {
    if (lastStep.current !== screen && active) heading.current?.focus();
    lastStep.current = screen;
  }, [active, screen]);
  useEffect(() => { if (!active) { setConfirmRemote(false); setManaging(false); } }, [active]);
  // The opener is disabled while the context reloads, so return focus once it is enabled again.
  useEffect(() => { if (refocus && !busy && !sending) { providers.current?.focus(); setRefocus(false); } }, [refocus, busy, sending]);

  function toggleColumn(name: string) {
    const included = new Set(chosen);
    if (included.has(name)) included.delete(name);
    else if (included.size < 3) included.add(name);
    setColumns(entry!.columns.filter(c => included.has(c.name)).map(c => c.name));
  }
  function toggleTable(name: string) {
    const included = new Set(tables);
    if (included.has(name)) included.delete(name);
    else if (included.size < MAX_AI_EXPLORE_TABLES) included.add(name);
    setApproved(listed.filter(t => included.has(t)));
  }
  function changeTask(next: AiTask) {
    setTask(next);
    // Picking the multi-step task is what asks for the schema's table list.
    if (next === "explore" && !m.tables) void m.list();
    setPrompt(next === "index" ? "Inspect the estimated plan for the selected query on " + object + " and propose an index if appropriate."
      : next === "draft" ? "Write a query that lists the selected columns of " + object + ", newest first."
      : next === "explore" ? "How is " + object + " related to the other approved tables?" : defaultPrompt);
  }
  function newTurn() {
    setTask("explain"); setIndexQuery(emptyIndexQuery);
    setLocalOnly(true); setRecipientId(""); setPrompt(defaultPrompt); setColumns(null); setApproved(null); setConfirmRemote(false);
    void m.restart();
  }
  const route = recipient?.kind === "codex"
    ? "Experimental. This request goes to your installed Codex CLI, which adds its own instructions and sends it to OpenAI under your Codex account. Its retention policy applies. Codex commands and file changes are declined."
    : recipient?.local ? "The recipient is a loopback endpoint on this device."
    : recipient && forwards(recipient.local, recipient.endpoint) ? forwardsText + " Treat this request as one that can leave this device."
    : "This request sends the displayed content to your remote provider. Its retention policy applies.";

  return <div className="ai-scroll"><div className="ai-layout">
    <aside className="ai-object" aria-label="Selected table"><div className="ai-crumb">{text(target.connectionName)} / {text(target.database)} / {text(schema)}</div>
      <h2>{text(table)}</h2><p>PostgreSQL table</p>
      {entry && (explore || (exploreMode && !phase)) ? <section className="ai-catalog"><h3>Approved tables</h3>
          <ul>{(explore?.tables ?? tables.map(t => displayPgIdentifier(schema) + "." + displayPgIdentifier(t))).map(t => <li key={t}><code>{text(t)}</code></li>)}</ul><p>Described only under {role}, one reviewed read at a time.</p></section>
        : entry && (!phase || selected.length > 0) && <section className="ai-catalog"><h3>Selected columns</h3><Columns columns={selected}/><p>Visible to {role}.</p></section>}</aside>
    <section className="ai-assistant" aria-label="Contextual assistant">
      <header className="ai-head"><div><span className="ai-crumb">Assistant</span><h1 ref={heading} tabIndex={-1}>AI context &amp; disclosure</h1></div>
        <div className="ai-actions"><button ref={providers} disabled={busy || sending} onClick={() => setManaging(true)}>AI providers…</button>
        {entry && <button disabled={busy || sending} onClick={newTurn}>New turn…</button>}</div></header>
      <ol className="ai-steps" aria-label="Turn progress">{steps.map((s, i) => <li key={s} aria-current={step === i ? "step" : undefined}>{s}</li>)}</ol>
      <Facts recipient={recipient} object={object} role={role} revision={target.connectionRevision}/>
      {!entry ? <Panel title={busy ? "Opening context…" : "Metadata context unavailable"}>{!busy && <button onClick={newTurn}>Check context</button>}</Panel>
        : m.unknown ? <Panel title="Turn status unconfirmed" body="Check the native status before taking another action. A dispatched request may have reached the provider.">
            <div className="ai-actions">{turn && <button className="ai-primary" disabled={busy} onClick={() => void m.action("status")}>Check turn status</button>}
            <button disabled={busy} onClick={newTurn}>Start a new turn</button></div></Panel>
        : sending ? <Panel title="Waiting for the provider" body="The desktop is processing the reviewed request. After dispatch the recipient may already have received its contents.">
            <progress aria-label="Waiting for reply"/>
            {m.stream && <div className="ai-stream"><b>Received so far · not yet checked</b><p className="ai-plain" aria-label="Received so far, not yet checked">{m.stream}</p>
              <small>Incomplete text from the provider, shown as it arrives. The desktop checks the complete reply before the turn continues, and may refuse it.</small></div>}
            <div className="ai-actions"><button disabled={busy && m.busy !== "Waiting for the provider"} onClick={() => void m.action("stop")}>Stop waiting</button>
            {!busy && <button onClick={() => void m.action("status")}>Check turn status</button>}</div></Panel>
        : !turn ? <Panel title="Prepare an assistant turn" body="Choose the recipient and context for this turn.">
            <form onSubmit={e => { e.preventDefault(); if (!recipient || busy || !prompt.trim()) return;
              if (exploreMode) { if (tables.length) void m.review({ recipient, columns: [], task, tables }, localOnly, prompt); }
              else if (chosen.length && (!indexMode || validIndexQuery(indexQuery))) void m.review({ recipient, columns: chosen, indexQuery: indexMode ? indexQuery : null, task }, localOnly, prompt); }}>
              <label className="ai-check"><input type="checkbox" checked={localOnly} disabled={busy || !entry.recipients.some(r => !r.local)}
                onChange={e => { if (!e.target.checked) setConfirmRemote(true); else { setLocalOnly(true); setRecipientId(""); } }}/>Local endpoints only</label>
              <label htmlFor={formId + "-provider"}>Provider and model</label>
              <select id={formId + "-provider"} value={recipient?.id ?? ""} disabled={busy} onChange={e => setRecipientId(e.target.value)}>
                {!recipient && <option value="">Select a recipient</option>}
                {entry.recipients.map(r => <option key={r.id} value={r.id} disabled={localOnly && !r.local}>{text(r.label)} · {text(r.model)}{r.local ? "" : forwards(r.local, r.endpoint) ? " · local endpoint, may forward" : " · leaves this device"}{r.experimental ? " · experimental" : ""}</option>)}</select>
              <label htmlFor={formId + "-task"}>Assistant task</label><select id={formId + "-task"} value={task} disabled={busy} onChange={e=>changeTask(e.target.value as AiTask)}>
                <option value="explain">Explain column metadata</option><option value="draft">Draft a query</option><option value="index">Investigate a query for an index</option>
                <option value="explore">Explore related tables</option></select>
              <label htmlFor={formId + "-prompt"}>Prompt</label><textarea id={formId + "-prompt"} maxLength={500} value={prompt} disabled={busy} onChange={e => setPrompt(e.target.value)} />
              {exploreMode && !m.tables ? <div className="ai-note" role="status"><p>{m.busy === "Listing tables" ? "Listing the tables of schema " + text(displayPgIdentifier(schema)) + " under " + role + "…"
                  : m.unlisted ? "This schema's tables could not be listed, so a multi-step turn is unavailable." : "The tables of this schema have not been listed for this context."}</p>
                {!busy && <button type="button" onClick={() => void m.list()}>{m.unlisted ? "List tables again" : "List tables"}</button>}</div>
              : exploreMode ? <><fieldset disabled={busy}><legend>Tables the assistant may describe in schema {text(displayPgIdentifier(schema))}</legend><div className="ai-choices ai-tables">
                {listed.map(name => <label className="ai-check" key={name}><input type="checkbox" checked={tables.includes(name)}
                  disabled={!tables.includes(name) && tables.length >= MAX_AI_EXPLORE_TABLES} onChange={() => toggleTable(name)}/>{text(name)}</label>)}</div></fieldset>
              <p className="ai-note" aria-label="Table list notice">{text(m.tables!.notice)}</p>
              <p>Choose up to {MAX_AI_EXPLORE_TABLES} tables. The assistant can ask to list every table of this schema that the metadata role can describe, to describe an approved table or to list the foreign keys between approved tables: at most {MAX_AI_EXPLORE_READS} reads and {MAX_AI_EXPLORE_REQUESTS} requests in the turn, 4 KiB per result and {amount(MAX_AI_EXPLORE_BYTES)} bytes of results in all. You decide on every read and review every request before it is sent. Row access is off.</p></>
              : indexMode ? <IndexFields columns={entry.columns} query={indexQuery} change={setIndexQuery} busy={busy}/> : <><fieldset disabled={busy}><legend>Selected columns from {object}</legend><div className="ai-choices">
                {entry.columns.map(c => <label className="ai-check" key={c.name}><input type="checkbox" checked={chosen.includes(c.name)}
                  disabled={!chosen.includes(c.name) && chosen.length >= 3} onChange={() => toggleColumn(c.name)}/>{text(c.name)}</label>)}</div>
                {!entry.columns.length && <p>The metadata role has no visible columns on this table.</p>}</fieldset>
              <p>Choose up to three columns. Row access is off. The desktop asks before reading or sharing metadata.{task === "draft" && " The reply can be opened as unsent text in an SQL editor. The assistant runs nothing."}</p></>}
              <button className="ai-primary" disabled={!recipient || busy || !prompt.trim() || (exploreMode ? !tables.length : !chosen.length || (indexMode && !validIndexQuery(indexQuery)))}>Review first request</button>
            </form><SavedProposals sessionId={target.sessionId} schema={schema} table={table} active={active} open={openProposal}/></Panel>
        : explore && phase === "firstReview" && turn.disclosure ? <Panel title="Review first request" body={route}>
            <strong>Prompt</strong><p className="ai-plain">{prompt}</p><p><b>Tools offered</b> · list_tables, describe_table, list_foreign_keys</p><Scope explore={explore}/>
            <p>The provider can ask for up to {MAX_AI_EXPLORE_READS} reads, one at a time. Each one waits for your decision, and each result is reviewed before it is sent.</p><Budget explore={explore}/>
            <Payload disclosure={turn.disclosure}/><div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={() => void m.action("send")}>Send first request once</button>
              <button disabled={busy} onClick={() => void m.restart()}>Edit context</button><button disabled={busy} onClick={() => void m.action("stop")}>Cancel turn</button></div></Panel>
        : explore && phase === "toolRequested" && explore.request ? <Panel title="Allow this metadata read?" body={"The provider requested one structured tool. The catalog read runs in the desktop under " + role + "."}>
            <code className="ai-tag">{toolNames[explore.request.tool]}</code><p className="ai-note" aria-label="What this read covers">{text(explore.request.detail)}</p>
            <p>Read {explore.reads.length + 1} of {MAX_AI_EXPLORE_READS} · 4 KiB result at most · 8 seconds · 0 data rows</p><Budget explore={explore}/><div className="ai-actions">
              <button className="ai-primary" disabled={busy} onClick={() => void m.action("allow")}>Allow one metadata read</button>
              <button disabled={busy} onClick={() => void m.action("stop")}>Decline and end turn</button></div></Panel>
        : explore && phase === "metadataReview" && turn.disclosure && explore.result != null ? <><Panel title="Review metadata disclosure" body="The requested result is held on this device. Review exactly what the provider would receive.">
            <div className="ai-tools"><code className="ai-tag">{toolNames[explore.reads.at(-1)!.tool]}</code><span>{text(explore.reads.at(-1)!.target)} · {amount(explore.reads.at(-1)!.bytes)} bytes · 0 data rows</span></div>
            <p aria-label="Result notice">{text(turn.message)}</p>
            <pre className="ai-result" dir="ltr" tabIndex={0} aria-label="Tool result"><code>{explore.result}</code></pre>
            <p>The next request includes the earlier prompt, every earlier call and result of this turn, and this result.</p><Budget explore={explore}/>
            <Payload disclosure={turn.disclosure}/><div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={() => void m.action("send")}>Send metadata once</button>
              <button disabled={busy} onClick={() => void m.action("stop")}>Keep result local</button></div></Panel>
            <div className={"ai-callout" + (recipient?.local ? "" : " remote")}><b>{recipient?.local ? "Local recipient" : "Remote disclosure"}</b><p>{route}</p></div></>
        : explore && phase === "answered" ? <Panel title="Provider reply" body="The provider answered. The turn stays open for one follow-up question.">
            <p className="ai-plain" aria-label="Provider reply">{turn.message}</p><Budget explore={explore}/>
            <FollowUp key={turn.id} busy={busy} ask={question => void m.ask(question)} close={() => void m.action("stop")}/></Panel>
        : explore && phase === "followupReview" && turn.disclosure ? <Panel title="Review follow-up request" body={route}>
            <details className="ai-payload"><summary>First answer</summary><p className="ai-plain">{explore.answer}</p></details>
            <p>The follow-up request includes the earlier prompt, every call and result of this turn, the first answer and your question.{explore.requests < MAX_AI_EXPLORE_REQUESTS && explore.reads.length < MAX_AI_EXPLORE_READS ? " The provider can ask for further reads within the budget." : " No further read is offered."}</p><Budget explore={explore}/>
            <Payload disclosure={turn.disclosure}/><div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={() => void m.action("send")}>Send follow-up once</button>
              <button disabled={busy} onClick={() => void m.action("stop")}>Discard question and close turn</button></div></Panel>
        : explore && phase === "completed" ? <Panel title="Provider reply" body="The turn is closed.">
            {explore.answer != null && <><strong>First answer</strong><p className="ai-plain">{explore.answer}</p><strong>Follow-up answer</strong></>}
            <p className="ai-plain" aria-label="Provider reply">{turn.message}</p><Budget explore={explore}/>
            <div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={newTurn}>Prepare new turn</button></div></Panel>
        : phase === "firstReview" && turn.disclosure ? <Panel title="Review first request" body={route}>
            <strong>Prompt</strong><p className="ai-plain">{prompt}</p><p><b>Tool offered</b> · {estimating ? "estimate_index_query" : "describe_object"} · {object}</p><p><b>Columns</b> · {chosen.map(text).join(", ")}</p>
            {turn.indexQuery && <p><b>Query parameter</b> · $1 · bigint · <code>{text(turn.indexQuery.value)}</code></p>}
            <Payload disclosure={turn.disclosure}/><div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={() => void m.action("send")}>Send first request once</button>
              <button disabled={busy} onClick={() => void m.restart()}>Edit context</button><button disabled={busy} onClick={() => void m.action("stop")}>Cancel turn</button></div></Panel>
        : phase === "toolRequested" ? <Panel title={estimating ? "Allow this estimated plan?" : "Allow this metadata read?"} body={estimating ? "The desktop runs read-only EXPLAIN under ds_plan_reader. It reads the selected column definitions and returns zero data rows." : "The provider requested one structured tool. The catalog read runs in the desktop under " + role + "."}>
            <code className="ai-tag">{estimating ? "estimate_index_query" : "describe_object"}</code><p><b>Object</b> · {object}</p><p><b>Columns</b> · {chosen.map(text).join(", ")}</p>
            <p>{estimating ? "One estimated plan · 3 selected columns · 0 data rows" : "One call · 3 columns maximum · 4 KiB result · 5 seconds · 0 data rows"}</p><div className="ai-actions">
              <button className="ai-primary" disabled={busy} onClick={() => void m.action("allow")}>{estimating ? "Allow one estimated plan" : "Allow one metadata read"}</button>
              <button disabled={busy} onClick={() => void m.action("stop")}>Decline tool</button></div></Panel>
        : phase === "metadataReview" && turn.disclosure ? <><Panel title={estimating ? "Review plan disclosure" : "Review metadata disclosure"} body="The requested result is held on this device. Review exactly what the provider would receive.">
            <div className="ai-tools"><code className="ai-tag">{estimating ? "estimate_index_query" : "describe_object"}</code><span>{turn.metadata.length} columns · 0 data rows</span></div>
            <Columns columns={turn.metadata} nullable/>{estimating && <IndexPlan plan={turn.plan}/>}
            <p>{estimating ? "The next request includes the selected query, parameter, column definitions and estimated plan. The provider can propose an index for desktop review." : "The next request includes the earlier prompt, requested arguments and the reviewed column definitions."}</p>
            <Payload disclosure={turn.disclosure}/><div className="ai-actions"><button className="ai-primary" disabled={busy} onClick={() => void m.action("send")}>{estimating ? "Send plan once" : "Send metadata once"}</button>
              <button disabled={busy} onClick={() => void m.action("stop")}>Keep result local</button></div></Panel>
            <div className={"ai-callout" + (recipient?.local ? "" : " remote")}><b>{recipient?.local ? "Local recipient" : "Remote disclosure"}</b><p>{route}</p></div></>
        : turn.sqlDraft ? <Panel title="Drafted query" body={turn.events.includes("metadata_dispatched") ? "The provider replied with one SELECT statement. The turn is closed."
            : "The provider replied with one SELECT statement without asking for the column definitions. It had only the selected names. The turn is closed."}>
            <DraftedQuery key={turn.id} sql={turn.sqlDraft} reply={turn.message} connection={text(target.connectionName)} open={openSql}/>
            <div className="ai-actions"><button disabled={busy} onClick={newTurn}>Prepare new turn</button></div></Panel>
        : <Panel title={turn.proposalId ? "Proposed index" : title ?? "Turn ended"}><p className="ai-plain">{turn.message}</p>
            {turn.task === "draft" && phase === "completed" && <p>This reply is not exactly one SELECT statement, so it cannot be opened in an SQL editor. Nothing was run.</p>}
            {turn.proposalId && <button className="ai-primary" disabled={busy} onClick={()=>openProposal(turn.proposalId!)}>Open index proposal</button>}
            <button className={turn.proposalId ? undefined : "ai-primary"} disabled={busy} onClick={newTurn}>Prepare new turn</button></Panel>}
      {m.error && <p role="alert" className="ai-alert">{m.error}</p>}
      {turn && !m.unknown && <Telemetry turn={turn}/>}
      <details className="ai-log"><summary>Local activity · {turn?.events.length ?? 0} events</summary>
        {turn?.events.length ? <ol>{turn.events.map((event, i) => <li key={i}>{(estimating ? indexEvents[event] : turn.task === "explore" ? exploreEvents[event] : undefined) ?? eventNames[event] ?? text(event)}</li>)}</ol> : <p>No events recorded.</p>}
        <p>History is off for this turn.</p></details>
      <span className="ai-sr-only" role="status">{m.busy || title}</span>
      {managing && active && <AiProviderSettingsDialog close={() => { setManaging(false); setRefocus(true); if (!turn && !busy) void m.restart(); }}/>}
      {confirmRemote && active && <RemoteChoice close={allow => { setConfirmRemote(false); if (allow) setLocalOnly(false); }}/>}
    </section></div></div>;
}
