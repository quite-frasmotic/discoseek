//! What a song fetch is doing, for a message that shows its progress.

use tokio::sync::watch;

/// Receives the status of a fetch as it changes
pub type StatusSender = watch::Sender<FetchStatus>;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum FetchStatus {
    #[default]
    Starting,
    /// Waiting for another request's download of the same song
    Joining,
    Searching {
        results: u64,
    },
    Downloading {
        user: Option<String>,
        percent: Option<f64>,
    },
    YouTube,
    Storing,
}

impl FetchStatus {
    pub fn describe(&self) -> String {
        match self {
            Self::Starting => "Starting the search...".into(),
            Self::Joining => "Waiting for the download of the same song...".into(),
            Self::Searching { results: 0 } => "Searching Soulseek...".into(),
            Self::Searching { results } => format!("Searching Soulseek: {results} results so far..."),
            Self::Downloading { user, percent } => downloading(user.as_deref(), *percent),
            Self::YouTube => "Not found on Soulseek, trying YouTube...".into(),
            Self::Storing => "Downloaded, adding it to the cache...".into(),
        }
    }
}

fn downloading(user: Option<&str>, percent: Option<f64>) -> String {
    let from = user.map(|user| format!(" from **{user}**")).unwrap_or_default();
    let progress = percent.map(|percent| format!(": {percent:.0}%")).unwrap_or_default();
    format!("Downloading{from}{progress}...")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_downloads() {
        let status = FetchStatus::Downloading { user: Some("peer".into()), percent: Some(42.4) };
        assert_eq!(status.describe(), "Downloading from **peer**: 42%...");
        assert_eq!(FetchStatus::Downloading { user: None, percent: None }.describe(), "Downloading...");
    }
}
