//! Voice and video calls on the wire (`mafold-api/src/calls`).
//!
//! A call belongs to a conversation and is announced there by one message with
//! a `{% mafold/call %}` card. While it lives, everyone in it holds a
//! [`Call`], pushed whole as `events.call` on every change. Sound and picture
//! never touch Mafold: they go through the vendor named in [`CallMedia`].

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The live event, one [`Call`] whole.
pub const EVENT: &str = "events.call";
/// The rollout flag the api and the clients gate on.
pub const FLAG: &str = "calls";
/// Recording a call has its own: off, nobody new may ask to record.
pub const RECORD_FLAG: &str = "callRecording";

/// Where one person stands in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonState {
    Ringing,
    In,
    Left,
    Declined,
    Missed,
}

/// How a call stands, and once it is over, how it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallState {
    /// Nobody has answered yet.
    Ringing,
    Live,
    /// Somebody answered, and it is over.
    Ended,
    /// The caller hung up before anybody answered.
    Cancelled,
    Declined,
    Missed,
}

impl CallState {
    pub fn over(self) -> bool {
        !matches!(self, Self::Ringing | Self::Live)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallPerson {
    /// Their account is the conversation's: everyone in a call is in the chat.
    pub username: String,
    /// Their number at the media vendor: how a stream is matched to a person.
    pub uid: u32,
    pub state: PersonState,
    pub mic: bool,
    pub cam: bool,
    /// The client they are in with (`CallsJoin::client`). Another client of
    /// theirs sees by it that the call was answered elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingState {
    /// Nobody has agreed yet, so nothing is kept.
    Asking,
    On,
    Paused,
}

/// Somebody records the call: its sound, on their own device. The server
/// keeps who agreed; a voice that isn't in `yes` (or `by`) is never recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRecording {
    pub id: Uuid,
    pub by: String,
    /// The client of theirs that records.
    pub client: String,
    pub state: RecordingState,
    pub yes: Vec<String>,
    pub no: Vec<String>,
    /// Seconds recorded before `since`; the clock runs on from there.
    #[serde(default)]
    pub secs: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Call {
    pub id: Uuid,
    /// Goes up with every change, so a client can tell an answer that was
    /// overtaken by an event from news.
    #[serde(default)]
    pub rev: u32,
    pub conversation_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<Uuid>,
    /// The message that announced it.
    pub message_id: Uuid,
    /// Started as a video call. Anyone may turn a camera on in any call.
    pub video: bool,
    /// Who called.
    pub by: String,
    pub state: CallState,
    pub started_at: DateTime<Utc>,
    /// When the first person answered: what the clock counts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<DateTime<Utc>>,
    pub people: Vec<CallPerson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<CallRecording>,
}

/// What one client needs to send and receive sound and picture. Handed only
/// to the person joining, never broadcast.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallMedia {
    /// `agora`. A client that doesn't know the word can't take the call.
    pub vendor: String,
    pub app_id: String,
    pub channel: String,
    pub uid: u32,
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

/// The answer to `calls/start` and `calls/join`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallTicket {
    pub call: Call,
    pub media: CallMedia,
}
