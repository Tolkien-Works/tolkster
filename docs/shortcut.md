# Shortcut

The owner delegates a Shortcut story by assigning the Tolkster agent, which makes it a
co-owner; a mention of it is a conversation. Its adapter (`src/worker/shortcut/`) turns
Shortcut's deliveries into the same events as Linear's, with `shortcut:<number>` keys, into
the same relay, so work from both trackers shares one coordinator and its slots. Epics,
triage, chains and the rebuild are Linear's alone.

- **Sessions** (`session.created`, `session.prompted`) are the work: a start, a prompt or,
  by its `stop` signal, a stop. Shortcut opens a session per assignment, so an assigned
  session carries its delegation, at its own time. The Worker answers with the phrases of [voice](voice.md) as
  an ephemeral thought, or AWAY as a thought that stays (a response closes the turn the answer
  follows in), posted in the session's `turn`. The relay's
  own posts (AWAY at `quiet`, the chain refusal) use the newest turn kept or the refused
  event's, and without one, or the install, post nothing.
- **Observer deliveries** say who took the agent off a story and where the story moved. They
  fan out every change in the workspace, so only a story's `owners` or `workflow_state`
  change reaches the relay, or an empty or missing diff, a possible comment: on a story the
  relay knows, the owner's comments from within a minute are `ownerCommented`.
- **States** are the owner's mapping, `SHORTCUT_STATES`, a JSON object of workflow state ID
  to `backlog`, `unstarted`, `started`, `review`, `completed` or `canceled`: Shortcut's own
  types are only unstarted, started and done. A state not in it makes no event.
- **A story's repo** is the [`repos`](setup.md#6-orca-repos-and-tolkster-listen) entry
  listing one of its custom-field value IDs, read afresh at each action, never from a delivery.
  Values reaching several entries ask which instead of `noRepo`'s error, the options those
  repos' names: the request ends, holding no slot, and the owner's reply starts it there.
- **A refused assignment** leaves the agent among the story's owners, and no rebuild reads
  stories: the owner unassigns and reassigns it.
- **The install** is OAuth, for one workspace. `/oauth/shortcut/callback` trades the code
  for the tokens, which the relay keeps and alone refreshes, one refresh at a time, keeping
  any rotated refresh token, then turns on the agent's sessions, without which Shortcut
  opens none. `/token`'s `for: "shortcut"` hands its access token, the
  workspace's slug, both member IDs and `SHORTCUT_STATES` to `listen` and worker hosts
  alike: no machine holds Shortcut's credentials or a copy of the mapping.
- **The CLI** (`cli/src/shortcut.rs`) acts on a story through the ports, picked by the
  tracker its launch carried ([CLI](cli.md#the-owner-and-sessions)), `listen`'s
  `shortcut:<n>`, or the key a command names.
  Activities go in the session's `turn`, keyed by their ID, an action as a thought; a state
  moves to the one mapped to its role. A read carries the story's blockers (`blocks` links;
  one in an unmapped state finishes once completed or archived) and priority (the `priority`
  field, ranked 1 to 4 as Linear's). A comment mentioning the agent or answering its comment
  opened a session, so it is a mention. The hook's ticks keep a busy session from going
  stale. Shortcut keeps no history and lists no story's sessions, so a story's read says
  `aged`, keeping who its session's event named, and a reap counts it Tolkster's only while
  the agent owns it. Its worker opens a PR, as `land` refuses a story.

## Settings

The Worker secrets are `ShortcutEnv`'s. Unset, the webhook and the install answer 503, and
`/token` says Shortcut isn't installed. The webhook is `/webhooks/shortcut`, the redirect
`/oauth/shortcut/callback`.

## Invariants

- A delivery counts only once `ShortcutWebhookClient` has verified its signature over the
  timestamp, delivery ID and body, its timestamp within 300 s and its workspace.
- A session counts only when the owner's member ID started it, and a prompt only when the
  owner wrote it there, so an assignment counts only as the owner's session. The agent leaving
  `owners` is undelegation, whoever but the agent made it.
- An event's `id` is its delivery ID, reused on Shortcut's retries, which the intake dedupes.
- A story session's owner is `/token`'s `ownerMemberId` alone: without it, none is.
- A command's key carries its tracker and its identifier picks its worktree, so both name one
  issue, a story's number in both, or it ends `failed`.
- Only a key a person wrote is read for its tracker, and no repo entry takes a team keyed `SC`.
- A story's comment counts only as the owner's and undeleted, checked by the Worker and again
  by `readComment`, and the intake takes it once, by its own key.
- A Shortcut answer not in v4's shape (`entity`, `entities` or the agent API's `data`, a
  story's ID) fails its call, never reads as empty.
- The CLI resends a Shortcut call only when it is a read, a keyed activity or a versioned
  PATCH: never a comment.
- A 409 on an activity counts as posted only when the session holds it: a closed turn gives one too.
- Among several repos, only the owner's newest prompt in the request's session naming one
  picks it.
- An install for any workspace but `SHORTCUT_WORKSPACE_ID` is refused, and the tokens never
  reach a log line.
