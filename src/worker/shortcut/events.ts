import type { ShortcutChangeValue, ShortcutObserverPayload, ShortcutSessionEventPayload } from "@shortcut/client/webhooks";
import { shortcutKey } from "../../shared/issue-key.ts";
import { WEBHOOK_DELIVERY } from "../check.ts";
import type { IssueEvent, OwnerCommented, SessionEvent } from "../events.ts";
import { UUID } from "../state.ts";

// Shortcut's webhooks as the state machine's events (events.ts), with `shortcut:` issue keys.
// Only IDs, times and enums cross, each checked for shape, and only a story's: an epic is
// no issue here. The owner check is here, in code: a session counts only when the owner
// started it, a prompt only when the owner wrote it in such a session, and an assignment
// only when the owner made it.
//
// Nothing here imports Cloudflare's runtime, so the tests can run it under Node.

// What a workflow state is, as the owner maps each state's ID (`SHORTCUT_STATES`): Shortcut's
// own types are only unstarted, started and done, which can't say backlog, review or
// cancelled. `review` is the state a PR moves a story to.
export const STATE_ROLES = ["backlog", "unstarted", "started", "review", "completed", "canceled"] as const;
export type StateRole = (typeof STATE_ROLES)[number];
export type StateMap = ReadonlyMap<string, StateRole>;

// `SHORTCUT_STATES`, a JSON object of workflow state ID to role. Anything malformed maps
// nothing, so a state change makes no event rather than a wrong one.
export function stateMap(json: string | undefined): StateMap {
  const map = new Map<string, StateRole>();
  if (!json) return map;
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    return map;
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return map;
  for (const [id, role] of Object.entries(parsed)) if (/^[0-9]{1,12}$/.test(id) && (STATE_ROLES as readonly unknown[]).includes(role)) map.set(id, role as StateRole);
  return map;
}

// A story's public ID, as an issue key takes it.
const storyId = (value: unknown): number | null => {
  const n = typeof value === "string" && /^[1-9][0-9]{0,11}$/.test(value) ? Number(value) : value;
  return Number.isSafeInteger(n) && (n as number) > 0 && (n as number) < 1e12 ? (n as number) : null;
};

// Shortcut's times are ISO 8601 in UTC; the machine's are to the millisecond.
export function shortcutTime(value: unknown): string | null {
  if (typeof value !== "string" || !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,6})?(Z|\+00:00)$/.test(value)) return null;
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? null : new Date(ms).toISOString();
}

// What a session event asks, once it is the owner's: the event, which names the turn to answer in, and
// for an assignment's session its delegation, at the session's own time. Shortcut opens a
// session for each assignment, so the delegation rides on it, as Linear's is never later than
// its session: an observer's would land on a story's older session, or decide the start again.
export type SessionAsk = { event: SessionEvent & { turn: number }; delegation: IssueEvent | null };

// A session event, as the owner's start, prompt or stop on a story: null for anyone else's,
// and for anything not shaped as Shortcut documents it. A session's comment is Shortcut's
// number, not the machine's UUID, so none is carried.
export function fromShortcutSession(payload: ShortcutSessionEventPayload, ownerMemberId: string): SessionAsk | null {
  const { session } = payload;
  if (!ownerMemberId || !WEBHOOK_DELIVERY.test(payload.id) || typeof session?.id !== "string" || !UUID.test(session.id)) return null;
  const story = session.entity_type === "story" ? storyId(session.entity_id) : null;
  if (story === null || session.created_by !== ownerMemberId || !Number.isSafeInteger(session.turn)) return null;
  const sessionKind = payload.type === "session.created" && payload.prompt_context?.trigger?.type === "assigned" ? "delegation" : "mention";
  const base = { deliveryId: payload.id, sessionId: session.id, issueId: shortcutKey(story), trust: "owner", sessionKind, commentId: null } as const;
  const activity = payload.activity;
  // An opening prompt, when there is one, is the owner's too.
  if (activity && activity.author_id !== ownerMemberId) return null;
  if (payload.type === "session.created") {
    const at = shortcutTime(session.created_at);
    if (at === null) return null;
    const delegation: IssueEvent | null = sessionKind === "delegation" ? { deliveryId: payload.id, issueId: base.issueId, at, issue: { state: "unstarted", priority: null, parentId: null }, kind: "delegateChanged", delegated: true, by: "owner" } : null;
    return { event: { ...base, kind: "sessionStarted", at, turn: session.turn }, delegation };
  }
  if (payload.type !== "session.prompted" || !activity) return null;
  const at = shortcutTime(activity.created_at);
  if (at === null || !Number.isSafeInteger(activity.turn)) return null;
  if (activity.signal === "stop") return { event: { ...base, kind: "ownerStopped", at, turn: activity.turn }, delegation: null };
  return activity.content?.type === "prompt" ? { event: { ...base, kind: "ownerPrompted", at, turn: activity.turn }, delegation: null } : null;
}

// A story's change as the Worker passes it to the relay: IDs only. `commented`: it may have
// had a comment, which no diff names.
export type StoryChange = { story: number; ownersAdded: string[]; ownersRemoved: string[]; stateId: string | null; commented: boolean };

// An observer delivery's changes that could concern Tolkster: a story's owners or workflow
// state, or a comment. Observer deliveries fan out every change in the workspace, so this
// filter runs before anything is asked of the relay or Shortcut. A comment changes nothing a
// diff tracks, so it comes as an empty `changes`; a missing one is a diff Shortcut couldn't
// send, so a comment may be in it too, but no owners or state change is made up from it.
export function storyChanges(payload: ShortcutObserverPayload): StoryChange[] {
  const changes: StoryChange[] = [];
  for (const action of Array.isArray(payload.actions) ? payload.actions : []) {
    const story = action?.entity_type === "story" && action.action === "update" ? storyId(action.id) : null;
    if (story === null) continue;
    if (!Array.isArray(action.changes) || action.changes.length === 0) {
      changes.push({ story, ownersAdded: [], ownersRemoved: [], stateId: null, commented: true });
      continue;
    }
    const owners = action.changes.find((c) => c?.attribute === "owners");
    const state = action.changes.find((c) => c?.attribute === "workflow_state" || c?.attribute === "workflow_state_id");
    const stateId = state ? ids(state.adds)[0] ?? null : null;
    if (!owners && stateId === null) continue;
    changes.push({ story, ownersAdded: owners ? ids(owners.adds) : [], ownersRemoved: owners ? ids(owners.removes) : [], stateId, commented: false });
  }
  return changes;
}

// A delivery's comment is one made this close to its time, a redelivery's included, so one the
// worker never heard of, from before the story was the relay's, isn't told now.
export const COMMENT_WINDOW_MS = 10 * 60_000;

// The owner's comments on a story that a delivery at `at` may be for, as `ownerCommented`,
// which `readComment` tells apart from a mention. Each is keyed by the comment, not the
// delivery, so the intake takes it once however many deliveries bring it, and two in one
// delivery are two. Only a comment's number, its author's ID and its time are read, never
// its text.
export function fromStoryComments(comments: unknown[], story: number, deliveryId: string, at: string, ownerMemberId: string): OwnerCommented[] {
  const atMs = Date.parse(at);
  if (!ownerMemberId || !WEBHOOK_DELIVERY.test(deliveryId) || Number.isNaN(atMs)) return [];
  const events: OwnerCommented[] = [];
  for (const raw of comments) {
    const c = raw as { id?: unknown; author?: { id?: unknown } | null; deleted?: unknown; created_at?: unknown } | null;
    const id = storyId(c?.id);
    const created = shortcutTime(c?.created_at);
    if (id === null || created === null || c?.deleted !== false || c.author?.id !== ownerMemberId) continue;
    if (Math.abs(Date.parse(created) - atMs) > COMMENT_WINDOW_MS) continue;
    events.push({ deliveryId: `sc-comment:${id}`, kind: "ownerCommented", issueId: shortcutKey(story), commentId: String(id), at: created });
  }
  return events;
}

// A change's values by ID: a member's UUID or a state's number, bare or as a slim reference.
function ids(values: ShortcutChangeValue[] | undefined): string[] {
  const out: string[] = [];
  for (const value of Array.isArray(values) ? values : []) {
    const id = value !== null && typeof value === "object" ? value.id : value;
    if ((typeof id === "string" && /^[A-Za-z0-9-]{1,64}$/.test(id)) || (typeof id === "number" && Number.isSafeInteger(id))) out.push(String(id));
  }
  return out;
}

// The machines' events from a delivery's story changes, as the relay maps them with the
// agent's own member ID. The agent leaving a story's owners is undelegation, whoever but the
// agent made it; joining them is the assigned session's (`fromShortcutSession`). A state
// change counts only for a state the owner mapped, Tolkster's own moves included, as Linear's
// are.
export function fromStoryChanges(changes: StoryChange[], deliveryId: string, at: string, actorMemberId: string | null, agentMemberId: string, states: StateMap): IssueEvent[] {
  if (!WEBHOOK_DELIVERY.test(deliveryId) || !agentMemberId) return [];
  const events: IssueEvent[] = [];
  for (const change of changes) {
    const role = change.stateId === null ? undefined : states.get(change.stateId);
    // An owners change alone says nothing of the state, which `delegateChanged` doesn't read.
    const issue = { state: role === undefined ? "unstarted" : role === "review" ? "started" : role, priority: null, parentId: null };
    const base = { deliveryId, issueId: shortcutKey(change.story), at, issue };
    const removed = change.ownersRemoved.includes(agentMemberId) && !change.ownersAdded.includes(agentMemberId);
    if (removed && actorMemberId !== agentMemberId) events.push({ ...base, kind: "delegateChanged", delegated: false, by: null });
    if (role !== undefined) events.push({ ...base, kind: "issueStateChanged", from: null });
  }
  return events;
}
