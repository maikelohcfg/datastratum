import { useCallback, useEffect, useRef, useState } from "react";
import {
  heldImport,
  importApi,
  importError,
  rejectedAdmission,
  jobForTable,
  liveImport,
  type ImportJob,
  type ImportOwner,
  type TableDataInfo,
} from "./import-native";

type Attempt = { id: string; reviewId: string };
export function useImportJob(
  owner: ImportOwner,
  table: TableDataInfo,
  available: boolean,
  reviewRefused: (message: string) => void,
) {
  const [job, setJob] = useState<ImportJob | null>(null),
    [receipts, setReceipts] = useState<ImportJob[]>([]);
  const [attempt, setAttempt] = useState<Attempt | null>(null),
    [problem, setProblem] = useState(""),
    [pending, setPending] = useState(false);
  const [listed, setListed] = useState(false),
    [listing, setListing] = useState(false),
    [checking, setChecking] = useState(false),
    [verifying, setVerifying] = useState(false);
  const mounted = useRef(true),
    generation = useRef(0),
    listGeneration = useRef(0),
    working = useRef(false);
  const current = useRef({ available, job, attempt });
  current.current = { available, job, attempt };
  const refused = useRef(reviewRefused);
  refused.current = reviewRefused;
  const session = useRef(owner);
  session.current = owner;
  const same = useCallback(
    () => mounted.current && session.current === owner && current.current.available,
    [owner],
  );
  const accept = useCallback(
    (j: ImportJob, id: string) => {
      if (!same() || j?.id !== id || !jobForTable(j, table))
        throw Error("The import receipt belongs to another table or connection revision.");
      setJob(j);
      setAttempt(null);
      setProblem("");
      setReceipts((previous) => [j, ...previous.filter((item) => item.id !== j.id)]);
    },
    [same, table],
  );
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      generation.current++;
      listGeneration.current++;
    };
  }, []);
  const list = useCallback(async () => {
    if (!same()) return;
    const seq = ++listGeneration.current;
    setListed(false);
    setListing(true);
    try {
      const all = await importApi.list(owner);
      if (!same() || listGeneration.current !== seq) return;
      if (!Array.isArray(all) || all.some((j) => !jobForTable(j, table)))
        throw Error("The saved import receipts could not be matched to this table.");
      setListed(true);
      setReceipts(all.map((r) => (current.current.job?.id === r.id ? current.current.job : r)));
      if (!current.current.job && !current.current.attempt) setProblem("");
      if (!current.current.job && !current.current.attempt) {
        const outstanding = all.find((j) => liveImport(j.phase) || heldImport(j.phase));
        if (outstanding) setJob(outstanding);
      }
    } catch (e) {
      if (same() && listGeneration.current === seq) setProblem(importError(e));
    } finally {
      if (mounted.current && listGeneration.current === seq) setListing(false);
    }
  }, [owner, table, same]);
  useEffect(() => {
    if (!available) {
      ++listGeneration.current;
      ++generation.current;
      setListed(false);
      setListing(false);
      setChecking(false);
      return;
    }
    void list();
  }, [available, list]);
  const status = useCallback(
    async (id: string) => {
      if (!same() || working.current) return;
      const seq = ++generation.current;
      setChecking(true);
      try {
        const j = await importApi.status(owner, id);
        if (generation.current === seq && same()) accept(j, id);
      } catch (e) {
        if (generation.current === seq && same()) setProblem(importError(e));
      } finally {
        if (generation.current === seq && mounted.current) setChecking(false);
      }
    },
    [owner, same, accept],
  );
  useEffect(() => {
    if (!available || !job || !liveImport(job.phase) || problem) return;
    const timer = window.setTimeout(() => void status(job.id), 450);
    return () => clearTimeout(timer);
  }, [job, available, problem, status]);
  // Focus or an explicit retry settles the existing durable job, even after the app reopened.
  useEffect(() => {
    if (!available) return;
    function focus() {
      if (document.visibilityState === "hidden" || working.current) return;
      const c = current.current,
        id = c.job?.id ?? c.attempt?.id;
      if (id && (!c.job || liveImport(c.job.phase) || heldImport(c.job.phase))) void status(id);
      else if (!listed) void list();
    }
    window.addEventListener("focus", focus);
    document.addEventListener("visibilitychange", focus);
    return () => {
      window.removeEventListener("focus", focus);
      document.removeEventListener("visibilitychange", focus);
    };
  }, [available, status, listed, list]);
  async function action(id: string, send: () => Promise<ImportJob>) {
    if (working.current || !same()) return;
    ++generation.current;
    setChecking(false);
    working.current = true;
    setPending(true);
    setProblem("");
    try {
      const j = await send();
      if (same()) accept(j, id);
    } catch (e) {
      if (same()) {
        try {
          const j = await importApi.status(owner, id);
          if (same()) {
            const previous = current.current.job;
            accept(j, id);
            if (previous?.phase === j.phase) setProblem(importError(e));
          }
        } catch (statusError) {
          if (!same()) return;
          if (current.current.attempt?.id === id && rejectedAdmission(e, statusError)) {
            current.current.attempt = null;
            setAttempt(null);
            refused.current(importError(e));
            void list();
          } else setProblem(importError(e));
        }
      }
    } finally {
      working.current = false;
      if (mounted.current) setPending(false);
    }
  }
  async function append(reviewId: string) {
    if (working.current || !same() || !listed || current.current.job || current.current.attempt) return;
    const id = crypto.randomUUID();
    const a = { id, reviewId };
    current.current.attempt = a;
    setAttempt(a);
    await action(id, () => importApi.start(owner, reviewId, id));
  }
  function retryAttempt() {
    const a = current.current.attempt;
    if (!a || current.current.job) return;
    void action(a.id, () => importApi.start(owner, a.reviewId, a.id));
  }
  function cancel() {
    if (!job || !["queued", "inserting"].includes(job.phase)) return;
    void action(job.id, () => importApi.cancel(owner, job.id));
  }
  async function verify(token: string | null) {
    if (!job || !heldImport(job.phase) || working.current) return;
    setVerifying(true);
    try {
      await action(job.id, () => importApi.verify(owner, job.id, token));
    } finally {
      if (mounted.current) setVerifying(false);
    }
  }
  function reset() {
    if (working.current || !job || liveImport(job.phase) || heldImport(job.phase)) return;
    generation.current++;
    setChecking(false);
    const next = receipts.find((r) => r.id !== job.id && (heldImport(r.phase) || liveImport(r.phase)));
    setJob(next ?? null);
    setProblem("");
  }
  function inspect(j: ImportJob) {
    if (!working.current && !attempt && jobForTable(j, table)) {
      generation.current++;
      setChecking(false);
      setJob(j);
      setProblem("");
    }
  }
  return {
    job,
    receipts,
    attempt,
    pending,
    checking: checking || listing,
    listed,
    problem,
    append,
    cancel,
    verify,
    verifying,
    reset,
    inspect,
    list,
    status,
    retryAttempt,
  };
}
