import assert from "node:assert/strict";
import { savedComparison } from "./schema-comparison-browser.mjs";
import { migrationFixture } from "./migration-plan-browser.mjs";

function applyFixture() {
  const base = window.__TAURI_INTERNALS__.invoke;
  const db = window.migrationTest, captures = window.comparisonTest.receipts;
  const target = captures.find(r => r.id === "stage");
  target.role = "ds_migrator";
  captures.find(r => r.id === "newer").role = target.role;
  const state = window.applyTest = { calls: [], receipt: null, fresh: "expected", check: "ready", start: "running", brokenSql: false };
  const persisted = sessionStorage.getItem("test-admitted-migration");
  if (persisted) {
    state.receipt = JSON.parse(persisted);
    db.stale = true;
  }
  const steps = db.drift ? [
    ["Drop CHECK constraint", "key", "orders_status_check", "Removes the target CHECK constraint."],
    ["Add column", "column", "phone", "Adds a nullable text column."],
    ["Build replacement index", "index", "orders_customer_lookup", "Builds the new definition."],
    ["Drop index", "index", "orders_customer_lookup", "Removes the index with the old definition."],
    ["Rename replacement index", "index", "orders_customer_lookup", "Gives the replacement the reviewed name."],
    ["Add CHECK constraint (NOT VALID)", "key", "orders_status_check", "Adds the CHECK constraint as NOT VALID."],
    ["Validate CHECK constraint", "key", "orders_status_check", "Reads every existing row in a separate transaction."],
  ] : [
    ["Add column", "column", "packing_slot", "Nullable smallint"],
    ["Create index", "index", "Packing slot lookup", "B-tree on packing_slot"],
    ["Set default", "column", "quantity", "1"],
  ];
  const destructive = db.drift ? [1, 4] : [];
  const omissions = [["Changed index", "index", "Line price lookup", "Old index retained"], ["Reference-only table","table","package_tags","Absent"]];
  const extra = [["Changed column","column","unexpected","Original default"]];
  async function hold(cmd) {
    if (state.delay !== cmd) return;
    state.delay = null;
    await new Promise(r => { state.release = r; });
    state.release = null;
  }
  window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
    if (!cmd.startsWith("migration_apply_")) return base(cmd,args);
    const op = cmd.slice("migration_apply_".length);
    const { referenceId, targetId } = args;
    state.calls.push({ op, args });
    if (referenceId !== "dev" || targetId !== "stage") return null;
    let s = state.receipt;
    if (op === "status") {
      const observed = structuredClone(s);
      await hold(op);
      return observed;
    }
    if (op === "prepare") {
      if (s) return structuredClone(s);
      const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(db.sql));
      s = state.receipt = { referenceId, targetId, phase:"disconnected",verification:"unchecked", planFingerprint:args.planFingerprint,
        sqlHash:Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2,"0")).join(""), runId:null, approvalId:null,
        endpoint:"[127.0.0.1]:5432",lockSummary:"ACCESS EXCLUSIVE through commit on Order Lines.",stepCount:steps.length,destructiveSteps:destructive,omissionCount:2,unexpectedCount:0,completedSteps:0,executedSteps:0,
        transactions:db.drift ? ["not_started","not_started"] : ["not_started"],statementBound:"15s",
        message:"Open the saved Staging profile to check its target.",sqlstate:null,freshTarget:null };
      return structuredClone(s);
    }
    if (op === "close") { if (!s?.runId) state.receipt = null; return; }
    if (op === "evidence") {
      const list = args.section === "steps" ? steps : args.section === "omissions" ? omissions : extra;
      const items = list.slice(args.offset, args.offset+(db.drift ? 32 : 2)).map(([label,kind,name,expected]) => {
        const wrong = s.verification === "different" && name === "quantity";
        return { label, object:{kind,name,table:kind==="table" ? name : "Order Línes"},expected,observed:s.freshTarget ? wrong?"7":expected:null,matches:s.freshTarget ? !wrong:null };
      });
      return {...args,planFingerprint:s.planFingerprint,items,nextOffset:args.offset + items.length < list.length ? args.offset + items.length : null};
    }
    if (op === "sql") {
      const split = db.sql.indexOf("CREATE INDEX"), first = db.sql.slice(0,split), n = new TextEncoder().encode(first).length;
      if (args.offset !== 0 && args.offset !== n) throw Error("Invalid UTF-8 offset");
      await hold(op);
      return {...args,text:args.offset ? db.sql.slice(split):state.brokenSql ? first.replace("ALTER","alter"):first,nextOffset:args.offset?null:n};
    }
    if (op === "connect") Object.assign(s,{phase:"connected",message:"The saved connection is open."});
    if (op === "check") Object.assign(s,{phase:state.check,approvalId:state.check==="ready" ? "approval-t1":null,sqlstate:state.check==="denied"?"42501":null,message:"Native preflight completed."});
    if (op === "start") {
      if (s.phase !== "ready" || args.planFingerprint !== s.planFingerprint || args.sqlHash !== s.sqlHash || args.approvalId !== s.approvalId ||
          JSON.stringify(args.destructiveSteps) !== JSON.stringify(s.destructiveSteps) || !["15s","1min","5min","15min"].includes(args.statementBound)) throw Error("Invalid approval");
      Object.assign(s,{phase:state.start,approvalId:null,runId:"run-65",executedSteps:1,completedSteps:0,statementBound:args.statementBound,
        transactions:db.drift ? ["open","not_started"] : ["open"],message:"One statement ran."});
      if (state.start === "committing") Object.assign(s,{executedSteps:3,transactions:["committing"]});
      if (state.start === "validating") Object.assign(s,{executedSteps:6,completedSteps:6,transactions:["committed","open"]});
      if (state.loseReply) throw Error("Lost delivery");
    }
    if (op === "cancel") Object.assign(s,{phase:"cancelling",message:"PostgreSQL is processing the cancellation request."});
    if (op === "verify") {
      if (args.runId !== s.runId || !["committed","unknown","rolled_back","partial"].includes(s.phase)) throw Error("Unexpected verification");
      s.verification = state.fresh;
      s.message = s.verification === "expected" ? "The fresh session observed all three changes." : "Fresh session observation.";
      if (["expected","different","baseline"].includes(s.verification)) {
        s.freshTarget = { ...captures.find(r => r.id === "newer"), role: target.role, server: target.server };
        if (state.renamedProfile) Object.assign(s.freshTarget, {connectionName:"Renamed Staging", connectionRevision:target.connectionRevision+1});
        s.unexpectedCount = state.fresh==="different"?1:0;
      }
    }
    return structuredClone(s);
  };
}

// Destructive confirmation, validation after the first commit and a failed validation on existing rows.
async function verifyDriftApply(browser, origin, watch) {
  const page = await browser.newPage({ viewport: {width:1280,height:800} });
  watch(page);
  const drift = "window.migrationTest.drift=true;window.migrationTest.pageSize=32;window.migrationTest.sql=window.migrationTest.driftSql;";
  await page.addInitScript({content: "(" + savedComparison + ")();(" + migrationFixture + ")();" + drift + "(" + applyFixture + ")();"});
  const button = (name, root = page) => root.getByRole("button",{name,exact:true});
  const heading = name => page.getByRole("heading",{name,exact:true}).waitFor();
  const apply = page.getByRole("region",{name:"PostgreSQL migration application"});
  const dialog = page.getByRole("dialog",{name:"Apply 7 statements?"});
  try {
    await page.goto(origin);
    await button("Saved schema snapshots").click(); await button("Compare captures…").click();
    const chooser = page.getByRole("dialog",{name:"Compare saved captures"});
    await chooser.getByLabel("Target capture").selectOption("stage"); await button("Compare captures",chooser).click();
    await button("Review migration plan").click(); await button("Prepare apply…").click();
    await button("Connect to Staging",apply).click(); await button("Check live target",apply).click(); await heading("Live target checks");
    assert.equal(await apply.getByRole("region",{name:"Reviewed changes"}).getByText("Destructive",{exact:true}).count(), 2);
    await button("Review and apply…",apply).click();
    await dialog.getByRole("region",{name:"SQL to approve"}).waitFor();
    const group = dialog.getByRole("group",{name:"2 steps remove target objects"});
    await group.getByText(/^Step 1 · Drop CHECK constraint · /).waitFor(); await group.getByText(/^Step 4 · Drop index · /).waitFor();
    const confirm = group.getByRole("checkbox");
    await confirm.waitFor(); await page.waitForFunction(() => !document.querySelector(".ma-destructive input")?.disabled);
    assert.ok(await button("Apply to Staging",dialog).isDisabled());
    await confirm.check(); assert.ok(await button("Apply to Staging",dialog).isEnabled());
    await confirm.uncheck(); assert.ok(await button("Apply to Staging",dialog).isDisabled());
    assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await confirm.check();
    // The statement limit defaults to 15 seconds. A longer limit states how long locks can be held.
    const limit = dialog.getByRole("group",{name:"Statement time limit"});
    assert.ok(await limit.getByRole("radio",{name:"15 seconds (default)",exact:true}).isChecked());
    await limit.getByText(/^Each statement stops after 15 seconds/).waitFor();
    await limit.getByRole("radio",{name:"5 minutes",exact:true}).check();
    await limit.getByText(/^Each statement may run for up to 5 minutes\. The locks listed above stay held .* Each wait for a lock still stops after 2 seconds\.$/).waitFor();
    assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.evaluate(()=>{window.applyTest.start="validating";});
    await button("Apply to Staging",dialog).click(); await heading("Validating CHECK constraints");
    const started = await page.evaluate(() => window.applyTest.calls.filter(c => c.op === "start").map(c => [c.args.destructiveSteps, c.args.statementBound]));
    assert.deepEqual(started, [[[1,4], "5min"]]);
    assert.equal(await button("Cancel transaction",apply).count(), 0);
    await apply.getByText("Each validation statement may run for up to 5 minutes and cannot be cancelled from here.",{exact:false}).waitFor();
    // Validation ran. It is not committed until PostgreSQL replies to its COMMIT.
    await page.evaluate(()=>Object.assign(window.applyTest.receipt,{phase:"committing",executedSteps:7,completedSteps:6,transactions:["committed","committing"],
      message:"The main transaction committed and its steps are in place. Validation ran and is not committed until PostgreSQL replies to its COMMIT."}));
    await heading("Waiting for validation commit acknowledgement");
    await apply.getByText("7 of 7 statements executed on Staging · 6 committed. 1 executed statement is not committed until PostgreSQL acknowledges COMMIT.").waitFor();
    // The desktop stopped awaiting that reply. Recovery reports the main commit and an unknown validation.
    await page.evaluate(()=>Object.assign(window.applyTest.receipt,{phase:"unknown",transactions:["committed","unknown"],
      message:"The original desktop stopped while awaiting PostgreSQL’s reply to the validation COMMIT. The main transaction committed and its steps are in place. Whether validation committed is still unknown. Verify from a fresh connection."}));
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await heading("Main transaction committed · Validation outcome unknown");
    const outcomes = apply.getByRole("definition");
    assert.deepEqual(await apply.locator(".ma-transactions").first().evaluate(el => [...el.querySelectorAll("dt,dd")].map(n => n.textContent)),
      ["Main transaction","Committed","Validation transaction","Unknown · verify from a fresh connection"]);
    assert.ok(await outcomes.count() >= 2);
    await apply.getByText("Capture and transaction details").click();
    await apply.getByText("5 minutes",{exact:true}).waitFor();
    await page.evaluate(()=>Object.assign(window.applyTest.receipt,{phase:"partial",sqlstate:"23514",executedSteps:7,completedSteps:6,transactions:["committed","not_committed"],
      message:"The first transaction committed and its steps are in place. Validation did not commit. PostgreSQL reported: check constraint \"orders_status_check\" of relation \"orders\" is violated by some row. The added CHECK constraints remain NOT VALID."}));
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await heading("First transaction committed · Validation failed");
    await apply.getByText(/is violated by some row\..* · SQLSTATE 23514$/).waitFor();
    await page.evaluate(()=>{window.applyTest.fresh="different";});
    await button("Verify on fresh connection",apply).click(); await heading("Fresh schema differs from the expected result");
    await apply.getByText("The first transaction committed. The validation transaction did not, so its CHECK constraints remain NOT VALID.").waitFor();
    assert.equal(await page.evaluate(() => window.applyTest.calls.filter(c => c.op === "start").length), 1);
  } finally { await page.close(); }
}

export async function verifyMigrationApply(browser, origin, watch) {
  const page = await browser.newPage({ viewport: {width:1440,height:900} });
  watch(page);
  await page.addInitScript({content: [savedComparison,migrationFixture,applyFixture].map(fn => "("+fn.toString()+")();").join("")});
  const button = (name, root = page) => root.getByRole("button",{name,exact:true});
  const heading = name => page.getByRole("heading",{name,exact:true}).waitFor();
  const dialog = page.getByRole("dialog",{name:"Apply 3 statements?"});
  const apply = page.getByRole("region",{name:"PostgreSQL migration application"});
  const plan = page.getByRole("region",{name:"PostgreSQL migration plan"});
  const sql = dialog.getByRole("region",{name:"SQL to approve"});
  async function openPair() {
    await button("Saved schema snapshots").click();
    await button("Compare captures…").click();
    const chooser=page.getByRole("dialog",{name:"Compare saved captures"});
    await chooser.getByLabel("Target capture").selectOption("stage");
    await button("Compare captures",chooser).click();
    await button("Review migration plan").click();
  }
  async function startNew() {
    await page.goto(origin);
    await openPair(); await button("Prepare apply…",plan).click();
    await heading("Connect to the saved target"); await button("Connect to Staging",apply).click();
    await heading("Target connection open");
  }
  async function ready() { await button("Check live target",apply).click(); await heading("Live target checks"); }
  const notice = () => page.evaluate(() => window.dispatchEvent(new Event("focus")));
  const count = op => page.evaluate(op => window.applyTest.calls.filter(c=>c.op===op).length,op);
  const approve = async () => {
    await button("Review and apply…",apply).click(); await sql.waitFor();
    assert.equal(await sql.textContent(),await page.evaluate(()=>window.migrationTest.sql));
    await button("Apply to Staging",dialog).click();
  };
  try {
    await startNew(); await ready();
    assert.equal(await count("start"),0);
    await button("Next", apply.getByRole("navigation",{name:"Reviewed changes pages"})).click();
    await apply.getByText("Set default · quantity").waitFor();
    await button("Previous",apply.getByRole("navigation",{name:"Reviewed changes pages"})).click();
    for (const [width,height] of [[1440,900],[1280,800],[1024,720],[980,650],[820,540],[760,500],[360,640]]) {
      await page.setViewportSize({width,height});
      await button("Review and apply…",apply).click(); await sql.waitFor();
      assert.ok(await button("Cancel",dialog).evaluate(el => el===document.activeElement));
      assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
      assert.ok(await apply.locator("h1").evaluate(el=>el.getBoundingClientRect().right<=innerWidth+1));
      await page.keyboard.press("Escape"); await dialog.waitFor({state:"detached"});
      assert.ok(await button("Review and apply…",apply).evaluate(el => el===document.activeElement));
    }
    await page.setViewportSize({width:1280,height:800});
    assert.equal(await count("start"),0);
    await page.evaluate(()=>{window.applyTest.brokenSql=true;});
    await button("Review and apply…",apply).click();
    await dialog.getByText(/Couldn’t verify the exact SQL/).waitFor();
    assert.ok(await button("Apply to Staging",dialog).isDisabled());
    await page.evaluate(()=>{window.applyTest.brokenSql=false;});
    await button("Try again",dialog).click(); await sql.waitFor();
    await page.evaluate(()=>{window.applyTest.receipt.approvalId="replacement";}); await notice();
    await dialog.waitFor({state:"detached"}); assert.equal(await count("start"),0);
    // A late status read cannot replace an admitted run with its old approval.
    await page.evaluate(()=>{window.applyTest.delay="status";}); await notice();
    await page.waitForFunction(()=>!!window.applyTest.release);
    await approve(); await heading("Transaction in progress");
    await page.evaluate(()=>window.applyTest.release()); await heading("Transaction in progress");
    assert.equal(await count("start"),1);
    await button("Cancel transaction",apply).click(); await heading("Cancellation requested");
    assert.equal(await button("Cancel transaction",apply).count(),0);
    await page.evaluate(()=>Object.assign(window.applyTest.receipt,{phase:"rolled_back",sqlstate:"57014",message:"PostgreSQL confirmed rollback."}));
    await heading("Transaction rolled back");
    await page.evaluate(()=>{window.applyTest.fresh="baseline";});
    await button("Verify target",apply).click(); await heading("Original schema observed");
    assert.equal(await count("start"),1);

    await startNew(); await ready(); await page.evaluate(()=>{window.applyTest.start="committing";});
    await approve(); await heading("Waiting for commit acknowledgement");
    assert.equal(await button("Cancel transaction",apply).count(),0);
    // Every statement ran. None counts as committed before PostgreSQL acknowledges COMMIT.
    await apply.getByText("3 of 3 statements executed on Staging · 0 committed. 3 executed statements are not committed until PostgreSQL acknowledges COMMIT.").waitFor();
    assert.equal(await page.evaluate(() => window.applyTest.calls.filter(c => c.op === "start").at(-1).args.statementBound), "15s");
    await page.evaluate(()=>Object.assign(window.applyTest.receipt,{phase:"committed",completedSteps:3,executedSteps:3,transactions:["committed"],message:"COMMIT acknowledged."}));
    await heading("Commit acknowledged"); await button("Verify on fresh connection",apply).click();
    await heading("3 changes verified"); await button("Inspect remaining differences",apply).click(); await heading("Remaining differences");
    await apply.getByText("Line price lookup",{exact:false}).first().waitFor();
    assert.equal(await count("start"),1);

    await startNew(); await ready(); await page.evaluate(()=>{window.applyTest.start="unknown";window.applyTest.loseReply=true;});
    await approve(); await button("Check receipt",apply).waitFor(); await button("Check receipt",apply).click(); await heading("Commit outcome unknown");
    await page.getByRole("tab",{name:"Migration plan",exact:true}).click();
    await page.evaluate(()=>{window.migrationTest.stale=true;}); await notice(); await heading("A newer target capture differs");
    await button("Return to apply",plan).click(); await heading("Commit outcome unknown");
    await page.evaluate(()=>{window.applyTest.renamedProfile=true;});
    for (const [value,action,label] of [["writer_active","Verify on fresh connection","Original writer still active"],["unavailable","Check writer again","Verification unavailable"],["different","Retry verification","Fresh schema differs from the expected result"]]) {
      await page.evaluate(v=>{window.applyTest.fresh=v;},value); await button(action,apply).click(); await heading(label);
    }
    await heading("Additional differences"); await apply.getByText("The original commit outcome remains unknown.").waitFor();
    await button("Review fresh comparison",apply).click(); await page.getByRole("region",{name:"PostgreSQL schema comparison"}).waitFor();
    assert.equal(await count("start"),1);
    // Simulate durable host state while replacing the entire renderer.
    await page.evaluate(() => sessionStorage.setItem("test-admitted-migration",JSON.stringify(window.applyTest.receipt)));
    await page.reload(); await openPair(); await heading("A newer target capture differs");
    await button("Return to apply",plan).click(); await heading("Fresh schema differs from the expected result");
    assert.equal(await count("prepare"),0); assert.equal(await count("connect"),0); assert.equal(await count("start"),0);
    await page.evaluate(()=>sessionStorage.removeItem("test-admitted-migration"));
    await startNew(); await page.evaluate(()=>{window.applyTest.check="denied";}); await button("Check live target",apply).click();
    await heading("This capture role cannot apply the plan"); assert.equal(await count("start"),0);
    await verifyDriftApply(browser, origin, watch);
    console.log("PostgreSQL migration application passed · bound target and SQL, seven sizes, cancellation and commit outcomes, late replies, stale plan recovery, verification and preserved omissions.");
  } finally { await page.close(); }
}
