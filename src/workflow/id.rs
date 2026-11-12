use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::queue::ParseIdError;

/// A workflow run's unique ID: a time-ordered UUID, which [`start`](super::Workflow::start)
/// returns.
///
/// ```
/// use laravel::workflow::RunId;
///
/// let id: RunId = "0198c3a0-7d6e-7c41-9a55-2f1f6f2f7a10".parse()?;
/// assert_eq!(id.to_string(), "0198c3a0-7d6e-7c41-9a55-2f1f6f2f7a10");
/// # Ok::<(), laravel::queue::ParseIdError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(uuid::Uuid);

impl RunId {
    pub(crate) fn generate() -> Self {
        Self(crate::str::uuid7())
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl FromStr for RunId {
    type Err = ParseIdError;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        id.parse().map(Self).map_err(ParseIdError)
    }
}
