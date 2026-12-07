import { useCallback, useEffect, useRef, useState } from "react";
import type {
  TableApplyReceipt,
  TableChangeReview,
  TableDataInfo,
  TableDataPage,
  TableDraft,
  TableEditRequest,
  TableQuery,
  TableVerification,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { tableNative } from "./table-native";
import { initialTableQuery, tableError } from "./table-values";

type Navigation = { query: TableQuery; after: string | null; previous: (string | null)[] };
type Watch = { review: TableChangeReview; missing: boolean; receipt: TableApplyReceipt | null };
type Availability = "available" | "checking" | "closed" | "unconfirmed";
type JournalEntry = { id: string; state: TableApplyReceipt["state"]; checking: boolean; message: string };
const sameTarget = (table: TableDataInfo, target: Target) =>
  table.connectionId === target.connectionId && table.connectionRevision === target.connectionRevision;

export function useTableController(table: TableDataInfo, target: Target, initialQuery?: TableQuery) {
  const session = target.sessionId,
    tab = table.tabId;
  const [page, setPage] = useState<TableDataPage | null>(null);
  const [navigation, setNavigation] = useState<Navigation>(() => ({
    query: initialQuery ?? initialTableQuery,
    after: null,
    previous: [],
  }));
  const [draft, setDraft] = useState<TableDraft | null>(null);
  const [review, setReview] = useState<TableChangeReview | null>(null);
  const [watch, setWatch] = useState<Watch | null>(null);
  const [verification, setVerification] = useState<TableVerification | null>(null);
  const [archived, setArchived] = useState(false);
  const [problem, setProblem] = useState("");
  const [pageProblem, setPageProblem] = useState(false);
  const [reading, setReading] = useState(false);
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
  const observed = useRef<Watch | null>(null),
    finalReceipt = useRef<string | null>(null);
  const nav = useRef(navigation);
  const updateWatch = (next: Watch | null) => {
    observed.current = next;
    setWatch(next);
  };
  const correct = sameTarget(table, target);
  const pending = !!watch && (!watch.receipt || watch.receipt.state === "applying");
  const lost = watch?.receipt?.state === "commit_unknown" || watch?.receipt?.state === "aborted";
  const conflict = watch?.receipt?.state === "conflict";
  const locked = pending || lost || !correct || availability !== "available";
  const localDiscard = correct && availability === "closed" && !pending && !lost;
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
    async (next: Navigation) => {
      if (!correct || !alive.current || issued.current) return;
      const id = crypto.randomUUID();
      issued.current = id;
      setReading(true);
      setProblem("");
      setCancelNote("");
      setCancelling(false);
      try {
        const reply = await tableNative.page(session, tab, id, next.query, next.after);
        if (!alive.current || issued.current !== id) return;
        if (reply.rows.some(row => !row.rowId || row.values.length !== table.columns.length))
          throw new Error("The returned page does not match this table.");
        nav.current = next;
        setNavigation(next);
        setPage(reply);
        setPageProblem(false);
        for (const entry of pendingJournal.current) void checkJournal(entry.id);
      } catch (error) {
        if (!alive.current || issued.current !== id) return;
        setProblem(tableError(error));
        setPageProblem(true);
        if (typeof error === "object" && error !== null && "kind" in error) {
          if (error.kind === "session_closed") {
            setAvailability("closed");
            return;
          }
          if (error.kind === "read_failed") {
            setAvailability("available");
            return;
          }
        }
        await checkAvailability();
      } finally {
        if (alive.current && issued.current === id) {
          issued.current = null;
          setReading(false);
          setCancelling(false);
        }
      }
    },
    [checkAvailability, checkJournal, correct, session, tab, table.columns.length]
  );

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
      alive.current = false;
      const id = issued.current;
      issued.current = null;
      if (id) void tableNative.cancel(session, tab, id).catch(() => {});
    };
  }, [correct, load, session, syncDraft, tab]);

  async function withGate<T>(fn: () => Promise<T>): Promise<T | undefined> {
    if (!alive.current || gate.current || !correct) return;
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
  async function change(fn: (version: number) => Promise<TableDraft>, resolving = false, discardOnly = false) {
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
        try {
          const result = await fn(draft.version);
          if (!alive.current) return false;
          setDraft(result);
          setReview(null);
          updateWatch(null);
          setCancelNote("");
          return true;
        } catch (error) {
          // Native staging can succeed before its response is lost. Read the authoritative draft.
          if (alive.current) setDraftRisk(true);
          await syncDraft();
          if (alive.current) setReview(null);
          throw error;
        }
      })) ?? false
    );
  }

  async function prepare() {
    if (!draft?.changes.length || draftRisk || locked || conflict || issued.current) return false;
    return (
      (await withGate(async () => {
        const result = await tableNative.review(session, tab, draft.version);
        if (
          result.tabId !== tab ||
          result.version !== draft.version ||
          !result.id ||
          result.statements.length !== draft.changes.length ||
          !result.statements.every((s, i) => s.changeId === draft.changes[i].id)
        )
          throw new Error("The returned review no longer matches this table draft.");
        if (!alive.current) return false;
        setReview(result);
        return result;
      })) ?? false
    );
  }

  const receive = useCallback(
    async (id: string, receipt: TableApplyReceipt | null) => {
      const current = observed.current;
      if (!alive.current || current?.review.id !== id || finalReceipt.current === id) return;
      if (!receipt || receipt.reviewId !== id) {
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
          await load({ query: nav.current.query, after: null, previous: [] });
        }
      } finally {
        if (alive.current) setSettling(false);
      }
    },
    [load, syncDraft, updateJournal]
  );

  const reconcile = useCallback(async () => {
    const current = observed.current;
    if (!current || !alive.current || finalReceipt.current === current.review.id) return;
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

  async function apply(request = review) {
    if (
      !request ||
      !draft ||
      draftRisk ||
      request.tabId !== tab ||
      request.version !== draft.version ||
      gate.current ||
      issued.current ||
      locked ||
      conflict ||
      observed.current?.review.id === request.id
    )
      return;
    updateWatch({ review: request, missing: false, receipt: null });
    setReview(null);
    setProblem("");
    setCancelNote("");
    setVerification(null);
    setArchived(false);
    try {
      await receive(request.id, await tableNative.apply(session, tab, request.id));
    } catch {
      await reconcile();
    }
  }
  async function cancel() {
    const id = issued.current ?? (pending ? watch?.review.id : null);
    if (!id || cancelling) return;
    setCancelling(true);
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
    navigation,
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
    stage: (edit: TableEditRequest) => change(v => tableNative.stage(session, tab, v, edit)),
    stageMany: (edits: TableEditRequest[]) => change(v => tableNative.stageMany(session, tab, v, edits)),
    discard: (id: string | null) =>
      change(
        v => tableNative.discard(session, tab, v, id),
        conflict && id === watch?.receipt?.changeId,
        localDiscard
      ),
    rebase: () => change(v => tableNative.rebase(session, tab, v, watch!.review.id), true),
    first: (query = nav.current.query) => {
      if (!locked && !gate.current) void load({ query, after: null, previous: [] });
    },
    next: () => {
      if (!locked && !gate.current && page?.nextCursor)
        void load({
          query: nav.current.query,
          after: page.nextCursor,
          previous: [...nav.current.previous, nav.current.after].slice(-32),
        });
    },
    previous: () => {
      if (!locked && !gate.current && nav.current.previous.length)
        void load({
          query: nav.current.query,
          after: nav.current.previous.at(-1) ?? null,
          previous: nav.current.previous.slice(0, -1),
        });
    },
  };
}
