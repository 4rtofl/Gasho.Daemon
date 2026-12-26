// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What is read of a page, by page.js in the page's own world of it: elements, their places, the text selected. Nothing
// here changes the page but `reveal`, which scrolls it, and `choose`, which chooses in a <select>.
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{BrowserElement, BrowserMark, BrowserMarkRect, BrowserRect};
use serde_json::{Value, json};

use super::cdp::Cdp;

pub const SCRIPT: &str = include_str!("page.js");
/// The world's name.
pub const WORLD: &str = "gasho";
/// The function that page.js tells of the title and the text fields with.
pub const TELL: &str = "gashoTell";

/// The apps give up after 5 s.
const WAIT: Duration = Duration::from_secs(4);
/// The marks hold the picture up.
const MARKS_WAIT: Duration = Duration::from_secs(1);
/// The most UTF-16 units of the text selected.
const SELECTION: usize = 100_000;
const ROLE: usize = 100;
const NAME: usize = 300;

/// The document a tab shows: where its world is.
#[derive(Clone)]
pub struct Page {
    pub cdp: Arc<Cdp>,
    pub session: String,
    pub world: i64,
}

/// `v` as an expression.
fn js(v: &impl serde::Serialize) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

impl Page {
    async fn call(&self, wait: Duration, method: &str, params: Value) -> Result<Value, String> {
        self.cdp.call_within(wait, Some(&self.session), method, params).await
    }

    async fn evaluate(&self, wait: Duration, expression: String, by_value: bool) -> Result<Value, String> {
        let params = json!({ "expression": expression, "contextId": self.world, "returnByValue": by_value });
        let mut r = self.call(wait, "Runtime.evaluate", params).await?;
        match r.get("exceptionDetails") {
            Some(_) => Err("ページを読めませんでした。".into()),
            None => Ok(r["result"].take()),
        }
    }

    /// The element at a place of the page of the address `url`; None where there is none.
    pub async fn element(&self, x: f64, y: f64, url: String) -> Result<Option<BrowserElement>, String> {
        let found = self.evaluate(WAIT, format!("gasho.at({x}, {y})"), false).await?;
        let Some(object) = found["objectId"].as_str() else {
            return Ok(None);
        };
        let (told, node) = tokio::join!(
            self.call(
                WAIT,
                "Runtime.callFunctionOn",
                json!({ "functionDeclaration": "function () { return gasho.describe(this); }", "objectId": object,
                    "returnByValue": true }),
            ),
            self.call(
                WAIT,
                "Accessibility.getPartialAXTree",
                json!({ "objectId": object, "fetchRelatives": false }),
            )
        );
        self.cdp.tell(
            Some(&self.session),
            "Runtime.releaseObject",
            json!({ "objectId": object }),
        );
        let told = &told?["result"]["value"];
        // Without the accessibility tree, the element is told all the same.
        let node = node.unwrap_or_default();
        let node = &node["nodes"][0];
        let text = |v: &Value, most: usize| {
            let t: String = v.as_str().unwrap_or_default().chars().take(most).collect();
            Some(t).filter(|t| !t.trim().is_empty())
        };
        let name = (told["named"] == true)
            .then(|| text(&node["name"]["value"], NAME))
            .flatten()
            .or_else(|| text(&told["name"], NAME));
        let role = text(&node["role"]["value"], ROLE).filter(|r| !matches!(r.as_str(), "none" | "generic"));
        let selector: Option<Vec<String>> = serde_json::from_value(told["selector"].clone()).ok();
        Ok(rect(&told["rect"])
            .zip(selector)
            .map(|(rect, selector)| BrowserElement {
                label: text(&told["label"], ROLE).unwrap_or_default(),
                name,
                rect,
                role,
                selector,
                url,
            }))
    }

    pub async fn reveal(&self, selector: &[String]) {
        let _ = self
            .evaluate(WAIT, format!("void gasho.reveal({})", js(&selector)), true)
            .await;
    }

    /// The text selected, and whether there was more.
    pub async fn selection(&self) -> Result<(String, bool), String> {
        let mut r = self
            .evaluate(WAIT, format!("gasho.selection({SELECTION})"), true)
            .await?;
        let truncated = r["value"]["truncated"] == true;
        match r["value"]["text"].take() {
            Value::String(s) => Ok((s, truncated)),
            _ => Ok((String::new(), false)),
        }
    }

    /// Ends the list `n` of a <select>, with a choice or none. False: that cannot be chosen any more.
    pub async fn choose(&self, n: i64, choice: Option<usize>) -> bool {
        let r = self.evaluate(WAIT, format!("gasho.choose({n}, {})", js(&choice)), true);
        r.await.is_ok_and(|r| r["value"] == true)
    }

    /// Where the marks are, in a picture of the page that was taken when it was scrolled to `scroll`.
    pub async fn marks(&self, marks: &[BrowserMark], scroll: (f64, f64)) -> Vec<BrowserMarkRect> {
        let r = self
            .evaluate(MARKS_WAIT, format!("gasho.rects({})", js(&marks)), true)
            .await
            .unwrap_or_default();
        let v = &r["value"];
        let by = |axis: &str, then: f64| v[axis].as_f64().unwrap_or(then) - then;
        let (dx, dy) = (by("x", scroll.0), by("y", scroll.1));
        marks
            .iter()
            .enumerate()
            .map(|(i, m)| BrowserMarkRect {
                id: m.id.clone(),
                rect: rect(&v["rects"][i]["rect"]).map(|r| BrowserRect {
                    x: r.x + dx,
                    y: r.y + dy,
                    ..r
                }),
            })
            .collect()
    }
}

pub fn rect(v: &Value) -> Option<BrowserRect> {
    Some(BrowserRect {
        height: v["height"].as_f64()?,
        width: v["width"].as_f64()?,
        x: v["x"].as_f64()?,
        y: v["y"].as_f64()?,
    })
}
