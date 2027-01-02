// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Mock Senjus (4rtofl/Gasho.Daemon#246): with the mock agents on, gasho-daemon runs three of them in its own process,
// to try the screens of the Beta feature senju on a stage without a desktop (4rtofl/Gasho.Epic#782). Each is a device
// of the Gasho server as a real gasho-senju is (Gasho.Hub's docs/senju.md): it is registered with a code (POST
// /api/pair, kind "senju"), connects to /ws/senju, says hello and its status, and answers the screen.request the Gasho
// server passes on. So the Gasho server lists them, keeps their policies (senju.policy.set), checks every call
// against the person's leave, and tells gasho-daemon of them (senju): nothing of gasho-daemon nor of the Gasho server
// changes for them.
//
// - MOCKS: one that can be used, one whose stop switch is on, one that waits for the person. Their states do not
//   change; their policies are the person's, set in Gasho
// - The one that can be used draws a desktop of its own (a window with a field and a button, and the pointer) and
//   answers every command, after the operations with a new screenshot: a click moves the pointer and presses the
//   button, typing fills the field. Nothing reaches a real screen
// - The codes: `gasho-hub pair`, run by the mock (registration_code), only for a Gasho server on this machine. Their
//   ids and tokens are kept in senju.json in the mocks' folder; a Senju taken away (4001) is registered again
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use gasho_protocol::{
    HubToSenju, Int, ScreenCommand, ScreenImage, ScreenRefusal, ScreenRefusalKind, ScreenResult, SenjuPlatform,
    SenjuScreen, SenjuToHub,
};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message;

use crate::log;
use crate::util::{aside, filed, shown};

/// What a mock Senju is like: its name (its device's, which the scenarios name), its desktop, and its state.
pub struct Mock {
    pub name: &'static str,
    platform: SenjuPlatform,
    stopped: bool,
    needs_human: Option<&'static str>,
}

/// The name of the mock Senju that can be used.
pub const READY: &str = "モックの Senju（つながっている）";
/// The name of the one whose stop switch is on.
pub const STOPPED: &str = "モックの Senju（止まっている）";
/// The name of the one that waits for the person.
pub const NEEDS_HUMAN: &str = "モックの Senju（人の操作が要る）";

/// What the one that waits for the person says it waits for.
pub const NEEDS_HUMAN_TEXT: &str = "ロック画面が出ています。その機械でロックを解いてください（モック）。";

pub const MOCKS: [Mock; 3] = [
    Mock {
        name: READY,
        platform: SenjuPlatform::X11,
        stopped: false,
        needs_human: None,
    },
    Mock {
        name: STOPPED,
        platform: SenjuPlatform::Macos,
        stopped: true,
        needs_human: None,
    },
    Mock {
        name: NEEDS_HUMAN,
        platform: SenjuPlatform::Windows,
        stopped: false,
        needs_human: Some(NEEDS_HUMAN_TEXT),
    },
];

/// The version the mocks say in hello.
pub const VERSION: &str = "0.1.0";

/// The size of the mocks' one screen, and its id.
pub const WIDTH: i64 = 1280;
pub const HEIGHT: i64 = 800;
pub const SCREEN: &str = "main";

/// The file of the mocks' registrations, in the mocks' folder.
const FILE: &str = "senju.json";

/// Where `gasho-hub` is found, besides its place next to gasho-daemon's (registration_code).
pub const HUB_ENV: &str = "GASHO_MOCK_SENJU_HUB";

/// How long to wait before connecting again: at first, at most, and after a 4003 (the Beta feature senju is off). After
/// a 4003 it is tried again every few seconds, not at a real gasho-senju's longer waits: on a stage, the person turns
/// the Beta channel on in the settings, and the mocks are to be listed at once.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const MOST_WAIT: Duration = Duration::from_secs(30);
const OFF_WAIT: Duration = Duration::from_secs(3);

/// The file in the mocks' folder that says why there are no mock Senjus (none could be started or registered): the
/// mock agents say so when their session has no screen tools (screen::no_tools_text).
pub const MISSING_FILE: &str = "senju-missing.txt";

fn missing(home: &Path, why: Option<&str>) {
    let file = home.join(MISSING_FILE);
    match why {
        Some(w) => {
            let _ = std::fs::write(&file, w);
        }
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// Why there are no mock Senjus, as the mocks' folder `home` says.
pub fn missing_reason(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join(MISSING_FILE))
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// The close codes of /ws/senju (Gasho.Hub's docs/senju.md).
const TAKEN_AWAY: u16 = 4001;
const REPLACED: u16 = 4002;
const SENJU_OFF: u16 = 4003;

/// A mock's registration, as senju.json keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registered {
    name: String,
    device_id: String,
    token: String,
}

fn load(home: &Path) -> Vec<Registered> {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(home: &Path, all: &[Registered]) {
    let file = home.join(FILE);
    if let Err(e) = std::fs::write(&file, serde_json::to_vec_pretty(all).unwrap_or_default()) {
        log!("mock senju: could not write {}: {e}", file.display());
    }
}

/// The registrations are read and written by the three at once.
static FILE_LOCK: Mutex<()> = Mutex::new(());

fn registered(home: &Path, name: &str) -> Option<Registered> {
    let _l = FILE_LOCK.lock().unwrap();
    load(home).into_iter().find(|r| r.name == name)
}

fn keep(home: &Path, r: Option<Registered>, name: &str) {
    let _l = FILE_LOCK.lock().unwrap();
    let mut all: Vec<Registered> = load(home).into_iter().filter(|x| x.name != name).collect();
    all.extend(r);
    save(home, &all);
}

/// Whether `server` is on this machine: only such a Gasho server's `gasho-hub pair` can be run here.
pub fn on_this_machine(server: &str) -> bool {
    let Ok(origin) = crate::config::origin(server) else {
        return false;
    };
    let host = origin.split_once("://").map_or(origin.as_str(), |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// The program `gasho-hub`: HUB_ENV, else hub/gasho-hub next to the folder of this gasho-daemon (as the stage puts
/// them: /opt/gasho/daemon/gasho-daemon and /opt/gasho/hub/gasho-hub).
pub fn hub_program(env: Option<&str>, exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = env.filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let beside = exe?.parent()?.parent()?.join("hub").join("gasho-hub");
    beside.is_file().then_some(beside)
}

/// The code of `gasho-hub pair`'s output ("registration code: …").
pub fn code_of(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|l| l.trim().strip_prefix("registration code:"))
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
}

/// A registration code of the Gasho server, from `gasho-hub pair` (which reads the Gasho server's GASHO_DB, given to
/// gasho-daemon by the stage); or why there is none, as a line of the log has it (`util::aside`).
fn registration_code(hub: &Path) -> Result<String, String> {
    let out = std::process::Command::new(hub)
        .arg("pair")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("could not run {}: {e}", hub.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    code_of(&text).ok_or_else(|| {
        let said = String::from_utf8_lossy(&out.stderr);
        let code = match out.status.code() {
            Some(code) => format!(" (exit code {code})"),
            None => " (no exit code)".into(),
        };
        format!(
            "{} pair gave no code: {}{}",
            hub.display(),
            aside(said.trim()),
            filed(code)
        )
    })
}

/// Registers the mock `name` with the Gasho server at `server` (POST /api/pair, kind senju).
fn register(server: &str, hub: &Path, name: &str) -> Result<Registered, String> {
    let code = registration_code(hub)?;
    let base = crate::config::origin(server)?;
    let body = gasho_protocol::PairRequest {
        code,
        kind: gasho_protocol::DeviceKind::Senju,
        name: name.to_string(),
    };
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent();
    let mut res = agent
        .post(&format!("{base}/api/pair"))
        .header("content-type", "application/json")
        .send(serde_json::to_string(&body).map_err(|e| e.to_string())?)
        .map_err(|e| format!("fetch failed: {e}"))?;
    let status = res.status();
    let text = res.body_mut().read_to_string().unwrap_or_default();
    match serde_json::from_str::<gasho_protocol::PairResponse>(&text) {
        Ok(gasho_protocol::PairResponse {
            device_id,
            token: Some(token),
            ..
        }) if status.is_success() => Ok(Registered {
            name: name.to_string(),
            device_id,
            token,
        }),
        _ => Err(format!("registration failed ({}): {}", status.as_u16(), aside(text))),
    }
}

/// /ws/senju of the Gasho server at `server`.
pub fn senju_url(server: &str) -> Result<String, String> {
    let ws = crate::config::daemon_url(server)?;
    Ok(ws.trim_end_matches("/ws/daemon").to_string() + "/ws/senju")
}

/// Starts the mock Senjus for the Gasho server at `server`, keeping their registrations in the mocks' folder `home`.
/// None is started for a Gasho server that is not on this machine, nor without `gasho-hub`: why, in the log.
pub fn start(home: PathBuf, server: String) {
    missing(&home, None);
    if !on_this_machine(&server) {
        log!("mock senju: none, as the Gasho server ({server}) is not on this machine");
        missing(
            &home,
            Some("Gasho サーバーがこの機械に無いので、仮の Senju を登録できません"),
        );
        return;
    }
    let exe = std::env::current_exe().ok();
    let Some(hub) = hub_program(std::env::var(HUB_ENV).ok().as_deref(), exe.as_deref()) else {
        log!("mock senju: none, as gasho-hub was not found (give it in {HUB_ENV})");
        missing(
            &home,
            Some("gasho-hub が見つからないので、仮の Senju を登録できません（GASHO_MOCK_SENJU_HUB で場所を渡せます）"),
        );
        return;
    };
    for mock in &MOCKS {
        let (home, server, hub) = (home.clone(), server.clone(), hub.clone());
        tokio::spawn(async move { run(mock, &home, &server, &hub).await });
    }
}

/// One mock, connected for as long as gasho-daemon runs.
async fn run(mock: &'static Mock, home: &Path, server: &str, hub: &Path) {
    let Ok(url) = senju_url(server) else {
        return;
    };
    let mut wait = FIRST_WAIT;
    let desk = Mutex::new(Desk::default());
    let mut off_said = false;
    loop {
        let r = match registered(home, mock.name) {
            Some(r) => r,
            None => {
                let (server, hub, name) = (server.to_string(), hub.to_path_buf(), mock.name);
                match tokio::task::spawn_blocking(move || register(&server, &hub, name)).await {
                    Ok(Ok(r)) => {
                        log!("mock senju: {} is registered as {}", mock.name, r.device_id);
                        keep(home, Some(r.clone()), mock.name);
                        r
                    }
                    Ok(Err(e)) => {
                        log!("mock senju: could not register {}: {e}", mock.name);
                        missing(
                            home,
                            Some(&format!(
                                "{}を Gasho サーバーに登録できませんでした：{}",
                                mock.name,
                                shown(&e)
                            )),
                        );
                        tokio::time::sleep(MOST_WAIT).await;
                        continue;
                    }
                    Err(_) => return,
                }
            }
        };
        let close = connect(mock, home, &r, &url, &desk, &mut wait).await;
        match close {
            Some(TAKEN_AWAY) => {
                log!("mock senju: {} was taken away; registering it again", mock.name);
                keep(home, None, mock.name);
            }
            Some(REPLACED) => return,
            Some(SENJU_OFF) => {
                if !off_said {
                    log!("mock senju: the Gasho server does not take Senjus now (4003: the Beta feature senju is off)");
                    off_said = true;
                }
                tokio::time::sleep(OFF_WAIT).await;
                continue;
            }
            _ => {}
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(MOST_WAIT);
    }
}

/// One connection: hello, then the status after welcome, then the answers to the commands. Its close code.
async fn connect(
    mock: &Mock,
    home: &Path,
    r: &Registered,
    url: &str,
    desk: &Mutex<Desk>,
    wait: &mut Duration,
) -> Option<u16> {
    let (ws, _) = tokio_tungstenite::connect_async(url).await.ok()?;
    let (mut write, mut read) = ws.split();
    let hello = SenjuToHub::Hello {
        device_id: r.device_id.clone(),
        // A machine of its own: it is not on the one gasho-daemon runs on.
        host: None,
        platform: mock.platform,
        senju_version: VERSION.to_string(),
        token: r.token.clone(),
    };
    let text = |m: &SenjuToHub| Message::text(serde_json::to_string(m).expect("a message is JSON"));
    write.send(text(&hello)).await.ok()?;
    while let Some(frame) = read.next().await {
        match frame {
            Ok(Message::Text(t)) => match serde_json::from_str::<HubToSenju>(&t) {
                Ok(HubToSenju::Welcome) => {
                    *wait = FIRST_WAIT;
                    log!("mock senju: {} is connected", mock.name);
                    missing(home, None);
                    write.send(text(&status(mock))).await.ok()?;
                }
                Ok(HubToSenju::ScreenRequest {
                    request_id, command, ..
                }) => {
                    let result = answer(mock, desk, &command);
                    write
                        .send(text(&SenjuToHub::ScreenResult { request_id, result }))
                        .await
                        .ok()?;
                }
                _ => {}
            },
            Ok(Message::Close(f)) => return f.map(|f| u16::from(f.code)),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

fn status(mock: &Mock) -> SenjuToHub {
    SenjuToHub::Status {
        can_read_logs: None,
        commands: None,
        needs_human: mock.needs_human.map(String::from),
        screens: vec![SenjuScreen {
            height: Int(HEIGHT),
            id: SCREEN.into(),
            name: Some("モックの画面".into()),
            primary: Some(true),
            scale: None,
            width: Int(WIDTH),
        }],
        stopped: mock.stopped,
        update: None,
    }
}

fn refused(kind: ScreenRefusalKind, reason: impl Into<String>) -> ScreenResult {
    ScreenResult {
        refused: Some(ScreenRefusal {
            kind,
            reason: reason.into(),
        }),
        ..Default::default()
    }
}

/// What the mock's desktop shows: where the pointer is, whether the button was pressed, and how much was typed.
#[derive(Clone, Debug, PartialEq)]
pub struct Desk {
    pub pointer: (i64, i64),
    pub pressed: bool,
    pub typed: usize,
}

impl Default for Desk {
    fn default() -> Self {
        Desk {
            pointer: (WIDTH / 2, HEIGHT / 2),
            pressed: false,
            typed: 0,
        }
    }
}

/// The window, its field and its button, as the screenshots draw them: (left, top, right, bottom).
pub const WINDOW: (i64, i64, i64, i64) = (200, 120, 1080, 620);
const TITLE: i64 = 36;
pub const FIELD: (i64, i64, i64, i64) = (260, 240, 1020, 290);
pub const BUTTON: (i64, i64, i64, i64) = (860, 520, 1020, 570);

fn inside((l, t, r, b): (i64, i64, i64, i64), (x, y): (i64, i64)) -> bool {
    (l..r).contains(&x) && (t..b).contains(&y)
}

/// The answer of the mock to a command (as a gasho-senju would answer it, Gasho.Senju's docs): a state that refuses
/// everything refuses it as the Gasho server would have.
pub fn answer(mock: &Mock, desk: &Mutex<Desk>, c: &ScreenCommand) -> ScreenResult {
    if mock.stopped {
        return refused(ScreenRefusalKind::Stopped, "止めるスイッチが入っています（モック）。");
    }
    if let Some(h) = mock.needs_human {
        return refused(ScreenRefusalKind::NeedsHuman, h);
    }
    let screen_of = |s: &Option<String>| s.as_deref().is_none_or(|s| s == SCREEN);
    let on = |x: Int, y: Int| (0..WIDTH).contains(&x.0) && (0..HEIGHT).contains(&y.0);
    let outside = || {
        refused(
            ScreenRefusalKind::Failed,
            format!("座標が画面の外です。画面は {WIDTH}x{HEIGHT} 画素です（モック）。"),
        )
    };
    let mut d = desk.lock().unwrap();
    let (text, shoot) = match c {
        ScreenCommand::Screenshot { screen } => {
            if !screen_of(screen) {
                return no_screen();
            }
            return ScreenResult {
                image: Some(shot(&d)),
                ..Default::default()
            };
        }
        ScreenCommand::Zoom {
            screen,
            x,
            y,
            width,
            height,
        } => {
            if !screen_of(screen) {
                return no_screen();
            }
            if width.0 < 1 || height.0 < 1 || !on(*x, *y) || x.0 + width.0 > WIDTH || y.0 + height.0 > HEIGHT {
                return outside();
            }
            return ScreenResult {
                image: Some(zoom(&d, (x.0, y.0, width.0, height.0))),
                ..Default::default()
            };
        }
        ScreenCommand::Click {
            screen,
            x,
            y,
            count,
            screenshot,
            ..
        } => {
            if !screen_of(screen) {
                return no_screen();
            }
            if !on(*x, *y) {
                return outside();
            }
            d.pointer = (x.0, y.0);
            let n = count.map_or(1, |c| c.0.max(1));
            let mut said = format!("({}, {}) を {n} 回押しました（モック）。", x.0, y.0);
            if inside(BUTTON, d.pointer) {
                d.pressed = true;
                said.push_str("「送る」のボタンが押されました。");
            }
            (said, screenshot.unwrap_or(true))
        }
        ScreenCommand::TypeText { text, screenshot } => {
            d.typed += text.chars().count();
            (
                format!("「{text}」を打ちました（モック）。"),
                screenshot.unwrap_or(true),
            )
        }
        ScreenCommand::Key {
            keys,
            count,
            screenshot,
        } => {
            let n = count.map_or(1, |c| c.0.max(1));
            (
                format!("{keys} を {n} 回押しました（モック）。"),
                screenshot.unwrap_or(true),
            )
        }
        ScreenCommand::Scroll {
            screen,
            x,
            y,
            dx,
            dy,
            screenshot,
            ..
        } => {
            if !screen_of(screen) {
                return no_screen();
            }
            if !on(*x, *y) {
                return outside();
            }
            d.pointer = (x.0, y.0);
            (
                format!(
                    "({}, {}) で {}, {} スクロールしました（モック）。",
                    x.0, y.0, dx.0, dy.0
                ),
                screenshot.unwrap_or(true),
            )
        }
        ScreenCommand::Move {
            screen,
            x,
            y,
            screenshot,
        } => {
            if !screen_of(screen) {
                return no_screen();
            }
            if !on(*x, *y) {
                return outside();
            }
            d.pointer = (x.0, y.0);
            (
                format!("ポインターを ({}, {}) に動かしました（モック）。", x.0, y.0),
                screenshot.unwrap_or(true),
            )
        }
        ScreenCommand::Drag {
            screen,
            x,
            y,
            to_x,
            to_y,
            screenshot,
            ..
        } => {
            if !screen_of(screen) {
                return no_screen();
            }
            if !on(*x, *y) || !on(*to_x, *to_y) {
                return outside();
            }
            d.pointer = (to_x.0, to_y.0);
            (
                format!(
                    "({}, {}) から ({}, {}) へドラッグしました（モック）。",
                    x.0, y.0, to_x.0, to_y.0
                ),
                screenshot.unwrap_or(true),
            )
        }
        ScreenCommand::Unrecognized => {
            return refused(ScreenRefusalKind::Unsupported, "この命令は分かりません（モック）。");
        }
    };
    ScreenResult {
        image: shoot.then(|| shot(&d)),
        text: Some(text),
        refused: None,
    }
}

fn no_screen() -> ScreenResult {
    refused(
        ScreenRefusalKind::Failed,
        format!("その画面はありません。画面は {SCREEN} だけです（モック）。"),
    )
}

type Rgb = [u8; 3];

const DESKTOP: Rgb = [0x2f, 0x4f, 0x5f];
const BAR: Rgb = [0x1e, 0x1e, 0x24];
const PAPER: Rgb = [0xf4, 0xf4, 0xf2];
const TITLE_BAR: Rgb = [0x3b, 0x6e, 0xa5];
const EDGE: Rgb = [0x9a, 0x9a, 0x9a];
const WHITE: Rgb = [0xff, 0xff, 0xff];
const INK: Rgb = [0x33, 0x33, 0x33];
const BLUE: Rgb = [0x2a, 0x7d, 0xe1];
const GREEN: Rgb = [0x2e, 0x9e, 0x5b];
const BLACK: Rgb = [0, 0, 0];

/// The colour of the mock's desktop at (x, y).
fn pixel(d: &Desk, x: i64, y: i64) -> Rgb {
    let (px, py) = d.pointer;
    // The pointer: a black square in a white frame.
    if (px - 6..px + 7).contains(&x) && (py - 6..py + 7).contains(&y) {
        return if (px - 4..px + 5).contains(&x) && (py - 4..py + 5).contains(&y) {
            BLACK
        } else {
            WHITE
        };
    }
    if y >= HEIGHT - 40 {
        return BAR;
    }
    if !inside(WINDOW, (x, y)) {
        return DESKTOP;
    }
    if y < WINDOW.1 + TITLE {
        return TITLE_BAR;
    }
    let (fl, ft, fr, fb) = FIELD;
    if inside(FIELD, (x, y)) {
        if x == fl || x == fr - 1 || y == ft || y == fb - 1 {
            return EDGE;
        }
        // What was typed: a bar as long as it is.
        let written = (d.typed as i64 * 14).min(fr - fl - 24);
        if (fl + 12..fl + 12 + written).contains(&x) && (ft + 16..fb - 16).contains(&y) {
            return INK;
        }
        return WHITE;
    }
    if inside(BUTTON, (x, y)) {
        return if d.pressed { GREEN } else { BLUE };
    }
    PAPER
}

fn image_of(width: i64, height: i64, at: impl Fn(i64, i64) -> Rgb) -> ScreenImage {
    let png = png(width as u32, height as u32, |x, y| at(x as i64, y as i64));
    ScreenImage {
        data: base64::engine::general_purpose::STANDARD.encode(png),
        height: Int(height),
        mime: "image/png".into(),
        screen: Some(SCREEN.into()),
        width: Int(width),
    }
}

/// A screenshot of the mock's desktop.
pub fn shot(d: &Desk) -> ScreenImage {
    image_of(WIDTH, HEIGHT, |x, y| pixel(d, x, y))
}

/// Part of it (left, top, width, height), larger: as many times as fits in the screen's size, 4 at most.
pub fn zoom(d: &Desk, (l, t, w, h): (i64, i64, i64, i64)) -> ScreenImage {
    let times = (WIDTH / w).min(HEIGHT / h).clamp(1, 4);
    image_of(w * times, h * times, |x, y| pixel(d, l + x / times, t + y / times))
}

/// A PNG of 8-bit RGB.
pub fn png(width: u32, height: u32, at: impl Fn(u32, u32) -> Rgb) -> Vec<u8> {
    use std::io::Write;
    let mut raw = Vec::with_capacity((height * (width * 3 + 1)) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&at(x, y));
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&raw).expect("writes to memory");
    let data = z.finish().expect("writes to memory");
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], body: &[u8]| {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc.sum().to_be_bytes());
    };
    let mut head = Vec::new();
    head.extend_from_slice(&width.to_be_bytes());
    head.extend_from_slice(&height.to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests;
