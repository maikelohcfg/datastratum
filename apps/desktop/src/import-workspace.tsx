import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Target } from "./native";
import { formatGuides } from "./export-formats";
import {
  heldImport,
  importApi,
  importError,
  liveImport,
  type ExportFormat,
  type ImportReview,
  type ImportSelection,
  type TableDataInfo,
} from "./import-native";
import { useImportJob } from "./use-import-job";
import { useWindowWork } from "./window-work";
import {
  ImportPath,
  ImportSourcePanel,
  MappingPanel,
  ReceiptPanel,
  receiptTitle,
  ReviewPanel,
} from "./import-panels";
import "./import-workspace.css";

type Props = {
  table: TableDataInfo;
  target: Target;
  visible: boolean;
  available: boolean;
  onStatus: (s: string, settledJob?: string) => void;
  openData: () => void;
  reopenData: () => void;
};
const phases = ["Source", "Map columns", "Review", "Receipt"];
type SourceStage = 0 | 1 | 2;
type ReviewState = { source: ImportSelection; mapping: (number | null)[]; review: ImportReview };
function confirmedFile(f: ImportSelection, format: ExportFormat) {
  return (
    f?.format === format &&
    !!f.token &&
    !!f.fileName &&
    Array.isArray(f.fields) &&
    Array.isArray(f.targets) &&
    Array.isArray(f.mapping) &&
    f.mapping.length === f.fields.length &&
    Number.isInteger(f.rows) &&
    f.rows >= 0 &&
    f.rows <= 100000
  );
}

export default function ImportWorkspace({
  table,
  target,
  visible,
  available,
  onStatus,
  openData,
  reopenData,
}: Props) {
  const owner = useMemo(
    () => ({ sessionId: target.sessionId, tabId: table.tabId }),
    [target.sessionId, table.tabId],
  );
  const jobs = useImportJob(owner, table, available, reviewRefused),
    { job, attempt } = jobs;
  // An unconfirmed start, or a held or unverified import, keeps the window close check.
  // A running append is not page work: the native close and quit questions count it by
  // job, in the window that started it, and closing a window does not stop it.
  useWindowWork(!!attempt || jobs.pending || (!!job && heldImport(job.phase)));
  const [sourceStage, setSourceStage] = useState<SourceStage>(0),
    [format, setFormat] = useState<ExportFormat>("csv");
  const [source, setSource] = useState<ImportSelection | null>(null),
    [mapping, setMapping] = useState<(number | null)[]>([]);
  const [proof, setProof] = useState<ReviewState | null>(null),
    [reviewing, setReviewing] = useState(false),
    [revision, setRevision] = useState(0);
  const [message, setMessage] = useState(""),
    [reading, setReading] = useState(false),
    [verifyFile, setVerifyFile] = useState<ImportSelection | null>(null);
  const live = useRef(true),
    gate = useRef(false),
    stamp = useRef(0),
    sourceRef = useRef<ImportSelection | null>(null),
    verificationRef = useRef<ImportSelection | null>(null);
  const route = useRef({ owner, visible, available });
  route.current = { owner, visible, available };
  const scroller = useRef<HTMLDivElement>(null);
  const review = proof && proof.source === source && proof.mapping === mapping ? proof.review : null;
  const stage = job || attempt ? 3 : sourceStage,
    locked = !available || !jobs.listed || reading || jobs.pending;
  const previousStage = useRef(stage);
  const statusCallback = useRef(onStatus);
  statusCallback.current = onStatus;
  const jobStatus = !available
    ? "Session unavailable"
    : job
      ? receiptTitle(job)
      : attempt
        ? "Awaiting receipt"
        : jobs.listed
          ? "No active transaction"
          : "Checking jobs";
  const settledJob = job && (job.phase === "committed" || job.phase.startsWith("verified_")) ? job.id : undefined;
  useEffect(() => {
    statusCallback.current(jobStatus, settledJob);
  }, [jobStatus, settledJob]);
  const eligible = table.canInsert && table.keyColumns.length > 0 && table.kind === "table";
  const scope = target.connectionName + " / " + table.schema + "." + table.name;
  function release(f: ImportSelection | null) {
    if (f) void importApi.release(owner, f.token).catch(() => {});
  }
  function clearSource() {
    stamp.current++;
    release(sourceRef.current);
    sourceRef.current = null;
    setSource(null);
    setMapping([]);
    setProof(null);
    setReviewing(false);
    setMessage("");
  }
  function reviewRefused(reason: string) {
    clearSource();
    setSourceStage(0);
    setMessage(reason);
  }
  function clearVerification() {
    release(verificationRef.current);
    verificationRef.current = null;
    setVerifyFile(null);
  }
  useLayoutEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      stamp.current++;
      release(sourceRef.current);
      release(verificationRef.current);
    };
  }, [owner]);
  useEffect(() => {
    if (available) return;
    clearSource();
    clearVerification();
    setSourceStage(0);
  }, [available]);
  useEffect(() => {
    if (!visible) stamp.current++;
  }, [visible]);
  useLayoutEffect(() => {
    if (visible) {
      scroller.current?.scrollTo(0, 0);
      if (previousStage.current !== stage)
        scroller.current?.querySelector<HTMLElement>("[data-import-step]")?.focus({ preventScroll: true });
    }
    previousStage.current = stage;
  }, [stage, visible]);
  useEffect(() => {
    if (!job) return;
    // The host owns the admitted job independently of the selection used for setup.
    if (sourceRef.current) {
      release(sourceRef.current);
      sourceRef.current = null;
      setSource(null);
      setMapping([]);
      setProof(null);
    }
    if (!job.requiresSource && verificationRef.current) clearVerification();
  }, [job]);
  useEffect(() => {
    if (sourceStage !== 1 || !source || !visible || !available || job || attempt) return;
    let current = true;
    setProof(null);
    setMessage("");
    setReviewing(true);
    const timer = window.setTimeout(() => {
      void importApi
        .review(owner, source.token, mapping)
        .then((next) => {
          if (!current) return;
          if (
            next.rows !== source.rows ||
            !Array.isArray(next.preview) ||
            next.preview.length > 20 ||
            !Array.isArray(next.columns) ||
            next.preview.some((r) => r.length !== next.columns.length) ||
            !Array.isArray(next.keyPreview)
          )
            throw Error("The validation receipt did not match this selection.");
          setProof({ source, mapping, review: next });
        })
        .catch((e) => {
          if (current) setMessage(importError(e));
        })
        .finally(() => {
          if (current) setReviewing(false);
        });
    }, 100);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [owner, visible, available, sourceStage, source, mapping, revision, job, attempt]);
  async function pick(verification = false) {
    if (gate.current || !available || !visible || (!verification && !eligible)) return;
    const f = verification ? job?.format : format;
    if (!f) return;
    const request = ++stamp.current;
    gate.current = true;
    setReading(true);
    setMessage("");
    try {
      const next = await importApi.pick(owner, f);
      if (!live.current || request !== stamp.current || !route.current.visible || !route.current.available) {
        release(next);
        // A completed native selection replaces the previous grant for this tab.
        if (next && live.current && route.current.owner === owner) {
          if (verification) clearVerification();
          else clearSource();
        }
        return;
      }
      if (!next) {
        setMessage("File selection cancelled.");
        return;
      }
      if (!confirmedFile(next, f)) {
        release(next);
        throw Error("The native file selection could not be confirmed.");
      }
      if (verification) {
        clearVerification();
        verificationRef.current = next;
        setVerifyFile(next);
      } else {
        clearSource();
        sourceRef.current = next;
        setSource(next);
        setMapping(next.mapping);
      }
    } catch (e) {
      if (live.current && request === stamp.current) setMessage(importError(e));
    } finally {
      gate.current = false;
      if (live.current) setReading(false);
    }
  }
  function stopReading(kind: "file" | "verification") {
    void importApi.stop(owner, kind).catch((e) => {
      if (live.current) setMessage(importError(e));
    });
  }
  function selectFormat(f: ExportFormat) {
    if (f === format) return;
    clearSource();
    setFormat(f);
  }
  function changeMapping(index: number, n: number | null) {
    setProof(null);
    setMessage("");
    setMapping((old) => old.map((v, i) => (i === index ? n : v)));
  }
  function fresh() {
    if (!job || heldImport(job.phase) || liveImport(job.phase)) return;
    setFormat(job.format);
    clearSource();
    clearVerification();
    setSourceStage(0);
    jobs.reset();
  }
  const adjust = (n: SourceStage) => {
    if (stage !== 3 && !locked && n <= sourceStage) {
      setMessage("");
      setSourceStage(n);
    }
  };
  const label = job?.fileName ?? source?.fileName ?? null;
  const verify = !!job && heldImport(job.phase);
  const canAppend = stage === 2 && !!source && !!review?.reviewId && !review.problem && !locked && visible;
  const confirm = () => {
    if (canAppend && review?.reviewId) void jobs.append(review.reviewId);
  };
  const allHeld = jobs.receipts.filter((r) => heldImport(r.phase) || liveImport(r.phase));
  const count = review?.rows ?? source?.rows ?? 0,
    appendLabel = "Append " + count + " " + (count === 1 ? "row" : "rows");
  const activeFormat = job?.format ?? format;
  return (
    <section className="pi-workspace" aria-label={table.schema + "." + table.name + " import workspace"}>
      <div className="pi-scroll" ref={scroller}>
        <div className="pi-content">
          <p className="pi-crumb">
            <bdi>{target.connectionName}</bdi>
            <span>/</span>
            <bdi>{table.schema}</bdi>
            <span>/</span>
            <bdi>{table.name}</bdi>
          </p>
          <h1>Import rows</h1>
          <nav className="pi-stages" aria-label="Import steps">
            {phases.map((name, i) => (
              <button
                key={name}
                aria-label={"Go to " + name + " step"}
                aria-current={stage === i ? "step" : undefined}
                disabled={i >= stage || stage === 3 || locked}
                onClick={() => {
                  if (i < 3) adjust(i as SourceStage);
                }}
              >
                {name}
              </button>
            ))}
          </nav>
          <ImportPath format={activeFormat} name={label} schema={table.schema} table={table.name} />
          {!available && (
            <p className="pi-notice warn" role="alert">
              The original table session is unavailable. Reopen Table Data on the original connection to check
              saved jobs.
            </p>
          )}
          {jobs.problem && (
            <div role="alert" className="pi-notice warn">
              {jobs.problem}{" "}
              {stage !== 3 && (
                <button
                  className="text-action"
                  disabled={!available || jobs.checking}
                  onClick={() => void jobs.list()}
                >
                  Check import jobs
                </button>
              )}
            </div>
          )}
          {message && (
            <div className="pi-notice" role="status">
              {message}
              {stage === 1 && !review && !reviewing && (
                <button className="text-action" disabled={locked} onClick={() => setRevision((r) => r + 1)}>
                  Validate again
                </button>
              )}
            </div>
          )}
          {stage === 0 && (
            <>
              <ImportSourcePanel
                format={format}
                selectFormat={selectFormat}
                selection={source}
                choose={() => void pick()}
                disabled={locked || !eligible}
              />
              {!eligible && (
                <p className="pi-notice warn">
                  Appending requires insert access and a stable primary key on the existing table.
                </p>
              )}
              {jobs.receipts.length > 0 && (
                <details className="pi-history">
                  <summary>Previous import receipts</summary>
                  {jobs.receipts.map((j) => (
                    <button
                      key={j.id}
                      className="pi-receipt-link"
                      onClick={() => jobs.inspect(j)}
                      disabled={locked}
                    >
                      <bdi>{j.fileName}</bdi> · {receiptTitle(j)} · <code>{j.id}</code>
                    </button>
                  ))}
                </details>
              )}
            </>
          )}
          {stage === 1 && source && (
            <MappingPanel
              file={source}
              mapping={mapping}
              change={changeMapping}
              review={review}
              checking={reviewing}
              disabled={locked}
            />
          )}
          {stage === 2 && source && review && (
            <ReviewPanel file={source} mapping={mapping} review={review} target={scope} />
          )}
          {stage === 3 && !job && attempt && (
            <section className="pi-block">
              <h2 tabIndex={-1} data-import-step>
                {jobs.pending ? "Submitting reviewed import" : "Submission unconfirmed"}
              </h2>
              <p>
                {jobs.pending
                  ? "Waiting for the native job receipt."
                  : "Check the original job ID before making another decision."}
              </p>
              <code>{attempt.id}</code>
            </section>
          )}
          {stage === 3 && job && (
            <>
              {allHeld.length > 1 && (
                <label className="pi-switch-job">
                  Pending imports
                  <select
                    aria-label="Pending imports"
                    value={allHeld.some((j) => j.id === job.id) ? job.id : ""}
                    disabled={locked}
                    onChange={(e) => {
                      const j = allHeld.find((i) => i.id === e.target.value);
                      if (j) {
                        clearVerification();
                        jobs.inspect(j);
                      }
                    }}
                  >
                    {!allHeld.some((j) => j.id === job.id) && <option value="">Select a job</option>}
                    {allHeld.map((j) => (
                      <option key={j.id} value={j.id}>
                        {j.fileName} · {j.id}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              <ReceiptPanel job={job} connection={target.connectionName} />
              {verify && job.requiresSource && (
                <div className="pi-file pi-block">
                  <div>
                    <small>Verification source · {formatGuides[job.format].name}</small>
                    <code>{verifyFile?.fileName ?? "Select the original reviewed file"}</code>
                  </div>
                  <button className="pi-button" disabled={locked} onClick={() => void pick(true)}>
                    Choose verification file…
                  </button>
                </div>
              )}
            </>
          )}
        </div>
      </div>
      <footer className="pi-footer">
        <span className="pi-footnote">
          {stage === 0
            ? "Append to existing table"
            : stage === 1
              ? "Preview only · No rows written"
              : stage === 2
                ? "Ready to append · " + count + " rows"
                : job
                  ? "Job " + job.id
                  : "Awaiting receipt"}
        </span>
        <div>
          {(reading || reviewing) && (
            <button className="pi-button" disabled={!available} onClick={() => stopReading("file")}>
              Stop reading file
            </button>
          )}
          {jobs.verifying && (
            <button className="pi-button" disabled={!available} onClick={() => stopReading("verification")}>
              Stop verification
            </button>
          )}
          {stage === 0 && (
            <button
              className="pi-button primary"
              disabled={locked || !source || !eligible}
              onClick={() => setSourceStage(1)}
            >
              Map columns
            </button>
          )}
          {stage === 1 && (
            <>
              <button className="pi-button" disabled={locked} onClick={() => adjust(0)}>
                Back
              </button>
              <button
                className="pi-button primary"
                disabled={locked || reviewing || !review?.reviewId || !!review.problem || !count}
                onClick={() => setSourceStage(2)}
              >
                Review import
              </button>
            </>
          )}
          {stage === 2 && (
            <>
              <button className="pi-button" disabled={locked} onClick={() => adjust(1)}>
                Back
              </button>
              <button className="pi-button primary" disabled={!canAppend} onClick={confirm}>
                {appendLabel}
              </button>
            </>
          )}
          {stage === 3 && attempt && !job && !jobs.pending && (
            <>
              <button
                className="pi-button"
                disabled={!available || jobs.checking}
                onClick={() => void jobs.status(attempt.id)}
              >
                Check original receipt
              </button>
              <button className="pi-button" disabled={!available || jobs.checking} onClick={jobs.retryAttempt}>
                Resubmit same reviewed request
              </button>
            </>
          )}
          {job && ["queued", "inserting"].includes(job.phase) && (
            <button className="pi-button" disabled={locked} onClick={jobs.cancel}>
              Cancel import
            </button>
          )}
          {job && jobs.problem && (
            <button
              className="pi-button"
              disabled={!available || jobs.pending || jobs.checking}
              onClick={() => void jobs.status(job.id)}
            >
              Check original receipt
            </button>
          )}
          {verify && (
            <button
              className="pi-button primary"
              disabled={locked || (!!job?.requiresSource && !verifyFile)}
              onClick={() => void jobs.verify(verifyFile?.token ?? null)}
            >
              Verify in fresh session
            </button>
          )}
          {job && ["cancelled", "rolled_back", "verified_absent", "rejected"].includes(job.phase) && (
            <button className="pi-button" disabled={locked} onClick={fresh}>
              Review file again
            </button>
          )}
          {job?.phase === "rejected" && (
            <button className="pi-button" disabled={!available} onClick={reopenData}>
              Reopen Table Data
            </button>
          )}
          {job && ["committed", "verified_mixed", "verified_match"].includes(job.phase) && (
            <button className="pi-button" onClick={openData}>
              Open Table Data
            </button>
          )}
          {job && ["committed", "verified_match"].includes(job.phase) && (
            <button className="pi-button" disabled={locked} onClick={fresh}>
              Choose another file
            </button>
          )}
        </div>
      </footer>
    </section>
  );
}
