// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The pictures an agent is given: Chromium's PNG is read, made as large as the page's coordinates, covered where the
// agent may not look, and written again. Only the kind that Chromium writes is read (8 bits, RGB or RGBA, not
// interlaced).
use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The longest side that is read.
const SIDE: usize = 16_384;
/// The colour of what is covered.
pub const COVER: [u8; 3] = [128, 128, 128];

pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Three bytes a pixel, row after row.
    pub rgb: Vec<u8>,
}

/// The parts of a PNG: the name of each, and what is in it.
fn chunks(mut rest: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let length = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let name = rest.get(4..8)?;
        let data = rest.get(8..length.checked_add(8)?)?;
        rest = rest.get(length + 12..)?;
        Some((name, data))
    })
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b, c) = (i32::from(left), i32::from(up), i32::from(corner));
    let near = a + b - c;
    let (da, db, dc) = ((near - a).abs(), (near - b).abs(), (near - c).abs());
    if da <= db && da <= dc {
        left
    } else if db <= dc {
        up
    } else {
        corner
    }
}

pub fn read(png: &[u8]) -> Option<Picture> {
    let rest = png.strip_prefix(SIGNATURE)?;
    let head = chunks(rest).find(|(name, _)| *name == b"IHDR")?.1;
    let side = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?) as usize);
    let (width, height) = (side(0)?, side(4)?);
    let of_pixel = match head.get(8..13)? {
        [8, 2, 0, 0, 0] => 3,
        [8, 6, 0, 0, 0] => 4,
        _ => return None,
    };
    if width == 0 || height == 0 || width > SIDE || height > SIDE {
        return None;
    }
    let packed: Vec<u8> = chunks(rest)
        .filter(|(name, _)| *name == b"IDAT")
        .flat_map(|(_, data)| data.iter().copied())
        .collect();
    let of_row = width * of_pixel;
    let size = height * (of_row + 1);
    let mut raw = Vec::with_capacity(size);
    ZlibDecoder::new(&packed[..])
        .take(size as u64)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() != size {
        return None;
    }
    let mut above = vec![0; of_row];
    let mut rgb = Vec::with_capacity(width * height * 3);
    for line in raw.chunks_exact_mut(of_row + 1) {
        let (filter, row) = line.split_first_mut()?;
        for i in 0..of_row {
            let left = if i < of_pixel { 0 } else { row[i - of_pixel] };
            let corner = if i < of_pixel { 0 } else { above[i - of_pixel] };
            let up = above[i];
            let guess = match *filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => u8::midpoint(left, up),
                4 => paeth(left, up, corner),
                _ => return None,
            };
            row[i] = row[i].wrapping_add(guess);
        }
        above.copy_from_slice(row);
        rgb.extend(row.chunks_exact(of_pixel).flat_map(|p| [p[0], p[1], p[2]]));
    }
    Some(Picture { width, height, rgb })
}

impl Picture {
    /// Makes one pixel of each square of `by` pixels.
    pub fn shrink(self, by: usize) -> Picture {
        let (width, height) = (self.width / by.max(1), self.height / by.max(1));
        if by <= 1 || width == 0 || height == 0 {
            return self;
        }
        let mut rgb = Vec::with_capacity(width * height * 3);
        let all = by * by;
        for y in 0..height {
            for x in 0..width {
                for c in 0..3 {
                    let sum: usize = (0..all)
                        .map(|i| {
                            let at = (y * by + i / by) * self.width + x * by + i % by;
                            usize::from(self.rgb[at * 3 + c])
                        })
                        .sum();
                    rgb.push((sum / all) as u8);
                }
            }
        }
        Picture { width, height, rgb }
    }

    /// Covers a rectangle, given by its left, top, right and bottom: whatever pixel it touches.
    pub fn cover(&mut self, (left, top, right, bottom): (f64, f64, f64, f64)) {
        // As a number out of its range becomes the nearest in it.
        let (left, right) = (left.floor() as usize, (right.ceil() as usize).min(self.width));
        let (top, bottom) = (top.floor() as usize, (bottom.ceil() as usize).min(self.height));
        for y in top..bottom {
            for x in left..right {
                let at = (y * self.width + x) * 3;
                self.rgb[at..at + 3].copy_from_slice(&COVER);
            }
        }
    }

    pub fn write(&self) -> std::io::Result<Vec<u8>> {
        let mut out = SIGNATURE.to_vec();
        let mut chunk = |name: &[u8; 4], data: &[u8]| {
            let mut sum = flate2::Crc::new();
            sum.update(name);
            sum.update(data);
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(name);
            out.extend(data);
            out.extend(sum.sum().to_be_bytes());
        };
        let mut head = Vec::new();
        head.extend((self.width as u32).to_be_bytes());
        head.extend((self.height as u32).to_be_bytes());
        head.extend([8, 2, 0, 0, 0]);
        chunk(b"IHDR", &head);
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
        let mut above = vec![0; self.width * 3];
        for row in self.rgb.chunks_exact(self.width * 3) {
            // Each row as what changed from the one above it.
            let line: Vec<u8> = row.iter().zip(&above).map(|(a, b)| a.wrapping_sub(*b)).collect();
            packed.write_all(&[2])?;
            packed.write_all(&line)?;
            above.copy_from_slice(row);
        }
        chunk(b"IDAT", &packed.finish()?);
        chunk(b"IEND", &[]);
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
