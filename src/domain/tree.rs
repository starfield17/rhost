use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeIdentityError;

impl fmt::Display for TreeIdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid tree identity")
    }
}
impl std::error::Error for TreeIdentityError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeHash(String);

impl TreeHash {
    pub fn new(value: impl Into<String>) -> Result<Self, TreeIdentityError> {
        let value = value.into();
        if value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            Ok(Self(value))
        } else {
            Err(TreeIdentityError)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeName(String);

impl TreeName {
    pub fn new(value: impl Into<String>) -> Result<Self, TreeIdentityError> {
        let value = value.into();
        if (1..=64).contains(&value.len())
            && value.as_bytes()[0].is_ascii_alphanumeric()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            Ok(Self(value))
        } else {
            Err(TreeIdentityError)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
