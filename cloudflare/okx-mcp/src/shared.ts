import type { OAuthHelpers } from "@cloudflare/workers-oauth-provider";

export const FRAME_SCHEMA = "okx.direct-transport.frame/v2";
/** Separate, strictly read-only CONTROL process-observation transport. */
export const CONTROL_ATTEST_FRAME_SCHEMA = "okx.control-attestor.frame/v1";
export const CONTROL_ATTEST_DEADLINE_MS = 2_500;
export const MCP_PROTOCOL_VERSION = "2025-06-18";
// Human-facing API release labels; exact deployed code is independently
// identified by RELEASE_SOURCE_TREE in diagnostics and installation readback.
export const MCP_SERVER_VERSION = "0.8.1";
// Model-visible Research action guidance and bounded schema-error recovery
// are versioned together with the public tool catalog. Keep this marker in
// sync with PUBLIC_TOOLS and its generated contract snapshot.
export const TOOL_CONTRACT_VERSION = "okx.mcp.tools/2026-12-02.537";
export const MAX_BODY_BYTES = 64 * 1024;
export const MAX_INFLIGHT = 8;
// Bounded admission: read-only requests wait, while mutation/status stays free.
export const MAX_READ_INFLIGHT = MAX_INFLIGHT - 1;
export const MAX_READ_WAITERS = 100;
export const READ_QUEUE_WAIT_MS = 15_000;
export const PONG_DEADLINE_MS = 2_000;
export const ACK_DEADLINE_MS = 2_000;
export const RESPONSE_DEADLINE_MS = 20_000;
// Research's captured graph evaluation uses its existing 80 s Work deadline.
// The outer response window includes the native 10 s write bound and room
// for request delivery under the existing ACK deadline.
export const CAPTURED_GRAPH_NATIVE_WORK_MS = 80_000;
export const CAPTURED_GRAPH_RESPONSE_DEADLINE_MS =
  CAPTURED_GRAPH_NATIVE_WORK_MS + 10_000 + ACK_DEADLINE_MS;
export const TOOL_TEXT_FALLBACK = "Structured result attached; use structuredContent for the typed payload.";
export const TOOL_TEXT_FALLBACK_MAX_BYTES = 96;
export const RUNTIME_NAME = "windows-primary";
// A clean native-v2 installation must never inherit the legacy "primary"
// Durable Object's account governance or historical financial namespace.
// Changing this name selects a distinct persisted object; it does not delete
// or migrate the previous one.
export const RUNTIME_OBJECT_NAME = "primary-clean-v2";
export const PUBLIC_ORIGIN = "https://okx-cloudflare-mcp.okx-794.workers.dev";

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

// Binding names and platform shapes come from Wrangler's generated
// Cloudflare.Env. Only values injected separately as secrets or OAuth
// middleware are declared here; never duplicate configured bindings.
export interface Env extends Cloudflare.Env {
  MCP_OWNER_SECRET: string;
  /** Optional independent Research bearer fingerprint; never a finance credential. */
  RESEARCH_RUNTIME_TOKEN_SHA256?: string;
  /** Optional dedicated CONTROL attestor bearer fingerprint. Never reuse either runtime credential. */
  CONTROL_ATTEST_TOKEN_SHA256?: string;
  /** Immutable source tree of this exact Worker deployment, set only by deploy CI. */
  RELEASE_SOURCE_TREE?: string;
  OAUTH_PROVIDER: OAuthHelpers;
}

// A deployment label, not independent attestation of Windows binaries.
// The deploy workflow sets this from its exact Git source tree.
export function workerReleaseSourceTree(env: Env): string | null {
  const tree = env.RELEASE_SOURCE_TREE;
  return typeof tree === "string" && /^[0-9a-f]{40}$/.test(tree) ? tree : null;
}

export type RuntimeProfile = "engine" | "research";
export function decodeRuntimeProfile(value:unknown):RuntimeProfile|null{
  return value==="engine"||value==="research"?value:null;
}

export interface SocketAttachment {
  runtimeId: string;
  runtimeProfile?: RuntimeProfile;
  sessionId: string;
  generation: number;
  hello: boolean;
  installationId?: string;
  sessionMode?: "finance" | "research_only";
  /** Derived from the authenticated bearer, never accepted from a hello frame. */
  credentialOwner?: "engine" | "research";
  /** Namespace asserted by the bearer-authenticated host, not key attestation. */
  hostScope?: string;
  agentPid?: number;
  agentBinarySha256?: string;
  agentIncarnation?: string;
  connectedAtMs: number;
  lastPongAtMs: number | null;
}

/** Hibernation attachment for the separate /attestor socket tag, never /runtime. */
export interface ControlAttestorAttachment {
  role: "control-attestor";
  /** SHA256 of the dedicated bearer at socket admission (never the bearer). */
  admittedCredentialFingerprint: string;
  sessionId: string;
  generation: number;
  hello: boolean;
  connectedAtMs: number;
}

export interface Pending {
  generation: number;
  resolve: (value: Json) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

export function jsonRpc(id: Json, result: Json): Response {
  return Response.json({ jsonrpc: "2.0", id, result });
}

export function jsonRpcError(id: Json, code: number, message: string): Response {
  return Response.json({ jsonrpc: "2.0", id, error: { code, message } });
}

export function toolResult(value: Json): Json {
  return {
    content: [{ type: "text", text: TOOL_TEXT_FALLBACK }],
    structuredContent: value,
  };
}

export function transportFailure(reason: string, retryable = true): Json {
  return {
    schema: "okx.direct-transport.result/v1",
    status: "FAILED",
    reason,
    retryable,
  };
}

export function requestId(): string {
  return `req_mcp_${crypto.randomUUID()}`;
}

export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function normalizeToken(
  value: unknown,
  min: number,
  max: number,
): string | null {
  if (typeof value !== "string") return null;
  const normalized = value.trim().toUpperCase();
  if (
    normalized.length < min ||
    normalized.length > max ||
    !/^[A-Z0-9_-]+$/.test(normalized)
  ) {
    return null;
  }
  return normalized;
}

export function normalizeCode(value: unknown, min = 2, max = 64): string | null {
  return normalizeToken(value, min, max);
}

export function normalizeInstrument(value: unknown): string | null {
  return normalizeToken(value, 3, 64);
}

export async function sha256Hex(value: string): Promise<string> {
  const bytes = new TextEncoder().encode(value);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function sameHex(left: string, right: string): boolean {
  if (left.length !== right.length) return false;
  let mismatch = 0;
  for (let i = 0; i < left.length; i += 1) {
    mismatch |= left.charCodeAt(i) ^ right.charCodeAt(i);
  }
  return mismatch === 0;
}

export async function runtimeStub(env: Env): Promise<ReturnType<Env["RUNTIME"]["get"]>> {
  const id = env.RUNTIME.idFromName(RUNTIME_OBJECT_NAME);
  return env.RUNTIME.get(id);
}

export async function runtimeFetch(env: Env, path: string, init?: RequestInit): Promise<Json> {
  const stub = await runtimeStub(env);
  const response = await stub.fetch(`https://runtime.internal${path}`, init);
  // JSON is a wire value, not an unchecked business DTO. Callers validate
  // its exact operation schema before assigning any success semantics.
  const parsed: unknown = await response.json();
  return parsed as Json;
}

export async function dispatchRuntime(
  env: Env,
  request: Record<string, unknown>,
): Promise<Json> {
  return runtimeFetch(env, "/dispatch", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(request),
  });
}
