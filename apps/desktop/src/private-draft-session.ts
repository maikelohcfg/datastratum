import type { PrivateDraftDocument, PrivateDraftSummary } from "../../../packages/contracts/src/index";
import type {DeferredEditor} from "./deferred-editor";
import { acknowledged } from "./editor-handoff";
import { draftErrorKind, draftErrorMessage, privateDraftApi as api } from "./private-draft-native";
import type { Target } from "./native";

type Phase = "temporary" | "waiting" | "saving" | "saved" | "failed" | "unknown" | "conflict";
type Status = { phase: Phase; saved: PrivateDraftSummary | null; message: string };
type Attempt = { source: string; title: string; request: string; generation?: string; base: PrivateDraftSummary | null };

/** A tab owns one serialized stream of saves. An ambiguous write retains its
 * exact payload and identity until the device copy has been reconciled. */
export class PrivateDraftSession {
  private status: Status;
  private listeners = new Set<() => void>();
  private confirmed: string | null;
  private timer?: ReturnType<typeof setTimeout>;
  private flight: Promise<void> | null = null;
  private attempt: Attempt | null = null;
  private refused = false;
  private epoch = 0;
  private disposed = false;
  source: string;

  get editorId(){return this.deferred?.opened?.editorId ?? this.documentId;}
  constructor(readonly target: Target, readonly documentId: string, readonly title: string,
    initial: string, saved: PrivateDraftSummary | null,readonly deferred?:DeferredEditor) {
    this.source = initial;
    this.confirmed = saved ? initial : null;
    this.status = { phase: saved ? "saved" : "temporary", saved, message: "" };
  }

  snapshot = () => this.status;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  private show(phase: Phase, message = "", saved = this.status.saved) {
    this.status = { phase, message, saved };
    this.listeners.forEach(listener => listener());
  }
  private queue() {
    clearTimeout(this.timer);
    if (this.confirmed === this.source) { this.show("saved"); return; }
    this.show("waiting");
    this.timer = setTimeout(() => { void this.save(); }, 350);
  }
  edit(source: string) {
    if (source === this.source || this.disposed) return;
    this.source = source;
    if (this.status.phase === "saved" || this.status.phase === "waiting") this.queue();
  }
  keep(separate = false) {
    if (this.disposed || this.flight || this.target.environmentLaunched) return;
    if (!separate && this.status.phase !== "temporary" || separate && this.status.phase !== "conflict") return;
    const title = this.status.saved?.title ?? this.title;
    this.attempt = { source: this.source, title: separate ? title.replace(/ \(copy\)$/, "") + " (copy)" : title,
      request: crypto.randomUUID(), base: null };
    void this.save();
  }
  retry() {
    if (this.status.phase !== "failed") return;
    if (this.refused && this.attempt) this.attempt = { ...this.attempt, source: this.source };
    void this.save();
  }
  private save(): Promise<void> {
    if (this.flight) return this.flight;
    if (this.disposed || !this.attempt && !this.status.saved) return Promise.resolve();
    const op: Attempt = this.attempt ?? {
      source: this.source, title: this.status.saved!.title, base: this.status.saved, request: "",
    };
    this.attempt = op;
    this.refused = false;
    const epoch = this.epoch;
    clearTimeout(this.timer);
    this.show("saving");
    this.flight = this.write(op, epoch).finally(() => { if (epoch === this.epoch) this.flight = null; });
    return this.flight;
  }
  private async write(op: Attempt, epoch: number) {
    const session = this.target.sessionId;
    let submitted = false;
    try {
      if(this.deferred){await this.deferred.ensure();if(epoch!==this.epoch)return;}
      if (!op.base && !op.generation) {
        op.generation = await acknowledged(api.prepare(session, this.editorId));
        if (epoch !== this.epoch) return;
      }
      submitted = true;
      const saved = await acknowledged(op.base
        ? api.update(session, this.editorId, op.base.id, op.base.version, op.source)
        : api.create(session, this.editorId, op.request, op.generation!, op.title, op.source));
      if (epoch === this.epoch) this.accept(saved, op);
    } catch (error) {
      if (epoch !== this.epoch) return;
      const kind = draftErrorKind(error);
      const message = draftErrorMessage(error, "The device could not confirm this save.");
      if (kind === "conflict" || kind === "missing") this.show("conflict", message);
      else if (submitted && (!kind || kind === "unavailable")) this.show("unknown", message);
      else {
        // A size/validation refusal did not commit. A corrected editor buffer
        // can be sent on the next explicit retry.
        if (kind === "limit" || kind === "invalid") {
          this.refused = true;
        }
        this.show("failed", message);
      }
    }
  }
  private accept(saved: PrivateDraftSummary, op: Attempt) {
    if (!saved?.id || saved.connectionRevision !== this.target.connectionRevision || saved.version < 1 ||
      (op.base && (saved.id !== op.base.id || (saved.version !== op.base.version && saved.version !== op.base.version + 1)))) {
      this.show("unknown", "The saved document identity was not confirmed.");
      return;
    }
    this.confirmed = op.source;
    this.attempt = null;
    this.show("saved", "", saved);
    if (this.source !== this.confirmed) this.queue();
  }
  private currentCopy(op: Attempt): Promise<PrivateDraftDocument | null> {
    return op.base ? api.read(this.target.sessionId, this.target.connectionRevision, op.base.id)
      : api.receipt(this.target.sessionId, this.editorId, op.request);
  }
  async check() {
    const op = this.attempt;
    if (this.status.phase !== "unknown" || !op) return;
    const epoch = this.epoch;
    try {
      const copy = await acknowledged(this.currentCopy(op));
      if (epoch !== this.epoch || op !== this.attempt || this.status.phase !== "unknown") return;
      if (copy?.source === op.source && copy.summary.title === op.title &&
        (op.base ? copy.summary.version <= op.base.version + 1 : copy.summary.version === 1)) this.accept(copy.summary, op);
      else if ((!copy && !op.base) || (op.base && copy?.summary.version === op.base.version)) {
        this.show("failed", "The device has not confirmed this edit. Retry save to repeat the same request.");
      } else this.show("conflict");
    } catch (error) {
      if (epoch === this.epoch && op === this.attempt) {
        this.show(draftErrorKind(error) === "missing" ? "conflict" : "unknown",
          draftErrorMessage(error, "The device copy could not be checked."));
      }
    }
  }
  async compare(): Promise<PrivateDraftDocument | null> {
    if (!this.attempt) return null;
    try { return await acknowledged(this.currentCopy(this.attempt)); }
    catch (error) { if (draftErrorKind(error) === "missing") return null; throw error; }
  }
  async flush() {
    while (!this.disposed && (this.status.phase === "waiting" || this.flight)) {
      await (this.flight ?? this.save());
    }
    return this.status.phase === "saved" || this.status.phase === "temporary";
  }
  remove(id: string) {
    if (this.status.saved?.id !== id) return;
    this.reset();
    this.show("temporary", "", null);
  }
  private reset() {
    this.epoch++;
    clearTimeout(this.timer);
    this.flight = null;
    this.attempt = null;
    this.confirmed = null;
  }
  dispose() {
    this.disposed = true;
    this.reset();
    this.listeners.clear();
  }
}
