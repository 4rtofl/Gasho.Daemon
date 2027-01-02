// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::super::leave::Leave;
use super::*;

const PAGE: &str = "https://a.example";

/// The frames of a page of PAGE, as a stand-in for Chromium tells them: the targets of frames in processes of their
/// own, and what it says of the element that holds such a frame.
async fn frames(targets: Value, owner: Value) -> Result<Vec<Frame>, String> {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (read, write) = tokio::io::split(ours);
    let (cdp, _events) = Cdp::over(read, write);
    let (mut asked, mut said) = tokio::io::split(theirs);
    tokio::spawn(async move {
        let mut one = Vec::new();
        while let Ok(b) = asked.read_u8().await {
            if b != 0 {
                one.push(b);
                continue;
            }
            let m: Value = serde_json::from_slice(&std::mem::take(&mut one)).unwrap();
            let top = json!({ "id": "top", "loaderId": "l", "url": format!("{PAGE}/"), "securityOrigin": PAGE });
            let mut answer = match m["method"].as_str().unwrap() {
                "Page.getFrameTree" => json!({ "result": { "frameTree": { "frame": top } } }),
                "Target.getTargets" => json!({ "result": { "targetInfos": targets } }),
                "DOM.getFrameOwner" => owner.clone(),
                other => panic!("{other}"),
            };
            answer["id"] = m["id"].clone();
            let _ = said.write_all(format!("{answer}\0").as_bytes()).await;
        }
    });
    let doc = Doc {
        cdp,
        session: "s".into(),
        main: 1,
        allowed: Leave::default().allowed(&[PAGE.into()]),
    };
    doc.frames().await
}

// 4rtofl/Gasho.Daemon#430, 13: a Chromium that does not say which page a frame is in
#[tokio::test]
async fn a_frame_whose_page_is_not_told_is_covered_unless_it_is_known_to_be_anothers() {
    let ad = |parent: Option<&str>| {
        let mut t = json!({ "targetId": "ad", "type": "iframe", "url": "https://ads.example/x" });
        if let Some(p) = parent {
            t["parentFrameId"] = p.into();
        }
        json!([t])
    };
    let owned = json!({ "result": { "backendNodeId": 7 } });
    let failed = |why: &str| json!({ "error": { "message": why } });
    let anothers = failed("Frame with the given id was not found.");
    for parent in [Some("top"), None] {
        let all = frames(ad(parent), owned.clone()).await.unwrap();
        assert_eq!(all.len(), 2, "{parent:?}: {all:?}");
        let ad = &all[1];
        assert_eq!((ad.open, ad.owner), (false, Some(7)));
        assert_eq!(ad.site.as_deref(), Some("https://ads.example"));
    }
    for (parent, owner) in [(None, &anothers), (Some("elsewhere"), &owned)] {
        let all = frames(ad(parent), owner.clone()).await.unwrap();
        assert_eq!(all.len(), 1, "{parent:?}: {all:?}");
    }
    // Nobody knows whose it is: the page is neither read nor drawn.
    assert!(frames(ad(None), failed("Internal error")).await.is_err());
}
