// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The images that the plugins' screens show from this working server (github.attachment.src, plugin API 2.2): the tree
// has only a name, `gasho-asset:<working server's id>/<SHA-256>`, and the Gasho server asks for the bytes as a browser
// reads them (plugin.asset.get). Each plugin's are in a folder of its own, which the plugin itself cannot reach: at most
// 100 MB, those not used for the longest going first; all of them go with the plugin. Only what is a PNG, a JPEG, a GIF
// or a WebP by its own bytes is kept, and given.
use std::collections::HashSet;
use std::fs::{DirBuilder, File, FileTimes};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use gasho_protocol::{Int, MediaPart};
use gasho_wasm_host::cache;

use crate::log;
use crate::media::{MediaFailed, read_part_as};

/// The most the images of a plugin may be, in bytes.
const MAX_BYTES: u64 = 100_000_000;

/// The type of an image, by its first bytes; none for any other content (an SVG may have scripts).
fn image_type(start: &[u8]) -> Option<&'static str> {
    match start {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

fn not_there() -> MediaFailed {
    MediaFailed {
        error: "この画像はありません。".into(),
        not_found: true,
    }
}

/// Notes that the image was used now: by its time of access, so that the time of its content stays.
fn used(file: &File) {
    let _ = file.set_times(FileTimes::new().set_accessed(SystemTime::now()));
}

pub struct Assets {
    /// `<plugin's id>/<SHA-256>` under it.
    dir: PathBuf,
    max: u64,
    /// The plugins that are there: no other one keeps or shows an image.
    plugins: Mutex<HashSet<String>>,
}

impl Assets {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        Self::with(dir, MAX_BYTES)
    }

    fn with(dir: PathBuf, max: u64) -> Arc<Self> {
        Arc::new(Assets {
            dir,
            max,
            plugins: Mutex::default(),
        })
    }

    /// The plugins that are there now: the images of any other one go.
    pub fn only(&self, plugins: &[&str]) {
        let mut there = self.plugins.lock().unwrap();
        *there = plugins.iter().map(|p| p.to_string()).collect();
        let Ok(list) = std::fs::read_dir(&self.dir) else { return };
        for e in list.flatten() {
            if e.file_name().to_str().is_some_and(|n| there.contains(n)) {
                continue;
            }
            if let Err(e) = std::fs::remove_dir_all(e.path()) {
                log!("the images of a plugin that was removed could not be removed: {e}");
            }
        }
    }

    /// Keeps the image `bytes` of `plugin`, whose SHA-256 is `name`; what is no such image is not kept.
    pub fn keep(&self, plugin: &str, name: &str, bytes: &[u8]) {
        let there = self.plugins.lock().unwrap();
        if !there.contains(plugin) || image_type(bytes).is_none() {
            return;
        }
        let dir = self.dir.join(plugin);
        let path = dir.join(name);
        if let Ok(f) = File::open(&path)
            && f.metadata().is_ok_and(|m| m.len() == bytes.len() as u64)
        {
            return used(&f);
        }
        // The images of private repositories: for this user alone.
        let made = DirBuilder::new().recursive(true).mode(0o700).create(&dir);
        if let Err(e) = made
            .map_err(Into::into)
            .and_then(|()| cache::write_atomic(&path, bytes))
        {
            return log!("plugin {plugin}: an image it shows could not be kept: {e:#}");
        }
        if let Ok(f) = File::open(&path) {
            used(&f);
        }
        self.prune(&dir, name);
    }

    /// Removes the images not used for the longest until the others are small enough: never `newest`.
    fn prune(&self, dir: &Path, newest: &str) {
        let Ok(list) = std::fs::read_dir(dir) else { return };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = list
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.accessed().ok()?, m.len(), e.path()))
            })
            .collect();
        files.sort();
        let mut bytes: u64 = files.iter().map(|f| f.1).sum();
        for (_, len, path) in files {
            if bytes <= self.max {
                break;
            }
            if path.file_name().is_some_and(|n| n != newest) && std::fs::remove_file(&path).is_ok() {
                bytes -= len;
            }
        }
    }

    /// Part of the image `name` of `plugin` (plugin.asset.get), as media.get's.
    pub async fn read(
        self: &Arc<Self>,
        plugin: &str,
        name: &str,
        offset: Int,
        length: Int,
    ) -> Result<MediaPart, MediaFailed> {
        if !cache::is_sha256(name) || !self.plugins.lock().unwrap().contains(plugin) {
            return Err(not_there());
        }
        let path = self.dir.join(plugin).join(name);
        let of = path.clone();
        let mime = tokio::task::spawn_blocking(move || {
            let mut f = File::open(&of).ok()?;
            let mut start = Vec::new();
            f.by_ref().take(16).read_to_end(&mut start).ok()?;
            used(&f);
            image_type(&start)
        });
        let mime = mime.await.ok().flatten().ok_or_else(not_there)?;
        read_part_as(&path.to_string_lossy(), mime, offset, length).await
    }
}

#[cfg(test)]
mod tests;
