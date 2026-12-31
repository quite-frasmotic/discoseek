//! Links to single YouTube videos. The daemon only reads playlist links, so the video's title is looked up
//! here (YouTube's public oEmbed endpoint, no key needed) and searched like any other song.

use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use url::Url;

use super::{Result, SockseekError};

const OEMBED_URL: &str = "https://www.youtube.com/oembed";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const ID_LENGTH: usize = 11;
/// Ends the names of the channels YouTube generates for artists
const TOPIC_SUFFIX: &str = " - Topic";

/// A YouTube video, by its id
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Video(String);

impl Video {
    /// The video a link points to, or `None` for other links, such as playlists
    pub fn of_link(link: &str) -> Option<Self> {
        let url = Url::parse(link.trim()).ok()?;
        let segments: Vec<&str> = url.path_segments()?.collect();
        let id = match segments.as_slice() {
            ["watch", ..] => url.query_pairs().find(|(key, _)| key == "v")?.1.into_owned(),
            ["shorts" | "live" | "embed", id, ..] => (*id).to_owned(),
            [id, ..] if url.host_str() == Some("youtu.be") => (*id).to_owned(),
            _ => return None,
        };
        is_video_id(&id).then_some(Self(id))
    }

    pub fn url(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.0)
    }

    /// "Artist - Title", from the title of the video and the name of its channel
    pub async fn search_string(&self, http: &Client) -> Result<String> {
        let request = http.get(OEMBED_URL).query(&[("format", "json"), ("url", &self.url())]);
        let response = request.timeout(REQUEST_TIMEOUT).send().await.map_err(youtube_error)?;
        if !response.status().is_success() {
            let status = response.status();
            return Err(youtube_error(format!("the video is private, not embeddable or does not exist ({status})")));
        }
        let details: Details = response.json().await.map_err(youtube_error)?;
        Ok(details.search_string())
    }
}

/// The id ends up in a yt-dlp command line, so nothing else may pass
fn is_video_id(text: &str) -> bool {
    text.len() == ID_LENGTH && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn youtube_error(message: impl std::fmt::Display) -> SockseekError {
    SockseekError::new(format!("YouTube: {message}"))
}

#[derive(Deserialize)]
struct Details {
    title: String,
    #[serde(rename = "author_name")]
    channel: String,
}

impl Details {
    fn search_string(&self) -> String {
        if self.title.contains(" - ") {
            return self.title.clone();
        }
        let artist = self.channel.strip_suffix(TOPIC_SUFFIX).unwrap_or(&self.channel);
        format!("{artist} - {}", self.title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_video_of_a_link() {
        let video = Some(Video("hFYzggWH3ZY".into()));
        assert_eq!(Video::of_link("https://www.youtube.com/watch?v=hFYzggWH3ZY&t=5"), video);
        assert_eq!(Video::of_link("https://youtu.be/hFYzggWH3ZY?si=x"), video);
        assert_eq!(Video::of_link("https://music.youtube.com/watch?v=hFYzggWH3ZY"), video);
        assert_eq!(Video::of_link("https://youtube.com/shorts/hFYzggWH3ZY"), video);
        assert_eq!(Video::of_link("https://www.youtube.com/playlist?list=PL1"), None);
    }

    #[test]
    fn rejects_ids_that_are_not_ids() {
        assert_eq!(Video::of_link("https://youtu.be/watch?v=x"), None);
        assert_eq!(Video::of_link("https://www.youtube.com/watch?v=%22%20--exec%20a"), None);
    }

    #[test]
    fn names_the_artist_of_a_video() {
        let details = |title: &str, channel: &str| Details { title: title.into(), channel: channel.into() };
        assert_eq!(details("Artist - Song", "Label").search_string(), "Artist - Song");
        assert_eq!(details("Song", "Artist - Topic").search_string(), "Artist - Song");
    }
}
