// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The releases of gasho-daemon as gasho.4rtofl.org/daemon/ gives them (#23, #24), for the update (#26):
//
//   <base>/latest.json                       the latest release's manifest.json (404 while there are pre-releases only):
//                                            the Beta channel
//   <base>/stable/latest.json                the manifest.json of the release Gasho.Epic's stable.json names: the Stable
//                                            channel (Gasho.Epic#261; 404 while there is none)
//   <base>/<version>/manifest.json           { version, platforms: { <machine>: { file, sha256, size } } }
//   <base>/<version>/<file>                  the tarball of a machine: a redirect to GitHub, which redirects again
//
// <base> is GASHO_DAEMON_RELEASES (install.rs). A tarball is downloaded beside the versions, checked against its size and
// SHA-256 in the manifest, and unpacked; nothing is put in place before all of it is checked. These run blocking (ureq):
// the update runs them on a thread of their own.
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use gasho_protocol::ReleaseChannel;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// How long reading a manifest may take.
const JSON_TIMEOUT: Duration = Duration::from_secs(60);
/// How long downloading a tarball may take, redirects included.
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A manifest is a few hundred bytes; past this it is no manifest.
const JSON_LIMIT: u64 = 1024 * 1024;
/// A tarball is a few MB; a manifest that says more is not believed.
const TARBALL_LIMIT: u64 = 1024 * 1024 * 1024;

/// A release's manifest.json.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub version: String,
    pub platforms: BTreeMap<String, Asset>,
}

/// The tarball of a machine, as the manifest gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub file: String,
    pub sha256: String,
    pub size: u64,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(format!("gasho-daemon/{}", crate::daemon::DAEMON_VERSION))
        .build()
        .new_agent()
}

/// What GET `url` gave: the body, or None for 404.
fn get_text(url: &str) -> Result<Option<String>, String> {
    let mut res = agent(JSON_TIMEOUT)
        .get(url)
        .call()
        .map_err(|e| format!("{url} を読めませんでした：{e}"))?;
    match res.status().as_u16() {
        200 => {}
        404 => return Ok(None),
        s => return Err(format!("{url} を読めませんでした：HTTP {s}")),
    }
    res.body_mut()
        .with_config()
        .limit(JSON_LIMIT)
        .read_to_string()
        .map(Some)
        .map_err(|e| format!("{url} を読めませんでした：{e}"))
}

/// Reads a manifest.json. `version`, when given, is the version it must say.
pub fn parse_manifest(text: &str, version: Option<&str>) -> Result<Manifest, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("manifest.json が JSON ではありません：{e}"))?;
    let said = v.get("version").and_then(Value::as_str).unwrap_or("");
    if !crate::install::is_version(said) {
        return Err("manifest.json に版がありません。".into());
    }
    if let Some(version) = version
        && said != version
    {
        return Err(format!("manifest.json の版が {version} ではなく {said} でした。"));
    }
    let mut platforms = BTreeMap::new();
    for (name, p) in v.get("platforms").and_then(Value::as_object).into_iter().flatten() {
        let file = p.get("file").and_then(Value::as_str).unwrap_or("");
        let sha256 = p.get("sha256").and_then(Value::as_str).unwrap_or("");
        let size = p.get("size").and_then(Value::as_u64);
        // The file is a name in the release's folder: part of a URL and of a path.
        let plain = !file.is_empty()
            && !file.starts_with('.')
            && file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        let hex = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        match size {
            Some(size) if plain && hex && size > 0 && size <= TARBALL_LIMIT => {
                platforms.insert(
                    name.clone(),
                    Asset {
                        file: file.into(),
                        sha256: sha256.into(),
                        size,
                    },
                );
            }
            _ => return Err(format!("manifest.json の {name} の書き方が正しくありません。")),
        }
    }
    Ok(Manifest {
        version: said.into(),
        platforms,
    })
}

/// Where the latest release of `channel` is told: <base>/latest.json for Beta, <base>/stable/latest.json for Stable.
pub fn latest_url(base: &str, channel: ReleaseChannel) -> String {
    match channel {
        ReleaseChannel::Stable => format!("{base}/stable/latest.json"),
        ReleaseChannel::Beta | ReleaseChannel::Unrecognized => format!("{base}/latest.json"),
    }
}

/// The latest release's version on `channel` (latest_url), or None when the channel has no release yet (on Beta,
/// while there are pre-releases only; on Stable, while stable.json is not there).
pub fn latest_version(base: &str, channel: ReleaseChannel) -> Result<Option<String>, String> {
    let url = latest_url(base, channel);
    let Some(text) = get_text(&url)? else {
        return Ok(None);
    };
    parse_manifest(&text, None)
        .map(|m| Some(m.version))
        .map_err(|e| format!("{url}: {e}"))
}

/// The manifest of `version` (<base>/<version>/manifest.json).
pub fn manifest(base: &str, version: &str) -> Result<Manifest, String> {
    let url = format!("{base}/{version}/manifest.json");
    let text =
        get_text(&url)?.ok_or_else(|| format!("gasho-daemon {version} のリリースがありません（{url} が 404）。"))?;
    parse_manifest(&text, Some(version)).map_err(|e| format!("{url}: {e}"))
}

/// The URL of a release's tarball.
pub fn asset_url(base: &str, version: &str, asset: &Asset) -> String {
    format!("{base}/{version}/{}", asset.file)
}

/// Downloads `url` into `to` (a new file), following redirects, and checks it against `asset`'s size and SHA-256. A
/// download that is cut off, longer or shorter, or whose SHA-256 differs fails; the caller removes `to`.
pub fn download(url: &str, asset: &Asset, to: &Path) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("{url} を取れませんでした：{e}");
    let mut res = agent(DOWNLOAD_TIMEOUT)
        .get(url)
        // The bytes as the release has them: the SHA-256 is theirs.
        .header("accept-encoding", "identity")
        .call()
        .map_err(|e| failed(&e))?;
    let status = res.status().as_u16();
    if status == 404 {
        return Err(format!("{url} がありません（404）。"));
    }
    if status != 200 {
        return Err(failed(&format!("HTTP {status}")));
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| format!("{}: {e}", to.display()))?;
    let mut reader = res.body_mut().with_config().limit(asset.size + 1).reader();
    let mut hash = Sha256::new();
    let mut got: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| failed(&format!("途中で切れました（{got} バイト）：{e}")))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > asset.size {
            return Err(format!(
                "{url} が manifest.json の大きさ（{} バイト）より大きいので、やめました。",
                asset.size
            ));
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("{}: {e}", to.display()))?;
    }
    file.flush().map_err(|e| format!("{}: {e}", to.display()))?;
    if got != asset.size {
        return Err(format!(
            "{url} の大きさが {got} バイトで、manifest.json の {} バイトと合いません。",
            asset.size
        ));
    }
    let sha256: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha256 != asset.sha256 {
        return Err(format!(
            "{url} の SHA-256 が manifest.json と合いません（{sha256}、manifest.json は {}）。",
            asset.sha256
        ));
    }
    Ok(())
}

/// Unpacks a release's tarball (gzipped) into `into`, an empty folder. Entries that would land outside it are refused
/// by the tar crate.
pub fn unpack(tarball: &Path, into: &Path) -> Result<(), String> {
    let file = std::fs::File::open(tarball).map_err(|e| format!("{}: {e}", tarball.display()))?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)));
    archive.set_overwrite(false);
    archive
        .unpack(into)
        .map_err(|e| format!("{} を展開できませんでした：{e}", tarball.display()))
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
