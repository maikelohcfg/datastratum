// Synthetic shop data for wide document and same-prefix key browser checks.
// Keep this function self-contained so Playwright can install it as an init script.
export function browserHost(config) {
  const { engine, windowed } = typeof config === "string" ? {engine:config} : config;
  const mongo = engine === "MongoDB";
  const target = { sessionId: "shop-1", connectionId: "shop", connectionRevision: 1, environmentLaunched: true, engine,
    connectionName: mongo ? "Shop orders" : "Shop cache", environment: "development", host: "localhost",
    port: mongo ? 27028 : engine.startsWith("Valkey") ? 16380 : 16379, database: mongo ? "datastratum_fixture" : "0", schema: "", transaction: "Idle" };
  const bytes = text => Array.from(new TextEncoder().encode(text));
  // Match sample names as bytes, including escaped literal punctuation.
  function matches(key, pattern) {
    let k=0, p=0, star=-1, resume=0;
    while (k < key.length) {
      if (pattern[p] === 42) { star=p++; resume=k; continue; }
      const escaped = pattern[p] === 92 && p+1 < pattern.length;
      if (pattern[p] === 63 || key[k] === pattern[p+Number(escaped)]) {
        k++; p+=escaped?2:1; continue;
      }
      if (star < 0) return false;
      p=star+1; k=++resume;
    }
    while (pattern[p] === 42) p++;
    return p === pattern.length;
  }
  const data = window.shopBrowser = { calls: [], readOnly: false };
  const order = i => String(421810 + i);
  const items = ["Travel mug", "Coffee beans", "Tea strainer", "Ceramic cup", "Espresso filter", "Gift box"];
  const docs = Array.from({length: 36}, (_, i) => ({
    _id: { $oid: "65e8b91e7f5a821c29" + order(i) },
    order: { $numberInt: order(i) }, status: ["paid","shipped","pending","refunded","packed"][i%5],
    product: items[i%items.length], qty: {$numberInt: String(i%4+1)}, total: {$numberDecimal: (18.25 * (1 + i%4)).toFixed(2)},
    currency: "USD", region: ["West","South","North","East"][i%4], gift: i%3 === 1,
    customer: { $numberLong: String(9007199254740993n + BigInt(i)) }, carrier: ["Air","Ground","Local"][i%3],
    shipping_address: { city: ["Madison","Portland","Austin"][i%3] }, notes: "Keep dry • " + order(i),
    warehouse_bin: "C-" + (20+i), shipment_window: "09:00–12:00", tags: ["shop","sample"], tag_lookalike: { $numberLong:"42" },
  }));
  if (config.filterFixture) {
    docs[0].notes = "See package " + "long value ".repeat(90) + "end";
    docs[0].carrier = "A\r\nB";
    docs[1].qty = "4";
  }
  if (config.extended) {
    docs[0].notes="First line\nNext line";
    docs[0].carrier="Dock A\r\nDock B";
    for (let i=1; i<=120; i++) docs[0]["label_" + i]="bin-" + i;
  }
  if (config.compareFields) {
    // A field can be visible in one row, beyond another row's preview and
    // absent from a third that contains a similarly named field.
    const status = docs[1].status;
    delete docs[1].status;
    docs[1].status = status;
    delete docs[2].status;
    for (let i=1; i<=132; i++) {
      docs[0]["label_" + i] = "first-" + i;
      docs[1]["label_" + i] = "second-" + i;
    }
    docs[2] = { _id:docs[2]._id, label_132_history:"unrelated", ...docs[2] };
    docs[0][""] = "first unnamed";
    docs[1][""] = "second unnamed";
    docs[3] = { _id:docs[3]._id, "":"visible unnamed", ...docs[3] };
  }
  const entries = docs.map((doc, i) => ({
    key: bytes("shop:orders:v3:region:" + doc.region.toLowerCase() + ":fulfillment:pending:warehouse:stock:reservation:" + order(i)),
    value: bytes(JSON.stringify({order: order(i), item: doc.product, status: doc.status})), type: "string",
  }));
  entries.splice(3,0, {key: bytes("shop:shipping:next-pickup"), type: "string", value: bytes("Monday, 08:30")},
    {key: bytes("shop:returns:queue"), type: "list"}, {key: bytes("shop:images:thumbnail"), type: "string", value:[255,0,8,7]},
    {key: bytes("shop:coupons:winter"), type: "string", value: bytes("SAVE10")});
  if (config.extended) entries.forEach((entry,i)=>{entry.key=bytes("session:" + i + ":cart");});
  const describe = ([field, v]) => {
    const tag = v && typeof v === "object" ? Object.keys(v)[0] : null;
    const nativeType = field === "tag_lookalike" ? "Document" : ({$numberInt:"Int32", $numberLong:"Int64", $numberDecimal:"Decimal128", $oid:"ObjectId"})[tag]
      ?? (v == null ? "Null" : Array.isArray(v) ? "Array" : typeof v === "object" ? "Document" : typeof v === "boolean" ? "Boolean" : "String");
    return {field, nativeType, display: tag?.startsWith("$") ? v[tag] : JSON.stringify(v),
      editableEjson: !field || ["Document","Array"].includes(nativeType) ? null : JSON.stringify(v)};
  };
  const fail = message => { throw { kind:"read", code:null, message }; };
  let n=0, batch=[], rows=[], matching=[], pageId, capture, review, apply, limit=25, start=0;
  const compare = (a,b) => {
    if (a?.$numberLong && b?.$numberLong) return Number(BigInt(a.$numberLong)-BigInt(b.$numberLong));
    const number = v => v?.$numberInt ?? v?.$numberDecimal;
    if (number(a) != null && number(b) != null) return Number(number(a))-Number(number(b));
    return String(a?.$oid ?? a).localeCompare(String(b?.$oid ?? b));
  };
  function accepts(d, filter, comparison) {
    if (!filter) return true;
    const value = d[filter.field], input = JSON.parse(filter.valueEjson);
    if (comparison?.kind === "contains") return typeof value === "string" && value.includes(input);
    if (comparison?.kind === "between") return compare(value,input)>=0 && compare(value,JSON.parse(comparison.upperEjson))<=0;
    return JSON.stringify(value) === JSON.stringify(input);
  }
  const receipts = new Map();
  const token = () => "fixture-" + ++n;
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = { async invoke(command, args={}) {
    data.calls.push({ command, args: structuredClone(args) });
    if (command === "workbench_page") return 1;
    if (command === "workspaces_list" && windowed) return { keys:["shop"], limit:32 };
    if (["profiles_list","export_list","data_movement_history"].includes(command)) return [];
    if (command === "connection_collections") return {names:config.collections ?? ["orders"],next:null,limited:false,message:null};
    if (command === "usage_statistics_state") return {available:false, decision:"off", ask:false, installationId:null};
    if (command === "workbench_context") return {state:"connected",target};
    if (command === "key_reopen") {
      data.reopened = target.sessionId = token();
      return structuredClone(target);
    }
    if (command.endsWith("_grid_receipt")) {
      if (data.receiptOffline) fail("Receipt lookup unavailable.");
      return structuredClone(receipts.get(args.reviewId) ?? null);
    }
    if (["shell_ready","mongo_close"].includes(command)) return;
    if (command === "mongo_open" || command === "mongo_turn" || command === "mongo_next") {
      if (args.slot === "catalog") return {sessionId:target.sessionId,generation:args.generation,pageId:token(),data:{kind:"catalog",collections:["orders"],hasMore:false}};
      if (command === "mongo_open") {
        const sort = args.query?.sort;
        matching = docs.filter(d=>accepts(d, args.filter, args.query?.comparison));
        if (sort) matching.sort((a,b)=>compare(a[sort.field],b[sort.field])*(sort.descending?-1:1));
        start=0; limit=args.limit ?? 25;
      } else if (args.turn === "first") start=0;
      else if (args.turn === "previous") start=Math.max(0,start-limit);
      else if (args.turn === "last") start=Math.floor(Math.max(0,matching.length-1)/limit)*limit;
      else if (args.turn?.key) {
        const index=matching.findIndex(d=>d._id.$oid===args.turn.key || JSON.stringify(d._id)===args.turn.key);
        if (index<0) fail("No sample document matches that _id.");
        start=index;
      } else if (args.turn === "next" || command === "mongo_next") start+=limit;
      rows = matching.slice(start,start+limit);
      pageId = token();
      return {sessionId:target.sessionId,generation:args.generation,pageId,data:{kind:"documents",rowStart:start,hasPrevious:start>0,
        end:matching.length>start+rows.length?"more":"exhausted",rowCount:String(matching.length),
        documents:rows.map((doc,i)=>({id:doc._id.$oid??JSON.stringify(doc._id),identity:JSON.stringify(doc._id),preview:"order " + (doc.order?.$numberInt??"") + " · " + (doc.status??""),
          cells:Object.entries(doc).slice(1,13).filter(([field])=>!data.sparse || i!==1 || field!=="status").map(describe)}))}};
    }
    if (command === "mongo_inspect") {
      if (data.failRow === args.index) {
        delete data.failRow;
        throw {kind:"read",message:"Document inspection failed.",code:null};
      }
      if (data.pauseRow === args.index) {
        delete data.pauseRow;
        await new Promise(resolve => { data.releaseInspection = resolve; });
      }
      const doc=rows[args.index], fields=Object.entries(doc).map(describe).map(c=>({name:c.field,nativeType:c.nativeType}));
      return {pageId,index:args.index,fieldOffset:args.fieldOffset,fieldCount:fields.length,fields:fields.slice(args.fieldOffset,args.fieldOffset+100),canonicalExtendedJson:JSON.stringify(doc)};
    }
    if (command === "mongo_edit_field") {
      const readOnly = data.readOnly;
      if (data.pauseAccess && args.field === "_id") {
        data.pauseAccess = false;
        await new Promise(resolve => { data.releaseAccess = resolve; });
      }
      return {field:args.field, captureId:null,original:null, databaseUser:"ds_fixture",readOnly};
    }
    if ((command === "key_scan_start" && args.query?.pattern || command === "key_scan_next") && data.sparse) {
      const s = data.sparse;
      if (command === "key_scan_start") {
        s.generation = args.generation;
        s.batch = 0;
        s.pattern = args.query.pattern;
      } else if (args.generation !== s.generation || args.pageId !== pageId) {
        fail("Wrong key scan or continuation");
      }
      ++s.batch;
      pageId = token();
      if (s.pause === s.batch) {
        await new Promise(resolve => { data.resumeScan = resolve; });
        delete data.resumeScan;
      }
      batch = s.batch === s.found ? entries.filter(e => matches(e.key, s.pattern)) : [];
      return {sessionId:target.sessionId, generation:s.wrong === s.batch ? -1 : s.generation, pageId,
        batch:s.batch, keys:batch.map(e => e.key), end:s.end === s.batch ? "complete" : "more"};
    }
    if (command === "key_scan_start") {
      pageId=token();
      const {pattern,exact}=args.query??{};
      batch=entries.filter(e=>exact ? String(exact)===String(e.key) : !pattern || matches(e.key,pattern));
      return { sessionId:target.sessionId, generation:args.generation, pageId,batch:1,keys:batch.map(e=>e.key),end:"complete" };
    }
    if (command === "key_inspect" || command === "key_edit_refresh") {
      const entry=command === "key_inspect" ? batch[args.index] : capture.entry;
      capture={id:token(),entry};
      return {...args, key:entry.key, identity:"matched",captureId:entry.value && !data.readOnly?capture.id:null, editDenied:data.readOnly, keyType:{kind:"value",value:entry.type},
        ttl:{kind:"value",value:args.index%2?"-1":"6371200"},value:entry.value?{kind:"bytes",bytes:entry.value,more:false}:{kind:"skipped"}};
    }
    if (command.endsWith("_stage")) {
      const change=args.change;
      if (data.readOnly || (change?.pageId && change.pageId!==pageId) || (args.pageId && args.pageId!==pageId)) fail("Read the page again.");
      review = {reviewId:token(), target, sessionId:target.sessionId};
      if (command === "key_edit_stage") {
        const e=capture.entry;
        if (args.captureId!==capture.id) fail("Inspect this sample again.");
        Object.assign(review,{key:e.key,original:e.value,proposed:args.proposed,captureId:capture.id,verifiedTls:false});
        apply=()=>{e.value=args.proposed;};
      } else if (command === "key_grid_stage") {
        const add=change.kind==="insert_string";
        if (add && entries.some(e=>String(e.key)===String(change.key))) fail("This key already exists.");
        const selected=add?[{...change,type:"string"}]:change.indices.map(i=>batch[i]);
        review.items=selected.map(e=>({key:e.key, field:null,nativeType:e.type,expiresAt:null,original:add?null:e.value??null,proposed:add?e.value:null}));
        apply=()=>{if(add) entries.unshift(selected[0]);else selected.forEach(e=>entries.splice(entries.indexOf(e),1));};
      } else if (command === "mongo_grid_stage") {
        const newDoc={_id:{$oid:"65e8b91e7f5a821c29"+order(n+500)}};
        const identity=change.fields?.find(f=>f.field==="_id");
        if (change.kind==="insert" && identity) newDoc._id=JSON.parse(identity.valueEjson);
        if (change.kind==="insert" && docs.some(doc=>JSON.stringify(doc._id)===JSON.stringify(newDoc._id))) fail("Choose a unique _id.");
        const selected=change.kind==="insert"?[newDoc]:change.kind==="delete"?change.indices.map(i=>rows[i]):[rows[change.index]];
        review.collection="orders";
        review.items=selected.map(d=>({kind:change.kind,identity:JSON.stringify(d._id),
          differences:(change.fields??[]).map(f=>({field:f.field,original:JSON.stringify(d[f.field])??null,proposed:f.valueEjson}))}));
        apply=()=>{if(change.kind==="delete") selected.forEach(d=>docs.splice(docs.indexOf(d),1));
          else {for(const f of change.fields) selected[0][f.field]=JSON.parse(f.valueEjson);if(change.kind==="insert") docs.unshift(newDoc);}};
      } else fail("This preview supports grid changes only.");
      return structuredClone(review);
    }
    if (command.endsWith("_grid_verify") && data.lostReply && args.reviewId===review?.reviewId) {
      if (data.verifyUnavailable) fail("Verification is unavailable for this session.");
      return mongo ? [review.items[0].identity+" · Proposed document"] : ["Proposed bytes observed"];
    }
    if (command.endsWith("_discard")) { review=null; apply=null; return; }
    if (command.endsWith("_apply")) {
      if (data.readOnly) fail("This sample is read only.");
      if (!review || !apply || review.reviewId!==args.reviewId) fail("Review this change again.");
      apply(); apply=null;
      const status = data.lostReply ? "unknown" : "applied";
      const receipt = {...review,status,affected:data.lostReply ? null : review.items?.length??1,code:null,command:null,
        results:review.items?.map(i=>({identity:i.identity,status,code:null}))};
      receipts.set(review.reviewId, structuredClone(receipt));
      if (data.dropReply) throw "IPC reply unavailable";
      if (data.wrongReply) return {...receipt, reviewId:"wrong-id"};
      return receipt;
    }
    fail("This offline sample covers browsing and editing.");
  }};
}
