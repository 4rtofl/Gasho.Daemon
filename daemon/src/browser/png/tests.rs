// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn picture(width: usize, height: usize) -> Picture {
    let rgb = (0..width * height * 3).map(|i| (i * 7 % 251) as u8).collect();
    Picture { width, height, rgb }
}

#[test]
fn a_picture_that_was_written_is_read_as_it_was() {
    let p = picture(5, 4);
    let again = read(&p.write().unwrap()).unwrap();
    assert_eq!((again.width, again.height, again.rgb), (5, 4, p.rgb.clone()));
    let mut bytes = p.write().unwrap();
    bytes.truncate(60);
    assert!(read(&bytes).is_none());
    assert!(read(b"GIF89a").is_none());
}

// Each way that a PNG writes a row, of two pixels with an alpha.
#[test]
fn every_kind_of_row_is_read() {
    let rows: [(u8, [u8; 8]); 5] = [
        (0, [10, 20, 30, 255, 40, 50, 60, 255]),
        (1, [10, 20, 30, 255, 30, 30, 30, 0]),
        (2, [0, 0, 0, 0, 0, 0, 0, 0]),
        (3, [5, 10, 15, 128, 15, 15, 15, 0]),
        (4, [0, 0, 0, 0, 0, 0, 0, 0]),
    ];
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
    for (filter, row) in rows {
        packed.write_all(&[filter]).unwrap();
        packed.write_all(&row).unwrap();
    }
    let packed = packed.finish().unwrap();
    let mut png = SIGNATURE.to_vec();
    let mut head = [0, 0, 0, 2, 0, 0, 0, 5].to_vec();
    head.extend([8, 6, 0, 0, 0]);
    for (name, data) in [(b"IHDR", &head), (b"IDAT", &packed), (b"IEND", &Vec::new())] {
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(name);
        png.extend(data);
        png.extend([0; 4]);
    }
    let p = read(&png).unwrap();
    assert_eq!((p.width, p.height), (2, 5));
    for row in p.rgb.chunks(6) {
        assert_eq!(row, [10, 20, 30, 40, 50, 60]);
    }
}

#[test]
fn what_is_covered_has_nothing_left_of_it() {
    let mut p = picture(8, 8).shrink(2);
    assert_eq!((p.width, p.height, p.rgb.len()), (4, 4, 48));
    let before = p.rgb.clone();
    // Out of the picture on two sides, and part of a pixel on another.
    p.cover((-3.0, 1.0, 1.2, 99.0));
    for y in 0..4 {
        for x in 0..4 {
            let at = (y * 4 + x) * 3;
            let covered = x < 2 && y >= 1;
            let want = if covered { &COVER[..] } else { &before[at..at + 3] };
            assert_eq!(&p.rgb[at..at + 3], want, "{x},{y}");
        }
    }
    p.cover((9.0, 0.0, 12.0, 4.0));
}
