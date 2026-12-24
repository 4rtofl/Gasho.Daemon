// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The images that the plugins' screens show (4rtofl/Gasho.Daemon#476; the numbers are of its 完了の条件).
use base64::Engine as _;

use super::*;

/// An image of `len` bytes that starts as a PNG does, unlike the others of another `n`.
fn png(n: u8, len: usize) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.push(n);
    b.resize(len, 0);
    b
}

fn assets(dir: &Path, plugins: &[&str]) -> Arc<Assets> {
    let a = Assets::new(dir.join("images"));
    a.only(plugins);
    a
}

async fn read(a: &Arc<Assets>, plugin: &str, name: &str, offset: i64, length: i64) -> Result<MediaPart, MediaFailed> {
    a.read(plugin, name, Int(offset), Int(length)).await
}

fn bytes(p: &MediaPart) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(&p.data).unwrap()
}

// 4: read part by part, and still there once gasho-daemon has started again.
#[tokio::test]
async fn an_image_is_read_part_by_part_also_after_gasho_daemon_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let image = png(1, 3000);
    let name = {
        let a = assets(dir.path(), &["p"]);
        let name = cache::sha256_hex(&image);
        a.keep("p", &name, &image);
        name
    };
    let a = assets(dir.path(), &["p"]);
    let mut got = Vec::new();
    for offset in [0, 1000, 2000, 3000] {
        let part = read(&a, "p", &name, offset, 1000).await.unwrap();
        assert_eq!(
            (part.mime.as_str(), part.size.0, part.offset.0),
            ("image/png", 3000, offset)
        );
        got.extend(bytes(&part));
    }
    assert_eq!(got, image);
    let part = read(&a, "p", &name, 0, 0).await.unwrap();
    assert_eq!((part.size.0, part.data.as_str()), (3000, ""));
}

// 5: another plugin's, one that is not there, and what is no name at all.
#[tokio::test]
async fn an_image_of_another_plugin_or_of_no_such_name_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let a = assets(dir.path(), &["p", "q"]);
    let image = png(1, 100);
    let name = cache::sha256_hex(&image);
    a.keep("p", &name, &image);
    std::fs::write(dir.path().join("secret"), &image).unwrap();
    let other = cache::sha256_hex(b"other");
    let upper = name.to_uppercase();
    for (plugin, name) in [
        ("q", name.as_str()),
        ("p", other.as_str()),
        ("p", upper.as_str()),
        ("p", "../../secret"),
        ("p", ""),
        ("../images/p", name.as_str()),
        ("", name.as_str()),
    ] {
        let e = read(&a, plugin, name, 0, 10).await.unwrap_err();
        assert!(e.not_found, "{plugin} {name}: {e:?}");
    }
    read(&a, "p", &name, 0, 10).await.unwrap();
}

// 6: past the most a plugin may keep, those not used for the longest go; the other plugins' stay.
#[tokio::test]
async fn the_images_not_used_for_the_longest_go_first() {
    let dir = tempfile::tempdir().unwrap();
    let a = Assets::with(dir.path().join("images"), 1000);
    a.only(&["p", "q"]);
    let keep = |plugin: &str, n: u8| {
        let image = png(n, 400);
        let name = cache::sha256_hex(&image);
        a.keep(plugin, &name, &image);
        // The clock of a file's times may be coarse.
        std::thread::sleep(std::time::Duration::from_millis(20));
        name
    };
    let of_q = keep("q", 1);
    let (first, second) = (keep("p", 1), keep("p", 2));
    // Used again: the second is now the one not used for the longest.
    read(&a, "p", &first, 0, 1).await.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let third = keep("p", 3);
    assert!(read(&a, "p", &second, 0, 1).await.unwrap_err().not_found);
    for (plugin, name) in [("p", &first), ("p", &third), ("q", &of_q)] {
        read(&a, plugin, name, 0, 1).await.unwrap();
    }
    assert_eq!(MAX_BYTES, 100_000_000);
}

// 6: once the plugin is no longer there, none of its images is; a part of it that still runs keeps no more.
#[tokio::test]
async fn the_images_of_a_plugin_that_was_removed_go() {
    let dir = tempfile::tempdir().unwrap();
    let a = assets(dir.path(), &["p", "q"]);
    let image = png(1, 100);
    let name = cache::sha256_hex(&image);
    a.keep("p", &name, &image);
    a.keep("q", &name, &image);
    a.only(&["q"]);
    a.keep("p", &name, &image);
    assert!(!dir.path().join("images").join("p").exists());
    a.only(&["p", "q"]);
    assert!(read(&a, "p", &name, 0, 1).await.unwrap_err().not_found);
    read(&a, "q", &name, 0, 1).await.unwrap();
}

// 7: only what is a PNG, a JPEG, a GIF or a WebP by its bytes, whatever wrote it there.
#[tokio::test]
async fn only_the_images_a_browser_shows_safely_are_given() {
    let dir = tempfile::tempdir().unwrap();
    let a = assets(dir.path(), &["p"]);
    for (mime, image) in [
        ("image/png", png(1, 20)),
        ("image/jpeg", b"\xff\xd8\xff\xe0 jpeg".to_vec()),
        ("image/gif", b"GIF89a gif".to_vec()),
        ("image/gif", b"GIF87a gif".to_vec()),
        ("image/webp", b"RIFF\x10\0\0\0WEBPVP8 ".to_vec()),
    ] {
        let name = cache::sha256_hex(&image);
        a.keep("p", &name, &image);
        assert_eq!(read(&a, "p", &name, 0, 10).await.unwrap().mime, mime);
    }
    for other in [
        &b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"[..],
        b"<!doctype html>",
        b"RIFF\x10\0\0\0WAVEfmt ",
        b"",
    ] {
        let name = cache::sha256_hex(other);
        a.keep("p", &name, other);
        assert!(read(&a, "p", &name, 0, 10).await.unwrap_err().not_found);
        std::fs::write(dir.path().join("images").join("p").join(&name), other).unwrap();
        assert!(read(&a, "p", &name, 0, 10).await.unwrap_err().not_found);
    }
}
