# Shortcut

The owner delegates a Shortcut story by assigning the Tolkster agent, which makes it a
co-owner; a mention of it is a conversation. Its adapter (`src/worker/shortcut/`) turns
Shortcut's deliveries into the same events as Linear's, with `shortcut:<number>` keys, into
the same relay, so work from both trackers shares one coordinator and its slots. Epics,
triage, chains, blockers and priority are Linear's alone.

- **Sessions** (`session.created`, `session.prompted`) are the work: a start, a prompt or,
  by its `stop` signal, a stop. The Worker answers with the phrases of [voice](voice.md) as
  an ephemeral thought, or AWAY as a response, posted in the session's `turn`.
- **Observer deliveries** say who assigned the agent and where the story moved. They fan out
  every change in the workspace, so only a story's `owners` or `workflow_state` change reaches
  the relay, and the agent's own writes are skipped by `actor.member_id`.
- **States** are the owner's mapping, `SHORTCUT_STATES`, a JSON object of workflow state ID
  to `backlog`, `unstarted`, `started`, `review`, `completed` or `canceled`: Shortcut's own
  types are only unstarted, started and done. A state not in it makes no event.
- **The install** is OAuth, for one workspace. `/oauth/shortcut/callback` trades the code
  for the tokens, which the relay keeps and alone refreshes, one refresh at a time, keeping
  any rotated refresh token. `/token`'s `for: "shortcut"` hands its access token, the
  workspace's slug and the agent's member ID to `listen` and worker hosts alike: no machine
  holds Shortcut's credentials.

## Settings

Worker secrets: `SHORTCUT_CLIENT_ID`, `SHORTCUT_CLIENT_SECRET`, `SHORTCUT_WEBHOOK_SECRET`,
`SHORTCUT_WORKSPACE_ID`, `SHORTCUT_OWNER_MEMBER_ID` and `SHORTCUT_STATES`. Unset, the
webhook and the install answer 503, and `/token` says Shortcut isn't installed. The
agent app's webhook is `/webhooks/shortcut`, its redirect `/oauth/shortcut/callback`.

## Invariants

- A delivery counts only once `ShortcutWebhookClient` has verified its signature over the
  timestamp, delivery ID and body, its timestamp within 300 s and its workspace.
- A session counts only when the owner's member ID started it, and a prompt only when the
  owner wrote it there; an assignment only when the owner made it. Leaving `owners` is
  undelegation, whoever made it.
- An event's `id` is its delivery ID, reused on Shortcut's retries, which the intake dedupes.
- An install for any workspace but `SHORTCUT_WORKSPACE_ID` is refused, and the tokens never
  reach a log line.
