import type { AuthRequest } from "@cloudflare/workers-oauth-provider";
import {
  type Env,
  PUBLIC_ORIGIN,
  runtimeStub,
  sameHex,
  sha256Hex,
  TOOL_CONTRACT_VERSION,
  workerReleaseSourceTree,
} from "./shared.js";

const AUTH_CSRF_TTL_MS = 5 * 60 * 1000;
const AUTH_APPROVAL_TTL_MS = 2 * 60 * 1000;
// Authorization contains only one CSRF token and one owner credential. Keep
// this independent of the larger MCP JSON request budget.
const AUTH_FORM_MAX_BYTES = 8 * 1024;

type AuthorizationFormRead =
  | { status: "OK"; form: FormData }
  | { status: "TOO_LARGE" | "INVALID_FORM" };

async function readAuthorizationForm(request: Request): Promise<AuthorizationFormRead> {
  const contentType = request.headers.get("content-type") ?? "";
  if (!/^(?:application\/x-www-form-urlencoded|multipart\/form-data)(?:;|$)/i.test(contentType)) {
    return { status: "INVALID_FORM" };
  }
  const reader = request.body?.getReader();
  if (!reader) return { status: "INVALID_FORM" };
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > AUTH_FORM_MAX_BYTES) {
        await reader.cancel().catch(() => undefined);
        return { status: "TOO_LARGE" };
      }
      chunks.push(value);
    }
  } catch {
    return { status: "INVALID_FORM" };
  } finally {
    reader.releaseLock();
  }
  const bounded = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    bounded.set(chunk, offset);
    offset += chunk.byteLength;
  }
  try {
    return {
      status: "OK",
      form: await new Response(bounded, { headers: { "content-type": contentType } }).formData(),
    };
  } catch {
    return { status: "INVALID_FORM" };
  }
}

async function hmacSha256Hex(secret: string, value: string): Promise<string> {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const signature = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(value));
  return [...new Uint8Array(signature)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

function authorizationRequestUrl(url: URL): URL {
  const clean = new URL(url.toString());
  clean.searchParams.delete("approval");
  clean.hash = "";
  return clean;
}

function canonicalAuthorizationBinding(url: URL): string {
  const canonical = authorizationRequestUrl(url);
  canonical.searchParams.sort();
  return `${canonical.origin}${canonical.pathname}?${canonical.searchParams.toString()}`;
}

function authorizationTokenMessage(kind: "csrf" | "approval", url: URL, expiresAtMs: number): string {
  return [
    `okx.oauth.${kind}/v1`,
    String(expiresAtMs),
    canonicalAuthorizationBinding(url),
  ].join("\n");
}

async function issueAuthorizationToken(
  env: Env,
  kind: "csrf" | "approval",
  url: URL,
  ttlMs: number,
): Promise<string> {
  const expiresAtMs = Date.now() + ttlMs;
  const signature = await hmacSha256Hex(
    env.MCP_OWNER_SECRET,
    authorizationTokenMessage(kind, url, expiresAtMs),
  );
  return `${expiresAtMs}.${signature}`;
}

async function verifyAuthorizationToken(
  env: Env,
  kind: "csrf" | "approval",
  url: URL,
  token: string,
  ttlMs: number,
): Promise<boolean> {
  const separator = token.indexOf(".");
  if (separator <= 0) return false;
  const expiresText = token.slice(0, separator);
  const suppliedSignature = token.slice(separator + 1);
  if (!/^\d{13}$/.test(expiresText) || !/^[0-9a-f]{64}$/.test(suppliedSignature)) return false;

  const expiresAtMs = Number(expiresText);
  const now = Date.now();
  if (!Number.isSafeInteger(expiresAtMs) || expiresAtMs < now || expiresAtMs - now > ttlMs) {
    return false;
  }

  const expectedSignature = await hmacSha256Hex(
    env.MCP_OWNER_SECRET,
    authorizationTokenMessage(kind, url, expiresAtMs),
  );
  return sameHex(suppliedSignature, expectedSignature);
}

async function issueAuthorizationCsrf(env: Env, url: URL): Promise<string> {
  return issueAuthorizationToken(env, "csrf", url, AUTH_CSRF_TTL_MS);
}

async function verifyAuthorizationCsrf(env: Env, url: URL, token: string): Promise<boolean> {
  return verifyAuthorizationToken(env, "csrf", url, token, AUTH_CSRF_TTL_MS);
}

async function issueAuthorizationApproval(env: Env, url: URL): Promise<string> {
  return issueAuthorizationToken(env, "approval", url, AUTH_APPROVAL_TTL_MS);
}

async function verifyAuthorizationApproval(env: Env, url: URL, token: string): Promise<boolean> {
  return verifyAuthorizationToken(env, "approval", url, token, AUTH_APPROVAL_TTL_MS);
}

async function completeOwnerAuthorization(env: Env, authRequest: AuthRequest): Promise<Response> {
  const { redirectTo } = await env.OAUTH_PROVIDER.completeAuthorization({
    request: authRequest,
    userId: "okx-owner",
    metadata: {},
    scope: authRequest.scope,
    props: { user: "okx-owner" },
    revokeExistingGrants: false,
  });
  return Response.redirect(redirectTo, 302);
}

export const defaultHandler = {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);

    if (url.pathname === "/health") {
      return Response.json({
        status: "ok",
        service: "okx-cloudflare-mcp",
        tool_contract_version: TOOL_CONTRACT_VERSION,
        release_source_tree: workerReleaseSourceTree(env),
      });
    }

    if(((url.pathname==="/installation/initialize"||url.pathname==="/account-governance/campaign-limit")&&request.method==="POST")||((url.pathname==="/installation/inspect")&&request.method==="GET")){
      const supplied=request.headers.get("authorization");
      if(!supplied?.startsWith("Bearer ")||!sameHex(await sha256Hex(supplied.slice(7)),await sha256Hex(env.MCP_OWNER_SECRET)))return new Response("unauthorized",{status:401});
      const stub=await runtimeStub(env);return stub.fetch(request);
    }
    if (url.pathname === "/runtime" || url.pathname === "/attestor") {
      // Only upgrade requests reach this public path. The Durable Object
      // separately verifies the dedicated bearer before accepting a socket.
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return new Response("websocket required", { status: 426 });
      }
      if (url.pathname === "/attestor") {
        // Reject missing, revoked and cross-owner credentials before billing
        // a Durable Object invocation. The DO independently checks again.
        const hash = env.CONTROL_ATTEST_TOKEN_SHA256;
        if (typeof hash !== "string" || !/^[0-9a-f]{64}$/.test(hash) ||
            hash === env.RUNTIME_TOKEN_SHA256 || hash === env.RESEARCH_RUNTIME_TOKEN_SHA256)
          return new Response("attestor disabled", {status: 503});
        const authorization = request.headers.get("authorization") ?? "";
        if (!authorization.startsWith("Bearer ") || authorization.length > 512 ||
            !sameHex(hash, await sha256Hex(authorization.slice(7))))
          return new Response("unauthorized", {status: 401});
      }
      const stub = await runtimeStub(env);
      return stub.fetch(request);
    }

    if (url.pathname !== "/authorize") {
      return new Response("not found", { status: 404 });
    }

    const oauthUrl = authorizationRequestUrl(url);
    let authRequest: AuthRequest;
    try {
      authRequest = await env.OAUTH_PROVIDER.parseAuthRequest(new Request(oauthUrl.toString()));
    } catch {
      return new Response("invalid authorization request", { status: 400 });
    }

    if (request.method === "POST") {
      const wantsJson = request.headers.get("accept")?.includes("application/json") ?? false;
      const parsed = await readAuthorizationForm(request);
      if (parsed.status !== "OK") {
        const tooLarge = parsed.status === "TOO_LARGE";
        const status = tooLarge ? 413 : 400;
        if (wantsJson) {
          return Response.json({ status: "FAILED", reason: tooLarge ? "AUTHORIZATION_FORM_TOO_LARGE" : "INVALID_AUTHORIZATION_FORM" },
            { status, headers: { "cache-control": "no-store" } });
        }
        return new Response(tooLarge ? "authorization form too large" : "invalid authorization form",
          { status, headers: { "cache-control": "no-store" } });
      }
      const form = parsed.form;
      const csrf = String(form.get("csrf") ?? "");
      if (!(await verifyAuthorizationCsrf(env, oauthUrl, csrf))) {
        if (wantsJson) {
          return Response.json(
            { status: "FAILED", reason: "INVALID_CSRF" },
            { status: 400, headers: { "cache-control": "no-store" } },
          );
        }
        return new Response("invalid authorization csrf", {
          status: 400,
          headers: { "cache-control": "no-store" },
        });
      }

      const supplied = String(form.get("secret") ?? "");
      const [suppliedHash, expectedHash] = await Promise.all([
        sha256Hex(supplied),
        sha256Hex(env.MCP_OWNER_SECRET),
      ]);
      if (!sameHex(suppliedHash, expectedHash)) {
        if (wantsJson) {
          return Response.json(
            { status: "FAILED", reason: "INVALID_OWNER_SECRET" },
            { headers: { "cache-control": "no-store" } },
          );
        }
        return authorizationPage(oauthUrl, authRequest, true, env);
      }

      const approval = await issueAuthorizationApproval(env, oauthUrl);
      const continueUrl = new URL(oauthUrl.toString());
      continueUrl.searchParams.set("approval", approval);
      if (wantsJson) {
        return Response.json(
          { status: "PASS", continue_url: continueUrl.pathname + continueUrl.search },
          { headers: { "cache-control": "no-store" } },
        );
      }
      return Response.redirect(continueUrl.toString(), 303);
    }

    if (request.method === "GET") {
      const approval = url.searchParams.get("approval");
      if (approval !== null) {
        if (!(await verifyAuthorizationApproval(env, oauthUrl, approval))) {
          return new Response("invalid or expired authorization approval", {
            status: 400,
            headers: { "cache-control": "no-store" },
          });
        }
        return completeOwnerAuthorization(env, authRequest);
      }
      return authorizationPage(oauthUrl, authRequest, false, env);
    }
    return new Response("method not allowed", { status: 405 });
  },
};

async function authorizationPage(url: URL, authRequest: AuthRequest, invalid: boolean, env: Env): Promise<Response> {
  const action = escapeHtml(url.pathname + url.search);
  const csrf = escapeHtml(await issueAuthorizationCsrf(env, url));
  const scopes = authRequest.scope.join(" ");
  const scriptNonce = crypto.randomUUID().replaceAll("-", "");
  const body = `<!doctype html>
<meta charset="utf-8">
<title>Authorize OKX MCP</title>
<h1>Authorize OKX Cloudflare MCP</h1>
<p>Client requests access to the Windows OKX read transport.</p>
<p>Requested scope: <code>${escapeHtml(scopes)}</code></p>
<p>The owner secret is sent only in an HTTPS POST body. OAuth completion then continues with a short-lived signed GET approval, matching the proven ChatGPT flow.</p>
${invalid ? '<p id="auth-status">Invalid owner secret.</p>' : '<p id="auth-status" aria-live="polite"></p>'}
<form id="owner-auth" method="post" action="${action}">
<input type="hidden" name="csrf" value="${csrf}">
<label>Owner secret <input type="password" name="secret" autocomplete="current-password" required></label>
<button id="authorize-button" type="submit">Authorize</button>
</form>
<script nonce="${scriptNonce}">
(() => {
  const form = document.getElementById("owner-auth");
  const button = document.getElementById("authorize-button");
  const status = document.getElementById("auth-status");
  if (!(form instanceof HTMLFormElement) || !(button instanceof HTMLButtonElement) || !(status instanceof HTMLElement)) return;

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    button.disabled = true;
    status.textContent = "Authorizing…";
    try {
      const response = await fetch(form.action, {
        method: "POST",
        body: new FormData(form),
        headers: { "accept": "application/json" },
        credentials: "same-origin",
        cache: "no-store",
      });
      const result = await response.json();
      if (response.ok && result?.status === "PASS" && typeof result.continue_url === "string") {
        const link = document.createElement("a");
        link.href = result.continue_url;
        link.textContent = "Authorize and continue";
        status.replaceChildren(link);
        link.click();
        return;
      }
      status.textContent = result?.reason === "INVALID_OWNER_SECRET"
        ? "Invalid owner secret."
        : "Authorization request failed. Try again.";
    } catch {
      status.textContent = "Embedded authorization transport failed; retrying with browser navigation…";
      HTMLFormElement.prototype.submit.call(form);
      return;
    } finally {
      button.disabled = false;
    }
  });
})();
</script>`;
  return new Response(body, {
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      "content-security-policy": `default-src 'none'; script-src 'nonce-${scriptNonce}'; connect-src 'self'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'`,
    },
  });
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (char) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  })[char] ?? char);
}
