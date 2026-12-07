import type { AgentSessionEventWebhookPayload } from "@linear/sdk/webhooks";
import { linearKey } from "../../shared/issue-key.ts";
import { LINEAR_ID, TIME } from "../../shared/linear.ts";
import { WEBHOOK_DELIVERY } from "../check.ts";
import type { IssueEvent, IssueSnapshot, OwnerCommented, SessionEvent } from "../events.ts";
import { UUID } from "../state.ts";
import { type CommentPayload, fromComment as ownerComment } from "./comment.ts";
import type { Decision } from "./decide.ts";
import type { IssuePayload } from "./issue.ts";

// Linear's webhooks as the state machine's events (events.ts), with `linear:` issue keys.
// Only IDs, times and enums cross, each checked for shape; a session event is made only
// once `decide` has trusted it.
//
// Nothing here imports Cloudflare's runtime, so the tests can run it under Node.

// The owner's session or prompt, once `decide` has trusted it and found its issue: the
// decision's trust, kind and comment as an event, their IDs and time checked for shape.
export function fromSession(payload: AgentSessionEventWebhookPayload, decision: Decision, deliveryId: string): SessionEvent | null {
  const session = payload.agentSession;
  const issueId = session?.issueId ?? session?.issue?.id;
  const { request } = decision;
  if (!WEBHOOK_DELIVERY.test(deliveryId) || !request || typeof session.id !== "string" || !LINEAR_ID.test(session.id)) return null;
  if (typeof issueId !== "string" || !LINEAR_ID.test(issueId) || !TIME.test(request.at)) return null;
  const { trust, sessionKind, commentId, at } = request;
  const base = { deliveryId, sessionId: session.id, issueId: linearKey(issueId), trust, sessionKind, commentId: typeof commentId === "string" && UUID.test(commentId) ? commentId : null, at } as const;
  switch (decision.kind) {
    case "start":
      return { ...base, kind: "sessionStarted" };
    case "deliver":
    case "stop":
      return { ...base, kind: decision.kind === "stop" ? "ownerStopped" : "ownerPrompted" };
    default:
      return null;
  }
}

// Linear's Issue updates: a delegate change that involves Tolkster, a change of state or of
// parent, and one of priority; and a create delegated to Tolkster, and one under a parent, which reaches
// that parent as a move under it.
// A delegation to Tolkster counts only when the owner made it, or Tolkster itself, which
// only its chain does; anyone else's is cleared at ingress (decide.ts) and makes no event.
// A delegation taken away from Tolkster counts whoever took it. Without Tolkster's app
// user ID (`appUserId` null) no delegate change can be told apart, and none is made. A
// change of state or parent is made for any new one; the store moves no machine on one whose
// state's type, Triage and parent are those held.
export function fromIssue(payload: IssuePayload & { actor?: { id?: unknown } | null }, deliveryId: string, ownerUserId: string, appUserId: string | null): IssueEvent[] {
  if ((payload.action !== "update" && payload.action !== "create") || !WEBHOOK_DELIVERY.test(deliveryId)) return [];
  const data = payload.data ?? {};
  const { id, updatedAt, state, delegateId, parentId } = data;
  const priority = (data as { priority?: unknown }).priority;
  const changed = payload.updatedFrom;
  if (typeof id !== "string" || !LINEAR_ID.test(id) || typeof updatedAt !== "string" || !TIME.test(updatedAt)) return [];
  if (typeof state?.type !== "string" || !/^[a-z]{1,32}$/.test(state.type)) return [];
  const issue: IssueSnapshot = {
    state: state.type,
    priority: Number.isSafeInteger(priority) ? (priority as number) : null,
    parentId: typeof parentId === "string" && LINEAR_ID.test(parentId) ? linearKey(parentId) : null,
  };
  const base = { deliveryId, issueId: linearKey(id), at: updatedAt, issue };
  const actor = payload.actor?.id;
  const by = actor === ownerUserId ? "owner" : actor === appUserId ? "chain" : null;
  const now = appUserId !== null && delegateId === appUserId;
  if (payload.action === "create") {
    // An issue created delegated to Tolkster has no update to say so, and no history entry
    // that names who delegated it.
    const events: IssueEvent[] = now && by !== null ? [{ ...base, kind: "delegateChanged", delegated: true, by }] : [];
    if (issue.parentId !== null) events.push({ ...base, kind: "issueStateChanged", from: null });
    return events;
  }
  if (changed === null || typeof changed !== "object") return [];
  const events: IssueEvent[] = [];
  if ("delegateId" in changed && appUserId !== null) {
    const was = (changed as { delegateId?: unknown }).delegateId === appUserId;
    if (now && !was && by !== null) events.push({ ...base, kind: "delegateChanged", delegated: true, by });
    if (was && !now) events.push({ ...base, kind: "delegateChanged", delegated: false, by: null });
  }
  const left = (changed as { parentId?: unknown }).parentId;
  const from = "parentId" in changed && typeof left === "string" && UUID.test(left) && linearKey(left) !== issue.parentId ? linearKey(left) : null;
  if ("stateId" in changed || "parentId" in changed) events.push({ ...base, kind: "issueStateChanged", from });
  // Linear's priorities are 0 to 4, as the machine takes them.
  if ("priority" in changed && issue.priority !== null && issue.priority <= 4 && issue.priority >= 0) events.push({ ...base, kind: "priorityChanged" });
  return events;
}

// Linear's Comment webhooks: the owner's new comment on an issue, not one an integration
// posted as the owner, as comment.ts judges it.
export function fromLinearComment(payload: CommentPayload, deliveryId: string, ownerUserId: string): OwnerCommented | null {
  const comment = WEBHOOK_DELIVERY.test(deliveryId) ? ownerComment(payload, ownerUserId) : null;
  if (comment === null) return null;
  return { deliveryId, kind: "ownerCommented", issueId: comment.issueId, commentId: comment.commentId, at: comment.at };
}
