// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A stand-in for gasho.4rtofl.org/daemon/ in the tests: an HTTP server on 127.0.0.1 that answers each path as told,
// and releases made up for it, whose gasho-daemon is a shell script that prints its version. A tarball is reached as
// the real one is: through two redirects (the Worker to GitHub, GitHub to its storage).
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::{Asset, Manifest};

/// How the server answers a path.
#[derive(Clone)]
pub enum Answer {
    Body(Vec<u8>),
    /// 302 to another path of the server.
    Redirect(String),
    Status(u16),
    /// Says the whole length but sends the first `usize` bytes and closes.
    Cut(Vec<u8>, usize),
}

pub struct Server {
    pub base: String,
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/daemon", listener.local_addr().unwrap());
        let answers: Arc<Mutex<HashMap<String, Answer>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (a, k) = (answers.clone(), asked.clone());
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (a, k) = (a.clone(), k.clone());
                std::thread::spawn(move || serve(c, &a, &k));
            }
        });
        Server { base, answers, asked }
    }

    /// Answers `path` (under /daemon) so.
    pub fn answer(&self, path: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(format!("/daemon{path}"), answer);
    }

    /// The paths asked for, in order.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    /// Serves `release` as the real releases are: its manifest, and its tarball for this machine through two
    /// redirects. Returns the manifest.
    pub fn release(&self, release: &Release) -> Manifest {
        let v = &release.version;
        let machine = crate::install::machine();
        let file = format!("gasho-daemon-{machine}.tar.gz");
        let manifest = Manifest {
            version: v.clone(),
            platforms: [(
                machine,
                Asset {
                    file: file.clone(),
                    sha256: sha256(&release.tarball),
                    size: release.tarball.len() as u64,
                },
            )]
            .into_iter()
            .collect(),
        };
        self.answer(
            &format!("/{v}/manifest.json"),
            Answer::Body(manifest_json(&manifest).into_bytes()),
        );
        self.answer(&format!("/{v}/{file}"), Answer::Redirect(format!("/github/{v}/{file}")));
        self.answer(
            &format!("/github/{v}/{file}"),
            Answer::Redirect(format!("/assets/{v}/{file}")),
        );
        self.answer(&format!("/assets/{v}/{file}"), Answer::Body(release.tarball.clone()));
        manifest
    }

    /// Answers the tarball of `version` (at the end of the redirects) so instead.
    pub fn tarball(&self, version: &str, answer: Answer) {
        let file = format!("gasho-daemon-{}.tar.gz", crate::install::machine());
        self.answer(&format!("/assets/{version}/{file}"), answer);
    }
}

fn serve(c: TcpStream, answers: &Mutex<HashMap<String, Answer>>, asked: &Mutex<Vec<String>>) {
    let mut reader = BufReader::new(c.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if line == "\r\n" => break,
            Ok(_) => {}
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("").to_string();
    asked.lock().unwrap().push(path.clone());
    let answer = answers
        .lock()
        .unwrap()
        .get(&path)
        .cloned()
        .unwrap_or(Answer::Status(404));
    let mut c = c;
    let _ = match answer {
        Answer::Body(b) => write!(
            c,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            b.len()
        )
        .and_then(|_| c.write_all(&b)),
        Answer::Redirect(to) => write!(
            c,
            "HTTP/1.1 302 Found\r\nLocation: /daemon{to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        Answer::Status(s) => write!(c, "HTTP/1.1 {s} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        Answer::Cut(b, n) => write!(
            c,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            b.len()
        )
        .and_then(|_| c.write_all(&b[..n])),
    };
    let _ = c.flush();
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn manifest_json(m: &Manifest) -> String {
    let platforms: serde_json::Map<String, serde_json::Value> = m
        .platforms
        .iter()
        .map(|(k, a)| {
            (
                k.clone(),
                serde_json::json!({ "file": a.file, "sha256": a.sha256, "size": a.size }),
            )
        })
        .collect();
    crate::js::stringify_pretty(&serde_json::json!({ "version": m.version, "platforms": platforms }))
}

/// A release made up for the tests.
pub struct Release {
    pub version: String,
    pub tarball: Vec<u8>,
}

/// What goes into a made-up release's tarball.
#[derive(Default)]
pub struct Contents<'a> {
    /// gasho-daemon says this version instead of the release's.
    pub prints: Option<&'a str>,
    /// Without gasho-terminal-host (not a whole release).
    pub no_terminal_host: bool,
    /// An entry with this path, besides.
    pub extra: Option<&'a str>,
}

/// A release of `version` whose gasho-daemon prints its version, beside gasho-terminal-host and claude-plugin/.
pub fn release(version: &str, c: Contents) -> Release {
    let mut b = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut add = |path: &str, mode: u32, body: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(mode);
        h.set_entry_type(tar::EntryType::Regular);
        // An entry name that tar::Builder would refuse (one with ..) is written into the header as it is.
        let name = h.as_old_mut().name.as_mut();
        name.fill(0);
        name[..path.len()].copy_from_slice(path.as_bytes());
        h.set_cksum();
        b.append(&h, body).unwrap();
    };
    let prints = c.prints.unwrap_or(version);
    let program = |name: &str| gasho_os::fs::program_file(name);
    add(
        &program("gasho-daemon"),
        0o755,
        format!("#!/bin/sh\necho {prints}\n").as_bytes(),
    );
    if !c.no_terminal_host {
        add(&program("gasho-terminal-host"), 0o755, b"#!/bin/sh\n");
    }
    if cfg!(windows) {
        add(&program("gasho-daemon-service"), 0o755, b"");
    }
    add(
        "claude-plugin/.claude-plugin/plugin.json",
        0o644,
        b"{\"name\":\"gasho\"}\n",
    );
    if let Some(extra) = c.extra {
        add(extra, 0o644, b"x\n");
    }
    let tarball = b.into_inner().unwrap().finish().unwrap();
    Release {
        version: version.into(),
        tarball,
    }
}
