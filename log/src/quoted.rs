// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

/// The reason of a panic without the text that could not be cut where it was asked to: std quotes it, and it may be a
/// conversation's.
///
/// `install_panic_hook` leaves it out itself. This is for a program that writes the line of a panic in another way, as
/// where there are no files. It knows nothing of secrets: hide them (`Redactor`) in what it gives.
pub fn without_quoted(reason: &str) -> &str {
    let of_a_text = ["byte index ", "start byte index ", "end byte index ", "begin "];
    if !of_a_text.iter().any(|s| reason.starts_with(s)) {
        return reason;
    }
    let quoted = [" of `", " when slicing `"].iter().filter_map(|s| reason.find(s));
    &reason[..quoted.min().unwrap_or(reason.len())]
}
