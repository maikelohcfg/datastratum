import { useCallback, useEffect, useRef, useState } from "react";
import type {
  TableApplyReceipt,
  TableChangeReview,
  TableColumnInfo,
  TableDataInfo,
  TableDataPage,
  TableDataRow,
  TableDraft,
  TableEditRequest,
  TableQuery,
  TableVerification,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { connectedGridSource, readTablePageSize } from "./grid-column-order";
import { tableNative } from "./table-native";
import { initialTableQuery, tableError } from "./table-values";

/** How a page was reached. Cursors come from the page before or after it. */
type PageRequest = { kind: "first" } | { kind: "next"; cursor: string } | { kind: "previous"; cursor: string }
  | { kind: "last" } | { kind: "seek"; offset: number } | { kind: "key"; value: string };
/** `start` is the offset of the page's first row when it is known. */
type Navigation = { query: TableQuery; start: number | null; fromEnd: boolean; request: PageRequest };
type Watch = { review: TableChangeReview; missing: boolean; receipt: TableApplyReceipt | null };
type CellCapture = { page: TableDataPage; row: TableDataRow; field: TableColumnInfo; version: number };
type CellDraft = { capture: CellCapture; value: string | null; version: number };
type Availability = "available" | "checking" | "closed" | "unconfirmed";
type JournalEntry = { id: string; state: TableApplyReceipt["state"]; checking: boolean; message: string };
const sameTarget = (table: TableDataInfo, target: Target) =>
  table.connectionId === target.connectionId && table.connectionRevision === target.connectionRevision;
const awaitingReceipt = (watch: Watch | null) => !!watch && (!watch.receipt || watch.receipt.state === "applying");
const firstPage = (query: TableQuery): Navigation => ({ query, start: 0, fromEnd: false, request: { kind: "first" } });
/** A typed page number has no row stop: the read is one page and Cancel stops it. */
const seekLimit = Number.MAX_SAFE_INTEGER;
/** An estimate at or below this runs an exact count automatically. */
const autoCountLimit = 100_000;
/** A read or count that runs longer offers Keep waiting and Cancel. */
const readBudget = 5_000;

export function useTableController(table: TableDataInfo, target: Target, initialQuery?: TableQuery) {
  const session = target.sessionId,
    tab = table.tabId;
  const [page, setPage] = useState<TableDataPage | null>(null);
  const [navigation, setNavigation] = useState<Navigation>(() => firstPage({
    ...(initialQuery ?? initialTableQuery), limit: readTablePageSize(connectedGridSource(target, table.schema, table.name)),
  }));
  const [draft, setDraft] = useState<TableDraft | null>(null);
  const [review, setReview] = useState<TableChangeReview | null>(null);
  const [watch, setWatch] = useState<Watch | null>(null);
  const [verification, setVerification] = useState<TableVerification | null>(null);
  const [archived, setArchived] = useState(false);
  const [problem, setProblem] = useState("");
  const [pageProblem, setPageProblem] = useState(false);
  const [reading, setReading] = useState(false);
  const [counting, setCounting] = useState(false);
  const [total, setTotal] = useState<string | null>(null);
  const totalRef = useRef<string | null>(null);
  const updateTotal = (value: string | null) => {
    totalRef.current = value;
    setTotal(value);
  };
  const [estimate, setEstimate] = useState<string | null>(null);
  const [slow, setSlow] = useState<{ startedAt: number; label: string; waited: boolean } | null>(null);
  const slowTimer = useRef<number | null>(null);
  const cancelRequested = useRef<string | null>(null);
  const [navigationProblem, setNavigationProblem] = useState("");
  const [working, setWorking] = useState(false);
  const [settling, setSettling] = useState(false);
  const [draftRisk, setDraftRisk] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [cancelNote, setCancelNote] = useState("");
  const [availability, setAvailability] = useState<Availability>("available");
  const [journal, setJournal] = useState<JournalEntry[]>([]);
  const pendingJournal = useRef<JournalEntry[]>([]);
  const checkingSession = useRef(false);
  const alive = useRef(false),
    gate = useRef(false),
    issued = useRef<string | null>(null);
  const currentPage = useRef<TableDataPage | null>(null);
  const cellDraft = useRef<CellDraft | null>(null);
  const observed = useRef<Watch | null>(null),
    finalReceipt = useRef<string | null>(null);
  const nav = useRef(navigation);
  const autoCount = useRef(false);
  const latestCount = useRef<() => Promise<void>>(async () => {});
  const updateWatch = (next: Watch | null) => {
    observed.current = next;
    setWatch(next);
  };
  const correct = sameTarget(table, target);
  const pending = awaitingReceipt(watch);
  const lost = watch?.receipt?.state === "commit_unknown" || watch?.receipt?.state === "aborted";
  const conflict = watch?.receipt?.state === "conflict";
  const locked = pending || lost || !correct || availability !== "available";
  const localDiscard = correct && availability === "closed" && !pending && !lost;
  const canSeek = table.keyColumns.length > 0;
  const canPrevious = !!page?.previousCursor;
  const canLast = !!page && page.paging !== undefined && page.paging !== "offset";
  function watchTime(id: string, label: string) {
    if (slowTimer.current !== null) window.clearTimeout(slowTimer.current);
    const startedAt = Date.now();
    slowTimer.current = window.setTimeout(() => {
      slowTimer.current = null;
      if (alive.current && issued.current === id) setSlow({ startedAt, label, waited: false });
    }, readBudget);
  }
  function endWatch() {
    if (slowTimer.current !== null) window.clearTimeout(slowTimer.current);
    slowTimer.current = null;
    setSlow(null);
  }
  const report = (error: unknown) => {
    if (alive.current) setProblem(tableError(error));
  };

  const updateJournal = useCallback((update: (entries: JournalEntry[]) => JournalEntry[]) => {
    if (!alive.current) return;
    const next = update(pendingJournal.current);
    pendingJournal.current = next;
    setJournal(next);
  }, []);

  const checkJournal = useCallback(
    async (id: string) => {
      const entry = pendingJournal.current.find(e => e.id === id);
      if (!entry || entry.checking) return;
      updateJournal(all => all.map(e => (e.id === id ? { ...e, checking: true, message: "" } : e)));
      try {
        const record = await tableNative.audit(session, tab, id);
        if (!alive.current) return;
        if (record.reviewId !== id || record.state !== entry.state)
          throw new Error("The activity response did not match the finished review.");
        if (!record.auditRecorded) throw new Error("The local activity journal still has a pending entry.");
        const watch = observed.current;
        if (watch?.receipt?.reviewId === id && watch.receipt.state === record.state) {
          updateWatch({ ...watch, receipt: { ...watch.receipt, auditRecorded: true } });
        }
        updateJournal(all => all.filter(e => e.id !== id));
      } catch (error) {
        updateJournal(all => all.map(e => (e.id === id ? { ...e, checking: false, message: tableError(error) } : e)));
      }
    },
    [session, tab, updateJournal]
  );

  const checkAvailability = useCallback(async () => {
    if (!alive.current || checkingSession.current) return;
    checkingSession.current = true;
    setAvailability("checking");
    try {
      const available = await tableNative.available(session, tab);
      if (alive.current)
        setAvailability(available === true ? "available" : available === false ? "closed" : "unconfirmed");
    } catch {
      if (alive.current) setAvailability("unconfirmed");
    } finally {
      checkingSession.current = false;
    }
  }, [session, tab]);

  const load = useCallback(
    async (next: Navigation, invalidateCount = false) => {
      if (!correct || !alive.current || issued.current || awaitingReceipt(observed.current)) return;
      const id = crypto.randomUUID();
      issued.current = id;
      setReading(true);
      setProblem("");
      setNavigationProblem("");
      setCancelNote("");
      setCancelling(false);
      try {
        watchTime(id, "Reading rows");
        const request = next.request;
        // A page that its byte limit split continues to the page boundary.
        const aligned = request.kind === "first" || request.kind === "seek" || request.kind === "next";
        const remaining = aligned && next.start !== null ? next.query.limit - next.start % next.query.limit : next.query.limit;
        const reply = await tableNative.page(session, tab, id, next.query, {
          after: request.kind === "next" ? request.cursor : null,
          before: request.kind === "previous" ? request.cursor : null,
          seek: request.kind === "seek" ? request.offset : null,
          last: request.kind === "last",
          key: request.kind === "key" ? request.value : null,
        }, remaining);
        if (!alive.current || issued.current !== id) return;
        if (reply.rows.some(row => !row.rowId || row.values.length !== table.columns.length))
          throw new Error("The returned page does not match this table.");
        if (request.kind === "key" && !reply.rows.length) {
          setNavigationProblem("No row matches that key value with the current filters.");
          return;
        }
        if (reply.atStart) next = { ...next, start: 0, fromEnd: false };
        else if (request.kind === "previous" && next.start !== null) {
          // The page ends where the earlier page began. A read cut by the page byte limit
          // returns fewer rows than the page size, so the page starts later than a full page.
          const start = next.start + next.query.limit - reply.rows.length;
          next = { ...next, start: start >= 0 ? start : null };
        }
        else if (request.kind === "last" && totalRef.current !== null && !invalidateCount) {
          // A counted total gives the last rows their position.
          const start = Number(BigInt(totalRef.current) - BigInt(reply.rows.length));
          if (Number.isSafeInteger(start) && start >= 0) next = { ...next, start, fromEnd: false };
        }
        nav.current = next;
        currentPage.current = reply;
        setNavigation(next);
        setPage(reply);
        setPageProblem(false);
        if (request.kind === "first") setEstimate(reply.estimate != null && /^\d+$/.test(reply.estimate) ? reply.estimate : null);
        const count = totalRef.current;
        if (invalidateCount || count === null) updateTotal(null);
        else if (next.start !== null) {
          const end = BigInt(next.start + reply.rows.length), rows = BigInt(count);
          if (end > rows || end === rows && reply.hasMore || end < rows && !reply.hasMore) updateTotal(null);
        }
        // A small table gets its exact count without asking. A single page needs none.
        if (request.kind === "first" && totalRef.current === null && reply.hasMore && reply.estimate != null
          && /^\d+$/.test(reply.estimate) && BigInt(reply.estimate) <= BigInt(autoCountLimit)) autoCount.current = true;
        for (const entry of pendingJournal.current) void checkJournal(entry.id);
        return true;
      } catch (error) {
        if (!alive.current || issued.current !== id) return;
        if (cancelRequested.current === id && typeof error === "object" && error !== null && "kind" in error
          && error.kind === "read_failed") {
          setCancelNote("Read cancelled. The rows shown are from before it.");
          return;
        }
        if (typeof error === "object" && error !== null && "kind" in error) {
          if (next.request.kind !== "first" && next.request.kind !== "next" && error.kind === "read_failed") {
            setNavigationProblem(tableError(error));
            return;
          }
          setProblem(tableError(error));
          setPageProblem(true);
          if (error.kind === "session_closed") {
            setAvailability("closed");
            return;
          }
          if (error.kind === "read_failed") {
            setAvailability("available");
            return;
          }
        }
        setProblem(tableError(error));
        setPageProblem(true);
        await checkAvailability();
      } finally {
        if (alive.current && issued.current === id) {
          issued.current = null;
          endWatch();
          setReading(false);
          setCancelling(false);
          if (autoCount.current) {
            autoCount.current = false;
            window.setTimeout(() => void latestCount.current(), 0);
          }
        }
      }
    },
    [checkAvailability, checkJournal, correct, session, tab, table.columns.length]
  );

  latestCount.current = countRows;
  async function countRows() {
    if (locked || !alive.current || gate.current || issued.current || !currentPage.current) return;
    const id = crypto.randomUUID();
    issued.current = id;
    watchTime(id, "Counting rows");
    setCounting(true);
    setReading(true);
    setCancelling(false);
    setCancelNote("");
    setNavigationProblem("");
    try {
      const reply = await tableNative.count(session, tab, id, nav.current.query);
      if (!alive.current || issued.current !== id) return;
      if (reply.rowCount != null && /^\d+$/.test(reply.rowCount)) {
        updateTotal(reply.rowCount);
        // Rows read from the end now have a position.
        const current = nav.current, rows = currentPage.current?.rows.length ?? 0;
        if (current.fromEnd && BigInt(reply.rowCount) >= BigInt(rows)) {
          const start = Number(BigInt(reply.rowCount) - BigInt(rows));
          if (Number.isSafeInteger(start)) {
            nav.current = { ...current, start, fromEnd: false };
            setNavigation(nav.current);
          }
        }
      } else setCancelNote("Row count cancelled.");
    } catch (error) {
      if (!alive.current || issued.current !== id) return;
      setNavigationProblem(tableError(error));
      if (typeof error === "object" && error !== null && "kind" in error && error.kind === "session_closed") {
        setAvailability("closed");
        updateTotal(null);
      }
      setCancelNote("");
    } finally {
      if (alive.current && issued.current === id) {
        issued.current = null;
        endWatch();
        setReading(false);
        setCounting(false);
        setCancelling(false);
      }
    }
  }

  const syncDraft = useCallback(async () => {
    try {
      const result = await tableNative.draft(session, tab);
      if (alive.current) {
        setDraft(result);
        setDraftRisk(false);
      }
    } catch (error) {
      if (alive.current) {
        setDraftRisk(true);
        setProblem(tableError(error));
      }
    }
  }, [session, tab]);

  useEffect(() => {
    alive.current = true;
    // Let a development StrictMode rehearsal clean up before creating the native request.
    const kickoff = window.setTimeout(() => {
      if (!correct) {
        setProblem("The connection revision has changed. Reopen this table on the current target.");
        return;
      }
      void syncDraft();
      void load(nav.current);
    }, 0);
    return () => {
      window.clearTimeout(kickoff);
      if (slowTimer.current !== null) window.clearTimeout(slowTimer.current);
      slowTimer.current = null;
      alive.current = false;
      const id = issued.current;
      issued.current = null;
      if (id) void tableNative.cancel(session, tab, id).catch(() => {});
    };
  }, [correct, load, session, syncDraft, tab]);

  async function withGate<T>(fn: () => Promise<T>): Promise<T | undefined> {
    if (!alive.current || gate.current || !correct || awaitingReceipt(observed.current)) return;
    gate.current = true;
    setWorking(true);
    setProblem("");
    try {
      return await fn();
    } catch (error) {
      report(error);
    } finally {
      gate.current = false;
      if (alive.current) setWorking(false);
    }
  }
  async function change(fn: (version: number) => Promise<TableDraft>, resolving = false, discardOnly = false,
    reviewWhen?: () => boolean) {
    if (
      !draft ||
      draftRisk ||
      (locked && !(discardOnly && localDiscard)) ||
      (conflict && !resolving && !discardOnly) ||
      issued.current
    )
      return false;
    return (
      (await withGate(async () => {
        let result: TableDraft;
        try {
          result = await fn(draft.version);
          if (!alive.current) return false;
          setDraft(result);
          setReview(null);
          updateWatch(null);
          setCancelNote("");
        } catch (error) {
          // Native staging can succeed before its response is lost. Read the authoritative draft.
          if (alive.current) setDraftRisk(true);
          await syncDraft();
          if (alive.current) setReview(null);
          throw error;
        }
        if (reviewWhen?.()) {
          const prepared = await checkedReview(result);
          if (alive.current && reviewWhen()) setReview(prepared);
        }
        return true;
      })) ?? false
    );
  }

  async function prepare() {
    if (!draft?.changes.length || draftRisk || locked || conflict || issued.current) return false;
    return (
      (await withGate(async () => {
        const result = await checkedReview(draft);
        if (!alive.current) return false;
        setReview(result);
        return result;
      })) ?? false
    );
  }

  async function checkedReview(snapshot: TableDraft) {
    const result = await tableNative.review(session, tab, snapshot.version);
    if (
      result.tabId !== tab ||
      result.version !== snapshot.version ||
      !result.id ||
      result.statements.length !== snapshot.changes.length ||
      !result.statements.every((s, i) => s.changeId === snapshot.changes[i].id)
    )
      throw new Error("The returned review no longer matches this table draft.");
    return result;
  }

  const receive = useCallback(
    async (id: string, receipt: TableApplyReceipt | null) => {
      const current = observed.current;
      if (!alive.current || current?.review.id !== id || finalReceipt.current === id) return;
      if (!receipt || receipt.reviewId !== id ||
        (receipt.changeId && !current.review.statements.some(statement => statement.changeId === receipt.changeId)) ||
        (receipt.state === "committed" &&
          (receipt.affectedRows.length !== current.review.statements.length || receipt.affectedRows.some(count => count !== "1")))) {
        updateWatch({ ...current, missing: true });
        return;
      }
      updateWatch({ ...current, missing: false, receipt });
      if (receipt.state === "applying") return;
      finalReceipt.current = id;
      setCancelling(false);
      setCancelNote("");
      setSettling(true);
      if (!receipt.auditRecorded)
        updateJournal(all => [...all, { id, state: receipt.state, checking: false, message: "" }]);
      try {
        if (receipt.state !== "commit_unknown") await syncDraft();
        // Apply invalidates native row and paging handles on every terminal result.
        if (receipt.state !== "commit_unknown" && receipt.state !== "aborted" && alive.current) {
          await load(firstPage(nav.current.query), true);
        }
      } finally {
        if (alive.current) setSettling(false);
      }
    },
    [load, syncDraft, updateJournal]
  );

  const reconcile = useCallback(async (expectedId?: string) => {
    const current = observed.current;
    if (!current || !alive.current || finalReceipt.current === current.review.id ||
      (expectedId && expectedId !== current.review.id)) return;
    try {
      await receive(current.review.id, await tableNative.receipt(session, tab, current.review.id));
    } catch (error) {
      if (
        alive.current &&
        observed.current?.review.id === current.review.id &&
        finalReceipt.current !== current.review.id
      ) {
        updateWatch({ ...observed.current, missing: true });
        setProblem(tableError(error));
      }
    }
  }, [receive, session, tab]);

  useEffect(() => {
    if (!pending || watch?.missing) return;
    const timer = window.setTimeout(() => {
      void reconcile();
    }, 850);
    return () => window.clearTimeout(timer);
  }, [pending, watch, reconcile]);

  function apply(request = review, isCurrent = () => true, onStart?: () => void) {
    if (
      !request ||
      !draft ||
      draftRisk ||
      review !== request ||
      request.tabId !== tab ||
      request.version !== draft.version ||
      gate.current ||
      issued.current ||
      locked ||
      conflict ||
      !isCurrent()
    )
      return false;
    return dispatch(request, onStart);
  }
  function dispatch(request: TableChangeReview, onStart?: () => void) {
    // Arm receipt reconciliation synchronously before invoking the native worker.
    const previous = observed.current;
    if (!alive.current || previous?.review.id === request.id || awaitingReceipt(previous)) return false;
    updateWatch({ review: request, missing: false, receipt: null });
    setReview(null);
    setProblem("");
    setCancelNote("");
    setVerification(null);
    setArchived(false);
    onStart?.();
    void (async () => {
      try {
        await receive(request.id, await tableNative.apply(session, tab, request.id));
      } catch {
        await reconcile(request.id);
      }
    })();
    return true;
  }

  function matchesCellDraft(snapshot: TableDraft, expected: CellDraft) {
    const { row, field } = expected.capture;
    const [change] = snapshot.changes;
    return snapshot.version === expected.version && snapshot.changes.length === 1 &&
      change.id === row.rowId && change.action === "update" && !change.defaultValues &&
      change.fields.length === 1 && change.fields[0].column === field.number && change.fields[0].value === expected.value &&
      JSON.stringify(change.original) === JSON.stringify(row.values);
  }
  function ownsCellDraft(capture: CellCapture) {
    const expected = cellDraft.current;
    return !!expected && expected.capture === capture && !!draft && matchesCellDraft(draft, expected);
  }
  async function saveCell(capture: CellCapture, value: string | null, isCurrent: () => boolean, onStart: () => void) {
    const { page, row, field, version } = capture;
    const current = () => currentPage.current === page && isCurrent();
    const owned = ownsCellDraft(capture);
    if (!draft || draftRisk || locked || conflict || issued.current || !current() ||
      !table.canUpdate || !field.updatable || !row.hasEditIdentity || !page.rows.includes(row) ||
      !table.columns.includes(field) || (value === null && !field.nullable) ||
      (!owned && (draft.version !== version || draft.changes.length))) return false;
    return (await withGate(async () => {
      let snapshot = draft;
      const prior = cellDraft.current;
      const expected = owned && prior?.value === value ? prior : { capture, value, version: draft.version + 1 };
      if (expected !== prior) {
        cellDraft.current = expected;
        try {
          snapshot = await tableNative.stage(session, tab, draft.version, {
            kind: "update", rowId: row.rowId, fields: [{ column: field.number, value }],
          });
          if (!alive.current) return false;
          if (!matchesCellDraft(snapshot, expected))
            throw new Error("The native draft does not match the requested cell.");
          setDraft(snapshot);
          setReview(null);
          updateWatch(null);
          setCancelNote("");
        } catch (error) {
          if (alive.current) setDraftRisk(true);
          await syncDraft();
          throw error;
        }
      }
      if (!alive.current || !current()) return false;
      const request = await checkedReview(snapshot);
      const [parameter] = request.statements[0].parameters;
      if (parameter?.label !== field.name || parameter.value !== value)
        throw new Error("The native review does not match the requested cell.");
      if (!alive.current || !current()) return false;
      if (target.environment === "Production") {
        setReview(request);
        return "review";
      }
      return dispatch(request, onStart) ? "submitted" : false;
    })) ?? false;
  }
  async function cancel() {
    const id = issued.current ?? (pending ? watch?.review.id : null);
    if (!id || cancelling) return;
    setCancelling(true);
    if (issued.current === id) cancelRequested.current = id;
    try {
      await tableNative.cancel(session, tab, id);
      if (
        alive.current &&
        (issued.current === id || (observed.current?.review.id === id && finalReceipt.current !== id))
      )
        setCancelNote("Cancellation requested. Waiting for the native outcome.");
    } catch (error) {
      report(error);
      if (alive.current) setCancelling(false);
    }
  }
  async function verify() {
    const id = watch?.review.id;
    if (!id || watch?.receipt?.state !== "commit_unknown") return false;
    return (
      (await withGate(async () => {
        const result = await tableNative.verify(session, tab, id);
        if (result.reviewId !== id || !result.sessionId || result.sessionId === tab)
          throw new Error("The verification response does not identify an independent session for this review.");
        if (!alive.current) return false;
        setVerification(result);
        return true;
      })) ?? false
    );
  }
  return {
    page,
    navigation: { ...navigation, number: navigation.start === null ? null : Math.floor(navigation.start / navigation.query.limit) + 1 },
    total, estimate, countRows, counting, navigationProblem, canPrevious, canLast, seekLimit,
    slow: slow && {
      startedAt: slow.startedAt, label: slow.label,
      keepWaiting: slow.waited ? undefined : () => setSlow(current => current && { ...current, waited: true }),
      cancel: () => void cancel(),
    },
    draft,
    draftRisk,
    review,
    watch,
    verification,
    archived,
    working: working || settling,
    reading,
    cancelling,
    cancelNote,
    pageProblem,
    availability,
    checkAvailability,
    journal,
    checkJournal,
    localDiscard,
    problem,
    locked,
    pending,
    lost,
    conflict,
    syncDraft,
    prepare,
    reconcile,
    apply,
    cancel,
    verify,
    archive: () => {
      if (verification) setArchived(true);
    },
    clearReview: () => setReview(null),
    saveCell,
    ownsCellDraft,
    discardCell: (capture: CellCapture) =>
      ownsCellDraft(capture) && change(v => tableNative.discard(session, tab, v, capture.row.rowId), false, localDiscard),
    stage: (edit: TableEditRequest, reviewWhen?: () => boolean) => change(v => tableNative.stage(session, tab, v, edit), false, false, reviewWhen),
    stageMany: (edits: TableEditRequest[]) => change(v => tableNative.stageMany(session, tab, v, edits)),
    discard: (id: string | null) =>
      change(
        v => tableNative.discard(session, tab, v, id),
        conflict && id === watch?.receipt?.changeId,
        localDiscard
      ),
    rebase: () => change(v => tableNative.rebase(session, tab, v, watch!.review.id), true),
    first: (query = nav.current.query) => {
      if (!locked && !gate.current) return load(firstPage(query), true);
    },
    firstPage: () => {
      if (!locked && !gate.current) void load(firstPage(nav.current.query));
    },
    seek: (start: number) => {
      if (!locked && !gate.current && canSeek && start >= 0 && start <= seekLimit)
        void load(start === 0 ? firstPage(nav.current.query) : { query: nav.current.query, start, fromEnd: false, request: { kind: "seek", offset: start } });
    },
    next: () => {
      const current = nav.current;
      if (!locked && !gate.current && page?.nextCursor)
        void load({
          query: current.query,
          start: current.start === null ? null : current.start + page.rows.length,
          fromEnd: false,
          request: { kind: "next", cursor: page.nextCursor },
        });
    },
    previous: () => {
      const current = nav.current, cursor = page?.previousCursor;
      if (locked || gate.current || !cursor) return;
      // Provisional: a full page before this one. The reply gives the true start.
      const start = current.start === null ? null : current.start - current.query.limit;
      void load({ query: current.query, start, fromEnd: false,
        request: { kind: "previous", cursor } });
    },
    last: () => {
      if (locked || gate.current || !canLast) return;
      void load({ query: nav.current.query, start: null, fromEnd: true, request: { kind: "last" } });
    },
    goToKey: (value: string) => {
      if (locked || gate.current || !canSeek) return;
      void load({ query: nav.current.query, start: null, fromEnd: false, request: { kind: "key", value } });
    },
  };
}
