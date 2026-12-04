//! Google Antigravity accounts, read through Antigravity's own CLI, `agy`.
//!
//! Every sign-in and every quota read runs agy with a private home and file token
//! storage, so it never reads or changes the person's own agy login or its Keychain item.
//! agy renews an expired access token itself while it reads quota or the plan; Stint
//! keeps what agy leaves behind.

mod login;
mod tier;
mod usage;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use stint_core::QuotaWindow;

use crate::credential::{AntigravityLogin, Credential};
use crate::error::ProviderError;
use crate::signin::{self, Enrolled};

pub(crate) const PROGRAM: &str = "agy";
// Keeps agy's login in files under its home instead of the Keychain item it shares.
const FILE_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
// Variables that would point agy at an API key instead of the account's Google login.
const UNSET: [&str; 3] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GENAI_USE_VERTEXAI",
];
// Spends no model tokens. Signed out, it asks for a sign-in first.
const USAGE: [&str; 4] = ["-p", "/usage", "--output-format", "json"];
// agy refuses an interactive sign-in without a controlling terminal, which an app started
// from Finder lacks, so the sign-in runs under script(1) to get one.
const SCRIPT: &str = "/usr/bin/script";
// agy takes about four seconds; a longer wait means it is stuck.
const RUN_LIMIT: Duration = Duration::from_secs(90);
// A run's home older than this was left by a read that never cleaned up, such as one cut
// short by a crash. It still holds a login, so it is removed.
const STALE_RUN: Duration = Duration::from_mins(10);
// Signed out, agy runs `open` on the Google sign-in link from its PATH. A read runs on a
// schedule with nobody watching, so a run puts this in front of `open` to drop the link.
const NO_BROWSER: &str = "/usr/bin/true";

/// What a quota read found.
pub(crate) struct Read {
    pub(crate) windows: Vec<QuotaWindow>,
    /// The login as agy left it, when agy renewed it during the read.
    pub(crate) renewed: Option<AntigravityLogin>,
}

/// What a plan read found.
pub(crate) struct Plan {
    /// The plan, such as "Google AI Pro", when agy reports one.
    pub(crate) plan: Option<String>,
    /// The login as agy left it, when agy renewed it during the read.
    pub(crate) renewed: Option<AntigravityLogin>,
}

/// The sign-in to run in `home`: agy asks for a sign-in, prints the Google sign-in link,
/// reads the code the callback page shows from stdin, then reads quota once.
pub(crate) fn sign_in_command(agy: &Path, home: &Path) -> Command {
    let mut command = isolated(SCRIPT, home);
    command.args(["-q", "/dev/null"]).arg(agy).args(USAGE);
    command
}

/// Reads the login a finished sign-in left in `home`.
pub(crate) fn import(home: &Path) -> Result<Enrolled, ProviderError> {
    let document = login::load(&login::token_file(home))?;
    Ok(Enrolled {
        email: document.email,
        plan: document.plan,
        credential: Credential::Antigravity(AntigravityLogin {
            agy: Some(document.value),
        }),
    })
}

/// Reads an account's quota by running agy with its login in a fresh home under `runs`.
pub(crate) async fn usage(login: &AntigravityLogin, runs: &Path) -> Result<Read, ProviderError> {
    let agy = signin::find_program(PROGRAM)?;
    read(&agy, login, runs).await
}

/// Reads an account's plan by opening an agy session with its login in a fresh home
/// under `runs`.
pub(crate) async fn plan(login: &AntigravityLogin, runs: &Path) -> Result<Plan, ProviderError> {
    let agy = signin::find_program(PROGRAM)?;
    read_plan(&agy, login, runs).await
}

async fn read(
    program: &Path,
    login: &AntigravityLogin,
    runs: &Path,
) -> Result<Read, ProviderError> {
    let (saved, run) = prepare(login, runs)?;
    let mut command = tokio::process::Command::from(run.command(program)?);
    command
        .args(USAGE)
        .current_dir(&run.work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(RUN_LIMIT, command.output())
        .await
        .map_err(|_| {
            ProviderError::CliFailed(format!("no answer within {} s", RUN_LIMIT.as_secs()))
        })?
        .map_err(ProviderError::io(program))?;
    let windows = usage::read(&output.stdout, output.status.code())?;
    Ok(Read {
        windows,
        renewed: renewed(&run, &saved),
    })
}

async fn read_plan(
    program: &Path,
    login: &AntigravityLogin,
    runs: &Path,
) -> Result<Plan, ProviderError> {
    let (saved, run) = prepare(login, runs)?;
    let command = tokio::process::Command::from(run.command(program)?);
    let plan = tokio::time::timeout(RUN_LIMIT, tier::ask(command, &run.work))
        .await
        .map_err(|_| {
            ProviderError::CliFailed(format!("no answer within {} s", RUN_LIMIT.as_secs()))
        })??;
    Ok(Plan {
        plan,
        renewed: renewed(&run, &saved),
    })
}

/// A fresh run whose home holds the account's login.
fn prepare(login: &AntigravityLogin, runs: &Path) -> Result<(login::Document, Run), ProviderError> {
    // Logins saved before Stint signed in through agy cannot be handed to it.
    let saved = login.agy.as_ref().ok_or(ProviderError::SignInExpired)?;
    let saved = login::Document::read(saved.clone())?;
    remove_stale_runs(runs);
    let run = Run::create(runs)?;
    login::write(&login::token_file(&run.home), &saved.value)?;
    Ok((saved, run))
}

/// The login agy left in the run's home, when it differs from the one handed to it.
fn renewed(run: &Run, saved: &login::Document) -> Option<AntigravityLogin> {
    login::load(&login::token_file(&run.home))
        .ok()
        .filter(|left| left.value != saved.value && left.email == saved.email)
        .map(|left| AntigravityLogin {
            agy: Some(left.value),
        })
}

fn isolated(program: impl AsRef<OsStr>, home: &Path) -> Command {
    let mut command = Command::new(program);
    command.env("HOME", home).env(FILE_STORAGE, "1");
    for name in UNSET {
        command.env_remove(name);
    }
    command
}

// Runs end within `RUN_LIMIT`, so one past `STALE_RUN` belongs to no live read.
fn remove_stale_runs(runs: &Path) {
    let Ok(entries) = fs::read_dir(runs) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > STALE_RUN));
        if stale && let Err(err) = fs::remove_dir_all(entry.path()) {
            eprintln!("stint: remove {}: {err}", entry.path().display());
        }
    }
}

/// A private home, working directory, and `PATH` entry for one read, removed when dropped.
struct Run {
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
    bin: PathBuf,
}

impl Run {
    fn create(runs: &Path) -> Result<Self, ProviderError> {
        let root = runs.join(signin::random_name());
        let (home, work, bin) = (root.join("home"), root.join("work"), root.join("bin"));
        for dir in [&home, &work, &bin] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(ProviderError::io(dir))?;
        }
        // A link, not a written script: a child forked while a script is open for writing
        // would make running it fail with "Text file busy".
        let open = bin.join("open");
        std::os::unix::fs::symlink(NO_BROWSER, &open).map_err(ProviderError::io(&open))?;
        Ok(Self {
            root,
            home,
            work,
            bin,
        })
    }

    /// Runs `program` isolated in this run's home, unable to open a browser.
    fn command(&self, program: &Path) -> Result<Command, ProviderError> {
        let mut command = isolated(program, &self.home);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(self.bin.clone()).chain(std::env::split_paths(&path));
        // Joining fails only when `bin` holds ':'. Running agy without it in front could
        // open a browser, so the read fails instead.
        let path = std::env::join_paths(dirs).map_err(|_| {
            ProviderError::CliFailed(format!("{} cannot be on PATH", self.bin.display()))
        })?;
        command.env("PATH", path);
        Ok(command)
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.root) {
            eprintln!("stint: remove {}: {err}", self.root.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use serde_json::json;

    use super::*;

    fn saved() -> serde_json::Value {
        json!({
            "token": {
                "access_token": "old-access",
                "token_type": "Bearer",
                "refresh_token": "refresh",
                "expiry": "2026-11-30T09:00:00+07:00",
                "expires_in": 3599
            },
            "auth_method": "consumer",
            "id_token_email": "someone@example.com"
        })
    }

    fn login() -> AntigravityLogin {
        AntigravityLogin { agy: Some(saved()) }
    }

    // Writes an executable script from a child shell. Writing it from the test process
    // races with other tests spawning: a child forked while the file is open for writing
    // keeps it open, and running the script then fails with "Text file busy".
    fn install(path: &Path, script: &str) -> PathBuf {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
            .arg(path)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), script.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        path.to_path_buf()
    }

    // Plays agy: checks it was isolated and cannot open a browser, prints `reply`, and may renew the login in place.
    fn fake_agy(dir: &Path, reply: &str, renew: bool, exit: i32) -> PathBuf {
        let renewed = if renew {
            let mut value = saved();
            value["token"]["access_token"] = json!("new-access");
            format!(
                "printf '%s' '{value}' > \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\""
            )
        } else {
            String::new()
        };
        let script = format!(
            "#!/bin/sh
             [ \"${FILE_STORAGE}\" = 1 ] || exit 9
             [ \"$(readlink \"$(command -v open)\")\" = {NO_BROWSER} ] || exit 5
             [ -z \"$GEMINI_API_KEY\" ] || exit 9
             grep -q refresh \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\" || exit 8
             {renewed}
             cat '{reply}'
             exit {exit}"
        );
        install(&dir.join("agy"), &script)
    }

    // Plays `agy acp`: checks it cannot open a browser, answers initialize and session/new, with a notification between,
    // may renew the login, then stays up like the real server until it is killed.
    fn fake_acp(dir: &Path, session: &str, renew: bool) -> PathBuf {
        let renewed = if renew {
            let mut value = saved();
            value["token"]["access_token"] = json!("new-access");
            format!(
                "printf '%s' '{value}' > \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\""
            )
        } else {
            String::new()
        };
        let script = format!(
            "#!/bin/sh
             [ \"$1\" = acp ] || exit 7
             [ \"${FILE_STORAGE}\" = 1 ] || exit 9
             [ \"$(readlink \"$(command -v open)\")\" = {NO_BROWSER} ] || exit 5
             read -r line
             case \"$line\" in *initialize*) ;; *) exit 6;; esac
             echo '{{\"jsonrpc\":\"2.0\",\"method\":\"notice\"}}'
             echo '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}'
             read -r line
             case \"$line\" in *session/new*) ;; *) exit 6;; esac
             {renewed}
             tr -d '\\n' < '{session}'
             echo
             exec sleep 30"
        );
        install(&dir.join("agy"), &script)
    }

    fn run_plan(agy: &Path, login: &AntigravityLogin, runs: &Path) -> Result<Plan, ProviderError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(read_plan(agy, login, runs))
    }

    #[test]
    fn reads_the_plan_from_a_session_and_keeps_a_renewed_login() {
        let dir = tempfile::TempDir::new().unwrap();
        let runs = dir.path().join("runs");
        let agy = fake_acp(dir.path(), &testdata("acp_session_new.json"), true);
        let started = std::time::Instant::now();
        let read = run_plan(&agy, &login(), &runs).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "agy acp was not killed"
        );
        assert_eq!(read.plan.as_deref(), Some("Google AI Pro"));
        let renewed = read.renewed.unwrap().agy.unwrap();
        assert_eq!(renewed["token"]["access_token"], "new-access");
        // The run's home, and the session agy saved in it, are gone.
        assert_eq!(fs::read_dir(&runs).unwrap().count(), 0);
    }

    #[test]
    fn a_session_without_a_tier_has_no_plan() {
        let dir = tempfile::TempDir::new().unwrap();
        let session = dir.path().join("session.json");
        fs::write(
            &session,
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}"#,
        )
        .unwrap();
        let agy = fake_acp(dir.path(), session.to_str().unwrap(), false);
        let read = run_plan(&agy, &login(), &dir.path().join("runs")).unwrap();
        assert_eq!(read.plan, None);
        assert!(read.renewed.is_none());
    }

    #[test]
    fn a_refused_session_is_a_failure() {
        let dir = tempfile::TempDir::new().unwrap();
        let session = dir.path().join("session.json");
        fs::write(
            &session,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#,
        )
        .unwrap();
        let agy = fake_acp(dir.path(), session.to_str().unwrap(), false);
        let err = run_plan(&agy, &login(), &dir.path().join("runs"))
            .err()
            .unwrap();
        assert!(matches!(&err, ProviderError::CliFailed(_)), "{err}");
        assert!(!err.to_string().contains("Authentication"));
    }

    fn run(agy: &Path, login: &AntigravityLogin, runs: &Path) -> Result<Read, ProviderError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(read(agy, login, runs))
    }

    fn testdata(name: &str) -> String {
        format!(
            "{}/src/antigravity/testdata/{name}",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    #[test]
    fn reads_quota_and_keeps_a_renewed_login() {
        let dir = tempfile::TempDir::new().unwrap();
        let runs = dir.path().join("runs");
        let agy = fake_agy(dir.path(), &testdata("usage.json"), true, 0);
        let read = run(&agy, &login(), &runs).unwrap();
        assert_eq!(read.windows.len(), 4);
        let renewed = read.renewed.unwrap().agy.unwrap();
        assert_eq!(renewed["token"]["access_token"], "new-access");
        // The run's home is gone.
        assert_eq!(fs::read_dir(&runs).unwrap().count(), 0);
    }

    #[test]
    fn stale_runs_are_removed_and_fresh_ones_kept() {
        let dir = tempfile::TempDir::new().unwrap();
        let (stale, fresh) = (dir.path().join("stale"), dir.path().join("fresh"));
        fs::create_dir_all(stale.join("home")).unwrap();
        fs::create_dir_all(&fresh).unwrap();
        let old = std::time::SystemTime::now() - STALE_RUN - Duration::from_secs(60);
        fs::File::open(&stale).unwrap().set_modified(old).unwrap();
        remove_stale_runs(dir.path());
        assert!(!stale.exists());
        assert!(fresh.exists());
    }

    #[test]
    fn a_read_that_cannot_block_the_browser_does_not_run() {
        let dir = tempfile::TempDir::new().unwrap();
        let agy = fake_agy(dir.path(), &testdata("usage.json"), false, 0);
        let err = run(&agy, &login(), &dir.path().join("a:b")).err().unwrap();
        assert!(matches!(err, ProviderError::CliFailed(_)), "{err}");
    }

    #[test]
    fn an_unchanged_login_is_not_saved_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let agy = fake_agy(dir.path(), &testdata("usage.json"), false, 0);
        let read = run(&agy, &login(), &dir.path().join("runs")).unwrap();
        assert!(read.renewed.is_none());
    }

    #[test]
    fn a_signed_out_answer_means_sign_in_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let agy = fake_agy(dir.path(), &testdata("usage_signed_out.json"), false, 1);
        let err = run(&agy, &login(), &dir.path().join("runs")).err().unwrap();
        assert!(matches!(err, ProviderError::SignInExpired), "{err}");
    }

    #[test]
    fn logins_from_before_agy_must_sign_in_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let agy = fake_agy(dir.path(), &testdata("usage.json"), false, 0);
        let old = AntigravityLogin { agy: None };
        let err = run(&agy, &old, &dir.path().join("runs")).err().unwrap();
        assert!(matches!(err, ProviderError::SignInExpired), "{err}");
    }

    #[test]
    fn import_reads_the_login_agy_saved() {
        let dir = tempfile::TempDir::new().unwrap();
        login::write(&login::token_file(dir.path()), &saved()).unwrap();
        let enrolled = import(dir.path()).unwrap();
        assert_eq!(enrolled.email.as_deref(), Some("someone@example.com"));
        assert_eq!(enrolled.plan, None);
        assert!(
            matches!(&enrolled.credential, Credential::Antigravity(login) if login.agy == Some(saved()))
        );
        let empty = tempfile::TempDir::new().unwrap();
        assert!(matches!(
            import(empty.path()),
            Err(ProviderError::AuthMissing)
        ));
    }

    #[test]
    fn sign_in_runs_agy_under_a_terminal_in_the_private_home() {
        let home = Path::new("/private/home");
        let command = sign_in_command(Path::new("/bin/agy"), home);
        assert_eq!(command.get_program(), SCRIPT);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args,
            [
                "-q",
                "/dev/null",
                "/bin/agy",
                "-p",
                "/usage",
                "--output-format",
                "json"
            ]
        );
        let env = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.map(OsStr::to_owned))
        };
        assert_eq!(env("HOME"), Some(Some(OsString::from(home))));
        assert_eq!(env(FILE_STORAGE), Some(Some(OsString::from("1"))));
        assert_eq!(env("GEMINI_API_KEY"), Some(None));
    }
}
