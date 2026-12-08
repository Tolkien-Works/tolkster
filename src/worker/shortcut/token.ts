import { ShortcutOAuth, ShortcutOAuthError, ShortcutV4Client, type ShortcutOAuthTokens } from "@shortcut/client/v4";
import { describe, error, info } from "../log.ts";

// The Shortcut agent app's install: its OAuth tokens, for the one workspace it is installed
// in, kept by the relay (relay.ts) under TOKENS, so the Worker, `listen` and each worker host
// act on one refresh token. Only the relay refreshes it, one refresh at a time, and keeps
// whatever refresh token the answer carries: if Shortcut rotates them, the old one is spent.
//
// The tokens never reach a log line or an error. What a refusal says is this file's own text,
// never Shortcut's.

export interface ShortcutApp {
  SHORTCUT_CLIENT_ID?: string;
  SHORTCUT_CLIENT_SECRET?: string;
}

export const TOKENS = "shortcut:tokens";

// What is kept of a token answer: the agent's member ID (`permission_id`) and its workspace
// with the tokens.
export type Kept = Pick<ShortcutOAuthTokens, "access_token" | "refresh_token" | "access_token_expires_at" | "permission_id" | "workspace2_id" | "workspace2_slug">;

export function kept(tokens: ShortcutOAuthTokens): Kept {
  const { access_token, refresh_token, access_token_expires_at, permission_id, workspace2_id, workspace2_slug } = tokens;
  return { access_token, refresh_token, access_token_expires_at, permission_id, workspace2_id, workspace2_slug };
}

// What an install's tokens must hold to be kept.
export function isKept(value: unknown): value is Kept {
  const t = value as Partial<Kept> | null;
  return typeof t?.access_token === "string" && typeof t.refresh_token === "string" && typeof t.access_token_expires_at === "string" && typeof t.permission_id === "string" && typeof t.workspace2_id === "string" && typeof t.workspace2_slug === "string";
}

// A token is refreshed this long before it expires, so one handed out stays usable for a call.
export const REFRESH_BEFORE_MS = 10 * 60 * 1000;

// The longest authorization code the install takes. Shortcut's is an encrypted blob, past 800
// characters in practice: the bound only keeps junk out of the exchange.
export const CODE_MAX = 4096;

export function oauth(env: ShortcutApp, redirectUri?: string): ShortcutOAuth {
  return new ShortcutOAuth({ clientId: env.SHORTCUT_CLIENT_ID ?? "", clientSecret: env.SHORTCUT_CLIENT_SECRET ?? "", ...(redirectUri ? { redirectUri } : {}) });
}

type Storage = { get<T>(key: string): Promise<T | undefined>; put<T>(key: string, value: T): Promise<void> };

// The install's tokens, refreshed first when the access token is near its expiry: null when
// there is no install, or Shortcut refused the refresh token, which only a new install
// mends. A refresh that fails otherwise throws, and the tokens kept are left as they were.
export async function freshTokens(storage: Storage, nowMs: number, refresh: (refreshToken: Kept) => Promise<ShortcutOAuthTokens>): Promise<Kept | null> {
  const held = await storage.get<unknown>(TOKENS);
  if (!isKept(held)) return null;
  const expires = Date.parse(held.access_token_expires_at);
  if (!Number.isNaN(expires) && expires - nowMs > REFRESH_BEFORE_MS) return held;
  let answer: ShortcutOAuthTokens;
  try {
    answer = await refresh(held);
  } catch (thrown) {
    if (thrown instanceof ShortcutOAuthError && (thrown.status === 400 || thrown.status === 401)) {
      error("shortcut_refresh_refused", { status: thrown.status, workspaceId: held.workspace2_id });
      return null;
    }
    throw thrown;
  }
  // The workspace and member the refresh may leave out are the install's.
  const next = kept({ ...held, ...answer });
  await storage.put(TOKENS, next);
  info("shortcut_refreshed", { workspaceId: next.workspace2_id, rotated: next.refresh_token !== held.refresh_token });
  return next;
}

// Whether a session's activities hold this post: one under its idempotency key, or one in
// `turn` of the same type and body, for a listing that doesn't echo the key: a phrase said in
// another turn, or in none the listing names, is no replay.
export function holdsPost(activities: unknown[], key: string, turn: number, type: string, body: string): boolean {
  return activities.some((a) => {
    const activity = a as { idempotency_key?: unknown; turn?: unknown; content?: { type?: unknown; body?: unknown } } | null;
    return activity?.idempotency_key === key || (activity?.turn === turn && activity.content?.type === type && activity.content.body === body);
  });
}

const PAGE = 100;
const PAGES = 20;

// Whether Shortcut holds the post, read from the session's activities, oldest first and a page
// after the last one's sequence. Unread (it throws) is not held.
async function holds(client: ShortcutV4Client, path: string, key: string, turn: number, type: string, body: string): Promise<boolean> {
  let after = 0;
  for (let i = 0; i < PAGES; i++) {
    const answer = (await client.request({ path: `${path}?after=${after}&limit=${PAGE}`, method: "GET", secure: true, format: "json" } as never)) as { entities?: unknown; data?: unknown } | null;
    const page = answer?.entities ?? answer?.data;
    if (!Array.isArray(page)) return false;
    if (holdsPost(page, key, turn, type, body)) return true;
    const newest = Math.max(after, ...page.map((a) => (typeof (a as { sequence?: unknown } | null)?.sequence === "number" ? (a as { sequence: number }).sequence : 0)));
    if (page.length < PAGE || newest <= after) return false;
    after = newest;
  }
  return false;
}

// An activity on a session, in the turn it answers. `key` makes a retry post nothing more, and
// Shortcut refuses a key it has with 409: but a 409 is also what a closed turn answers, so it
// counts as posted only when the session's activities hold the post. A response closes the
// turn, so `lasting` posts a thought that stays, for a notice an answer follows. Whether it
// was posted; never throws.
export async function postActivity(tokens: Kept, sessionId: string, turn: number, key: string, type: "thought" | "response", body: string, lasting = false): Promise<boolean> {
  const client = new ShortcutV4Client({ token: tokens.access_token, timeoutMs: 8000 });
  const path = `/api/v4/${encodeURIComponent(tokens.workspace2_slug)}/agent-sessions/${encodeURIComponent(sessionId)}/activities`;
  const content = { type, body };
  try {
    await client.request({ path, method: "POST", body: { idempotency_key: key, turn, content, ...(type === "thought" && !lasting ? { ephemeral: true } : {}) }, type: "application/json" as never, secure: true, format: "json" });
    return true;
  } catch (thrown) {
    const status = (thrown as { status?: unknown } | null)?.status;
    if (status === 409) {
      try {
        if (await holds(client, path, key, turn, type, body)) return true;
      } catch (read) {
        error("shortcut_activity_unread", { sessionId, error: describe(read) });
        return false;
      }
    }
    error("shortcut_activity_failed", { sessionId, status: typeof status === "number" ? status : null, error: typeof status === "number" ? null : describe(thrown) });
    return false;
  }
}

// Turns the agent's sessions on in its workspace. Until they are, Shortcut sends the agent
// only plain webhooks, and no assignment or mention opens a session. Safe to repeat. Whether
// Shortcut took it; never throws.
export async function enableSessions(tokens: Kept): Promise<boolean> {
  const client = new ShortcutV4Client({ token: tokens.access_token, timeoutMs: 8000 });
  const path = `/api/v4/${encodeURIComponent(tokens.workspace2_slug)}/agent-sessions/subscription`;
  try {
    await client.request({ path, method: "PUT", body: { enabled: true }, type: "application/json" as never, secure: true, format: "json" });
    return true;
  } catch (thrown) {
    const status = (thrown as { status?: unknown } | null)?.status;
    error("shortcut_sessions_not_enabled", { workspaceId: tokens.workspace2_id, status: typeof status === "number" ? status : null, error: typeof status === "number" ? null : describe(thrown) });
    return false;
  }
}

// A story's newest comments, newest first: one page, which holds any a delivery is for. A
// story Shortcut no longer has has none. Otherwise throws, an answer of another shape
// included, so a delivery that can't be read is delivered again.
export async function newestComments(tokens: Kept, story: number): Promise<unknown[]> {
  const client = new ShortcutV4Client({ token: tokens.access_token, timeoutMs: 8000 });
  let page: { entities?: unknown };
  try {
    page = await client.workspace(tokens.workspace2_slug).listStoryComments(story, { fields: "id,author,deleted,created_at", order_dir: "desc", limit: 25 });
  } catch (thrown) {
    if ((thrown as { status?: unknown } | null)?.status === 404) return [];
    throw thrown;
  }
  if (!Array.isArray(page?.entities)) throw new Error("Shortcut's comments came in another shape");
  return page.entities;
}
