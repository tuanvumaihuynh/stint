use jiff::Timestamp;
use serde::Deserialize;
use stint_core::{Percentage, QuotaWindow, WindowKind};

use crate::error::ProviderError;

// agy's errors when it has no usable login: "authentication failed or timed out",
// "authentication required" without a terminal, or `agy usage`'s "Please sign in".
const SIGNED_OUT: [&str; 2] = ["authentication", "please sign in"];
// What agy before 1.5.22, which has no `usage` subcommand, prints for `agy usage`.
const NO_USAGE_COMMAND: &str = "unexpected argument \"usage\"";

#[derive(Deserialize, Default)]
#[serde(default)]
struct Reply {
    status: Option<String>,
    error: Option<String>,
    command: Option<Command>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Command {
    data: Data,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Data {
    groups: Vec<Group>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Group {
    name: Option<String>,
    buckets: Vec<Bucket>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Bucket {
    id: Option<String>,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
    disabled: bool,
}

/// Whether agy refused `agy usage` because it predates the subcommand.
pub(super) fn is_unsupported_subcommand(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr)
        .to_lowercase()
        .contains(NO_USAGE_COMMAND)
}

fn says_signed_out(text: &str) -> bool {
    let text = text.to_lowercase();
    SIGNED_OUT.iter().any(|phrase| text.contains(phrase))
}

/// Reads what `agy usage --json` (or `agy -p /usage --output-format json`) printed and how
/// it exited: each model
/// group's five-hour and weekly windows, scoped to the group, such as `gemini` or `3p` for
/// Claude and GPT models.
///
/// Disabled buckets, buckets without a remaining fraction, and windows of other lengths
/// are left out, as are reset times at the Unix epoch. A window reported twice keeps its
/// most used reading. agy's own output is never passed on.
pub(super) fn read(
    stdout: &[u8],
    stderr: &[u8],
    code: Option<i32>,
) -> Result<Vec<QuotaWindow>, ProviderError> {
    let reply = reply(stdout);
    let succeeded = code == Some(0)
        && reply
            .as_ref()
            .is_some_and(|reply| reply.status.as_deref() == Some("SUCCESS"));
    if !succeeded {
        let signed_out = reply
            .as_ref()
            .and_then(|reply| reply.error.as_deref())
            .is_some_and(says_signed_out)
            || says_signed_out(&String::from_utf8_lossy(stderr));
        return Err(if signed_out {
            ProviderError::SignInExpired
        } else {
            ProviderError::CliFailed(code.map_or_else(
                || "stopped by a signal".to_owned(),
                |code| format!("exit code {code}"),
            ))
        });
    }
    let groups = reply
        .and_then(|reply| reply.command)
        .map_or_else(Vec::new, |command| command.data.groups);
    if groups.is_empty() {
        return Err(ProviderError::CliFailed(
            "no quota in agy's answer".to_owned(),
        ));
    }

    let mut windows: Vec<QuotaWindow> = Vec::new();
    for group in &groups {
        for bucket in group.buckets.iter().filter(|bucket| !bucket.disabled) {
            let Some(window) = window(group, bucket) else {
                continue;
            };
            match windows
                .iter_mut()
                .find(|known| known.kind == window.kind && known.scope == window.scope)
            {
                Some(known) if known.used.get() < window.used.get() => *known = window,
                Some(_) => {}
                None => windows.push(window),
            }
        }
    }
    Ok(windows)
}

/// agy prints one JSON object; anything printed before it is skipped.
fn reply(stdout: &[u8]) -> Option<Reply> {
    let text = String::from_utf8_lossy(stdout);
    serde_json::from_str(text.trim()).ok().or_else(|| {
        text.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .and_then(|line| serde_json::from_str(line).ok())
    })
}

fn window(group: &Group, bucket: &Bucket) -> Option<QuotaWindow> {
    let id = bucket.id.as_deref().unwrap_or_default();
    let (stem, kind_from_id) = if let Some(stem) = id.strip_suffix("-5h") {
        (stem, Some(WindowKind::FiveHour))
    } else if let Some(stem) = id.strip_suffix("-weekly") {
        (stem, Some(WindowKind::SevenDay))
    } else {
        (id, None)
    };
    let kind_from_window = match bucket.window.as_deref() {
        Some("5h") => Some(WindowKind::FiveHour),
        Some("weekly" | "7d") => Some(WindowKind::SevenDay),
        Some(_) => return None,
        None => None,
    };
    let kind = match (kind_from_window, kind_from_id) {
        (Some(a), Some(b)) if a != b => return None,
        (Some(kind), _) | (None, Some(kind)) => kind,
        (None, None) => return None,
    };
    let scope = if stem.is_empty() {
        group.name.as_deref()?.to_lowercase()
    } else {
        stem.to_owned()
    };
    let remaining = bucket
        .remaining_fraction
        .filter(|fraction| (0.0..=1.0).contains(fraction))?;
    Some(QuotaWindow {
        kind,
        scope: Some(scope),
        used: Percentage::new(100.0 * (1.0 - remaining)).ok()?,
        resets_at: bucket
            .reset_time
            .as_deref()
            .and_then(|at| at.parse::<Timestamp>().ok())
            // agy reports the epoch for a bucket whose window has not started.
            .filter(|at| at.as_millisecond() > 0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE: &[u8] = include_bytes!("testdata/usage.json");
    const SIGNED_OUT: &[u8] = include_bytes!("testdata/usage_signed_out.json");

    fn wrap(groups: &str) -> Vec<u8> {
        format!(
            r#"{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":{groups}}}}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn recorded_usage_scopes_windows_to_groups() {
        let windows = read(USAGE, b"", Some(0)).unwrap();
        let expected = [
            (WindowKind::SevenDay, "gemini", 36.718),
            (WindowKind::FiveHour, "gemini", 0.0),
            (WindowKind::SevenDay, "3p", 42.608),
            (WindowKind::FiveHour, "3p", 2.301),
        ];
        assert_eq!(windows.len(), expected.len());
        for (window, (kind, scope, used)) in windows.iter().zip(expected) {
            assert_eq!(window.kind, kind);
            assert_eq!(window.scope.as_deref(), Some(scope));
            assert!((window.used.get() - used).abs() < 0.01, "{}", window.used);
            assert!(window.resets_at.is_some());
        }
    }

    #[test]
    fn signed_out_stderr_means_sign_in_again() {
        let stderr = b"Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.\n";
        assert!(matches!(
            read(b"", stderr, Some(1)),
            Err(ProviderError::SignInExpired)
        ));
    }

    #[test]
    fn other_stderr_is_never_passed_on() {
        let err = read(b"", b"Error: quota backend exploded at SECRET-42", Some(2)).unwrap_err();
        assert!(matches!(&err, ProviderError::CliFailed(how) if how == "exit code 2"));
        assert!(!err.to_string().contains("SECRET"), "{err}");
    }

    #[test]
    fn old_agy_refuses_the_usage_subcommand() {
        assert!(is_unsupported_subcommand(
            b"error: unexpected argument \"usage\" found\n"
        ));
        assert!(!is_unsupported_subcommand(b"Error: Please sign in"));
        assert!(!is_unsupported_subcommand(b""));
    }

    #[test]
    fn epoch_resets_are_dropped() {
        let stdout = wrap(
            r#"[{"name":"G","buckets":[
                {"id":"a-5h","remaining_fraction":1.0,"reset_time":"1970-01-01T00:00:00Z"},
                {"id":"a-weekly","remaining_fraction":0.5,"reset_time":"2026-12-20T00:00:00Z"}]}]"#,
        );
        let windows = read(&stdout, b"", Some(0)).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].resets_at, None);
        assert_eq!(
            windows[1].resets_at,
            Some("2026-12-20T00:00:00Z".parse().unwrap())
        );
    }

    #[test]
    fn buckets_without_a_remaining_fraction_are_skipped() {
        let stdout = wrap(
            r#"[{"name":"G","buckets":[
                {"id":"a-5h","reset_time":"1970-01-01T00:00:00Z"},
                {"id":"a-weekly","remaining_fraction":0.75}]}]"#,
        );
        let windows = read(&stdout, b"", Some(0)).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].kind, WindowKind::SevenDay);
    }

    #[test]
    fn signed_out_means_sign_in_again() {
        assert!(matches!(
            read(SIGNED_OUT, b"", Some(1)),
            Err(ProviderError::SignInExpired)
        ));
    }

    #[test]
    fn other_failures_say_how_agy_exited() {
        let failed = br#"{"status":"ERROR","error":"quota service unavailable"}"#;
        let err = read(failed, b"", Some(3)).unwrap_err();
        assert!(matches!(&err, ProviderError::CliFailed(how) if how == "exit code 3"));
        assert!(!err.to_string().contains("unavailable"));
        assert!(matches!(
            read(b"not json", b"", None),
            Err(ProviderError::CliFailed(_))
        ));
        // A success exit without a successful answer is still a failure.
        assert!(read(b"", b"", Some(0)).is_err());
        let author = br#"{"status":"ERROR","error":"unknown author"}"#;
        assert!(matches!(
            read(author, b"", Some(1)),
            Err(ProviderError::CliFailed(_))
        ));
    }

    #[test]
    fn an_answer_without_quota_is_a_failure() {
        assert!(matches!(
            read(&wrap("[]"), b"", Some(0)),
            Err(ProviderError::CliFailed(_))
        ));
    }

    #[test]
    fn output_before_the_answer_is_skipped() {
        let mut stdout = b"Updating agy...\n".to_vec();
        stdout.extend(wrap(
            r#"[{"name":"Gemini Models","buckets":[{"window":"5h","remaining_fraction":0.25}]}]"#,
        ));
        let windows = read(&stdout, b"", Some(0)).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].scope.as_deref(), Some("gemini models"));
        assert!((windows[0].used.get() - 75.0).abs() < 1e-9);
    }

    #[test]
    fn unclear_buckets_are_skipped_and_the_worst_duplicate_kept() {
        let stdout = wrap(
            r#"[{"name":"G","buckets":[
                {"id":"gemini-5h","window":"weekly","remaining_fraction":0.5},
                {"id":"daily-thing","window":"daily","remaining_fraction":0.5},
                {"id":"gemini-weekly","remaining_fraction":1.5},
                {"id":"off-5h","window":"5h","remaining_fraction":0.1,"disabled":true},
                {"id":"x-5h","remaining_fraction":0.9},
                {"id":"x-5h","remaining_fraction":0.2}]}]"#,
        );
        let windows = read(&stdout, b"", Some(0)).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].scope.as_deref(), Some("x"));
        assert!((windows[0].used.get() - 80.0).abs() < 1e-9);
    }
}
