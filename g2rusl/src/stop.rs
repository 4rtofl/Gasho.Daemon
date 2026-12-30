// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Why a calculation ends without an answer: a limit is met, or a value makes what may not be. An app says it in the
//! person's language by the kind (`StopReason`); the agent is told it in words.
use std::sync::Arc;

use crate::diagnostic::{Diagnostic, Problem};
use crate::format;
use crate::syntax::Span;

/// Why a calculation stops, with what goes into the words of it.
#[derive(Clone, Debug, PartialEq)]
pub enum StopReason {
    /// It takes more than `most` steps.
    Steps { most: usize },
    /// Functions call functions too deep.
    Calls,
    /// `range` makes more than `most` items.
    Range { most: usize },
    /// `scan` goes over more than `most` items.
    Scan { most: usize },
    /// A unit or a currency is longer than `most` characters.
    Unit { most: usize },
    /// Lists and records are nested deeper than `most` in a value.
    Nesting { most: usize },
    /// The texts on the screen are more than `most_kb` KB together.
    Text { most_kb: usize },
    /// There are more than `most` parts.
    Parts { most: usize },
    /// Functions that return parts are used more than `most` times.
    PartCalls { most: usize },
    /// More than `most` buttons send.
    Sends { most: usize },
    /// The range of a Slider or a Step goes farther than `most` from 0.
    Bounds { most: f64 },
    /// Two parts are bound to the state `name`.
    SharedInput { name: Arc<str> },
    /// A drawing or a scene has more than `most` shapes.
    Shapes { most: usize },
    /// A sound has more than `notes` notes, or is longer than `seconds`.
    Sound { notes: usize, seconds: f64 },
}

impl StopReason {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            StopReason::SharedInput { .. } => "T10",
            _ => "D09",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            StopReason::Steps { most } => format!("計算が多すぎます（{} 歩まで）。", format::plain(*most as f64)),
            StopReason::Calls => "式が込み入りすぎています。".into(),
            StopReason::Range { most } => format!("range( ) で作れるのは {most} 個までです。"),
            StopReason::Scan { most } => format!(".scan( ) でくり返せるのは {most} 回までです。"),
            StopReason::Unit { most } => format!("単位が長すぎます（{most} 字まで）。"),
            StopReason::Nesting { most } => format!("値の入れ子が深すぎます（{most} 段まで）。"),
            StopReason::Text { most_kb } => format!("画面に出す文字が多すぎます（合わせて {most_kb} KB まで）。"),
            StopReason::Parts { most } => format!("部品が多すぎます（{most} 個まで）。"),
            StopReason::PartCalls { most } => format!("部品を返す関数を使いすぎています（{most} 回まで）。"),
            StopReason::Sends { most } => format!("会話に送るボタンは {most} つまでです。"),
            StopReason::Bounds { most } => {
                let most = format::plain(*most);
                format!("範囲が大きすぎます（-{most}〜{most} まで）。")
            }
            StopReason::SharedInput { name } => format!("「{name}」に 2 つの部品がつながっています。"),
            StopReason::Shapes { most } => format!("絵の形が多すぎます（{most} 個まで）。"),
            StopReason::Sound { notes, seconds } => format!("音が長すぎます（{notes} 音、{seconds} 秒まで）。"),
        }
    }

    /// How to mend the text.
    pub(crate) fn hint(&self) -> &'static str {
        match self {
            StopReason::Steps { .. } => "くり返しの回数か、くり返しの中の計算を減らします",
            StopReason::Calls => "関数の中で関数を呼ぶ段を減らします",
            StopReason::Range { .. } => "終わりを小さくするか、刻みを大きくします",
            StopReason::Scan { .. } => "並びを短くします",
            StopReason::Unit { .. } => "単位は「件」「KB」のように短く書き、説明は note か Text に書きます",
            StopReason::Nesting { .. } => "[ ] と { } の段を減らします",
            StopReason::Text { .. } => "長い文をくり返さず、1 か所に 1 度だけ書きます",
            StopReason::Parts { .. } => "くり返しを減らすか、DataTable や Canvas にまとめます",
            StopReason::PartCalls { .. } => "くり返しを減らすか、関数の中で <Each> を使います",
            StopReason::Sends { .. } => "くり返しの外に出し、選んだものを text に入れます",
            StopReason::Bounds { .. } => "min・max を小さくするか、万・億の単位で数えます",
            StopReason::SharedInput { .. } => "くり返しの外に 1 つだけ置くか、部品ごとに別の state を用意します",
            StopReason::Shapes { .. } => "くり返しを減らすか、Path の points で 1 つの形にまとめます",
            StopReason::Sound { .. } => "短い形を作って loop でくり返します",
        }
    }
}

/// Why a tree is not made: the values make the text go over a limit. The app keeps the last tree and says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Stopped {
    /// For the person.
    pub reason: StopReason,
    /// The same for the agent, with its place in the text.
    pub diagnostic: Box<Diagnostic>,
}

/// A calculation that stops, before its line and column are known.
#[derive(Clone, Debug)]
pub(crate) struct Halt {
    pub span: Span,
    pub reason: StopReason,
}

pub(crate) type Run<T> = Result<T, Box<Halt>>;

impl Halt {
    pub fn new<T>(span: Span, reason: StopReason) -> Run<T> {
        Err(Box::new(Halt { span, reason }))
    }

    pub fn problem(&self) -> Problem {
        let reason = &self.reason;
        Problem::error(reason.code(), self.span, reason.message(), reason.hint())
    }

    /// With when it stops.
    pub fn problem_when(&self, when: &str) -> Problem {
        let reason = &self.reason;
        let message = format!("{}（{when}）", reason.message());
        Problem::error(reason.code(), self.span, message, reason.hint())
    }

    pub fn stopped(self, source: &str) -> Stopped {
        Stopped {
            diagnostic: Box::new(self.problem().locate(source)),
            reason: self.reason,
        }
    }
}
