// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The lines a terminal host sends, no longer than a limit: a screen is one line of JSON, and what it holds is what the
// programs in the terminal wrote.
use tokio::io::{AsyncRead, BufReader};

/// The most bytes of one line from a terminal host, without its newline.
pub const HOST_LINE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum HostLine {
    Text(String),
    /// The line was longer than the limit: it is read past, and none of it is kept.
    TooLong,
}

pub struct HostLines<R> {
    reader: BufReader<R>,
    limit: usize,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> HostLines<R> {
    pub fn new(read: R, limit: usize) -> HostLines<R> {
        HostLines {
            reader: BufReader::new(read),
            limit,
            buf: Vec::new(),
        }
    }

    /// The next line; None at the end. Cancel safe.
    pub async fn next(&mut self) -> std::io::Result<Option<HostLine>> {
        todo!("{:?} {} {}", self.reader.buffer(), self.limit, self.buf.len())
    }

    /// The memory kept for the line being read.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.buf.capacity()
    }
}

#[cfg(test)]
mod tests;
