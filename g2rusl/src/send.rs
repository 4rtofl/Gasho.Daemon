// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a card may not send, whatever its text or the person's values make of it.

/// Why `text` is not to be sent from a card, or None. gasho-daemon runs an input that starts with "!" in the shell, and
/// a card is an agent's: it is to reach no command. `check` finds what it can (D21), but what is sent may be made of
/// what the person writes, so an app asks this right before it sends.
pub fn refused_send(text: &str) -> Option<&'static str> {
    text.trim_start()
        .starts_with('!')
        .then_some("「!」で始まる文は、シェルのコマンドとして実行されるので、カードからは送れません。")
}
