//! 1-click Winamp Skin Museum browser powered by Archive.org's public `collection:winampskins`
//! search and metadata APIs. Downloads user-selected `.wsz` archives into Astoria's local skin
//! library (`dirs::data_local_dir()/astoria/skins/`).

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use astoria_wsz::WszSkin;
use serde::Deserialize;

use crate::settings::{sanitize_skin_filename, skins_dir};

const MAX_WSZ_DOWNLOAD_BYTES: usize = 16 * 1024 * 1024; // 16 MiB safety cap
pub const DEFAULT_BASE_SKIN_FILENAME: &str = "base-2.91.wsz";
const DEFAULT_BASE_SKIN_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/captbaritone/webamp/master/packages/webamp/assets/skins/base-2.91.wsz",
    "https://archive.org/download/winampskins_base-2.91/base-2.91.wsz",
];

pub fn default_base_skin_path() -> PathBuf {
    skins_dir().join(DEFAULT_BASE_SKIN_FILENAME)
}

/// Fetches the classic `base-2.91.wsz` skin on first launch (never committed to repo),
/// validates it, and caches it into `dirs::data_local_dir()/astoria/skins/base-2.91.wsz`.
pub async fn fetch_default_base_skin() -> Result<PathBuf, String> {
    let dest = default_base_skin_path();
    if dest.is_file() && WszSkin::from_path(&dest).is_ok() {
        return Ok(dest);
    }

    let client = build_http_client()?;
    let mut last_err = "no skin mirror reachable".to_string();

    for url in DEFAULT_BASE_SKIN_URLS {
        match download_and_validate_wsz(&client, url, &dest).await {
            Ok(()) => return Ok(dest),
            Err(e) => last_err = e,
        }
    }

    // Final fallback: locate base-2.91 dynamically via Archive.org winampskins search
    if let Ok(entries) = search_museum("base-2.91".to_string()).await {
        if let Some(first) = entries.into_iter().next() {
            if let Ok(downloaded) = download_museum_skin(first.identifier, first.title).await {
                if fs::copy(&downloaded, &dest).is_ok() {
                    return Ok(dest);
                }
                return Ok(downloaded);
            }
        }
    }

    Err(last_err)
}

async fn download_and_validate_wsz(
    client: &reqwest::Client,
    url: &str,
    dest: &PathBuf,
) -> Result<(), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("fetch {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} from {url}", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("read bytes from {url}: {e}"))?;
    if bytes.is_empty() || bytes.len() > MAX_WSZ_DOWNLOAD_BYTES {
        return Err("unexpected .wsz archive size".to_string());
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create skins dir: {e}"))?;
    }
    let tmp = dest.with_extension("wsz.part");
    fs::write(&tmp, &bytes).map_err(|e| format!("write temp skin: {e}"))?;
    if let Err(e) = WszSkin::from_path(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("invalid .wsz: {e}"));
    }
    if fs::rename(&tmp, dest).is_err() {
        fs::write(dest, &bytes).map_err(|e| format!("save skin: {e}"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct MuseumSkinEntry {
    pub identifier: String,
    pub title: String,
    pub downloads: u64,
}

#[derive(Debug, Deserialize)]
struct ArchiveSearchRoot {
    response: Option<ArchiveSearchBody>,
}

#[derive(Debug, Deserialize)]
struct ArchiveSearchBody {
    #[serde(default)]
    docs: Vec<ArchiveSearchDoc>,
}

#[derive(Debug, Deserialize)]
struct ArchiveSearchDoc {
    identifier: Option<String>,
    title: Option<serde_json::Value>,
    downloads: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ArchiveFilesRoot {
    #[serde(default)]
    result: Vec<ArchiveFileItem>,
}

#[derive(Debug, Deserialize)]
struct ArchiveFileItem {
    name: Option<String>,
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn build_search_url(query: &str, rows: usize) -> String {
    let cleaned: String = query
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .collect();
    let trimmed = cleaned.trim();

    let q_expr = if trimmed.is_empty() {
        "collection:winampskins".to_string()
    } else {
        format!("collection:winampskins AND (title:({trimmed}) OR identifier:({trimmed}))")
    };

    format!(
        "https://archive.org/advancedsearch.php?q={}&fl[]=identifier&fl[]=title&fl[]=downloads&sort[]=downloads+desc&rows={}&page=1&output=json",
        percent_encode(&q_expr),
        rows.clamp(1, 50)
    )
}

pub fn parse_search_response(body: &str) -> Result<Vec<MuseumSkinEntry>, String> {
    let parsed: ArchiveSearchRoot =
        serde_json::from_str(body).map_err(|e| format!("parse Archive.org search: {e}"))?;
    let docs = parsed.response.map(|r| r.docs).unwrap_or_default();
    let mut out = Vec::with_capacity(docs.len());
    for doc in docs {
        let Some(identifier) = doc.identifier.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let title = match doc.title {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
            Some(serde_json::Value::Array(arr)) => arr
                .into_iter()
                .find_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| identifier.clone()),
            _ => identifier.clone(),
        };
        out.push(MuseumSkinEntry {
            identifier,
            title,
            downloads: doc.downloads.unwrap_or(0),
        });
    }
    Ok(out)
}

pub fn pick_wsz_filename(metadata_files_json: &str) -> Result<String, String> {
    let parsed: ArchiveFilesRoot = serde_json::from_str(metadata_files_json)
        .map_err(|e| format!("parse Archive.org files: {e}"))?;

    let mut zip_fallback: Option<String> = None;
    for item in parsed.result {
        let Some(name) = item.name else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        if low.contains("__macosx") || low.starts_with("._") {
            continue;
        }
        if low.ends_with(".wsz") {
            return Ok(name);
        }
        if zip_fallback.is_none() && low.ends_with(".zip") {
            zip_fallback = Some(name);
        }
    }

    zip_fallback.ok_or_else(|| "No .wsz archive found in this Skin Museum item.".to_string())
}

fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("Astoria/0.1 (Desktop Audio Player)")
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("http client: {e}"))
}

pub async fn search_museum(query: String) -> Result<Vec<MuseumSkinEntry>, String> {
    let client = build_http_client()?;
    let url = build_search_url(&query, 24);
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Skin Museum search failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Archive.org returned HTTP {}", resp.status()));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("read search body: {e}"))?;
    parse_search_response(&body)
}

pub async fn download_museum_skin(identifier: String, title: String) -> Result<PathBuf, String> {
    let client = build_http_client()?;
    let meta_url = format!(
        "https://archive.org/metadata/{}/files",
        percent_encode(&identifier)
    );
    let meta_resp = client
        .get(&meta_url)
        .send()
        .await
        .map_err(|e| format!("metadata request failed: {e}"))?;
    if !meta_resp.status().is_success() {
        return Err(format!(
            "Archive.org metadata HTTP {}",
            meta_resp.status()
        ));
    }
    let meta_body = meta_resp
        .text()
        .await
        .map_err(|e| format!("read metadata body: {e}"))?;
    let remote_name = pick_wsz_filename(&meta_body)?;

    let encoded_remote: String = remote_name
        .split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/");
    let dl_url = format!(
        "https://archive.org/download/{}/{}",
        percent_encode(&identifier),
        encoded_remote
    );

    let dl_resp = client
        .get(&dl_url)
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !dl_resp.status().is_success() {
        return Err(format!("Download failed with HTTP {}", dl_resp.status()));
    }
    let bytes = dl_resp
        .bytes()
        .await
        .map_err(|e| format!("read download bytes: {e}"))?;
    if bytes.is_empty() {
        return Err("Downloaded skin archive was empty.".to_string());
    }
    if bytes.len() > MAX_WSZ_DOWNLOAD_BYTES {
        return Err("Downloaded skin exceeds 16 MiB safety limit.".to_string());
    }

    let dir = skins_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("create skins dir: {e}"))?;
    let local_name = sanitize_skin_filename(if remote_name.to_ascii_lowercase().ends_with(".wsz") {
        &remote_name
    } else {
        &title
    });
    let dest = dir.join(local_name);
    let tmp = dest.with_extension("wsz.part");
    fs::write(&tmp, &bytes).map_err(|e| format!("write downloaded skin: {e}"))?;

    // Validate before promoting into skins cache
    if let Err(e) = WszSkin::from_path(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Invalid .wsz archive: {e}"));
    }

    if fs::rename(&tmp, &dest).is_err() {
        fs::write(&dest, &bytes).map_err(|e| format!("save downloaded skin: {e}"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_builds_archive_search_url() {
        assert_eq!(percent_encode("a b/c"), "a%20b%2Fc");
        let popular = build_search_url("", 20);
        assert!(popular.contains("collection%3Awinampskins"));
        assert!(popular.contains("rows=20"));

        let q = build_search_url("pika amp!", 15);
        assert!(q.contains("title%3A%28pika%20amp%29"));
        assert!(!q.contains('!'));
    }

    #[test]
    fn parses_archive_search_and_files_json() {
        let search_json = r#"{
            "response": {
                "docs": [
                    { "identifier": "winampskins_Pika_Amp", "title": "Pika Amp", "downloads": 42010 },
                    { "identifier": "winampskins_Base", "title": ["Base 2.91"], "downloads": 99000 }
                ]
            }
        }"#;
        let items = parse_search_response(search_json).expect("parse search");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].identifier, "winampskins_Pika_Amp");
        assert_eq!(items[0].title, "Pika Amp");
        assert_eq!(items[0].downloads, 42010);
        assert_eq!(items[1].title, "Base 2.91");

        let files_json = r#"{
            "result": [
                { "name": "winampskins_Pika_Amp_meta.xml" },
                { "name": "__MACOSX/._Pika_Amp.wsz" },
                { "name": "Pika_Amp.wsz" },
                { "name": "preview.png" }
            ]
        }"#;
        let file = pick_wsz_filename(files_json).expect("pick wsz");
        assert_eq!(file, "Pika_Amp.wsz");
    }
}
