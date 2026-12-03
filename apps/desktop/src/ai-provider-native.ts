import { invoke } from "./native";
import type { AiKeyStatus, AiModelEntry, AiProviderDraft, AiProviderKind, AiProviderSettings } from "../../../packages/contracts/src/index";

const kinds: AiProviderKind[] = ["openAiCompatible", "anthropic", "codex", "ollama"];
const keys: AiKeyStatus[] = ["notRequired", "optional", "missing", "stored", "session"];

function ensure(condition: unknown): asserts condition {
  if (!condition) throw new Error("The native reply does not match the AI provider settings.");
}

export const kindLabels: Record<AiProviderKind, string> = {
  openAiCompatible: "OpenAI-compatible", anthropic: "Anthropic", codex: "Codex app server", ollama: "Ollama",
};

/** Suggested endpoints. The user can change them; models are always listed from the provider. */
export const defaultEndpoints: Record<AiProviderKind, string> = {
  openAiCompatible: "https://api.openai.com/v1", anthropic: "https://api.anthropic.com", codex: "", ollama: "http://127.0.0.1:11434",
};

function checked(settings: AiProviderSettings) {
  ensure(settings && typeof settings.localOnly === "boolean" && Array.isArray(settings.providers));
  ensure(settings.codexPath === null || typeof settings.codexPath === "string");
  ensure(settings.codexRefusal === null || typeof settings.codexRefusal === "string");
  ensure(settings.providers.every(p => typeof p.id === "string" && p.id && kinds.includes(p.kind) && typeof p.label === "string" &&
    typeof p.endpoint === "string" && typeof p.model === "string" && typeof p.local === "boolean" &&
    typeof p.experimental === "boolean" && keys.includes(p.key) && typeof p.available === "boolean" && typeof p.status === "string"));
  ensure(new Set(settings.providers.map(p => p.id)).size === settings.providers.length);
  // A provider that leaves this device is never reported as available in local-only mode.
  ensure(!settings.localOnly || settings.providers.every(p => p.local || !p.available));
  return settings;
}

export async function listProviders() {
  return checked(await invoke<AiProviderSettings>("ai_providers_list"));
}
export async function saveProvider(draft: AiProviderDraft) {
  return checked(await invoke<AiProviderSettings>("ai_provider_save", { draft }));
}
export async function removeProvider(id: string) {
  return checked(await invoke<AiProviderSettings>("ai_provider_remove", { id }));
}
/** Opens the native credential sheet. The key never passes through the WebView. */
export async function enterKey(id: string) {
  return checked(await invoke<AiProviderSettings>("ai_provider_key", { id }));
}
export async function removeKey(id: string) {
  return checked(await invoke<AiProviderSettings>("ai_provider_key_remove", { id }));
}
/** Opens the native file dialog. The chosen path never comes from the WebView. */
export async function chooseCodex() {
  return checked(await invoke<AiProviderSettings>("ai_provider_codex_choose"));
}
export async function setLocalOnly(enabled: boolean) {
  return checked(await invoke<AiProviderSettings>("ai_providers_local_only", { enabled }));
}
export async function listModels(id: string) {
  const models = await invoke<AiModelEntry[]>("ai_provider_models", { id });
  ensure(Array.isArray(models) && models.every(m => typeof m.id === "string" && m.id &&
    (m.displayName === null || typeof m.displayName === "string") && typeof m.default === "boolean"));
  return models;
}
export function problem(error: unknown, fallback: string) {
  return typeof error === "string" ? error.slice(0, 512)
    : error instanceof Error && error.message.startsWith("The native reply") ? error.message : fallback;
}
