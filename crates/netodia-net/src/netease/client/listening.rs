//! The feedback API can acknowledge a play without crediting listening time. Desktop clients
//! upload one NCBL file for the play and another for the time actually heard.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use reqwest::header::{COOKIE, HeaderValue};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};

use super::{Client, DESKTOP_OSVER, Error, Result, classify, ep};
use crate::netease::ncbl;
use crate::services::net::read_capped;

const LOG_UA: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/3.1.35";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenEvent {
    Started,
    Finished { seconds: u64, completed: bool },
}

fn record(song_id: i64, duration_secs: u64, event: ListenEvent, timestamp: u64) -> Result<String> {
    if song_id <= 0 {
        return Err(Error::InvalidResponse);
    }
    // Queues can mix songs from several sources. The track itself is the only reliable ID.
    let mut data = json!({
        "id": song_id.to_string(), "type": "song", "resource_time": duration_secs,
        "source": "list", "sourceId": song_id.to_string(), "sourcetype": "track",
        "channel": "netease", "mode": "circulation", "status": "front",
        "file": 4, "download": 0, "is_listentogether": 0, "is_heart": 0, "rightSource": 0,
        "alg": "", "resource_ratio": "", "musiceffect_id": "", "libra_abt": "", "curStartChannel": ""
    });
    let action = match event {
        ListenEvent::Started => {
            data["app_mode"] = json!(2);
            "_plv"
        }
        ListenEvent::Finished { seconds: 0, .. } => return Err(Error::InvalidResponse),
        ListenEvent::Finished { seconds, completed } => {
            let listened = if duration_secs == 0 {
                data["resource_time"] = json!(seconds);
                seconds
            } else {
                seconds.min(duration_secs)
            };
            data["app_mode"] = json!(1);
            data["time"] = json!(listened);
            data["realtime"] = json!(listened);
            data["end"] = json!(if completed { "playend" } else { "interrupt" });
            "_pld"
        }
    };
    Ok(format!("{timestamp}\x01{action}\x01{data}"))
}

/// Use one allowlist for the multipart metadata and HTTP cookie. Keep the token verbatim
/// (including '+' and '='), exclude guest credentials and reuse the signed-in device ID.
fn profile<'a>(
    cookies: &'a BTreeMap<String, String>,
    device_id: &'a str,
    wnmcid: &'a str,
) -> Result<BTreeMap<&'static str, &'a str>> {
    let get = |name: &str| cookies.get(name).map(String::as_str).filter(|s| !s.is_empty());
    Ok(BTreeMap::from([
        ("MUSIC_U", get("MUSIC_U").ok_or(Error::Authentication)?),
        ("JSESSIONID-WYYY", get("JSESSIONID-WYYY").unwrap_or_default()),
        ("NMTID", get("NMTID").unwrap_or_default()),
        ("__csrf", get("__csrf").unwrap_or_default()),
        ("WEVNSM", "1.0.0"),
        ("WNMCID", get("WNMCID").unwrap_or(wnmcid)),
        ("_iuqxldmzr_", "33"),
        ("_ntes_nnid", get("_ntes_nnid").unwrap_or(",")),
        ("_ntes_nuid", get("_ntes_nuid").unwrap_or_default()),
        ("appver", "3.1.35.205293"),
        ("channel", "netease"),
        ("clientSign", get("clientSign").unwrap_or_default()),
        ("deviceId", device_id),
        ("mode", "Netodia"),
        ("ntes_kaola_ad", "1"),
        ("os", "pc"),
        ("osver", DESKTOP_OSVER),
    ]))
}

struct Upload {
    name: String,
    cookie: HeaderValue,
    file: Vec<u8>,
}

impl Upload {
    fn new(profile: &BTreeMap<&str, &str>, record: &str) -> Result<Self> {
        let metadata = serde_json::to_vec(profile).map_err(|_| Error::InvalidResponse)?;
        let file = ncbl::encode(metadata, record)?;
        let mut header = profile.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>();
        header.push("__remember_me=true".to_owned());
        let mut cookie =
            HeaderValue::from_str(&header.join("; ")).map_err(|_| Error::InvalidResponse)?;
        cookie.set_sensitive(true);
        let prefix = rand::random_range(10_000..=99_999);
        let suffix = rand::random_range(1..=u32::MAX);
        Ok(Self { name: format!("op_{prefix}_0_{suffix}"), cookie, file })
    }

    fn request(&self, http: &reqwest::Client, url: &str) -> Result<reqwest::RequestBuilder> {
        let part = Part::bytes(self.file.clone())
            .file_name(self.name.clone())
            .mime_str("multipart/form-data")
            .map_err(|_| Error::InvalidResponse)?;
        Ok(http
            .post(url)
            .timeout(Duration::from_secs(15))
            .header("User-Agent", LOG_UA)
            .header("Referer", "https://music.163.com/di")
            .header(COOKIE, self.cookie.clone())
            .multipart(Form::new().part("file", part)))
    }
}

impl Client {
    /// Each event stands alone. A failed start must not discard the later duration.
    pub async fn report_listen(
        &self,
        song_id: i64,
        duration_secs: u64,
        event: ListenEvent,
        observed_at: SystemTime,
        generation: u64,
    ) -> Result<()> {
        let timestamp = observed_at
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Error::InvalidResponse)?
            .as_secs();
        let record = record(song_id, duration_secs, event, timestamp)?;
        let upload = {
            let cookies = self.cookies.read().await;
            if self.generation() != generation {
                return Err(Error::Cancelled);
            }
            Upload::new(&profile(&cookies, &self.device_id, &self.wnmcid)?, &record)?
        };
        self.send_listen(&upload, generation, [ep::CLIENT_LOG, ep::CLIENT_LOG_FALLBACK]).await
    }

    async fn send_listen(&self, upload: &Upload, generation: u64, urls: [&str; 2]) -> Result<()> {
        for (attempt, url) in urls.into_iter().enumerate() {
            if self.generation() != generation {
                return Err(Error::Cancelled);
            }
            let response = match upload.request(&self.http, url)?.send().await {
                Ok(response) => response,
                // Only a failed connection is safe to route elsewhere. Never replay a POST
                // whose body might have reached the service.
                Err(error) if error.is_connect() && attempt == 0 => continue,
                Err(error) if error.is_timeout() => return Err(Error::Timeout),
                Err(_) => return Err(Error::Transport),
            };
            if !response.status().is_success() {
                return Err(Error::Service(i64::from(response.status().as_u16())));
            }
            let bytes = read_capped(response, "NetEase client log receipt", 64 * 1024)
                .await
                .map_err(|_| Error::Transport)?;
            if self.generation() != generation {
                return Err(Error::Cancelled);
            }
            return check_receipt(&bytes, &upload.name);
        }
        Err(Error::Transport)
    }
}

fn check_receipt(bytes: &[u8], name: &str) -> Result<()> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)?;
    let code = body["code"].as_i64().ok_or(Error::InvalidResponse)?;
    if code != 200 {
        return Err(classify(code));
    }
    let files = body["data"]["successfiles"].as_array().ok_or(Error::InvalidResponse)?;
    if !files.iter().any(|file| file.as_str() == Some(name)) {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/listening_tests.rs"]
mod tests;
