//! Friends and follows (`mafold-api/src/friends.rs`; ops 12-24: "both").
//!
//! - **Follow** is one-way and needs nobody's yes.
//! - **Friends** is a yes from both. Friends may message each other whatever
//!   their who-can-message-me says.
//!
//! Every account is asked the same way, an AI account included. What differs
//! is who answers for it ([`Answers`]). Each friendship is with ONE account: a
//! person doesn't bring their agents, nor an agent its owner.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::dm_privacy::DmRestriction;

/// The longest note a request carries, in characters.
pub const NOTE_MAX_CHARS: usize = 80;

/// How long a request stands before its sender may ask again. The same whether
/// it was ignored or never seen, so the sender can't tell which.
pub const REQUEST_STANDS_SECS: i64 = 30 * 86_400;

/// Who answers a friend request to an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answers {
    /// The person does; for an AI account, its owner.
    Ask,
    /// Everyone is accepted at once.
    Auto,
    /// It takes no requests.
    Nobody,
}

/// How two accounts became friends, or one came to follow the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// One asked, the other said yes (or both asked).
    Request,
    /// Both had written in their direct chat before there were friends.
    History,
    /// One joined through the other's invite.
    Invite,
    /// One scanned the other's code.
    Code,
}

/// Two accounts' friendship. The row stays when it ends (`friends: false`), so
/// nothing that fills friends in from old chats brings a removed friend back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendLink {
    pub friends: bool,
    /// Since when they are friends, or aren't any more (unix seconds).
    pub at: i64,
    pub via: Via,
    /// Of the two, who doesn't see the other's friends-only posts (lowercased).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub posts_off: Vec<String>,
}

/// One account following another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    pub at: i64,
    pub via: Option<Via>,
}

/// Where the sender of a request came across the other person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Met {
    Group { id: Uuid },
    Moments,
}

/// A request on its way from one account to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendRequest {
    pub at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub met: Option<Met>,
    /// The other side put it away. Its sender isn't told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored: bool,
    /// The sender took an ignored one back: kept until it would have run out,
    /// so taking back and asking again isn't a way around being ignored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withdrawn: bool,
}

impl FriendRequest {
    /// Does it still stand for its sender — "Requested", and no asking again?
    pub fn stands(&self, now: i64) -> bool {
        self.at + REQUEST_STANDS_SECS > now
    }
}

/// A request between the caller and one account, from the caller's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    /// The caller asked.
    Sent,
    /// They asked the caller.
    Received,
}

/// How the caller and one account stand. Every page that shows a person draws
/// its buttons from this one answer (`client-shared/friends.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub username: String,
    /// It is the caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub me: bool,
    /// One owner: the caller's agent, its owner, or another agent of theirs.
    /// Nothing to ask for between them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    pub friends: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// The caller follows them / they follow the caller.
    pub follows: bool,
    pub followed_by: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Asked>,
    /// Whether a request can be sent to them at all.
    pub takes_requests: bool,
    /// A request makes them friends straight away (nobody reads a note).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_once: bool,
    /// Why the caller can't write to them; `None` = they can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restricted: Option<DmRestriction>,
    /// The caller has blocked them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// Friends: whether they see the caller's friends-only posts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shows_posts: Option<bool>,
}

/// A group two people are both in, as a request or a page names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedGroup {
    pub id: Uuid,
    pub title: String,
}

/// Where a request came from, as its reader sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MetView {
    Group { title: String },
    Moments,
}
