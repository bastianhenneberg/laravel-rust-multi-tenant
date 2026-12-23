//! Tenants as an application uses them: which tenant a request is for, what runs as that tenant, and what keeps the
//! application from starting.

mod boot;
mod common;
mod console;
mod console_budgets;
#[cfg(feature = "mcp")]
mod console_mcp;
mod console_noted;
mod deletion;
mod dns;
mod domains;
mod identify;
mod lost_reply;
mod processes;
mod provision;
mod scope;
