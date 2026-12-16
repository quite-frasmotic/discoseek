//! LRCLIB (lrclib.net), a free database of synced lyrics

use reqwest::Client;
use serde::Deserialize;

use super::{Lyrics, lrc};
use crate::track::TrackInfo;

const API: &str = "https://lrclib.net/api";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

pub async fn find(http: &Client, info: &TrackInfo) -> Option<Lyrics> {
    match records(http, info).await {
        Ok(records) => best(records),
        Err(error) => {
            tracing::warn!("looking up lyrics on LRCLIB failed: {}", error.without_url());
            None
        }
    }
}

/// The exact match for the song's tags, or else the results of a search for its name
async fn records(http: &Client, info: &TrackInfo) -> reqwest::Result<Vec<Record>> {
    if !info.artist.is_empty() {
        let params = [
            ("track_name", info.title.clone()),
            ("artist_name", info.artist.clone()),
            ("album_name", info.album.clone()),
            ("duration", info.duration.to_string()),
        ];
        let response = http.get(format!("{API}/get")).query(&params).send().await?;
        if response.status().is_success() {
            return Ok(vec![response.json().await?]);
        }
    }
    let response = http.get(format!("{API}/search")).query(&[("q", info.heading())]).send().await?;
    response.error_for_status()?.json().await
}

/// The first synced lyrics, or else the first plain ones
fn best(records: Vec<Record>) -> Option<Lyrics> {
    let synced = records.iter().filter_map(|record| record.synced_lyrics.as_deref()).map(lrc::parse);
    if let Some(lines) = synced.into_iter().find(|lines| !lines.is_empty()) {
        return Some(Lyrics::Synced(lines));
    }
    records.into_iter().filter_map(|record| record.plain_lyrics).find(|text| !text.trim().is_empty()).map(Lyrics::Plain)
}
