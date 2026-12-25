// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Why a plugin does not run, as the hosts keep it.

/// The most of an error in plugin.status, in characters: gasho-hub keeps no more. plugin.status is of every plugin: the
/// error of one is not to make it too large to send.
pub const MAX_ERROR: usize = 2000;

/// An error as plugin.status and the log have it: MAX_ERROR characters at most.
pub fn cut(error: &str) -> &str {
    error.char_indices().nth(MAX_ERROR).map_or(error, |(i, _)| &error[..i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_cut_only_when_it_is_long() {
        assert_eq!(cut(""), "");
        assert_eq!(cut("offline"), "offline");
        let most = "長".repeat(MAX_ERROR);
        assert_eq!(cut(&most), most);
        assert_eq!(cut(&format!("{most}い")), most);
    }
}
