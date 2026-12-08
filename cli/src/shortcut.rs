// Shortcut's v4 REST API as the agent app (docs/shortcut.md): every call the CLI makes there,
// on the install's access token, which only the Worker holds and refreshes (trade::shortcut).
// A story is named by its number, as its key `sc-<n>` carries it, and a person by member ID.
// What Shortcut answers is untrusted: an error names the call and its status, never the body.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::Agent;
use ureq::http::Method;

use crate::config::files;
use crate::error::Error;
use crate::http::{retried, send_json, url_part};
use crate::json::decode;
use crate::linear::Reply;
use crate::plain::Id;
use crate::state::new_uuid;
use crate::sync::lock;
use crate::time::{instant, iso, now_iso, now_ms};
use crate::trade;
use crate::tracker::{ActivityContent, ActivityInput, IssueInput, PlanInput, StateType};

pub mod read;

const API: &str = "https://api.app.shortcut.com/api/v4";

// A token this close to its expiry is asked for again; the Worker refreshes it well before.
const ASK_BEFORE_MS: i64 = 2 * 60 * 1000;

// What a workflow state is, as the owner maps each state's ID (`SHORTCUT_STATES`, src/worker/
// shortcut/events.ts, STATE_ROLES): Shortcut's own types can't say backlog, review or cancelled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    Backlog,
    Unstarted,
    Started,
    Review,
    Completed,
    Canceled,
}

impl Role {
    const NAMED: [(Role, &str); 6] = [
        (Role::Backlog, "backlog"),
        (Role::Unstarted, "unstarted"),
        (Role::Started, "started"),
        (Role::Review, "review"),
        (Role::Completed, "completed"),
        (Role::Canceled, "canceled"),
    ];

    pub fn parse(name: &str) -> Option<Role> {
        Self::NAMED.iter().find(|(_, n)| *n == name).map(|(role, _)| *role)
    }

    pub fn name(self) -> &'static str {
        Self::NAMED.iter().find(|(role, _)| *role == self).map_or("", |(_, n)| n)
    }

    // As the ports name a state: review is one of the started states, as Linear's is.
    pub fn state_type(self) -> StateType {
        match self {
            Role::Backlog => StateType::Backlog,
            Role::Unstarted => StateType::Unstarted,
            Role::Started | Role::Review => StateType::Started,
            Role::Completed => StateType::Completed,
            Role::Canceled => StateType::Canceled,
        }
    }

    pub fn type_name(self) -> &'static str {
        match self {
            Role::Review => "started",
            role => role.name(),
        }
    }
}

// The install as the Worker hands it out (`/token`, `for: "shortcut"`). Its `Debug` leaves
// the token out, as every print must.
#[derive(Clone, PartialEq)]
pub struct Install {
    token: String,
    expires_ms: i64,
    pub slug: String,
    // The agent's member ID, which its activities and comments are written by.
    pub member_id: String,
    // The owner's, None when the Worker has none set: then no one is the owner.
    pub owner_member_id: Option<String>,
    // Each mapped workflow state's ID and role, by ID.
    pub states: Vec<(u64, Role)>,
}

impl std::fmt::Debug for Install {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Install").field("slug", &self.slug).field("member_id", &self.member_id).field("owner_member_id", &self.owner_member_id).field("states", &self.states).finish_non_exhaustive()
    }
}

impl Install {
    pub fn parse(data: &Value) -> Option<Install> {
        let text = |key: &str| data[key].as_str().filter(|s| !s.is_empty()).map(String::from);
        let mut states: Vec<(u64, Role)> = data["states"].as_object().map(|map| map.iter().filter_map(|(id, role)| Some((id.parse().ok()?, Role::parse(role.as_str()?)?))).collect()).unwrap_or_default();
        states.sort_by_key(|(id, _)| *id);
        Some(Install { token: text("token")?, expires_ms: instant(data["expiresAt"].as_str()?)?, slug: text("slug")?, member_id: text("memberId")?, owner_member_id: text("ownerMemberId"), states })
    }

    // The role the owner mapped the state to; None for a state not in the mapping.
    pub fn role(&self, state_id: Option<u64>) -> Option<Role> {
        let id = state_id?;
        self.states.iter().find(|(s, _)| *s == id).map(|(_, role)| *role)
    }

    // The first state, by ID, mapped to `role`: the owner maps one per role.
    pub fn state_of(&self, role: Role) -> Option<u64> {
        self.states.iter().find(|(_, r)| *r == role).map(|(id, _)| *id)
    }
}

// The install this process last had: each `tolkster` process asks the Worker once.
static HELD: Mutex<Option<Install>> = Mutex::new(None);

// The install, asked of the Worker when none is held, it is near its expiry, or Shortcut just
// refused `refused`, the token held.
pub fn install(agent: &Agent, refused: Option<&str>) -> Result<Install, Error> {
    let mut held = lock(&HELD);
    if let Some(install) = held.as_ref().filter(|i| i.expires_ms - now_ms() > ASK_BEFORE_MS && Some(i.token.as_str()) != refused) {
        return Ok(install.clone());
    }
    let install = Install::parse(&trade::shortcut(agent, &files()?)?).ok_or_else(|| Error::Failed("the Worker's shortcut token had another shape".into()))?;
    *held = Some(install.clone());
    Ok(install)
}

// Whether a call is sent again after a pause while Shortcut can't answer: a read, a keyed
// activity and a versioned PATCH may be; a comment, which nothing dedupes, may not.
#[derive(Clone, Copy, PartialEq)]
enum Repeat {
    Safe,
    Once,
}

// One call: its status and JSON, Null for an empty body. Sent again with a fresh token once
// Shortcut refuses one, and, when `repeat` allows, after a pause while it can't answer. `what`
// names it in an error.
fn send(agent: &Agent, method: Method, path: &str, body: Option<&Value>, what: &str, repeat: Repeat) -> Result<(u16, Value), Error> {
    let body = body.map(Value::to_string);
    let mut refused: Option<String> = None;
    loop {
        let install = install(agent, refused.as_deref())?;
        let url = format!("{API}/{}{path}", url_part(&install.slug));
        let once = || {
            let mut response = send_json(agent, method.clone(), &url, &install.token, &[], body.as_deref()).map_err(Error::from)?;
            let status = response.status().as_u16();
            let text = response.body_mut().read_to_string().map_err(Error::from)?;
            match status {
                429 | 500.. => Err(Error::Unavailable(format!("Shortcut couldn't answer for {what}: HTTP {status}"))),
                _ => Ok((status, text)),
            }
        };
        let (status, text) = if repeat == Repeat::Safe { retried(once)? } else { once()? };
        if status == 401 {
            if refused.is_some() {
                return Err(Error::Unauthorized(format!("Shortcut refused the install's token for {what}")));
            }
            refused = Some(install.token);
            continue;
        }
        let value = if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).map_err(|_| Error::Failed(format!("Shortcut's answer for {what} was not JSON")))? };
        return Ok((status, value));
    }
}

// A call that must succeed: its JSON.
fn call(agent: &Agent, method: Method, path: &str, body: Option<&Value>, what: &str) -> Result<Value, Error> {
    call_with(agent, method, path, body, what, Repeat::Safe)
}

fn call_with(agent: &Agent, method: Method, path: &str, body: Option<&Value>, what: &str, repeat: Repeat) -> Result<Value, Error> {
    match send(agent, method, path, body, what, repeat)? {
        (200..=299, value) => Ok(value),
        (status, _) => Err(refused(what, status)),
    }
}

fn refused(what: &str, status: u16) -> Error {
    match status {
        404 => Error::Failed(format!("Shortcut has no {what}")),
        _ => Error::Failed(format!("Shortcut refused {what}: HTTP {status}")),
    }
}

// A time as the CLI and the Durable Object keep one, to the millisecond, from Shortcut's.
pub fn time(text: &str) -> String {
    instant(text).map_or_else(|| text.to_string(), iso)
}

// A list, which v4 answers under `entities` and the agent API under `data`. Anything else
// fails, so an answer of another shape never reads as an empty list.
fn listed(value: Value, what: &str) -> Result<Vec<Value>, Error> {
    match value {
        Value::Object(mut fields) => match fields.remove("entities").or_else(|| fields.remove("data")) {
            Some(Value::Array(items)) => Ok(items),
            _ => Err(Error::Failed(format!("Shortcut's answer for {what} wasn't a list"))),
        },
        _ => Err(Error::Failed(format!("Shortcut's answer for {what} wasn't a list"))),
    }
}

// A v4 list is read this many pages at most, of v4's most items a page.
const LIST_PAGES: usize = 20;
const LIMIT: usize = 100;

// Every page of a v4 list, by each page's `next_page_url`, followed only within the workspace's
// own API: the URL is Shortcut's text.
fn every_page(agent: &Agent, path: &str, what: &str) -> Result<Vec<Value>, Error> {
    let prefix = format!("{API}/{}", url_part(&install(agent, None)?.slug));
    let (mut all, mut next) = (Vec::new(), path.to_string());
    for _ in 0..LIST_PAGES {
        let mut page = call(agent, Method::GET, &next, None, what)?;
        let after = page["next_page_url"].as_str().map(String::from);
        all.extend(listed(page.take(), what)?);
        match after {
            None => return Ok(all),
            Some(url) => match url.strip_prefix(&prefix).filter(|rest| rest.starts_with('/') && !rest.contains("..")) {
                Some(rest) => next = rest.to_string(),
                None => return Err(Error::Failed(format!("Shortcut's next page of {what} was elsewhere"))),
            },
        }
    }
    Err(Error::Failed(format!("{what} ran past {LIST_PAGES} pages")))
}

// A story's number from its key or its number alone: `sc-12`, `SC-12` or `12`.
pub fn story_number(id: &str) -> Option<u64> {
    let number = id.get(..3).filter(|head| head.eq_ignore_ascii_case("sc-")).map_or(id, |_| &id[3..]);
    number.parse().ok().filter(|n| *n > 0 && !number.starts_with('0'))
}

fn story_path(id: &str) -> Result<String, Error> {
    story_number(id).map(|n| format!("/stories/{n}")).ok_or_else(|| Error::Usage(format!("{id} isn't a story's number")))
}

#[derive(Clone, Debug, Deserialize)]
pub struct Session {
    pub id: String,
    pub agent_member_id: String,
    pub created_by: String,
    pub entity_type: String,
    pub entity_id: u64,
    // Every activity is sent in it, and must be the session's now.
    pub turn: u64,
    // What a PATCH must send back, to change the session as it was read.
    pub version: u64,
    #[serde(default)]
    pub external_urls: Vec<Link>,
    pub created_at: String,
}

impl Session {
    // The story it is on: None for an epic's.
    pub fn story(&self) -> Option<u64> {
        (self.entity_type == "story").then_some(self.entity_id)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Activity {
    pub id: String,
    pub sequence: u64,
    pub author_id: Option<String>,
    #[serde(default)]
    pub content: Value,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    pub signal: Option<String>,
    pub created_at: String,
}

// A story as v4 reads one (`V4Story`), its nested references flattened to their IDs.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "V4Story")]
pub struct Story {
    pub id: u64,
    pub name: String,
    pub description: Option<String>,
    pub app_url: String,
    pub workflow_state_id: Option<u64>,
    pub owner_ids: Vec<String>,
    pub estimate: Option<f64>,
    pub labels: Vec<Label>,
    pub custom_fields: Vec<FieldValue>,
    // The stories that block it, by number, from its links.
    pub blocked_by: Vec<u64>,
    // Its links were read in part: `read::blockers` lists them whole.
    pub more_links: bool,
    // Shortcut's own word, whatever workflow its state is in: a blocker in a state the owner
    // didn't map is finished by it.
    pub completed: bool,
    pub archived: bool,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Label {
    pub name: String,
}

// A story's value in one custom field, by their IDs: never by name, which changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldValue {
    pub field_id: String,
    pub value_id: String,
}

// A list v4 nests in an answer, which may hold fewer than all of its items.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Nested<T> {
    entities: Vec<T>,
    total_items: Option<usize>,
}

impl<T> Nested<T> {
    fn whole(&self) -> bool {
        self.total_items.is_none_or(|total| total <= self.entities.len())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Ref<I: Default> {
    id: I,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct V4Value {
    id: String,
    field: Ref<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct V4Link {
    verb: String,
    subject: Ref<u64>,
    object: Ref<u64>,
}

// The stories that block story `id`: the subject blocks the object.
fn blockers_in(links: &[V4Link], id: u64) -> Vec<u64> {
    let mut blocked_by: Vec<u64> = links.iter().filter(|l| l.verb == "blocks" && l.object.id == id && l.subject.id != 0).map(|l| l.subject.id).collect();
    blocked_by.sort_unstable();
    blocked_by.dedup();
    blocked_by
}

// Every link of the story, for one whose nested list was read in part.
pub fn blocked_by(agent: &Agent, id: u64) -> Result<Vec<u64>, Error> {
    let links: Vec<V4Link> = decode(Value::Array(every_page(agent, &format!("/stories/{id}/story-links?limit={LIMIT}"), "story's links")?), "Shortcut's story links")?;
    Ok(blockers_in(&links, id))
}

// GET `stories/{n}`'s `entity`. Only the ID is required, so a story read in another shape
// fails rather than reads as an empty one.
#[derive(Deserialize)]
struct V4Story {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    app_url: String,
    #[serde(default)]
    workflow_state: Option<Ref<u64>>,
    #[serde(default)]
    owners: Nested<Ref<String>>,
    #[serde(default)]
    estimate: Option<f64>,
    #[serde(default)]
    labels: Nested<Label>,
    #[serde(default)]
    custom_field_values: Nested<V4Value>,
    #[serde(default)]
    story_links: Nested<V4Link>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    completed: bool,
    #[serde(default)]
    archived: bool,
}

impl From<V4Story> for Story {
    fn from(s: V4Story) -> Story {
        let blocked_by = blockers_in(&s.story_links.entities, s.id);
        Story {
            id: s.id,
            name: s.name,
            description: s.description,
            app_url: s.app_url,
            workflow_state_id: s.workflow_state.map(|state| state.id),
            owner_ids: s.owners.entities.into_iter().map(|o| o.id).collect(),
            estimate: s.estimate,
            labels: s.labels.entities,
            custom_fields: s.custom_field_values.entities.into_iter().map(|v| FieldValue { field_id: v.field.id, value_id: v.id }).collect(),
            more_links: !s.story_links.whole(),
            blocked_by,
            created_at: s.created_at,
            updated_at: s.updated_at,
            completed_at: s.completed_at,
            completed: s.completed,
            archived: s.archived,
        }
    }
}

#[derive(Deserialize)]
struct Entity<T> {
    entity: T,
}

// A session's path, from a plain ID alone, so a named session never leaves it.
fn session_path(id: &str) -> Result<String, Error> {
    Id::parse(id).map(|id| format!("/agent-sessions/{id}")).ok_or_else(|| Error::Usage(format!("{id} isn't a plain session ID")))
}

pub fn session(agent: &Agent, id: &str) -> Result<Session, Error> {
    decode(call(agent, Method::GET, &session_path(id)?, None, "agent session")?, "Shortcut's agent session")
}

// A session's activities are read a page at a time, at most this many pages.
const PAGE: usize = 100;
const PAGES: usize = 100;

// The session's activities, oldest first: each page after the last one's sequence. Shortcut
// lists them only from the oldest, so a session past PAGES can't have its newest read, and
// fails rather than hide the owner's newest prompt.
pub fn activities(agent: &Agent, id: &str) -> Result<Vec<Activity>, Error> {
    let path = format!("{}/activities", session_path(id)?);
    let (mut all, mut after) = (Vec::new(), 0);
    for _ in 0..PAGES {
        let page = listed(call(agent, Method::GET, &format!("{path}?after={after}&limit={PAGE}"), None, "the session's activities")?, "the session's activities")?;
        let newest = page.iter().filter_map(|a| a["sequence"].as_u64()).max().unwrap_or(after);
        let full = page.len() == PAGE;
        all.extend(page.into_iter().filter_map(|a| serde_json::from_value::<Activity>(a).ok()).filter(|a| a.sequence > after));
        if !full || newest <= after {
            return Ok(all);
        }
        after = newest;
    }
    Err(Error::Failed(format!("session {id} has more than {} activities, so its newest can't be read", PAGE * PAGES)))
}

// An activity's content as Shortcut takes it. It has no action, so an action is a thought
// that says it (tracker/activity.rs).
fn content(content: &ActivityContent) -> Value {
    match content {
        ActivityContent::Text { kind, body } => json!({ "type": kind.as_str(), "body": body }),
        ActivityContent::Action { action, parameter, result } => {
            let said = if parameter.is_empty() { action.clone() } else { format!("{action}: {parameter}") };
            json!({ "type": "thought", "body": result.as_ref().map_or_else(|| said.clone(), |result| format!("{said}\n\n{result}")) })
        }
    }
}

// The activity as POST `activities` takes it, in `turn`, by `key`.
pub fn activity_body(input: &ActivityInput, turn: u64, key: &str) -> Value {
    let mut body = json!({ "idempotency_key": key, "turn": turn, "content": content(&input.content) });
    let progress = matches!(input.content, ActivityContent::Action { .. }) || matches!(&input.content, ActivityContent::Text { kind, .. } if kind.may_be_ephemeral());
    if input.ephemeral && progress {
        body["ephemeral"] = json!(true);
    }
    if !input.options.is_empty() {
        let options: Vec<Value> = input.options.iter().map(|c| json!({ "label": c.label, "value": c.value })).collect();
        body["signal"] = json!("select");
        body["signal_metadata"] = json!({ "options": options });
    }
    body
}

// Whether the session's activities hold this post: one under its idempotency key, or one the
// agent wrote in `turn` of the same type and body, for a listing that doesn't echo the key:
// one that names no turn, or another, is no replay of a post to a turn it has closed.
pub fn holds_post(activities: &[Activity], agent_member_id: &str, key: &str, turn: u64, content: &Value) -> bool {
    activities.iter().any(|a| a.idempotency_key.as_deref() == Some(key) || (a.turn == Some(turn) && a.author_id.as_deref() == Some(agent_member_id) && a.content["type"] == content["type"] && a.content["body"] == content["body"]))
}

// Posted in the session's turn, with `input.id` as its idempotency key when given, so a run
// again posts nothing more: Shortcut's time for it. A 409 in the turn still current is posted
// only when the session's activities hold the post, as the Worker counts it
// (src/worker/shortcut/token.ts): a closed turn answers 409 too, and is an error. One whose
// turn a prompt moved on between the read and the post is sent again once, in the new turn.
pub fn post(agent: &Agent, input: &ActivityInput) -> Result<String, Error> {
    let key = input.id.clone().unwrap_or_else(new_uuid);
    let path = format!("{}/activities", session_path(&input.session_id)?);
    let read = session(agent, &input.session_id)?;
    let mut turn = read.turn;
    let mut again = true;
    loop {
        let body = activity_body(input, turn, &key);
        match send(agent, Method::POST, &path, Some(&body), "the activity", Repeat::Safe)? {
            (200..=299, created) => return Ok(created["created_at"].as_str().map_or_else(now_iso, time)),
            (409, _) => {
                let now = session(agent, &input.session_id)?.turn;
                if now == turn {
                    if holds_post(&activities(agent, &input.session_id)?, &read.agent_member_id, &key, turn, &body["content"]) {
                        return Ok(now_iso());
                    }
                    return Err(refused("the activity", 409));
                }
                if !again {
                    return Err(refused("the activity", 409));
                }
                (turn, again) = (now, false);
            }
            (status, _) => return Err(refused("the activity", status)),
        }
    }
}

// The session changed as `change` says from it as read, sent with its version, and read again
// once when it changed between. Nothing when `change` says None.
fn patch(agent: &Agent, id: &str, what: &str, change: impl Fn(&Session) -> Option<Value>) -> Result<(), Error> {
    let path = session_path(id)?;
    for again in [true, false] {
        let session = session(agent, id)?;
        let Some(mut body) = change(&session) else { return Ok(()) };
        body["version"] = json!(session.version);
        match send(agent, Method::PATCH, &path, Some(&body), what, Repeat::Safe)? {
            (200..=299, _) => return Ok(()),
            (409, _) if again => continue,
            (status, _) => return Err(refused(what, status)),
        }
    }
    Ok(())
}

// The whole plan, as Shortcut spells a step's status.
pub fn plan_json(input: &PlanInput) -> Value {
    let steps: Vec<Value> = input.steps.iter().map(|s| json!({ "content": s.content, "status": if s.status == "inProgress" { "in_progress" } else { s.status } })).collect();
    json!({ "plan": steps })
}

pub fn set_plan(agent: &Agent, input: &PlanInput) -> Result<(), Error> {
    let plan = plan_json(input);
    patch(agent, &input.session_id, "the plan", |_| Some(plan.clone()))
}

// Shortcut takes the session's links whole, so the link is added to those it has, once.
pub fn add_link(agent: &Agent, session_id: &str, label: &str, url: &str) -> Result<(), Error> {
    patch(agent, session_id, "the session's links", |session| with_link(&session.external_urls, label, url))
}

pub fn with_link(links: &[Link], label: &str, url: &str) -> Option<Value> {
    (!links.iter().any(|l| l.url == url)).then(|| {
        let mut links = links.to_vec();
        links.push(Link { label: label.into(), url: url.into() });
        json!({ "external_urls": links })
    })
}

// v4 answers a story under `entity`.
pub fn story(agent: &Agent, id: &str) -> Result<Story, Error> {
    decode::<Entity<Story>>(call(agent, Method::GET, &story_path(id)?, None, "story")?, "Shortcut's story").map(|answer| answer.entity)
}

// A custom field and its values, by ID and by name. `canonical_name` names Shortcut's own
// fields, `priority` among them, whatever the workspace calls them.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct CustomField {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub canonical_name: Option<String>,
    #[serde(default, deserialize_with = "or_none")]
    pub values: Vec<CustomValue>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CustomValue {
    pub id: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub position: i64,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn enabled() -> bool {
    true
}

// A list v4 may send as null.
fn or_none<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

// The story's priority as Linear numbers one, so the queue ranks both alike: the values of
// Shortcut's priority field in their order (Highest, High, Medium, Low) as 1 to 4, a value past
// them as 4, and none as 0.
pub fn priority(story: &Story, fields: &[CustomField]) -> u8 {
    let Some(field) = fields.iter().find(|f| f.canonical_name.as_deref() == Some("priority")) else { return 0 };
    let Some(chosen) = story.custom_fields.iter().find(|v| v.field_id == field.id) else { return 0 };
    let mut values: Vec<&CustomValue> = field.values.iter().filter(|v| v.enabled || v.id == chosen.value_id).collect();
    values.sort_by_key(|v| v.position);
    values.iter().position(|v| v.id == chosen.value_id).map_or(0, |at| (at + 1).min(4) as u8)
}

// The workspace's custom fields.
pub fn custom_fields(agent: &Agent) -> Result<Vec<CustomField>, Error> {
    decode(Value::Array(every_page(agent, &format!("/custom-fields?limit={LIMIT}"), "custom fields")?), "Shortcut's custom fields")
}

// The story's comments, as Shortcut answers them, every page.
pub fn comments(agent: &Agent, id: &str) -> Result<Vec<Value>, Error> {
    every_page(agent, &format!("{}/comments?limit={LIMIT}", story_path(id)?), "story's comments")
}

// One of the story's comments, as v4 answers it under `entity`; None when the story has none
// by that ID.
pub fn story_comment(agent: &Agent, id: &str, comment: &str) -> Result<Option<Value>, Error> {
    let number: u64 = comment.parse().map_err(|_| Error::Usage(format!("{comment} isn't a Shortcut comment's ID")))?;
    match send(agent, Method::GET, &format!("{}/comments/{number}", story_path(id)?), None, "the comment", Repeat::Safe)? {
        (200..=299, mut answer) if answer["entity"].is_object() => Ok(Some(answer["entity"].take())),
        (200..=299, _) => Err(Error::Failed("Shortcut's comment came without its entity".into())),
        (404, _) => Ok(None),
        (status, _) => Err(refused("the comment", status)),
    }
}

// A comment's or a reference's number, which v4 sends as a JSON number.
pub fn number_of(value: &Value) -> Option<String> {
    value.as_u64().map(|n| n.to_string())
}

// Posted as the agent's comment on the story, in the thread of comment `parent` when given.
pub fn comment(agent: &Agent, id: &str, parent: Option<&str>, body: &str, key: Option<&str>) -> Result<Reply, Error> {
    let mut input = json!({ "text": body });
    if let Some(parent) = parent {
        input["parent_comment_id"] = json!(parent.parse::<u64>().map_err(|_| Error::Usage(format!("{parent} isn't a Shortcut comment's ID")))?);
    }
    if let Some(key) = key {
        input["external_id"] = json!(key);
    }
    // v4 answers it under `entity`. Posted is posted: one without its ID is said, not retried.
    let created = call_with(agent, Method::POST, &format!("{}/comments", story_path(id)?), Some(&input), "the comment", Repeat::Once)?;
    let entity = &created["entity"];
    let id = number_of(&entity["id"]).ok_or_else(|| Error::Failed("Shortcut posted the comment but answered without its ID".into()))?;
    Ok(Reply { id, at: entity["created_at"].as_str().map_or_else(now_iso, time) })
}

// An issue's change as a story takes it: its title, description, estimate and state. The rest
// (team, project, labels, priority, people, delegation) is Linear's alone, and refused.
pub fn story_change(input: &IssueInput) -> Result<Value, Error> {
    let linear_only = IssueInput { title: None, description: None, estimate: None, state: None, ..input.clone() };
    if !linear_only.is_empty() {
        return Err(Error::Usage("a Shortcut story takes only a title, description, estimate and state from me".into()));
    }
    let mut change = json!({});
    if let Some(title) = &input.title {
        change["name"] = json!(title);
    }
    if let Some(description) = &input.description {
        change["description"] = json!(description);
    }
    if let Some(estimate) = input.estimate {
        change["estimate"] = json!(estimate);
    }
    if let Some(state) = &input.state {
        change["workflow_state_id"] = json!(state.parse::<u64>().map_err(|_| Error::Usage(format!("{state} isn't a Shortcut workflow state's ID")))?);
    }
    Ok(change)
}

pub fn update_story(agent: &Agent, id: &str, change: &Value) -> Result<(), Error> {
    call(agent, Method::PATCH, &story_path(id)?, Some(change), "the story's change").map(drop)
}

// The story's role now, as the owner mapped its state.
pub fn role_of(story: &Story, install: &Install) -> Option<Role> {
    install.role(story.workflow_state_id)
}

pub fn state_type(story: &Story, install: &Install) -> StateType {
    role_of(story, install).map_or(StateType::Other, Role::state_type)
}

// Whether starting work moves a story in `role` to started: from before it, or back from
// review, as Linear's `issue_state::start_target` moves an issue.
pub fn starts(role: Option<Role>) -> bool {
    matches!(role, Some(Role::Backlog | Role::Unstarted | Role::Review))
}

// Moved to the state mapped to `to` when `moves` says so of its role now: whether it moved,
// or None when the owner mapped no state to `to`.
pub fn move_story(agent: &Agent, id: &str, to: Role, moves: impl FnOnce(Option<Role>) -> bool) -> Result<Option<bool>, Error> {
    let install = install(agent, None)?;
    let Some(state) = install.state_of(to) else { return Ok(None) };
    let story = story(agent, id)?;
    if !moves(role_of(&story, &install)) {
        return Ok(Some(false));
    }
    update_story(agent, id, &json!({ "workflow_state_id": state }))?;
    Ok(Some(true))
}

#[cfg(test)]
mod tests;
