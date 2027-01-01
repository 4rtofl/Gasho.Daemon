// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

/// Answers each connection let in with a word.
async fn open(file: &std::path::Path, owner: User) -> Listening {
    listen(file, owner, |mut c| {
        tokio::spawn(async move {
            let _ = c.write_all(b"hello").await;
        });
    })
    .await
    .unwrap()
}

async fn told(file: &std::path::Path) -> String {
    let mut c = LocalStream::connect(file).await.unwrap();
    let mut text = String::new();
    // Cut off, it may be told so as an error.
    let read = tokio::time::timeout(Duration::from_secs(10), c.read_to_string(&mut text)).await;
    let _ = read.expect("an answer, or the end");
    text
}

// 4rtofl/Gasho.Daemon#615, 3: a test has one user, so the other is the one the way is opened for. On Windows, CI has
// another user: tests/windows.rs.
#[cfg(unix)]
#[tokio::test]
async fn another_user_of_the_machine_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().join("own.sock");
    let _own = open(&own, own_user()).await;
    assert_eq!(told(&own).await, "hello");
    // The socket is its user's alone to open, too.
    let mode = std::fs::metadata(&own).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let others = dir.path().join("others.sock");
    let _others = open(&others, own_user() + 1).await;
    assert_eq!(told(&others).await, "");
}

#[tokio::test]
async fn a_way_closed_takes_its_socket_away_and_one_left_behind_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("direct.sock");
    let way = open(&file, own_user()).await;
    assert!(
        listen(&file, own_user(), |_| {}).await.is_err(),
        "another one answers there"
    );
    drop(way);
    assert!(!file.exists());

    // As a gasho-daemon that was killed leaves it.
    drop(blocking::LocalListener::bind(&file).unwrap());
    assert!(file.exists());
    let _way = open(&file, own_user()).await;
    assert_eq!(told(&file).await, "hello");
}
