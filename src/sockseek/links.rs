//! Recognises the Spotify and YouTube links that can be fetched.

use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Spotify,
    YouTube,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    /// A playlist or an album
    pub is_collection: bool,
}

impl Link {
    /// The link in the text, or `None` when the text is not a Spotify or YouTube link
    pub fn parse(text: &str) -> Option<Self> {
        let url = Url::parse(text.trim()).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let host = url.host_str()?.to_lowercase();
        if is_spotify_host(&host) {
            let is_collection = url.path().contains("/playlist/") || url.path().contains("/album/");
            return Some(Self { kind: LinkKind::Spotify, is_collection });
        }
        if is_youtube_host(&host) {
            let has_list = url.query_pairs().any(|(key, _)| key == "list");
            let is_collection = has_list || url.path().trim_end_matches('/') == "/playlist";
            return Some(Self { kind: LinkKind::YouTube, is_collection });
        }
        None
    }
}

fn is_spotify_host(host: &str) -> bool {
    matches!(host, "spotify.com" | "spotify.link" | "spoti.fi") || host.ends_with(".spotify.com")
}

fn is_youtube_host(host: &str) -> bool {
    matches!(host, "youtu.be" | "youtube.com") || host.ends_with(".youtube.com")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_links() {
        let playlist = Link::parse("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M").unwrap();
        assert_eq!(playlist, Link { kind: LinkKind::Spotify, is_collection: true });
        let video = Link::parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        assert_eq!(video, Link { kind: LinkKind::YouTube, is_collection: false });
        let list = Link::parse("https://youtube.com/watch?v=x&list=PL1").unwrap();
        assert!(list.is_collection);
        assert_eq!(Link::parse("daft punk around the world"), None);
        assert_eq!(Link::parse("https://example.com/playlist/1"), None);
    }
}
