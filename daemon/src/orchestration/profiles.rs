// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon knows of the models a session can give work to (4rtofl/Gasho.Epic#1735): what each is good at, and
// for each role the models to try, the best first. It is data, all of it here. The notes say what the makers' own pages
// and model lists say of a model; one that is not here is offered without a note, never with a guess. What the person
// changed of it goes over it (Guide; 4rtofl/Gasho.Epic#1736).
use gasho_protocol::AgentKind::{self, Antigravity, Claude, Codex};
use gasho_protocol::{
    Int, OrchestrationCandidate, OrchestrationDefaults, OrchestrationDefaultsLimits, OrchestrationDefaultsRolesItem,
    OrchestrationDefaultsRolesItemRecommended as Recommended, OrchestrationEffort, OrchestrationLevel as Level,
    OrchestrationModel, OrchestrationProfile, OrchestrationSettings, OrchestrationSettingsCommander,
};

/// What a model is good at: tags, and a line.
struct Profile {
    agent: AgentKind,
    /// The model as its agent lists it: Claude Code's by its alias, which goes on to its newer models.
    model: &'static str,
    tags: &'static [&'static str],
    note: &'static str,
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

/// A kind of work Gasho knows.
struct Kind {
    name: &'static str,
    /// The effort level to start at when none is asked for, and the one to ask for when the work is hard.
    recommended: Option<(Level, Option<Level>)>,
    /// The models to give it to, the best first.
    candidates: &'static [(AgentKind, &'static str)],
}

/// The kinds of work: those of a change to code in their order, then the others. The first model and the effort level of
/// each of the former are the person's choice (4rtofl/Gasho.Epic#1736).
const ROLES: &[Kind] = &[
    Kind {
        name: "コード調査",
        recommended: Some((Level::Low, None)),
        candidates: &[
            (Claude, "opus"),
            (Claude, "fable"),
            (Codex, "gpt-6.3-astra"),
            (Antigravity, "gemini-4-carbon"),
            (Codex, "gpt-6.2-astra"),
            (Codex, "gpt-6-astra"),
            (Codex, "gpt-6.2-sol"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "sonnet"),
        ],
    },
    Kind {
        name: "設計",
        recommended: Some((Level::High, None)),
        candidates: &[
            (Antigravity, "gemini-4-neon"),
            (Claude, "fable"),
            (Codex, "gpt-6.3-astra"),
            (Antigravity, "gemini-4-carbon"),
            (Claude, "opus"),
            (Codex, "gpt-6.2-astra"),
            (Codex, "gpt-6-astra"),
            (Codex, "gpt-6.2-sol"),
            (Claude, "sonnet"),
        ],
    },
    Kind {
        name: "設計レビュー",
        recommended: Some((Level::Medium, None)),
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
    Kind {
        name: "実装",
        recommended: Some((Level::Medium, Some(Level::Xhigh))),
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
    Kind {
        name: "コードレビュー",
        recommended: Some((Level::Medium, None)),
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
    Kind {
        name: "UI・フロントエンド",
        recommended: None,
        candidates: &[
            (Codex, "gpt-6.3-astra"),
            (Claude, "opus"),
            (Antigravity, "gemini-4-carbon"),
            (Codex, "gpt-6.1-terra"),
            (Antigravity, "gemini-4-neon"),
            (Claude, "sonnet"),
        ],
    },
    Kind {
        name: "軽量作業",
        recommended: None,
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

/// The shares used from which a model is spared: the person's choice (4rtofl/Gasho.Epic#1737).
const LIMITS: OrchestrationDefaultsLimits = OrchestrationDefaultsLimits {
    worker: Int(90),
    commander: Int(95),
};

/// All of the data above, as the Gasho server is told it (capabilities' orchestrationDefaults).
pub fn defaults() -> OrchestrationDefaults {
    OrchestrationDefaults {
        models: PROFILES
            .iter()
            .map(|p| OrchestrationProfile {
                agent: p.agent,
                account: None,
                model: p.model.into(),
                tags: p.tags.iter().map(|t| t.to_string()).collect(),
                note: p.note.into(),
            })
            .collect(),
        roles: ROLES
            .iter()
            .map(|r| OrchestrationDefaultsRolesItem {
                name: r.name.into(),
                recommended: r.recommended.map(|(effort, hard)| Recommended { effort, hard }),
                candidates: r
                    .candidates
                    .iter()
                    .map(|(agent, model)| OrchestrationModel {
                        agent: *agent,
                        account: None,
                        model: model.to_string(),
                    })
                    .collect(),
            })
            .collect(),
        limits: Some(LIMITS),
    }
}

/// A kind of work, and the models to give it to, the best first.
#[derive(Clone, Debug)]
pub struct Role {
    pub name: String,
    /// Of the candidates without one of their own.
    pub effort: OrchestrationEffort,
    /// What "recommended" is for one of Gasho's own, whatever the person changed of it.
    pub recommended: Option<Recommended>,
    pub candidates: Vec<OrchestrationCandidate>,
}

/// What the orchestration tools go by: the data above, with what the person changed of it over it.
#[derive(Clone, Debug)]
pub struct Guide {
    /// The person's first: the first of a model is the one that holds.
    profiles: Vec<OrchestrationProfile>,
    pub roles: Vec<Role>,
    pub limits: OrchestrationDefaultsLimits,
    /// What the person starts a session with the orchestration tools with, when they chose that.
    pub commander: Option<OrchestrationSettingsCommander>,
}

impl Default for Guide {
    fn default() -> Self {
        Self::new(OrchestrationSettings::default())
    }
}

impl Guide {
    /// The settings are the same for every working server, and may come from another version's roles and effort levels: a
    /// role that is not Gasho's and has no candidates is one that no model is there for, and an effort level not known
    /// here is as absent.
    pub fn new(settings: OrchestrationSettings) -> Self {
        let own = defaults();
        let mut profiles = settings.models.unwrap_or_default();
        profiles.extend(own.models);
        let mut roles: Vec<Role> = own
            .roles
            .into_iter()
            .map(|r| Role {
                name: r.name,
                effort: OrchestrationEffort::Recommended,
                recommended: r.recommended,
                candidates: r
                    .candidates
                    .into_iter()
                    .map(|m| OrchestrationCandidate {
                        agent: m.agent,
                        account: m.account,
                        model: m.model,
                        effort: None,
                    })
                    .collect(),
            })
            .collect();
        let known = |e: &OrchestrationEffort| *e != OrchestrationEffort::Unrecognized;
        for set in settings.roles.unwrap_or_default() {
            let at = roles.iter().position(|r| r.name == set.name).unwrap_or(roles.len());
            if at == roles.len() {
                roles.push(Role {
                    name: set.name,
                    effort: OrchestrationEffort::Recommended,
                    recommended: None,
                    candidates: Vec::new(),
                });
            }
            let role = &mut roles[at];
            if let Some(e) = set.effort.filter(known) {
                role.effort = e;
            }
            if let Some(mut candidates) = set.candidates {
                for c in &mut candidates {
                    c.effort = c.effort.filter(known);
                }
                role.candidates = candidates;
            }
        }
        let set = settings.limits.unwrap_or_default();
        let share = |set: Option<Int>, own: Int| set.filter(|p| (1..=100).contains(&p.0)).unwrap_or(own);
        let limits = OrchestrationDefaultsLimits {
            worker: share(set.worker, LIMITS.worker),
            commander: share(set.commander, LIMITS.commander),
        };
        Self {
            profiles,
            roles,
            limits,
            commander: settings.commander,
        }
    }

    /// What the model `model` of `agent` is good at, run with `account` (None: the agent's default).
    pub fn profile(&self, agent: AgentKind, account: Option<&str>, model: &str) -> Option<&OrchestrationProfile> {
        self.profiles
            .iter()
            .find(|p| p.agent == agent && p.account.as_deref() == account && p.model == model)
    }

    /// The role called `name`.
    pub fn role(&self, name: &str) -> Option<&Role> {
        self.roles.iter().find(|r| r.name == name)
    }
}
