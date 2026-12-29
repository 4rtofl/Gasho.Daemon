// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon knows of the models a session can give work to (4rtofl/Gasho.Epic#1735): what each is good at, and
// for each role the models to try, the best first. It is data, all of it here. The notes say what the makers' own pages
// and model lists say of a model; one that is not here is offered without a note, never with a guess.
use gasho_protocol::AgentKind::{self, Antigravity, Claude, Codex};

/// What a model is good at: tags, and a line.
pub struct Profile {
    pub agent: AgentKind,
    /// The model as its agent lists it: Claude Code's by its alias, which goes on to its newer models.
    pub model: &'static str,
    pub tags: &'static [&'static str],
    pub note: &'static str,
}

const fn of(agent: AgentKind, model: &'static str, tags: &'static [&'static str], note: &'static str) -> Profile {
    Profile {
        agent,
        model,
        tags,
        note,
    }
}

const PROFILES: &[Profile] = &[
    of(
        Claude,
        "fable",
        &["難しい推論", "長時間の作業", "深い調査"],
        "Claude でいちばん能力が高い。要求の高い推論と、何時間も続くエージェントの作業に向く",
    ),
    of(
        Claude,
        "opus",
        &["複雑なコード", "大きなリファクタリング", "画像の読み取り"],
        "長く続くコーディングと知識労働に向く。大きなリファクタリングや、画像を多く使う作業もこなす",
    ),
    of(
        Claude,
        "sonnet",
        &["範囲の決まったコード", "バグの修正", "データの分析"],
        "速さと賢さの釣り合いがよい。範囲のはっきりしたコーディングやバグの修正に向く",
    ),
    of(
        Claude,
        "haiku",
        &["高速", "低価格", "分類・抽出"],
        "いちばん速く安い。量の多い作業や、小さく分けた作業に向く",
    ),
    of(
        Codex,
        "gpt-6.3-astra",
        &["複雑なコード", "アプリ作り", "画面作り", "調査"],
        "Codex でいちばん能力が高い。要求の高いコーディング・アプリ作り・調査に向き、モックアップからの画面作りもこなす",
    ),
    of(
        Codex,
        "gpt-6.2-sol",
        &["高速", "日常のコード", "文章", "計画"],
        "速い。日常のコーディングと作業に向く",
    ),
    of(
        Codex,
        "gpt-6.2-astra",
        &["複雑なコード", "調査"],
        "前の世代の Astra。複雑なコーディングと調査に向く",
    ),
    of(
        Codex,
        "gpt-6-astra",
        &["複雑なコード"],
        "前の世代の Astra。複雑なコーディングと専門の作業に向く",
    ),
    of(
        Codex,
        "gpt-6.1-sol",
        &["日常のコード"],
        "前の世代の Sol。日常のコーディングと作業に向く",
    ),
    of(
        Codex,
        "gpt-6.1-terra",
        &["高効率", "画像の読み取り", "画面の操作"],
        "効率がよい。画像の読み取りと画面の操作が得意",
    ),
    of(
        Codex,
        "gpt-6-luna",
        &["高速", "低価格", "要約・抽出"],
        "速く安い。範囲の決まった作業や、量の多い要約・抽出に向く",
    ),
    of(
        Antigravity,
        "gemini-4-carbon",
        &["長時間の作業", "複雑なコード", "知識労働"],
        "Gemini でいちばん能力が高い。長く続くソフトウェア開発と知識労働に向く",
    ),
    of(
        Antigravity,
        "gemini-4-neon",
        &["リポジトリ全体の編集", "デバッグ", "リファクタリング"],
        "日々の要求の高い作業に向く。リポジトリ全体の編集・デバッグ・リファクタリングをこなす",
    ),
    of(
        Antigravity,
        "gemini-4-hydrogen",
        &["高速", "日常の作業"],
        "速い。日々の作業をすばやく片付けるのに向く",
    ),
    of(
        Antigravity,
        "gemini-helium",
        &["高速", "高効率", "並列の作業"],
        "速く効率がよい。範囲を絞った作業や、並列に分けた小さな作業に向く",
    ),
    of(
        Antigravity,
        "gemini-pro-orchestrator",
        &["長時間の作業", "計画と実行の分担"],
        "計画の Gemini 4 Carbon と速い実行の Gemini 4 Hydrogen を組にして動く。長く続く作業に向く",
    ),
];

/// The profile of the model `model` of `agent`.
pub fn profile(agent: AgentKind, model: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.agent == agent && p.model == model)
}

/// A kind of work, and the models to give it to, the best first.
pub struct Role {
    pub name: &'static str,
    pub candidates: &'static [(AgentKind, &'static str)],
}

pub const ROLES: &[Role] = &[
    Role {
        name: "設計・調査",
        candidates: &[
            (Claude, "fable"),
            (Codex, "gpt-6.3-astra"),
            (Antigravity, "gemini-4-carbon"),
            (Claude, "opus"),
            (Codex, "gpt-6.2-astra"),
            (Codex, "gpt-6-astra"),
            (Codex, "gpt-6.2-sol"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "sonnet"),
        ],
    },
    Role {
        name: "実装",
        candidates: &[
            (Claude, "opus"),
            (Codex, "gpt-6.3-astra"),
            (Antigravity, "gemini-4-carbon"),
            (Codex, "gpt-6.2-sol"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "sonnet"),
            (Codex, "gpt-6.2-astra"),
            (Codex, "gpt-6-astra"),
            (Codex, "gpt-6.1-sol"),
        ],
    },
    Role {
        name: "UI・フロントエンド",
        candidates: &[
            (Codex, "gpt-6.3-astra"),
            (Claude, "opus"),
            (Antigravity, "gemini-4-carbon"),
            (Codex, "gpt-6.1-terra"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "sonnet"),
        ],
    },
    Role {
        name: "レビュー・検証",
        candidates: &[
            (Codex, "gpt-6.3-astra"),
            (Claude, "opus"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "fable"),
            (Codex, "gpt-6.2-astra"),
            (Codex, "gpt-6-astra"),
            (Codex, "gpt-6.2-sol"),
            (Claude, "sonnet"),
        ],
    },
    Role {
        name: "軽量作業",
        candidates: &[
            (Claude, "haiku"),
            (Codex, "gpt-6-luna"),
            (Antigravity, "gemini-helium"),
            (Antigravity, "gemini-4-hydrogen"),
            (Codex, "gpt-6.1-terra"),
            (Claude, "sonnet"),
            (Codex, "gpt-6.2-sol"),
        ],
    },
];

/// The role called `name`.
pub fn role(name: &str) -> Option<&'static Role> {
    ROLES.iter().find(|r| r.name == name)
}
