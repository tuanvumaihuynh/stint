use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::error::ProviderError;

/// agy's token file under `home`, where it keeps its login with file token storage on.
pub(super) fn token_file(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token")
}

/// A login as agy saved it. The document is kept whole, so fields Stint does not read
/// reach agy again unchanged.
pub(super) struct Document {
    pub(super) value: Value,
    pub(super) email: Option<String>,
    pub(super) plan: Option<String>,
}

// The document holds the tokens, which never reach logs.
impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("email", &self.email)
            .field("plan", &self.plan)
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
    pub(super) fn read(value: Value) -> Result<Self, ProviderError> {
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
        })
    }
}

/// Reads the login in agy's token file. A missing file means agy saved no login.
pub(super) fn load(file: &Path) -> Result<Document, ProviderError> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ProviderError::AuthMissing);
        }
        Err(err) => return Err(ProviderError::io(file)(err)),
    };
    let value = serde_json::from_str(&text)
        .map_err(|_| ProviderError::Unsupported("an agy login Stint cannot read".into()))?;
    Document::read(value)
}

/// Writes a login where agy reads it, readable by this user only.
pub(super) fn write(file: &Path, value: &Value) -> Result<(), ProviderError> {
    if let Some(dir) = file.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(ProviderError::io(dir))?;
    }
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)
        .map_err(ProviderError::io(file))?;
    out.write_all(value.to_string().as_bytes())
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
        let document = Document::read(value.clone()).unwrap();
        assert_eq!(document.email.as_deref(), Some("someone@example.com"));
        assert_eq!(document.plan.as_deref(), Some("Google AI Pro"));
        assert_eq!(document.value, value);
        for empty in [json!({"token": {"refresh_token": ""}}), json!({})] {
            assert!(matches!(
                Document::read(empty),
                Err(ProviderError::AuthMissing)
            ));
        }
    }

    #[test]
    fn debug_hides_tokens() {
        let document = Document::read(json!({"token": {"refresh_token": "SECRET"}})).unwrap();
        assert!(!format!("{document:?}").contains("SECRET"));
    }

    #[test]
    fn unreadable_logins_never_quote_them() {
        let err = Document::read(json!({"token": {"refresh_token": 12_345_678}})).unwrap_err();
        assert!(!err.to_string().contains("12345678"), "{err}");
    }

    #[test]
    fn written_logins_are_private_and_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = token_file(dir.path());
        let value = json!({"token": {"refresh_token": "r"}});
        write(&file, &value).unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load(&file).unwrap().value, value);
    }
}
