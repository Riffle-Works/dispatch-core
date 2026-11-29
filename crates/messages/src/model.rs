//! What mail is made of: a message, and a delivery of it per recipient.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a message is for. Built-in kinds only; custom ones are `x-…`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Message,
    /// Asks something; can carry `choices` and be `blocking`.
    Question,
    /// Answers a question or a handoff, with `choice` when it had choices.
    Answer,
    /// Hands work over; answered `accept` or `decline` by default.
    Handoff,
    /// From the core itself: something happened.
    Notice,
}

/// Where one delivery of a message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryState {
    /// The recipient is away (its session ended); it arrives when it returns.
    Held,
    /// It is in the recipient's inbox, unread.
    Notified,
    /// The recipient read it.
    Read,
    /// The question it carries was answered.
    Answered,
    /// It never arrived: the line to a teammate's core refused it (`reason`
    /// says why: sent too fast, malformed).
    Failed,
    /// Its message's deadline passed before the recipient read it.
    Expired,
}

/// Where a message was written, when not on this core. Its words are
/// someone else's: fenced before an agent reads them, never a gate, never
/// a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// On a teammate's core, carried here by a shared project's line.
    Team,
    /// By someone a gateway on this core speaks for (an `ext:` address).
    Gateway,
}

/// How a delivery reached its recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Direct,
    Channel,
}

/// One message.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `m-` and hex.
    pub id: String,
    /// The id of the thread's first message.
    pub thread: String,
    pub reply_to: Option<String>,
    /// The sender's address.
    pub from: String,
    /// The addresses it was sent to, as given.
    pub to: Vec<String>,
    pub kind: Kind,
    pub body: String,
    /// Structured data; a gate's typed data lives here.
    pub data: Option<Value>,
    pub urgent: bool,
    /// The sender waits for the answer.
    pub blocking: bool,
    pub choices: Option<Vec<String>>,
    pub choice: Option<String>,
    pub created_at_ms: i64,
    /// On a message from a teammate's core: the name its device has on
    /// the team's signed list, as this core last verified it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// Its deadline, when its sender set one: a delivery still unread then
    /// becomes `expired`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    /// Where it was written, when not on this core; absent for this core's
    /// own sessions, its operator and the core itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

/// One recipient's copy of a message.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    /// `d-` and hex.
    pub id: String,
    pub message: String,
    pub recipient: String,
    pub via: Via,
    pub state: DeliveryState,
    pub updated_at_ms: i64,
    /// Why it failed or expired, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
