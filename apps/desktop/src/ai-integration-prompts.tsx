import {useEffect, useState} from "react";
import type {McpAssistantSummary, McpClient} from "../../../packages/contracts/src/index";
import {CopyBlock, Progress} from "./ai-integration-setup";
import {text} from "./mcp-grant-review";

export const live = (expires:string|null) => expires===null || Date.parse(expires) > Date.now();
export const paired = (client:McpClient) => client.connected && ["active","paired"].includes(client.status);
export function futurePolicies(summary?:McpAssistantSummary) {
  const policies = (summary?.sets ?? []).filter(set=>set.server.clientId===summary?.clientId && set.mode==="future" && live(set.expiresAt));
  return { active: policies.some(set=>!set.notice), needsCheck: policies.some(set=>!!set.notice) };
}

const discoverContext = "Call get_session_context without an after cursor. If the response includes nextAfter, pass it as after to the same tool for the next page. ";

export function Verification({client, summary, done}: {client:McpClient;summary?:McpAssistantSummary;done:()=>void}) {
  const count = summary?.clientId === client.id && paired(client) && client.keyFingerprint
    && summary.verificationKey === client.keyFingerprint && Number.isSafeInteger(summary.contextRequests)
    && summary.contextRequests >= 0 ? summary.contextRequests : undefined;
  const [baseline,setBaseline] = useState(count);
  // Wait for the first inbox receipt before offering the test. A missing
  // snapshot or a counter reset requires a new baseline, never a success.
  useEffect(() => {
    if (count === undefined || baseline === undefined || count < baseline) setBaseline(count);
  }, [baseline,count]);
  const verified = count !== undefined && baseline !== undefined && count > baseline;
  return <>
    <Progress step={3}/>
    <section className="mcp-card">
      <header><h2>Verify it works</h2><p><bdi>{text(client.label)}</bdi> · Session {client.keyFingerprint.slice(-6)}</p></header>
      <div className="mcp-section">
        {!paired(client) ? <p role="status">This session ended. Reconnect the assistant to try again.</p> :
          summary?.verificationKey === null ? <p role="status">Keep one session for this assistant open to verify it.</p> :
          count === undefined || baseline === undefined || count < baseline ? <p role="status">Waiting for the desktop to confirm this session. The test prompt will appear automatically.</p> :
          verified ? <p className="ai-verified" role="status">Verified. This session requested its DataStratum context. This check confirms the connection only. Database access is separate.</p> :
          <><p>Paste this in the assistant you just paired. Leave DataStratum open while it checks the connection.</p>
            <CopyBlock primary label="Copy test prompt" value={"Use DataStratum now. " + discoverContext + "Summarize only the access currently available. Include handles to distinguish same-name databases. Do not run SQL, read rows or make changes."}/>
            <p role="status">Waiting for a new get_session_context request from this session…</p>
            <p>Check that the assistant has enabled DataStratum and approved the tool call. Copying a prompt alone cannot verify the session.</p></>}
      </div>
      <div className="mcp-actions"><button onClick={done}>{verified ? "Done" : "Back to assistant"}</button></div>
    </section>
  </>;
}

const examples:Record<string,[string,string]>={
  list_databases:["Find shared databases","Call list_databases on the first page without a connection filter or after cursor. Pass each nextAfter value as after until there are no more pages. List the database grant targets and their handles."],
  search_schema:["Find an object","Ask me for a search term and find matching objects in the shared schema."],
  get_indexes:["Inspect indexes","List the reviewed table’s indexes and explain what each covers."],
  get_table_statistics:["Inspect table statistics","Summarize the available statistics and distinguish estimates from exact values."],
  get_object_ddl:["Understand a definition","Ask which object I mean. Explain the visible parts of its definition and flag omissions. Do not execute SQL."],
  get_index_usage:["Check index usage","Which indexes show little use in the available statistics? State what the observation period can tell us. Do not recommend dropping an index based on this alone."],
  get_table_health:["Check table health","Summarize the available table health indicators. Explain any missing evidence."],
  get_active_queries:["Inspect active queries","Summarize current activity and highlight long-running work where timing is available. Do not cancel anything."],
  get_lock_waits:["Investigate blocking","Explain the lock waits you can see. Do not change any sessions."],
  open_in_editor:["Prepare an SQL draft","Ask what I need and request a draft in the editor for my review. Do not execute it."],
  open_table:["Open a table","Ask me which shared table to open and request that I review it in DataStratum."],
  open_diagram:["Explore a diagram","Request a diagram of the shared objects for me to review in DataStratum."],
  propose_index:["Suggest an index","Ask for my workload and propose one index for desktop review. Do not apply it."],
  propose_migration:["Plan a migration","Propose a migration for desktop review. Do not apply changes."],
  list_objects:["Explore a database","List the objects available to you and group them by type."],
  get_relationships:["Understand relationships","Explain the foreign key relationships you can see. Use only the approved metadata."],
  describe_object:["Explain a table","Describe the approved columns, their native types and which accept nulls."],
  compare_schemas:["Compare schemas","Show me the connection handles. Ask me to choose two by handle and identify the reference. Never guess. Use compare_schemas with those connection handles to compare visible object names and kinds. Flag truncated pages and scope differences before concluding anything is missing."],
  explain_query:["Understand a query plan","Explain the estimated plan for my query. Ask me for the query first and do not execute it."],
  execute_read_query:["Answer a data question","Ask what I want to measure, the date range and the table to use. Run one bounded read-only query for aggregate totals. Wait for any required result approval and flag truncation."],
  propose_data_changes:["Propose a staging edit","Ask me for the replacement text, then propose it for the approved staging cell. Leave the decision to me in DataStratum."],
};

const collections:typeof examples = {
  list_objects:["Explore collections","List shared MongoDB collections. Give me the names and flag any partial list."],
  search_schema:["Find a collection","Ask for a name fragment, then find matching MongoDB collections."],
  describe_object:["Identify a collection","Ask me which MongoDB collection to check. Confirm the visible namespace and collection name. Do not infer fields or document structure."],
  get_indexes:["Inspect collection indexes","Summarize available MongoDB collection index definitions. Explain key order using only index metadata."],
  get_table_statistics:["Estimate document count","Ask me for a shared MongoDB collection and report its estimated document count. Explain why this is an estimate."],
  open_table:["Open a collection","Ask which MongoDB collection I want to open. Send an open_table request for desktop review."],
  open_diagram:["Open a collection diagram","Request a MongoDB diagram in DataStratum for review. Do not infer document fields or relationships."],
};

const keyspaces:typeof examples = {
  list_objects:["Identify shared keyspaces","List the visible Redis or Valkey keyspaces and their logical databases."],
  describe_object:["Explain a keyspace","Use the keyspace metadata to identify its logical database and explain the key-value model."],
  get_table_statistics:["Count keys","Use get_table_statistics to report the Redis or Valkey DBSIZE count. Explain that it is exact only at the time of the read."],
  open_diagram:["Open a keyspace diagram","Request a diagram of the authorized Redis or Valkey keyspace in DataStratum for my review."],
};

export function activeTasks(client:McpClient, summary?:McpAssistantSummary) {
  const tasks = new Map<string,[string,string]>();
  if (!paired(client) || summary?.paused) return tasks;
  if (summary?.clientId !== client.id) summary = undefined;
  const add=(operation:string) => {if(Object.hasOwn(examples,operation)) tasks.set(operation,examples[operation]);};
  const future = futurePolicies(summary);
  if (future.active || future.needsCheck || summary?.access.some(grant=>grant.clientId===client.id && live(grant.expiresAt))) add("list_databases");
  if(client.status==="active" && client.grant && live(client.grant.expiresAt))add("describe_object");
  if(summary?.catalog?.status==="active" && live(summary.catalog.expiresUtc)) {add("list_objects");add("get_relationships");}
  if(client.comparison && live(client.comparison.expiresAt) && !client.comparison.delivered)
    tasks.set("captures",["Compare approved captures","Use list_comparison_grants and compare_schemas with the approved capture grant once. Summarize the reviewed structural differences and any uncertain observations."]);
  if(client.change?.phase==="granted" && live(client.change.expiresAt))tasks.set("cell",examples.propose_data_changes);
  if(client.rowRead?.status==="active" && live(client.rowRead.expiresAt))tasks.set("rows",["Summarize approved rows","Read the one approved row page once and summarize it without repeating individual values."]);
  if(client.query?.status==="active" && live(client.query.expiresAt))tasks.set("estimate",["Explain an approved estimate","Use the approved query estimate once to explain costly steps. Do not run the query."]);
  if(client.query?.status==="delivered" && client.query.allowEditor && live(client.query.expiresAt))tasks.set("draft",["Open a query draft","Open the approved query in DataStratum’s editor as an unsent draft."]);
  if(client.comparison?.delivered && !client.comparison.opened && client.comparison.allowProposal && live(client.comparison.expiresAt))
    tasks.set("migration",["Review a migration","Open the reviewed schema comparison as a migration proposal for me. Do not apply it."]);
  for(const grant of summary?.sql ?? []) {
    if(grant.clientId!==client.id || grant.status!=="active" || !live(grant.expiresAt))continue;
    const guided=summary?.access.find(item=>item.sqlGrantId===grant.id);
    if(guided && !live(guided.expiresAt))continue;
    if(guided?.options.permissions?.sql!=="block")add("execute_read_query");
    if(guided?.options.permissions?.explain!=="block")add("explain_query");
  }
  const comparable = new Set<string>();
  for (const grant of summary?.access ?? []) {
    if (!live(grant.expiresAt) || grant.clientId !== client.id) continue;
    const engine = grant.scope.engine.toLowerCase();
    const model = engine === "mongodb" ? "collection" : ["redis","valkey"].includes(engine) ? "keyspace" : "relational";
    for (const op of grant.operations) {
      // SQL grants have their own expiry and suspension state above.
      if (["execute_read_query","explain_query","get_query_result"].includes(op)) continue;
      if (model !== "relational") {
        const library = model === "collection" ? collections : keyspaces;
        if (Object.hasOwn(library,op)) {
          const [name,prompt] = library[op];
          const limit = model === "collection" ? "Use metadata only. Do not read documents." : "Do not scan or read individual keys or values.";
          tasks.set(model+"-"+op,[name,prompt+" "+limit]);
        }
        continue;
      }
      if (op==="compare_schemas") {
        if (grant.operations.includes("list_objects")) comparable.add(grant.id);
      } else if (op==="propose_data_changes") {
        tasks.set(op,["Draft a data change","Ask me for the intended data change. Prepare a proposal for desktop review without executing it."]);
      } else add(op);
    }
  }
  if (comparable.size >= 2 && summary?.verificationKey !== null) add("compare_schemas");
  return tasks;
}

export function PromptLibrary({client,summary}:{client:McpClient;summary?:McpAssistantSummary}) {
  const tasks=activeTasks(client,summary);
  if(!tasks.size)return null;
  return <section className="mcp-card"><header><h2>Try a task</h2><p>Copy a prompt into this assistant. Check its choice of database before sharing results.</p></header>
    <div className="mcp-section">{[...tasks].map(([key,[name,prompt]])=><details key={key}><summary>{name}</summary>
      <CopyBlock label="Copy prompt" value={"Use DataStratum. "+discoverContext+
        (key==="compare_schemas" ? "" : "If multiple targets are possible, show their handles and ask me to choose by handle. Never guess. ")+prompt}/></details>)}</div>
  </section>;
}
