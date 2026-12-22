//! The agent: plain chat turns, the tool-calling loop, permissions and the system prompt.

pub mod agent_loop;
pub mod commands;
pub mod compact;
pub mod hop;
pub mod instructions;
pub mod maker;
pub mod permissions;
pub mod prompt;
pub mod route;
pub mod skills;
pub mod steer;
pub mod turn;

pub use agent_loop::{AgentInput, Approvals, run_agent_turn};
pub use compact::ContextInfo;
pub use instructions::home_dir;
pub use route::{Route, Step};
pub use steer::Steering;
pub use turn::{SessionEvent, TurnInput, record_refused, run_turn};
