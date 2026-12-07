// The ports' live implementations (ports.rs), which `listen` carries commands out through, a
// worker's setup reads the tracker with and every command posts with: above the workflows, as
// each calls down into one.

use std::sync::{Arc, OnceLock};

use ureq::Agent;

use crate::cli::{CONVERSATION_ENV, ISSUE_ENV, THREAD_ENV, TRACKER_ENV, WORKTREE_ENV, env};
use crate::error::Error;
use crate::issue_state::{self, Started};
use crate::linear::{self, Reply, with_token};
use crate::tracker::{ActivityInput, CreatedIssue, IssueInput, IssueRef, PlanInput, Relation, Review, StateType};
use crate::config::{files, owner};
use crate::plain::{self, CommandId, Id, IssueKey};
use crate::shortcut::{self, Role};
use crate::ports::{Begun, Calls, Candidate, CommentFacts, CommentKind, IssueFacts, Machines, Reaped, Tracker, TriageQueue, comment_facts};
use crate::post;
use crate::request::{Issue, MANUAL_MERGE_LABEL, Session, Thread};
use crate::runtime::Shared;
use crate::sessions::{self, Bodies, ClosedRead, Read, Tolksters};
use crate::state::State;
use crate::triage;

// `seen` is `Progress::ended` as read before the settings the ask decides on.
pub struct Recipes<'a> {
    pub agent: &'a Agent,
    pub shared: &'a Arc<Shared>,
    pub seen: usize,
    pub beat: &'a dyn Fn(),
}

impl Machines for Recipes<'_> {
    fn making(&self) -> bool {
        self.shared.recipes.making()
    }
    fn make(&self, repo: &str, asked: &CommandId) -> Begun {
        crate::recipe::spawn(self.agent, self.shared, repo, asked, self.seen)
    }
    fn wake(&self, name: &str, asked: &CommandId) -> Begun {
        crate::recipe::spawn_wake(self.shared, name, asked, self.seen)
    }
    fn suspend(&self, name: &str, host: &str, rests: &mut dyn FnMut() -> Result<bool, Error>) -> Result<bool, Error> {
        crate::recipe::sleep::suspend(self.shared, name, host, rests)
    }
    fn update(&self, name: &str, revision: &str) -> Result<bool, Error> {
        crate::recipe::update::update(self.shared, name, revision)
    }
    fn retire(&self, name: &str, reaped: &mut Reaped) -> Result<bool, Error> {
        crate::recipe::retire::retire(self.agent, self.shared, name, self.seen, reaped, self.beat)
    }
}

// `with_token` written out in place, so a `#[track_caller]` method's caller reaches the log of
// the call it makes (`linear::cost::site`), which a closure would hide.
macro_rules! as_app {
    ($agent:expr, $token:ident => $call:expr) => {{
        let mut tries = linear::Tries::default();
        loop {
            let token = tries.token($agent)?;
            let answer = {
                let $token: &str = &token;
                $call
            };
            if let Some(answer) = tries.answer(token, answer) {
                break answer;
            }
        }
    }};
}

// Linear as the app, on its token alone: what every command posts and writes through.
pub struct Linear<'a>(pub &'a Agent);

impl Calls for Linear<'_> {
    #[track_caller]
    fn post(&self, input: &ActivityInput) -> Result<String, Error> {
        as_app!(self.0, token => linear::create_activity(self.0, token, input))
    }
    #[track_caller]
    fn post_all(&self, inputs: &[&ActivityInput]) -> Result<(), Error> {
        as_app!(self.0, token => linear::create_activities(self.0, token, inputs))
    }
    #[track_caller]
    fn activity_held(&self, id: &str) -> Result<bool, Error> {
        sessions::activity_held(self.0, id)
    }
    #[track_caller]
    fn activities_held(&self, ids: &[String]) -> Result<Vec<bool>, Error> {
        sessions::activities_held(self.0, ids)
    }
    #[track_caller]
    fn comment_held(&self, id: &str) -> Result<bool, Error> {
        sessions::comment_held(self.0, id)
    }
    #[track_caller]
    fn set_plan(&self, input: &PlanInput) -> Result<(), Error> {
        as_app!(self.0, token => linear::update_plan(self.0, token, input))
    }
    #[track_caller]
    fn add_link(&self, session_id: &str, label: &str, url: &str) -> Result<(), Error> {
        as_app!(self.0, token => linear::add_session_link(self.0, token, session_id, label, url))
    }
    #[track_caller]
    fn session(&self, session_id: &str, records: Option<&State>, what: Read) -> Result<Session, Error> {
        as_app!(self.0, token => sessions::read(self.0, token, records, session_id, what))
    }
    #[track_caller]
    fn comment(&self, issue_id: &str, parent: Option<&str>, body: &str, id: Option<&str>) -> Result<Reply, Error> {
        as_app!(self.0, token => linear::create_comment(self.0, token, issue_id, parent, body, id))
    }
    #[track_caller]
    fn edit_comment(&self, comment_id: &str, body: &str) -> Result<(), Error> {
        as_app!(self.0, token => linear::update_comment(self.0, token, comment_id, body))
    }
    #[track_caller]
    fn issue_ref(&self, id: &str) -> Result<IssueRef, Error> {
        as_app!(self.0, token => sessions::lookup::issue_ref(self.0, token, id))
    }
    #[track_caller]
    fn create_issue(&self, input: &IssueInput) -> Result<CreatedIssue, Error> {
        as_app!(self.0, token => linear::create_issue(self.0, token, linear::issue_input(input)))
    }
    #[track_caller]
    fn update_issue(&self, issue_id: &str, input: &IssueInput) -> Result<(), Error> {
        as_app!(self.0, token => linear::update_issue(self.0, token, issue_id, linear::issue_input(input)))
    }
    #[track_caller]
    fn relate(&self, relation: Relation, a: &str, b: &str) -> Result<(), Error> {
        as_app!(self.0, token => linear::relate(self.0, token, relation, a, b))
    }
    #[track_caller]
    fn unrelate(&self, relation_id: &str) -> Result<(), Error> {
        as_app!(self.0, token => linear::delete_relation(self.0, token, relation_id))
    }
    #[track_caller]
    fn create_label(&self, name: &str, team_id: Option<&str>, group: bool, parent_id: Option<&str>) -> Result<String, Error> {
        as_app!(self.0, token => linear::create_label(self.0, token, name, team_id, group, parent_id))
    }
    #[track_caller]
    fn download(&self, url: &str, max_bytes: u64) -> Result<(String, Vec<u8>), Error> {
        linear::download(self.0, url, max_bytes)
    }
    #[track_caller]
    fn in_review(&self, issue_id: &str) -> Result<Review, Error> {
        as_app!(self.0, token => issue_state::in_review(self.0, token, issue_id))
    }
    #[track_caller]
    fn complete(&self, issue_id: &str) -> Result<bool, Error> {
        as_app!(self.0, token => issue_state::complete_issue(self.0, token, issue_id))
    }
    #[track_caller]
    fn guarded_update(&self, issue_id: &str, decide: &mut dyn FnMut(StateType) -> Result<Option<IssueInput>, Error>) -> Result<bool, Error> {
        as_app!(self.0, token => issue_state::guarded_update(self.0, token, issue_id, |current| Ok(decide(current.state_type)?.as_ref().map(linear::issue_input))))
    }
}

// Shortcut as the agent app, on the install's token the Worker hands out (shortcut.rs): what a
// worker's commands on a story post and write through. An issue is a story by its number; what
// is Linear's alone (filing, relations, labels, uploads, editing a comment) is refused.
pub struct Shortcut<'a>(pub &'a Agent);

fn linear_only(what: &str) -> Error {
    Error::Usage(format!("{what} is Linear's alone: a Shortcut story has none"))
}

impl Calls for Shortcut<'_> {
    fn post(&self, input: &ActivityInput) -> Result<String, Error> {
        shortcut::post(self.0, input)
    }
    fn post_all(&self, inputs: &[&ActivityInput]) -> Result<(), Error> {
        inputs.iter().try_for_each(|input| shortcut::post(self.0, input).map(drop))
    }
    // An activity's ID is Shortcut's own, never Tolkster's, but its idempotency key is the ID
    // Tolkster chose: posting it again posts nothing more, so none counts as held.
    fn activity_held(&self, _: &str) -> Result<bool, Error> {
        Ok(false)
    }
    fn activities_held(&self, ids: &[String]) -> Result<Vec<bool>, Error> {
        Ok(vec![false; ids.len()])
    }
    fn comment_held(&self, _: &str) -> Result<bool, Error> {
        Ok(false)
    }
    fn set_plan(&self, input: &PlanInput) -> Result<(), Error> {
        shortcut::set_plan(self.0, input)
    }
    fn add_link(&self, session_id: &str, label: &str, url: &str) -> Result<(), Error> {
        shortcut::add_link(self.0, session_id, label, url)
    }
    fn session(&self, session_id: &str, records: Option<&State>, what: Read) -> Result<Session, Error> {
        shortcut::read::read_session(self.0, session_id, records, what, &owner(&files()?)?)
    }
    fn comment(&self, issue_id: &str, parent: Option<&str>, body: &str, id: Option<&str>) -> Result<Reply, Error> {
        shortcut::comment(self.0, issue_id, parent, body, id)
    }
    fn edit_comment(&self, _: &str, _: &str) -> Result<(), Error> {
        Err(linear_only("editing a comment"))
    }
    fn issue_ref(&self, id: &str) -> Result<IssueRef, Error> {
        let story = shortcut::story(self.0, id)?;
        Ok(IssueRef { id: story.id.to_string(), identifier: format!("sc-{}", story.id) })
    }
    fn create_issue(&self, _: &IssueInput) -> Result<CreatedIssue, Error> {
        Err(linear_only("filing an issue"))
    }
    fn update_issue(&self, issue_id: &str, input: &IssueInput) -> Result<(), Error> {
        shortcut::update_story(self.0, issue_id, &shortcut::story_change(input)?)
    }
    fn relate(&self, _: Relation, _: &str, _: &str) -> Result<(), Error> {
        Err(linear_only("a relation"))
    }
    fn unrelate(&self, _: &str) -> Result<(), Error> {
        Err(linear_only("a relation"))
    }
    fn create_label(&self, _: &str, _: Option<&str>, _: bool, _: Option<&str>) -> Result<String, Error> {
        Err(linear_only("a label"))
    }
    fn download(&self, _: &str, _: u64) -> Result<(String, Vec<u8>), Error> {
        Err(linear_only("an upload"))
    }
    // Moved to review from any state before it the owner mapped; a state not in the mapping
    // is left, as its place is unknown.
    fn in_review(&self, issue_id: &str) -> Result<Review, Error> {
        let before = |role: Option<Role>| matches!(role, Some(Role::Backlog | Role::Unstarted | Role::Started));
        Ok(match shortcut::move_story(self.0, issue_id, Role::Review, before)? {
            Some(true) => Review::Moved,
            Some(false) => Review::Unchanged,
            None => Review::NoReviewState,
        })
    }
    fn complete(&self, issue_id: &str) -> Result<bool, Error> {
        let unfinished = |role: Option<Role>| !matches!(role, Some(Role::Completed | Role::Canceled));
        Ok(shortcut::move_story(self.0, issue_id, Role::Completed, unfinished)?.unwrap_or(false))
    }
    fn guarded_update(&self, issue_id: &str, decide: &mut dyn FnMut(StateType) -> Result<Option<IssueInput>, Error>) -> Result<bool, Error> {
        let install = shortcut::install(self.0, None)?;
        let story = shortcut::story(self.0, issue_id)?;
        let Some(input) = decide(shortcut::state_type(&story, &install))? else { return Ok(false) };
        self.update_issue(issue_id, &input).map(|()| true)
    }
}

// A conversation turn's tracker, set once by `tolkster converse` for its own reads; the
// commands its Claude runs read it from TRACKER_ENV.
static TURN_TRACKER: OnceLock<plain::Tracker> = OnceLock::new();

pub fn turn_on(tracker: plain::Tracker) {
    let _ = TURN_TRACKER.set(tracker);
}

pub fn turn_tracker() -> Option<plain::Tracker> {
    TURN_TRACKER.get().copied()
}

// The tracker a command that names no issue acts on: the one its launch carried, a worker's or
// a conversation turn's (TRACKER_ENV), never read from a key. Only the owner's own checkout,
// which nothing launched, acts on Linear without one.
pub fn worker_tracker() -> Result<plain::Tracker, Error> {
    let launched = [WORKTREE_ENV, ISSUE_ENV, CONVERSATION_ENV, THREAD_ENV].into_iter().any(|name| env(name).is_some());
    tracker_of(turn_tracker().map(|tracker| tracker.name().to_string()).or_else(|| env(TRACKER_ENV)), launched)
}

// A launch without its tracker, or with one that isn't, fails: taking Linear would read and
// post on the wrong tracker.
pub fn tracker_of(carried: Option<String>, launched: bool) -> Result<plain::Tracker, Error> {
    match carried {
        Some(name) => plain::Tracker::named(&name).ok_or_else(|| Error::Failed(format!("{TRACKER_ENV} isn't linear or shortcut"))),
        None if launched => Err(Error::Failed(format!("{TRACKER_ENV} isn't set, so this launch's tracker is unknown"))),
        None => Ok(plain::Tracker::Linear),
    }
}

// What a command posts and writes through, on `tracker`.
pub fn calls_on(agent: &Agent, tracker: plain::Tracker) -> Box<dyn Calls + '_> {
    match tracker {
        plain::Tracker::Linear => Box::new(Linear(agent)),
        plain::Tracker::Shortcut => Box::new(Shortcut(agent)),
    }
}

// A worker's command's, on its own issue's tracker.
pub fn calls(agent: &Agent) -> Result<Box<dyn Calls + '_>, Error> {
    Ok(calls_on(agent, worker_tracker()?))
}

// The story an issue's ID names, when it is one: `sc-<n>`, in any case.
pub fn story_of(id: &str) -> Option<IssueKey> {
    IssueKey::parse(id).filter(|key| key.written_tracker() == plain::Tracker::Shortcut)
}

// Linear as the app, with Tolkster's records the sessions' reads carry, and the claims a
// reply is posted under.
pub struct LinearApp<'a> {
    pub agent: &'a Agent,
    pub state: &'a State<'a>,
    pub owner_id: &'a str,
    pub started: &'a Started,
}

// What `listen` reads of a session: its issue, with no prompts, which nothing it decides reads.
const LISTEN_READ: Read = Read::Full { activities: 0, bodies: Bodies::Skip };
const PROMPTS_READ: Read = Read::Full { activities: 10, bodies: Bodies::Read };

impl Tracker for LinearApp<'_> {
    fn session(&self, session_id: &Id) -> Result<Session, Error> {
        Linear(self.agent).session(session_id, None, LISTEN_READ)
    }
    fn prompts(&self, session_id: &Id) -> Result<Session, Error> {
        Linear(self.agent).session(session_id, None, PROMPTS_READ)
    }
    fn session_with_record(&self, session_id: &Id) -> Result<Session, Error> {
        Linear(self.agent).session(session_id, Some(self.state), LISTEN_READ)
    }
    fn session_issue(&self, session_id: &Id) -> Result<Option<String>, Error> {
        let session = Linear(self.agent).session(session_id, None, Read::Owner)?;
        Ok(session.issue.map(|issue| issue.id))
    }
    fn issue(&self, identifier: &IssueKey) -> Result<IssueFacts, Error> {
        let (issue, updated_at, sessions, viewer_id) = sessions::read_issue_facts(self.agent, identifier)?;
        Ok(IssueFacts { issue, updated_at, sessions, viewer_id })
    }
    fn comment(&self, _: &IssueKey, comment_id: &Id) -> Result<Option<CommentFacts>, Error> {
        Ok(comment_facts(&sessions::read_comment(self.agent, comment_id, Some(self.owner_id))?, self.owner_id))
    }
    fn thread(&self, root: &Id) -> Result<Result<Thread, &'static str>, Error> {
        sessions::read_thread(self.agent, root, self.owner_id, Bodies::Skip)
    }
    fn identifiers(&self, issue_ids: &[Id]) -> Result<Vec<String>, Error> {
        sessions::identifiers(self.agent, issue_ids)
    }
    fn manual_merge(&self, issue_id: &Id) -> Result<bool, Error> {
        sessions::manual_merge(self.agent, issue_id)
    }
    fn description_edits(&self, issue_id: &Id) -> Result<Vec<String>, Error> {
        sessions::description_edits(self.agent, issue_id)
    }
    fn post_once(&self, key: &str, input: ActivityInput) -> Result<(), Error> {
        post::post_once(&Linear(self.agent), key, input)
    }
    fn send(&self, input: &ActivityInput) -> Result<(), Error> {
        Linear(self.agent).post(input).map(|_| ())
    }
    fn reply_once(&self, issue_id: &Id, root: &Id, body: &str, key: &str) -> Result<bool, Error> {
        post::reply_once(&Linear(self.agent), issue_id, root, body, key).map(|reply| reply.is_some())
    }
    fn tolksters(&self, identifiers: &[IssueKey]) -> Result<Tolksters, Error> {
        tolksters_of(self.agent, identifiers, self.owner_id)
    }
    fn closed(&self, issue_id: &Id) -> Result<ClosedRead, Error> {
        sessions::read_closed(self.agent, issue_id)
    }
    fn triage_queue(&self) -> Result<TriageQueue, Error> {
        let (nodes, viewer_id) = sessions::read_triage_queue(self.agent)?;
        // One whose identifier isn't plain is no candidate.
        Ok(TriageQueue { candidates: nodes.iter().filter_map(|n| triage::parse_candidate(n).ok()).collect(), viewer_id })
    }
    fn issues_closed(&self, issue_ids: &[Id]) -> Result<Vec<(Id, Candidate)>, Error> {
        let nodes = sessions::read_triage_issues(self.agent, issue_ids)?;
        Ok(nodes.iter().filter_map(|n| Some((Id::parse(&n.id)?, triage::parse_candidate(&n.issue).ok()?))).collect())
    }
    fn state_histories(&self, identifiers: &[IssueKey]) -> Result<Vec<bool>, Error> {
        Ok(sessions::state_histories(self.agent, identifiers)?.iter().map(triage::filed_in_triage).collect())
    }
    fn start_issue(&self, issue: &Issue) -> Result<(), Error> {
        with_token(self.agent, |token| issue_state::start_issue(self.agent, token, self.started, issue)).map(|_| ())
    }
    fn release_issue(&self, issue_id: &Id) -> Result<(), Error> {
        issue_state::release_issue(self.agent, issue_id)
    }
}

// Which of these issues are Tolkster's, and whether each is finished, on either tracker: a
// host's worktrees may be on both. Linear's in one read (`sessions::tolksters_issues`), each
// story alone (`shortcut::read::now`), keyed as asked. A story that can't be read, deleted or
// with Shortcut uninstalled, is left out, as Linear leaves out an issue it can't find: its
// worktree is kept, and the rest of the host's reap goes on. A spent budget or an outage
// fails the read, so a reap waiting on it is tried again rather than done.
pub fn tolksters_of(agent: &Agent, identifiers: &[IssueKey], owner_id: &str) -> Result<Tolksters, Error> {
    let (stories, issues): (Vec<&IssueKey>, Vec<&IssueKey>) = identifiers.iter().partition(|key| key.written_tracker() == plain::Tracker::Shortcut);
    let issues: Vec<IssueKey> = issues.into_iter().cloned().collect();
    let mut tolksters = if issues.is_empty() { Tolksters::new() } else { sessions::tolksters_issues(agent, &issues, owner_id)? };
    let Some(install) = (if stories.is_empty() { None } else { passing(shortcut::install(agent, None))? }) else { return Ok(tolksters) };
    for key in stories {
        if let Some(now) = passing(shortcut::story(agent, key.as_str()))?.and_then(|story| shortcut::read::now(&story, &install)) {
            tolksters.insert(key.to_string(), now);
        }
    }
    Ok(tolksters)
}

// A read that failed for good as None; a spent budget or an outage as the error.
fn passing<T>(read: Result<T, Error>) -> Result<Option<T>, Error> {
    match read {
        Err(error @ (Error::RateLimited { .. } | Error::Unavailable(_))) => Err(error),
        read => Ok(read.ok()),
    }
}

// Shortcut as the agent app, for `listen`'s commands on a story and a story's worker's setup:
// an issue is a story by its number. Triage, chains, notes, a completed issue's context and
// description history are Linear's alone, and refused or read as none.
pub struct ShortcutApp<'a> {
    pub agent: &'a Agent,
    pub state: &'a State<'a>,
    pub owner_id: &'a str,
}

fn none_on_a_story(what: &str) -> Error {
    Error::Failed(format!("{what} is Linear's alone: a story has none"))
}

impl Tracker for ShortcutApp<'_> {
    // Without its prompts, which nothing `listen` decides reads.
    fn session(&self, session_id: &Id) -> Result<Session, Error> {
        shortcut::read::read_session(self.agent, session_id, None, Read::Owner, self.owner_id)
    }
    fn prompts(&self, session_id: &Id) -> Result<Session, Error> {
        shortcut::read::read_session(self.agent, session_id, None, PROMPTS_READ, self.owner_id)
    }
    fn session_with_record(&self, session_id: &Id) -> Result<Session, Error> {
        shortcut::read::read_session(self.agent, session_id, Some(self.state), Read::Owner, self.owner_id)
    }
    fn session_issue(&self, session_id: &Id) -> Result<Option<String>, Error> {
        Ok(shortcut::read::own_session(self.agent, session_id)?.0.story().map(|n| n.to_string()))
    }
    // Shortcut lists no story's sessions, so the read names none (`shortcut::read::issue`).
    fn issue(&self, identifier: &IssueKey) -> Result<IssueFacts, Error> {
        let install = shortcut::install(self.agent, None)?;
        let story = shortcut::story(self.agent, identifier.as_str())?;
        let updated_at = story.updated_at.as_deref().map(shortcut::time).ok_or_else(|| Error::Failed(format!("{identifier} was read without its clock")))?;
        Ok(IssueFacts { issue: shortcut::read::issue_read(self.agent, &story, &install)?, updated_at, sessions: Vec::new(), viewer_id: install.member_id })
    }
    fn comment(&self, issue: &IssueKey, comment_id: &Id) -> Result<Option<CommentFacts>, Error> {
        use shortcut::read::CommentKind as Story;
        Ok(shortcut::read::comment_read(self.agent, issue.as_str(), comment_id.as_str())?.map(|read| CommentFacts {
            issue_id: read.story,
            kind: match read.kind {
                Story::Plain => CommentKind::Plain,
                Story::Mention => CommentKind::Mention,
                Story::Gone => CommentKind::Gone,
            },
            newest_owner_at: read.newest_owner_at,
            state: read.state,
        }))
    }
    fn thread(&self, _: &Id) -> Result<Result<Thread, &'static str>, Error> {
        Ok(Err("a story has no notes"))
    }
    fn identifiers(&self, issue_ids: &[Id]) -> Result<Vec<String>, Error> {
        Ok(issue_ids.iter().map(|id| format!("sc-{id}")).collect())
    }
    fn manual_merge(&self, issue_id: &Id) -> Result<bool, Error> {
        Ok(shortcut::story(self.agent, issue_id)?.labels.iter().any(|l| l.name.eq_ignore_ascii_case(MANUAL_MERGE_LABEL)))
    }
    fn description_edits(&self, _: &Id) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }
    fn post_once(&self, key: &str, input: ActivityInput) -> Result<(), Error> {
        post::post_once(&Shortcut(self.agent), key, input)
    }
    fn send(&self, input: &ActivityInput) -> Result<(), Error> {
        Shortcut(self.agent).post(input).map(drop)
    }
    fn reply_once(&self, _: &Id, _: &Id, _: &str, _: &str) -> Result<bool, Error> {
        Err(none_on_a_story("a note's thread"))
    }
    fn tolksters(&self, identifiers: &[IssueKey]) -> Result<Tolksters, Error> {
        tolksters_of(self.agent, identifiers, self.owner_id)
    }
    fn closed(&self, _: &Id) -> Result<ClosedRead, Error> {
        Err(none_on_a_story("a completed issue's context"))
    }
    fn triage_queue(&self) -> Result<TriageQueue, Error> {
        Err(none_on_a_story("triage"))
    }
    fn issues_closed(&self, _: &[Id]) -> Result<Vec<(Id, Candidate)>, Error> {
        Err(none_on_a_story("triage"))
    }
    fn state_histories(&self, _: &[IssueKey]) -> Result<Vec<bool>, Error> {
        Err(none_on_a_story("triage"))
    }
    // As Linear's: from before started, or back from review (`shortcut::starts`).
    fn start_issue(&self, issue: &Issue) -> Result<(), Error> {
        shortcut::move_story(self.agent, &issue.id, Role::Started, shortcut::starts).map(drop)
    }
    fn release_issue(&self, _: &Id) -> Result<(), Error> {
        Err(none_on_a_story("a chain"))
    }
}
