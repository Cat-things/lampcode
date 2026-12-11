//! The agent: plain chat turns, the tool-calling loop, permissions and the system prompt.

pub mod agent_loop;
pub mod hop;
pub mod permissions;
pub mod prompt;
pub mod turn;

pub use agent_loop::{AgentInput, Approvals, run_agent_turn};
pub use turn::{SessionEvent, TurnInput, record_refused, run_turn};
