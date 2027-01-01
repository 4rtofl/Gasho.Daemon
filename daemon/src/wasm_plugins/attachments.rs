// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The images attached on GitHub (github.read-attachment, with the permission "github.read"). One that anyone may read
// is GitHub's redirect to it without a token: none, the app shows it by its URL. Any other is read with gh's token,
// which goes to github.com alone, once, and to nobody else: the redirect that answers it is followed without it. No
// error and no log has the token, what gh said, or where the redirect leads (an address signed for a few minutes). A
// URL always shows the same image, so what was read is kept for the next asks.
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_wasm_host::core::GithubImage;
use indexmap::IndexMap;
use tokio::time::Instant;
use ureq::http::HeaderValue;

use crate::github::{GitHubAsk, GitHubProxy};

/// The most an image may be, in bytes: GitHub takes images of 10 MB at most.
const IMAGE_BYTES: usize = 8 << 20;
/// How much of images is kept, and of how many URLs what is known.
const KEEP_BYTES: usize = 32 << 20;
const KEEP_COUNT: usize = 2000;
/// How long an image anyone can read, or one that could not be read, is not read again.
const OPEN_FOR: Duration = Duration::from_secs(60 * 60);
const FAILED_FOR: Duration = Duration::from_secs(60);
/// How long reading an image may take, in all.
const TIMEOUT: Duration = Duration::from_secs(20);
/// How old gh's token may be.
const TOKEN_MAX_AGE_SECONDS: i64 = 600;
/// How many redirects are followed to the image.
const REDIRECTS: usize = 3;

pub const NOT_AN_ATTACHMENT: &str =
    "読める画像の URL は、https://github.com/user-attachments/assets/<uuid> の形だけです。";
const NOT_AN_IMAGE: &str = "GitHub の添付が、画像ではありません。";
const TOO_LARGE: &str = "GitHub の画像が 8 MB より大きいので、読めません。";
const NOT_HTTPS: &str = "GitHub が、画像を https でない場所に送りました。";
const NO_TOKEN: &str = "この画像を読むには、working server の gh で github.com にログインする必要があります。";
const NOT_READ: &str = "GitHub の画像を読めませんでした。";

/// What a server answered: a redirect's body is not read.
#[derive(Debug, Default)]
struct Reply {
    status: u16,
    location: Option<String>,
    media_type: Option<String>,
    body: Vec<u8>,
}

/// Asks a server for `url`, following no redirect, with `token` as GitHub takes it. Its error is for the person.
trait Web: Send + Sync + 'static {
    fn get(&self, url: &str, token: Option<&str>, timeout: Duration) -> Result<Reply, String>;
}

struct Http {
    /// Always, but for the tests.
    https_only: bool,
}

impl Web for Http {
    fn get(&self, url: &str, token: Option<&str>, timeout: Duration) -> Result<Reply, String> {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .https_only(self.https_only)
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .user_agent(format!("gasho-daemon/{}", crate::daemon::DAEMON_VERSION))
            .build()
            .new_agent();
        let mut ask = agent.get(url);
        if let Some(token) = token {
            let mut value = HeaderValue::from_str(&format!("token {token}")).map_err(|_| NO_TOKEN)?;
            value.set_sensitive(true);
            ask = ask.header("Authorization", value);
        }
        // Not ureq's own words, which may have the URL.
        let mut res = ask.call().map_err(|_| NOT_READ)?;
        let header = |name: &str| {
            let value = res.headers().get(name)?.to_str().ok()?;
            Some(value.to_string())
        };
        let mut reply = Reply {
            status: res.status().as_u16(),
            location: header("location"),
            media_type: header("content-type"),
            body: Vec::new(),
        };
        if reply.status == 200 {
            // One byte more than allowed tells what is larger, whatever its content-length says.
            res.body_mut()
                .as_reader()
                .take(IMAGE_BYTES as u64 + 1)
                .read_to_end(&mut reply.body)
                .map_err(|_| NOT_READ)?;
            if reply.body.len() > IMAGE_BYTES {
                return Err(TOO_LARGE.into());
            }
        }
        Ok(reply)
    }
}

fn is_redirect(status: u16) -> bool {
    (300..400).contains(&status)
}

fn refused(status: u16) -> String {
    format!("GitHub がこの画像を返しませんでした（HTTP {status}）。")
}

/// Whether `url` is an image's attached on GitHub.
fn is_attachment(url: &str) -> bool {
    let Some(id) = url.strip_prefix("https://github.com/user-attachments/assets/") else {
        return false;
    };
    let parts: Vec<&str> = id.split('-').collect();
    parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// "image/png" of a content-type, when it is an image's.
fn image_type(content_type: Option<&str>) -> Option<String> {
    let t = content_type?.split(';').next()?.trim().to_ascii_lowercase();
    let kind = t.strip_prefix("image/")?;
    let known = |b: u8| b.is_ascii_alphanumeric() || b"_.+-".contains(&b);
    (!kind.is_empty() && kind.bytes().all(known)).then_some(t)
}

/// An image, or none when anyone may read it.
type Answer = Result<Option<GithubImage>, String>;

struct Kept {
    answer: Answer,
    /// Until when it is not read again; an image, always.
    until: Option<Instant>,
}

impl Kept {
    fn bytes(&self) -> usize {
        match &self.answer {
            Ok(Some(i)) => i.data.len(),
            _ => 0,
        }
    }
}

#[derive(Default)]
struct Inner {
    /// The least used first.
    kept: IndexMap<String, Kept>,
    bytes: usize,
    reading: IndexMap<String, Shared<BoxFuture<'static, Answer>>>,
}

impl Inner {
    fn forget(&mut self, url: &str) -> Option<Kept> {
        let k = self.kept.shift_remove(url)?;
        self.bytes -= k.bytes();
        Some(k)
    }

    fn put(&mut self, url: &str, k: Kept) {
        self.forget(url);
        self.bytes += k.bytes();
        self.kept.insert(url.into(), k);
        while self.kept.len() > 1 && (self.bytes > KEEP_BYTES || self.kept.len() > KEEP_COUNT) {
            let Some((oldest, _)) = self.kept.get_index(0) else {
                break;
            };
            let oldest = oldest.clone();
            self.forget(&oldest);
        }
    }

    /// What is known of `url`, which is used now.
    fn known(&mut self, url: &str) -> Option<Answer> {
        let k = self.forget(url)?;
        if k.until.is_some_and(|t| t <= Instant::now()) {
            return None;
        }
        let answer = k.answer.clone();
        self.put(url, k);
        Some(answer)
    }
}

pub struct Attachments {
    github: Arc<GitHubProxy>,
    web: Arc<dyn Web>,
    inner: Mutex<Inner>,
}

impl Attachments {
    pub fn new(github: Arc<GitHubProxy>) -> Arc<Self> {
        Self::with(github, Arc::new(Http { https_only: true }))
    }

    fn with(github: Arc<GitHubProxy>, web: Arc<dyn Web>) -> Arc<Self> {
        Arc::new(Attachments {
            github,
            web,
            inner: Mutex::default(),
        })
    }

    /// As if the image at `url` had been read.
    #[cfg(all(test, unix))]
    pub fn known_image(&self, url: &str, media_type: &str, data: Vec<u8>) {
        let image = GithubImage {
            media_type: media_type.into(),
            data: Arc::new(data),
            sha256: Arc::default(),
        };
        self.keep(url, &Ok(Some(image)));
    }

    #[cfg(all(test, unix))]
    fn known(&self, url: &str) -> Option<Answer> {
        self.inner.lock().unwrap().known(url)
    }

    fn keep(&self, url: &str, answer: &Answer) {
        let until = match answer {
            Ok(Some(_)) => None,
            Ok(None) => Some(Instant::now() + OPEN_FOR),
            Err(_) => Some(Instant::now() + FAILED_FOR),
        };
        let answer = answer.clone();
        self.inner.lock().unwrap().put(url, Kept { answer, until });
    }

    /// The image at `url`: none when anyone may read it there. The same URL asked meanwhile is read once.
    pub async fn read(self: &Arc<Self>, url: &str) -> Answer {
        if !is_attachment(url) {
            return Err(NOT_AN_ATTACHMENT.into());
        }
        let reading = {
            let mut inner = self.inner.lock().unwrap();
            if let Some(answer) = inner.known(url) {
                return answer;
            }
            match inner.reading.get(url) {
                Some(r) => r.clone(),
                None => {
                    let (me, asked) = (self.clone(), url.to_string());
                    // On a task of its own: it goes on when who asked first is gone.
                    let read = tokio::spawn(async move {
                        let (it, of) = (me.clone(), asked.clone());
                        let read = tokio::spawn(async move { it.read_from_github(&of).await });
                        let answer = read.await.unwrap_or_else(|_| Err(NOT_READ.into()));
                        me.keep(&asked, &answer);
                        me.inner.lock().unwrap().reading.shift_remove(&asked);
                        answer
                    });
                    let r = read
                        .map(|r| r.unwrap_or_else(|_| Err(NOT_READ.into())))
                        .boxed()
                        .shared();
                    inner.reading.insert(url.into(), r.clone());
                    r
                }
            }
        };
        reading.await
    }

    async fn get(&self, url: &str, token: Option<String>, until: Instant) -> Result<Reply, String> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NOT_READ.into());
        }
        let (web, url) = (self.web.clone(), url.to_string());
        tokio::task::spawn_blocking(move || web.get(&url, token.as_deref(), left))
            .await
            .map_err(|_| NOT_READ)?
    }

    async fn read_from_github(&self, url: &str) -> Answer {
        let until = Instant::now() + TIMEOUT;
        let open = self.get(url, None, until).await?;
        if is_redirect(open.status) {
            return Ok(None);
        }
        if open.status != 404 {
            return Err(refused(open.status));
        }
        let ask = GitHubAsk {
            args: ["auth", "token", "--hostname", "github.com"].map(String::from).to_vec(),
            repo: None,
            max_age_seconds: Some(TOKEN_MAX_AGE_SECONDS),
            timeout_ms: Some(TIMEOUT.as_millis() as i64),
            max_buffer: None,
        };
        let token = self
            .github
            .read(ask)
            .await
            .map_err(|_| NO_TOKEN)?
            .stdout
            .trim()
            .to_string();
        if token.is_empty() {
            return Err(NO_TOKEN.into());
        }
        let mut reply = self.get(url, Some(token), until).await?;
        if !is_redirect(reply.status) {
            return Err(refused(reply.status));
        }
        for _ in 0..REDIRECTS {
            let to = reply.location.take().ok_or_else(|| refused(reply.status))?;
            if !to.starts_with("https://") {
                return Err(NOT_HTTPS.into());
            }
            reply = self.get(&to, None, until).await?;
            if !is_redirect(reply.status) {
                break;
            }
        }
        if reply.status != 200 {
            return Err(refused(reply.status));
        }
        let Some(media_type) = image_type(reply.media_type.as_deref()) else {
            return Err(NOT_AN_IMAGE.into());
        };
        if reply.body.len() > IMAGE_BYTES {
            return Err(TOO_LARGE.into());
        }
        Ok(Some(GithubImage {
            media_type,
            data: Arc::new(reply.body),
            sha256: Arc::default(),
        }))
    }
}

#[cfg(all(test, unix))]
mod tests;
