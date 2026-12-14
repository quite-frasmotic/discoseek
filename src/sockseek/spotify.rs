//! Spotify links without Spotify credentials: the public embed page of a track, album or playlist lists its
//! tracks, and each one becomes an "Artist - Title" search string that is fetched like any other search.
//! Nothing is downloaded from Spotify. Embed pages list at most 100 tracks of a playlist.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use url::Url;

use super::{Result, SockseekError};

const EMBED_URL: &str = "https://open.spotify.com/embed";
const SHORT_HOSTS: [&str; 3] = ["spotify.link", "www.spotify.link", "spoti.fi"];
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Spotify separates the artists of a track with a comma and a non-breaking space
const ARTIST_SEPARATOR: char = ',';

static OPEN_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https?://open\.spotify\.com/(?:intl-[a-z-]+/)?(?:track|album|playlist)/[A-Za-z0-9]+").unwrap()
});
static NEXT_DATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<script id="__NEXT_DATA__" type="application/json">(.*?)</script>"#).unwrap());

/// The search strings ("Artist - Title") of a Spotify track, album or playlist link, at most `limit`
pub async fn search_strings(http: &Client, link: &str, limit: usize) -> Result<Vec<String>> {
    let link = expand_short_link(http, link.trim()).await?;
    let (kind, id) = item_of(&link)?;
    let entity = embedded_entity(http, &kind, &id).await?;
    let strings: Vec<String> = entity.search_strings().into_iter().take(limit).collect();
    if strings.is_empty() {
        return Err(spotify_error("no playable tracks were found in this link"));
    }
    Ok(strings)
}

/// Short links (spotify.link) lead to the open.spotify.com page of the item
async fn expand_short_link(http: &Client, link: &str) -> Result<String> {
    let host = Url::parse(link).ok().and_then(|url| url.host_str().map(str::to_lowercase)).unwrap_or_default();
    if !SHORT_HOSTS.contains(&host.as_str()) {
        return Ok(link.to_owned());
    }
    let response = browser_get(http, link).await?;
    if response.url().host_str() == Some("open.spotify.com") {
        return Ok(response.url().to_string());
    }
    let page =
        response.text().await.map_err(|error| spotify_error(format!("could not open the short link: {error}")))?;
    OPEN_URL
        .find(&page)
        .map(|found| found.as_str().to_owned())
        .ok_or_else(|| spotify_error("the short link does not lead to a Spotify track, album or playlist"))
}

/// The kind ("track", "album" or "playlist") and the id of the item a link points to
fn item_of(link: &str) -> Result<(String, String)> {
    let url = Url::parse(link).map_err(|_| spotify_error("this is not a valid link"))?;
    let segments: Vec<&str> = url.path_segments().map(Iterator::collect).unwrap_or_default();
    let segments: Vec<&str> = segments.into_iter().filter(|segment| !segment.starts_with("intl-")).collect();
    match segments.as_slice() {
        [kind @ ("track" | "album" | "playlist"), id, ..] => Ok(((*kind).to_owned(), (*id).to_owned())),
        [kind, ..] => {
            Err(spotify_error(format!("{kind} links are not supported; use a track, album or playlist link")))
        }
        [] => Err(spotify_error("the link does not point to a track, album or playlist")),
    }
}

async fn embedded_entity(http: &Client, kind: &str, id: &str) -> Result<Entity> {
    let response = browser_get(http, &format!("{EMBED_URL}/{kind}/{id}")).await?;
    if !response.status().is_success() {
        return Err(spotify_error(format!("Spotify did not return this item (HTTP {})", response.status())));
    }
    let page = response.text().await.map_err(|error| spotify_error(error.to_string()))?;
    let json = NEXT_DATA
        .captures(&page)
        .and_then(|captures| captures.get(1))
        .ok_or_else(|| spotify_error("the Spotify page has an unknown format"))?;
    let data: NextData =
        serde_json::from_str(json.as_str()).map_err(|error| spotify_error(format!("unexpected page data: {error}")))?;
    Ok(data.props.page_props.state.data.entity)
}

async fn browser_get(http: &Client, url: &str) -> Result<reqwest::Response> {
    http.get(url)
        .header(reqwest::header::USER_AGENT, BROWSER_USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|error| spotify_error(format!("could not reach Spotify: {error}")))
}

fn spotify_error(message: impl std::fmt::Display) -> SockseekError {
    SockseekError::new(format!("Spotify: {message}"))
}

#[derive(Deserialize)]
struct NextData {
    props: Props,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Props {
    page_props: PageProps,
}

#[derive(Deserialize)]
struct PageProps {
    state: State,
}

#[derive(Deserialize)]
struct State {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    entity: Entity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entity {
    #[serde(default)]
    name: String,
    #[serde(default)]
    artists: Vec<Artist>,
    #[serde(default)]
    track_list: Vec<ListedTrack>,
}

#[derive(Deserialize)]
struct Artist {
    name: String,
}

#[derive(Deserialize)]
struct ListedTrack {
    title: String,
    /// The artists, separated by commas
    #[serde(default)]
    subtitle: String,
}

impl Entity {
    /// A track page has the track itself; album and playlist pages list their tracks
    fn search_strings(&self) -> Vec<String> {
        if self.track_list.is_empty() {
            let artist = self.artists.first().map_or("", |artist| artist.name.as_str());
            return search_string(&self.name, artist).into_iter().collect();
        }
        self.track_list.iter().filter_map(|track| search_string(&track.title, main_artist(&track.subtitle))).collect()
    }
}

/// The first artist only: extra artists make Soulseek searches miss
fn main_artist(artists: &str) -> &str {
    artists.split(ARTIST_SEPARATOR).next().unwrap_or("").trim()
}

fn search_string(title: &str, artist: &str) -> Option<String> {
    match (title.trim(), artist.trim()) {
        ("", _) => None,
        (title, "") => Some(title.to_owned()),
        (title, artist) => Some(format!("{artist} - {title}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_item_of_link() {
        let (kind, id) = item_of("https://open.spotify.com/intl-de/playlist/37i9dQ?si=x").unwrap();
        assert_eq!((kind.as_str(), id.as_str()), ("playlist", "37i9dQ"));
        assert!(item_of("https://open.spotify.com/artist/1").is_err());
    }

    #[test]
    fn lists_main_artist_and_title() {
        let json = r#"{"name":"Album","trackList":[{"title":"Song","subtitle":"Main, Guest"}]}"#;
        let entity: Entity = serde_json::from_str(json).unwrap();
        assert_eq!(entity.search_strings(), ["Main - Song"]);
    }
}
