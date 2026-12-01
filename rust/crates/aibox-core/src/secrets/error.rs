//! Typed error for secrets storage, state, and injection operations.
//!
//! `Display` and `Debug` implementations must never include secret values —
//! only secret names, file paths, permission modes, or static messages.

use std::path::PathBuf;

use crate::util::error::IoError;

/// Structured error returned by secrets store, state, and injection operations.
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error("Invalid secrets store path.")]
    InvalidPath,
    #[error("Invalid secret name '{name}'. Use ^[A-Z_][A-Z0-9_]*$.")]
    InvalidSecretName { name: String },
    #[error("Secret name must match ^[A-Z_][A-Z0-9_]*$.")]
    InvalidSecretNameFormat,
    #[error(
        "Refusing to read {} with insecure permissions ({mode:o}). Run: chmod 600 {}",
        path.display(),
        path.display()
    )]
    InsecurePermissions { path: PathBuf, mode: u32 },
    #[error("Invalid JSON in secrets file {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("Could not serialize secrets store: {0}")]
    Serialize(#[source] serde_json::Error),
    #[error("Select an environment before {action}.")]
    NoEnvironmentSelected { action: &'static str },
    #[error("{message}")]
    GlobalSecretReadOnly { name: String, message: String },
    #[error("{}", secret_not_found_msg(name, env.as_deref()))]
    SecretNotFound { name: String, env: Option<String> },
    #[error("{0}")]
    TempFile(&'static str),
    #[error("{0}")]
    InjectFailed(String),
}

fn secret_not_found_msg(name: &str, env: Option<&str>) -> String {
    match env {
        Some(env_name) => format!("Secret '{name}' does not belong to environment '{env_name}'."),
        None => format!("Secret '{name}' was not found."),
    }
}

impl From<SecretsError> for String {
    fn from(err: SecretsError) -> Self {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_not_found_messages_name_the_secret_and_environment() {
        let global = SecretsError::SecretNotFound {
            name: "API_KEY".to_string(),
            env: None,
        };
        assert_eq!(global.to_string(), "Secret 'API_KEY' was not found.");

        let scoped = SecretsError::SecretNotFound {
            name: "API_KEY".to_string(),
            env: Some("dev-box".to_string()),
        };
        assert_eq!(
            scoped.to_string(),
            "Secret 'API_KEY' does not belong to environment 'dev-box'."
        );
    }

    #[test]
    fn string_conversion_keeps_the_rendered_message() {
        let message: String = SecretsError::InvalidPath.into();
        assert_eq!(message, "Invalid secrets store path.");

        let invalid = SecretsError::InvalidSecretName {
            name: "lower".to_string(),
        };
        assert_eq!(
            invalid.to_string(),
            "Invalid secret name 'lower'. Use ^[A-Z_][A-Z0-9_]*$."
        );
        assert_eq!(String::from(SecretsError::TempFile("no temp")), "no temp");
    }
}
