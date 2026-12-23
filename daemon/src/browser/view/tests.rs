// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

// 4rtofl/Gasho.Daemon#429, 3: late acknowledgements
#[test]
fn late_acks_thin_the_pictures_and_the_newest_always_goes() {
    let mut v = View::new(Size::new(800, 600, 1.0));
    let mut sent = Vec::new();
    let mut offer = |v: &mut View, n: u64| {
        if v.wants(n) {
            v.takes(n);
            v.next();
            sent.push(n);
        }
    };
    for n in 1..=10 {
        offer(&mut v, n);
    }
    v.acked(1);
    offer(&mut v, 10);
    // Nothing new: nothing is sent.
    v.acked(4);
    offer(&mut v, 10);
    // Asked for again, though it did not change.
    v.again();
    offer(&mut v, 10);
    offer(&mut v, 10);
    v.shown = false;
    offer(&mut v, 11);
    assert_eq!(sent, [1, 2, 3, 10, 10]);
}

#[test]
fn sizes_are_held_in_their_bounds() {
    assert_eq!(Size::new(1, 99999, 9.0), Size::new(100, 4096, 4.0));
    assert_eq!(Size::new(800, 600, f64::NAN).scale, 1.0);
}

#[test]
fn a_jpeg_tells_its_size() {
    use base64::Engine;
    let mut b = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 9, 9, 0xff, 0xc4, 0, 3, 1];
    b.extend([0xff, 0xc0, 0, 17, 8, 2, 88, 3, 32]);
    b.extend([0; 30]);
    let text = base64::engine::general_purpose::STANDARD.encode(&b);
    assert_eq!(jpeg_size(&text), Some((800, 600)));
    assert_eq!(jpeg_size("AAAA"), None);
    assert_eq!(jpeg_size(""), None);
}
