// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What is done to a tab with the mouse and the keys, in the DevTools Protocol's words. Each tab has a queue that is
// taken one after the other, so that everything reaches the page in the order it was sent, whoever sent it. While the
// page is slow, the moves of the mouse and the scrolls that wait in a row become one.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gasho_protocol::{BrowserInput, BrowserInputAction as Action, BrowserModifier as Modifier, MouseButton};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::cdp::Cdp;
use super::read::{Barred, Doc};

/// How long a page may take over one input before the next is sent after it all the same.
const WAIT: Duration = Duration::from_secs(1);

/// What goes through a tab's queue.
#[derive(Debug)]
pub enum Step {
    Input(BrowserInput),
    /// Lets go of the buttons that are down: whoever held them can no more.
    Release,
    /// Told once all that was before it has reached the page.
    Reached(oneshot::Sender<()>),
    Type(Box<Typing>),
}

/// What an agent types, or presses in one place. The keys go wherever the focus is, and a press to whatever is under the
/// mouse, and a page may change either as each input comes: to a frame that the agent may not see, too. So such frames
/// are kept from having them meanwhile (Doc::bar), and before each input it is looked at anew where it goes. What is
/// left is a frame that takes the focus by itself, or one that the page lets have them again, in the moment between that
/// look and the input.
pub struct Typing {
    pub doc: Doc,
    pub inputs: Vec<BrowserInput>,
    pub goes_on: Arc<AtomicBool>,
    pub done: oneshot::Sender<Typed>,
}

/// How far the typing came.
pub struct Typed {
    /// How many of the inputs were sent.
    pub sent: usize,
    /// It ended as such a frame had the focus, or was under the mouse.
    pub shut: bool,
}

impl std::fmt::Debug for Typing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typing")
    }
}

impl Typing {
    async fn go(self, cdp: &Cdp, session: &str, hand: &mut Hand) {
        let (mut barred, mut typed) = (Barred::default(), Typed { sent: 0, shut: false });
        for mut i in self.inputs {
            let at = match i {
                BrowserInput::Mouse { x, y, .. } => Some((x, y)),
                _ => None,
            };
            let open = self.doc.bar(&mut barred, at).await;
            // A button that is down is let go of whatever comes: out of the page, if not where it was pressed.
            let lets_go = matches!(&i, BrowserInput::Mouse { action, .. } if *action == Action::Up);
            let stops = open != Ok(true) || (!lets_go && !self.goes_on.load(Ordering::Relaxed));
            if stops {
                typed.shut = open == Ok(false);
                if !lets_go {
                    break;
                }
                if let BrowserInput::Mouse { x, y, .. } = &mut i {
                    (*x, *y) = (-1.0, -1.0);
                }
            }
            for (method, params) in hand.commands(i) {
                let _ = cdp.call_within(WAIT, Some(session), method, params).await;
            }
            if stops {
                break;
            }
            typed.sent += 1;
        }
        self.doc.unbar(barred).await;
        let _ = self.done.send(typed);
    }
}

/// The queue of the tab whose session is `session`. It ends when the sender is dropped.
pub fn queue(cdp: Arc<Cdp>, session: String) -> mpsc::UnboundedSender<Step> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut hand = Hand::default();
        let mut waiting = VecDeque::new();
        loop {
            if waiting.is_empty() {
                match rx.recv().await {
                    Some(i) => waiting.push_back(i),
                    None => return,
                }
            }
            while let Ok(i) = rx.try_recv() {
                add(&mut waiting, i);
            }
            let commands = match waiting.pop_front() {
                None => continue,
                Some(Step::Input(i)) => hand.commands(i),
                Some(Step::Release) => hand.release(),
                Some(Step::Reached(tell)) => {
                    let _ = tell.send(());
                    continue;
                }
                Some(Step::Type(t)) => {
                    t.go(&cdp, &session, &mut hand).await;
                    continue;
                }
            };
            for (method, params) in commands {
                let _ = cdp.call_within(WAIT, Some(&session), method, params).await;
            }
        }
    });
    tx
}

/// Puts `new` at the end of the queue, as one with a move or a scroll that already waits there.
fn add(waiting: &mut VecDeque<Step>, new: Step) {
    use BrowserInput as I;
    if let (Some(Step::Input(last)), Step::Input(new)) = (waiting.back_mut(), &new) {
        match (&mut *last, new) {
            (
                I::Mouse {
                    action: Action::Move, ..
                },
                I::Mouse {
                    action: Action::Move, ..
                },
            ) => {
                *last = new.clone();
                return;
            }
            (
                I::Wheel {
                    dx,
                    dy,
                    modifiers,
                    x,
                    y,
                },
                I::Wheel {
                    dx: more_x,
                    dy: more_y,
                    modifiers: held,
                    x: at_x,
                    y: at_y,
                },
            ) if modifiers == held => {
                *dx += more_x;
                *dy += more_y;
                (*x, *y) = (*at_x, *at_y);
                return;
            }
            _ => {}
        }
    }
    waiting.push_back(new);
}

/// The bits of the modifiers, as the protocol has them.
fn bits(held: Option<&[Modifier]>) -> u8 {
    held.unwrap_or_default().iter().fold(0, |b, m| {
        b | match m {
            Modifier::Alt => 1,
            Modifier::Ctrl => 2,
            Modifier::Meta => 4,
            Modifier::Shift => 8,
            Modifier::Unrecognized => 0,
        }
    })
}

/// The buttons that are down, which each event of the mouse tells.
#[derive(Default)]
struct Hand {
    down: u8,
    /// Where the mouse is.
    at: (f64, f64),
}

type Command = (&'static str, Value);

impl Hand {
    fn release(&mut self) -> Vec<Command> {
        [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
            .into_iter()
            .zip([1, 2, 4])
            .filter(|(_, bit)| self.down & bit != 0)
            .collect::<Vec<_>>()
            .into_iter()
            .flat_map(|(button, _)| self.mouse(Action::Up, Some(button), 1, 0, self.at))
            .collect()
    }

    fn commands(&mut self, input: BrowserInput) -> Vec<Command> {
        match input {
            BrowserInput::Mouse {
                action,
                button,
                clicks,
                modifiers,
                x,
                y,
            } => self.mouse(
                action,
                button,
                clicks.map_or(1, |c| c.0),
                bits(modifiers.as_deref()),
                (x, y),
            ),
            BrowserInput::Wheel {
                dx,
                dy,
                modifiers,
                x,
                y,
            } => vec![(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "buttons": self.down,
                    "modifiers": bits(modifiers.as_deref()) }),
            )],
            BrowserInput::Key {
                action,
                code,
                key,
                modifiers,
                repeat,
                text,
            } => {
                let held = bits(modifiers.as_deref());
                match action {
                    Action::Down => key_down(&key, &code, text.as_deref(), repeat == Some(true), held),
                    Action::Up => vec![("Input.dispatchKeyEvent", key_event("keyUp", &key, &code, held))],
                    _ => Vec::new(),
                }
            }
            BrowserInput::Text { text } => vec![("Input.insertText", json!({ "text": text }))],
            BrowserInput::Compose {
                selection_end,
                selection_start,
                text,
            } => vec![(
                "Input.imeSetComposition",
                json!({ "text": text, "selectionStart": selection_start.0, "selectionEnd": selection_end.0 }),
            )],
            BrowserInput::Unrecognized => Vec::new(),
        }
    }

    fn mouse(
        &mut self,
        action: Action,
        button: Option<MouseButton>,
        clicks: i64,
        held: u8,
        (x, y): (f64, f64),
    ) -> Vec<Command> {
        self.at = (x, y);
        let (name, bit) = match button {
            Some(MouseButton::Right) => ("right", 2),
            Some(MouseButton::Middle) => ("middle", 4),
            _ => ("left", 1),
        };
        // The one a drag is made with.
        let dragging = [("left", 1), ("right", 2), ("middle", 4)]
            .into_iter()
            .find(|(_, b)| self.down & b != 0)
            .map_or("none", |(n, _)| n);
        let clicks = clicks.clamp(1, 3);
        let (kind, name, clicks, x, y) = match action {
            Action::Down => {
                self.down |= bit;
                ("mousePressed", name, clicks, x, y)
            }
            Action::Up => {
                self.down &= !bit;
                ("mouseReleased", name, clicks, x, y)
            }
            Action::Move => ("mouseMoved", dragging, 0, x, y),
            // Out of the page: what is under the mouse is told that it left.
            Action::Leave => ("mouseMoved", dragging, 0, -1.0, -1.0),
            Action::Unrecognized => return Vec::new(),
        };
        vec![(
            "Input.dispatchMouseEvent",
            json!({ "type": kind, "x": x, "y": y, "button": name, "buttons": self.down, "clickCount": clicks,
                "modifiers": held, "pointerType": "mouse" }),
        )]
    }
}

fn key_event(kind: &str, key: &str, code: &str, held: u8) -> Value {
    let vk = key_code(key, code);
    let location = match code {
        c if c.starts_with("Numpad") => 3,
        c if c.ends_with("Left") && !c.starts_with("Arrow") && !c.starts_with("Bracket") => 1,
        c if c.ends_with("Right") && !c.starts_with("Arrow") && !c.starts_with("Bracket") => 2,
        _ => 0,
    };
    // Without nativeVirtualKeyCode: with it, what the page leaves goes on to Chromium's own shortcuts, and Ctrl+W ends it.
    json!({ "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": held,
        "location": location, "isKeypad": location == 3 })
}

fn key_down(key: &str, code: &str, text: Option<&str>, repeat: bool, held: u8) -> Vec<Command> {
    let shortcut = held & (2 | 4) != 0;
    let text = match key {
        // A form is sent, and a line broken, by a carriage return.
        "Enter" if !shortcut => "\r",
        _ => text.unwrap_or_default(),
    };
    // One key's text holds three UTF-16 units at most; more goes as text.
    let of_key = text.encode_utf16().count() <= 3;
    let mut e = key_event(
        if text.is_empty() || !of_key {
            "rawKeyDown"
        } else {
            "keyDown"
        },
        key,
        code,
        held,
    );
    e["autoRepeat"] = repeat.into();
    if !text.is_empty() && of_key {
        e["text"] = text.into();
    }
    if let Some(c) = editing(key, held, cfg!(target_os = "macos")) {
        e["commands"] = json!([c]);
    }
    let mut out = vec![("Input.dispatchKeyEvent", e)];
    if !of_key {
        out.push(("Input.insertText", json!({ "text": text })));
    }
    out
}

/// The editing command of a shortcut that Chromium does not do by itself on the system it runs on, as the app may be on
/// another: a Mac's keys everywhere, and those with Ctrl on a Mac (`mac`). Chromium does one only where text is
/// edited; elsewhere the key does what it does without. Pasting is not one: the app sends what is pasted as text.
fn editing(key: &str, held: u8, mac: bool) -> Option<&'static str> {
    const ALT: u8 = 1;
    const CTRL: u8 = 2;
    const META: u8 = 4;
    let shift = held & 8 != 0;
    let with = held & !8;
    if with == META || (mac && with == CTRL) {
        match (key.to_ascii_lowercase().as_str(), shift) {
            ("a", false) => return Some("selectAll"),
            ("c", false) => return Some("copy"),
            ("x", false) => return Some("cut"),
            ("z", false) => return Some("undo"),
            ("z", true) | ("y", false) => return Some("redo"),
            _ => {}
        }
    }
    let (goes, selects) = match (with, key) {
        (META, "ArrowLeft") => ("moveToLeftEndOfLine", "moveToLeftEndOfLineAndModifySelection"),
        (META, "ArrowRight") => ("moveToRightEndOfLine", "moveToRightEndOfLineAndModifySelection"),
        (META, "ArrowUp") => (
            "moveToBeginningOfDocument",
            "moveToBeginningOfDocumentAndModifySelection",
        ),
        (META, "ArrowDown") => ("moveToEndOfDocument", "moveToEndOfDocumentAndModifySelection"),
        (META, "Backspace") => ("deleteToBeginningOfLine", "deleteToBeginningOfLine"),
        (META, "Delete") => ("deleteToEndOfLine", "deleteToEndOfLine"),
        (CTRL, "Home") if mac => (
            "moveToBeginningOfDocument",
            "moveToBeginningOfDocumentAndModifySelection",
        ),
        (CTRL, "End") if mac => ("moveToEndOfDocument", "moveToEndOfDocumentAndModifySelection"),
        (ALT | CTRL, _) if with == ALT || mac => match key {
            "ArrowLeft" => ("moveWordLeft", "moveWordLeftAndModifySelection"),
            "ArrowRight" => ("moveWordRight", "moveWordRightAndModifySelection"),
            "Backspace" => ("deleteWordBackward", "deleteWordBackward"),
            "Delete" => ("deleteWordForward", "deleteWordForward"),
            _ => return None,
        },
        _ => return None,
    };
    Some(if shift { selects } else { goes })
}

/// The Windows virtual key code of a key: KeyboardEvent.keyCode, which pages still read.
fn key_code(key: &str, code: &str) -> u32 {
    let named = match key {
        "Backspace" => 8,
        "Tab" => 9,
        "Clear" => 12,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "Convert" => 28,
        "NonConvert" => 29,
        " " => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "PrintScreen" => 44,
        "Insert" => 45,
        "Delete" => 46,
        "Meta" if code == "MetaRight" => 92,
        "Meta" => 91,
        "ContextMenu" => 93,
        "NumLock" => 144,
        "ScrollLock" => 145,
        _ => 0,
    };
    if named != 0 {
        return named;
    }
    if let Some(n) = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        return 111 + n;
    }
    // By its place on the keyboard: a letter is the same key with Shift and in another layout's script.
    if let Some(c) = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
        .and_then(|c| c.bytes().next())
    {
        return u32::from(c);
    }
    match code {
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        "IntlBackslash" | "IntlRo" => 226,
        "NumpadMultiply" => 106,
        "NumpadAdd" => 107,
        "NumpadSubtract" => 109,
        "NumpadDecimal" => 110,
        "NumpadDivide" => 111,
        c => match c.strip_prefix("Numpad").and_then(|n| n.parse::<u32>().ok()) {
            Some(n) if n <= 9 => 96 + n,
            _ => 0,
        },
    }
}

#[cfg(test)]
mod tests;
