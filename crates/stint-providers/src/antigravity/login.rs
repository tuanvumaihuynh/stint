use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::error::ProviderError;

const LEGACY_TOKEN: &str = "antigravity-oauth-token";
const UNIFIED_TOKEN: &str = "antigravity-oauth-token-unified";
const UNIFIED_MARKER: &str = "antigravity-oauth-token-unified-session";

fn cli_dir(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity-cli")
}

/// agy's token file under `home`, where it keeps its login with file token storage on.
pub(super) fn token_file(home: &Path, unified: bool) -> PathBuf {
    cli_dir(home).join(if unified { UNIFIED_TOKEN } else { LEGACY_TOKEN })
}

/// The empty file that tells agy its login is in the unified token file.
pub(super) fn unified_marker(home: &Path) -> PathBuf {
    cli_dir(home).join(UNIFIED_MARKER)
}

/// A login as agy saved it. The document is kept whole, so fields Stint does not read
/// reach agy again unchanged.
pub(super) struct Document {
    pub(super) value: Value,
    pub(super) email: Option<String>,
    pub(super) plan: Option<String>,
    pub(super) unified: bool,
}

// The document holds the tokens, which never reach logs.
impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("email", &self.email)
            .field("plan", &self.plan)
            .field("unified", &self.unified)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Fields {
    token: Token,
    id_token_email: Option<String>,
    tier_display_name: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Token {
    refresh_token: Option<String>,
}

impl Document {
    /// A login is usable only with a refresh token, which agy renews it from. A parse
    /// error could quote the tokens, so it says nothing more.
    pub(super) fn read(value: Value, unified: bool) -> Result<Self, ProviderError> {
        let fields = Fields::deserialize(&value)
            .map_err(|_| ProviderError::Unsupported("an agy login Stint cannot read".into()))?;
        if fields
            .token
            .refresh_token
            .is_none_or(|token| token.is_empty())
        {
            return Err(ProviderError::AuthMissing);
        }
        Ok(Self {
            value,
            email: fields.id_token_email.filter(|email| !email.is_empty()),
            plan: fields.tier_display_name.filter(|plan| !plan.is_empty()),
            unified,
        })
    }
}

/// Reads the login agy saved under `home`. A missing file means agy saved no login.
pub(super) fn load_home(home: &Path) -> Result<Document, ProviderError> {
    // agy ignores the unified token file unless the session marker exists, and picks the
    // unified login when both layouts are present.
    let unified = unified_marker(home).exists();
    load(&token_file(home, unified), unified)
}

fn load(file: &Path, unified: bool) -> Result<Document, ProviderError> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ProviderError::AuthMissing);
        }
        Err(err) => return Err(ProviderError::io(file)(err)),
    };
    let value = serde_json::from_str(&text)
        .map_err(|_| ProviderError::Unsupported("an agy login Stint cannot read".into()))?;
    Document::read(value, unified)
}

/// Writes a login under `home` where agy reads it, readable by this user only.
pub(super) fn write_home(home: &Path, value: &Value, unified: bool) -> Result<(), ProviderError> {
    let dir = cli_dir(home);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(ProviderError::io(&dir))?;
    let file = token_file(home, unified);
    create_private(&file)?
        .write_all(value.to_string().as_bytes())
        .map_err(ProviderError::io(&file))?;
    if unified {
        create_private(&unified_marker(home))?;
    }
    Ok(())
}

fn create_private(file: &Path) -> Result<fs::File, ProviderError> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(ProviderError::io(file))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;

    #[test]
    fn documents_need_a_refresh_token() {
        let value = json!({"token": {"access_token": "a", "refresh_token": "r"},
            "id_token_email": "someone@example.com", "tier_display_name": "Google AI Pro",
            "project_id": "kept"});
        let document = Document::read(value.clone(), false).unwrap();
        assert_eq!(document.email.as_deref(), Some("someone@example.com"));
        assert_eq!(document.plan.as_deref(), Some("Google AI Pro"));
        assert_eq!(document.value, value);
        for empty in [json!({"token": {"refresh_token": ""}}), json!({})] {
            assert!(matches!(
                Document::read(empty, false),
                Err(ProviderError::AuthMissing)
            ));
        }
    }

    #[test]
    fn debug_hides_tokens() {
        let document = Document::read(json!({"token": {"refresh_token": "SECRET"}}), true).unwrap();
        assert!(!format!("{document:?}").contains("SECRET"));
    }

    #[test]
    fn unreadable_logins_never_quote_them() {
        let err =
            Document::read(json!({"token": {"refresh_token": 12_345_678}}), false).unwrap_err();
        assert!(!err.to_string().contains("12345678"), "{err}");
    }

    fn mode(file: &Path) -> u32 {
        fs::metadata(file).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn legacy_logins_are_private_and_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let value = json!({"token": {"refresh_token": "r"}});
        write_home(dir.path(), &value, false).unwrap();
        assert_eq!(mode(&token_file(dir.path(), false)), 0o600);
        assert!(!unified_marker(dir.path()).exists());
        let document = load_home(dir.path()).unwrap();
        assert_eq!(document.value, value);
        assert!(!document.unified);
    }

    #[test]
    fn unified_logins_write_the_marker_and_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let value = json!({"token": {"refresh_token": "u"}});
        write_home(dir.path(), &value, true).unwrap();
        assert_eq!(mode(&token_file(dir.path(), true)), 0o600);
        assert_eq!(mode(&unified_marker(dir.path())), 0o600);
        assert!(!token_file(dir.path(), false).exists());
        let document = load_home(dir.path()).unwrap();
        assert_eq!(document.value, value);
        assert!(document.unified);
    }

    #[test]
    fn a_unified_token_without_the_marker_is_ignored() {
        let dir = tempfile::TempDir::new().unwrap();
        write_home(dir.path(), &json!({"token": {"refresh_token": "u"}}), true).unwrap();
        fs::remove_file(unified_marker(dir.path())).unwrap();
        assert!(matches!(
            load_home(dir.path()),
            Err(ProviderError::AuthMissing)
        ));
        let legacy = json!({"token": {"refresh_token": "l"}});
        write_home(dir.path(), &legacy, false).unwrap();
        let document = load_home(dir.path()).unwrap();
        assert_eq!(document.value, legacy);
        assert!(!document.unified);
    }

    #[test]
    fn the_unified_login_wins_when_both_exist() {
        let dir = tempfile::TempDir::new().unwrap();
        write_home(dir.path(), &json!({"token": {"refresh_token": "l"}}), false).unwrap();
        let unified = json!({"token": {"refresh_token": "u"}});
        write_home(dir.path(), &unified, true).unwrap();
        let document = load_home(dir.path()).unwrap();
        assert_eq!(document.value, unified);
        assert!(document.unified);
    }

    #[test]
    fn a_marker_without_a_unified_token_is_no_login() {
        let dir = tempfile::TempDir::new().unwrap();
        write_home(dir.path(), &json!({"token": {"refresh_token": "l"}}), false).unwrap();
        create_private(&unified_marker(dir.path())).unwrap();
        assert!(matches!(
            load_home(dir.path()),
            Err(ProviderError::AuthMissing)
        ));
    }
}
