// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::time::Duration;

use tokio::io::AsyncWriteExt;

use super::*;

fn text(s: &str) -> Option<HostLine> {
    Some(HostLine::Text(s.into()))
}

#[tokio::test]
async fn a_line_of_the_limit_is_read_and_one_byte_more_is_passed_over() {
    let (mut to, from) = tokio::io::duplex(64);
    let writer = tokio::spawn(async move {
        to.write_all(b"12345678\n123456789\nok\r\nlast").await.unwrap();
    });
    let mut lines = HostLines::new(from, 8);
    assert_eq!(lines.next_line().await.unwrap(), text("12345678"));
    assert_eq!(lines.next_line().await.unwrap(), Some(HostLine::TooLong));
    assert_eq!(lines.next_line().await.unwrap(), text("ok"));
    assert_eq!(lines.next_line().await.unwrap(), text("last"));
    assert_eq!(lines.next_line().await.unwrap(), None);
    writer.await.unwrap();
}

#[tokio::test]
async fn nothing_is_kept_of_a_line_that_goes_past_the_limit() {
    let (mut to, from) = tokio::io::duplex(64 * 1024);
    let mut lines = HostLines::new(from, 8);
    to.write_all(&[b'x'; 10_000]).await.unwrap();
    assert_eq!(lines.next_line().await.unwrap(), Some(HostLine::TooLong));
    // Told once: the rest of it is only read past.
    to.write_all(&[b'y'; 10_000]).await.unwrap();
    let more = tokio::time::timeout(Duration::from_millis(100), lines.next_line()).await;
    assert!(more.is_err(), "{more:?}");
    assert_eq!(lines.held(), 0);
    to.write_all(b"z\nnext\n").await.unwrap();
    assert_eq!(lines.next_line().await.unwrap(), text("next"));
}

#[tokio::test]
async fn a_line_read_half_way_is_whole_after_the_wait_for_it_is_dropped() {
    let (mut to, from) = tokio::io::duplex(64);
    let mut lines = HostLines::new(from, 8);
    to.write_all(b"ab").await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), lines.next_line())
            .await
            .is_err()
    );
    to.write_all(b"cd\n").await.unwrap();
    assert_eq!(lines.next_line().await.unwrap(), text("abcd"));
}
