// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io::{Read, Write};
use std::path::Path;

use super::*;
use crate::wasm_plugins::testing::fake_gh;

const PRIVATE: &str = "https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
const PUBLIC: &str = "https://github.com/user-attachments/assets/1b2c3d4e-0000-4000-8000-00000000abcd";
const VIDEO: &str = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000abcd";
const LARGE: &str = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000a";
const PLAIN: &str = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000b";
const GONE: &str = "https://github.com/user-attachments/assets/9f8e7d6c-0000-4000-8000-00000000000c";
const SIGNED: &str = "https://github-production-user-asset-6210df.s3.amazonaws.com/1/";
/// What fake_gh prints for `gh auth token --hostname github.com`.
const TOKEN: &str = "auth token --hostname github.com";

/// GitHub as seen from the working server: PUBLIC needs no token; what was asked, and with what token.
#[derive(Default)]
struct GitHub {
    asked: Mutex<Vec<(String, Option<String>)>>,
}

impl GitHub {
    fn asked(&self) -> Vec<(String, Option<String>)> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

fn redirect(to: &str) -> Reply {
    Reply {
        status: 302,
        location: Some(to.into()),
        ..Default::default()
    }
}

fn file(media_type: &str, body: Vec<u8>) -> Reply {
    Reply {
        status: 200,
        media_type: Some(media_type.into()),
        body,
        ..Default::default()
    }
}

impl Web for GitHub {
    fn get(&self, url: &str, token: Option<&str>, _timeout: Duration) -> Result<Reply, String> {
        self.asked.lock().unwrap().push((url.into(), token.map(String::from)));
        if let Some(name) = url.strip_prefix(SIGNED) {
            return Ok(match name {
                "image" => file("image/PNG; charset=binary", vec![1, 2, 3]),
                "video" => file("video/mp4", vec![0]),
                "large" => file("image/png", vec![0; IMAGE_BYTES + 1]),
                _ => panic!("{url} is not asked"),
            });
        }
        let name = match url {
            PUBLIC => return Ok(redirect(&format!("{SIGNED}image"))),
            PRIVATE => "image",
            VIDEO => "video",
            LARGE => "large",
            PLAIN if token.is_some() => return Ok(redirect("http://example.com/a.png")),
            PLAIN | GONE => "",
            _ => panic!("{url} is not asked"),
        };
        Ok(if token.is_some() && !name.is_empty() {
            redirect(&format!("{SIGNED}{name}"))
        } else {
            Reply {
                status: 404,
                ..Default::default()
            }
        })
    }
}

fn attachments(dir: &Path) -> (Arc<Attachments>, Arc<GitHub>) {
    let web = Arc::new(GitHub::default());
    let github = Arc::new(GitHubProxy::new(fake_gh(dir)));
    (Attachments::with(github, web.clone()), web)
}

#[tokio::test]
async fn an_image_only_those_signed_in_see_is_read_with_ghs_token_sent_once_to_github() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    let image = a.read(PRIVATE).await.unwrap().unwrap();
    assert_eq!(image.media_type, "image/png");
    assert_eq!(*image.data, [1, 2, 3]);
    assert_eq!(
        web.asked(),
        [
            (PRIVATE.to_string(), None),
            (PRIVATE.to_string(), Some(TOKEN.to_string())),
            (format!("{SIGNED}image"), None),
        ]
    );
    // Kept: the next asks reach nobody.
    assert_eq!(a.read(PRIVATE).await.unwrap().unwrap(), image);
    assert!(web.asked().is_empty());
}

#[tokio::test]
async fn an_image_anyone_may_read_is_none_without_asking_gh_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    assert_eq!(a.read(PUBLIC).await, Ok(None));
    assert_eq!(a.read(PUBLIC).await, Ok(None));
    assert_eq!(web.asked(), [(PUBLIC.to_string(), None)]);
}

#[tokio::test]
async fn any_other_url_fails_without_asking_anyone() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    for url in [
        "https://example.com/a.png".to_string(),
        PRIVATE.replace("https:", "http:"),
        PRIVATE.replace("github.com", "github.com.example.com"),
        PRIVATE.replace("github.com", "x@github.com"),
        format!("{PRIVATE}?a=1"),
        format!("{PRIVATE}/../../x"),
        format!("{PRIVATE}\n"),
        format!(" {PRIVATE}"),
        "https://github.com/user-attachments/files/1/a.png".to_string(),
    ] {
        assert_eq!(a.read(&url).await.unwrap_err(), NOT_AN_ATTACHMENT, "{url}");
    }
    assert!(web.asked().is_empty());
}

#[tokio::test]
async fn what_is_too_large_no_image_not_over_https_or_not_there_fails_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    for (url, why, asked) in [
        (LARGE, TOO_LARGE, 3),
        (VIDEO, NOT_AN_IMAGE, 3),
        (PLAIN, NOT_HTTPS, 2),
        (GONE, "GitHub がこの画像を返しませんでした（HTTP 404）。", 2),
    ] {
        assert_eq!(a.read(url).await.unwrap_err(), why);
        assert_eq!(web.asked().len(), asked, "{url}");
        assert_eq!(a.read(url).await.unwrap_err(), why);
        assert!(web.asked().is_empty(), "{url}");
    }
}

#[tokio::test(start_paused = true)]
async fn what_failed_is_asked_again_after_a_minute_and_what_anyone_reads_after_an_hour() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    a.keep(GONE, &Err("no".into()));
    a.keep(PUBLIC, &Ok(None));
    tokio::time::advance(Duration::from_secs(59)).await;
    assert_eq!(a.known(GONE), Some(Err("no".into())));
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(a.known(GONE), None);
    assert_eq!(a.known(PUBLIC), Some(Ok(None)));
    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    assert_eq!(a.known(PUBLIC), None);
    assert!(web.asked().is_empty());
}

#[tokio::test]
async fn what_is_kept_is_32_mb_at_most_the_least_used_let_go_first() {
    let dir = tempfile::tempdir().unwrap();
    let (a, _) = attachments(dir.path());
    let image = || {
        Ok(Some(GithubImage {
            media_type: "image/png".into(),
            data: Arc::new(vec![0; IMAGE_BYTES]),
            sha256: Arc::default(),
        }))
    };
    for url in ["1", "2", "3", "4"] {
        a.keep(url, &image());
    }
    // Used again: "2" is now the least used.
    assert!(a.known("1").is_some());
    a.keep("5", &image());
    assert!(a.known("2").is_none());
    for url in ["1", "3", "4", "5"] {
        assert!(a.known(url).is_some(), "{url}");
    }
}

#[tokio::test]
async fn the_same_url_asked_at_once_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let (a, web) = attachments(dir.path());
    let (x, y) = tokio::join!(a.read(PRIVATE), a.read(PRIVATE));
    assert_eq!(x, y);
    assert_eq!(web.asked().len(), 3);
}

#[tokio::test]
async fn without_ghs_token_it_fails_and_says_nothing_of_what_gh_said() {
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    crate::util::write_program(&gh, "#!/bin/sh\necho half-a-token; echo said >&2; exit 1\n");
    let web = Arc::new(GitHub::default());
    let github = Arc::new(GitHubProxy::new(gh.to_string_lossy().into_owned()));
    let a = Attachments::with(github, web.clone());
    assert_eq!(a.read(PRIVATE).await.unwrap_err(), NO_TOKEN);
    assert_eq!(web.asked(), [(PRIVATE.to_string(), None)]);
}

/// A server that answers each connection with `answer`, and gives what it was asked.
fn server(answer: Vec<u8>, times: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a", l.local_addr().unwrap());
    let asked = std::thread::spawn(move || {
        (0..times)
            .map(|_| {
                let (mut s, _) = l.accept().unwrap();
                let mut got = Vec::new();
                let mut buf = [0u8; 4096];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).unwrap() {
                        0 => break,
                        n => got.extend_from_slice(&buf[..n]),
                    }
                }
                // The client may leave before the end of a body that is too large.
                let _ = s.write_all(&answer);
                String::from_utf8_lossy(&got).to_ascii_lowercase()
            })
            .collect()
    });
    (url, asked)
}

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn a_redirect_is_given_and_not_followed_and_the_token_goes_in_one_header() {
    let answer = b"HTTP/1.1 302 Found\r\nLocation: https://example.com/a?sig=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (url, asked) = server(answer.to_vec(), 2);
    let web = Http { https_only: false };
    let r = web.get(&url, Some("t0ken"), WAIT).unwrap();
    assert_eq!(r.status, 302);
    assert_eq!(r.location.as_deref(), Some("https://example.com/a?sig=1"));
    web.get(&url, None, WAIT).unwrap();
    let asked = asked.join().unwrap();
    assert!(asked[0].contains("\r\nauthorization: token t0ken\r\n"), "{}", asked[0]);
    assert!(!asked[1].contains("authorization"), "{}", asked[1]);
}

#[test]
fn a_body_is_read_up_to_the_most_an_image_may_be() {
    let answer = |n: usize| {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n";
        [head.as_bytes(), &vec![7u8; n][..]].concat()
    };
    let web = Http { https_only: false };
    let (url, asked) = server(answer(IMAGE_BYTES), 1);
    let r = web.get(&url, None, WAIT).unwrap();
    assert_eq!(r.media_type.as_deref(), Some("image/png"));
    assert_eq!(r.body.len(), IMAGE_BYTES);
    asked.join().unwrap();
    let (url, asked) = server(answer(IMAGE_BYTES + 100), 1);
    assert_eq!(web.get(&url, None, WAIT).unwrap_err(), TOO_LARGE);
    asked.join().unwrap();
}

#[test]
fn gasho_daemons_own_asks_nobody_without_https() {
    let web = Http { https_only: true };
    let e = web.get("http://127.0.0.1:1/a?sig=1", Some("t0ken"), WAIT).unwrap_err();
    assert_eq!(e, NOT_READ);
}
