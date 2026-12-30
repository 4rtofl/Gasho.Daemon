// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The lines gasho-plugin-host sends gasho-hub, none longer than it reads: gasho-hub ends gasho-plugin-host, and every
// hub part with it, at a longer one. An answer too large goes as an error; what answers nothing is dropped, and the log
// says its type and size.
use gasho_protocol::PluginHostToHub;

/// The most a line may be, in bytes, its "\n" among them: a little less than gasho-hub reads (8 MiB, MaxLine of its
/// go/internal/pluginhost).
pub const MAX_LINE: usize = (8 << 20) - (64 << 10);
/// What goes in place of an answer larger than that, for the person.
pub const ANSWER_TOO_LARGE: &str = "答えが大きすぎます（JSON にして 8MB まで）。";

/// The line for a message, or for the error that goes in its place; none when it is dropped. `say`: the log.
pub fn line_of(m: PluginHostToHub, mut say: impl FnMut(String)) -> Option<String> {
    let text = serde_json::to_string(&m).ok()?;
    let len = text.len() + 1;
    if len <= MAX_LINE {
        return Some(text + "\n");
    }
    // Its JSON starts with its type.
    let kind = text
        .strip_prefix(r#"{"type":""#)
        .and_then(|t| t.split('"').next())
        .unwrap_or("?");
    let instead = error_in_place_of(m);
    let what = if instead.is_some() {
        "an error goes instead"
    } else {
        "it is dropped"
    };
    say(format!(
        "a message ({kind}) of {len} bytes is too large for gasho-hub: {what}"
    ));
    Some(serde_json::to_string(&instead?).ok()? + "\n")
}

/// The same answer as an error; none for what answers nothing.
fn error_in_place_of(m: PluginHostToHub) -> Option<PluginHostToHub> {
    use PluginHostToHub as P;
    let error = Some(ANSWER_TOO_LARGE.to_string());
    match m {
        P::PluginResponse { request_id, .. } => Some(P::PluginResponse {
            error,
            request_id,
            result: None,
        }),
        P::PluginViewTree { request_id, .. } => Some(P::PluginViewTree {
            error,
            request_id,
            revision: None,
            tree: None,
        }),
        P::PluginViewResult { request_id, .. } => Some(P::PluginViewResult {
            error,
            request_id,
            screen: None,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
