// A story and its session as the ports read an issue and a session (request.rs), and as `issue
// show` prints an issue (commands/show.rs). People are named as Tolkster names them: the
// owner's member ID, which only the Worker's settings say, as the owner's ID, so the owner check
// and the owner's messages read as Linear's do. What is Linear's alone (sub-issues, teams) a
// story has none of.

use serde_json::{Value, json};
use ureq::Agent;

use crate::config::repo_map::Place;
use crate::error::Error;
use crate::plain::TrackedId;
use crate::tracker::StateType;
use crate::request::{Activity as Prompt, Blocker, Issue, Session};
use crate::sessions::{IssueNow, Read};
use crate::state::State;
use crate::tracker::Kind;

use super::{Activity, Install, Role, Story, activities, comments, custom_fields, install, number_of, priority, role_of, session, state_type, story, story_comment, time};

// Who a member is to Tolkster: the owner, by the owner's ID, or the member as is.
pub struct People<'a> {
    pub owner_member: Option<&'a str>,
    pub owner_id: &'a str,
}

impl People<'_> {
    pub fn of(&self, member: &str) -> String {
        if self.owner_member == Some(member) { self.owner_id.into() } else { member.into() }
    }
}

pub fn issue(story: &Story, install: &Install) -> Issue {
    let state_type = state_type(story, install);
    Issue {
        id: story.id.to_string(),
        identifier: format!("sc-{}", story.id),
        url: story.app_url.clone(),
        branch_name: format!("sc-{}", story.id),
        state_type,
        team_id: None,
        delegate_id: story.owner_ids.iter().find(|o| **o == install.member_id).cloned(),
        // Routed by its custom fields' values alone (`repo_map::Place`).
        place: Place { values: story.custom_fields.iter().map(|f| f.value_id.clone()).filter(|v| !v.is_empty()).collect(), ..Place::default() },
        estimate: story.estimate,
        priority: 0,
        scale: None,
        labels: story.labels.iter().map(|l| l.name.clone()).collect(),
        created_at: story.created_at.as_deref().map(time).unwrap_or_default(),
        // Shortcut keeps no history Tolkster reads: a story reads as one whose history aged
        // out, so its read keeps who the delegation's own event said delegated it
        // (command/read.rs, `aged`), never `unknown`, which the machine waits out.
        delegated: None,
        undelegated_at: None,
        history_full: true,
        created_delegated_by: None,
        canceled_at: None,
        completed_at: story.completed_at.as_deref().filter(|_| state_type.is_finished()).map(time),
        blockers: Vec::new(),
        more_blockers: false,
        parent: None,
        children: Vec::new(),
        more_children: false,
        children_finished_at: None,
    }
}

// The stories that block it, each read for its state and clock, as `readIssue` sends a
// blocker, from every link when its own answer held only some; past MEMBERS it has more. One
// that can't be read fails the read, as an unseen blocker may be unfinished.
pub fn blockers(agent: &Agent, story: &Story, install: &Install) -> Result<(Vec<Blocker>, bool), Error> {
    const MEMBERS: usize = 50;
    let numbers = if story.more_links { super::blocked_by(agent, story.id)? } else { story.blocked_by.clone() };
    let mut blockers = Vec::new();
    for number in numbers.iter().take(MEMBERS) {
        let blocker = super::story(agent, &number.to_string())?;
        blockers.push(Blocker {
            identifier: format!("sc-{number}"),
            url: blocker.app_url.clone(),
            state_type: blocker_state(&blocker, install),
            id: Some(TrackedId::story(*number).to_string()),
            updated_at: blocker.updated_at.as_deref().map(time),
        });
    }
    Ok((blockers, numbers.len() > MEMBERS))
}

// A blocker's state: as the owner mapped it, else, in another workflow, finished once Shortcut
// says it is completed, or archived, which is how a story is dropped there.
pub fn blocker_state(blocker: &Story, install: &Install) -> StateType {
    match state_type(blocker, install) {
        StateType::Other if blocker.completed => StateType::Completed,
        StateType::Other if blocker.archived => StateType::Canceled,
        mapped => mapped,
    }
}

// The story as `readIssue` reads it: with its blockers, and its priority, from the
// workspace's fields when it has a value in any.
pub fn issue_read(agent: &Agent, story: &Story, install: &Install) -> Result<Issue, Error> {
    let mut read = issue(story, install);
    (read.blockers, read.more_blockers) = blockers(agent, story, install)?;
    if !story.custom_fields.is_empty() {
        read.priority = priority(story, &custom_fields(agent)?);
    }
    Ok(read)
}

// The session with its story, and its prompts, newest first, unless `what` reads only who
// owns it. A prompt is the only activity a person writes.
pub fn as_session(read: &super::Session, story: Option<&Story>, activities: &[Activity], install: &Install, people: &People) -> Session {
    let prompts = activities.iter().rev().filter(|a| a.content["type"] == "prompt").map(|a| Prompt {
        id: Some(a.id.clone()),
        created_at: time(&a.created_at),
        author_id: a.author_id.as_deref().map(|m| people.of(m)),
        kind: Kind::Prompt,
        body: a.content["body"].as_str().map(String::from),
        signal: a.signal.clone(),
    });
    Session {
        id: read.id.clone(),
        created_at: time(&read.created_at),
        creator_id: Some(people.of(&read.created_by)),
        app_user_id: Some(read.agent_member_id.clone()),
        issue: story.map(|story| issue(story, install)),
        mention: None,
        on_own_note: false,
        note_replies: Vec::new(),
        activities: prompts.collect(),
        more_activities: false,
        record: Default::default(),
        delegation: None,
    }
}

// The session, with the install: another agent app's is none of Tolkster's, whoever started
// it, and refused.
pub fn own_session(agent: &Agent, id: &str) -> Result<(super::Session, Install), Error> {
    let install = install(agent, None)?;
    let read = session(agent, id)?;
    if read.agent_member_id != install.member_id {
        return Err(Error::Failed(format!("session {id} isn't mine")));
    }
    Ok((read, install))
}

// The session as `what` reads it, with Tolkster's records of it when `records` is given.
pub fn read_session(agent: &Agent, id: &str, records: Option<&State>, what: Read, owner_id: &str) -> Result<Session, Error> {
    let (read, install) = own_session(agent, id)?;
    let story = read.story().map(|n| story(agent, &n.to_string())).transpose()?;
    let activities = if matches!(what, Read::Owner) { Vec::new() } else { activities(agent, id)? };
    let people = People { owner_member: install.owner_member_id.as_deref(), owner_id };
    let mut session = as_session(&read, story.as_ref(), &activities, &install, &people);
    if let Some(state) = records {
        session.record = state.read(std::slice::from_ref(&session.id))?.remove(&session.id).flatten().unwrap_or_default();
    }
    Ok(session)
}

// What the story is to a reap (`sessions::tolksters_issues`): None unless the agent is among
// its owners, as Shortcut lists no story's sessions. Its end is its completion's time, or a
// cancelled one's last change, which only moves later, so a worktree is kept, never lost.
pub fn now(story: &Story, install: &Install) -> Option<IssueNow> {
    story.owner_ids.contains(&install.member_id).then(|| {
        let at = |t: &Option<String>| t.as_deref().map(time);
        match role_of(story, install) {
            Some(Role::Completed) => at(&story.completed_at).map_or(IssueNow::Open, IssueNow::Completed),
            Some(Role::Canceled) => at(&story.updated_at).map_or(IssueNow::Open, IssueNow::Cancelled),
            _ => IssueNow::Open,
        }
    })
}

// The story as `issue show` and `start` print an issue: in the shape of Linear's answer, which
// `show::render` picks from, with its comments when asked.
pub fn shown(story: &Story, comments: Option<&[Value]>, install: &Install, people: &People) -> Value {
    let role = role_of(story, install);
    let mut shown = json!({
        "id": story.id.to_string(), "identifier": format!("sc-{}", story.id), "title": story.name, "url": story.app_url,
        "description": story.description,
        "state": { "name": role.map(|r| r.name()), "type": role.map_or("other", |r| r.type_name()) },
        "labels": { "nodes": story.labels.iter().map(|l| json!({ "name": l.name })).collect::<Vec<_>>() },
        "estimate": story.estimate, "branchName": format!("sc-{}", story.id),
        "delegate": story.owner_ids.iter().find(|o| **o == install.member_id).map(|id| json!({ "id": id, "name": null })),
        "relations": { "nodes": [] }, "inverseRelations": { "nodes": [] },
        "createdAt": story.created_at.as_deref().map(time), "updatedAt": story.updated_at.as_deref().map(time), "completedAt": story.completed_at.as_deref().map(time),
    });
    if let Some(comments) = comments {
        shown["comments"] = json!({ "nodes": comments.iter().filter(|c| c["deleted"].as_bool() != Some(true)).map(|c| shown_comment(c, people)).collect::<Vec<_>>() });
    }
    shown
}

// A v4 comment: its author and its thread's parent are references.
fn shown_comment(comment: &Value, people: &People) -> Value {
    let at = |key: &str| comment[key].as_str().map(time);
    json!({
        "id": number_of(&comment["id"]), "body": comment["text"], "createdAt": at("created_at"), "updatedAt": at("updated_at"),
        "parent": number_of(&comment["parent_comment"]["id"]).map(|id| json!({ "id": id })),
        "user": comment["author"]["id"].as_str().map(|m| json!({ "id": people.of(m), "displayName": null })),
    })
}

fn owners(comment: &Value, install: &Install) -> bool {
    install.owner_member_id.is_some() && comment["author"]["id"].as_str() == install.owner_member_id.as_deref() && comment["deleted"].as_bool() == Some(false)
}

// What a story's comment is to `readComment` (ports::CommentKind's plain, mention and gone).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CommentKind {
    Plain,
    Mention,
    Gone,
}

pub struct CommentRead {
    pub story: Option<String>,
    pub kind: CommentKind,
    pub newest_owner_at: Option<String>,
    pub state: StateType,
}

// What a story's comment is, with the comment it answers, if any.
pub fn story_comment_kind(comment: &Value, parent: Option<&Value>, install: &Install) -> CommentKind {
    let agent = Some(install.member_id.as_str());
    let mentions = comment["mentioned_members"]["entities"].as_array().is_some_and(|members| members.iter().any(|m| m["id"].as_str() == agent));
    if !owners(comment, install) {
        CommentKind::Gone
    } else if mentions || parent.is_some_and(|p| p["author"]["id"].as_str() == agent) {
        CommentKind::Mention
    } else {
        CommentKind::Plain
    }
}

// A story's comment as `readComment` reads it. The owner's is plain, unless it mentions the
// agent or answers one of the agent's comments: Shortcut opens a session for each of those,
// which passes it on, so it is a mention. A deleted one, or anyone else's, is gone. Only a
// plain one is given the time of the owner's newest comment, which only it is checked against.
pub fn comment_read(agent: &Agent, story_id: &str, comment_id: &str) -> Result<Option<CommentRead>, Error> {
    let install = install(agent, None)?;
    let Some(comment) = story_comment(agent, story_id, comment_id)? else { return Ok(None) };
    let story = story(agent, story_id)?;
    let parent = match number_of(&comment["parent_comment"]["id"]) {
        Some(parent) => story_comment(agent, story_id, &parent)?,
        None => None,
    };
    let kind = story_comment_kind(&comment, parent.as_ref(), &install);
    let newest_owner_at = match kind {
        CommentKind::Plain => comments(agent, story_id)?.iter().chain([&comment]).filter(|c| owners(c, &install)).filter_map(|c| c["created_at"].as_str().map(time)).max(),
        _ => None,
    };
    Ok(Some(CommentRead { story: number_of(&comment["story"]["id"]), kind, newest_owner_at, state: state_type(&story, &install) }))
}

// A story as `issue show` reads it, with its comments when asked.
pub fn story_shown(agent: &Agent, id: &str, with_comments: bool, owner_id: &str) -> Result<Value, Error> {
    let install = install(agent, None)?;
    let story = story(agent, id)?;
    let comments = with_comments.then(|| comments(agent, id)).transpose()?;
    Ok(shown(&story, comments.as_deref(), &install, &People { owner_member: install.owner_member_id.as_deref(), owner_id }))
}

// The session's story with its comments, as `tolkster start` reads it: None for an epic's.
pub fn session_story(agent: &Agent, session_id: &str, owner_id: &str) -> Result<Option<Value>, Error> {
    match session(agent, session_id)?.story() {
        Some(n) => story_shown(agent, &n.to_string(), true, owner_id).map(Some),
        None => Ok(None),
    }
}
