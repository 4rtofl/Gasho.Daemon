// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Looks at a drawing's words as they are placed: whether they can be read. The app's fonts are not known here, so
//! the width of a letter is a guess, and all of it is only warned of.
use std::collections::HashSet;

use crate::diagnostic::{Problem, clipped, wide};
use crate::syntax::Span;
use crate::tree::{Anchor, Color, Form, Part, Shape, Theme, Tree};

/// How wide a letter is, of its size: one of two columns, and one of one.
const WIDE: f64 = 1.0;
const NARROW: f64 = 0.58;
/// The width of the narrowest screen a drawing is shown in, and the smallest letters that are read there.
const SCREEN: f64 = 340.0;
const SMALLEST: f64 = 9.0;
/// The size of a Tag's words, what is around them, and its height.
const TAG: (f64, f64, f64) = (11.0, 14.0, 20.0);

/// The characters of a drawing's words a warning has: which ones they are is enough.
const QUOTED: usize = 40;

type Rgb = [u8; 3];

/// Adds what is hard to read in the drawings of `tree`. `when` says with what values it is so; a place is warned of
/// once (`seen`).
pub(crate) fn look(tree: &Tree, when: &str, seen: &mut HashSet<(&'static str, Span)>, problems: &mut Vec<Problem>) {
    let theme = tree.theme();
    for node in &tree.nodes {
        let Part::Canvas(canvas) = &node.part else { continue };
        let mut looker = Looker {
            theme,
            size: (canvas.width, canvas.height),
            when,
            floors: Vec::new(),
            boxes: Vec::new(),
            seen,
            problems,
        };
        looker.shapes(
            &canvas.shapes,
            &Frame {
                x: 0.0,
                y: 0.0,
                scale: 1.0,
                angle: 0.0,
                opacity: 1.0,
            },
        );
    }
}

/// Where a group puts what it holds.
struct Frame {
    x: f64,
    y: f64,
    scale: f64,
    /// In radians.
    angle: f64,
    opacity: f64,
}

impl Frame {
    fn place(&self, x: f64, y: f64) -> (f64, f64) {
        let (sin, cos) = self.angle.sin_cos();
        (
            self.x + self.scale * (x * cos - y * sin),
            self.y + self.scale * (x * sin + y * cos),
        )
    }
}

/// A shape that is filled: its middle, half its width and height, and its color.
struct Floor {
    at: (f64, f64),
    half: (f64, f64),
    color: Rgb,
}

struct Placed<'t> {
    text: &'t str,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

struct Looker<'t, 's> {
    theme: Theme,
    size: (f64, f64),
    when: &'s str,
    floors: Vec<Floor>,
    boxes: Vec<Placed<'t>>,
    seen: &'s mut HashSet<(&'static str, Span)>,
    problems: &'s mut Vec<Problem>,
}

fn blend(under: Rgb, over: Rgb, opacity: f64) -> Rgb {
    let mix = |i: usize| (f64::from(under[i]) * (1.0 - opacity) + f64::from(over[i]) * opacity).round() as u8;
    [mix(0), mix(1), mix(2)]
}

/// WCAG's contrast of two colors: 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let light = |c: Rgb| {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(c[0]) + 0.7152 * part(c[1]) + 0.0722 * part(c[2])
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn width(text: &str, size: f64) -> f64 {
    text.chars().map(|c| if wide(c) { WIDE } else { NARROW }).sum::<f64>() * size
}

impl<'t> Looker<'t, '_> {
    fn say(&mut self, code: &'static str, at: Span, message: String, hint: &str) {
        if self.seen.insert((code, at)) {
            self.problems.push(Problem::warning(code, at, message, hint));
        }
    }

    fn under(&self, x: f64, y: f64) -> Rgb {
        let floor = self
            .floors
            .iter()
            .rev()
            .find(|f| (x - f.at.0).abs() <= f.half.0 && (y - f.at.1).abs() <= f.half.1);
        floor.map_or(self.theme.colors()[0], |f| f.color)
    }

    fn shapes(&mut self, shapes: &'t [Shape], frame: &Frame) {
        for shape in shapes {
            let opacity = frame.opacity * shape.opacity;
            if opacity <= 0.0 {
                continue;
            }
            match &shape.form {
                Form::Group { x, y, scale, shapes } => {
                    let (x, y) = frame.place(*x, *y);
                    let angle = frame.angle + shape.rotate.to_radians();
                    self.shapes(
                        shapes,
                        &Frame {
                            x,
                            y,
                            scale: frame.scale * scale,
                            angle,
                            opacity,
                        },
                    );
                }
                Form::Circle { x, y, r, ry, paint } => self.floor(frame, (*x, *y), (*r, *ry), paint.fill, opacity),
                Form::Rect { x, y, w, h, paint, .. } => {
                    let half = (w / 2.0, h / 2.0);
                    self.floor(frame, (x + half.0, y + half.1), half, paint.fill, opacity);
                }
                Form::Label {
                    x,
                    y,
                    size,
                    align,
                    fill,
                    text,
                    ..
                } => {
                    let size = size * frame.scale.abs();
                    let wide = width(text, size);
                    let (x, y) = frame.place(*x, *y);
                    let left = match align {
                        Anchor::Start => x,
                        Anchor::Center => x - wide / 2.0,
                        Anchor::End => x - wide,
                    };
                    self.words(shape.at, text, size, (left, y, wide, size * 1.2));
                    self.color(shape.at, text, *fill, opacity, (left + wide / 2.0, y));
                }
                Form::Tag { x, y, text } => {
                    let (size, around, height) = TAG;
                    let wide = width(text, size * frame.scale.abs()) + around;
                    let (x, y) = frame.place(*x, *y);
                    self.words(
                        shape.at,
                        text,
                        size * frame.scale.abs(),
                        (x - wide / 2.0, y, wide, height),
                    );
                }
                Form::Path { .. } | Form::Line { .. } => {}
            }
        }
    }

    fn floor(&mut self, frame: &Frame, middle: (f64, f64), half: (f64, f64), fill: Color, opacity: f64) {
        let Some(color) = fill.rgb(self.theme) else { return };
        let at = frame.place(middle.0, middle.1);
        let scale = frame.scale.abs();
        let color = blend(self.under(at.0, at.1), color, opacity);
        self.floors.push(Floor {
            at,
            half: (half.0 * scale, half.1 * scale),
            color,
        });
    }

    /// Words of `size` in a box: its left, its middle, its width and its height.
    fn words(&mut self, at: Span, text: &'t str, size: f64, (left, middle, wide, high): (f64, f64, f64, f64)) {
        if text.is_empty() {
            return;
        }
        let when = self.when;
        let quoted = clipped(text, QUOTED);
        let new = Placed {
            text,
            left,
            right: left + wide,
            top: middle - high / 2.0,
            bottom: middle + high / 2.0,
        };
        let (width, height) = self.size;
        if new.left < -1.0 || new.right > width + 1.0 || new.top < -1.0 || new.bottom > height + 1.0 {
            let message = format!("「{quoted}」が絵の外にはみ出します（{when}）。");
            let hint = format!("絵は {width}×{height} です。中に寄せるか、size を小さくします");
            self.say("D13", at, message, &hint);
        }
        let shown = size * (SCREEN / width).min(1.0);
        if shown < SMALLEST {
            let message = format!("「{quoted}」は、幅の狭い画面で文字が小さすぎます（{shown:.1}px）。");
            self.say(
                "D15",
                at,
                message,
                "Canvas の width を 400 前後にするか、size を上げます",
            );
        }
        let over = |a: &Placed| {
            new.right.min(a.right) - new.left.max(a.left) > 2.0 && new.bottom.min(a.bottom) - new.top.max(a.top) > 2.0
        };
        if let Some(other) = self.boxes.iter().find(|b| over(b)) {
            let message = format!(
                "「{quoted}」と「{}」が重なります（{when}）。",
                clipped(other.text, QUOTED)
            );
            self.say("D14", at, message, "どちらかの x か y をずらします");
        }
        self.boxes.push(new);
    }

    fn color(&mut self, at: Span, text: &str, fill: Color, opacity: f64, middle: (f64, f64)) {
        let Some(own) = fill.rgb(self.theme).filter(|_| !text.is_empty()) else {
            return;
        };
        let below = self.under(middle.0, middle.1);
        // What is let through is meant to be quiet, but not to be gone.
        let least = if opacity < 1.0 { 1.4 } else { 3.0 };
        if contrast(blend(below, own, opacity), below) >= least {
            return;
        }
        let [ground, ink, ..] = self.theme.colors();
        let hint = if contrast(ground, below) > contrast(ink, below) {
            "fill=\"bg\" にします"
        } else {
            "fill=\"ink\" にします"
        };
        let [r, g, b] = below;
        let when = self.when;
        let quoted = clipped(text, QUOTED);
        let message = format!("「{quoted}」の色が、下の色（#{r:02x}{g:02x}{b:02x}）と近くて読みにくいです（{when}）。");
        self.say("D12", at, message, hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrasts() {
        assert_eq!(contrast([0; 3], [255; 3]), 21.0);
        assert_eq!(contrast([9, 8, 7], [9, 8, 7]), 1.0);
        assert_eq!(blend([0; 3], [255, 0, 100], 0.5), [128, 0, 50]);
    }
}
