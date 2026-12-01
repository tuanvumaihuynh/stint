//! The account's plan, which `/usage` leaves out, read from agy's Agent Client Protocol
//! server (`agy acp`).
//!
//! A new ACP session reports the plan, such as "Google AI Pro", in its `_meta`. Opening a
//! session sends no prompt and spends no quota, but agy saves it as a conversation under
//! the home it runs in, so it must run in a throwaway home.

use std::path::Path;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdout, Command};

use crate::error::ProviderError;

pub(super) const ARGS: [&str; 1] = ["acp"];
const INITIALIZE: u64 = 1;
const NEW_SESSION: u64 = 2;

/// Opens one session with the ACP server `command` starts and returns the plan it reports,
/// or `None` when it reports none. `work` is the session's working directory. The server
/// is killed afterwards.
pub(super) async fn ask(
    mut command: Command,
    work: &Path,
) -> Result<Option<String>, ProviderError> {
    let program = command.as_std().get_program().to_owned();
    let mut child = command
        .args(ARGS)
        .current_dir(work)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(ProviderError::io(&program))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(ProviderError::CliFailed("agy acp has no pipes".to_owned()));
    };
    let mut lines = BufReader::new(stdout).lines();

    let initialize = json!({"protocolVersion": 1, "clientCapabilities": {}});
    let session = json!({"cwd": work, "mcpServers": []});
    let mut reply = Value::Null;
    for (id, method, params) in [
        (INITIALIZE, "initialize", initialize),
        (NEW_SESSION, "session/new", session),
    ] {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut line = request.to_string();
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(ProviderError::io(&program))?;
        stdin.flush().await.map_err(ProviderError::io(&program))?;
        reply = answer(&mut lines, id).await?;
    }
    child.start_kill().ok();
    child.wait().await.ok();
    Ok(plan(&reply))
}

/// Reads messages until the answer to request `id`, skipping the server's notifications.
async fn answer(
    lines: &mut Lines<BufReader<ChildStdout>>,
    id: u64,
) -> Result<Value, ProviderError> {
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|err| ProviderError::CliFailed(format!("read agy acp: {err}")))?
    {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        // agy's error text is never passed on.
        if message.get("error").is_some() {
            return Err(ProviderError::CliFailed(format!(
                "agy acp refused request {id}"
            )));
        }
        return Ok(message);
    }
    Err(ProviderError::CliFailed(
        "agy acp stopped before answering".to_owned(),
    ))
}

/// The plan's display name in a `session/new` answer.
fn plan(reply: &Value) -> Option<String> {
    reply
        .pointer("/result/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = include_str!("testdata/acp_session_new.json");

    #[test]
    fn the_plan_comes_from_the_session_meta() {
        let reply: Value = serde_json::from_str(SESSION).unwrap();
        assert_eq!(plan(&reply).as_deref(), Some("Google AI Pro"));
    }

    #[test]
    fn a_session_without_a_tier_has_no_plan() {
        let reply = json!({"id": 2, "result": {"sessionId": "s", "_meta": {}}});
        assert_eq!(plan(&reply), None);
        let blank = json!({"result": {"_meta": {"antigravity": {"tier": {"name": " "}}}}});
        assert_eq!(plan(&blank), None);
    }
}
