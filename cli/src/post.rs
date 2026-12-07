// The one way Tolkster posts: `send`, and `post_once` for a post that a command run again
// must not repeat, by an activity ID made from what it is for. A reply in a note's thread
// goes through `reply_once`, by a comment ID made the same way, and any other comment
// under a claim through `comment_once`.

use std::time::Duration;

use crate::error::Error;
use crate::linear::{ActivityInput, Reply};
use crate::ports::Calls;
use crate::state::{Store, derived_uuid, holding};
use crate::trace::{self, Work};

#[track_caller]
pub fn send(tracker: &dyn Calls, input: &ActivityInput) -> Result<String, Error> {
    tracker.post(input)
}

// Posts each of `inputs`, in order, one request for them all.
pub fn send_all(tracker: &dyn Calls, inputs: &[&ActivityInput]) -> Result<(), Error> {
    match inputs {
        [] => Ok(()),
        [one] => send(tracker, one).map(drop),
        _ => tracker.post_all(inputs),
    }
}

// Posts `input` with an activity ID made from `key`, so the tracker refuses a second post of
// it, and a refused post whose activity is there was posted by a run before this one.
pub fn post_once(tracker: &dyn Calls, key: &str, input: ActivityInput) -> Result<(), Error> {
    let id = derived_uuid(key);
    match send(tracker, &ActivityInput { id: Some(id.clone()), ..input }) {
        Ok(_) => Ok(()),
        Err(error) if tracker.activities_held(std::slice::from_ref(&id)).is_ok_and(|held| held == [true]) => {
            trace::event(Work::PostedAlready { key: key.into(), error });
            Ok(())
        }
        Err(error) => Err(error),
    }
}

// Which of the posts `post_once` would make from `keys` the tracker holds already, by one
// read, so a run of them tries only the rest. None when the read fails: then each is tried.
pub fn posted_of(tracker: &dyn Calls, keys: &[String]) -> Option<Vec<bool>> {
    let ids: Vec<String> = keys.iter().map(|key| derived_uuid(key)).collect();
    tracker.activities_held(&ids).ok()
}

// Posts `body` once as Tolkster's comment on issue `issue_id`, in the thread of its comment
// `parent` when there is one, under `claims`, held for good: a triage verdict.
// None when one was already taken, and nothing was posted. Should the post fail, the claims
// are given back.
pub fn comment_once(tracker: &dyn Calls, store: &dyn Store, issue_id: &str, parent: Option<&str>, body: &str, claims: &[String], token: &str) -> Result<Option<Reply>, Error> {
    let claims: Vec<(String, Option<Duration>)> = claims.iter().map(|claim| (claim.clone(), None)).collect();
    holding(store, &claims, token, || tracker.comment(issue_id, parent, body, None))
}

// Posts `body` once as Tolkster's reply in the thread of its comment `root` on issue
// `issue_id`, with a comment ID made from `key`, so the tracker refuses a second post of it,
// and a refused post whose comment is there was posted before. None when it was, and nothing
// was posted now.
pub fn reply_once(tracker: &dyn Calls, issue_id: &str, root: &str, body: &str, key: &str) -> Result<Option<Reply>, Error> {
    let id = derived_uuid(key);
    match tracker.comment(issue_id, Some(root), body, Some(&id)) {
        Ok(reply) => Ok(Some(reply)),
        Err(error) if tracker.comment_held(&id).unwrap_or(false) => {
            trace::event(Work::RepliedAlready { key: key.into(), error });
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

// The key of the one answer in the thread of `root` to the request at `request`: the turn's
// answer, or else its `stalled` or `noRepo` word, whichever is posted first.
pub fn answer_key(root: &str, request: &str) -> String {
    format!("thread {root} answer {request}")
}
