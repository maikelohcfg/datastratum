import type { KeyProfileEngine, ProfileCheck, ProfileFields } from "../../../packages/contracts/src/index";
import { engineLabels } from "./profiles";

export type ProfileNote = { title: string; message: string; tone: "info" | "pass" | "warn" | "error"; code?: string;
  action?: "profile" | "trust" | "credential" | "endpoint" | "database" | "identity" };
type Identity = { text: string; state: "unchecked" | "reported" | "limited" | "mismatch" };
const unchecked: Identity = { text: "Not checked", state: "unchecked" };
const limited: Identity = { text: "Configured only · INFO denied", state: "limited" };

export function checkedKeyIdentity(result: ProfileCheck | null, engine: KeyProfileEngine): Identity {
  if (result?.status !== "ok") return result?.message.startsWith("Configured engine mismatch.")
    ? { text: "Different engine reported", state: "mismatch" } : unchecked;
  const identity = result.keyIdentity;
  if (!identity || identity.engine !== engine) return unchecked;
  return identity.version === null ? limited : identity.version ? { text: engineLabels[engine] + " " + identity.version + " · reported", state: "reported" } : unchecked;
}
export function connectedKeyIdentity(label: string): Identity {
  const reported = /^(Redis|Valkey) (.+)$/.exec(label);
  if (!reported) return unchecked;
  return reported[2] === "(configured)" ? limited : { text: label + " · reported", state: "reported" };
}
export function keyAuthentication(username: string | null | undefined) {
  return username === "" ? { label: "Authentication", value: "No authentication" }
    : { label: "ACL user", value: username ?? "Unavailable" };
}
export function keyFailure(message: string, fields: ProfileFields): ProfileNote | undefined {
  if (!fields.key) return;
  const tone = "error" as const;
  if (message.startsWith("Configured engine mismatch.")) return { tone, title: "Server engine does not match", action: "endpoint",
    message: "The profile specifies " + engineLabels[fields.key.engine] + ". The server identified a different engine. The connection closed." };
  if (message.startsWith("SELECT permission denied (NOPERM).")) return { tone, title: "Database selection denied · NOPERM", action: "database",
    message: "The server denied SELECT " + fields.database + " for this ACL user. The connection closed." };
  if (message.startsWith("Logical database rejected (ERR).")) return { tone, title: "Database index rejected · ERR", action: "database",
    message: "This server rejected logical database " + fields.database + ". The connection closed. Choose a database configured on this server." };
  if (message.startsWith("TLS verification failed.")) return { tone, title: "TLS verification failed", action: "trust",
    message: "The certificate chain or database hostname could not be verified. The connection closed before authentication." };
  if (message.startsWith("The server requires ACL authentication (NOAUTH).")) return {
    tone, title: "Authentication required · NOAUTH", message: "Choose Password and enter an ACL credential for this server.", action: "profile"
  };
  const auth = /^ACL authentication rejected \((WRONGPASS|NOAUTH)\)\./.exec(message);
  if (auth) return { tone, title: "ACL authentication rejected · " + auth[1], action: "credential",
    message: "The server rejected this ACL user or credential. The connection closed." };
}
export function keyTestNote(result: ProfileCheck, fields: ProfileFields): ProfileNote {
  if (result.status !== "ok") return keyFailure(result.message, fields) ?? { tone: "error", title: "Connection test failed", message: result.message };
  const identity = checkedKeyIdentity(result, fields.key!.engine);
  if (identity.state === "unchecked") return { tone: "warn", title: "Server identity unavailable", message: "The native test did not confirm this profile’s configured engine." };
  return { tone: identity.state === "limited" ? "warn" : "pass", message: result.message, title: identity.state === "limited"
    ? "Test passed · Configured engine only" : "Test passed · " + engineLabels[fields.key!.engine] + " " + result.keyIdentity!.version };
}
