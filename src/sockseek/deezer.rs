//! Deezer's public search (no key needed): the artwork of downloaded songs, and the exact artist, title and
//! length of a search string, so that Soulseek files can be checked against them.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

const API: &str = "https://api.deezer.com";
const RESULTS: &str = "10";

static BRACKETED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\(\[][^\)\]]*[\)\]]").unwrap());
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());

#[derive(Clone)]
pub struct Deezer {
    pub http: reqwest::Client,
}

/// A song as Deezer knows it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownSong {
    pub artist: String,
    pub title: String,
    /// In seconds
    pub length: u32,
}

impl Deezer {
    pub async fn search(&self, query: &str) -> anyhow::Result<Vec<DeezerTrack>> {
        let request = self.http.get(format!("{API}/search")).query(&[("q", query), ("limit", RESULTS)]);
        let found: DeezerSearch = request.send().await?.error_for_status()?.json().await?;
        Ok(found.data)
    }

    /// The song a search string names, when one result is exactly its words; `None` when unsure
    pub async fn identify(&self, query: &str) -> Option<KnownSong> {
        let results = self.search(query).await;
        let results = results.inspect_err(|error| tracing::info!("looking up {query:?} on Deezer failed: {error}"));
        identified(&results.ok()?, &words(query))
    }
}

/// The first result whose title is in the query and whose artist and title make up the whole query
fn identified(results: &[DeezerTrack], query: &HashSet<String>) -> Option<KnownSong> {
    results.iter().find_map(|track| {
        let (artist, title) = (track.artist.as_ref()?.name.clone()?, track.title.clone()?);
        let (artist_words, title_words) = (words(&artist), words(&title));
        let named: HashSet<String> = artist_words.union(&title_words).cloned().collect();
        let exact = !title_words.is_empty() && title_words.is_subset(query) && query.is_subset(&named);
        let length = track.duration.filter(|&length| length > 0)?;
        exact.then_some(KnownSong { artist, title, length })
    })
}

#[derive(Deserialize)]
struct DeezerSearch {
    #[serde(default)]
    data: Vec<DeezerTrack>,
}

#[derive(Deserialize)]
pub struct DeezerTrack {
    pub title: Option<String>,
    pub artist: Option<DeezerArtist>,
    pub album: Option<DeezerAlbum>,
    /// In seconds
    pub duration: Option<u32>,
}

#[derive(Deserialize)]
pub struct DeezerArtist {
    pub name: Option<String>,
}

#[derive(Deserialize)]
pub struct DeezerAlbum {
    pub cover_big: Option<String>,
    pub cover_medium: Option<String>,
}

/// The words of a text, without bracketed parts such as "(Remastered 2011)"
pub fn words(text: &str) -> HashSet<String> {
    let text = BRACKETED.replace_all(text, " ").to_lowercase();
    WORD.find_iter(&text).map(|word| word.as_str().to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str, duration: u32) -> DeezerTrack {
        DeezerTrack {
            title: Some(title.into()),
            artist: Some(DeezerArtist { name: Some(artist.into()) }),
            album: None,
            duration: Some(duration),
        }
    }

    #[test]
    fn identifies_the_result_that_is_the_whole_query() {
        let results = [track("Daft Punk", "One More Time", 320), track("Daft Punk", "Around the World", 429)];
        let found = identified(&results, &words("daft punk around the world"));
        let expected = KnownSong { artist: "Daft Punk".into(), title: "Around the World".into(), length: 429 };
        assert_eq!(found, Some(expected));
    }

    #[test]
    fn is_unsure_when_the_query_says_more_or_less() {
        let results = [track("Daft Punk", "Around the World", 429)];
        assert_eq!(identified(&results, &words("daft punk around the world live 1997")), None);
        assert_eq!(identified(&results, &words("daft punk")), None);
    }
}
