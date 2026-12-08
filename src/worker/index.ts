import { fromGitHub, type GitHubPayload, type Ingress } from "./events.ts";
import { describeGitHub, fromPush, GITHUB_DELIVERY_HEADER, GITHUB_EVENT_HEADER, GITHUB_SIGNATURE_HEADER, githubSignature, pushedAt } from "./github.ts";
import { verifySignature } from "../shared/signature.ts";
import { deliveryId, describe, error, type Fields, info, refuse, warn } from "./log.ts";
import { bearerMatches, unset } from "./realtime.ts";
import { ownerRelay } from "./relay.ts";
import { buildOf, fetchBuild } from "./build.ts";
import { codeShaped, credentialShaped } from "./hosts.ts";
import { linear, type LinearEnv } from "./linear/ingress.ts";
import { appToken, HANDED_LEFT_MS } from "./linear/token.ts";
import { installed, shortcut, type ShortcutEnv } from "./shortcut/ingress.ts";
import { stateMap } from "./shortcut/events.ts";
import { type Answer, APP_SECRETS, type AppKey, appRecord, type GitHubApp, forHosts, installationToken, isPurpose, serves } from "./mint.ts";

export { Relay } from "./relay.ts";

export interface Env extends LinearEnv, ShortcutEnv, GitHubApp {
  // The bearer secret `tolkster listen` connects with, and `tolkster` records its state with.
  REALTIME_SECRET: string;
  // The GitHub App's webhook secret.
  GITHUB_WEBHOOK_SECRET: string;
  // The owner's Claude token (`claude setup-token`), handed to worker hosts at /token. The
  // GitHub App's key and ID (`GitHubApp`) mint every host's GitHub tokens there.
  CLAUDE_TOKEN?: string;
  // The repo, `owner/name`, whose CI keeps the builds of `tolkster` that /build serves.
  BUILD_REPO?: string;
}

export default {
  // Every request ends in one `request` line: its route, status and duration, and what
  // the handler added to `trail` on the way: why it was refused, the delivery, session
  // or PR, and what was decided. Work done after the response, in `waitUntil`, logs its
  // own lines.
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const started = Date.now();
    const url = new URL(request.url);
    const route = ROUTES.has(url.pathname) ? url.pathname : url.pathname.startsWith("/build/") ? "/build" : "other";
    const trail: Fields = {};
    let response: Response;
    try {
      response = await handle(request, url, env, ctx, trail);
    } catch (thrown) {
      error("request", { route, method: request.method, status: 500, durationMs: Date.now() - started, ...trail, error: describe(thrown) });
      throw thrown;
    }
    const { status } = response;
    const level = status >= 500 ? error : status >= 400 && route !== "other" ? warn : info;
    level("request", { route, method: request.method, status, durationMs: Date.now() - started, ...trail });
    return response;
  },
} satisfies ExportedHandler<Env>;

// Anything else is logged as "other": scanners' paths say nothing useful.
const ROUTES = new Set(["/enrol", "/oauth/callback", "/oauth/shortcut/callback", "/realtime", "/state", "/token", "/webhooks/github", "/webhooks/linear", "/webhooks/shortcut"]);

const RELAY_ROUTES = new Set(["/enrol", "/oauth/shortcut/callback", "/realtime", "/state", "/webhooks/github", "/webhooks/shortcut"]);

async function handle(request: Request, url: URL, env: Env, ctx: ExecutionContext, trail: Fields): Promise<Response> {
  // Where Linear sends the browser after an admin approves the install. Tolkster
  // never uses the code: its tokens come from client credentials.
  if (url.pathname === "/oauth/callback") return new Response("The agent is installed. You can close this tab.");
  // The Relay is named after the owner: with no owner set, these would write to another one.
  if (!env.OWNER_USER_ID && RELAY_ROUTES.has(url.pathname)) {
    trail.reason = "not_configured";
    return unset("OWNER_USER_ID");
  }
  if (url.pathname === "/realtime") return connect(request, env, trail);
  if (url.pathname === "/state") return state(request, env, trail);
  if (url.pathname === "/token") return token(request, env, trail);
  if (url.pathname === "/enrol") return enrol(request, env, trail);
  if (url.pathname.startsWith("/build/")) return build(request, url, env, trail);
  if (url.pathname === "/webhooks/github") return github(request, env, trail);
  if (url.pathname === "/webhooks/linear") return linear(request, env, ctx, trail);
  if (url.pathname === "/webhooks/shortcut") return shortcut(request, env, ctx, trail);
  if (url.pathname === "/oauth/shortcut/callback") return installed(request, url, env, trail);
  return new Response("Not found", { status: 404 });
}

// The GitHub App's webhook: each delivery becomes the machines' events (events.ts,
// `fromGitHub`), mapped to their issues by the intake, before it is answered. GitHub
// redelivers only on request, so one the Durable Object fails is answered with an error,
// which GitHub's log shows, and the machines read the PR again at their deadlines
// (docs/state-machine.md, Events).
async function github(request: Request, env: Env, trail: Fields): Promise<Response> {
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  // Unset, there is no secret to check against: refuse everything, as for Linear.
  if (!env.GITHUB_WEBHOOK_SECRET) return refuse(trail, 503, "not_configured", "Not configured");
  const rawBody = await request.text();
  if (!(await verifySignature(rawBody, githubSignature(request.headers.get(GITHUB_SIGNATURE_HEADER)), env.GITHUB_WEBHOOK_SECRET))) {
    return refuse(trail, 401, "bad_signature", "Bad signature");
  }
  const delivery = request.headers.get(GITHUB_DELIVERY_HEADER) ?? "";
  trail.deliveryId = deliveryId(delivery);
  let payload: GitHubPayload;
  try {
    payload = JSON.parse(rawBody);
  } catch {
    return refuse(trail, 400, "malformed", "Malformed body");
  }
  if (payload === null || typeof payload !== "object") return refuse(trail, 400, "malformed", "Malformed body");
  const githubEvent = request.headers.get(GITHUB_EVENT_HEADER) ?? "";
  // A public app's installation by anyone else delivers here too, signed all the same. With no
  // owner to serve, refuse everything, so GitHub's delivery log shows it.
  if (!env.GITHUB_OWNERS?.trim()) return refuse(trail, 503, "not_configured", "Not configured");
  const fullName = payload.repository?.full_name;
  if (typeof fullName !== "string" || !serves(env, fullName.split("/")[0])) {
    trail.reason = "other_owner";
    return new Response(null, { status: 200 });
  }
  // IDs only, so a missed change can be checked against whether the webhook came.
  Object.assign(trail, describeGitHub(githubEvent, payload));
  const events: Ingress[] = fromGitHub(githubEvent, payload, delivery);
  const push = fromPush(githubEvent, payload);
  trail.events = events.length;
  if (events.length === 0 && push === null) return new Response(null, { status: 200 });
  try {
    await ownerRelay(env).github(events, push, pushedAt(payload));
  } catch (thrown) {
    error("relay_failed", { deliveryId: deliveryId(delivery), error: describe(thrown) });
    return refuse(trail, 503, "relay_failed", "Relay unavailable");
  }
  return new Response(null, { status: 200 });
}

// The workstation's `tolkster listen`, opening its WebSocket to the owner's relay. A worker
// host's credential never opens one.
async function connect(request: Request, env: Env, trail: Fields): Promise<Response> {
  const caller = await callerOf(request, env, trail);
  if (caller instanceof Response) return caller;
  if (caller !== null) return refuse(trail, 401, "unauthorized", "Unauthorized");
  if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") return refuse(trail, 426, "not_websocket", "Expected a WebSocket");
  return ownerRelay(env).fetch(request);
}

// Tolkster's own state: `tolkster` reads and records what it did, with the realtime
// secret or a worker host's credential, which the relay checks. The body is checked field by
// field in state.ts, which also says what of it the request's log line keeps.
async function state(request: Request, env: Env, trail: Fields): Promise<Response> {
  const caller = await callerOf(request, env, trail);
  if (caller instanceof Response) return caller;
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  const text = await request.text();
  trail.bytes = text.length;
  if (text.length > MAX_STATE_BODY) return refuse(trail, 413, "too_large", "Too large");
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    return refuse(trail, 400, "malformed", "Malformed body");
  }
  const outcome = await ownerRelay(env).state(body, caller);
  Object.assign(trail, outcome.log);
  return new Response(outcome.body, { status: outcome.status, headers: { "Content-Type": "application/json" } });
}

// A read of every session an exit's start plans from fits well inside this.
const MAX_STATE_BODY = 512 * 1024;

// Who a request to /realtime, /state or /token is from: null for the owner, carrying the
// realtime secret, else a bearer shaped as a worker host's credential, for the relay to
// check, or the refusal of a request with neither, before it reaches the relay. Unset, there is no secret to check
// against: refuse everything, like the webhook.
async function callerOf(request: Request, env: Env, trail: Fields): Promise<string | null | Response> {
  if (!env.REALTIME_SECRET) {
    trail.reason = "not_configured";
    return unset("REALTIME_SECRET");
  }
  const header = request.headers.get("Authorization");
  if (await bearerMatches(header, env.REALTIME_SECRET)) return null;
  const bearer = header?.startsWith("Bearer ") ? header.slice("Bearer ".length) : "";
  return credentialShaped(bearer) ? bearer : refuse(trail, 401, "unauthorized", "Unauthorized");
}

// What a host trades its credential for, by POST /token's `for`: the Linear app token the
// Worker acts with, never `rejected`, the one the host last had, or the owner's Claude token;
// a GitHub App token for one `repo` and `purpose` (mint.ts), or the app's own record;
// the Shortcut install's access token, with its workspace's slug and the agent's member ID,
// which only the Worker holds, so the owner's machine asks for it too;
// and which of the secrets it hands out the Worker lacks (`missing`). The owner's machine,
// with the realtime secret, holds its own Linear and Claude credentials, so it may ask for
// the rest alone. Tokens go in the body alone, never in the log line.
async function token(request: Request, env: Env, trail: Fields): Promise<Response> {
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  const caller = await callerOf(request, env, trail);
  if (caller instanceof Response) return caller;
  let ask: { for?: unknown; rejected?: unknown; repo?: unknown; purpose?: unknown };
  try {
    ask = (JSON.parse(await request.text()) as typeof ask | null) ?? {};
  } catch {
    return refuse(trail, 400, "malformed", "Malformed body");
  }
  const kind = ask.for;
  if (typeof kind !== "string" || (!Object.hasOwn(NEEDS, kind) && kind !== "shortcut")) return refuse(trail, 400, "unknown_for", "Unknown token");
  trail.for = kind;
  if (caller !== null) {
    const host = await ownerRelay(env).host(caller);
    if (host === null) return refuse(trail, 401, "unauthorized", "Unauthorized");
    trail.host = host;
  } else if (kind === "linear" || kind === "claude") {
    return refuse(trail, 403, "owner", "Hosts only");
  }
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });
  const missing = [...new Set(Object.values(NEEDS).flat())].filter((name) => !env[name]);
  if (kind === "missing") return json({ missing });
  // Shortcut is optional, so its secrets are never `missing`: unset, it isn't installed.
  if (kind === "shortcut") {
    const tokens = env.SHORTCUT_CLIENT_ID && env.SHORTCUT_CLIENT_SECRET ? await ownerRelay(env).shortcutToken() : null;
    if (tokens === null) return refuse(trail, 409, "not_installed", "Shortcut isn't installed");
    // The owner's member ID and the states' roles too, so `tolkster` checks a session's owner and
    // moves a story by the one mapping, never a copy of its own.
    const states = Object.fromEntries(stateMap(env.SHORTCUT_STATES));
    return json({ token: tokens.access_token, expiresAt: tokens.access_token_expires_at, slug: tokens.workspace2_slug, memberId: tokens.permission_id, ownerMemberId: env.SHORTCUT_OWNER_MEMBER_ID ?? null, states });
  }
  const lacking = NEEDS[kind as keyof typeof NEEDS].filter((name) => !env[name]);
  if (lacking.length > 0) {
    trail.reason = "not_configured";
    return json({ missing: lacking }, 503);
  }
  if (kind === "claude") return json({ token: env.CLAUDE_TOKEN });
  if (kind === "linear") return json(await appToken(env, HANDED_LEFT_MS, typeof ask.rejected === "string" ? ask.rejected : null));
  const app = env as AppKey;
  if (kind === "githubApp") return answered(trail, await appRecord(app, Date.now()), json);
  if (!isPurpose(ask.purpose)) return refuse(trail, 400, "purpose", "Unknown purpose");
  trail.purpose = ask.purpose;
  if (caller !== null && !forHosts(ask.purpose)) return refuse(trail, 403, "listen_only", "Not for hosts");
  return answered(trail, await installationToken(app, typeof ask.repo === "string" ? ask.repo : "", ask.purpose, Date.now()), json);
}

// A new host's `tolkster host join`, trading the enrolment code `host add` minted for its
// credential and settings (hosts.ts). The code is the only authority, so nothing else is
// asked of the caller; a code unknown, used or expired gets the same 404. Neither the code
// nor what it opens reaches the log line.
async function enrol(request: Request, env: Env, trail: Fields): Promise<Response> {
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  let code: unknown;
  try {
    code = (JSON.parse(await request.text()) as { code?: unknown } | null)?.code;
  } catch {
    return refuse(trail, 400, "malformed", "Malformed body");
  }
  const traded = codeShaped(code) ? await ownerRelay(env).enrol(code) : null;
  if (traded === null) return refuse(trail, 404, "unknown_code", "Unknown code");
  trail.host = traded.host;
  return new Response(JSON.stringify({ ...traded, config: JSON.parse(traded.config) }), { headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });
}

// A download of the prebuilt `tolkster` for a target and commit (build.ts), by a host's
// credential, by an enrolment code not yet traded (a new host has no credential until `host
// join`, which needs this build), or by the realtime secret, which is how a `listen` that
// doesn't build from source takes a new build. No secret, credential or code reaches the log line.
async function build(request: Request, url: URL, env: Env, trail: Fields): Promise<Response> {
  if (request.method !== "GET") return refuse(trail, 405, "method", "Method not allowed");
  const wanted = buildOf(url.pathname);
  if (wanted === null) return refuse(trail, 404, "unknown_build", "Not found");
  const header = request.headers.get("Authorization");
  const bearer = header?.startsWith("Bearer ") ? header.slice("Bearer ".length) : "";
  const owner = Boolean(env.REALTIME_SECRET) && (await bearerMatches(header, env.REALTIME_SECRET));
  const host = owner ? "" : credentialShaped(bearer) ? await ownerRelay(env).host(bearer) : codeShaped(bearer) && (await ownerRelay(env).enrolled(bearer)) ? "" : null;
  if (host === null) return refuse(trail, 401, "unauthorized", "Unauthorized");
  Object.assign(trail, wanted, owner ? { owner } : host === "" ? { enrolling: true } : { host });
  const json = (body: unknown, status: number) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } });
  const lacking = [...APP_SECRETS, "BUILD_REPO" as const].filter((name) => !env[name]);
  if (lacking.length > 0) {
    trail.reason = "not_configured";
    return json({ missing: lacking }, 503);
  }
  const built = await fetchBuild(env as AppKey, env.BUILD_REPO!, wanted.target, wanted.commit, Date.now());
  if ("tarball" in built) return new Response(built.tarball, { headers: { "Content-Type": "application/gzip", "Cache-Control": "no-store" } });
  return answered(trail, built, json);
}

// The secrets each kind of token needs: one unset answers 503 naming it.
const NEEDS = {
  linear: ["LINEAR_CLIENT_ID", "LINEAR_CLIENT_SECRET"],
  claude: ["CLAUDE_TOKEN"],
  github: APP_SECRETS,
  githubApp: APP_SECRETS,
  missing: [],
} as const satisfies Record<string, readonly (keyof Env)[]>;

function answered(trail: Fields, answer: Answer, json: (body: unknown, status: number) => Response): Response {
  if (answer.reason) trail.reason = answer.reason;
  return json(answer.body, answer.status);
}
