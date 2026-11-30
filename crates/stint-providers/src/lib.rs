//! Signs accounts in through the providers' own CLIs, keeps their logins in the Keychain,
//! and reads their live subscription quota.

mod accounts;
mod antigravity;
mod claude;
mod codex;
mod credential;
mod error;
mod http;
mod keychain;
mod plan;
mod signin;

pub use accounts::Accounts;
pub use credential::{AntigravityLogin, ClaudeLogin, CodexLogin, Credential, Vault};
pub use error::ProviderError;
pub use http::client as http_client;
pub use signin::{CliProvider, Enrolled, SignIn, SignInEvent, Watched, new_credential_key};
