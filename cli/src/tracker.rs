// What a command tells its tracker and reads back from it, whichever tracker it is
// (ports.rs): Linear's shapes for them stay in linear.rs, so no type here carries a field only
// Linear has. A state is named by its type, the role each tracker maps its own states to
// (Shortcut's through the owner's `SHORTCUT_STATES`, docs/shortcut.md).

use serde::Deserialize;

mod activity;
mod plan;
pub use activity::{ActivityContent, ActivityInput, ActivityType, Choice, Kind};
pub use plan::{PlanInput, PlanStep, steps};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relation {
    Blocks,
    BlockedBy,
    Related,
    DuplicateOf,
}

#[derive(Debug, Deserialize)]
pub struct CreatedIssue {
    pub id: String,
    pub identifier: String,
    pub url: String,
}

// An issue named by `{ id identifier }`.
#[derive(Clone, Debug, Deserialize)]
pub struct IssueRef {
    pub id: String,
    pub identifier: String,
}

// A new issue's fields, or a change to an issue's, by the tracker's own IDs. A field left
// None stays as it is; `Some(None)` clears it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IssueInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<u8>,
    pub estimate: Option<Option<u32>>,
    pub assignee: Option<Option<String>>,
    pub team: Option<String>,
    pub parent: Option<String>,
    pub state: Option<String>,
    pub project: Option<Option<String>>,
    // A new issue's labels; a change's added and removed ones.
    pub labels: Vec<String>,
    pub added_labels: Vec<String>,
    pub removed_labels: Vec<String>,
    // Delegated to this user, the app's.
    pub delegate: Option<String>,
}

impl IssueInput {
    pub fn is_empty(&self) -> bool {
        *self == IssueInput::default()
    }
}

// Decoded by name, so a type Linear adds later is `Other` rather than a failed read.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(from = "String")]
pub enum StateType {
    Triage,
    Backlog,
    Unstarted,
    Started,
    Completed,
    Canceled,
    // Linear's Duplicate status: it has ended, as a cancelled issue has.
    Duplicate,
    // Anything Linear adds later: neither unstarted nor finished.
    Other,
}

impl StateType {
    const NAMED: [(StateType, &str); 7] = [
        (StateType::Triage, "triage"),
        (StateType::Backlog, "backlog"),
        (StateType::Unstarted, "unstarted"),
        (StateType::Started, "started"),
        (StateType::Completed, "completed"),
        (StateType::Canceled, "canceled"),
        (StateType::Duplicate, "duplicate"),
    ];

    pub fn is_unstarted(self) -> bool {
        matches!(self, StateType::Triage | StateType::Backlog | StateType::Unstarted)
    }

    pub fn is_finished(self) -> bool {
        matches!(self, StateType::Completed) || self.is_cancelled()
    }

    pub fn is_cancelled(self) -> bool {
        matches!(self, StateType::Canceled | StateType::Duplicate)
    }
}

impl From<String> for StateType {
    fn from(name: String) -> StateType {
        StateType::from(name.as_str())
    }
}

impl From<&str> for StateType {
    fn from(name: &str) -> StateType {
        Self::NAMED.iter().find(|(_, n)| *n == name).map_or(StateType::Other, |(t, _)| *t)
    }
}

// What `in_review` did, as the CLI prints it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Review {
    Moved,
    // Already in review, past it, or finished.
    Unchanged,
    // The team has no started state with "review" in its name.
    NoReviewState,
}

impl Review {
    pub fn as_str(self) -> &'static str {
        match self {
            Review::Moved => "moved",
            Review::Unchanged => "unchanged",
            Review::NoReviewState => "no review state",
        }
    }
}
