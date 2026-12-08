import { ShortcutWebhookClient, ShortcutWebhookError, type ShortcutObserverPayload, type ShortcutSessionEventPayload, type ShortcutVerifiedDelivery } from "@shortcut/client/webhooks";
import { phrase } from "../../shared/voice.ts";
import { deliveryId, describe, error, type Fields, info, refuse, warn } from "../log.ts";
import type { IssueEvent, SessionEvent } from "../events.ts";
import { unanswered, whyUnanswered } from "../unanswered.ts";
import { ownerRelay as relay } from "../relay.ts";
import { type LinearEnv, ingestSession, PRESENCE_DEADLINE_MS } from "../linear/ingress.ts";
import { AWAY, NO_ISSUE, NOT_OWNER } from "../linear/decide.ts";
import { fromShortcutSession, shortcutTime, storyChanges } from "./events.ts";
import { CODE_MAX, enableSessions, isKept, kept, oauth, postActivity, type ShortcutApp } from "./token.ts";

// Shortcut's ingress adapter, `/webhooks/shortcut`: it checks each delivery's signature, its
// workspace and the owner, acknowledges the owner's session, and hands the relay ID-only
// events with `shortcut:` issue keys, as Linear's adapter does from its own route. It reaches
// the relay named after the Linear owner (`ownerRelay`), so work from both trackers shares one
// coordinator and its slots.

export interface ShortcutEnv extends ShortcutApp {
  SHORTCUT_WEBHOOK_SECRET?: string;
  // The workspace the agent app is installed in: a delivery or an install for another is refused.
  SHORTCUT_WORKSPACE_ID?: string;
  // The owner's Shortcut member ID, the only one whose sessions, prompts and assignments count.
  SHORTCUT_OWNER_MEMBER_ID?: string;
  // Each workflow state's role, by its ID (events.ts, `stateMap`).
  SHORTCUT_STATES?: string;
}

type Env = LinearEnv & ShortcutEnv;

// Unset, there is nothing to check a delivery against: refuse everything, as for Linear.
function configured(env: Env): boolean {
  return Boolean(env.SHORTCUT_WEBHOOK_SECRET && env.SHORTCUT_WORKSPACE_ID && env.SHORTCUT_OWNER_MEMBER_ID && env.SHORTCUT_CLIENT_ID && env.SHORTCUT_CLIENT_SECRET && env.OWNER_USER_ID);
}

export async function shortcut(request: Request, env: Env, ctx: ExecutionContext, trail: Fields): Promise<Response> {
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  if (!configured(env)) return refuse(trail, 503, "not_configured", "Not configured");
  let delivery: ShortcutVerifiedDelivery;
  try {
    // Signature over the timestamp, delivery ID and body, a timestamp within 300 s, and the workspace.
    delivery = await new ShortcutWebhookClient(env.SHORTCUT_WEBHOOK_SECRET!, { workspaceId: env.SHORTCUT_WORKSPACE_ID }).verify(request);
  } catch (thrown) {
    if (thrown instanceof ShortcutWebhookError) return refuse(trail, thrown.status, thrown.code, "Refused");
    throw thrown;
  }
  const payload = delivery.payload as { type?: unknown };
  trail.webhookType = typeof payload.type === "string" ? payload.type : "actions" in payload ? "observer" : "trigger" in payload ? "interaction" : null;
  if (payload.type === "session.created" || payload.type === "session.prompted") return session(env, payload as ShortcutSessionEventPayload, trail, ctx);
  if ("actions" in payload) return observed(env, payload as ShortcutObserverPayload, trail);
  // Interaction deliveries open a session too, which is what is acted on; validation needs a 200.
  trail.decision = "ignored";
  return new Response(null, { status: 200 });
}

// A session's start or prompt. Shortcut has had its answer once this returns, so the
// acknowledgement and the ingest run after it, as Linear's do.
async function session(env: Env, payload: ShortcutSessionEventPayload, trail: Fields, ctx: ExecutionContext): Promise<Response> {
  const sessionId = payload.session?.id;
  trail.sessionId = typeof sessionId === "string" ? sessionId : null;
  trail.deliveryId = deliveryId(payload.id);
  const ask = fromShortcutSession(payload, env.SHORTCUT_OWNER_MEMBER_ID!);
  if (ask === null) {
    trail.decision = "ignored";
    // Anyone else's session, and the owner's on an epic, gets one answer, so it doesn't wait on
    // Tolkster. One whose `created_by` is the agent, opened by the agent or an automation's
    // assignment, gets none.
    const s = payload.session;
    if (payload.type === "session.created" && typeof sessionId === "string" && s.created_by !== s.agent_member_id) {
      const owners = s.created_by === env.SHORTCUT_OWNER_MEMBER_ID;
      if (!owners || s.entity_type !== "story") {
        trail.decision = owners ? "no_issue" : "not_owner";
        ctx.waitUntil(answer(env, sessionId, s.turn, `refuse:${payload.id}`, "response", owners ? NO_ISSUE : NOT_OWNER));
      }
    }
    return new Response(null, { status: 200 });
  }
  const { event, delegation } = ask;
  trail.decision = event.kind;
  ctx.waitUntil(act(env, event, delegation));
  return new Response(null, { status: 200 });
}

async function act(env: Env, event: SessionEvent & { turn: number }, delegation: IssueEvent | null): Promise<void> {
  const { turn } = event;
  const started = Date.now();
  const listening = await Promise.race([relay(env).listening().catch(() => null), new Promise<null>((resolve) => setTimeout(() => resolve(null), PRESENCE_DEADLINE_MS))]);
  const away = listening === false;
  const said = away ? AWAY : phrase(event.kind === "ownerStopped" ? "stopping" : event.kind === "sessionStarted" && event.sessionKind === "delegation" ? "acknowledging" : "heard");
  // AWAY is a thought that stays: a response would close the turn the answer is yet to come in.
  // A stop's answer is the last word, so it is a response.
  const stopped = event.kind === "ownerStopped";
  const posted = await answer(env, event.sessionId, turn, `ack:${event.deliveryId}`, away && stopped ? "response" : "thought", said, away && !stopped);
  const identifier = `sc-${event.issueId.slice("shortcut:".length)}`;
  const ingested = await ingestSession(env, event, identifier, started, delegation === null ? [] : [delegation]);
  const why = whyUnanswered({ request: true, mapped: true, posted, ingested });
  if (why !== null) unanswered(event.sessionId, why, { decision: event.kind });
  if (ingested && posted && away && !stopped) {
    try {
      await relay(env).acknowledgedAway(event.issueId, event.sessionId, event.at);
    } catch (thrown) {
      error("away_mark_failed", { sessionId: event.sessionId, error: describe(thrown) });
    }
  }
}

// Posted on the session with the install's token: whether it was. Never throws.
async function answer(env: Env, sessionId: string, turn: number, key: string, type: "thought" | "response", body: string, lasting = false): Promise<boolean> {
  try {
    const tokens = await relay(env).shortcutToken();
    if (tokens === null) {
      warn("shortcut_not_installed", { sessionId });
      return false;
    }
    const posted = await postActivity(tokens, sessionId, turn, key, type, body, lasting);
    if (posted) info("activity_posted", { sessionId, type });
    return posted;
  } catch (thrown) {
    error("activity_failed", { sessionId, error: describe(thrown) });
    return false;
  }
}

// An observer delivery: only a story's owners or state change, or a possible comment, reaches
// the relay, which maps it with the agent's member ID. Handed on before answering, so a relay that fails answers 503
// for Shortcut to deliver it again, which the intake dedupes by the delivery's ID.
async function observed(env: Env, payload: ShortcutObserverPayload, trail: Fields): Promise<Response> {
  trail.deliveryId = deliveryId(payload.id);
  const changes = storyChanges(payload);
  const at = shortcutTime(payload.timestamp);
  trail.stories = changes.length;
  if (changes.length === 0 || at === null) {
    trail.decision = "ignored";
    return new Response(null, { status: 200 });
  }
  try {
    const events = await relay(env).shortcutObserved(changes, payload.id, at, payload.actor?.member_id ?? null, env.SHORTCUT_STATES ?? "", env.SHORTCUT_OWNER_MEMBER_ID!);
    trail.events = events;
    trail.decision = events > 0 ? "intake" : "ignored";
  } catch (thrown) {
    error("relay_failed", { deliveryId: deliveryId(payload.id), error: describe(thrown) });
    return refuse(trail, 503, "relay_failed", "Relay unavailable");
  }
  return new Response(null, { status: 200 });
}

// Where Shortcut sends the browser once the owner installs the agent app: the code is traded
// for the install's tokens, kept by the relay only when they are for the configured workspace.
export async function installed(request: Request, url: URL, env: Env, trail: Fields): Promise<Response> {
  if (request.method !== "GET") return refuse(trail, 405, "method", "Method not allowed");
  if (!configured(env)) return refuse(trail, 503, "not_configured", "Not configured");
  const code = url.searchParams.get("code");
  if (!code || code.length > CODE_MAX) return refuse(trail, 400, "no_code", "No code");
  let tokens;
  try {
    tokens = kept(await oauth(env, `${url.origin}${url.pathname}`).exchangeAuthorizationCode(code));
  } catch (thrown) {
    error("shortcut_install_failed", { status: (thrown as { status?: unknown } | null)?.status ?? null });
    return refuse(trail, 502, "exchange_failed", "Shortcut refused the install. Try it again.");
  }
  if (!isKept(tokens)) return refuse(trail, 502, "shortcut_shape", "Shortcut's answer was incomplete.");
  if (tokens.workspace2_id !== env.SHORTCUT_WORKSPACE_ID) return refuse(trail, 403, "wrong_workspace", "That isn't the configured workspace.");
  await relay(env).shortcutInstalled(tokens);
  trail.workspaceId = tokens.workspace2_id;
  if (!(await enableSessions(tokens))) return refuse(trail, 502, "sessions_not_enabled", "The agent is installed, but Shortcut didn't turn its sessions on, so no assignment or mention reaches it. Click Activate again.");
  return new Response("The agent is installed in Shortcut, with its sessions on. You can close this tab.");
}
