// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reading the releases from a stand-in for gasho.4rtofl.org/daemon/ (fake.rs) on 127.0.0.1.
use super::fake::{Answer, Contents, Server, release, sha256};
use super::*;

#[test]
fn the_latest_version_is_none_while_there_are_pre_releases_only() {
    let s = Server::start();
    let beta = ReleaseChannel::Beta;
    assert_eq!(latest_version(&s.base, beta), Ok(None));
    let m = s.release(&release("1.2.3", Contents::default()));
    s.answer("/latest.json", Answer::Body(fake::manifest_json(&m).into_bytes()));
    assert_eq!(latest_version(&s.base, beta), Ok(Some("1.2.3".into())));
    s.answer("/latest.json", Answer::Status(500));
    let e = latest_version(&s.base, beta).unwrap_err();
    assert!(e.contains("latest.json を読めませんでした：HTTP 500"), "{e}");
    s.answer("/latest.json", Answer::Body(b"{\"version\":\"latest\"}".to_vec()));
    assert!(
        latest_version(&s.base, beta)
            .unwrap_err()
            .contains("manifest.json に版がありません")
    );
    // A channel this version does not know is Beta.
    assert_eq!(
        latest_url(&s.base, ReleaseChannel::Unrecognized),
        format!("{}/latest.json", s.base)
    );
}

#[test]
fn on_stable_the_latest_version_is_the_one_of_stable_latest_json_and_none_while_there_is_none() {
    let s = Server::start();
    let stable = ReleaseChannel::Stable;
    let newer = s.release(&release("1.3.0", Contents::default()));
    s.answer("/latest.json", Answer::Body(fake::manifest_json(&newer).into_bytes()));
    // stable.json is not there yet: the Worker answers 404.
    assert_eq!(latest_version(&s.base, stable), Ok(None));
    let m = s.release(&release("1.2.3", Contents::default()));
    s.answer(
        "/stable/latest.json",
        Answer::Body(fake::manifest_json(&m).into_bytes()),
    );
    assert_eq!(latest_version(&s.base, stable), Ok(Some("1.2.3".into())));
    assert_eq!(latest_version(&s.base, ReleaseChannel::Beta), Ok(Some("1.3.0".into())));
    assert!(
        s.asked().contains(&"/daemon/stable/latest.json".to_string()),
        "{:?}",
        s.asked()
    );
    // stable.json could not be read: the Worker answers 502.
    s.answer("/stable/latest.json", Answer::Status(502));
    let e = latest_version(&s.base, stable).unwrap_err();
    assert!(e.contains("/stable/latest.json を読めませんでした：HTTP 502"), "{e}");
}

#[test]
fn a_manifest_is_read_with_the_tarball_of_each_machine_and_one_that_is_not_believed_is_refused() {
    let s = Server::start();
    let r = release("1.2.3", Contents::default());
    let m = s.release(&r);
    assert_eq!(manifest(&s.base, "1.2.3"), Ok(m.clone()));
    let e = manifest(&s.base, "1.2.4").unwrap_err();
    assert_eq!(
        e,
        format!(
            "gasho-daemon 1.2.4 のリリースがありません（{}/1.2.4/manifest.json が 404）。",
            s.base
        )
    );
    // Another version's manifest at this version's place.
    s.answer(
        "/1.2.4/manifest.json",
        Answer::Body(fake::manifest_json(&m).into_bytes()),
    );
    assert!(
        manifest(&s.base, "1.2.4")
            .unwrap_err()
            .contains("版が 1.2.4 ではなく 1.2.3 でした")
    );

    let bad = |platform: &str| format!(r#"{{"version":"1.2.3","platforms":{{"linux-x64":{platform}}}}}"#);
    let sha = "a".repeat(64);
    for p in [
        format!(r#"{{"file":"../../x.tar.gz","sha256":"{sha}","size":1}}"#),
        format!(r#"{{"file":".hidden","sha256":"{sha}","size":1}}"#),
        format!(r#"{{"file":"a/b.tar.gz","sha256":"{sha}","size":1}}"#),
        format!(r#"{{"file":"x.tar.gz","sha256":"{}","size":1}}"#, "A".repeat(64)),
        format!(r#"{{"file":"x.tar.gz","sha256":"{sha}","size":0}}"#),
        format!(r#"{{"file":"x.tar.gz","sha256":"{sha}","size":-1}}"#),
        format!(r#"{{"file":"x.tar.gz","sha256":"{sha}"}}"#),
    ] {
        let e = parse_manifest(&bad(&p), Some("1.2.3")).unwrap_err();
        assert_eq!(e, "manifest.json の linux-x64 の書き方が正しくありません。", "{p}");
    }
    assert!(
        parse_manifest("<html>", None)
            .unwrap_err()
            .contains("JSON ではありません")
    );
}

#[test]
fn a_tarball_is_downloaded_through_the_redirects_and_checked_against_its_size_and_sha_256() {
    let s = Server::start();
    let r = release("1.2.3", Contents::default());
    let m = s.release(&r);
    let asset = m.platforms[&crate::install::machine()].clone();
    let url = asset_url(&s.base, "1.2.3", &asset);
    let dir = tempfile::tempdir().unwrap();

    let to = dir.path().join("a.tar.gz");
    download(&url, &asset, &to).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), r.tarball);
    let asked = s.asked();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(asked[0].starts_with("/daemon/1.2.3/") && asked[1].starts_with("/daemon/github/"));
    assert!(asked[2].starts_with("/daemon/assets/"));

    // Unpacked flat, with the mode of each file.
    let into = dir.path().join("release");
    std::fs::create_dir(&into).unwrap();
    unpack(&to, &into).unwrap();
    assert!(crate::installer::whole_release(&into));
    let out = std::process::Command::new(into.join("gasho-daemon")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1.2.3\n");

    // Each way it can go wrong leaves the download for the caller to remove, and says why.
    let fails = |name: &str, answer: Answer, asset: &Asset| {
        s.tarball("1.2.3", answer);
        let to = dir.path().join(name);
        download(&url, asset, &to).unwrap_err()
    };
    let e = fails("cut", Answer::Cut(r.tarball.clone(), 100), &asset);
    assert!(e.contains("途中で切れました（100 バイト）"), "{e}");
    let e = fails("missing", Answer::Status(404), &asset);
    assert_eq!(e, format!("{url} がありません（404）。"));
    let mut other = r.tarball.clone();
    other[20] ^= 1;
    let e = fails("other", Answer::Body(other), &asset);
    assert!(e.contains("の SHA-256 が manifest.json と合いません"), "{e}");
    assert!(e.contains(&sha256(&r.tarball)));
    let mut longer = r.tarball.clone();
    longer.extend_from_slice(b"more");
    let e = fails("longer", Answer::Body(longer), &asset);
    assert!(
        e.contains("manifest.json の大きさ") && e.contains("より大きいので"),
        "{e}"
    );
    let shorter = r.tarball[..r.tarball.len() - 1].to_vec();
    let e = fails("shorter", Answer::Body(shorter), &asset);
    assert!(e.contains("と合いません"), "{e}");
    // The file it would download into is there already: nothing is written over.
    s.tarball("1.2.3", Answer::Body(r.tarball.clone()));
    std::fs::write(dir.path().join("there"), "x").unwrap();
    assert!(download(&url, &asset, &dir.path().join("there")).is_err());
    assert_eq!(std::fs::read_to_string(dir.path().join("there")).unwrap(), "x");
}

#[test]
fn a_tarball_with_an_entry_outside_its_folder_is_not_unpacked_there() {
    let dir = tempfile::tempdir().unwrap();
    let r = release(
        "1.2.3",
        Contents {
            extra: Some("../outside"),
            ..Contents::default()
        },
    );
    let tarball = dir.path().join("a.tar.gz");
    std::fs::write(&tarball, &r.tarball).unwrap();
    let into = dir.path().join("in");
    std::fs::create_dir(&into).unwrap();
    // The tar crate skips it (or fails): either way nothing lands outside.
    let _ = unpack(&tarball, &into);
    assert!(!dir.path().join("outside").exists());

    std::fs::write(&tarball, b"not gzip").unwrap();
    let into = dir.path().join("in2");
    std::fs::create_dir(&into).unwrap();
    assert!(unpack(&tarball, &into).unwrap_err().contains("を展開できませんでした"));
}

/// The real releases (gasho.4rtofl.org/daemon/, through its redirects to GitHub): reads the manifest of
/// GASHO_DAEMON_CHECK_VERSION (1.0.1 by default) and downloads the tarball of each machine, checking its size and
/// SHA-256. Run by hand, on the network: cargo test -p gasho-daemon -- --ignored the_real_releases
#[test]
#[ignore]
fn the_real_releases_are_downloaded_through_their_redirects() {
    let base = crate::install::releases_base();
    let version = std::env::var("GASHO_DAEMON_CHECK_VERSION").unwrap_or_else(|_| "1.0.1".into());
    let m = manifest(&base, &version).unwrap();
    assert!(!m.platforms.is_empty());
    let dir = tempfile::tempdir().unwrap();
    for (platform, asset) in &m.platforms {
        let to = dir.path().join(&asset.file);
        download(&asset_url(&base, &version, asset), asset, &to).unwrap();
        println!(
            "{platform}: {} {} bytes, sha256 {}",
            asset.file, asset.size, asset.sha256
        );
        let into = dir.path().join(platform);
        std::fs::create_dir(&into).unwrap();
        unpack(&to, &into).unwrap();
        assert!(crate::installer::whole_release(&into), "{platform}");
    }
    println!("latest: {:?}", latest_version(&base, ReleaseChannel::Beta).unwrap());
}
