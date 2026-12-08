use serde_json::json;

use super::read::{CommentKind, People, as_session, blocker_state, issue, now, shown, story_comment_kind};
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
    let asked = ActivityInput { options: vec![crate::tracker::Choice::of("go", "Go", "go")], ..ActivityInput::text("s", ActivityType::Elicitation, "?", false) };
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
    serde_json::from_value(json!({ "id": id, "sequence": sequence, "turn": 2, "author_id": author, "content": { "type": kind, "body": id }, "signal": null, "created_at": "2026-12-07T05:01:00Z" })).unwrap()
}

#[test]
fn a_409_is_posted_only_when_the_session_holds_the_post() {
    let ours = json!({ "type": "response", "body": "the answer" });
    // The away response closed the turn: the session holds no answer, whoever else spoke.
    let away = vec![activity("away", 1, "agent", "response"), activity("the answer", 2, "owner", "response")];
    assert!(!holds_post(&away, "agent", "k", 2, &ours));
    // The agent's own answer, or the key echoed, is a replay.
    assert!(holds_post(&[activity("the answer", 1, "agent", "response")], "agent", "k", 2, &ours));
    // The same words in an earlier turn are no replay.
    assert!(!holds_post(&[activity("the answer", 1, "agent", "response")], "agent", "k", 3, &ours));
    let keyed: Activity = serde_json::from_value(json!({ "id": "x", "sequence": 1, "author_id": "agent", "content": { "type": "thought", "body": "other" }, "idempotency_key": "k", "created_at": "2026-12-07T05:01:00Z" })).unwrap();
    assert!(holds_post(&[keyed], "agent", "k", 2, &ours));
}

#[test]
fn the_owner_is_whom_the_worker_names() {
    let install = install();
    let story: Story = serde_json::from_value(json!({ "id": 7, "name": "n", "app_url": "https://app/7", "workflow_state": { "id": 500 }, "owners": { "entities": [{ "id": "agent" }] } })).unwrap();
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
    let story: Story = serde_json::from_value(json!({ "id": 7, "name": "n", "app_url": "https://app/7", "workflow_state": { "id": 500 }, "labels": { "entities": [{ "name": "bug" }] } })).unwrap();
    let people = People { owner_member: Some("owner-member"), owner_id: "owner-linear" };
    let comments = [
        json!({ "id": 9, "text": "hi", "author": { "id": "owner-member" }, "created_at": "2026-12-07T05:01:00Z", "deleted": false, "parent_comment": { "id": 8, "deleted": false } }),
        json!({ "id": 10, "text": "gone", "author": { "id": "owner-member" }, "created_at": "2026-12-07T05:02:00Z", "deleted": true, "parent_comment": null }),
    ];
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
    let story: Story = serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "workflow_state": { "id": 400 }, "owners": { "entities": [{ "id": "agent" }] } })).unwrap();
    let ids = Ids { viewer: "agent", owner: "owner-linear" };
    let read = issue_read(&issue(&story, &install()), "2026-12-07T05:00:00.000Z", &ids, None, &[], None).unwrap();
    assert_eq!((&read["delegate"], &read["state"]), (&json!("aged"), &json!("open")));
    let unassigned = Story { owner_ids: vec!["owner-member".into()], ..story };
    assert_eq!(issue_read(&issue(&unassigned, &install()), "2026-12-07T05:00:00.000Z", &ids, None, &[], None).unwrap()["delegate"], json!(null));
}

// v4 answers a story under `entity`, its references nested: what blocks it is a link's subject
// where the story is the object, and a list read in part says an unread link may block it.
#[test]
fn a_storys_v4_answer_reads_its_owners_state_and_blockers() {
    let answer = json!({ "$schema": "s", "entity": {
        "id": 7, "app_url": "https://app/7", "workflow_state": { "id": 400, "name": "Doing" }, "owners": { "entities": [{ "id": "agent" }], "total_items": 1 },
        "story_links": { "entities": [
            { "verb": "blocks", "subject": { "id": 3 }, "object": { "id": 7 } },
            { "verb": "blocks", "subject": { "id": 7 }, "object": { "id": 9 } },
            { "verb": "relates to", "subject": { "id": 4 }, "object": { "id": 7 } },
            { "verb": "blocks", "subject": { "id": 3 }, "object": { "id": 7 } },
        ], "total_items": 4 },
    } });
    let story = decode::<Entity<Story>>(answer, "story").unwrap().entity;
    assert_eq!((story.workflow_state_id, story.owner_ids.as_slice(), story.blocked_by.as_slice(), story.more_links), (Some(400), &["agent".to_string()][..], &[3][..], false));
    let partly = decode::<Story>(json!({ "id": 7, "story_links": { "entities": [], "total_items": 60 } }), "story").unwrap();
    assert!(partly.more_links);
    // A story read flat, or without its ID, is no story.
    assert!(decode::<Entity<Story>>(json!({ "id": 7, "owner_ids": ["agent"] }), "story").is_err());
}

// A blocker in a workflow the owner didn't map is finished once Shortcut says it is completed
// or archived, so a story blocked across teams isn't held forever; a mapped state decides alone.
#[test]
fn a_blocker_outside_the_mapping_finishes_by_shortcuts_word() {
    let install = install();
    let blocker = |state: u64, completed: bool, archived: bool| -> Story {
        serde_json::from_value(json!({ "id": 3, "workflow_state": { "id": state }, "completed": completed, "archived": archived })).unwrap()
    };
    assert_eq!(blocker_state(&blocker(9, false, false), &install), StateType::Other);
    assert_eq!(blocker_state(&blocker(9, true, false), &install), StateType::Completed);
    assert_eq!(blocker_state(&blocker(9, false, true), &install), StateType::Canceled);
    assert_eq!(blocker_state(&blocker(400, true, true), &install), StateType::Started);
}

// A story's blocker reaches the machine by its own key, not as a Linear issue's.
#[test]
fn a_storys_blocker_is_sent_by_its_key() {
    use crate::command::read::{Ids, issue_read};
    let story: Story = serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "workflow_state": { "id": 400 } })).unwrap();
    let mut read = issue(&story, &install());
    read.blockers.push(crate::request::Blocker { identifier: "sc-3".into(), url: "https://app/3".into(), state_type: StateType::Started, id: Some("shortcut:3".into()), updated_at: Some("2026-12-07T05:00:00.000Z".into()) });
    let ids = Ids { viewer: "agent", owner: "owner-linear" };
    let sent = issue_read(&read, "2026-12-07T05:00:00.000Z", &ids, None, &[], None).unwrap();
    assert_eq!(sent["blockers"], json!([{ "id": "shortcut:3", "done": false, "updatedAt": "2026-12-07T05:00:00.000Z" }]));
}

// Only the owner's comment, not deleted, counts; one that mentions the agent or answers the
// agent's comment opened a session of its own, which passes it on.
#[test]
fn a_storys_comment_is_the_owners_only_as_written() {
    let install = install();
    let comment = |author: &str, deleted: bool, mentioned: &[&str]| json!({
        "id": 9, "author": { "id": author }, "deleted": deleted, "created_at": "2026-12-07T05:01:00Z", "story": { "id": 7 },
        "mentioned_members": { "entities": mentioned.iter().map(|m| json!({ "id": m })).collect::<Vec<_>>() },
    });
    let agents = json!({ "id": 8, "author": { "id": "agent" }, "deleted": false });
    let theirs = json!({ "id": 8, "author": { "id": "someone" }, "deleted": false });
    let kind = |c: &serde_json::Value, parent: Option<&serde_json::Value>| story_comment_kind(c, parent, &install);
    assert_eq!(kind(&comment("owner-member", false, &[]), None), CommentKind::Plain);
    assert_eq!(kind(&comment("owner-member", false, &[]), Some(&theirs)), CommentKind::Plain);
    assert_eq!(kind(&comment("owner-member", false, &["agent"]), None), CommentKind::Mention);
    assert_eq!(kind(&comment("owner-member", false, &[]), Some(&agents)), CommentKind::Mention);
    assert_eq!(kind(&comment("someone", false, &[]), None), CommentKind::Gone);
    assert_eq!(kind(&comment("owner-member", true, &[]), None), CommentKind::Gone);
    let ownerless = Install { owner_member_id: None, ..install.clone() };
    assert_eq!(story_comment_kind(&comment("owner-member", false, &[]), None, &ownerless), CommentKind::Gone);
}

// A list of any other shape fails, never reads as an empty one.
#[test]
fn a_list_is_read_only_from_its_envelope() {
    assert_eq!(listed(json!({ "entities": [1, 2], "next_page_url": "x" }), "l").unwrap(), [json!(1), json!(2)]);
    assert_eq!(listed(json!({ "data": [], "next_cursor": null }), "l").unwrap(), Vec::<serde_json::Value>::new());
    assert!(listed(json!([1]), "l").is_err());
    assert!(listed(json!({ "entity": { "id": 1 } }), "l").is_err());
}

// Shortcut's priority field ranks as Linear's priorities do, by its values' order, whatever the
// workspace names the field or its values.
#[test]
fn a_storys_priority_is_its_values_place() {
    let fields: Vec<CustomField> = serde_json::from_value(json!([
        { "id": "f-job", "name": "Job", "values": [{ "id": "v-job", "value": "x", "position": 0 }] },
        { "id": "f-pri", "name": "Urgency", "canonical_name": "priority", "values": [
            { "id": "v-low", "value": "Low", "position": 3 }, { "id": "v-top", "value": "Highest", "position": 0 },
            { "id": "v-high", "value": "High", "position": 1 }, { "id": "v-med", "value": "Medium", "position": 2 }, { "id": "v-later", "value": "Later", "position": 4 },
            { "id": "v-old", "value": "Old", "position": -1, "enabled": false },
        ] },
    ]))
    .unwrap();
    let with = |value: Option<&str>| {
        let mut values = vec![json!({ "id": "v-job", "field": { "id": "f-job" } })];
        values.extend(value.map(|v| json!({ "id": v, "field": { "id": "f-pri" } })));
        let story: Story = serde_json::from_value(json!({ "id": 7, "custom_field_values": { "entities": values } })).unwrap();
        priority(&story, &fields)
    };
    // A disabled value moves no other's place.
    let ranks: Vec<u8> = [Some("v-top"), Some("v-high"), Some("v-med"), Some("v-low"), Some("v-later"), None].into_iter().map(with).collect();
    assert_eq!(ranks, [1, 2, 3, 4, 4, 0]);
    assert_eq!(priority(&serde_json::from_value(json!({ "id": 7 })).unwrap(), &fields[..1]), 0);
}

// A story's place is its custom fields' value IDs, as Shortcut sends them, which `repos`
// routes it by.
#[test]
fn a_storys_custom_field_values_route_it() {
    let story: Story = serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "custom_field_values": { "entities": [{ "id": "v-maint", "field": { "id": "f-job" }, "value": "(SM2) Maintenance" }, { "id": "v-x", "field": { "id": "f-other" } }] } })).unwrap();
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
        serde_json::from_value(json!({ "id": 7, "app_url": "https://app/7", "workflow_state": { "id": state }, "owners": { "entities": owners.iter().map(|o| json!({ "id": o })).collect::<Vec<_>>() }, "completed_at": completed })).unwrap()
    };
    assert_eq!(now(&story(400, &["agent"], None), &install), Some(IssueNow::Open));
    assert_eq!(now(&story(600, &["agent"], Some("2026-12-07T05:00:00Z")), &install), Some(IssueNow::Completed("2026-12-07T05:00:00.000Z".into())));
    assert_eq!(now(&story(600, &["agent"], None), &install), Some(IssueNow::Open));
    assert_eq!(now(&story(600, &["owner-member"], Some("2026-12-07T05:00:00Z")), &install), None);
    let moves: Vec<bool> = [Some(Role::Backlog), Some(Role::Unstarted), Some(Role::Review), Some(Role::Started), Some(Role::Completed), Some(Role::Canceled), None].into_iter().map(starts).collect();
    assert_eq!(moves, [true, true, true, false, false, false, false]);
}
