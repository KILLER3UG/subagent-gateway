//! subagent-gateway: a local control plane that lets AI agents
//! (Claude Code, Codex, Gemini CLI, ...) run tasks on other models as subagents.

pub mod agent;
pub mod api;
pub mod config;
pub mod dto;
pub mod error;
pub mod events;
pub mod jobs;
pub mod mcp;
pub mod prefs;
pub mod messages;
pub mod providers;
pub mod review;
pub mod secrets;
pub mod skill;
pub mod skills;
pub mod state;
pub mod store;
