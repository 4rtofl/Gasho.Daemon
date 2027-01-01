// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What gasho-daemon knows of the models a session can give work to (orchestration/profiles.rs;
//! 4rtofl/Gasho.Epic#1735): what each is good at, and for each role the models to try, the best first. It is data, all
//! of it here. The notes say what the makers' own pages and model lists say of a model; one that is not here is offered
//! without a note, never with a guess. What the person changed of it goes over it (Guide; 4rtofl/Gasho.Epic#1736).

const std = @import("std");
const Allocator = std.mem.Allocator;
const p = @import("../proto/protocol.zig");

const AgentKind = p.AgentKind;

/// What a model is good at: tags, and a line.
const Profile = struct {
    agent: AgentKind,
    /// The model as its agent lists it: Claude Code's by its alias, which goes on to its newer models.
    model: []const u8,
    tags: []const []const u8,
    note: []const u8,
};

const Kind = struct {
    name: []const u8,
    /// The effort level to start at when none is asked for, and the one to ask for when the work is hard.
    recommended: ?p.OrchestrationDefaultsRolesItemRecommended,
    /// The models to give it to, the best first.
    candidates: []const p.OrchestrationModel,
};

const PROFILES = [_]Profile{
    .{ .agent = .claude, .model = "fable", .tags = &.{ "難しい推論", "長時間の作業", "深い調査" }, .note = "Claude でいちばん能力が高い。要求の高い推論と、何時間も続くエージェントの作業に向く" },
    .{ .agent = .claude, .model = "opus", .tags = &.{ "複雑なコード", "大きなリファクタリング", "画像の読み取り" }, .note = "長く続くコーディングと知識労働に向く。大きなリファクタリングや、画像を多く使う作業もこなす" },
    .{ .agent = .claude, .model = "sonnet", .tags = &.{ "範囲の決まったコード", "バグの修正", "データの分析" }, .note = "速さと賢さの釣り合いがよい。範囲のはっきりしたコーディングやバグの修正に向く" },
    .{ .agent = .claude, .model = "haiku", .tags = &.{ "高速", "低価格", "分類・抽出" }, .note = "いちばん速く安い。量の多い作業や、小さく分けた作業に向く" },
    .{ .agent = .codex, .model = "gpt-6.3-astra", .tags = &.{ "複雑なコード", "アプリ作り", "画面作り", "調査" }, .note = "Codex でいちばん能力が高い。要求の高いコーディング・アプリ作り・調査に向き、モックアップからの画面作りもこなす" },
    .{ .agent = .codex, .model = "gpt-6.2-sol", .tags = &.{ "高速", "日常のコード", "文章", "計画" }, .note = "速い。日常のコーディングと作業に向く" },
    .{ .agent = .codex, .model = "gpt-6.2-astra", .tags = &.{ "複雑なコード", "調査" }, .note = "前の世代の Astra。複雑なコーディングと調査に向く" },
    .{ .agent = .codex, .model = "gpt-6-astra", .tags = &.{"複雑なコード"}, .note = "前の世代の Astra。複雑なコーディングと専門の作業に向く" },
    .{ .agent = .codex, .model = "gpt-6.1-sol", .tags = &.{"日常のコード"}, .note = "前の世代の Sol。日常のコーディングと作業に向く" },
    .{ .agent = .codex, .model = "gpt-6.1-terra", .tags = &.{ "高効率", "画像の読み取り", "画面の操作" }, .note = "効率がよい。画像の読み取りと画面の操作が得意" },
    .{ .agent = .codex, .model = "gpt-6-luna", .tags = &.{ "高速", "低価格", "要約・抽出" }, .note = "速く安い。範囲の決まった作業や、量の多い要約・抽出に向く" },
    .{ .agent = .antigravity, .model = "gemini-4-carbon", .tags = &.{ "長時間の作業", "複雑なコード", "知識労働" }, .note = "Gemini でいちばん能力が高い。長く続くソフトウェア開発と知識労働に向く" },
    .{ .agent = .antigravity, .model = "gemini-4-neon", .tags = &.{ "リポジトリ全体の編集", "デバッグ", "リファクタリング" }, .note = "日々の要求の高い作業に向く。リポジトリ全体の編集・デバッグ・リファクタリングをこなす" },
    .{ .agent = .antigravity, .model = "gemini-4-hydrogen", .tags = &.{ "高速", "日常の作業" }, .note = "速い。日々の作業をすばやく片付けるのに向く" },
    .{ .agent = .antigravity, .model = "gemini-helium", .tags = &.{ "高速", "高効率", "並列の作業" }, .note = "速く効率がよい。範囲を絞った作業や、並列に分けた小さな作業に向く" },
    .{ .agent = .antigravity, .model = "gemini-pro-orchestrator", .tags = &.{ "長時間の作業", "計画と実行の分担" }, .note = "計画の Gemini 4 Carbon と速い実行の Gemini 4 Hydrogen を組にして動く。長く続く作業に向く" },
};

/// The kinds of work: those of a change to code in their order, then the others. The first model and the effort level of
/// each of the former are the person's choice (4rtofl/Gasho.Epic#1736).
const ROLES = [_]Kind{
    .{
        .name = "コード調査",
        .recommended = .{ .effort = .low, .hard = null },
        .candidates = &.{
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .claude, .model = "fable" },
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .antigravity, .model = "gemini-4-carbon" },
            .{ .agent = .codex, .model = "gpt-6.2-astra" },
            .{ .agent = .codex, .model = "gpt-6-astra" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "sonnet" },
        },
    },
    .{
        .name = "設計",
        .recommended = .{ .effort = .high, .hard = null },
        .candidates = &.{
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "fable" },
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .antigravity, .model = "gemini-4-carbon" },
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .codex, .model = "gpt-6.2-astra" },
            .{ .agent = .codex, .model = "gpt-6-astra" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
            .{ .agent = .claude, .model = "sonnet" },
        },
    },
    .{
        .name = "設計レビュー",
        .recommended = .{ .effort = .medium, .hard = null },
        .candidates = &.{
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "fable" },
            .{ .agent = .codex, .model = "gpt-6.2-astra" },
            .{ .agent = .codex, .model = "gpt-6-astra" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
            .{ .agent = .claude, .model = "sonnet" },
        },
    },
    .{
        .name = "実装",
        .recommended = .{ .effort = .medium, .hard = .xhigh },
        .candidates = &.{
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .antigravity, .model = "gemini-4-carbon" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "sonnet" },
            .{ .agent = .codex, .model = "gpt-6.2-astra" },
            .{ .agent = .codex, .model = "gpt-6-astra" },
            .{ .agent = .codex, .model = "gpt-6.1-sol" },
        },
    },
    .{
        .name = "コードレビュー",
        .recommended = .{ .effort = .medium, .hard = null },
        .candidates = &.{
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "fable" },
            .{ .agent = .codex, .model = "gpt-6.2-astra" },
            .{ .agent = .codex, .model = "gpt-6-astra" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
            .{ .agent = .claude, .model = "sonnet" },
        },
    },
    .{
        .name = "UI・フロントエンド",
        .recommended = null,
        .candidates = &.{
            .{ .agent = .codex, .model = "gpt-6.3-astra" },
            .{ .agent = .claude, .model = "opus" },
            .{ .agent = .antigravity, .model = "gemini-4-carbon" },
            .{ .agent = .codex, .model = "gpt-6.1-terra" },
            .{ .agent = .antigravity, .model = "gemini-4-neon" },
            .{ .agent = .claude, .model = "sonnet" },
        },
    },
    .{
        .name = "軽量作業",
        .recommended = null,
        .candidates = &.{
            .{ .agent = .claude, .model = "haiku" },
            .{ .agent = .codex, .model = "gpt-6-luna" },
            .{ .agent = .antigravity, .model = "gemini-helium" },
            .{ .agent = .antigravity, .model = "gemini-4-hydrogen" },
            .{ .agent = .codex, .model = "gpt-6.1-terra" },
            .{ .agent = .claude, .model = "sonnet" },
            .{ .agent = .codex, .model = "gpt-6.2-sol" },
        },
    },
};

/// The shares used from which a model is spared: the person's choice (4rtofl/Gasho.Epic#1737).
pub const LIMITS: p.OrchestrationDefaultsLimits = .{ .worker = 90, .commander = 95 };

/// All of the data above, as the Gasho server is told it (capabilities' orchestrationDefaults).
pub fn defaults(a: Allocator) Allocator.Error!p.OrchestrationDefaults {
    const models = try a.alloc(p.OrchestrationProfile, PROFILES.len);
    for (PROFILES, models) |x, *m| m.* = .{ .agent = x.agent, .model = x.model, .tags = x.tags, .note = x.note };
    const roles = try a.alloc(p.OrchestrationDefaultsRolesItem, ROLES.len);
    for (ROLES, roles) |r, *o| o.* = .{ .name = r.name, .recommended = r.recommended, .candidates = r.candidates };
    return .{ .models = models, .roles = roles, .limits = LIMITS };
}

/// A kind of work, and the models to give it to, the best first.
pub const Role = struct {
    name: []const u8,
    /// Of the candidates without one of their own.
    effort: p.OrchestrationEffort,
    /// What "recommended" is for one of Gasho's own, whatever the person changed of it.
    recommended: ?p.OrchestrationDefaultsRolesItemRecommended,
    candidates: []const p.OrchestrationCandidate,
};

/// What the orchestration tools go by: the data above, with what the person changed of it over it.
pub const Guide = struct {
    /// The person's first: the first of a model is the one that holds.
    profiles: []const p.OrchestrationProfile,
    roles: []Role,
    limits: p.OrchestrationDefaultsLimits,
    /// What the person starts a session with the orchestration tools with, when they chose that.
    commander: ?p.OrchestrationSettingsCommander,

    /// The settings are the same for every working server, and may come from another version's roles and effort
    /// levels: a role that is not Gasho's and has no candidates is one that no model is there for, and an effort level
    /// not known here is as absent. What is returned points into `settings` and `a`.
    pub fn init(a: Allocator, settings: p.OrchestrationSettings) Allocator.Error!Guide {
        const own = try defaults(a);
        const profiles = try std.mem.concat(a, p.OrchestrationProfile, &.{ settings.models orelse &.{}, own.models });
        var roles: std.ArrayList(Role) = .empty;
        for (own.roles) |r| {
            const candidates = try a.alloc(p.OrchestrationCandidate, r.candidates.len);
            for (r.candidates, candidates) |m, *c| c.* = .{ .agent = m.agent, .account = m.account, .model = m.model };
            try roles.append(a, .{ .name = r.name, .effort = .recommended, .recommended = r.recommended, .candidates = candidates });
        }
        for (settings.roles orelse &.{}) |set| {
            var at: usize = roles.items.len;
            for (roles.items, 0..) |r, i| {
                if (std.mem.eql(u8, r.name, set.name)) {
                    at = i;
                    break;
                }
            }
            if (at == roles.items.len) try roles.append(a, .{ .name = set.name, .effort = .recommended, .recommended = null, .candidates = &.{} });
            const slot = &roles.items[at];
            if (set.effort) |e| if (e != .unrecognized) {
                slot.effort = e;
            };
            if (set.candidates) |given| {
                const candidates = try a.dupe(p.OrchestrationCandidate, given);
                for (candidates) |*c| if (c.effort) |e| if (e == .unrecognized) {
                    c.effort = null;
                };
                slot.candidates = candidates;
            }
        }
        const set: p.OrchestrationLimits = settings.limits orelse .{};
        return .{
            .profiles = profiles,
            .roles = roles.items,
            .limits = .{ .worker = share(set.worker, LIMITS.worker), .commander = share(set.commander, LIMITS.commander) },
            .commander = settings.commander,
        };
    }

    fn share(set: ?i64, own: i64) i64 {
        const x = set orelse return own;
        return if (x >= 1 and x <= 100) x else own;
    }

    /// What the model `model` of `agent` is good at, run with `account` (null: the agent's default).
    pub fn profile(g: *const Guide, agent: AgentKind, account: ?[]const u8, model: []const u8) ?*const p.OrchestrationProfile {
        for (g.profiles) |*x| {
            if (x.agent != agent or !std.mem.eql(u8, x.model, model)) continue;
            const same = if (x.account) |l| (if (account) |r| std.mem.eql(u8, l, r) else false) else account == null;
            if (same) return x;
        }
        return null;
    }

    /// The role called `name`.
    pub fn role(g: *const Guide, name: []const u8) ?*const Role {
        for (g.roles) |*r| if (std.mem.eql(u8, r.name, name)) return r;
        return null;
    }
};
