// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What an agent sees of a page: its accessibility tree in lines (outline.rs), its picture, and the place of an element.
// The person's leave (leave.rs) is held against each frame's own site as Chromium has it: a frame of a site that the
// agent may not see is told by its site alone, is covered in the picture, and nothing in it is found. So is every
// frame in a process of its own, whatever its site: what is in it is not known here.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use serde_json::{Value, json};

use super::address;
use super::cdp::Cdp;
use super::leave::Allowed;
use super::outline::Node;
use super::page::WORLD;
use super::png;

/// How long one question to the page may take.
const WAIT: Duration = Duration::from_secs(5);
const PICTURE_WAIT: Duration = Duration::from_secs(20);
/// How often a page that changes while it is looked at is looked at anew.
const TRIES: usize = 4;

/// What the page's elements are held by while a tool works with them.
const GROUP: &str = "gasho-agent";

const MOVING: &str = "ページが移り変わっている途中で、読めませんでした。少し待ってから、もう一度呼びます。";
/// How DOM.getFrameOwner says that a frame is not in the page.
const ELSEWHERE: &[&str] = &["was not found", "does not belong to the target"];
const SHUT: &str = "そこは、利用者が許していない別のサイトの枠（iframe）の中か、読めない枠の中なので、操作できません。中を使うには、そのサイトを browser_open で開きます。";

/// The document of a tab, and what its agent may see of it.
#[derive(Clone)]
pub struct Doc {
    pub cdp: Arc<Cdp>,
    pub session: String,
    /// The world of page.js in it: another document has another.
    pub main: i64,
    pub allowed: Allowed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub id: String,
    /// The document in it.
    pub loader: String,
    pub site: Option<String>,
    /// The agent may see what is in it.
    pub open: bool,
    /// The element that holds it, in the document around it; None for the outermost.
    pub owner: Option<i64>,
}

/// Left, top, right and bottom, from the viewport's corner.
pub type Edges = (f64, f64, f64, f64);

/// Why something cannot be operated.
#[derive(Debug, PartialEq)]
pub enum Miss {
    /// It is not there any more: the page is to be read again.
    Stale,
    No(String),
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

impl Doc {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.cdp.call_within(WAIT, Some(&self.session), method, params).await
    }

    /// The value of an expression in a world of the page.
    pub async fn evaluate(&self, world: i64, expression: &str) -> Result<Value, String> {
        let params =
            json!({ "expression": expression, "contextId": world, "returnByValue": true, "awaitPromise": true });
        let mut r = self.call("Runtime.evaluate", params).await?;
        match r.get("exceptionDetails") {
            Some(_) => Err("ページを読めませんでした。".into()),
            None => Ok(r["result"]["value"].take()),
        }
    }

    /// What a function of page.js gives for an object: `function` has it as `this`.
    pub async fn ask(&self, object: &str, function: &str, arguments: Value) -> Result<Value, String> {
        let params = json!({ "objectId": object, "functionDeclaration": function, "arguments": arguments,
            "returnByValue": true });
        let mut r = self.call("Runtime.callFunctionOn", params).await?;
        match r.get("exceptionDetails") {
            Some(_) => Err("ページを読めませんでした。".into()),
            None => Ok(r["result"]["value"].take()),
        }
    }

    /// The world of page.js in a frame.
    pub async fn world(&self, frame: &str) -> Result<i64, String> {
        let r = self
            .call(
                "Page.createIsolatedWorld",
                json!({ "frameId": frame, "worldName": WORLD }),
            )
            .await?;
        r["executionContextId"].as_i64().ok_or_else(|| MOVING.into())
    }

    /// Whose a document is. One without an address of its own (about:blank, srcdoc) is of who made it, which only the
    /// document itself tells.
    async fn site_of(&self, frame: &Value) -> Option<String> {
        if let Some(s) = frame["securityOrigin"].as_str().and_then(address::site) {
            return Some(s);
        }
        if !frame["url"].as_str()?.starts_with("about:") {
            return None;
        }
        let world = self.world(frame["id"].as_str()?).await.ok()?;
        let origin = self.evaluate(world, "self.origin").await.ok()?;
        address::site(origin.as_str()?)
    }

    /// The frames of the page, the outermost first. Those inside one that is not open are left out.
    pub async fn frames(&self) -> Result<Vec<Frame>, String> {
        let mut tree = self.call("Page.getFrameTree", json!({})).await?;
        let mut waiting = vec![(tree["frameTree"].take(), false)];
        let mut out = Vec::new();
        while let Some((mut node, inner)) = waiting.pop() {
            let f = &node["frame"];
            let (Some(id), Some(loader)) = (text(&f["id"]), text(&f["loaderId"])) else {
                return Err(MOVING.into());
            };
            let site = self.site_of(f).await;
            let owner = if inner { Some(self.owner(&id).await?) } else { None };
            let open = site.as_deref().is_some_and(|s| self.allowed.has(s));
            if open && let Value::Array(children) = node["childFrames"].take() {
                waiting.extend(children.into_iter().map(|c| (c, true)));
            }
            out.push(Frame {
                id,
                loader,
                site,
                open,
                owner,
            });
        }
        // Those in processes of their own are in no tree but the list of all targets.
        let filter = json!([{ "type": "iframe" }, { "type": "fencedframe" }]);
        let all = self
            .cdp
            .call_within(WAIT, None, "Target.getTargets", json!({ "filter": filter }))
            .await?;
        for t in all["targetInfos"].as_array().into_iter().flatten() {
            let Some(id) = text(&t["targetId"]) else { continue };
            let ours = |p: &str| out.iter().any(|f| f.open && f.id == p);
            let parent = t["parentFrameId"].as_str();
            if parent.is_some_and(|p| !ours(p)) || out.iter().any(|f| f.id == id) {
                continue;
            }
            let owner = match self.owner(&id).await {
                // Without its parent, only the page can tell whether it is in it. While that is not known, there may be
                // a frame that nobody covers: the page is not looked at.
                Err(e) if parent.is_none() && ELSEWHERE.iter().any(|w| e.contains(w)) => continue,
                owner => Some(owner?),
            };
            out.push(Frame {
                loader: String::new(),
                site: t["url"].as_str().and_then(address::site),
                open: false,
                owner,
                id,
            });
        }
        Ok(out)
    }

    async fn owner(&self, frame: &str) -> Result<i64, String> {
        let r = self.call("DOM.getFrameOwner", json!({ "frameId": frame })).await?;
        r["backendNodeId"].as_i64().ok_or_else(|| MOVING.into())
    }

    /// Whose the page is, if anything is in it.
    pub async fn site(&self) -> Result<Option<String>, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        Ok(self.site_of(&tree["frameTree"]["frame"]).await)
    }

    /// The accessibility trees of the open frames, and those of the fields in them that are a password's.
    pub async fn trees(&self) -> Result<Trees, String> {
        for n in 0..TRIES {
            if n > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let Ok(frames) = self.frames().await else { continue };
            let open: Vec<&Frame> = frames.iter().filter(|f| f.open).collect();
            let read = join_all(open.iter().map(|f| self.tree(f))).await;
            let Ok(read) = read.into_iter().collect::<Result<Vec<_>, _>>() else {
                continue;
            };
            // It is what was looked at only if every document is still there.
            if self.frames().await.as_ref() != Ok(&frames) {
                continue;
            }
            let (mut nodes, mut secrets) = (HashMap::new(), HashSet::new());
            for (f, (tree, hidden)) in open.iter().zip(read) {
                nodes.insert(f.id.clone(), tree);
                secrets.extend(hidden);
            }
            return Ok(Trees { frames, nodes, secrets });
        }
        Err(MOVING.into())
    }

    async fn tree(&self, f: &Frame) -> Result<(Vec<Value>, Vec<i64>), String> {
        let mut r = self
            .call("Accessibility.getFullAXTree", json!({ "frameId": f.id }))
            .await?;
        let Value::Array(nodes) = r["nodes"].take() else {
            return Err(MOVING.into());
        };
        let fields = nodes
            .iter()
            .filter(|n| n["value"]["value"].as_str().is_some_and(|v| !v.is_empty()) && n["backendDOMNodeId"].is_i64());
        let fields: Vec<i64> = fields.filter_map(|n| n["backendDOMNodeId"].as_i64()).collect();
        if fields.is_empty() {
            return Ok((nodes, fields));
        }
        let world = self.world(&f.id).await?;
        let secret = join_all(fields.iter().map(|n| self.is_secret(*n, world))).await;
        let secrets = fields.iter().zip(secret).filter(|(_, s)| *s).map(|(n, _)| *n);
        let secrets = secrets.collect();
        Ok((nodes, secrets))
    }

    /// Whether a field is a password's; one that cannot be asked about is taken for one.
    async fn is_secret(&self, node: i64, world: i64) -> bool {
        let Ok(object) = self.resolve(node, world).await else {
            return true;
        };
        let told = self
            .ask(&object, "function () { return gasho.secret(this); }", json!([]))
            .await;
        self.release(&object);
        told != Ok(Value::Bool(false))
    }

    async fn resolve(&self, node: i64, world: i64) -> Result<String, String> {
        let params = json!({ "backendNodeId": node, "executionContextId": world, "objectGroup": GROUP });
        let r = self.call("DOM.resolveNode", params).await?;
        text(&r["object"]["objectId"]).ok_or_else(|| MOVING.into())
    }

    /// Lets go of every element that was found.
    pub fn forget(&self) {
        let params = json!({ "objectGroup": GROUP });
        self.cdp.tell(Some(&self.session), "Runtime.releaseObjectGroup", params);
    }

    fn release(&self, object: &str) {
        let params = json!({ "objectId": object });
        self.cdp.tell(Some(&self.session), "Runtime.releaseObject", params);
    }

    /// Where an element is drawn: each of its boxes.
    async fn boxes(&self, element: Value) -> Vec<Edges> {
        let r = self.call("DOM.getContentQuads", element).await.unwrap_or_default();
        let quads = r["quads"].as_array().into_iter().flatten();
        quads
            .filter_map(|q| {
                let n: Vec<f64> = q.as_array()?.iter().filter_map(Value::as_f64).collect();
                let of = |from: usize| n.iter().skip(from).step_by(2).copied();
                (n.len() == 8).then(|| {
                    (
                        of(0).fold(f64::INFINITY, f64::min),
                        of(1).fold(f64::INFINITY, f64::min),
                        of(0).fold(f64::NEG_INFINITY, f64::max),
                        of(1).fold(f64::NEG_INFINITY, f64::max),
                    )
                })
            })
            .collect()
    }

    /// The frames, and where those are that are not open.
    async fn shut(&self) -> Result<(Vec<Frame>, Vec<Edges>), String> {
        let frames = self.frames().await?;
        let boxes = self.boxes_of_shut(&frames).await;
        Ok((frames, boxes))
    }

    async fn boxes_of_shut(&self, frames: &[Frame]) -> Vec<Edges> {
        let owners = frames.iter().filter(|f| !f.open).filter_map(|f| f.owner);
        let boxes = join_all(owners.map(|n| self.boxes(json!({ "backendNodeId": n })))).await;
        boxes.into_iter().flatten().collect()
    }

    /// The page as it is drawn, a pixel for each of its coordinates: a PNG in base64, and its size.
    pub async fn picture(&self, width: i64) -> Result<(String, usize, usize), String> {
        for _ in 0..TRIES {
            let Ok((before, mut covers)) = self.shut().await else {
                continue;
            };
            if !before[0].open {
                return Err(SHUT.into());
            }
            let shot = self.cdp.call_within(
                PICTURE_WAIT,
                Some(&self.session),
                "Page.captureScreenshot",
                json!({ "format": "png" }),
            );
            let mut shot = shot.await?;
            let Ok((after, more)) = self.shut().await else { continue };
            if before != after {
                continue;
            }
            // A frame that moved meanwhile was somewhere between.
            if covers.len() == more.len() {
                for (a, b) in covers.iter_mut().zip(&more) {
                    *a = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
                }
            } else {
                covers.extend(more);
            }
            let Value::String(data) = shot["data"].take() else {
                continue;
            };
            let drawn = tokio::task::spawn_blocking(move || {
                use base64::Engine;
                let base64 = base64::engine::general_purpose::STANDARD;
                let png = png::read(&base64.decode(data).ok()?)?;
                let by = (png.width as f64 / width.max(1) as f64).round() as usize;
                let mut png = png.shrink(by);
                for c in covers {
                    png.cover(c);
                }
                Some((base64.encode(png.write().ok()?), png.width, png.height))
            });
            return drawn
                .await
                .ok()
                .flatten()
                .ok_or_else(|| "ページの画像を作れませんでした。".into());
        }
        Err(MOVING.into())
    }

    /// The size of the viewport, and how far the page is scrolled in it.
    async fn viewport(&self) -> Result<((f64, f64), (f64, f64)), String> {
        let m = self.call("Page.getLayoutMetrics", json!({})).await?;
        let v = &m["cssVisualViewport"];
        let of = |k: &str| v[k].as_f64().ok_or_else(|| MOVING.to_string());
        Ok(((of("clientWidth")?, of("clientHeight")?), (of("pageX")?, of("pageY")?)))
    }

    /// The node that a press at a place would land on, and its frame.
    async fn hit(&self, (x, y): (f64, f64), (left, top): (f64, f64)) -> Option<(i64, String)> {
        let r = self
            .call(
                "DOM.getNodeForLocation",
                // Whole numbers, from the corner of the document.
                json!({ "x": (x + left).floor() as i64, "y": (y + top).floor() as i64,
                    "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": false }),
            )
            .await
            .ok()?;
        Some((r["backendNodeId"].as_i64()?, text(&r["frameId"])?))
    }

    /// Whether the agent may press at a place: not in a frame that is not open.
    pub async fn may_press(&self, at: (f64, f64)) -> Result<(), String> {
        let (size, scroll) = self.viewport().await?;
        if at.0 < 0.0 || at.1 < 0.0 || at.0 >= size.0 || at.1 >= size.1 {
            return Err(format!(
                "その位置は、画面の外です（画面は {}x{}）。",
                size.0 as i64, size.1 as i64
            ));
        }
        let frames = self.frames().await?;
        if self.is_clear(&frames, at, scroll).await {
            Ok(())
        } else {
            Err(SHUT.into())
        }
    }

    /// Whether none of these frames that is not open is at a place.
    async fn is_clear(&self, frames: &[Frame], at: (f64, f64), scroll: (f64, f64)) -> bool {
        let shut = self.boxes_of_shut(frames).await;
        if shut
            .iter()
            .any(|e| at.0 >= e.0 && at.0 < e.2 && at.1 >= e.1 && at.1 < e.3)
        {
            return false;
        }
        // Whatever is drawn there: one that moved, or a frame that is gone by now. None: nothing but the page itself.
        let hit = self.hit(at, scroll).await;
        hit.is_none_or(|(node, frame)| is_open(frames, node, &frame))
    }

    /// Finds where an element that was read of this page is now. `scroll`: it is brought into the picture first.
    pub async fn find(&self, n: &Node, scroll: bool) -> Result<(f64, f64), Miss> {
        let (_, object, world) = self.element(n).await?;
        if scroll {
            let _ = self
                .call("DOM.scrollIntoViewIfNeeded", json!({ "objectId": object }))
                .await;
        }
        let (size, scrolled) = self.viewport().await.map_err(Miss::No)?;
        let seen = self
            .boxes(json!({ "objectId": object }))
            .await
            .into_iter()
            .find_map(|e| {
                let (left, top) = (e.0.max(0.0), e.1.max(0.0));
                let (right, bottom) = (e.2.min(size.0), e.3.min(size.1));
                (right - left >= 1.0 && bottom - top >= 1.0)
                    .then(|| (f64::midpoint(left, right).floor(), f64::midpoint(top, bottom).floor()))
            });
        let Some(at) = seen else {
            return Err(Miss::No(
                "その要素は、画面に出ていません（隠れているか、大きさがありません）。閉じた一覧の中の選べるものなら、browser_select で選びます。".into(),
            ));
        };
        let covered = || {
            Miss::No("その要素の上に、別の要素が重なっていて、押せません。重なっているもの（窓や知らせなど）を先に閉じます。".into())
        };
        let Some((node, frame)) = self.hit(at, scrolled).await else {
            return Err(covered());
        };
        if frame != n.frame {
            return Err(covered());
        }
        let hit = self.resolve(node, world).await.map_err(|_| Miss::Stale)?;
        let reaches = self
            .ask(
                &object,
                "function (hit) { return gasho.reaches(this, hit); }",
                json!([{ "objectId": hit }]),
            )
            .await;
        self.release(&hit);
        match reaches {
            Ok(Value::Bool(true)) => Ok(at),
            Ok(_) => Err(covered()),
            Err(_) => Err(Miss::Stale),
        }
    }

    /// An element that was read of this page, wherever it is: its frame, the element, and its world.
    pub async fn element(&self, n: &Node) -> Result<(Frame, String, i64), Miss> {
        let frames = self.frames().await.map_err(Miss::No)?;
        let Some(f) = frames.into_iter().find(|f| f.id == n.frame && f.loader == n.loader) else {
            return Err(Miss::Stale);
        };
        if !f.open {
            return Err(Miss::No(SHUT.into()));
        }
        let world = self.world(&f.id).await.map_err(|_| Miss::Stale)?;
        let object = self.resolve(n.node, world).await.map_err(|_| Miss::Stale)?;
        let there = self
            .ask(&object, "function () { return this.isConnected; }", json!([]))
            .await;
        if there != Ok(Value::Bool(true)) {
            return Err(Miss::Stale);
        }
        Ok((f, object, world))
    }

    /// Where the keys go: the world of the document that has the focus, and the place of the element in it, if one has.
    /// Err: in a frame that is not open.
    pub async fn focus(&self) -> Result<(i64, Option<(f64, f64)>), String> {
        self.focus_in(&self.frames().await?).await?.ok_or_else(|| SHUT.into())
    }

    /// The same among these frames. None: in a frame that is not open.
    async fn focus_in(&self, frames: &[Frame]) -> Result<Option<(i64, Option<(f64, f64)>)>, String> {
        let mut frame = frames[0].id.clone();
        for _ in 0..frames.len() {
            let world = self.world(&frame).await?;
            let params = json!({ "expression": "gasho.focused()", "contextId": world });
            let r = self.call("Runtime.evaluate", params).await?;
            let Some(object) = text(&r["result"]["objectId"]) else {
                return Ok(Some((world, None)));
            };
            let node = self.call("DOM.describeNode", json!({ "objectId": object })).await?;
            let boxes = self.boxes(json!({ "objectId": object })).await;
            self.release(&object);
            let node = &node["node"];
            let owner = node["backendNodeId"].as_i64();
            // An element that holds a frame: whatever its name is.
            let holds = frames.iter().find(|f| f.owner.is_some() && f.owner == owner);
            match holds {
                Some(f) if f.open => frame = f.id.clone(),
                Some(_) => return Ok(None),
                None if node["frameId"].is_string() && node["nodeName"] != "HTML" => return Ok(None),
                None => {
                    let at = boxes
                        .first()
                        .map(|e| (f64::midpoint(e.0, e.2).max(0.0), f64::midpoint(e.1, e.3).max(0.0)));
                    return Ok(Some((world, at)));
                }
            }
        }
        Err(MOVING.into())
    }

    /// Keeps the frames of the page that are not open, those that came since the last time too, from having the focus,
    /// or a press `at` a place; and tells whether the keys, or the press, go where the agent may type and press. That is
    /// the last thing asked. A press leaves the focus alone: what it does may be to move it.
    pub async fn bar(&self, barred: &mut Barred, at: Option<(f64, f64)>) -> Result<bool, String> {
        const BAR: &str = "function (press) { return gasho.bar(this, press); }";
        let frames = self.frames().await?;
        for f in &frames {
            if f.open || barred.seen.contains(&f.id) {
                continue;
            }
            let Some(owner) = f.owner else { return Ok(false) };
            let object = self.in_a_world(&frames, owner).await?;
            if self.ask(&object, BAR, json!([{ "value": at.is_some() }])).await? == Value::Bool(true) {
                barred.by_us.push(object);
            }
            barred.seen.insert(f.id.clone());
        }
        if let Some(at) = at {
            let (_, scroll) = self.viewport().await?;
            return Ok(self.is_clear(&frames, at, scroll).await);
        }
        let Some((world, _)) = self.focus_in(&frames).await? else {
            return Ok(false);
        };
        Ok(self.evaluate(world, "gasho.shut(gasho.focused())").await? == Value::Bool(false))
    }

    /// The element of a frame, in the world of page.js in the frame around it, whichever of these that is.
    async fn in_a_world(&self, frames: &[Frame], owner: i64) -> Result<String, String> {
        for f in frames.iter().filter(|f| f.open) {
            // Not of GROUP, which is let go of with the call: these are, once the frames are as they were.
            let params = json!({ "backendNodeId": owner, "executionContextId": self.world(&f.id).await? });
            if let Ok(r) = self.call("DOM.resolveNode", params).await
                && let Some(object) = text(&r["object"]["objectId"])
            {
                return Ok(object);
            }
        }
        Err(MOVING.into())
    }

    /// Leaves the frames as they were.
    pub async fn unbar(&self, barred: Barred) {
        for object in barred.by_us {
            let _ = self.ask(&object, "function () { gasho.unbar(this); }", json!([])).await;
            self.release(&object);
        }
    }

    /// A place in the page's own document (not in a frame that is not open), for a scroll of the whole page.
    pub async fn middle(&self) -> Result<(f64, f64), String> {
        let ((width, height), _) = self.viewport().await?;
        let mut last = Err(SHUT.into());
        for (x, y) in [(0.5, 0.5), (0.5, 0.1), (0.5, 0.9), (0.02, 0.5), (0.98, 0.5)] {
            let at = ((width * x).floor(), (height * y).floor());
            last = self.may_press(at).await.map(|()| at);
            if last.is_ok() {
                break;
            }
        }
        last
    }
}

/// The frames that are kept from having the focus, or a press (Doc::bar).
#[derive(Default)]
pub struct Barred {
    seen: HashSet<String>,
    /// The elements that hold them, but for those that the page itself keeps from it.
    by_us: Vec<String>,
}

/// Whether what a press lands on is in an open frame, and holds none that is not.
fn is_open(frames: &[Frame], node: i64, frame: &str) -> bool {
    frames.iter().any(|f| f.open && f.id == frame) && !frames.iter().any(|f| !f.open && f.owner == Some(node))
}

/// What was read of a page.
pub struct Trees {
    pub frames: Vec<Frame>,
    /// The nodes of each open frame's accessibility tree.
    pub nodes: HashMap<String, Vec<Value>>,
    /// The fields of a password.
    pub secrets: HashSet<i64>,
}

#[cfg(test)]
mod tests;
