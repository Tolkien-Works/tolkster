import type { AgentSessionEventWebhookPayload } from "@linear/sdk/webhooks";
import { ANY_IDENTIFIER, linearKey } from "../../shared/issue-key.ts";
import { clearDelegateMadeBy, createActivity, LINEAR_ID, type WebhookType } from "../../shared/linear.ts";
import { isFresh, SIGNATURE_HEADER, verifySignature } from "../../shared/signature.ts";
import type { Ingress, SessionEvent } from "../events.ts";
import { deliveryId, describe, error, type Fields, info, refuse, warn } from "../log.ts";
import { ownerRelay as relay, type Relay } from "../relay.ts";
import { unanswered, whyUnanswered } from "../unanswered.ts";
import { type CommentPayload, describeComment } from "./comment.ts";
import { acknowledgement, type Decision, decide } from "./decide.ts";
import { fromLinearComment, fromSession } from "./events.ts";
import { describeIssue, issueFacts, type IssuePayload } from "./issue.ts";
import { type LinearApp, withToken } from "./token.ts";

// Linear's ingress adapter, `/webhooks/linear`: it checks each delivery's signature and the
// owner, answers a session inside Linear's ten seconds, and hands the relay ID-only events
// with `linear:` issue keys. Another tracker's adapter emits the same events from its own route.

export interface LinearEnv extends LinearApp {
  OWNER_USER_ID: string;
  LINEAR_WEBHOOK_SECRET: string;
  RELAY: DurableObjectNamespace<Relay>;
}

// Linear's ID for a webhook delivery, the same on each retry of it.
const LINEAR_DELIVERY_HEADER = "linear-delivery";

export async function linear(request: Request, env: LinearEnv, ctx: ExecutionContext, trail: Fields): Promise<Response> {
  if (request.method !== "POST") return refuse(trail, 405, "method", "Method not allowed");
  // Deployed before the Linear app exists, the secrets are unset. Refuse everything
  // then: an undefined secret would otherwise be encoded as the string "undefined"
  // and become a key anyone could sign with. An unset owner would match a session or
  // comment with no author, so it is refused too.
  if (!env.LINEAR_WEBHOOK_SECRET || !env.LINEAR_CLIENT_ID || !env.LINEAR_CLIENT_SECRET || !env.OWNER_USER_ID) {
    return refuse(trail, 503, "not_configured", "Not configured");
  }

  const rawBody = await request.text();
  if (!(await verifySignature(rawBody, request.headers.get(SIGNATURE_HEADER), env.LINEAR_WEBHOOK_SECRET))) {
    return refuse(trail, 401, "bad_signature", "Bad signature");
  }
  const delivery = request.headers.get(LINEAR_DELIVERY_HEADER) ?? "";
  trail.deliveryId = deliveryId(delivery);

  let payload: { type?: unknown; action?: unknown; webhookTimestamp?: unknown };
  try {
    payload = JSON.parse(rawBody);
  } catch {
    return refuse(trail, 400, "malformed", "Malformed body");
  }
  trail.webhookType = typeof payload.type === "string" ? payload.type : null;
  trail.webhookAction = typeof payload.action === "string" ? payload.action : null;
  // How late it arrived, so slow deliveries and clock skew show before `stale` does.
  if (typeof payload.webhookTimestamp === "number") trail.ageMs = Date.now() - payload.webhookTimestamp;
  if (!isFresh(payload.webhookTimestamp, Date.now())) return refuse(trail, 401, "stale", "Stale");
  if (typeof payload.type !== "string" || !Object.hasOwn(WEBHOOKS, payload.type)) {
    trail.decision = "ignored";
    return new Response(null, { status: 200 });
  }
  return WEBHOOKS[payload.type as WebhookType](env, payload, delivery, trail, ctx);
}

type Webhook = (env: LinearEnv, payload: object, delivery: string, trail: Fields, ctx: ExecutionContext) => Promise<Response>;

// A handler for each of `WEBHOOK_TYPES`, no more and no fewer: any other type is ignored.
const WEBHOOKS = {
  AgentSessionEvent: (env, payload, delivery, trail, ctx) => agentSession(env, payload as AgentSessionEventWebhookPayload, delivery, trail, ctx),
  Comment: (env, payload, delivery, trail) => comment(env, payload as CommentPayload, delivery, trail),
  Issue: (env, payload, delivery, trail) => issue(env, payload as IssuePayload, delivery, trail),
} satisfies Record<WebhookType, Webhook>;

async function agentSession(env: LinearEnv, event: AgentSessionEventWebhookPayload, delivery: string, trail: Fields, ctx: ExecutionContext): Promise<Response> {
  trail.sessionId = event.agentSession?.id ?? null;
  trail.issue = event.agentSession?.issue?.identifier ?? null;
  const decision = decide(event, env.OWNER_USER_ID, Math.random, await sessionEvent(env, event, ctx));
  trail.decision = decision?.kind ?? "ignored";
  // Linear allows five seconds for this response and ten for the first activity,
  // so answer now and post the activity after.
  if (decision) ctx.waitUntil(act(env, event, decision, delivery));
  return new Response(null, { status: 200 });
}

// One call records what a signed session event says of Tolkster, for Issue webhooks to be
// judged against (issue.ts), and reads whether the session is on a sub-issue Tolkster
// delegated to itself (state.ts, `Delegation`), asked only for a session its owner didn't
// start. Only a call that reads holds up the answer, with the record before the read: an
// event that asks nothing more is recorded in `waitUntil`. A record that fails is logged by
// the relay. A call that fails says no: the session is refused, as any other not the
// owner's, and a record it may have lost costs only the filter's knowledge.
async function sessionEvent(env: LinearEnv, event: AgentSessionEventWebhookPayload, ctx: ExecutionContext): Promise<boolean> {
  const session = event.agentSession;
  const issueId = session?.issueId ?? session?.issue?.id ?? null;
  const appUserId = typeof event.appUserId === "string" ? event.appUserId : null;
  const ask = Boolean(issueId) && (session.creatorId ?? session.creator?.id) !== env.OWNER_USER_ID;
  if (!ask && appUserId === null) return false;
  const call = relay(env).sessionEvent(appUserId, typeof issueId === "string" && LINEAR_ID.test(issueId) ? linearKey(issueId) : null, ask).catch((thrown) => {
    error(ask ? "delegation_read_failed" : "session_event_record_failed", { sessionId: session?.id ?? null, recorded: appUserId === null ? null : "unknown", error: describe(thrown) });
    return false;
  });
  if (ask) return call;
  ctx.waitUntil(call);
  return false;
}

// Linear's Issue webhooks: a delegate change that involves Tolkster, or a change of
// state, becomes the machines' event (events.ts, `fromIssue`), an issue created in Triage
// the triage machine's ask, and an issue finished its store's `startContext` (issue.ts).
// There is nothing to acknowledge in Linear, so each is handed on before answering, and a
// Durable Object that fails answers 503, for Linear to send it again: the intake drops a
// delivery it has seen, an ask already held starts nothing more, and a context `listen`
// has started already starts nothing more (its `context_claim`).
async function issue(env: LinearEnv, payload: IssuePayload, delivery: string, trail: Fields): Promise<Response> {
  Object.assign(trail, describeIssue(payload));
  try {
    const { events, triage, context } = await relay(env).issue(issueFacts(payload), delivery, env.OWNER_USER_ID);
    trail.events = events;
    trail.decision = context ? "context" : triage ? "triage" : events > 0 ? "intake" : "ignored";
  } catch (thrown) {
    error("relay_failed", { ...describeIssue(payload), error: describe(thrown) });
    return refuse(trail, 503, "relay_failed", "Relay unavailable");
  }
  return new Response(null, { status: 200 });
}

// Linear's Comment webhooks: the owner's new comment on an issue becomes the machines'
// `ownerCommented` (events.ts), whose `readComment` tells a mention, a reply or a reply to
// a note of Tolkster's apart. Handed on before answering, as an Issue's is, so a Durable
// Object that fails answers 503 for Linear to send it again.
async function comment(env: LinearEnv, payload: CommentPayload, delivery: string, trail: Fields): Promise<Response> {
  Object.assign(trail, describeComment(payload));
  const event = fromLinearComment(payload, delivery, env.OWNER_USER_ID);
  trail.decision = event ? "intake" : "ignored";
  if (!event) return new Response(null, { status: 200 });
  try {
    await relay(env).ingest([event], identified(event.issueId, payload.data?.issue?.identifier));
  } catch (thrown) {
    error("relay_failed", { commentId: event.commentId, issueId: event.issueId, error: describe(thrown) });
    return refuse(trail, 503, "relay_failed", "Relay unavailable");
  }
  return new Response(null, { status: 200 });
}

// An issue's identifier as a webhook gave it, either tracker's, for the Durable Object to keep beside its ID.
function identified(issueId: string, identifier: unknown): { issueId: string; identifier: string } | null {
  return typeof identifier === "string" && ANY_IDENTIFIER.test(identifier) ? { issueId, identifier } : null;
}

// A session's event is ingested inside `waitUntil`: a mention's start from the first, beside its
// acknowledgement, because its comment is read as soon as the Comment webhook is ingested and the
// read's result should find the event, with its comment's ID, already stored (docs/state-machine.md,
// Events); any other after the acknowledgement is posted, as what `listen` posts for it must
// follow that acknowledgement. Tried this many times, INGEST_RETRY_MS apart and then twice that,
// well inside its 30 s.
const INGEST_TRIES = 3;
const INGEST_RETRY_MS = 2000;

// Whether the relay took the event. The tracker has had its answer, so nothing delivers it again: a
// failure is tried again here, which the intake's dedupe makes safe. Never throws. Shortcut's
// adapter ingests its sessions through this too, an assignment's after its delegation (`before`).
export async function ingestSession(env: LinearEnv, event: SessionEvent, identifier: string | null, started: number, before: Ingress[] = []): Promise<boolean> {
  for (let attempt = 1; ; attempt++) {
    try {
      await relay(env).ingest([...before, event], identified(event.issueId, identifier));
      info("relay_ingested", { sessionId: event.sessionId, kind: event.kind, attempt, durationMs: Date.now() - started });
      return true;
    } catch (thrown) {
      error("relay_failed", { sessionId: event.sessionId, kind: event.kind, attempt, error: describe(thrown) });
      if (attempt === INGEST_TRIES) return false;
      await new Promise((resolve) => setTimeout(resolve, INGEST_RETRY_MS * attempt));
    }
  }
}

async function act(env: LinearEnv, payload: AgentSessionEventWebhookPayload, decision: Decision, delivery: string): Promise<void> {
  const sessionId = decision.activity.agentSessionId;
  const started = Date.now();
  const event = decision.request ? fromSession(payload, decision, delivery) : null;
  const identifier = decision.request?.identifier ?? null;
  // A mention's start is awaited only after the presence check and the post, so a slow or broken
  // relay never delays the acknowledgement.
  const early = event?.kind === "sessionStarted" && event.commentId !== null ? ingestSession(env, event, identifier, started) : null;
  // Whether anything is listening for the action decides only the wording: the owner is
  // told when nothing is. The relay gets PRESENCE_DEADLINE_MS to say; past that, or on
  // a failure, the acknowledgement is as if it were. A failure logs its error; a timeout
  // shows as `presence_unknown` with the deadline's duration.
  const listening = () => relay(env).listening().catch((thrown) => {
    error("presence_failed", { sessionId, error: describe(thrown) });
    throw thrown;
  });
  const { activity, presence } = await acknowledgement(decision, listening, PRESENCE_DEADLINE_MS);
  if (presence === "unknown") warn("presence_unknown", { sessionId, durationMs: Date.now() - started });
  const posted = await withToken(env, sessionId, "activity_failed", (token) => createActivity(token, activity));
  if (posted) info("activity_posted", { sessionId, decision: decision.kind, type: activity.content.type, presence, durationMs: Date.now() - started });
  // Only once the acknowledgement is posted, so a slow or broken relay never delays it.
  const ingested = early !== null ? await early : event === null ? false : await ingestSession(env, event, identifier, started);
  const why = whyUnanswered({ request: decision.request !== undefined, mapped: event !== null, posted, ingested });
  if (why !== null) unanswered(sessionId, why, { decision: decision.kind });
  // The away message is recorded on its request once both the post and the event are in, so
  // its `quiet` deadline doesn't say it again.
  if (ingested && posted && presence === "away" && event !== null && (event.kind === "sessionStarted" || event.kind === "ownerPrompted")) {
    try {
      await relay(env).acknowledgedAway(event.issueId, event.sessionId, event.at);
    } catch (thrown) {
      error("away_mark_failed", { sessionId, error: describe(thrown) });
    }
  }
  if (decision.undelegate) {
    const { issueId, creatorId, appUserId } = decision.undelegate;
    // The webhook may be handled late, so the delegation is read again: only the creator's
    // own is taken back.
    let cleared = false;
    const read = await withToken(env, sessionId, "undelegate_failed", async (token) => {
      cleared = await clearDelegateMadeBy(token, issueId, creatorId, appUserId);
    });
    if (read) info(cleared ? "undelegated" : "undelegate_skipped", { sessionId, issueId });
  }
}

// How long the acknowledgement waits for the relay to say whether anything is listening:
// the relay answers from its sockets alone, in milliseconds, and Linear allows ten
// seconds for the first activity.
export const PRESENCE_DEADLINE_MS = 2000;
