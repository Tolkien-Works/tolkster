// The activity types Tolkster posts, as `src/shared/linear.ts` has them. A tracker with no
// action, Shortcut, posts one as a thought.

use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActivityType {
    Thought,
    Elicitation,
    Response,
    Error,
    Action,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Prompt,
    // A thought or an action: work in progress, not an answer.
    Progress,
    Answer,
}

impl ActivityType {
    // Ordered as `tolkster activity`'s usage lists them.
    pub const ALL: [ActivityType; 5] = [ActivityType::Thought, ActivityType::Elicitation, ActivityType::Response, ActivityType::Error, ActivityType::Action];

    pub fn as_str(self) -> &'static str {
        match self {
            ActivityType::Thought => "thought",
            ActivityType::Elicitation => "elicitation",
            ActivityType::Response => "response",
            ActivityType::Error => "error",
            ActivityType::Action => "action",
        }
    }

    pub fn answers(self) -> bool {
        self.kind() == Kind::Answer
    }

    // Linear accepts ephemeral only on thoughts and actions.
    pub fn may_be_ephemeral(self) -> bool {
        matches!(self, ActivityType::Thought | ActivityType::Action)
    }

    pub fn kind(self) -> Kind {
        match self {
            ActivityType::Thought | ActivityType::Action => Kind::Progress,
            ActivityType::Elicitation | ActivityType::Response | ActivityType::Error => Kind::Answer,
        }
    }
}

impl std::str::FromStr for ActivityType {
    type Err = ();

    fn from_str(s: &str) -> Result<ActivityType, ()> {
        ActivityType::ALL.into_iter().find(|t| t.as_str() == s).ok_or(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActivityContent {
    // thought, elicitation, response or error
    Text { kind: ActivityType, body: String },
    Action { action: String, parameter: String, result: Option<String> },
}

// An elicitation's select options, which Linear offers as buttons. A pick comes back as the
// owner's prompt, holding its label or its value, so the two read as the same reply, the one
// the brief waits for; typing it does the same. A worker names an option, never writes one;
// only `listen` offers one from config, a repo's display name (`request::routed_repo`).
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub name: Cow<'static, str>,
    pub label: Cow<'static, str>,
    pub value: Cow<'static, str>,
}

impl Choice {
    pub const fn of(name: &'static str, label: &'static str, value: &'static str) -> Choice {
        Choice { name: Cow::Borrowed(name), label: Cow::Borrowed(label), value: Cow::Borrowed(value) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivityInput {
    pub session_id: String,
    pub content: ActivityContent,
    pub ephemeral: bool,
    // Chosen beforehand so a writer can find the activity again (state::Posting); None
    // lets the tracker choose.
    pub id: Option<String>,
    // An elicitation's select options; none sends no signal.
    pub options: Vec<Choice>,
}

impl ActivityInput {
    pub fn text(session_id: &str, kind: ActivityType, body: &str, ephemeral: bool) -> ActivityInput {
        ActivityInput { session_id: session_id.into(), content: ActivityContent::Text { kind, body: body.into() }, ephemeral, id: None, options: vec![] }
    }

    // Durable, with no result.
    pub fn action(session_id: &str, action: &str, parameter: &str) -> ActivityInput {
        ActivityInput {
            session_id: session_id.into(),
            content: ActivityContent::Action { action: action.into(), parameter: parameter.into(), result: None },
            ephemeral: false,
            id: None,
            options: vec![],
        }
    }
}

#[cfg(test)]
mod tests;
