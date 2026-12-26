import { useState } from "react";
import type { KeyGridReview, KeyGridReceipt, MongoGridReview, MongoGridReceipt, MongoValidatorReceipt, MongoValidatorReview } from "../../../packages/contracts/src/index";
import { keyFamily, type Target } from "./native";

type Stored<R, S> = { review: R; receipt: S; scope: string; missing: boolean };

// A view (collection, validator or hash) may unmount while its connection
// still owns unresolved writes. Retain every receipt in that workbench only.
export function useGridRecovery<R extends { reviewId: string }, S>(owner: string | undefined) {
  const [state, setState] = useState<{ owner: string; entries: Stored<R, S>[] }>({ owner: owner ?? "", entries: [] });
  // A temporary context error is not a change of owner.
  const current = owner ?? state.owner;
  if (state.owner !== current) setState({ owner: current, entries: [] });
  function update(reviewId: string, entry?: Stored<R, S>) {
    setState(previous => {
      if (previous.owner !== current) return previous;
      const entries = previous.entries.filter(item => item.review.reviewId !== reviewId);
      if (entry) entries.push(entry);
      return { owner: current, entries };
    });
  }
  return { entries: state.owner === current ? state.entries : [], update };
}

export type GridRecovery<R extends { reviewId: string }, S> = ReturnType<typeof useGridRecovery<R, S>>;
export type DocumentRecovery = GridRecovery<MongoGridReview, MongoGridReceipt>;
export type ValidatorRecovery = GridRecovery<MongoValidatorReview, MongoValidatorReceipt>;
export type KeyRecovery = GridRecovery<KeyGridReview, KeyGridReceipt>;

// Redis and Valkey verify on a fresh session for the same source. Rust
// checks the native owner and review ID again before reading anything.
export function keySource(target: Target) {
  return JSON.stringify([target.connectionId, target.connectionRevision, target.host, target.port,
    target.database, target.keyUsername, target.environmentLaunched, keyFamily(target.engine)]);
}
export function useWriteRecovery(target: Target | null | undefined) {
  const session = target === undefined ? undefined : target?.engine === "MongoDB" ? target.sessionId : "";
  const source = target === undefined ? undefined : target && keyFamily(target.engine) ? keySource(target) : "";
  const keys = useGridRecovery<KeyGridReview, KeyGridReceipt>(source);
  const documents = useGridRecovery<MongoGridReview, MongoGridReceipt>(session);
  const validators = useGridRecovery<MongoValidatorReview, MongoValidatorReceipt>(session);
  return { keys, documents, validators };
}
export type WriteRecovery = ReturnType<typeof useWriteRecovery>;
