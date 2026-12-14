//! Where downloads too large for Discord are uploaded, set per server in /settings: a Zipline instance, or
//! Litterbox (litterbox.catbox.moe, temporary files up to 1 GB, no account needed).

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

const UPLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const LITTERBOX_API: &str = "https://litterbox.catbox.moe/resources/internals/api.php";
/// How long Litterbox can keep a file
pub const LITTERBOX_EXPIRIES: [&str; 4] = ["1h", "12h", "24h", "72h"];
pub const DEFAULT_EXPIRY: &str = "24h";
const ERROR_TEXT_LIMIT: usize = 300;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "host", rename_all = "lowercase")]
pub enum FileHost {
    Zipline {
        url: String,
        token: Secret,
        /// How long an upload is kept, e.g. "1d"
        expiry: String,
    },
    Litterbox {
        /// One of [`LITTERBOX_EXPIRIES`]
        expiry: String,
    },
}

/// A file to upload, and the name it is downloaded under (plain ASCII: see `download::upload_name`)
pub struct Upload<'a> {
    pub path: &'a Path,
    pub name: String,
}

impl FileHost {
    pub fn expiry(&self) -> &str {
        match self {
            Self::Zipline { expiry, .. } | Self::Litterbox { expiry } => expiry,
        }
    }

    /// What the settings message says about the host
    pub fn describe(&self) -> String {
        match self {
            Self::Zipline { url, expiry, .. } => format!("Zipline at {url} (uploads kept {expiry})"),
            Self::Litterbox { expiry } => format!("Litterbox (uploads kept {expiry})"),
        }
    }

    /// Uploads a file and returns its link
    pub async fn upload(&self, http: &reqwest::Client, upload: Upload<'_>) -> anyhow::Result<String> {
        let file = tokio::fs::File::open(upload.path).await?;
        let part = reqwest::multipart::Part::stream(file).file_name(upload.name);
        let request = match self {
            Self::Zipline { url, token, expiry } => zipline_request(http, url, token, expiry, part),
            Self::Litterbox { expiry } => litterbox_request(http, expiry, part),
        };
        let response = request.timeout(UPLOAD_TIMEOUT).send().await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            anyhow::bail!("HTTP {status}: {}", short(&text));
        }
        match self {
            Self::Zipline { .. } => zipline_link(&text),
            Self::Litterbox { .. } => litterbox_link(&text),
        }
    }
}

/// The link gets a random name (spaces in the song name cannot break it) and the browser still downloads
/// the file under the song name
fn zipline_request(
    http: &reqwest::Client,
    url: &str,
    token: &Secret,
    expiry: &str,
    part: reqwest::multipart::Part,
) -> reqwest::RequestBuilder {
    http.post(format!("{url}/api/upload"))
        .header("Authorization", token.expose())
        .header("X-Zipline-Deletes-At", expiry)
        .header("X-Zipline-Format", "random")
        .header("X-Zipline-Original-Name", "true")
        .multipart(reqwest::multipart::Form::new().part("file", part))
}

fn litterbox_request(http: &reqwest::Client, expiry: &str, part: reqwest::multipart::Part) -> reqwest::RequestBuilder {
    let form = reqwest::multipart::Form::new()
        .text("reqtype", "fileupload")
        .text("time", expiry.to_owned())
        .part("fileToUpload", part);
    http.post(LITTERBOX_API).multipart(form)
}

fn zipline_link(text: &str) -> anyhow::Result<String> {
    let body: serde_json::Value = serde_json::from_str(text)?;
    let uploaded = &body["files"][0];
    // Zipline v4 lists file objects, v3 lists URLs
    let link = uploaded["url"].as_str().or_else(|| uploaded.as_str());
    link.map(str::to_owned).ok_or_else(|| anyhow::anyhow!("unexpected answer: {}", short(text)))
}

/// Litterbox answers with the link, or with the reason as plain text
fn litterbox_link(text: &str) -> anyhow::Result<String> {
    let text = text.trim();
    if text.starts_with("https://") { Ok(text.to_owned()) } else { anyhow::bail!("{}", short(text)) }
}

fn short(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(ERROR_TEXT_LIMIT).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_upload_links() {
        assert_eq!(zipline_link(r#"{"files":[{"url":"https://z/u/a.flac"}]}"#).unwrap(), "https://z/u/a.flac");
        assert_eq!(zipline_link(r#"{"files":["https://z/u/a.flac"]}"#).unwrap(), "https://z/u/a.flac");
        assert_eq!(litterbox_link("https://litter.catbox.moe/a.flac\n").unwrap(), "https://litter.catbox.moe/a.flac");
        assert!(litterbox_link("No file").is_err());
    }
}
