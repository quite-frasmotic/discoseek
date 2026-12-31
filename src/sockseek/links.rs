//! Recognises the Spotify and YouTube links that can be fetched.

use url::Url;

use super::youtube::Video;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Spotify,
    YouTube,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    pub collection: Option<CollectionKind>,
}

/// What a link to several songs holds
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Playlist,
    Album,
}

impl Link {
    /// The link in the text, or `None` when the text is not a Spotify or YouTube link. A link to a video in
    /// a playlist is a link to the video.
    pub fn parse(text: &str) -> Option<Self> {
        let url = Url::parse(text.trim()).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let host = url.host_str()?.to_lowercase();
        if is_spotify_host(&host) {
            return Some(Self { kind: LinkKind::Spotify, collection: spotify_collection(url.path()) });
        }
        if is_youtube_host(&host) {
            let has_list = url.query_pairs().any(|(key, _)| key == "list");
            let is_playlist =
                Video::of_link(text).is_none() && (has_list || url.path().trim_end_matches('/') == "/playlist");
            let collection = is_playlist.then_some(CollectionKind::Playlist);
            return Some(Self { kind: LinkKind::YouTube, collection });
        }
        None
    }
}

fn spotify_collection(path: &str) -> Option<CollectionKind> {
    if path.contains("/playlist/") {
        Some(CollectionKind::Playlist)
    } else if path.contains("/album/") {
        Some(CollectionKind::Album)
    } else {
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
        assert_eq!(playlist, Link { kind: LinkKind::Spotify, collection: Some(CollectionKind::Playlist) });
        let album = Link::parse("https://open.spotify.com/album/4m2880jivSbbyEGAKfITCa").unwrap();
        assert_eq!(album.collection, Some(CollectionKind::Album));
        let video = Link::parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        assert_eq!(video, Link { kind: LinkKind::YouTube, collection: None });
        let list = Link::parse("https://youtube.com/playlist?list=PL1").unwrap();
        assert_eq!(list.collection, Some(CollectionKind::Playlist));
        let video_in_list = Link::parse("https://youtube.com/watch?v=dQw4w9WgXcQ&list=PL1").unwrap();
        assert_eq!(video_in_list, video);
        assert_eq!(Link::parse("daft punk around the world"), None);
        assert_eq!(Link::parse("https://example.com/playlist/1"), None);
    }
}
