//! Groq LLM client and tool-use agent loop (owner: P1).

pub mod agent;
pub mod channel;
pub mod client;
pub mod config;
pub mod flow;
pub mod import_ai;
pub mod parse;
#[cfg(test)]
mod test_util;
pub mod tools;

pub use agent::{Agent, AgentError, Run, Tool};
pub use channel::{
    ChannelError, ChatReply, ChatState, add_to_quote, deliver_quote, handle_message, on_decision,
    resolve_customer,
};
pub use client::{Client, Error};
pub use config::llm_client;
pub use flow::{FlowError, Outcome, Resumed, draft_quote, resume};
pub use import_ai::make_import_json;
pub use parse::{ParseError, ParsedEnquiry, RequestedItem, parse_enquiry};
pub use tools::shop_tools;
