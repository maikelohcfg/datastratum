import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "./native";
import { CloseReview } from "./workbench";
import { useUnfinishedWork } from "./window-work";

// `exports`, `backups`, `imports`: running table and query exports, backups and restores, and
// PostgreSQL imports, in scope. `edits`: other unfinished work in scope. `unstopped`: what
// quitting does to running work it neither stops nor waits for, as DataStratum words it.
type Review = { ticket: string; quit: boolean; windows: number; exports?: number; backups?: number; imports?: number; unstopped?: string; edits?: boolean; last?: boolean };

// The native fallback question says the same.
function backgroundNote(quit: boolean, exports: number, backups: number, imports: number) {
  const notes = [];
  if (exports) notes.push(quit
    ? (exports === 1 ? "Quitting stops the running export. Its file is not saved unless it is already being saved." : "Quitting stops the running exports. Their files are not saved unless they are already being saved.")
    : (exports === 1 ? "An export started in this window keeps running and saves its file after the window closes."
      : "The exports started in this window keep running and save their files after the window closes."));
  if (backups) notes.push(quit
    ? "Quitting stops a running backup, and a restore that has not reached its commit step. A restore at its commit step is left to finish."
    : (backups === 1 ? "A backup or restore started in this window keeps running after the window closes."
      : "The backups and restores started in this window keep running after the window closes."));
  if (imports) notes.push(quit
    ? (imports === 1 ? "Quitting cancels the running import, and PostgreSQL rolls it back. An import already at its commit step is given up to 10 seconds to finish."
      : "Quitting cancels the running imports, and PostgreSQL rolls them back. An import already at its commit step is given up to 10 seconds to finish.")
    : (imports === 1 ? "An import started in this window keeps running after the window closes. Its Cancel import is in a Data tab on the same table, from the same saved connection."
      : "The imports started in this window keep running after the window closes. Each one's Cancel import is in a Data tab on its table, from the same saved connection."));
  return notes.join(" ");
}

export function WindowCloseReview() {
  const pending = useUnfinishedWork();
  const [ready, setReady] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [failed, setFailed] = useState(false);
  const [review, setReview] = useState<Review | null>(null);
  const [issue, setIssue] = useState("");
  const [unconfirmed, setUnconfirmed] = useState<Review | null>(null);
  const deciding = useRef(false);
  const reported = useRef(false);

  useEffect(() => {
    let label: string;
    try { label = getCurrentWindow().label; } catch { return; } // Browser preview
    let live = true;
    const registration = listen<Review>("workbench-close-review", ({ payload }) => {
      if (!live || deciding.current) return;
      setIssue("");
      setReview(payload);
    }, { target: label }).then(remove => {
      if (live) setReady(true);
      return remove;
    }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; void registration.then(remove => remove?.()); };
  }, [attempt]);

  useEffect(() => {
    if (!review) return;
    // Confirm after the question has rendered. Each emitted question is a new
    // object and needs its own confirmation; without one, DataStratum asks
    // natively after a few seconds. A refused confirmation is logged and shown
    // in the question, because a system dialog will follow.
    let current = true;
    void invoke("workbench_window_acknowledge", { ticket: review.ticket }).catch(error => {
      console.error("DataStratum could not confirm the close question", error);
      if (current) setUnconfirmed(review);
    });
    return () => { current = false; };
  }, [review]);

  useLayoutEffect(() => {
    if (!ready || failed || reported.current === pending) return;
    // The synchronous native handler sees only transitions. No draft content,
    // connection identifiers or per-keystroke messages cross the bridge.
    reported.current = pending;
    void invoke("workbench_window_changes", { pending }).catch(() => {
      if (reported.current !== pending) return;
      reported.current = !pending;
      setFailed(true);
    });
  }, [ready, failed, pending]);

  async function decide(discard: boolean) {
    if (!review || deciding.current) return;
    deciding.current = true;
    try {
      await invoke("workbench_window_decide", { ticket: review.ticket, discard });
      setReview(null);
    } catch {
      setIssue("The window stayed open. Check your work and try closing again.");
      setReview(null);
    } finally {
      deciding.current = false;
    }
  }

  if (review) {
    // Closing the last workbench window quits DataStratum, so it is asked as a quit.
    const quit = review.quit || review.last === true;
    const scope = review.quit
      ? (review.windows === 1 ? "one window" : review.windows + " windows")
      : "this window";
    // Without the counts, the question covers unfinished work only.
    const edits = review.edits ?? true;
    const work = edits
      ? `You have unfinished work in ${scope}. Unsaved queries, edits and plans will be lost. If you were saving data, check the database before trying again.`
      : "";
    return <CloseReview title={quit ? "Quit DataStratum?" : "Close this window?"}
      body={[review.last ? "Closing the last window quits DataStratum." : "", work, backgroundNote(quit, review.exports ?? 0, review.backups ?? 0, review.imports ?? 0), review.unstopped ?? ""].filter(Boolean).join(" ")}
      action={edits ? (quit ? "Discard and quit" : "Discard and close") : (quit ? "Stop and quit" : "Close window")}
      keep={edits ? undefined : (quit ? "Keep running" : "Keep window open")}
      note={unconfirmed === review ? "DataStratum could not confirm that this question is on screen, so it may ask again in a system dialog." : undefined}
      dismiss={() => void decide(false)} apply={() => void decide(true)}/>;
  }
  if (failed && (pending || reported.current)) return <div className="window-work-warning" role="alert">
    Save your work before closing. The window close check is unavailable.
    <button className="sql-button" onClick={() => {
      setFailed(false);
      if (!ready) setAttempt(n => n + 1);
    }}>Retry</button>
  </div>;
  return issue ? <div className="window-work-warning" role="status">{issue}
    <button className="sql-button" onClick={() => setIssue("")}>Dismiss</button>
  </div> : null;
}
