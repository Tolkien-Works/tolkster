import assert from "node:assert/strict";
import { test } from "node:test";
import type { ShortcutObserverPayload, ShortcutSessionEventPayload } from "@shortcut/client/webhooks";
import { ShortcutOAuthError, type ShortcutOAuthTokens } from "@shortcut/client/v4";
import { fromShortcutSession, fromStoryChanges, fromStoryComments, STATE_ROLES, stateMap, storyChanges } from "../src/worker/shortcut/events.ts";
import contract from "./contract.json" with { type: "json" };
import { CODE_MAX, enableSessions, freshTokens, type Kept, postActivity, REFRESH_BEFORE_MS, TOKENS } from "../src/worker/shortcut/token.ts";

const OWNER = "5f0c0000-0000-4000-8000-000000000001";
const OTHER = "5f0c0000-0000-4000-8000-000000000002";
const AGENT = "5f0c0000-0000-4000-8000-000000000003";
const SESSION = "6a1b0000-0000-4000-8000-000000000001";
const DELIVERY = "0f6a1c2e-1111-4222-8333-444455556666";

function created(over: { createdBy?: string; trigger?: string; author?: string | null } = {}): ShortcutSessionEventPayload {
  return {
    id: DELIVERY,
    version: "v1",
    workspace_id: "w",
    installation_id: "i",
    type: "session.created",
    session: { id: SESSION, created_by: over.createdBy ?? OWNER, entity_type: "story", entity_id: 42, turn: 1, created_at: "2026-12-07T01:02:03Z" },
    prompt_context: { text: "", truncated: false, trigger: { type: over.trigger ?? "assigned", entity_type: "story", entity_id: "42" } },
    ...(over.author === null ? {} : { activity: { author_id: over.author ?? OWNER, turn: 1, content: { type: "prompt", body: "x" }, signal: null, created_at: "2026-12-07T01:02:03Z" } }),
  } as unknown as ShortcutSessionEventPayload;
}

function prompted(author: string, signal: string | null, createdBy = OWNER): ShortcutSessionEventPayload {
  return {
    id: DELIVERY,
    version: "v1",
    workspace_id: "w",
    installation_id: "i",
    type: "session.prompted",
    session: { id: SESSION, created_by: createdBy, entity_type: "story", entity_id: 42, turn: 2, created_at: "2026-12-07T01:02:03Z" },
    activity: { author_id: author, turn: 2, content: { type: "prompt", body: "x" }, signal, created_at: "2026-12-07T01:05:00.5Z" },
  } as unknown as ShortcutSessionEventPayload;
}

test("only the owner's session on a story starts work, as a delegation when assigned", () => {
  const started = fromShortcutSession(created(), OWNER);
  assert.deepEqual(started?.event, { deliveryId: DELIVERY, sessionId: SESSION, issueId: "shortcut:42", trust: "owner", sessionKind: "delegation", commentId: null, kind: "sessionStarted", at: "2026-12-07T01:02:03.000Z", turn: 1 });
  // The assignment's delegation rides on its session, at the session's time.
  const delegation = started?.delegation;
  assert.deepEqual(delegation?.kind === "delegateChanged" && [delegation.delegated, delegation.by, delegation.at, delegation.issueId], [true, "owner", "2026-12-07T01:02:03.000Z", "shortcut:42"]);
  const mention = fromShortcutSession(created({ trigger: "mentioned" }), OWNER);
  assert.deepEqual([mention?.event.sessionKind, mention?.delegation], ["mention", null]);
  assert.equal(fromShortcutSession(created({ author: null }), OWNER)?.event.kind, "sessionStarted");
  assert.equal(fromShortcutSession(created({ createdBy: OTHER }), OWNER), null);
  assert.equal(fromShortcutSession(created({ author: OTHER }), OWNER), null);
  assert.equal(fromShortcutSession(created(), ""), null);
  const epic = created();
  (epic.session as { entity_type: string }).entity_type = "epic";
  assert.equal(fromShortcutSession(epic, OWNER), null);
});

test("a prompt counts only when the owner wrote it in the owner's session, and stop is its own event", () => {
  assert.deepEqual(fromShortcutSession(prompted(OWNER, null), OWNER)?.event.kind, "ownerPrompted");
  assert.equal(fromShortcutSession(prompted(OWNER, null), OWNER)?.event.turn, 2);
  assert.equal(fromShortcutSession(prompted(OWNER, null), OWNER)?.event.at, "2026-12-07T01:05:00.500Z");
  assert.deepEqual(fromShortcutSession(prompted(OWNER, "stop"), OWNER)?.event.kind, "ownerStopped");
  assert.equal(fromShortcutSession(prompted(OTHER, null), OWNER), null);
  assert.equal(fromShortcutSession(prompted(OWNER, null, OTHER), OWNER), null);
});

function observer(actions: unknown[]): ShortcutObserverPayload {
  return { id: DELIVERY, version: "v2", timestamp: "2026-12-07T01:00:00.000Z", actor: { displayable_name: "x", member_id: OWNER }, workspace2: { id: "w", url_slug: "s" }, installation_id: "i", actions } as unknown as ShortcutObserverPayload;
}

test("an observer delivery passes on only a story's owners or state change, or a possible comment", () => {
  const changes = storyChanges(observer([
    { action: "update", id: 42, entity_type: "story", changes: [{ attribute: "owners", adds: [AGENT], removes: [] }] },
    { action: "update", id: 43, entity_type: "story", changes: [{ attribute: "workflow_state", adds: [{ id: 500000010, entity_type: "workflow-state:slim" }], removes: [{ id: 500000009, entity_type: "workflow-state:slim" }] }] },
    { action: "update", id: 44, entity_type: "story", changes: [{ attribute: "name", adds: ["a"], removes: ["b"] }] },
    { action: "update", id: 45, entity_type: "story" },
    { action: "update", id: 46, entity_type: "epic", changes: [{ attribute: "owners", adds: [AGENT], removes: [] }] },
    { action: "create", id: 47, entity_type: "story", changes: [{ attribute: "owners", adds: [AGENT], removes: [] }] },
    { action: "update", id: 48, entity_type: "story", changes: [] },
  ]));
  // An empty diff is an untracked change, a comment among them; a missing one may hold one too.
  assert.deepEqual(changes, [
    { story: 42, ownersAdded: [AGENT], ownersRemoved: [], stateId: null, commented: false },
    { story: 43, ownersAdded: [], ownersRemoved: [], stateId: "500000010", commented: false },
    { story: 45, ownersAdded: [], ownersRemoved: [], stateId: null, commented: true },
    { story: 48, ownersAdded: [], ownersRemoved: [], stateId: null, commented: true },
  ]);
});

test("a story's comments count only as the owner's, undeleted, near the delivery's time, each keyed by itself", () => {
  const at = "2026-12-07T01:00:00.000Z";
  const comment = (id: unknown, author: string, created: string, deleted = false) => ({ id, author: { id: author }, deleted, created_at: created, text: "never read" });
  const events = fromStoryComments([
    comment(901, OWNER, "2026-12-07T00:59:58Z"),
    comment(902, OTHER, "2026-12-07T00:59:59Z"),
    comment(903, OWNER, "2026-12-07T00:59:59Z", true),
    comment(904, OWNER, "2026-12-07T00:58:59Z"),
    comment(906, OWNER, "2026-12-07T00:59:00Z"),
    comment("x", OWNER, "2026-12-07T00:59:59Z"),
    { id: 905, author: null, deleted: false, created_at: "2026-12-07T00:59:59Z" },
  ], 42, DELIVERY, at, OWNER);
  assert.deepEqual(events, [
    { deliveryId: "sc-comment:901", kind: "ownerCommented", issueId: "shortcut:42", commentId: "901", at: "2026-12-07T00:59:58.000Z" },
    { deliveryId: "sc-comment:906", kind: "ownerCommented", issueId: "shortcut:42", commentId: "906", at: "2026-12-07T00:59:00.000Z" },
  ]);
  // Without the owner's member ID, no one's counts.
  assert.deepEqual(fromStoryComments([comment(901, OWNER, "2026-12-07T00:59:58Z")], 42, DELIVERY, at, ""), []);
});

test("the observer makes no delegation, undelegation anyone's but Tolkster's, and every mapped state change", () => {
  const states = stateMap(JSON.stringify({ "500000010": "completed", "500000011": "review", "1": "bogus" }));
  const add = [{ story: 42, ownersAdded: [AGENT], ownersRemoved: [], stateId: null, commented: false }];
  const remove = [{ story: 42, ownersAdded: [], ownersRemoved: [AGENT], stateId: null, commented: false }];
  const at = "2026-12-07T01:00:00.000Z";
  const kinds = (events: ReturnType<typeof fromStoryChanges>) => events.map((e) => (e.kind === "delegateChanged" ? `${e.kind}:${e.delegated}:${e.by}` : e.kind));
  assert.deepEqual(kinds(fromStoryChanges(add, DELIVERY, at, OWNER, AGENT, states)), []);
  assert.deepEqual(kinds(fromStoryChanges(remove, DELIVERY, at, OTHER, AGENT, states)), ["delegateChanged:false:null"]);
  assert.deepEqual(kinds(fromStoryChanges(remove, DELIVERY, at, AGENT, AGENT, states)), []);
  // Tolkster's own move counts, as Linear's does.
  const done = fromStoryChanges([{ story: 43, ownersAdded: [], ownersRemoved: [], stateId: "500000010", commented: false }], DELIVERY, at, AGENT, AGENT, states);
  assert.deepEqual(done.map((e) => [e.kind, e.issueId, e.issue.state]), [["issueStateChanged", "shortcut:43", "completed"]]);
  assert.equal(fromStoryChanges([{ story: 43, ownersAdded: [], ownersRemoved: [], stateId: "500000011", commented: false }], DELIVERY, at, OTHER, AGENT, states)[0]?.issue.state, "started");
  // A state the owner didn't map makes no event, nor does a malformed map.
  assert.deepEqual(fromStoryChanges([{ story: 43, ownersAdded: [], ownersRemoved: [], stateId: "7", commented: false }], DELIVERY, at, OTHER, AGENT, states), []);
  assert.equal(stateMap("{").size, 0);
  assert.equal(states.has("1"), false);
});

const NOW = Date.parse("2026-12-07T01:00:00.000Z");
const held: Kept = { access_token: "a1", refresh_token: "r1", access_token_expires_at: new Date(NOW + REFRESH_BEFORE_MS + 60_000).toISOString(), permission_id: AGENT, workspace2_id: "w", workspace2_slug: "s" };

function storage(value: unknown) {
  const map = new Map<string, unknown>([[TOKENS, value]]);
  return { map, get: async <T>(key: string) => map.get(key) as T | undefined, put: async <T>(key: string, v: T) => void map.set(key, v) };
}

test("an install turns the agent's sessions on in its workspace, and a refusal reads as not on", async () => {
  const real = globalThis.fetch;
  const asked: { url: string; method: string; body: unknown; auth: string | null }[] = [];
  let status = 200;
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const request = new Request(input, init);
    asked.push({ url: request.url, method: request.method, body: await request.json(), auth: request.headers.get("Shortcut-Token") ?? request.headers.get("Authorization") });
    return new Response(status === 200 ? "{}" : JSON.stringify({ message: "no" }), { status, headers: { "Content-Type": "application/json" } });
  }) as typeof fetch;
  try {
    assert.equal(await enableSessions(held), true);
    assert.equal(asked.length, 1);
    assert.equal(new URL(asked[0]!.url).pathname, "/api/v4/s/agent-sessions/subscription");
    assert.equal(asked[0]!.method, "PUT");
    assert.deepEqual(asked[0]!.body, { enabled: true });
    assert.ok(asked[0]!.auth?.includes("a1"));
    status = 403;
    assert.equal(await enableSessions(held), false);
  } finally {
    globalThis.fetch = real;
  }
});

test("a 409 on an activity is posted only when the session holds it, and the away notice stays open", async () => {
  const real = globalThis.fetch;
  const sent: unknown[] = [];
  let listed: unknown[] = [];
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const request = new Request(input, init);
    if (request.method === "POST") {
      sent.push(await request.json());
      return new Response(JSON.stringify({ message: "conflict" }), { status: 409, headers: { "Content-Type": "application/json" } });
    }
    return new Response(JSON.stringify({ entities: listed }), { status: 200, headers: { "Content-Type": "application/json" } });
  }) as typeof fetch;
  try {
    // The turn is closed: Shortcut holds an earlier response, not this one.
    listed = [{ sequence: 1, turn: 2, content: { type: "response", body: "away" } }];
    assert.equal(await postActivity(held, "sess", 2, "k", "response", "the answer"), false);
    // A replay: the session holds this very post.
    // The same words said in an earlier turn are no replay.
    listed = [{ sequence: 1, turn: 1, content: { type: "response", body: "the answer" } }];
    assert.equal(await postActivity(held, "sess", 2, "k", "response", "the answer"), false);
    listed = [{ sequence: 1, turn: 2, content: { type: "response", body: "the answer" } }];
    assert.equal(await postActivity(held, "sess", 2, "k", "response", "the answer"), true);
    listed = [];
    await postActivity(held, "sess", 2, "k2", "thought", "away", true);
    await postActivity(held, "sess", 2, "k3", "thought", "heard");
    assert.equal((sent[3] as { ephemeral?: boolean }).ephemeral, undefined);
    assert.equal((sent[4] as { ephemeral?: boolean }).ephemeral, true);
  } finally {
    globalThis.fetch = real;
  }
});

test("tokens are refreshed only near expiry, and a rotated refresh token is kept", async () => {
  let refreshed = 0;
  const refresh = async (k: Kept): Promise<ShortcutOAuthTokens> => {
    refreshed++;
    assert.equal(k.refresh_token, "r1");
    return { access_token: "a2", refresh_token: "r2", access_token_expires_at: new Date(NOW + 3_600_000).toISOString() } as ShortcutOAuthTokens;
  };
  const fresh = storage(held);
  assert.equal((await freshTokens(fresh, NOW, refresh))?.access_token, "a1");
  assert.equal(refreshed, 0);
  const expiring = storage({ ...held, access_token_expires_at: new Date(NOW + 60_000).toISOString() });
  const next = await freshTokens(expiring, NOW, refresh);
  assert.deepEqual([next?.access_token, next?.refresh_token, next?.permission_id, next?.workspace2_slug], ["a2", "r2", AGENT, "s"]);
  assert.equal((expiring.map.get(TOKENS) as Kept).refresh_token, "r2");
  assert.equal(await freshTokens(storage(undefined), NOW, refresh), null);
});

test("a refused refresh token reads as no install; any other failure throws and keeps the tokens", async () => {
  const expiring = storage({ ...held, access_token_expires_at: new Date(NOW).toISOString() });
  assert.equal(await freshTokens(expiring, NOW, async () => { throw new ShortcutOAuthError(400, "invalid_grant"); }), null);
  await assert.rejects(freshTokens(expiring, NOW, async () => { throw new Error("network"); }));
  assert.equal((expiring.map.get(TOKENS) as Kept).refresh_token, "r1");
});

test("an install's code of a real length fits the bound", () => {
  // A real install's code was 832 characters, and the bound must not refuse one.
  assert.ok(`AQICAHg${"A".repeat(825)}`.length <= CODE_MAX);
});

test("the state roles are the CLI's, as the contract pins them", () => {
  assert.deepEqual([...STATE_ROLES], contract.enums.shortcutStateRoles);
});
