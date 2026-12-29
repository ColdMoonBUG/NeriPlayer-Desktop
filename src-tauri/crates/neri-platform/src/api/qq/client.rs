use rand::Rng;
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

use super::lyric::lyrics_from_play_lyric_info;
use super::parsing::{parse_qq_json, QqFailure};
use crate::api::transport::FallbackHttp;
use neri_common::error::{AppError, AppResult};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";
const WEB_ORIGIN: &str = "https://y.qq.com";
const WEB_REFERER: &str = "https://y.qq.com/";
const MUSICU_URL: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
// 网页端身份：安卓 App 的 cv 会让请求返回异常空结果
const WEB_CT: u32 = 11;
const WEB_CV: &str = "1003006";
const MAX_RETRIES: u32 = 2;
const RETRY_BACKOFF: Duration = Duration::from_millis(500);

pub struct QqMusicClient {
    http: FallbackHttp,
    credential: Option<qqmusic_api::Credential>,
    musicu_url: String,
    retry_backoff: Duration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QqSongUrl {
    pub url: Option<String>,
    pub bitrate: u64,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QqSearchResult {
    pub song_mid: String,
    pub song_name: String,
    pub artists: Vec<String>,
    pub album_name: String,
    pub album_mid: Option<String>,
    pub singer_mid: Option<String>,
    pub duration_ms: u64,
    /// 数字编号和文件编号，洛雪音源的脚本要用
    #[serde(default)]
    pub song_id: Option<u64>,
    #[serde(default)]
    pub media_mid: Option<String>,
}

impl QqSearchResult {
    /// 专辑封面，地址规格与 Android QQMusicSearchParsing 一致
    pub fn cover_url(&self) -> Option<String> {
        self.album_mid
            .as_deref()
            .map(str::trim)
            .filter(|mid| !mid.is_empty())
            .map(|mid| format!("https://y.qq.com/music/photo_new/T002R800x800M000{mid}.jpg"))
    }
}

impl QqMusicClient {
    pub fn with_transport(http: FallbackHttp) -> Self {
        Self {
            http,
            credential: None,
            musicu_url: MUSICU_URL.to_owned(),
            retry_backoff: RETRY_BACKOFF,
        }
    }

    pub fn new(http: &Client) -> Self {
        Self::with_transport(FallbackHttp::new(http, "qq"))
    }

    pub fn with_credential(mut self, credential: Option<qqmusic_api::Credential>) -> Self {
        self.credential = credential;
        self
    }

    pub fn api(&self) -> AppResult<qqmusic_api::Client> {
        Ok(qqmusic_api::Client::new_with_transport(
            self.credential.clone(),
            Some(qqmusic_api::Platform::Web),
            std::sync::Arc::new(QqApiTransport(self.http.clone())),
        ))
    }

    pub async fn search(
        &self,
        keyword: &str,
        page: u32,
        limit: u32,
    ) -> AppResult<Vec<QqSearchResult>> {
        let query = keyword.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let songs = self
            .api()?
            .search
            .search_songs(query, limit.into(), page.max(1).into())
            .await
            .map_err(|error| qq_api_error("search", &error))?;
        Ok(songs
            .into_iter()
            .map(|song| QqSearchResult {
                song_mid: song.mid,
                song_name: if song.title.is_empty() {
                    song.name
                } else {
                    song.title
                },
                singer_mid: song
                    .singer
                    .iter()
                    .find(|s| !s.mid.is_empty())
                    .map(|s| s.mid.clone()),
                artists: song.singer.into_iter().map(|s| s.name).collect(),
                album_name: if song.album.title.is_empty() {
                    song.album.name
                } else {
                    song.album.title
                },
                album_mid: Some(song.album.mid).filter(|mid| !mid.is_empty()),
                duration_ms: song.interval.max(0) as u64 * 1000,
                song_id: u64::try_from(song.id).ok().filter(|&id| id > 0),
                media_mid: Some(song.file.media_mid).filter(|mid| !mid.is_empty()),
            })
            .collect())
    }

    /// 走 musicu GetPlayLyricInfo：旧版 fcg_query_lyric_new 的 trans 对所有歌曲都只回空串
    ///
    /// 业务码非 0 视为没有歌词；网络、HTTP 与非 JSON 响应返回错误，由调用方记日志
    pub async fn get_lyrics(&self, song_mid: &str) -> AppResult<(Option<String>, Option<String>)> {
        let data = musicu_payload(
            "req",
            "music.musichallSong.PlayLyricInfo",
            "GetPlayLyricInfo",
            // 不显式要翻译，接口只回一个空的 trans
            json!({"songMID": song_mid, "trans": 1, "qrc": 0, "crypt": 0}),
        );
        let text = self
            .execute_text(|client| {
                client
                    .get(&self.musicu_url)
                    .query(&[("format", "json"), ("data", data.as_str())])
            })
            .await?;
        Ok(
            lyrics_from_play_lyric_info(&parse_qq_json(&text)?).unwrap_or_else(|code| {
                log::warn!(
                    target: "qq",
                    "QQ lyric request rejected: song_mid={song_mid} code={code}"
                );
                (None, None)
            }),
        )
    }

    /// 网络抖动与 5xx 退避重试；429、其他 4xx 重试也不会变好
    ///
    /// 换代理重试由 FallbackHttp 负责，这里包在它外层
    async fn execute_text(
        &self,
        build: impl Fn(&Client) -> RequestBuilder,
    ) -> Result<String, QqFailure> {
        let mut attempt = 0;
        loop {
            match self.fetch_text(&build).await {
                Err(error) if error.is_retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(retry_delay(self.retry_backoff, attempt)).await;
                }
                result => return result,
            }
        }
    }

    async fn fetch_text(
        &self,
        build: &impl Fn(&Client) -> RequestBuilder,
    ) -> Result<String, QqFailure> {
        let response = self
            .http
            .send(|client| with_web_identity(build(client)))
            .await
            .map_err(QqFailure::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(QqFailure::Http(status.as_u16()));
        }
        response
            .text()
            .await
            .map_err(|error| QqFailure::Transport(error.without_url()))
    }

    pub async fn get_song_url(&self, song_mid: &str, quality: &str) -> AppResult<QqSongUrl> {
        use qqmusic_api::modules::song::{SongFileInfo, SongFileType};
        let api = self.api()?;
        let song = api
            .song
            .get_detail(song_mid)
            .await
            .map_err(|error| qq_api_error("song details", &error))?
            .track;
        // YAQMC uses the Android CGI contract for clear vkeys; metadata stays Web.
        let api = qqmusic_api::Client::new_with_transport(
            self.credential.clone(),
            Some(qqmusic_api::Platform::Android),
            std::sync::Arc::new(QqApiTransport(self.http.clone())),
        );
        let mut file = SongFileInfo::new(song_mid).with_song_type(song.r#type);
        if !song.file.media_mid.is_empty() {
            file = file.with_media_mid(&song.file.media_mid);
        }
        let candidates = match quality {
            "lossless" | "flac" => vec![
                (SongFileType::Flac, 0, "flac"),
                (SongFileType::Mp3_320, 320_000, "mp3"),
                (SongFileType::Mp3_128, 128_000, "mp3"),
                (SongFileType::Acc96, 96_000, "m4a"),
            ],
            "high" | "exhigh" | "320k" => vec![
                (SongFileType::Mp3_320, 320_000, "mp3"),
                (SongFileType::Mp3_128, 128_000, "mp3"),
                (SongFileType::Acc96, 96_000, "m4a"),
            ],
            _ => vec![
                (SongFileType::Mp3_128, 128_000, "mp3"),
                (SongFileType::Acc96, 96_000, "m4a"),
            ],
        };
        for (file_type, bitrate, format) in candidates {
            let result = api
                .song
                .get_song_urls(
                    std::slice::from_ref(&file),
                    &file_type,
                    self.credential.as_ref(),
                )
                .await
                .map_err(|error| qq_api_error("playback authorization", &error))?;
            if let Some(info) = result
                .data
                .into_iter()
                .find(|item| item.mid == song_mid && item.result == 0 && !item.purl.is_empty())
            {
                let url = normalize_playback_url(&info.purl)?;
                return Ok(QqSongUrl {
                    url: Some(url),
                    bitrate,
                    format: format.into(),
                });
            }
        }
        Ok(QqSongUrl {
            url: None,
            bitrate: 0,
            format: String::new(),
        })
    }
}

pub fn qq_api_error(operation: &str, error: &qqmusic_api::QmError) -> AppError {
    use qqmusic_api::QmError;
    let reason = match error {
        QmError::GlobalApi { code, .. } | QmError::CgiApi { code, .. } => {
            format!("platform code {code}")
        }
        QmError::Http { status, .. } => format!("HTTP {status}"),
        QmError::Network(error) => format!("network {:?}", error.kind),
        QmError::Protocol { stage, .. } => format!("protocol {stage}"),
        QmError::Deserialize(_) => "response schema changed".into(),
        _ => format!("{:?}", error.category()),
    };
    AppError::Api(format!("QQ Music {operation} failed ({reason})"))
}

pub const PLAYBACK_REFERER: &str = "https://y.qq.com";

pub fn is_playback_host(host: &str) -> bool {
    host.ends_with(".stream.qqmusic.qq.com") || host.ends_with(".music.tc.qq.com")
}

fn normalize_playback_url(purl: &str) -> AppResult<String> {
    let raw = if purl.starts_with("https://") || purl.starts_with("http://") {
        purl.replacen("http://", "https://", 1)
    } else {
        format!(
            "https://dl.stream.qqmusic.qq.com/{}",
            purl.trim_start_matches('/')
        )
    };
    let url =
        url::Url::parse(&raw).map_err(|_| AppError::Api("Invalid QQ Music playback URL".into()))?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.host_str().is_some_and(is_playback_host)
    {
        return Err(AppError::Api("QQ Music playback host rejected".into()));
    }
    Ok(url.to_string())
}

/// Keep YAQMC's typed protocol behind NeriPlayer's proxy fallback. Clients passed
/// here must disable redirects and ambient cookies (AppState's sync clients).
struct QqApiTransport(FallbackHttp);

#[async_trait::async_trait]
impl qqmusic_api::ApiTransport for QqApiTransport {
    async fn execute(
        &self,
        request: qqmusic_api::TransportRequest,
    ) -> qqmusic_api::Result<qqmusic_api::TransportResponse> {
        use qqmusic_api::{HttpBody, HttpMethod, QmError, RetryClass};
        let url =
            url::Url::parse(&request.url).map_err(|_| QmError::ValueError("invalid URL".into()))?;
        if url.scheme() != "https"
            || url.port_or_known_default() != Some(443)
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(
                url.host_str(),
                Some("u.y.qq.com" | "c.y.qq.com" | "y.qq.com" | "api.tencentmusic.com")
            )
        {
            return Err(QmError::ValueError("QQ Music API host".into()));
        }
        let build = |client: &Client| {
            let method = match request.method {
                HttpMethod::Get => reqwest::Method::GET,
                HttpMethod::Post => reqwest::Method::POST,
                HttpMethod::Put => reqwest::Method::PUT,
                HttpMethod::Head => reqwest::Method::HEAD,
                HttpMethod::Delete => reqwest::Method::DELETE,
                HttpMethod::Patch => reqwest::Method::PATCH,
            };
            let mut builder = client
                .request(method, url.clone())
                .query(&request.query)
                .timeout(
                    request
                        .timeout
                        .unwrap_or(std::time::Duration::from_secs(20)),
                );
            for (name, value) in &request.headers {
                builder = builder.header(name, value);
            }
            match &request.body {
                HttpBody::Empty => builder,
                HttpBody::Json(value) => builder.json(value),
                HttpBody::Form(value) => {
                    let pairs: Vec<_> = value
                        .as_object()
                        .into_iter()
                        .flat_map(|map| map.iter())
                        .map(|(key, value)| {
                            (
                                key.clone(),
                                value
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| value.to_string()),
                            )
                        })
                        .collect();
                    builder.form(&pairs)
                }
                HttpBody::Bytes(bytes) => builder.body(bytes.clone()),
            }
        };
        let response = tokio::select! {
            _ = request.cancellation.cancelled() => return Err(QmError::Network(qqmusic_api::NetworkError { kind: qqmusic_api::NetworkErrorKind::Cancelled, message: "QQ Music request cancelled".into() })),
            result = async {
                if matches!(request.retry, RetryClass::SafeRead) { self.0.send(build).await }
                else { self.0.send_once(build).await }
            } => result.map_err(|_| QmError::Protocol { stage: "neri-transport", message: "QQ Music network request failed".into() })?,
        };
        if response.url() != &url || response.status().is_redirection() {
            return Err(QmError::Protocol {
                stage: "neri-transport",
                message: "QQ Music redirect rejected".into(),
            });
        }
        let status = response.status().as_u16();
        let final_url = response.url().to_string();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(key, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|v| (key.to_string(), v.to_string()))
            })
            .collect();
        let max = request.max_response_bytes.unwrap_or(4 * 1024 * 1024);
        let mut response = response;
        let mut body = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = request.cancellation.cancelled() => return Err(QmError::Network(qqmusic_api::NetworkError { kind: qqmusic_api::NetworkErrorKind::Cancelled, message: "QQ Music request cancelled".into() })),
                chunk = response.chunk() => chunk.map_err(|_| QmError::Protocol { stage: "neri-transport", message: "QQ Music response read failed".into() })?,
            };
            let Some(chunk) = chunk else { break };
            if body.len().saturating_add(chunk.len()) > max {
                return Err(QmError::Protocol {
                    stage: "neri-transport",
                    message: "QQ Music response too large".into(),
                });
            }
            body.extend_from_slice(&chunk);
        }
        Ok(qqmusic_api::TransportResponse {
            status,
            final_url,
            headers,
            body,
        })
    }
}

/// musicu.fcg 的请求体，带网页端身份（ct=11、cv=1003006）；取流的 vkey 请求用另一套身份，不共用
fn musicu_payload(key: &str, module: &str, method: &str, param: Value) -> String {
    let mut payload = json!({"comm": {"ct": WEB_CT, "cv": WEB_CV}});
    payload[key] = json!({"module": module, "method": method, "param": param});
    payload.to_string()
}

/// 搜索与歌词统一以 y.qq.com 网页身份请求
fn with_web_identity(builder: RequestBuilder) -> RequestBuilder {
    builder
        .header("User-Agent", USER_AGENT)
        .header("Referer", WEB_REFERER)
        .header("Origin", WEB_ORIGIN)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
}

/// 第 n 次重试等 base×2^(n-1)，再乘 [0.5, 1.5) 的抖动，避免多个请求同时撞回去
fn retry_delay(base: Duration, attempt: u32) -> Duration {
    let scaled = base.saturating_mul(1 << attempt.saturating_sub(1).min(16));
    scaled.mul_f64(rand::thread_rng().gen_range(0.5..1.5))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type Requests = Arc<Mutex<Vec<String>>>;

    async fn fixture_server(replies: Vec<(u16, String)>) -> (String, Requests) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Requests::default();
        let captured = Arc::clone(&requests);
        let mut replies = VecDeque::from(replies);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut buffer = [0_u8; 4096];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&buffer[..read]),
                    }
                }
                captured
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&head).into_owned());
                let (status, body) = replies
                    .pop_front()
                    .unwrap_or_else(|| (418, "unexpected".to_owned()));
                if status == 0 {
                    continue;
                }
                let response = format!(
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (base, requests)
    }

    fn fixture_client(base: &str) -> QqMusicClient {
        let http = Client::builder().no_proxy().build().unwrap();
        QqMusicClient {
            http: FallbackHttp::new(&http, "qq-test"),
            credential: None,
            musicu_url: format!("{base}/cgi-bin/musicu.fcg"),
            retry_backoff: Duration::ZERO,
        }
    }

    fn request_url(request: &str) -> url::Url {
        let target = request.split_whitespace().nth(1).unwrap();
        url::Url::parse(&format!("http://fixture{target}")).unwrap()
    }

    fn query(request: &str, name: &str) -> Option<String> {
        request_url(request)
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    fn header(request: &str, name: &str) -> Option<String> {
        request.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    #[test]
    fn qq_playback_urls_only_accept_music_cdns() {
        assert_eq!(
            normalize_playback_url("M500test.mp3?vkey=fixture").unwrap(),
            "https://dl.stream.qqmusic.qq.com/M500test.mp3?vkey=fixture"
        );
        assert!(
            normalize_playback_url("http://ws.stream.qqmusic.qq.com/test.mp3")
                .unwrap()
                .starts_with("https://")
        );
        for url in [
            "https://evil.example/test",
            "https://dl.stream.qqmusic.qq.com.evil.example/test",
            "https://user@dl.stream.qqmusic.qq.com/test",
            "https://dl.stream.qqmusic.qq.com:444/test",
        ] {
            assert!(normalize_playback_url(url).is_err());
        }
    }

    #[tokio::test]
    async fn qq_api_rejects_untrusted_hosts_before_network() {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let transport = QqApiTransport(FallbackHttp::new(&http, "qq-test"));
        for url in [
            "https://u.y.qq.com.evil.example/",
            "http://u.y.qq.com/",
            "https://user@u.y.qq.com/",
        ] {
            let result = qqmusic_api::ApiTransport::execute(
                &transport,
                qqmusic_api::TransportRequest::new(qqmusic_api::HttpMethod::Get, url),
            )
            .await;
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn lyrics_ask_for_the_translation_and_decode_both_tracks() {
        let (base, requests) = fixture_server(vec![(
            200,
            r#"{"code":0,"req":{"code":0,"data":{"lyric":"WzAwOjAxLjAwXWhlbGxv","trans":"[00:01.00]你好\n[00:02.00]//"}}}"#
                .to_owned(),
        )])
        .await;

        let lyrics = fixture_client(&base)
            .get_lyrics("003WFMXk4O5ywc")
            .await
            .unwrap();

        assert_eq!(
            lyrics,
            (
                Some("[00:01.00]hello".to_owned()),
                Some("[00:01.00]你好\n[00:02.00]//".to_owned())
            )
        );
        let requests = requests.lock().unwrap();
        let request = &requests[0];
        assert_eq!(request_url(request).path(), "/cgi-bin/musicu.fcg");
        assert_eq!(query(request, "format").as_deref(), Some("json"));
        assert_eq!(
            header(request, "Referer").as_deref(),
            Some("https://y.qq.com/")
        );
        let data: Value = serde_json::from_str(&query(request, "data").unwrap()).unwrap();
        assert_eq!(data["comm"], json!({"ct": 11, "cv": "1003006"}));
        assert_eq!(data["req"]["module"], "music.musichallSong.PlayLyricInfo");
        assert_eq!(data["req"]["method"], "GetPlayLyricInfo");
        assert_eq!(
            data["req"]["param"],
            json!({"songMID": "003WFMXk4O5ywc", "trans": 1, "qrc": 0, "crypt": 0})
        );
    }

    #[tokio::test]
    async fn lyric_rejections_are_empty_and_unreadable_responses_are_errors() {
        let (base, requests) = fixture_server(vec![
            (200, r#"{"req":{"code":0}}"#.into()),
            (200, r#"{"req":{"code":-1}}"#.into()),
            (200, "{}".into()),
            (200, "<html>portal</html>".into()),
            (404, "missing".into()),
        ])
        .await;
        let client = fixture_client(&base);

        for _ in 0..3 {
            assert_eq!(client.get_lyrics("mid-1").await.unwrap(), (None, None));
        }
        assert!(client.get_lyrics("mid-1").await.is_err());
        let missing = client.get_lyrics("mid-1").await.unwrap_err();
        assert!(missing.to_string().contains("HTTP 404"), "{missing}");
        assert_eq!(requests.lock().unwrap().len(), 5, "404 must not be retried");
    }

    #[tokio::test]
    #[ignore = "requires live QQ Music network access"]
    async fn qq_live_search_lyrics_and_playback() {
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let client = QqMusicClient::new(&http);
        let songs = client.search("晴天", 1, 5).await.unwrap();
        assert!(!songs.is_empty());
        assert!(songs.iter().all(|song| !song.song_mid.is_empty()
            && !song.song_name.is_empty()
            && song.duration_ms > 0));
        let (lyric, _) = client.get_lyrics(&songs[0].song_mid).await.unwrap();
        assert!(lyric.is_some());
        let songs = client.search("两只老虎", 1, 10).await.unwrap();
        let mut playable = None;
        for song in songs.iter().take(10) {
            let result = client
                .get_song_url(&song.song_mid, "standard")
                .await
                .unwrap();
            if let Some(url) = result.url {
                playable = Some(url);
                break;
            }
        }
        let response = http
            .get(playable.expect("one visitor-playable result"))
            .header("Referer", "https://y.qq.com/")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let bytes = response.bytes().await.unwrap();
        assert!(bytes.len() > 1024);
        use symphonia::core::{
            codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream,
            meta::MetadataOptions, probe::Hint,
        };
        let stream = MediaSourceStream::new(
            Box::new(std::io::Cursor::new(bytes.to_vec())),
            Default::default(),
        );
        let mut format = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .unwrap()
            .format;
        let track = format.default_track().unwrap();
        let track_id = track.id;
        let mut decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .unwrap();
        loop {
            let packet = format.next_packet().unwrap();
            if packet.track_id() == track_id && decoder.decode(&packet).is_ok() {
                break;
            }
        }
    }
}
