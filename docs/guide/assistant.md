# Built-in assistant

The assistant is optional. Each request DataStratum sends to a model is shown for review before it is sent. With the Codex app server, you review what DataStratum sends to Codex; Codex adds its own instructions before contacting its provider, so that part is not shown.

[Ask the assistant about a PostgreSQL table](https://www.youtube.com/watch?v=nUdJds_Ik9I) (YouTube, 6:00)

## Configure AI providers

[Set up a local model with Ollama](https://www.youtube.com/watch?v=7REKNLfK01I) (YouTube, 6:00)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/providers-dark.png">
  <img src="../images/providers-light.png" width="1280" alt="Add provider form with a choice of provider type.">
</picture>

In the assistant, choose **AI providers…** to add the services that may receive reviewed requests. Choose **Add provider…**, pick a type and enter its base URL. DataStratum never assumes a model: after adding the provider, choose **Load models** to list the models it offers and pick one, then **Save provider**.

- **OpenAI-compatible** covers OpenAI (`https://api.openai.com/v1`), OpenRouter, LM Studio and Ollama's `/v1` endpoint. Remote services need HTTPS and an API key. A literal loopback address such as `http://127.0.0.1:1234/v1` takes an optional key and is labelled **Local endpoint**: DataStratum cannot see where such a server forwards requests.
- **Anthropic** uses the Messages API at `https://api.anthropic.com` with an API key.
- **Codex app server** (experimental) starts your installed Codex CLI with your existing Codex login. DataStratum reads no Codex credential files. It uses the Codex executable it finds itself, in a standard installation location or on its PATH, or one you pick with **Choose Codex executable…** in the native file dialog. On Windows npm's `codex.cmd` launcher is resolved to the `codex.exe` it would run, and DataStratum starts that executable directly, never through `cmd.exe`. DataStratum refuses an executable that another account could replace and says why: the file, its folder and the folders above it must belong to you, an administrator or the system, and no one else may write to them. Codex starts in an empty temporary folder with its shell, file, web, plugin and MCP tools turned off, and DataStratum declines every command or file-change request. Codex's read-only sandbox prevents writes. It does not hide files: Codex runs as you and could read anything you can read if it had a tool to do so. DataStratum's protection is that it leaves Codex no such tool and grants no request. Closing the turn or the app stops Codex and everything it started. Codex adds its own instructions and sends the request to OpenAI under your Codex account. It requires Codex CLI 0.159 or later.
- **Ollama** uses the native chat API, as the built-in local route does.

**Enter API key…** opens a native window. The key goes straight to the operating system's credential store (or is held in memory for this session) and never passes through the workbench page, the settings file or the activity journal. **Remove key** deletes it and disables a provider that requires one. Saving a different type or base URL deletes the stored key, so a key is never sent to another service. Listing models sends only the key, so **Local providers only** also blocks listing for off-device providers.

Every provider that sends data off this device is labelled **Leaves this device** in the provider list, the recipient menu and each review; Codex is also labelled **Experimental**. **Local providers only** hides every off-device provider wherever a request is reviewed. Under that setting only an Ollama server on this computer, added with the Ollama type, counts as local, because DataStratum checks its model before every request; a **Local endpoint** is refused. Each turn still starts with **Local endpoints only** selected, and sending to an off-device provider requires enabling remote selection and reviewing its exact request. [Verification](../verification/ai-providers.md)

## Review an AI request about a PostgreSQL table

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/assistant-dark.png">
  <img src="../images/assistant-light.png" width="1280" alt="Prepare an assistant turn for the orders table before sending a request.">
</picture>

In a saved PostgreSQL connection, select a base table in Explorer and choose **Configure one turn**. Choose up to three columns, the recipient and the question. Expand **Inspect complete disclosure** to see the exact JSON body and byte count. **Send first request once** sends the prompt and selected identifiers to the displayed model. If the provider asks for `describe_object`, **Allow one metadata read** reads the selected column definitions locally. Review the second request, then choose **Send metadata once** or **Keep result local**. The tool reads catalog entries only. Returned text is displayed in the assistant.

The local recipient uses Ollama at `http://127.0.0.1:11434` with `qwen2.5:1.5b` by default. Install a local model with tool support. To select an existing local installation or model, set `DATASTRATUM_AI_LOCAL_ENDPOINT` and `DATASTRATUM_AI_LOCAL_MODEL` in the desktop process environment before launching. Local-only turns use a literal loopback IP and check the local model's tool capabilities.

For a team Ollama-compatible service, set both `DATASTRATUM_AI_REMOTE_ENDPOINT` (HTTPS) and `DATASTRATUM_AI_REMOTE_MODEL`. If it requires bearer authentication, supply `DATASTRATUM_AI_REMOTE_BEARER` to the native process. The assistant starts each new turn in local-only mode. To send to a team service, enable remote selection and review that recipient’s request. Native transport uses the operating system’s trusted certificates.

A database administrator provisions the dedicated `ds_ai_meta` role and grants it `USAGE` on the selected schema and `REFERENCES` on the permitted columns. The saved login must be able to assume that role and see the selected table. For example, on PostgreSQL 16 the following grants enable metadata for three order columns. Replace `workbench_login` with the intended saved login. Run these statements as your database administrator.

```sql
CREATE ROLE ds_ai_meta NOLOGIN;
GRANT USAGE ON SCHEMA public TO ds_ai_meta;
GRANT REFERENCES (id, customer_id, placed_at) ON public.orders TO ds_ai_meta;
GRANT ds_ai_meta TO workbench_login WITH INHERIT FALSE, SET TRUE;
```

DataStratum checks the effective PostgreSQL permissions for each turn. The metadata role needs zero row-reading and write privileges on the chosen table. Changes to its selected scope invalidate pending consent. After an interrupted send, read the turn status. A new send requires a fresh review.

While a reviewed request is in flight, **Received so far · not yet checked** shows the reply text as it arrives. That text is incomplete and unchecked: the desktop validates the complete reply before the turn continues, and the settled turn replaces it. **Stop waiting** discards it and, after dispatch, still ends the turn as delivery unconfirmed. Under the panel, the provider report shows what the provider stated about this turn: input and output tokens, remaining requests and tokens with their reset time where the provider reports rate limits, and after a failed request its HTTP status, the wait it asked for and a fixed error code. Provider error text is never shown. Ollama requests ask for a streamed reply, which you can read in the reviewed body as `"stream":true`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/assistant-review-dark.png">
  <img src="../images/assistant-review-light.png" width="1280" alt="Review first request showing the selected columns, prompt and an option to inspect the full disclosure.">
</picture>

## Draft a query with the assistant

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/assistant-draft-dark.png">
  <img src="../images/assistant-draft-light.png" width="1280" alt="Drafted SELECT statement ready to open in an SQL editor.">
</picture>

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Draft a query**, choose up to three columns and the recipient, and describe the query you want. The turn then runs exactly like the metadata turn above: **Review first request**, **Send first request once**, **Allow one metadata read**, review the second request and **Send metadata once**. The model receives the same content as a metadata turn, with one difference you can read in each review: its instructions ask for a single PostgreSQL `SELECT` over the selected columns. A provider can also answer the first request without asking for the metadata read. The turn then ends after one request and no read, and **Drafted query** says the statement was written from the selected names alone.

If the reply is exactly one `SELECT` statement, the assistant shows it under **Drafted query**. **Open in SQL editor** places that text in a new SQL editor tab on the same connection, unsaved and unsent. The assistant never runs it. Read it, supply any `$1` parameters under **Parameters**, and use the editor's ordinary **Estimate** or **Run statement** actions if you want to. The turn keeps no history, but the opened text is an ordinary editor document from then on: it outlives the turn and can be kept as a private draft like anything you type.

DataStratum checks the reply's form, not its meaning. It offers the editor only for a single statement of at most 4 KiB that parses as a `SELECT` and contains none of the words `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `INTO` or `SHARE`, so `SELECT … INTO`, row-locking clauses and data-changing `WITH` clauses stay text. Control, invisible format and bidirectional characters, such as a soft hyphen or a tag character, are refused, so the text shown is the text opened. Any other reply is shown as plain text with no editor action. The statement has not been run or checked against the database: it can name a column that does not exist, and a `SELECT` can still call a function that changes data. This turn uses the `ds_ai_meta` privileges described above and reads no rows.

## Explore related tables with the assistant

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/assistant-explore-dark.png">
  <img src="../images/assistant-explore-light.png" width="1280" alt="Selecting related tables to include in the next assistant request.">
</picture>

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Explore related tables**. Picking this task is what lists the tables of the opened table's schema: opening the assistant does not read that list. It holds the tables that both your login and `ds_ai_meta` can see. Choose up to eight of them that the assistant may describe; the opened table is selected to begin with. Under the list, the form says how many tables the schema has and that the provider may ask for all of their names during the turn, including tables you do not select. **Review first request** shows the exact body: your question, the schema name, the approved table names and three tools.

The provider can then ask for one read per reply, and nothing is read until you choose **Allow one metadata read**:

- `list_tables` lists every table of that schema that `ds_ai_meta` can describe, including tables you did not approve. The provider already has the approved names, so this read is how it learns the others. The decision says so and states how many such tables there were in the list you chose from, at most 256 names; the result review then states how many the result actually names.
- `describe_table` returns the columns of one approved table that `ds_ai_meta` holds `REFERENCES` on, with their types and nullability.
- `list_foreign_keys` returns the validated foreign keys between one approved table and the other approved tables. Keys to other tables of the same schema that both roles can see are counted, not named. Keys from other schemas, and from tables your login or `ds_ai_meta` cannot see, are neither named nor counted.

After each read, **Review metadata disclosure** shows the tool result and the exact next request, which carries the whole turn so far. **Send metadata once** sends it; **Keep result local** ends the turn with that result unsent. A request for any other tool, schema or table ends the turn as **Tool request denied**. The desktop reads the reviewed result again immediately before sending it and withholds it if it changed.

A turn is limited to six requests and four reads, 4 KiB per tool result and 12,288 bytes of tool results in all. Longer results are cut to fit and say how many entries are not shown. **Turn budget** shows what has been used. Once the read or request limit is reached, the next request offers no tool and the provider can only answer. A turn stays open for 15 minutes.

When the provider answers, you can ask one follow-up question. **Review follow-up request** shows the exact body, which includes the first answer, and the same limits and approved tables apply to it. **Close turn** ends the turn with the answer kept. Replies are shown as text only.

This task uses the `ds_ai_meta` privileges described above, on every table it should describe. It reads catalog entries only: no rows, no statistics, no comments. It is not offered with the Codex provider, where it has not been exercised.

## Review a proposed PostgreSQL index

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/assistant-index-dark.png">
  <img src="../images/assistant-index-light.png" width="1280" alt="An index proposal showing the SQL, estimated plan and approval status.">
</picture>

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Investigate a query for an index**. Choose three distinct columns for the returned value, bigint equality filter and descending order. Enter the filter value. The query asks PostgreSQL to estimate the first five matching rows. The first request review includes the identifiers and the filter value. **Allow one estimated plan** reads the selected definitions and runs `EXPLAIN` in a separate read-only session. **Send plan once** releases the reviewed estimate to the selected model.

If the model requests an index, choose **Open index proposal**. Review the estimate, exact SQL, recorded writer and saved connection revision. On a **Staging** profile, **Review approval…** opens the final confirmation. **Approve and run once** authorizes that specific build. A normal PostgreSQL index build can block writes to the table. Approval expires after five minutes. A conflicting definition or a change to the bound table ends the proposal.

Choose **Verify in fresh session** to check the index definition. If the connection failed during commit, an observed matching index establishes the current database state. Its creation by the original transaction remains unconfirmed. Reopening the assistant on the same table gives access to saved receipts. Quitting while an approved index is being created asks first, but does not stop it: PostgreSQL creates it entirely or not at all, and at the next start the proposal shows as **Precondition changed** if the index was not yet sent, or as **Outcome unknown**, to verify. [Limits](../verification/limits.md)

This workflow uses the `ds_ai_meta` privileges above. A database administrator also provisions `ds_plan_reader` with schema usage and `SELECT` on the three selected columns, and `ds_index_writer` as the staging table owner with schema usage and creation rights. Both are restricted `NOLOGIN` roles that the saved login can assume. It covers ordinary PostgreSQL heap tables with supported built-in types and index definitions. The application generates a quoted B-tree statement from the two selected keys.
