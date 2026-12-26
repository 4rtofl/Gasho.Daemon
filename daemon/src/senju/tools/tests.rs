// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_protocol::{Int, ScreenCommand, ScreenImage, ScreenRefusalKind, ScreenResult};
use serde_json::{Value, json};

use super::{NAMES, answer_of, call_daemon, command_of, list};
use crate::senju::refusal;

#[test]
fn the_tools_are_listed_by_their_names_with_short_descriptions() {
    let names: Vec<String> = list().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, NAMES.map(String::from));
    for t in list() {
        // Every session that has them carries them: a line each.
        let d = t["description"].as_str().unwrap();
        assert!(d.chars().count() <= 60, "{d}");
        assert_eq!(t["inputSchema"]["type"], json!("object"));
    }
    // Viewing, the list and wait change nothing.
    let read_only: Vec<&str> = list()
        .iter()
        .filter(|t| t["annotations"]["readOnlyHint"] == json!(true))
        .map(|t| t["name"].as_str().unwrap())
        .map(|n| NAMES.iter().copied().find(|x| *x == n).unwrap())
        .collect();
    assert_eq!(
        read_only,
        ["screen_screenshot", "screen_zoom", "screen_devices", "screen_wait"]
    );
}

#[test]
fn a_call_becomes_the_command_of_its_tool_and_names_its_senju() {
    let (device, c) = command_of("screen_click", &json!({ "device": "pc", "x": 10, "y": 20, "count": 2 })).unwrap();
    assert_eq!(device.as_deref(), Some("pc"));
    assert_eq!(
        c,
        ScreenCommand::Click {
            button: None,
            count: Some(Int(2)),
            modifiers: None,
            screen: None,
            screenshot: None,
            x: Int(10),
            y: Int(20),
        }
    );
    let (device, c) = command_of("screen_type_text", &json!({ "text": "こんにちは" })).unwrap();
    assert_eq!(device, None);
    assert!(matches!(c, ScreenCommand::TypeText { text, .. } if text == "こんにちは"));
    let (_, c) = command_of("screen_screenshot", &Value::Null).unwrap();
    assert_eq!(c, ScreenCommand::Screenshot { screen: None });
    let (_, c) = command_of("screen_drag", &json!({ "x": 1, "y": 2, "toX": 3, "toY": 4 })).unwrap();
    assert!(matches!(
        c,
        ScreenCommand::Drag {
            to_x: Int(3),
            to_y: Int(4),
            ..
        }
    ));

    // What is wrong is said: a field missing, one not known, a value of another kind, a tool that sends nothing.
    assert!(command_of("screen_click", &json!({ "x": 1 })).is_err());
    assert!(command_of("screen_click", &json!({ "x": 1, "y": 2, "z": 3 })).is_err());
    assert!(command_of("screen_key", &json!({ "keys": 1 })).is_err());
    assert!(command_of("screen_click", &json!({ "device": 1, "x": 1, "y": 2 })).is_err());
    assert!(command_of("screen_devices", &json!({})).is_err());
    assert!(command_of("screen_wait", &json!({})).is_err());
    assert!(command_of("click", &json!({ "x": 1, "y": 2 })).is_err());
    assert!(command_of("screen_click", &json!([1])).is_err());
}

#[test]
fn the_answer_has_the_image_and_says_what_its_pixels_are() {
    let image = |w, h| ScreenImage {
        data: "iVBOR".into(),
        height: Int(h),
        mime: "image/png".into(),
        screen: Some("0".into()),
        width: Int(w),
    };
    let shot = ScreenCommand::Screenshot { screen: None };
    let a = answer_of(
        &shot,
        "pc",
        &ScreenResult {
            image: Some(image(1440, 900)),
            text: Some("落ち着くまで 300 ms 待った".into()),
            refused: None,
        },
    );
    assert_eq!(a["isError"], json!(false));
    assert_eq!(
        a["content"][0],
        json!({ "type": "image", "data": "iVBOR", "mimeType": "image/png" })
    );
    let text = a["content"][1]["text"].as_str().unwrap();
    assert!(text.contains("1440x900"), "{text}");
    assert!(text.contains("画素のまま"), "{text}");
    assert!(text.contains("300 ms"), "{text}");

    // A zoom's image is not of the screen's pixels: how to turn them into the screen's is said.
    let zoom: ScreenCommand =
        serde_json::from_value(json!({ "type": "zoom", "x": 100, "y": 50, "width": 200, "height": 100 })).unwrap();
    let a = answer_of(
        &zoom,
        "pc",
        &ScreenResult {
            image: Some(image(800, 400)),
            text: None,
            refused: None,
        },
    );
    let text = a["content"][1]["text"].as_str().unwrap();
    assert!(text.contains("画面の画素ではない"), "{text}");
    assert!(text.contains("(100 + px×200/800, 50 + py×100/400)"), "{text}");

    // Refused: an error, with its reason.
    let a = answer_of(
        &shot,
        "pc",
        &ScreenResult {
            refused: Some(refusal(ScreenRefusalKind::Stopped, "止められています")),
            ..Default::default()
        },
    );
    assert_eq!(a["isError"], json!(true));
    assert_eq!(a["content"][0]["text"], json!("止められています"));
}

#[test]
fn outside_a_session_gasho_started_a_call_is_an_error_that_says_so() {
    let a = call_daemon(super::CALL_OP, "screen_screenshot", &json!({}), |_| None);
    assert_eq!(a["isError"], json!(true));
    assert!(
        a["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Gasho が起動したセッション")
    );
    // gasho-daemon does not answer.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("none.sock").to_string_lossy().into_owned();
    let a = call_daemon(super::CALL_OP, "screen_screenshot", &json!({}), |k| match k {
        super::KEY_ENV => Some("k".into()),
        _ => Some(socket.clone()),
    });
    assert_eq!(a["isError"], json!(true));
    assert!(
        a["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("gasho-daemon に届きませんでした")
    );
}

#[test]
fn a_call_goes_to_the_control_socket_with_the_sessions_key() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let served = std::thread::spawn(move || {
        let (c, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&c).read_line(&mut line).unwrap();
        let answer =
            json!({ "ok": true, "result": { "content": [{ "type": "text", "text": "ok" }], "isError": false } });
        (&c).write_all(format!("{answer}\n").as_bytes()).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    });
    let socket = path.to_string_lossy().into_owned();
    let a = call_daemon(
        super::CALL_OP,
        "screen_key",
        &json!({ "keys": "Return" }),
        |k| match k {
            super::KEY_ENV => Some("the-key".into()),
            _ => Some(socket.clone()),
        },
    );
    assert_eq!(a["content"][0]["text"], json!("ok"));
    assert_eq!(
        served.join().unwrap(),
        json!({ "op": "screen.call", "key": "the-key", "tool": "screen_key", "arguments": { "keys": "Return" } })
    );
}
