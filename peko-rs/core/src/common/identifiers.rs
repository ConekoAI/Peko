//! The rule for a peko's name.

use thiserror::Error;

/// Validate an agent name.
///
/// Rules:
/// - Must be 1-64 characters
/// - Can contain alphanumeric characters, hyphens, and underscores
/// - Cannot contain path separators
/// - Cannot start or end with hyphen
pub fn validate_agent_name(name: &str) -> Result<(), ValidationError> {
    if name.is_empty() {
        return Err(ValidationError::Empty);
    }

    if name.len() > 64 {
        return Err(ValidationError::TooLong(64));
    }

    // Reject path-traversal spellings. The per-char alphanumeric check below
    // happens to reject `.` and therefore incidentally rejects `..`, but
    // spelling out the rule keeps the contract auditable and survives any
    // future relaxation of the per-char check.
    if name == ".." || name == "." || name.contains("..") {
        return Err(ValidationError::ContainsDotDot);
    }

    // Check for path separators
    if name.contains('/') || name.contains('\\') {
        return Err(ValidationError::ContainsPathSeparators);
    }

    // Check first and last characters
    if name.starts_with('-') || name.ends_with('-') {
        return Err(ValidationError::InvalidHyphenPlacement);
    }

    // Validate characters
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() && ch != '-' && ch != '_' {
            return Err(ValidationError::InvalidCharacter(ch));
        }
    }

    Ok(())
}

/// Validation error types
#[derive(Debug, Error, PartialEq)]
pub enum ValidationError {
    #[error("name cannot be empty")]
    Empty,

    #[error("name exceeds maximum length of {0} characters")]
    TooLong(usize),

    #[error("name cannot contain path separators")]
    ContainsPathSeparators,

    #[error("name cannot start or end with a hyphen")]
    InvalidHyphenPlacement,

    #[error("name contains invalid character: '{0}'")]
    InvalidCharacter(char),

    #[error("name contains reserved '..' segment")]
    ContainsDotDot,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_agent_name() {
        assert_eq!(validate_agent_name("my-agent"), Ok(()));
    }

    #[test]
    fn test_empty_name_rejected() {
        assert_eq!(validate_agent_name(""), Err(ValidationError::Empty));
    }

    #[test]
    fn test_path_separators_rejected() {
        for bad in ["myteam/my-agent", "team/subteam/agent", "my/agent@bad"] {
            assert_eq!(
                validate_agent_name(bad),
                Err(ValidationError::ContainsPathSeparators),
                "{bad}"
            );
        }
    }

    #[test]
    fn test_dotdot_rejected() {
        // `..` and embedded `..` both fail; this pins the explicit
        // path-traversal rule so future per-char tweaks don't regress.
        for bad in ["..", ".", "foo..bar", "a..b", "my.."] {
            assert_eq!(
                validate_agent_name(bad),
                Err(ValidationError::ContainsDotDot),
                "{bad}"
            );
        }
    }
}
