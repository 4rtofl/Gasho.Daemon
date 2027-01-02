// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The lines a terminal host sends, no longer than a limit: a screen is one line of JSON, and what it holds is what the
// programs in the terminal wrote.
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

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
    /// The rest of a line that was too long is still to be read past.
    skipping: bool,
}

impl<R: AsyncRead + Unpin> HostLines<R> {
    pub fn new(read: R, limit: usize) -> HostLines<R> {
        HostLines {
            reader: BufReader::new(read),
            limit,
            buf: Vec::new(),
            skipping: false,
        }
    }

    /// The next line; None at the end. TooLong is told once, as soon as the line goes past the limit. Cancel safe:
    /// nothing is taken from the reader but what is kept or dropped before the next wait.
    pub async fn next_line(&mut self) -> std::io::Result<Option<HostLine>> {
        loop {
            let read = self.reader.fill_buf().await?;
            if read.is_empty() {
                return if self.buf.is_empty() { Ok(None) } else { self.take() };
            }
            let newline = read.iter().position(|&b| b == b'\n');
            let of_line = newline.unwrap_or(read.len());
            let used = newline.map_or(of_line, |at| at + 1);
            let too_long = !self.skipping && self.buf.len() + of_line > self.limit;
            if too_long {
                // The memory goes too, not only what is in it.
                self.buf = Vec::new();
            } else if !self.skipping {
                self.buf.extend_from_slice(&read[..of_line]);
            }
            self.reader.consume(used);
            let skipped = self.skipping;
            self.skipping = (skipped || too_long) && newline.is_none();
            if too_long {
                return Ok(Some(HostLine::TooLong));
            }
            if newline.is_some() && !skipped {
                return self.take();
            }
        }
    }

    /// The line read, as text.
    fn take(&mut self) -> std::io::Result<Option<HostLine>> {
        let mut line = std::mem::take(&mut self.buf);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        String::from_utf8(line)
            .map(|l| Some(HostLine::Text(l)))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// The memory kept for the line being read.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.buf.capacity()
    }
}

#[cfg(test)]
mod tests;
