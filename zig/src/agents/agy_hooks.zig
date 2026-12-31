// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What others need of agy_hooks.rs before it is ported: the words of the hook's command.

/// The words after the program in the command of agy's hook.
pub const HOOK_WORDS = [1][]const u8{"antigravity-hook"};
/// The word after HOOK_WORDS of the hook of a chat's folder (chat.rs): only the web is let through.
pub const CHAT_WORD = "chat";
