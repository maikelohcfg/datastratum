// An assistant revoke is carried out even when it comes from a window's replaced page, so
// it answers nothing. The page then reads the new state through its ordinary command,
// which the page gate checks. The two outcomes stay apart: an error from the revoke means
// the revoke itself failed; an error from the read after it does not.

/** The revoke was carried out, but the state read after it failed. */
export class RevokedUnread extends Error {
  constructor() {
    super("The revoke was carried out, but the list could not be refreshed. Refresh to see the current state.");
  }
}
export const REVOKED = "The revoke was carried out.";

export async function revokeThenRead<T>(revoke: () => Promise<unknown>, read: () => Promise<T>): Promise<T> {
  await revoke();
  try {
    return await read();
  } catch {
    throw new RevokedUnread();
  }
}

/** Some of several revokes failed; the others were carried out. No state was read after them,
 *  and a failed revoke may still have ended part of what it revoked. */
export class RevokesFailed extends Error {
  constructor(readonly failed: number, readonly total: number, message: string) {
    super(message);
  }
}

// Several revokes for one decision: one that fails does not stop the others.
export async function revokeAllThenRead<T>(revokes: (() => Promise<unknown>)[], read: () => Promise<T>,
  failure: (failed: number, total: number) => string): Promise<T> {
  let failed = 0;
  for (const revoke of revokes) {
    try { await revoke(); } catch { failed++; }
  }
  if (failed) throw new RevokesFailed(failed, revokes.length, failure(failed, revokes.length));
  return revokeThenRead(async () => {}, read);
}
