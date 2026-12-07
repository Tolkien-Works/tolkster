use serde_json::json;

use super::read::{People, as_session, issue, now, shown};
use super::*;
use crate::sessions::IssueNow;
use crate::tracker::{ActivityType, PlanStep};

fn install() -> Install {
    Install::parse(&json!({
        "token": "t", "expiresAt": "2026-12-07T06:00:00.000Z", "slug": "acme", "memberId": "agent", "ownerMemberId": "owner-member",
        "states": { "500": "review", "400": "started", "600": "completed", "x": "started", "700": "shipped" },
    }))
    .unwrap()
}

#[test]
fn install_reads_the_workers_answer() {
    let install = install();
    assert_eq!((install.slug.as_str(), install.member_id.as_str(), install.owner_member_id.as_deref()), ("acme", "agent", Some("owner-member")));
    // A state whose ID isn't a number, or whose role isn't one, maps nothing.
    assert_eq!(install.states, vec![(400, Role::Started), (500, Role::Review), (600, Role::Completed)]);
    assert_eq!((install.role(Some(500)), install.role(Some(1)), install.role(None)), (Some(Role::Review), None, None));
    assert_eq!((install.state_of(Role::Completed), install.state_of(Role::Canceled)), (Some(600), None));
    // Without an owner set, no one is the owner; without a token, no install.
    let bare = json!({ "token": "t", "expiresAt": "2026-12-07T06:00:00.000Z", "slug": "acme", "memberId": "agent", "ownerMemberId": null });
    assert_eq!(Install::parse(&bare).unwrap().owner_member_id, None);
    assert_eq!(Install::parse(&json!({ "expiresAt": "2026-12-07T06:00:00.000Z", "slug": "acme", "memberId": "agent" })), None);
}

// The roles are the Worker's STATE_ROLES (src/worker/shortcut/events.ts), pinned in the contract.
#[test]
fn the_roles_are_the_workers() {
    let names: Vec<&str> = Role::NAMED.iter().map(|(_, name)| *name).collect();
    assert_eq!(json!(names), crate::state::tests::contract()["enums"]["shortcutStateRoles"]);
}

#[test]
fn review_is_a_started_state() {
    assert_eq!(Role::Review.state_type(), StateType::Started);
    assert_eq!(Role::Canceled.state_type(), StateType::Canceled);
}

#[test]
fn story_numbers() {
    assert_eq!(story_number("sc-12"), Some(12));
    assert_eq!(story_number("SC-12"), Some(12));
    assert_eq!(story_number("12"), Some(12));
    for not in ["sc-0", "sc-012", "TW-12", "sc-", "sc-1x", "-3"] {
        assert_eq!(story_number(not), None, "{not}");
    }
}

#[test]
fn an_activity_goes_in_its_turn_by_its_key() {
    let thought = ActivityInput::text("s", ActivityType::Thought, "hm", true);
    assert_eq!(activity_body(&thought, 3, "k"), json!({ "idempotency_key": "k", "turn": 3, "content": { "type": "thought", "body": "hm" }, "ephemeral": true }));
    // Shortcut has no action: it is a thought saying it, ephemeral as the action was.
    let action = ActivityInput { ephemeral: true, ..ActivityInput::action("s", "Committed", "abc") };
    assert_eq!(activity_body(&action, 1, "k")["content"], json!({ "type": "thought", "body": "Committed: abc" }));
    assert_eq!(activity_body(&action, 1, "k")["ephemeral"], json!(true));
    // Only progress may be ephemeral.
    let response = ActivityInput::text("s", ActivityType::Response, "done", true);
    assert!(activity_body(&response, 1, "k").get("ephemeral").is_none());
    let asked = ActivityInput { options: vec![&crate::tracker::Choice { name: "go", label: "Go", value: "go" }], ..ActivityInput::text("s", ActivityType::Elicitation, "?", false) };
    let body = activity_body(&asked, 1, "k");
    assert_eq!((&body["signal"], &body["signal_metadata"]), (&json!("select"), &json!({ "options": [{ "label": "Go", "value": "go" }] })));
}

#[test]
fn a_plan_is_spelt_as_shortcut_spells_it() {
    let step = |status| PlanStep { content: "x".into(), status, until: Some("commit") };
    let input = PlanInput { session_id: "s".into(), steps: vec![step("completed"), step("inProgress")] };
    assert_eq!(plan_json(&input), json!({ "plan": [{ "content": "x", "status": "completed" }, { "content": "x", "status": "in_progress" }] }));
}

#[test]
fn a_link_is_added_once() {
    let links = vec![Link { label: "Docs".into(), url: "https://a".into() }];
    assert_eq!(with_link(&links, "PR #1", "https://a"), None);
    assert_eq!(with_link(&links, "PR #1", "https://b"), Some(json!({ "external_urls": [{ "label": "Docs", "url": "https://a" }, { "label": "PR #1", "url": "https://b" }] })));
}

#[test]
fn a_story_takes_only_its_own_fields() {
    let change = IssueInput { estimate: Some(None), state: Some("600".into()), title: Some("t".into()), ..IssueInput::default() };
    assert_eq!(story_change(&change).unwrap(), json!({ "name": "t", "estimate": null, "workflow_state_id": 600 }));
    for linear in [IssueInput { priority: Some(1), ..IssueInput::default() }, IssueInput { delegate: Some("a".into()), ..IssueInput::default() }, IssueInput { labels: vec!["l".into()], ..IssueInput::default() }] {
        assert!(matches!(story_change(&linear), Err(Error::Usage(_))));
    }
    assert!(story_change(&IssueInput { state: Some("Done".into()), ..IssueInput::default() }).is_err());
}

fn session(created_by: &str) -> super::Session {
    serde_json::from_value(json!({
        "id": "sess", "agent_member_id": "agent", "created_by": created_by, "entity_type": "story", "entity_id": 7,
        "turn": 2, "version": 5, "external_urls": [], "created_at": "2026-12-07T05:00:00.123456Z",
    }))
    .unwrap()
}

fn activity(id: &str, sequence: u64, author: &str, kind: &str) -> Activity {
    serde_json::from_value(json!({ "id": id, "sequence": sequence, "author_id": author, "content": { "type": kind, "body": id }, "signal": null, "created_at": "2026-12-07T05:01:00Z" })).unwrap()
}

#[test]
fn the_owner_is_whom_the_worker_names() {
    let install = install();
    let story: Story = serde_json::from_value(json!({ "id": 7, "name": "n", "app_url": "https://app/7", "workflow_state_id": 500, "owner_ids": ["agent"] })).unwrap();
    let people = People { owner_member: install.owner_member_id.as_deref(), owner_id: "owner-linear" };
    let activities = [activity("a1", 1, "owner-member", "prompt"), activity("a2", 2, "agent", "thought"), activity("a3", 3, "someone", "prompt")];
    let read = as_session(&session("owner-member"), Some(&story), &activities, &install, &people);
    assert!(read.is_owners("owner-linear"));
    assert_eq!(read.created_at, "2026-12-07T05:00:00.123Z");
    // Prompts only, newest first, each by whom Tolkster names.
    let prompts: Vec<_> = read.activities.iter().map(|a| (a.id.as_deref().unwrap(), a.author_id.as_deref().unwrap())).collect();
    assert_eq!(prompts, [("a3", "someone"), ("a1", "owner-linear")]);
    let issue = read.issue.unwrap();
    assert_eq!((issue.id.as_str(), issue.identifier.as_str(), issue.state_type, issue.delegate_id.as_deref()), ("7", "sc-7", StateType::Started, Some("agent")));
    // Anyone else's session isn't the owner's, nor is any when the Worker names no owner.
    assert!(!as_session(&session("someone"), Some(&story), &[], &install, &people).is_owners("owner-linear"));
    let nobody = People { owner_member: None, owner_id: "owner-linear" };
    assert!(!as_session(&session("owner-member"), Some(&story), &[], &install, &nobody).is_owners("owner-linear"));
}

#[test]
fn a_story_is_shown_as_an_issue_is() {
    let install = install();
    let story: Story = serde_json::from_value(json!({ "id": 7, "name": "n", "app_url": "https://app/7", "workflow_state_id": 500, "labels": [{ "name": "bug" }] })).unwrap();
    let people = People { owner_member: Some("owner-member"), owner_id: "owner-linear" };
    let comments = [json!({ "id": 9, "text": "hi", "author_id": "owner-member", "created_at": "2026-12-07T05:01:00Z", "parent_id": 8 })];
    let printed = crate::commands::show::render(&shown(&story, Some(&comments), &install, &people), true, false, false).unwrap();
    assert_eq!(printed["issue"]["identifier"], "sc-7");
    assert_eq!(printed["issue"]["state"], json!({ "name": "review", "type": "started" }));
    assert_eq!(printed["issue"]["labels"], json!(["bug"]));
    assert_eq!(printed["comments"], json!([{ "id": "9", "body": "hi", "createdAt": "2026-12-07T05:01:00.000Z", "updatedAt": null, "parentId": "8", "user": { "id": "owner-linear", "displayName": null } }]));
}

// A story's read keeps who its delegation's own event said delegated it, as an issue whose
// history aged out does: Shortcut keeps none Tolkster reads, and `unknown` would be waited out
// and then refused.
#[test]
fn a_storys_read_keeps_its_delegator() {
    use crate::command::read::{Ids, issue_read};
    let story: Story = serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "workflow_state_id": 400, "owner_ids": ["agent"] })).unwrap();
    let ids = Ids { viewer: "agent", owner: "owner-linear" };
    let read = issue_read(&issue(&story, &install()), "2026-12-07T05:00:00.000Z", &ids, None, &[], None).unwrap();
    assert_eq!((&read["delegate"], &read["state"]), (&json!("aged"), &json!("open")));
    let unassigned = Story { owner_ids: vec!["owner-member".into()], ..story };
    assert_eq!(issue_read(&issue(&unassigned, &install()), "2026-12-07T05:00:00.000Z", &ids, None, &[], None).unwrap()["delegate"], json!(null));
}

// A story's place is its custom fields' value IDs, as Shortcut sends them, which `repos`
// routes it by.
#[test]
fn a_storys_custom_field_values_route_it() {
    let story: Story = serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "custom_fields": [{ "field_id": "f-job", "value_id": "v-maint", "value": "(SM2) Maintenance" }, { "field_id": "f-other", "value_id": "v-x" }] })).unwrap();
    let place = issue(&story, &install()).place;
    assert_eq!(place.values, ["v-maint", "v-x"]);
    let repos = crate::config::repo_map::RepoMap::from_config(Some(&json!({ "Site": { "values": ["v-maint"] } }))).unwrap();
    assert_eq!(repos.repo_for(&place), Some("Site"));
}

// A story is Tolkster's to reap only while the agent is among its owners, and ended only at
// its completion's time; starting work moves it from before started, or back from review.
#[test]
fn a_storys_end_and_start_go_by_its_role() {
    let install = install();
    let story = |state: u64, owners: &[&str], completed: Option<&str>| -> Story {
        serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "workflow_state_id": state, "owner_ids": owners, "completed_at": completed })).unwrap()
    };
    assert_eq!(now(&story(400, &["agent"], None), &install), Some(IssueNow::Open));
    assert_eq!(now(&story(600, &["agent"], Some("2026-12-07T05:00:00Z")), &install), Some(IssueNow::Completed("2026-12-07T05:00:00.000Z".into())));
    assert_eq!(now(&story(600, &["agent"], None), &install), Some(IssueNow::Open));
    assert_eq!(now(&story(600, &["owner-member"], Some("2026-12-07T05:00:00Z")), &install), None);
    let moves: Vec<bool> = [Some(Role::Backlog), Some(Role::Unstarted), Some(Role::Review), Some(Role::Started), Some(Role::Completed), Some(Role::Canceled), None].into_iter().map(starts).collect();
    assert_eq!(moves, [true, true, true, false, false, false, false]);
}
