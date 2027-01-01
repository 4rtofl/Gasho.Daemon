// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The accounts of Claude Code, Codex and Antigravity saved on this working server (accounts.rs, 4rtofl/Gasho.Daemon#132):
//! several of each, one of them the default, which the sessions started from now on use. Logging in and out goes through
//! the agents' own CLIs; Gasho never handles a token.
//!
//! The account "home" is the login each agent had before, used as it is. Each account added from Gasho has a folder of
//! its own in the state folder (accounts/<agent>/<id>/), given to its sessions as CLAUDE_CONFIG_DIR, CODEX_HOME or HOME.
//! Only its login is its own: every other entry is a symbolic link to the one of "home". An account of Claude Code may also
//! be an API connection (accounts/api.zig). Logging in to an account that is listed already renews its login
//! (accounts/again.zig).
//!
//! What a function returns lives in the arena it is given.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const why_mod = @import("../base/why.zig");
const Why = why_mod.Why;
const clone = @import("../base/clone.zig").clone;
const log = @import("../base/log.zig").log;
const p = @import("../proto/protocol.zig");
const terminal_env = @import("../session/terminal_env.zig");
const model_catalog = @import("../session/model_catalog.zig");
const randomUuid = @import("../session/permissions.zig").randomUuid;

pub const api = @import("accounts/api.zig");
pub const guard = @import("accounts/guard.zig");
pub const memory = @import("accounts/memory.zig");
pub const codex_acp = @import("accounts/codex_acp.zig");
const again = @import("accounts/again.zig");
const whyNot = @import("orchestration_state.zig").whyNot;
const PtyChild = @import("accounts/pty.zig").PtyChild;
const StdioRpc = @import("accounts/stdio_rpc.zig").StdioRpc;

pub const ApiConn = api.ApiConn;
pub const OTHER_LOGINS = api.OTHER_LOGINS;
pub const isApiEnv = api.isApiEnv;
pub const keyOf = api.keyOf;
pub const redacted = guard.redacted;
pub const tooWide = guard.tooWide;
pub const MEMORY_SETTING = memory.MEMORY_SETTING;

/// The account each agent had before Gasho saved accounts.
pub const HOME = "home";
/// The most accounts of an agent, "home" among them.
pub const MAX_ACCOUNTS: usize = 20;
/// How long account.login.start waits for the CLI to give the URL.
const URL_WAIT: i64 = 10_000;
/// How long account.login.code waits for the login to end once the code is typed.
const CODE_WAIT: i64 = 30_000;
/// How long a command that reads or ends a login may take.
pub const COMMAND_TIMEOUT: i64 = 15_000;

/// What Claude Code's sessions of an account keep apart from "home": its login.
pub const CLAUDE_OWN = [2][]const u8{ ".credentials.json", ".claude.json" };
/// What the person answered Claude Code at its first start, in its .claude.json.
const CLAUDE_FIRST_START = [16][]const u8{
    // The theme and the login.
    "hasCompletedOnboarding",
    "lastOnboardingVersion",
    // Claude in Chrome: its first screen, and whether sessions use the browser.
    "hasCompletedClaudeInChromeOnboarding",
    "claudeInChromeDefaultEnabled",
    // Notices seen.
    "hasSeenAutoModeEntryWarning",
    "hasSeenAutoModeOutsideReadPrompt",
    "hasSeenTasksHint",
    "lastReleaseNotesSeen",
    "lastClawdEntranceVersion",
    "hasUsedRemoteControl",
    // How this machine's Claude Code was installed and is updated: one for every account.
    "autoUpdates",
    "autoUpdatesProtectedForNative",
    "installMethod",
    // Done once to the plugins and settings, which every account's folder links to.
    "officialMarketplaceAutoInstallAttempted",
    "officialMarketplaceAutoInstalled",
    "opusProMigrationComplete",
};
/// The folders of "home" where gasho-daemon reads Claude Code's conversations and running sessions.
const CLAUDE_READ = [2][]const u8{ "projects", "sessions" };
/// What Codex's sessions of an account keep apart from "home": its login, and the socket of its app-server.
pub const CODEX_OWN = [2][]const u8{ "auth.json", "app-server-control" };
/// Where agy keeps its login and state, under HOME.
pub const AGY_DIR = ".gemini/antigravity-cli";
/// What agy's processes of an account keep apart from "home", at each level of its HOME.
pub const Level = struct { dir: []const u8, own: []const []const u8 };
const AGY_LEVELS = [3]Level{
    .{ .dir = "", .own = &.{".gemini"} },
    .{ .dir = ".gemini", .own = &.{"antigravity-cli"} },
    .{ .dir = AGY_DIR, .own = &.{ "antigravity-oauth-token", "cache" } },
};
/// What makes agy keep its login in a file under HOME, not in the OS's keyring.
pub const AGY_FILE_TOKEN: util.EnvVar = .{ "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1" };
/// What agy shows when it waits for the code its page shows.
pub const AGY_ASKS = "Paste the authorization code";
/// What Claude Code shows when it waits for the code its page shows.
pub const CLAUDE_ASKS = "Paste code";

/// Where the API connections of conversations are kept, in the state folder.
const API_CONVERSATIONS = "accounts/api-conversations.json";
/// The empty folder, in the state folder, where an agent is asked for the models it offers.
pub const CATALOG_DIR = "model-catalog";
/// How long the models Claude Code offers an account are kept before they are asked again.
const CATALOG_MAX_AGE_MS: i64 = 24 * 3_600_000;
/// After an account's models could not be read, how long until they are asked again.
const CATALOG_RETRY_MS: i64 = 3_600_000;

pub const NO_LOGIN = "このログインは終わっています。もう一度ログインを始めてください。";
pub const NO_ACCOUNT = "このアカウントは保存されていません。";
const NO_SAVE = "アカウントの設定を保存できませんでした。";
pub const NO_KEY = "このセッションの API 接続のキーを読めません。Gasho で API 接続を足し直してください。";

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The agents whose accounts are saved.
pub const Agent = enum {
    claude,
    codex,
    antigravity,

    pub const all = [3]Agent{ .claude, .codex, .antigravity };

    pub fn of(kind: p.AgentKind) ?Agent {
        return switch (kind) {
            .claude => .claude,
            .codex => .codex,
            .antigravity => .antigravity,
            else => null,
        };
    }

    pub fn name(a: Agent) []const u8 {
        return @tagName(a);
    }

    pub fn label(a: Agent) []const u8 {
        return switch (a) {
            .claude => "Claude Code",
            .codex => "Codex",
            .antigravity => "Antigravity",
        };
    }

    /// The levels of an account's folder, each with what is its own there: every other entry is a link to "home"'s.
    pub fn levels(a: Agent) []const Level {
        return switch (a) {
            .claude => &.{.{ .dir = "", .own = &CLAUDE_OWN }},
            .codex => &.{.{ .dir = "", .own = &CODEX_OWN }},
            .antigravity => &AGY_LEVELS,
        };
    }

    /// The file of an account's login, in its folder.
    pub fn loginFile(a: Agent) []const u8 {
        return switch (a) {
            .claude => ".credentials.json",
            .codex => "auth.json",
            .antigravity => ".gemini/antigravity-cli/antigravity-oauth-token",
        };
    }

    pub fn variable(a: Agent) []const u8 {
        return switch (a) {
            .claude => "CLAUDE_CONFIG_DIR",
            .codex => "CODEX_HOME",
            .antigravity => "HOME",
        };
    }

    /// What its page shows the CLI waiting for, when its login takes a code.
    pub fn asks(a: Agent) []const u8 {
        return if (a == .antigravity) AGY_ASKS else CLAUDE_ASKS;
    }
};

// ---- accounts.json ----------------------------------------------------------------------------------------------------

/// The ids of a login (again.zig).
pub const Identity = []const []const u8;
pub fn Map(comptime V: type) type {
    return std.array_hash_map.String(V);
}

pub const SavedAgent = struct {
    default: []const u8 = HOME,
    accounts: []const []const u8 = &.{},
    /// The accounts among `accounts` that are API connections (Claude Code's only), by id.
    api: Map(ApiConn) = .empty,
    /// The accounts last judged to be in the Cyber Verification Program (Claude Code's only), "home" among them maybe.
    cvp: Map(void) = .empty,
    /// Whose login each of `accounts` has, by id, where that was told when it was saved.
    identities: Map(Identity) = .empty,
    /// The other names an account's folder is or was given to its sessions by, the one given now last.
    names: Map([]const []const u8) = .empty,
};

pub const Saved = struct {
    claude: SavedAgent = .{},
    codex: SavedAgent = .{},
    antigravity: SavedAgent = .{},

    pub fn of(s: *const Saved, agent: Agent) *const SavedAgent {
        return switch (agent) {
            .claude => &s.claude,
            .codex => &s.codex,
            .antigravity => &s.antigravity,
        };
    }

    pub fn ofMut(s: *Saved, agent: Agent) *SavedAgent {
        return switch (agent) {
            .claude => &s.claude,
            .codex => &s.codex,
            .antigravity => &s.antigravity,
        };
    }

    /// What can be trusted of a file read: ids that name a folder of their own, each once, at most MAX_ACCOUNTS with
    /// "home", and a default among them.
    pub fn cleaned(given: Saved, a: Allocator) Allocator.Error!Saved {
        var out = given;
        for (Agent.all) |agent| {
            const s = out.ofMut(agent);
            var seen: std.ArrayList([]const u8) = .empty;
            for (s.accounts) |id| {
                if (isAccountId(id) and !contains(seen.items, id) and seen.items.len + 1 < MAX_ACCOUNTS) try seen.append(a, id);
            }
            s.accounts = seen.items;
            var keep_api: Map(ApiConn) = .empty;
            for (s.api.keys(), s.api.values()) |id, conn| {
                if (agent == .claude and contains(s.accounts, id) and try conn.isValid(a)) try keep_api.put(a, id, conn);
            }
            s.api = keep_api;
            if (!std.mem.eql(u8, s.default, HOME) and (!contains(s.accounts, s.default) or s.api.contains(s.default))) s.default = HOME;
            var cvp: Map(void) = .empty;
            for (s.cvp.keys()) |id| {
                if (agent == .claude and (std.mem.eql(u8, id, HOME) or contains(s.accounts, id)) and !s.api.contains(id)) try cvp.put(a, id, {});
            }
            s.cvp = cvp;
            var identities: Map(Identity) = .empty;
            for (s.identities.keys(), s.identities.values()) |id, v| {
                if (contains(s.accounts, id) and !s.api.contains(id)) try identities.put(a, id, v);
            }
            s.identities = identities;
            var names: Map([]const []const u8) = .empty;
            for (s.names.keys(), s.names.values()) |id, list| {
                var kept: std.ArrayList([]const u8) = .empty;
                for (list) |n| if (isAccountId(n) and !contains(s.accounts, n)) try kept.append(a, n);
                if (agent == .claude and contains(s.accounts, id) and kept.items.len > 0) try names.put(a, id, kept.items);
            }
            s.names = names;
        }
        return out;
    }
};

pub fn contains(list: []const []const u8, x: []const u8) bool {
    for (list) |i| if (std.mem.eql(u8, i, x)) return true;
    return false;
}

/// An id of an account added from Gasho: a UUID, which names its folder.
pub fn isAccountId(id: []const u8) bool {
    if (id.len != 36) return false;
    for (id) |b| if (!std.ascii.isHex(b) and b != '-') return false;
    return true;
}

const ReadError = error{ Invalid, OutOfMemory };

/// serde's reading of accounts.json: unknown keys are ignored, a value of another type fails.
pub fn parseSaved(a: Allocator, text: []const u8) ReadError!Saved {
    const v = json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return error.Invalid,
    };
    if (v != .object) return error.Invalid;
    var s: Saved = .{};
    for (Agent.all) |agent| {
        const x = v.get(agent.name()) orelse continue;
        s.ofMut(agent).* = try parseAgent(a, x);
    }
    return s;
}

fn strings(a: Allocator, v: json.Value) ReadError![]const []const u8 {
    if (v != .array) return error.Invalid;
    const out = try a.alloc([]const u8, v.array.items.len);
    for (v.array.items, out) |x, *o| o.* = if (x == .string) x.string else return error.Invalid;
    return out;
}

fn parseAgent(a: Allocator, v: json.Value) ReadError!SavedAgent {
    if (v != .object) return error.Invalid;
    var s: SavedAgent = .{};
    const d = v.get("default") orelse return error.Invalid;
    if (d != .string) return error.Invalid;
    s.default = d.string;
    if (v.get("accounts")) |x| s.accounts = try strings(a, x);
    if (v.get("api")) |x| {
        if (x != .object) return error.Invalid;
        for (x.object.keys(), x.object.values()) |id, c| {
            if (c != .object) return error.Invalid;
            const field = struct {
                fn f(o: json.Value, k: []const u8) ReadError![]const u8 {
                    const y = o.get(k) orelse return error.Invalid;
                    return if (y == .string) y.string else error.Invalid;
                }
            }.f;
            var conn: ApiConn = .{ .name = try field(c, "name"), .url = try field(c, "url"), .model = try field(c, "model") };
            if (c.get("contextTokens")) |t| {
                if (t != .null) conn.context_tokens = json.Value.asU64(t) orelse return error.Invalid;
            }
            try s.api.put(a, id, conn);
        }
    }
    if (v.get("cvp")) |x| {
        for (try strings(a, x)) |id| try s.cvp.put(a, id, {});
    }
    if (v.get("identities")) |x| {
        if (x != .object) return error.Invalid;
        for (x.object.keys(), x.object.values()) |id, list| try s.identities.put(a, id, try strings(a, list));
    }
    if (v.get("names")) |x| {
        if (x != .object) return error.Invalid;
        for (x.object.keys(), x.object.values()) |id, list| try s.names.put(a, id, try strings(a, list));
    }
    return s;
}

fn sortedKeys(a: Allocator, keys: []const []const u8) Allocator.Error![]const []const u8 {
    const out = try a.dupe([]const u8, keys);
    std.mem.sort([]const u8, out, {}, struct {
        fn lt(_: void, x: []const u8, y: []const u8) bool {
            return std.mem.lessThan(u8, x, y);
        }
    }.lt);
    return out;
}

fn stringArray(a: Allocator, list: []const []const u8) Allocator.Error!json.Value {
    var out: json.Array = .empty;
    for (list) |s| try out.append(a, .{ .string = s });
    return .{ .array = out };
}

/// The JSON of accounts.json (BTreeMaps in the order of their keys, the empty ones left out).
pub fn savedJson(a: Allocator, s: Saved) Allocator.Error!json.Value {
    var top = json.empty_object;
    for (Agent.all) |agent| {
        const x = s.of(agent);
        var o = json.empty_object;
        try json.put(a, &o, "default", .{ .string = x.default });
        try json.put(a, &o, "accounts", try stringArray(a, x.accounts));
        if (x.api.count() > 0) {
            var m = json.empty_object;
            for (try sortedKeys(a, x.api.keys())) |id| {
                const c = x.api.get(id).?;
                var e = json.empty_object;
                try json.put(a, &e, "name", .{ .string = c.name });
                try json.put(a, &e, "url", .{ .string = c.url });
                try json.put(a, &e, "model", .{ .string = c.model });
                if (c.context_tokens) |n| try json.put(a, &e, "contextTokens", .{ .int = @intCast(n) });
                try json.put(a, &m, id, e);
            }
            try json.put(a, &o, "api", m);
        }
        if (x.cvp.count() > 0) try json.put(a, &o, "cvp", try stringArray(a, try sortedKeys(a, x.cvp.keys())));
        if (x.identities.count() > 0) {
            var m = json.empty_object;
            for (try sortedKeys(a, x.identities.keys())) |id| try json.put(a, &m, id, try stringArray(a, x.identities.get(id).?));
            try json.put(a, &o, "identities", m);
        }
        if (x.names.count() > 0) {
            var m = json.empty_object;
            for (try sortedKeys(a, x.names.keys())) |id| try json.put(a, &m, id, try stringArray(a, x.names.get(id).?));
            try json.put(a, &o, "names", m);
        }
        try json.put(a, &top, agent.name(), o);
    }
    return top;
}

// ---- what the CLIs say ------------------------------------------------------------------------------------------------

/// What the CLI said of an account.
pub const AccountState = struct {
    status: p.AgentStatus,
    email: ?[]const u8 = null,
    plan: ?[]const u8 = null,

    pub const unknown: AccountState = .{ .status = .unknown };

    pub fn eql(x: AccountState, y: AccountState) bool {
        return x.status == y.status and eqlOpt(x.email, y.email) and eqlOpt(x.plan, y.plan);
    }
};

pub fn eqlOpt(x: ?[]const u8, y: ?[]const u8) bool {
    if (x) |a| return if (y) |b| std.mem.eql(u8, a, b) else false;
    return y == null;
}

/// A plan as the Gasho server takes it: a short name in lowercase letters (`^[a-z][a-z0-9_-]{0,31}$`).
pub fn planOf(plan: ?[]const u8) ?[]const u8 {
    const x = plan orelse return null;
    if (x.len > 32 or x.len == 0 or !std.ascii.isLower(x[0])) return null;
    for (x) |b| if (!std.ascii.isLower(b) and !std.ascii.isDigit(b) and b != '_' and b != '-') return null;
    return x;
}

/// An email address as the Gasho server takes it: at most 320 bytes, with an "@".
pub fn emailOf(email: ?[]const u8) ?[]const u8 {
    const e = js.trim(email orelse return null);
    if (e.len == 0 or e.len > 320 or std.mem.findScalar(u8, e, '@') == null) return null;
    var view = std.unicode.Utf8View.init(e) catch return null;
    var it = view.iterator();
    while (it.nextCodepoint()) |c| if (api.isControl(c)) return null;
    return e;
}

/// What `claude auth status --json` says of an account; it exits with 1 when not logged in, and says so all the same.
pub fn claudeStateOf(a: Allocator, stdout: []const u8) Allocator.Error!AccountState {
    const v = json.parse(a, stdout) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return .unknown,
    };
    const logged_in = json.Value.asBool(v.get("loggedIn")) orelse return .unknown;
    if (!logged_in) return .{ .status = .loginRequired };
    return .{
        .status = .available,
        .email = emailOf(json.Value.asString(v.get("email"))),
        .plan = planOf(json.Value.asString(v.get("subscriptionType"))),
    };
}

/// The plan of Claude Code's account, of which `claude auth status` said `told`: the name Claude Code shows for it, in
/// lowercase, where that is a plan as the Gasho server takes it; "pro" is left to `told` alone.
pub fn claudePlan(a: Allocator, told: []const u8, shown: ?[]const u8) Allocator.Error![]const u8 {
    const lower = if (shown) |s| try std.ascii.allocLowerString(a, s) else null;
    const x = planOf(lower) orelse return told;
    if (std.mem.eql(u8, told, "pro") or std.mem.eql(u8, x, "pro")) return told;
    return x;
}

/// The name Claude Code shows for the plan of the claude.ai account it is signed in with, if it keeps one.
pub fn planDisplayName(a: Allocator, io: Io, claude_json: []const u8) Error!?[]const u8 {
    const text = fs.readText(a, io, claude_json) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return null,
    };
    const v = json.parse(a, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const account = v.get("oauthAccount") orelse return null;
    return json.Value.asString(account.get("planDisplayName"));
}

/// What Codex's account/read answers: a ChatGPT account with its email address and plan, a login with an API key, or none.
pub fn codexStateOf(answer: json.Value) AccountState {
    const account = answer.get("account") orelse return .unknown;
    return switch (account) {
        .null => .{ .status = .loginRequired },
        .object => .{
            .status = .available,
            .email = emailOf(json.Value.asString(account.get("email"))),
            .plan = planOf(json.Value.asString(account.get("planType"))),
        },
        else => .unknown,
    };
}

/// What `agy login --status` says of an account: 0 when logged in, 1 when not. It tells no plan.
pub fn agyStateOf(stdout: []const u8, code: ?i32) AccountState {
    const c = code orelse return .unknown;
    if (c == 1) return .{ .status = .loginRequired };
    if (c != 0) return .unknown;
    var lines = std.mem.splitScalar(u8, stdout, '\n');
    var found: ?[]const u8 = null;
    while (lines.next()) |l| {
        const t = js.trim(l);
        if (!std.mem.startsWith(u8, t, "Signed in as ")) continue;
        var words = std.mem.tokenizeAny(u8, t["Signed in as ".len..], " \t");
        found = std.mem.trimEnd(u8, words.next() orelse "", ".");
        break;
    }
    return .{ .status = .available, .email = emailOf(found) };
}

/// Picks the URL out of what a CLI wrote to its terminal: the first "https://…" of the text it shows.
pub fn urlIn(a: Allocator, output: []const u8) Allocator.Error!?[]const u8 {
    const text = try withoutEscapes(a, output);
    const at = std.mem.find(u8, text, "https://") orelse return null;
    var i: usize = at;
    while (i < text.len) {
        const n = std.unicode.utf8ByteSequenceLength(text[i]) catch break;
        const len = @min(n, text.len - i);
        const c = std.unicode.utf8Decode(text[i..][0..len]) catch break;
        if (api.isSpace(c) or api.isControl(c)) break;
        i += len;
    }
    const url = text[at..i];
    return if (url.len > "https://".len and url.len <= 2048) url else null;
}

/// `text` without the terminal's escape sequences (CSI, OSC) and carriage returns.
pub fn withoutEscapes(a: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < text.len) {
        const c = text[i];
        i += 1;
        if (c == 0x1b) {
            if (i >= text.len) break;
            const next = text[i];
            i += 1;
            if (next == '[') {
                while (i < text.len) {
                    const d = text[i];
                    i += 1;
                    if (d >= '@' and d <= '~') break;
                }
            } else if (next == ']') {
                while (i < text.len) {
                    const d = text[i];
                    i += 1;
                    if (d == 0x7) break;
                    if (d == 0x1b and i < text.len and text[i] == '\\') {
                        i += 1;
                        break;
                    }
                }
            } else {
                // The one character after the escape is dropped with it (all of its bytes).
                while (i < text.len and text[i] & 0xc0 == 0x80) i += 1;
            }
            continue;
        }
        if (c != '\r') try out.append(a, c);
    }
    return out.toOwnedSlice(a);
}

/// The last line with something on it, cut to 200 characters.
fn lastLine(a: Allocator, text: []const u8) Allocator.Error![]const u8 {
    var it = std.mem.splitBackwardsScalar(u8, text, '\n');
    while (it.next()) |l| {
        const t = js.trim(l);
        if (t.len == 0) continue;
        var i: usize = 0;
        var n: usize = 0;
        while (i < t.len and n < 200) : (n += 1) i += std.unicode.utf8ByteSequenceLength(t[i]) catch 1;
        return a.dupe(u8, t[0..@min(i, t.len)]);
    }
    return "";
}

/// What a login's CLI said last, as it may be logged: its terminal echoes the code typed (`code`), which goes with the
/// URL's query and whatever looks like a code.
pub fn said(a: Allocator, output: []const u8, code: ?[]const u8) Allocator.Error![]const u8 {
    var text = try withoutEscapes(a, output);
    if (code) |c| if (c.len > 0) {
        text = try std.mem.replaceOwned(u8, a, text, c, "…");
    };
    return redacted(a, try lastLine(a, text));
}

// ---- the folders ------------------------------------------------------------------------------------------------------

fn isLink(io: Io, path: []const u8) bool {
    var buf: [std.c.PATH_MAX]u8 = undefined;
    _ = Io.Dir.cwd().readLink(io, path, &buf) catch return false;
    return true;
}

/// symlink_metadata: whether something (a link too) is at `path`.
fn there(io: Io, path: []const u8) bool {
    _ = Io.Dir.cwd().statFile(io, path, .{ .follow_symlinks = false }) catch return false;
    return true;
}

const Entry = struct { name: []const u8, kind: Io.File.Kind };

/// The entries of `dir` (the ones a read_dir gives), or null when it is not there.
fn entries(a: Allocator, io: Io, dir: []const u8) !?[]Entry {
    var handle = Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch |e| switch (e) {
        error.FileNotFound => return null,
        else => return e,
    };
    defer handle.close(io);
    var out: std.ArrayList(Entry) = .empty;
    var it = handle.iterate();
    while (try it.next(io)) |e| try out.append(a, .{ .name = try a.dupe(u8, e.name), .kind = e.kind });
    return try out.toOwnedSlice(a);
}

/// Makes `dir` hold a link to each entry of `home` but those of `own`, for those it does not have yet, and takes away
/// its links to entries of `home` that are gone.
pub fn linkShared(a: Allocator, io: Io, home: []const u8, dir: []const u8, own: []const []const u8) !void {
    const list = try entries(a, io, home) orelse return;
    for (list) |e| {
        if (contains(own, e.name)) continue;
        const link = try std.fs.path.join(a, &.{ dir, e.name });
        if (there(io, link)) continue;
        try Io.Dir.cwd().symLink(io, try std.fs.path.join(a, &.{ home, e.name }), link, .{});
    }
    for (try entries(a, io, dir) orelse return error.FileNotFound) |e| {
        const path = try std.fs.path.join(a, &.{ dir, e.name });
        var buf: [std.c.PATH_MAX]u8 = undefined;
        const n = Io.Dir.cwd().readLink(io, path, &buf) catch continue;
        const target = buf[0..n];
        const inside = std.mem.startsWith(u8, target, home) and (target.len == home.len or target[home.len] == '/');
        if (inside and !fs.exists(io, path)) fs.removeQuietly(io, path);
    }
}

/// Takes from `dir` all but the entries of `own`. Nothing when `dir` is not there.
pub fn keepOnly(a: Allocator, io: Io, dir: []const u8, own: []const []const u8) !void {
    const list = try entries(a, io, dir) orelse return;
    for (list) |e| {
        if (contains(own, e.name)) continue;
        const path = try std.fs.path.join(a, &.{ dir, e.name });
        const s = Io.Dir.cwd().statFile(io, path, .{ .follow_symlinks = false }) catch continue;
        if (s.kind == .directory) try Io.Dir.cwd().deleteTree(io, path) else try Io.Dir.cwd().deleteFile(io, path);
    }
}

/// The JSON object in `file`; null when it is not there. The error does not tell what the file holds.
pub fn jsonObject(a: Allocator, io: Io, file: []const u8, why: *Why) Error!?json.Value {
    const text = fs.readFile(a, io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.FileNotFound => return null,
        else => return why.fail(a, "cannot read {s} {s}", .{ file, try why_mod.osError(a, e) }),
    };
    if (std.unicode.utf8ValidateSlice(text)) {
        if (json.parse(a, text)) |v| {
            if (v == .object) return v;
        } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
    }
    return why.fail(a, "{s} is not a JSON object", .{file});
}

/// Writes the .claude.json `own` of an account's folder: beside it (0600), then put in its place.
pub fn writeJson(a: Allocator, io: Io, own: []const u8, all: json.Value, why: *Why) Error!void {
    const dir = std.fs.path.dirname(own) orelse ".";
    const tmp = try std.fmt.allocPrint(a, "{s}/.claude.json.{s}.tmp", .{ dir, try randomUuid(a, io) });
    const text = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, all)});
    fs.writePrivate(io, tmp, text) catch |e| return writeFailed(a, io, own, tmp, e, why);
    fs.rename(io, tmp, own) catch |e| return writeFailed(a, io, own, tmp, e, why);
}

fn writeFailed(a: Allocator, io: Io, own: []const u8, tmp: []const u8, e: anyerror, why: *Why) Error {
    fs.removeQuietly(io, tmp);
    return why.fail(a, "cannot write {s} {s}", .{ own, try why_mod.osError(a, e) });
}

/// Adds to the .claude.json of an account's folder the answers to Claude Code's first start that "home" has and it does
/// not. What it has stays, and it is written only when an answer is added.
fn addFirstStartAnswers(a: Allocator, io: Io, home: []const u8, own: []const u8, why: *Why) Error!void {
    const answers = try jsonObject(a, io, home, why) orelse return;
    const kept = try jsonObject(a, io, own, why);
    var all = kept orelse json.empty_object;
    const before = all.object.count();
    for (CLAUDE_FIRST_START) |name| {
        if (all.object.contains(name)) continue;
        if (answers.get(name)) |answer| try json.put(a, &all, name, answer);
    }
    if (all.object.count() == before) return;
    try writeJson(a, io, own, all, why);
}

// ---- the accounts -----------------------------------------------------------------------------------------------------

pub const Options = struct {
    state_dir: []const u8,
    /// "home" of Claude Code (~/.claude, GASHO_CLAUDE_DIR).
    claude_home: []const u8,
    /// The .claude.json of Claude Code's "home".
    claude_json: []const u8,
    /// "home" of Codex: the CODEX_HOME gasho-daemon was given, if any (else ~/.codex).
    codex_home: ?[]const u8 = null,
    /// "home" of Antigravity: the home folder, which holds ~/.gemini.
    agy_home: []const u8,
    claude_bin: []const u8,
    codex_bin: []const u8,
    agy_bin: []const u8,
    /// codex-acp, which Codex's accounts are read and logged in with while the setting codex-acp is on and it is found;
    /// else, and without it, Codex's app-server.
    codex_acp: ?codex_acp.Start = null,
    /// Called whenever what is told of the accounts changes.
    changed: ?*const fn (?*anyopaque) void = null,
    changed_ctx: ?*anyopaque = null,
    /// How long a login may wait for the person, from its start.
    login_timeout_ms: i64 = 10 * 60 * 1000,
};

/// What ends the wait for a Codex login; shared by the login and its waiter.
pub const Cancel = struct {
    refs: std.atomic.Value(u32) = .init(1),
    flag: std.atomic.Value(bool) = .init(false),

    pub fn retain(c: *Cancel) *Cancel {
        _ = c.refs.fetchAdd(1, .monotonic);
        return c;
    }

    pub fn release(c: *Cancel, gpa: Allocator) void {
        if (c.refs.fetchSub(1, .acq_rel) == 1) gpa.destroy(c);
    }
};

/// A login under way.
pub const Login = struct {
    arena: std.heap.ArenaAllocator,
    agent: Agent,
    shown: p.AccountLogin,
    /// The account's folder, to be saved once the login is over. Null once it is another's to take away.
    id: []const u8,
    dir: ?[]const u8,
    /// Claude Code, Antigravity: its CLI, waiting for the code.
    pty: ?*PtyChild = null,
    /// Codex: what ends the wait for its app-server.
    cancel: ?*Cancel = null,
    /// The login ended (logged in, failed, given up): nothing more is sent to it.
    ended: bool = false,
};

const StateEntry = struct { agent: Agent, arena: std.heap.ArenaAllocator, state: AccountState };

const Catalog = struct {
    arena: std.heap.ArenaAllocator,
    /// When they were last asked (ms).
    at: i64,
    /// The login they were asked for (its email address and plan): another is asked again at once.
    email: ?[]const u8,
    plan: ?[]const u8,
    /// What it answered; null when it could not be read.
    models: ?[]const p.CatalogModel,
};

pub const Accounts = struct {
    gpa: Allocator,
    io: Io,
    arena: std.heap.ArenaAllocator,
    o: Options,
    mutex: Io.Mutex = .init,
    saved_arena: std.heap.ArenaAllocator,
    saved: Saved = .{},
    states: Map(*StateEntry) = .empty,
    logins: [3]?*Login = @splat(null),
    /// The API connection each conversation last ran with, by its session id (owned).
    api_conversations: Map([]u8) = .empty,
    /// One change of accounts.json at a time.
    saving: Io.Mutex = .init,
    /// The models Claude Code offers each account of it.
    catalogs: Map(*Catalog) = .empty,
    /// One reading of them at a time.
    catalog_reading: Io.Mutex = .init,
    /// The email address each account of Claude Code had when its models were last asked.
    catalog_people: Map(?[]u8) = .empty,
    /// The accounts of Claude Code logged in again, whose models are asked again at once.
    catalog_again: Map(void) = .empty,
    /// Codex's login waiters and the logins' time limits.
    tasks: Io.Group = .init,

    /// The accounts kept in accounts.json, without the folders of accounts it does not list.
    pub fn load(gpa: Allocator, io: Io, given: Options) Allocator.Error!*Accounts {
        const me = try gpa.create(Accounts);
        errdefer gpa.destroy(me);
        var arena: std.heap.ArenaAllocator = .init(gpa);
        errdefer arena.deinit();
        const o = try clone_options(arena.allocator(), given);
        me.* = .{ .gpa = gpa, .io = io, .arena = arena, .o = o, .saved_arena = .init(gpa) };
        const a = me.arena.allocator();
        var scratch: std.heap.ArenaAllocator = .init(gpa);
        defer scratch.deinit();
        const s = scratch.allocator();
        try guard.narrow(s, io, o.state_dir);
        const file = try std.fs.path.join(s, &.{ o.state_dir, "accounts.json" });
        if (fs.readText(me.saved_arena.allocator(), io, file)) |text| {
            if (parseSaved(me.saved_arena.allocator(), text)) |x| {
                me.saved = try x.cleaned(me.saved_arena.allocator());
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Invalid => log("cannot read {s}; only the accounts of home are used {s}", .{ file, try whyNot(s, text, e) }),
            }
        } else |_| {}
        const conv_file = try std.fs.path.join(s, &.{ o.state_dir, API_CONVERSATIONS });
        if (fs.readText(s, io, conv_file)) |text| {
            me.readConversations(s, text) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Invalid => log("cannot read " ++ API_CONVERSATIONS ++ " {s}", .{try whyNot(s, text, e)}),
            };
        } else |_| {}
        _ = a;
        for (Agent.all) |agent| {
            var listed: std.ArrayList([]const u8) = .empty;
            const saved = me.saved.of(agent);
            try listed.appendSlice(s, saved.accounts);
            for (saved.names.values()) |v| try listed.appendSlice(s, v);
            const folders = try me.root(s, agent);
            const list = entries(s, io, folders) catch continue orelse continue;
            for (list) |e| {
                if (isAccountId(e.name) and !contains(listed.items, e.name)) {
                    Io.Dir.cwd().deleteTree(io, try std.fs.path.join(s, &.{ folders, e.name })) catch {};
                }
            }
        }
        try again.linkNames(me, s);
        // The keys of API connections no longer saved.
        const keys = try me.keysDir(s);
        if (entries(s, io, keys) catch null) |list| for (list) |e| {
            if (!me.saved.claude.api.contains(e.name)) fs.removeQuietly(io, try std.fs.path.join(s, &.{ keys, e.name }));
        };
        return me;
    }

    fn clone_options(a: Allocator, o: Options) Allocator.Error!Options {
        var out = o;
        out.state_dir = try a.dupe(u8, o.state_dir);
        out.claude_home = try a.dupe(u8, o.claude_home);
        out.claude_json = try a.dupe(u8, o.claude_json);
        if (o.codex_home) |h| out.codex_home = try a.dupe(u8, h);
        out.agy_home = try a.dupe(u8, o.agy_home);
        out.claude_bin = try a.dupe(u8, o.claude_bin);
        out.codex_bin = try a.dupe(u8, o.codex_bin);
        out.agy_bin = try a.dupe(u8, o.agy_bin);
        return out;
    }

    fn readConversations(me: *Accounts, a: Allocator, text: []const u8) ReadError!void {
        const v = json.parse(a, text) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return error.Invalid,
        };
        if (v != .object) return error.Invalid;
        for (v.object.values()) |x| if (x != .string) return error.Invalid;
        for (v.object.keys(), v.object.values()) |k, x| {
            try me.api_conversations.put(me.gpa, try me.gpa.dupe(u8, k), try me.gpa.dupe(u8, x.string));
        }
    }

    /// Ends the waits and the CLIs of logins, and frees everything.
    pub fn deinit(me: *Accounts) void {
        for (&me.logins) |*slot| if (slot.*) |l| {
            if (l.cancel) |c| c.flag.store(true, .release);
        };
        me.tasks.cancel(me.io);
        for (&me.logins) |*slot| if (slot.*) |l| {
            me.freeLogin(l);
            slot.* = null;
        };
        for (me.states.keys(), me.states.values()) |k, v| {
            me.gpa.free(k);
            v.arena.deinit();
            me.gpa.destroy(v);
        }
        me.states.deinit(me.gpa);
        for (me.api_conversations.keys(), me.api_conversations.values()) |k, v| {
            me.gpa.free(k);
            me.gpa.free(v);
        }
        me.api_conversations.deinit(me.gpa);
        for (me.catalogs.keys(), me.catalogs.values()) |k, v| {
            me.gpa.free(k);
            v.arena.deinit();
            me.gpa.destroy(v);
        }
        me.catalogs.deinit(me.gpa);
        for (me.catalog_people.keys(), me.catalog_people.values()) |k, v| {
            me.gpa.free(k);
            if (v) |x| me.gpa.free(x);
        }
        me.catalog_people.deinit(me.gpa);
        for (me.catalog_again.keys()) |k| me.gpa.free(k);
        me.catalog_again.deinit(me.gpa);
        me.saved_arena.deinit();
        me.arena.deinit();
        me.gpa.destroy(me);
    }

    fn lock(me: *Accounts) void {
        me.mutex.lockUncancelable(me.io);
    }

    fn unlock(me: *Accounts) void {
        me.mutex.unlock(me.io);
    }

    fn keysDir(me: *const Accounts, a: Allocator) Allocator.Error![]const u8 {
        return std.fs.path.join(a, &.{ me.o.state_dir, "accounts", "api-keys" });
    }

    fn keyFile(me: *const Accounts, a: Allocator, id: []const u8) Allocator.Error![]const u8 {
        return std.fs.path.join(a, &.{ me.o.state_dir, "accounts", "api-keys", id });
    }

    /// The API connection `id` is, if it is one.
    pub fn apiOf(me: *Accounts, a: Allocator, id: []const u8) Allocator.Error!?ApiConn {
        me.lock();
        defer me.unlock();
        const c = me.saved.claude.api.get(id) orelse return null;
        return try clone(a, c);
    }

    /// Whether `id` is an API connection saved here.
    pub fn isApi(me: *Accounts, id: []const u8) bool {
        me.lock();
        defer me.unlock();
        return me.saved.claude.api.contains(id);
    }

    /// The API connection the conversation `session_id` last ran with, while that is saved.
    pub fn apiOfConversation(me: *Accounts, a: Allocator, session_id: []const u8) Allocator.Error!?[]const u8 {
        me.lock();
        defer me.unlock();
        const id = me.api_conversations.get(session_id) orelse return null;
        if (!me.saved.claude.api.contains(id)) return null;
        return try a.dupe(u8, id);
    }

    pub const Ran = struct { session_id: []const u8, account: ?[]const u8 };

    /// Remembers which of the conversations `ran` run with an API connection.
    pub fn noteConversations(me: *Accounts, ran: []const Ran) Allocator.Error!void {
        var scratch: std.heap.ArenaAllocator = .init(me.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        me.lock();
        defer me.unlock();
        var changed = false;
        for (ran) |r| {
            const api_id = if (r.account) |x| (if (me.saved.claude.api.contains(x)) x else null) else null;
            if (api_id) |x| {
                const g = try me.api_conversations.getOrPut(me.gpa, r.session_id);
                if (g.found_existing) {
                    if (std.mem.eql(u8, g.value_ptr.*, x)) continue;
                    me.gpa.free(g.value_ptr.*);
                } else g.key_ptr.* = try me.gpa.dupe(u8, r.session_id);
                g.value_ptr.* = try me.gpa.dupe(u8, x);
                changed = true;
            } else if (me.api_conversations.fetchSwapRemove(r.session_id)) |kv| {
                me.gpa.free(kv.key);
                me.gpa.free(kv.value);
                changed = true;
            }
        }
        var i: usize = 0;
        while (i < me.api_conversations.count()) {
            if (me.saved.claude.api.contains(me.api_conversations.values()[i])) {
                i += 1;
                continue;
            }
            me.gpa.free(me.api_conversations.values()[i]);
            const k = me.api_conversations.keys()[i];
            me.api_conversations.swapRemoveAt(i);
            me.gpa.free(k);
            changed = true;
        }
        if (!changed) return;
        var o = json.empty_object;
        for (try sortedKeys(a, me.api_conversations.keys())) |k| {
            try json.put(a, &o, k, .{ .string = me.api_conversations.get(k).? });
        }
        const file = try std.fs.path.join(a, &.{ me.o.state_dir, API_CONVERSATIONS });
        const tmp = try fs.tmpWithExtension(a, file, "json.tmp");
        const text = try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, o)});
        const written = written: {
            fs.writePrivate(me.io, tmp, text) catch |e| break :written e;
            fs.rename(me.io, tmp, file) catch |e| break :written e;
            break :written {};
        };
        written catch |e| log("could not save {s} {s}", .{ file, try why_mod.osError(a, e) });
    }

    fn root(me: *const Accounts, a: Allocator, agent: Agent) Allocator.Error![]const u8 {
        return std.fs.path.join(a, &.{ me.o.state_dir, "accounts", agent.name() });
    }

    /// The folder of "home" of an agent.
    pub fn homeDir(me: *const Accounts, a: Allocator, agent: Agent) Allocator.Error![]const u8 {
        return switch (agent) {
            .claude => me.o.claude_home,
            .codex => me.o.codex_home orelse try std.fs.path.join(a, &.{ util.homeDir(), ".codex" }),
            .antigravity => me.o.agy_home,
        };
    }

    /// The folder of an account: that of "home", or its own.
    pub fn dir(me: *const Accounts, a: Allocator, agent: Agent, id: []const u8) Allocator.Error![]const u8 {
        if (std.mem.eql(u8, id, HOME)) return me.homeDir(a, agent);
        return std.fs.path.join(a, &.{ try me.root(a, agent), id });
    }

    /// What the agent's processes for an account run with besides gasho-daemon's own environment, cleaned.
    pub fn env(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Allocator.Error![]const util.EnvVar {
        if (!std.mem.eql(u8, id, HOME)) {
            const names = try again.folderNames(me, a, agent, id);
            const folder = try me.dir(a, agent, names[names.len - 1]);
            var out: std.ArrayList(util.EnvVar) = .empty;
            try out.append(a, .{ agent.variable(), folder });
            if (agent == .antigravity) try out.append(a, AGY_FILE_TOKEN);
            if (agent == .claude) if (try me.apiOf(a, id)) |conn| {
                // Without its key, Claude Code asks for a login: it is never given another's.
                const key = api.readKey(a, me.io, try me.keyFile(a, id)) orelse blk: {
                    log("cannot read the API key of {s}; its sessions start without one", .{id});
                    break :blk "";
                };
                for (try conn.env(a, key)) |v| if (v[1].len > 0) try out.append(a, v);
            };
            return out.toOwnedSlice(a);
        }
        if (agent == .codex) if (me.o.codex_home) |h| {
            const out = try a.alloc(util.EnvVar, 1);
            out[0] = .{ "CODEX_HOME", h };
            return out;
        };
        return &.{};
    }

    pub fn defaultId(me: *Accounts, a: Allocator, agent: Agent) Allocator.Error![]const u8 {
        me.lock();
        defer me.unlock();
        return a.dupe(u8, me.saved.of(agent).default);
    }

    /// `env` of the default account.
    pub fn defaultEnv(me: *Accounts, a: Allocator, agent: Agent) Allocator.Error![]const util.EnvVar {
        return me.env(a, agent, try me.defaultId(a, agent));
    }

    /// The account `id`, ready for a process of the agent to start with: `env`, with a link in its folder for each entry
    /// "home" has, and for Claude Code the answers to its first start.
    pub fn prepare(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Error![]const util.EnvVar {
        if (!std.mem.eql(u8, id, HOME)) {
            const folder = try me.dir(a, agent, id);
            if (agent == .claude) {
                // Where Claude Code never ran with "home", it would make these in the account's folder instead.
                for (CLAUDE_READ) |name| {
                    const shared = try std.fs.path.join(a, &.{ try me.homeDir(a, agent), name });
                    fs.makeDirs(me.io, shared, 0o700) catch |e| log("cannot make {s} {s}", .{ shared, try why_mod.osError(a, e) });
                }
            }
            me.linkHome(a, agent, folder) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
                else => log("cannot link {s} into {s} {s}", .{ try me.homeDir(a, agent), folder, try why_mod.osError(a, e) }),
            };
            if (agent == .claude) try me.answerFirstStart(a, folder);
        }
        return me.env(a, agent, id);
    }

    /// The memory folder to give a session of Claude Code's account `id` started in `cwd` with `env`. Null for "home".
    pub fn claudeMemoryDir(
        me: *Accounts,
        a: Allocator,
        id: []const u8,
        cwd: []const u8,
        session_env: *const std.array_hash_map.String([]const u8),
    ) Allocator.Error!?[]const u8 {
        if (std.mem.eql(u8, id, HOME)) return null;
        return memory.memoryDir(a, me.io, try me.homeDir(a, .claude), cwd, session_env);
    }

    /// Gives the folder of an account of Claude Code the answers "home" has to its first start.
    fn answerFirstStart(me: *Accounts, a: Allocator, folder: []const u8) Error!void {
        var why: Why = .{};
        const own = try std.fs.path.join(a, &.{ folder, ".claude.json" });
        addFirstStartAnswers(a, me.io, me.o.claude_json, own, &why) catch |e| switch (e) {
            error.Failed => log("cannot copy the answers to Claude Code's first start {s}", .{why.text}),
            else => return e,
        };
    }

    /// Makes the folder of an account hold a link to each entry of "home" but its own, at each level.
    pub fn linkHome(me: *Accounts, a: Allocator, agent: Agent, folder: []const u8) !void {
        const home = try me.homeDir(a, agent);
        for (agent.levels()) |level| {
            const here = if (level.dir.len == 0) folder else try std.fs.path.join(a, &.{ folder, level.dir });
            const there_ = if (level.dir.len == 0) home else try std.fs.path.join(a, &.{ home, level.dir });
            try fs.makeDirs(me.io, here, 0o700);
            try linkShared(a, me.io, there_, here, level.own);
        }
    }

    /// The .claude.json of Claude Code's account `id`.
    pub fn claudeJson(me: *Accounts, a: Allocator, id: []const u8) Allocator.Error![]const u8 {
        if (std.mem.eql(u8, id, HOME)) return me.o.claude_json;
        return std.fs.path.join(a, &.{ try me.dir(a, .claude, id), ".claude.json" });
    }

    /// The user's settings of Claude Code's account `id`.
    pub fn claudeSettings(me: *Accounts, a: Allocator, id: []const u8) Allocator.Error![]const u8 {
        return std.fs.path.join(a, &.{ try me.dir(a, .claude, id), "settings.json" });
    }

    fn statusOf(me: *Accounts, agent: Agent, id: []const u8) ?p.AgentStatus {
        var buf: [64]u8 = undefined;
        const k = stateKey(&buf, agent, id) orelse return null;
        me.lock();
        defer me.unlock();
        return if (me.states.get(k)) |e| e.state.status else null;
    }

    /// Whether a process of `agent` can run with the account `id` now, and why not.
    pub fn usable(me: *Accounts, a: Allocator, agent: Agent, id: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
        if (agent == .claude and me.isApi(id)) {
            if (api.readKey(a, me.io, try me.keyFile(a, id))) |k| if (k.len > 0) return;
            return why.fail(a, "{s}", .{NO_KEY});
        }
        if (me.statusOf(agent, id) == .loginRequired) {
            return why.fail(a, "このセッションのアカウントは、{s} にログインしていません。Gasho のアカウントの画面でログインし直してください。", .{agent.label()});
        }
    }

    /// The models Claude Code offers the account `id` of it, once read.
    pub fn catalog(me: *Accounts, a: Allocator, id: []const u8) Allocator.Error!?[]const p.CatalogModel {
        me.lock();
        defer me.unlock();
        const c = me.catalogs.get(id) orelse return null;
        const m = c.models orelse return null;
        return try clone(a, m);
    }

    /// Takes `status` as what the CLI said of the account `id` of `agent`: for the tests.
    pub fn setStatusForTests(me: *Accounts, agent: Agent, id: []const u8, status: p.AgentStatus) Allocator.Error!void {
        try me.putState(agent, id, .{ .status = status });
    }

    /// Takes `models` as what Claude Code offers the account `id` (null: it could not be read): for the tests.
    pub fn setCatalogForTests(me: *Accounts, id: []const u8, models: ?[]const p.CatalogModel) Allocator.Error!void {
        if (models) |m| return me.putCatalog(id, util.nowMs(), null, null, m);
        me.lock();
        defer me.unlock();
        me.removeCatalog(id);
    }

    fn stateKey(buf: []u8, agent: Agent, id: []const u8) ?[]const u8 {
        return std.fmt.bufPrint(buf, "{s}:{s}", .{ agent.name(), id }) catch null;
    }

    pub fn putState(me: *Accounts, agent: Agent, id: []const u8, st: AccountState) Allocator.Error!void {
        me.lock();
        defer me.unlock();
        try me.putStateLocked(agent, id, st);
    }

    fn putStateLocked(me: *Accounts, agent: Agent, id: []const u8, st: AccountState) Allocator.Error!void {
        var buf: [64]u8 = undefined;
        const k = stateKey(&buf, agent, id) orelse return;
        const e = try me.gpa.create(StateEntry);
        errdefer me.gpa.destroy(e);
        e.* = .{ .agent = agent, .arena = .init(me.gpa), .state = undefined };
        errdefer e.arena.deinit();
        e.state = try clone(e.arena.allocator(), st);
        const g = try me.states.getOrPut(me.gpa, k);
        if (g.found_existing) {
            g.value_ptr.*.arena.deinit();
            me.gpa.destroy(g.value_ptr.*);
        } else g.key_ptr.* = try me.gpa.dupe(u8, k);
        g.value_ptr.* = e;
    }

    fn removeStateAt(me: *Accounts, i: usize) void {
        const k = me.states.keys()[i];
        const e = me.states.values()[i];
        me.states.swapRemoveAt(i);
        me.gpa.free(k);
        e.arena.deinit();
        me.gpa.destroy(e);
    }

    fn removeState(me: *Accounts, agent: Agent, id: []const u8) void {
        var buf: [64]u8 = undefined;
        const k = stateKey(&buf, agent, id) orelse return;
        me.lock();
        defer me.unlock();
        if (me.states.getIndex(k)) |i| me.removeStateAt(i);
    }

    fn removeCatalog(me: *Accounts, id: []const u8) void {
        if (me.catalogs.fetchSwapRemove(id)) |kv| {
            me.gpa.free(kv.key);
            kv.value.arena.deinit();
            me.gpa.destroy(kv.value);
        }
    }

    fn putCatalog(me: *Accounts, id: []const u8, at: i64, email: ?[]const u8, plan_: ?[]const u8, models: ?[]const p.CatalogModel) Allocator.Error!void {
        const c = try me.gpa.create(Catalog);
        errdefer me.gpa.destroy(c);
        c.arena = .init(me.gpa);
        errdefer c.arena.deinit();
        const a = c.arena.allocator();
        c.at = at;
        c.email = try clone(a, email);
        c.plan = try clone(a, plan_);
        c.models = try clone(a, models);
        me.lock();
        defer me.unlock();
        me.removeCatalog(id);
        const k = try me.gpa.dupe(u8, id);
        errdefer me.gpa.free(k);
        try me.catalogs.put(me.gpa, k, c);
    }

    /// Reads the models Claude Code offers each of its accounts logged in when they are not known, a day old, or were read
    /// for another login (an hour after a failed read), or the account was logged in again. They tell whether the account
    /// is in the Cyber Verification Program. Tells whether what is told of the models or of the program changed.
    pub fn refreshCatalogs(me: *Accounts, now: i64) Error!bool {
        try me.catalog_reading.lock(me.io);
        defer me.catalog_reading.unlock(me.io);
        var scratch: std.heap.ArenaAllocator = .init(me.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const Login_ = struct { id: []const u8, email: ?[]const u8, plan: ?[]const u8 };
        var logged_in: std.ArrayList(Login_) = .empty;
        var logged_out: std.ArrayList([]const u8) = .empty;
        const ids_ = try me.ids(a, .claude);
        var changed = false;
        {
            me.lock();
            defer me.unlock();
            for (ids_) |id| {
                if (me.saved.claude.api.contains(id)) continue;
                var buf: [64]u8 = undefined;
                const e = me.states.get(stateKey(&buf, .claude, id) orelse continue) orelse continue;
                if (e.state.status != .available) continue;
                try logged_in.append(a, .{ .id = id, .email = try clone(a, e.state.email), .plan = try clone(a, e.state.plan) });
            }
            var i: usize = 0;
            while (i < me.catalogs.count()) {
                const k = me.catalogs.keys()[i];
                for (logged_in.items) |l| {
                    if (std.mem.eql(u8, l.id, k)) break;
                } else {
                    if (me.catalogs.values()[i].models != null) changed = true;
                    me.removeCatalog(k);
                    continue;
                }
                i += 1;
            }
            for (me.states.keys(), me.states.values()) |k, e| {
                // Not one whose login could not be read (Unknown).
                if (e.agent == .claude and e.state.status == .loginRequired) {
                    try logged_out.append(a, try a.dupe(u8, k["claude:".len..]));
                }
            }
        }
        for (logged_out.items) |id| if (try me.judgeCvp(id, false)) {
            changed = true;
        };
        for (logged_in.items) |login| {
            var kept_at: i64 = 0;
            var kept_same = false;
            var kept_models: ?[]const p.CatalogModel = null;
            var kept_any_models: ?[]const p.CatalogModel = null;
            var have_kept = false;
            var again_ = false;
            {
                me.lock();
                defer me.unlock();
                if (me.catalogs.get(login.id)) |k| {
                    have_kept = true;
                    kept_at = k.at;
                    kept_same = eqlOpt(k.email, login.email) and eqlOpt(k.plan, login.plan);
                    kept_any_models = try clone(a, k.models);
                    if (kept_same) kept_models = kept_any_models;
                }
                if (me.catalog_again.fetchSwapRemove(login.id)) |kv| {
                    me.gpa.free(kv.key);
                    again_ = true;
                }
            }
            const due = !have_kept or again_ or !kept_same or
                (if (kept_any_models == null) now - kept_at >= CATALOG_RETRY_MS else now - kept_at >= CATALOG_MAX_AGE_MS);
            if (!due) continue;
            const another_person = another: {
                me.lock();
                defer me.unlock();
                const g = try me.catalog_people.getOrPut(me.gpa, login.id);
                var other = false;
                if (g.found_existing) {
                    other = !eqlOpt(g.value_ptr.*, login.email);
                    if (g.value_ptr.*) |x| me.gpa.free(x);
                } else g.key_ptr.* = try me.gpa.dupe(u8, login.id);
                g.value_ptr.* = if (login.email) |x| try me.gpa.dupe(u8, x) else null;
                break :another other;
            };
            const env_ = try me.prepare(a, .claude, login.id);
            var why: Why = .{};
            const cwd = try std.fs.path.join(a, &.{ me.o.state_dir, CATALOG_DIR });
            var at = now;
            var models: ?[]const p.CatalogModel = null;
            if (model_catalog.read(a, me.io, me.o.claude_bin, env_, cwd, &why)) |m| {
                if (try me.judgeCvp(login.id, model_catalog.hasMythos(m))) changed = true;
                models = m;
            } else |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Canceled => return error.Canceled,
                error.Failed => {
                    log("could not read the models Claude Code offers the account {s} {s}", .{ login.id, why.text });
                    if (another_person and try me.judgeCvp(login.id, false)) changed = true;
                    // What was read for the same login stays, and is asked again in an hour.
                    if (kept_models) |m| {
                        at = now - CATALOG_MAX_AGE_MS + CATALOG_RETRY_MS;
                        models = m;
                    }
                },
            }
            if (!try sameCatalog(a, models, kept_any_models)) changed = true;
            try me.putCatalog(login.id, at, login.email, login.plan, models);
        }
        return changed;
    }

    fn sameCatalog(a: Allocator, x: ?[]const p.CatalogModel, y: ?[]const p.CatalogModel) Allocator.Error!bool {
        if (x == null or y == null) return (x == null) == (y == null);
        const s = try json.stringifyAlloc(a, try json.from(a, x.?));
        const t = try json.stringifyAlloc(a, try json.from(a, y.?));
        return std.mem.eql(u8, s, t);
    }

    /// The same person logged in again to Claude Code's account `id`: the models are asked again at once.
    pub fn loginRenewed(me: *Accounts, id: []const u8, email: ?[]const u8) Allocator.Error!void {
        me.lock();
        defer me.unlock();
        const g = try me.catalog_people.getOrPut(me.gpa, id);
        if (g.found_existing) {
            if (g.value_ptr.*) |x| me.gpa.free(x);
        } else g.key_ptr.* = try me.gpa.dupe(u8, id);
        g.value_ptr.* = if (email) |x| try me.gpa.dupe(u8, x) else null;
        if (!me.catalog_again.contains(id)) try me.catalog_again.put(me.gpa, try me.gpa.dupe(u8, id), {});
    }

    /// Whether `id` is an account of `agent` saved here.
    pub fn has(me: *Accounts, agent: Agent, id: []const u8) bool {
        if (std.mem.eql(u8, id, HOME)) return true;
        me.lock();
        defer me.unlock();
        return contains(me.saved.of(agent).accounts, id);
    }

    /// "home" and the accounts saved, in order.
    pub fn ids(me: *Accounts, a: Allocator, agent: Agent) Allocator.Error![]const []const u8 {
        me.lock();
        defer me.unlock();
        const saved = me.saved.of(agent).accounts;
        const out = try a.alloc([]const u8, saved.len + 1);
        out[0] = HOME;
        for (saved, out[1..]) |s, *o| o.* = try a.dupe(u8, s);
        return out;
    }

    /// The accounts of `claude`, `codex` and `antigravity`, as told to the Gasho server; the API connections without
    /// their URLs.
    pub fn machine(me: *Accounts, a: Allocator, claude: bool, codex: bool, antigravity: bool) Allocator.Error!p.MachineAccounts {
        return .{
            .claude = if (claude) try me.agentAccounts(a, .claude) else null,
            .codex = if (codex) try me.agentAccounts(a, .codex) else null,
            .antigravity = if (antigravity) try me.agentAccounts(a, .antigravity) else null,
        };
    }

    fn agentAccounts(me: *Accounts, a: Allocator, agent: Agent) Allocator.Error!p.AgentAccounts {
        // Read before the accounts: keepLogin takes the login off last, so with none here, what is read below has the
        // account it saved and its state (accounts.rs holds the states' lock over both).
        var login: ?p.AccountLogin = null;
        {
            me.lock();
            defer me.unlock();
            if (me.logins[@backingInt(agent)]) |l| login = try clone(a, l.shown);
        }
        const default = try me.defaultId(a, agent);
        const list = try me.ids(a, agent);
        const out = try a.alloc(p.AgentAccount, list.len);
        for (list, out) |id, *o| {
            if (agent == .claude) if (try me.apiOf(a, id)) |conn| {
                o.* = .{
                    .api = .{ .model = conn.model, .name = conn.name },
                    .default = false,
                    .id = id,
                    .status = .available,
                };
                continue;
            };
            var st: AccountState = .unknown;
            {
                var buf: [64]u8 = undefined;
                const k = stateKey(&buf, agent, id).?;
                me.lock();
                defer me.unlock();
                if (me.states.get(k)) |e| st = try clone(a, e.state);
            }
            o.* = .{
                .cvp = if (agent == .claude) me.cvp(id) else null,
                .default = std.mem.eql(u8, id, default),
                .email = st.email,
                .id = id,
                .model_catalog = if (agent == .claude) try me.catalog(a, id) else null,
                .plan = st.plan,
                .status = st.status,
            };
        }
        return .{ .accounts = out, .login = login };
    }

    /// What the CLI says of an account.
    pub fn readState(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Error!AccountState {
        const vars = try me.env(a, agent, id);
        var failure: util.RunError = .{};
        switch (agent) {
            .claude => {
                const out = me.command(a, me.o.claude_bin, &.{ "auth", "status", "--json" }, vars, &failure) catch |e| switch (e) {
                    error.Failed => failure.stdout,
                    else => return e,
                };
                var st = try claudeStateOf(a, out);
                if (st.plan) |said_| {
                    const shown = try planDisplayName(a, me.io, try me.claudeJson(a, id));
                    st.plan = try claudePlan(a, said_, shown);
                }
                return st;
            },
            .codex => return (try me.codexAcpState(a, id, vars)) orelse try me.codexServerState(a, id, vars),
            .antigravity => {
                const out = me.command(a, me.o.agy_bin, &.{ "login", "--status" }, vars, &failure) catch |e| switch (e) {
                    error.Failed => return agyStateOf(failure.stdout, failure.code),
                    else => return e,
                };
                return agyStateOf(out, 0);
            },
        }
    }

    /// Runs a command of an agent's CLI with gasho-daemon's cleaned environment and `vars` alone, in a group of its own.
    pub fn command(me: *Accounts, a: Allocator, bin: []const u8, args: []const []const u8, vars: []const util.EnvVar, failure: *util.RunError) util.Error![]const u8 {
        var all: std.ArrayList(util.EnvVar) = .empty;
        try all.appendSlice(a, try codexEnv(a, vars));
        try all.append(a, .{ "NO_COLOR", "1" });
        return util.run(a, me.io, bin, args, .{
            .timeout_ms = COMMAND_TIMEOUT,
            .max_buffer = 8 * 1024 * 1024,
            .env = all.items,
            .own_group = true,
            .clear_env = true,
        }, failure);
    }

    /// What Codex's app-server says of an account (account/read).
    fn codexServerState(me: *Accounts, a: Allocator, id: []const u8, vars: []const util.EnvVar) Error!AccountState {
        var why: Why = .{};
        const answer = me.codexRead(a, vars, "account/read", json.empty_object, &why) catch |e| switch (e) {
            error.Failed => {
                log("could not read Codex's account {s} {s}", .{ id, try redacted(a, why.text) });
                return .unknown;
            },
            else => return e,
        };
        return codexStateOf(answer);
    }

    /// A read of Codex's, from an app-server of its own on stdio for the account's CODEX_HOME.
    fn codexRead(me: *Accounts, a: Allocator, vars: []const util.EnvVar, method: []const u8, params: json.Value, why: *Why) Error!json.Value {
        const rpc = try StdioRpc.spawn(me.gpa, me.io, a, me.o.codex_bin, try codexEnv(a, vars), why);
        defer rpc.close();
        return rpc.request(a, method, params, COMMAND_TIMEOUT, why);
    }

    /// A process of codex-acp for the environment of an account, initialized: null while it is not to be used.
    fn codexAcp(me: *Accounts, a: Allocator, vars: []const util.EnvVar) Error!?codex_acp.Conn {
        const start = me.o.codex_acp orelse return null;
        var why: Why = .{};
        return codex_acp.Conn.open(a, start, try codexEnv(a, vars), &why) catch |e| switch (e) {
            error.Failed => {
                log("could not start codex-acp for an account; Codex's app-server is used {s}", .{try redacted(a, why.text)});
                return null;
            },
            else => return e,
        };
    }

    /// What codex-acp says of an account (auth/status): null when it is not used, or tells nothing in time.
    fn codexAcpState(me: *Accounts, a: Allocator, id: []const u8, vars: []const util.EnvVar) Error!?AccountState {
        var conn = try me.codexAcp(a, vars) orelse return null;
        defer conn.close();
        var why: Why = .{};
        const st = conn.state(a, COMMAND_TIMEOUT, &why) catch |e| switch (e) {
            error.Failed => {
                log("could not read Codex's account {s} with codex-acp {s}", .{ id, try redacted(a, why.text) });
                return null;
            },
            else => return e,
        };
        if (st == null) log("codex-acp did not tell the login of Codex's account {s} in time; its app-server is read", .{id});
        return st;
    }

    /// The plan of an account of `agent` as it was last read.
    pub fn plan(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Allocator.Error!?[]const u8 {
        var buf: [64]u8 = undefined;
        const k = stateKey(&buf, agent, id) orelse return null;
        me.lock();
        defer me.unlock();
        const e = me.states.get(k) orelse return null;
        return try clone(a, e.state.plan);
    }

    /// What codex-acp answers quota/status with for the account `id` of Codex, and its plan; null while codex-acp is not
    /// used. The limits are made of them by the Codex part (codex_limits.rs). Failed with why.
    pub const Quota = struct { quota: json.Value, plan: ?[]const u8 };
    pub fn readCodexQuota(me: *Accounts, a: Allocator, id: []const u8, why: *Why) Error!?Quota {
        const vars = try me.env(a, .codex, id);
        var conn = try me.codexAcp(a, vars) orelse return null;
        defer conn.close();
        var ignored: Why = .{};
        const told = conn.state(a, COMMAND_TIMEOUT, &ignored) catch |e| switch (e) {
            error.Failed => null,
            else => return e,
        };
        const plan_ = if (told) |s| s.plan else try me.plan(a, .codex, id);
        return .{ .quota = try conn.request(a, "quota/status", json.empty_object, COMMAND_TIMEOUT, why), .plan = plan_ };
    }

    /// Whether the account `id` of `agent` is logged in now, as its CLI says. An API connection is.
    pub fn loggedIn(me: *Accounts, a: Allocator, agent: Agent, id: []const u8) Error!bool {
        if (agent == .claude and me.isApi(id)) return true;
        return (try me.readState(a, agent, id)).status == .available;
    }

    /// Codex's answer to account/rateLimits/read for the account `id`.
    pub fn readCodexLimits(me: *Accounts, a: Allocator, id: []const u8, why: *Why) Error!json.Value {
        return me.codexRead(a, try me.env(a, .codex, id), "account/rateLimits/read", .null, why);
    }

    /// What `agy usage --json` printed for the account `id` of Antigravity, or why it printed nothing.
    pub fn readAgyUsage(me: *Accounts, a: Allocator, id: []const u8, why: *Why) Error![]const u8 {
        var failure: util.RunError = .{};
        return me.command(a, me.o.agy_bin, &.{ "usage", "--json" }, try me.env(a, .antigravity, id), &failure) catch |e| switch (e) {
            error.Failed => return why.fail(a, "{s}", .{js.trim(if (failure.stderr.len == 0) failure.message else failure.stderr)}),
            else => return e,
        };
    }

    /// Reads every account of `agent` again; tells whether what is told of them changed.
    pub fn refresh(me: *Accounts, agent: Agent) Error!bool {
        var scratch: std.heap.ArenaAllocator = .init(me.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const Read = struct { id: []const u8, state: AccountState };
        var read: std.ArrayList(Read) = .empty;
        // What was known as the reading began: only that is forgotten for an account not read. One a login saves
        // meanwhile, with its state, is not in what is read, and keeps it (accounts.rs forgets it: its tests run one
        // task at a time, and here the read and the login do run at once).
        var known: std.ArrayList([]const u8) = .empty;
        {
            me.lock();
            defer me.unlock();
            for (me.states.keys(), me.states.values()) |k, e| if (e.agent == agent) try known.append(a, try a.dupe(u8, k));
        }
        // An API connection has no login to read.
        for (try me.ids(a, agent)) |id| {
            if (agent == .claude and me.isApi(id)) continue;
            try read.append(a, .{ .id = id, .state = try me.readState(a, agent, id) });
        }
        me.lock();
        defer me.unlock();
        var count: usize = 0;
        for (me.states.values()) |e| if (e.agent == agent) {
            count += 1;
        };
        var changed = count != read.items.len;
        for (read.items) |r| {
            var buf: [64]u8 = undefined;
            const e = me.states.get(stateKey(&buf, agent, r.id).?);
            if (e == null or !e.?.state.eql(r.state)) changed = true;
        }
        for (known.items) |k| if (me.states.getIndex(k)) |i| me.removeStateAt(i);
        for (read.items) |r| try me.putStateLocked(agent, r.id, r.state);
        return changed;
    }

    /// Forgets what was read of `agent`'s accounts (it is not installed).
    pub fn forgetStates(me: *Accounts, agent: Agent) void {
        me.lock();
        defer me.unlock();
        var i: usize = 0;
        while (i < me.states.count()) {
            if (me.states.values()[i].agent == agent) me.removeStateAt(i) else i += 1;
        }
    }

    /// Applies `apply` to a copy of what is saved, takes it as what is saved, and writes accounts.json.
    pub fn save(me: *Accounts, ctx: anytype, comptime apply: fn (@TypeOf(ctx), Allocator, *Saved) Allocator.Error!void, why: *Why, a: Allocator) Error!void {
        try me.saving.lock(me.io);
        defer me.saving.unlock(me.io);
        var next: std.heap.ArenaAllocator = .init(me.gpa);
        var taken = false;
        defer if (!taken) next.deinit();
        const na = next.allocator();
        var copy: Saved = undefined;
        {
            me.lock();
            defer me.unlock();
            copy = try clone(na, me.saved);
        }
        try apply(ctx, na, &copy);
        const text = try json.prettyAlloc(a, try savedJson(a, copy));
        {
            me.lock();
            defer me.unlock();
            me.saved_arena.deinit();
            me.saved_arena = next;
            me.saved = copy;
            taken = true;
        }
        const file = try std.fs.path.join(a, &.{ me.o.state_dir, "accounts.json" });
        const tmp = try std.fs.path.join(a, &.{ me.o.state_dir, "accounts.json.tmp" });
        fs.write(me.io, tmp, try std.mem.concat(a, u8, &.{ text, "\n" }), .{ .mode = 0o600, .chmod = true }) catch |e| {
            return why.fail(a, "cannot write {s} {s}", .{ tmp, try why_mod.osError(a, e) });
        };
        fs.rename(me.io, tmp, file) catch |e| {
            return why.fail(a, "cannot write {s} {s}", .{ file, try why_mod.osError(a, e) });
        };
    }

    pub fn tellChanged(me: *Accounts) void {
        if (me.o.changed) |f| f(me.o.changed_ctx);
    }

    /// Makes `id` the default of `agent`. Gives whether it changed.
    pub fn setDefault(me: *Accounts, a: Allocator, agent: Agent, id: []const u8, why: *Why) Error!bool {
        if (!me.has(agent, id)) return why.fail(a, NO_ACCOUNT, .{});
        // What runs with the default needs a login of claude.ai.
        if (me.isApi(id)) return why.fail(a, "API 接続は、既定のアカウントにできません。", .{});
        if (std.mem.eql(u8, try me.defaultId(a, agent), id)) return false;
        const Ctx = struct {
            agent: Agent,
            id: []const u8,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                s.ofMut(c.agent).default = try na.dupe(u8, c.id);
            }
        };
        var inner: Why = .{};
        me.save(Ctx{ .agent = agent, .id = id }, Ctx.apply, &inner, a) catch |e| switch (e) {
            error.Failed => {
                log("{s}", .{inner.text});
                return why.fail(a, NO_SAVE, .{});
            },
            else => return e,
        };
        log("the default account of {s} is now {s}", .{ agent.label(), id });
        me.tellChanged();
        return true;
    }

    /// Whether Claude Code's account `id` is in the Cyber Verification Program, as last judged.
    pub fn cvp(me: *Accounts, id: []const u8) bool {
        me.lock();
        defer me.unlock();
        return me.saved.claude.cvp.contains(id);
    }

    /// Takes Claude Code's account `id` to be in the Cyber Verification Program or not. Gives whether it changed.
    fn judgeCvp(me: *Accounts, id: []const u8, enabled: bool) Error!bool {
        if (me.cvp(id) == enabled or !me.has(.claude, id) or me.isApi(id)) return false;
        var scratch: std.heap.ArenaAllocator = .init(me.gpa);
        defer scratch.deinit();
        const a = scratch.allocator();
        const Ctx = struct {
            id: []const u8,
            enabled: bool,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                if (c.enabled) {
                    try s.claude.cvp.put(na, try na.dupe(u8, c.id), {});
                } else _ = s.claude.cvp.swapRemove(c.id);
            }
        };
        var why: Why = .{};
        // It holds until gasho-daemon starts again all the same.
        me.save(Ctx{ .id = id, .enabled = enabled }, Ctx.apply, &why, a) catch |e| switch (e) {
            error.Failed => log("{s}", .{why.text}),
            else => return e,
        };
        log("the account {s} of Claude Code is now taken to be {s} the Cyber Verification Program", .{ id, if (enabled) "in" else "out of" });
        return true;
    }

    /// Logs an account out with the agent's CLI. One added from Gasho is then forgotten, with its folder. Gives whether
    /// the default changed (to "home").
    pub fn logout(me: *Accounts, a: Allocator, agent: Agent, id: []const u8, why: *Why) Error!bool {
        if (!me.has(agent, id)) return why.fail(a, NO_ACCOUNT, .{});
        // Forced, a logout would forget one that sessions use: `account remove` refuses that.
        if (me.isApi(id)) return why.fail(a, "API 接続はログアウトできません。working server で gasho-daemon account remove {s} を使って消してください。", .{id});
        const vars = try me.env(a, agent, id);
        const bin: []const u8, const args: []const []const u8 = switch (agent) {
            .claude => .{ me.o.claude_bin, &.{ "auth", "logout" } },
            .codex => .{ me.o.codex_bin, &.{"logout"} },
            .antigravity => .{ me.o.agy_bin, &.{"logout"} },
        };
        // Over codex-acp, its logout.
        var failed: ?[]const u8 = null;
        var over_acp: ?codex_acp.Conn = if (agent == .codex) try me.codexAcp(a, vars) else null;
        if (over_acp) |*conn| {
            defer conn.close();
            var inner: Why = .{};
            _ = conn.request(a, "logout", json.empty_object, COMMAND_TIMEOUT, &inner) catch |e| switch (e) {
                error.Failed => failed = inner.text,
                else => return e,
            };
        } else {
            var failure: util.RunError = .{};
            _ = me.command(a, bin, args, vars, &failure) catch |e| switch (e) {
                error.Failed => failed = failure.message,
                else => return e,
            };
        }
        // agy logs "home" out of the OS's keyring first, and fails where there is none even when its login is the file.
        if (agent == .antigravity and std.mem.eql(u8, id, HOME) and failed != null) {
            var failure: util.RunError = .{};
            if (me.command(a, bin, args, &.{AGY_FILE_TOKEN}, &failure)) |_| {
                failed = null;
            } else |e| if (e != error.Failed) return e;
        }
        if (failed) |message| {
            // A folder of Gasho's is taken away all the same: its login goes with it.
            if (std.mem.eql(u8, id, HOME)) {
                log("could not log {s} out {s}", .{ agent.label(), try redacted(a, message) });
                return why.fail(a, "{s} からログアウトできませんでした。", .{agent.label()});
            }
            log("{s} did not log {s} out; its folder is taken away {s}", .{ agent.label(), id, try redacted(a, message) });
        }
        // The logins it had under the other names of its folder.
        const names = try again.folderNames(me, a, agent, id);
        for (names[0 .. names.len - 1]) |name| {
            const other = [_]util.EnvVar{.{ agent.variable(), try me.dir(a, agent, name) }};
            var failure: util.RunError = .{};
            _ = me.command(a, bin, args, &other, &failure) catch |e| switch (e) {
                error.Failed => log("{s} did not log {s} out of an older login {s}", .{ agent.label(), id, try redacted(a, failure.message) }),
                else => return e,
            };
        }
        const was_default = std.mem.eql(u8, try me.defaultId(a, agent), id);
        if (std.mem.eql(u8, id, HOME)) {
            try me.putState(agent, id, .{ .status = .loginRequired });
            if (agent == .claude) {
                // Logged in again, also as the same person, its models are read again and tell of the program.
                {
                    me.lock();
                    defer me.unlock();
                    me.removeCatalog(id);
                }
                _ = try me.judgeCvp(id, false);
            }
        } else {
            const Ctx = struct {
                agent: Agent,
                id: []const u8,
                fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                    const x = s.ofMut(c.agent);
                    var keep: std.ArrayList([]const u8) = .empty;
                    for (x.accounts) |i| if (!std.mem.eql(u8, i, c.id)) try keep.append(na, i);
                    x.accounts = keep.items;
                    _ = x.cvp.swapRemove(c.id);
                    _ = x.identities.swapRemove(c.id);
                    _ = x.names.swapRemove(c.id);
                    if (std.mem.eql(u8, x.default, c.id)) x.default = HOME;
                }
            };
            var inner: Why = .{};
            me.save(Ctx{ .agent = agent, .id = id }, Ctx.apply, &inner, a) catch |e| switch (e) {
                error.Failed => {
                    log("{s}", .{inner.text});
                    return why.fail(a, NO_SAVE, .{});
                },
                else => return e,
            };
            me.removeState(agent, id);
            for (names[1..]) |name| fs.removeQuietly(me.io, try me.dir(a, agent, name));
            const folder = try me.dir(a, agent, id);
            Io.Dir.cwd().deleteTree(me.io, folder) catch |e| log("cannot remove {s} {s}", .{ folder, try why_mod.osError(a, e) });
        }
        log("logged {s} out of {s}", .{ agent.label(), id });
        me.tellChanged();
        return was_default and !std.mem.eql(u8, id, HOME);
    }

    /// Saves an API connection with its key: a folder of its own that links to every entry of "home" but the login. Gives
    /// its id.
    pub fn addApi(me: *Accounts, a: Allocator, conn: ApiConn, key: []const u8, why: *Why) Error![]const u8 {
        if ((try me.ids(a, .claude)).len >= MAX_ACCOUNTS) return why.fail(a, "保存できるアカウントは {d} 個までです。", .{MAX_ACCOUNTS});
        const id = try randomUuid(a, me.io);
        const folder = try me.dir(a, .claude, id);
        const key_file = try me.keyFile(a, id);
        me.makeApiFolder(a, folder, key_file, key) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => {
                log("cannot make the folder {s} of an API connection {s}", .{ folder, try why_mod.osError(a, e) });
                Io.Dir.cwd().deleteTree(me.io, folder) catch {};
                fs.removeQuietly(me.io, key_file);
                return why.fail(a, "API 接続のフォルダーを用意できませんでした。", .{});
            },
        };
        const Ctx = struct {
            id: []const u8,
            conn: ApiConn,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                const x = &s.claude;
                const list = try na.alloc([]const u8, x.accounts.len + 1);
                @memcpy(list[0..x.accounts.len], x.accounts);
                list[x.accounts.len] = try na.dupe(u8, c.id);
                x.accounts = list;
                try x.api.put(na, list[list.len - 1], try clone(na, c.conn));
            }
        };
        var inner: Why = .{};
        me.save(Ctx{ .id = id, .conn = conn }, Ctx.apply, &inner, a) catch |e| switch (e) {
            error.Failed => {
                log("{s}", .{inner.text});
                Io.Dir.cwd().deleteTree(me.io, folder) catch {};
                fs.removeQuietly(me.io, key_file);
                return why.fail(a, NO_SAVE, .{});
            },
            else => return e,
        };
        log("saved an API connection of Claude Code ({s})", .{id});
        me.tellChanged();
        return id;
    }

    fn makeApiFolder(me: *Accounts, a: Allocator, folder: []const u8, key_file: []const u8, key: []const u8) !void {
        try fs.makeDirs(me.io, folder, 0o700);
        // Claude Code asks a folder without it to go through its first start: also where "home" never did.
        try fs.writePrivate(me.io, try std.fs.path.join(a, &.{ folder, ".claude.json" }), "{\"hasCompletedOnboarding\":true}\n");
        try me.answerFirstStart(a, folder);
        try linkShared(a, me.io, try me.homeDir(a, .claude), folder, &CLAUDE_OWN);
        try api.writeKey(a, me.io, key_file, key);
    }

    /// Forgets an API connection, with its folder and its key.
    pub fn removeApi(me: *Accounts, a: Allocator, id: []const u8, why: *Why) Error!void {
        if (!me.isApi(id)) return why.fail(a, "その API 接続は保存されていません。", .{});
        const Ctx = struct {
            id: []const u8,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                const x = &s.claude;
                var keep: std.ArrayList([]const u8) = .empty;
                for (x.accounts) |i| if (!std.mem.eql(u8, i, c.id)) try keep.append(na, i);
                x.accounts = keep.items;
                _ = x.api.swapRemove(c.id);
            }
        };
        var inner: Why = .{};
        me.save(Ctx{ .id = id }, Ctx.apply, &inner, a) catch |e| switch (e) {
            error.Failed => {
                log("{s}", .{inner.text});
                return why.fail(a, NO_SAVE, .{});
            },
            else => return e,
        };
        const folder = try me.dir(a, .claude, id);
        Io.Dir.cwd().deleteTree(me.io, folder) catch |e| log("cannot remove {s} {s}", .{ folder, try why_mod.osError(a, e) });
        const key_file = try me.keyFile(a, id);
        Io.Dir.cwd().deleteFile(me.io, key_file) catch |e| log("cannot remove {s} {s}", .{ key_file, try why_mod.osError(a, e) });
        log("removed the API connection {s}", .{id});
        me.tellChanged();
    }

    // ---- logins -------------------------------------------------------------------------------------------------------

    fn freeLogin(me: *Accounts, l: *Login) void {
        if (l.pty) |c| c.release();
        if (l.cancel) |c| c.release(me.gpa);
        l.arena.deinit();
        me.gpa.destroy(l);
    }

    /// Stops a login's CLI, and takes its folder away.
    fn endLogin(me: *Accounts, l: *Login) void {
        if (l.pty) |c| c.kill();
        if (l.cancel) |c| c.flag.store(true, .release);
        if (l.dir) |d| Io.Dir.cwd().deleteTree(me.io, d) catch {};
        me.freeLogin(l);
    }

    fn slotOf(me: *Accounts, login_id: []const u8) ?usize {
        for (me.logins, 0..) |l, i| if (l) |x| if (std.mem.eql(u8, x.shown.login_id, login_id)) return i;
        return null;
    }

    /// Takes the login `login_id` off the list.
    fn takeLogin(me: *Accounts, login_id: []const u8) ?*Login {
        me.lock();
        defer me.unlock();
        const i = me.slotOf(login_id) orelse return null;
        defer me.logins[i] = null;
        return me.logins[i];
    }

    pub fn loginCancel(me: *Accounts, a: Allocator, login_id: []const u8, why: *Why) error{ Failed, OutOfMemory }!void {
        const l = me.takeLogin(login_id) orelse return why.fail(a, NO_LOGIN, .{});
        log("a login of {s} was given up", .{l.agent.label()});
        me.endLogin(l);
        me.tellChanged();
    }

    const Started = union(enum) {
        pty: *PtyChild,
        codex: struct { rpc: *StdioRpc, login: []const u8 },
        codex_acp: codex_acp.Login,
    };

    /// Starts logging a new account in: gives the login once the CLI has given the URL to open.
    pub fn loginStart(me: *Accounts, a: Allocator, agent: Agent, why: *Why) Error!p.AccountLogin {
        if ((try me.ids(a, agent)).len >= MAX_ACCOUNTS) return why.fail(a, "保存できるアカウントは {d} 個までです。", .{MAX_ACCOUNTS});
        // One login per agent: the one under way is given up.
        {
            const slot = @backingInt(agent);
            me.lock();
            const old = me.logins[slot];
            me.logins[slot] = null;
            me.unlock();
            if (old) |o| me.endLogin(o);
        }
        const id = try randomUuid(a, me.io);
        const folder = try me.dir(a, agent, id);
        fs.makeDirs(me.io, folder, 0o700) catch |e| {
            log("cannot make {s} {s}", .{ folder, try why_mod.osError(a, e) });
            return why.fail(a, "アカウントのフォルダーを作れませんでした。", .{});
        };
        const vars = try me.env(a, agent, id);
        const login_id = try randomUuid(a, me.io);
        var shown: p.AccountLogin = .{ .login_id = login_id, .needs_code = agent != .codex, .started_at = undefined, .url = "" };
        const started = me.startLogin(a, agent, vars, &shown, why) catch |e| {
            Io.Dir.cwd().deleteTree(me.io, folder) catch {};
            return e;
        };
        const l = try me.gpa.create(Login);
        errdefer me.gpa.destroy(l);
        l.* = .{ .arena = .init(me.gpa), .agent = agent, .shown = undefined, .id = "", .dir = null };
        errdefer l.arena.deinit();
        const la = l.arena.allocator();
        shown.started_at = util.nowMs();
        l.shown = try clone(la, shown);
        l.id = try la.dupe(u8, id);
        l.dir = try la.dupe(u8, folder);
        var waiter: ?struct { kind: Started, cancel: *Cancel } = null;
        switch (started) {
            .pty => |c| l.pty = c,
            else => {
                const cancel = try me.gpa.create(Cancel);
                cancel.* = .{};
                l.cancel = cancel;
                waiter = .{ .kind = started, .cancel = cancel.retain() };
            },
        }
        log("logging a new account of {s} in", .{agent.label()});
        {
            me.lock();
            defer me.unlock();
            me.logins[@backingInt(agent)] = l;
        }
        // Codex's login ends by itself: waited for once it is listed, for its end to find it.
        if (waiter) |w| {
            const lid = try me.gpa.dupe(u8, login_id);
            switch (w.kind) {
                .codex => |c| {
                    const theirs = try me.gpa.dupe(u8, c.login);
                    me.tasks.concurrent(me.io, waitCodexLogin, .{ me, c.rpc, theirs, lid, w.cancel }) catch return why.fail(a, "Codex のログインを始められませんでした。", .{});
                },
                .codex_acp => |c| {
                    me.tasks.concurrent(me.io, waitCodexAcpLogin, .{ me, c, lid, w.cancel }) catch return why.fail(a, "Codex のログインを始められませんでした。", .{});
                },
                .pty => unreachable,
            }
        }
        me.tellChanged();
        // Given up when the person does not finish it.
        {
            const lid = try me.gpa.dupe(u8, login_id);
            me.tasks.concurrent(me.io, giveUpLater, .{ me, agent, lid }) catch me.gpa.free(lid);
        }
        return clone(a, shown);
    }

    fn giveUpLater(me: *Accounts, agent: Agent, login_id: []const u8) Io.Cancelable!void {
        defer me.gpa.free(login_id);
        try me.io.sleep(.fromMilliseconds(me.o.login_timeout_ms), .awake);
        if (me.takeLogin(login_id)) |l| {
            me.endLogin(l);
            log("a login of {s} was given up: it took too long", .{agent.label()});
            me.tellChanged();
        }
    }

    fn startLogin(me: *Accounts, a: Allocator, agent: Agent, vars: []const util.EnvVar, shown: *p.AccountLogin, why: *Why) Error!Started {
        switch (agent) {
            .claude, .antigravity => {
                var all: std.ArrayList(util.EnvVar) = .empty;
                try all.appendSlice(a, try terminal_env.ownCleanEnv(a));
                try all.appendSlice(a, vars);
                // The person opens the URL in their own browser, wherever that is.
                try all.append(a, .{ "BROWSER", "true" });
                const claude = agent == .claude;
                if (!claude) try all.append(a, .{ "NO_COLOR", "1" });
                const bin = if (claude) me.o.claude_bin else me.o.agy_bin;
                const args: []const []const u8 = if (claude) &.{ "auth", "login", "--claudeai" } else &.{ "login", "--no-browser" };
                const child = PtyChild.spawn(me.gpa, me.io, bin, args, all.items) catch |e| {
                    log("cannot start {s} {s} {s}", .{ bin, if (claude) "auth login" else "login", try why_mod.osError(a, e) });
                    return why.fail(a, "{s} のログインを始められませんでした。", .{agent.label()});
                };
                errdefer child.release();
                const url = try me.waitForUrl(a, child, agent) orelse {
                    child.kill();
                    log("{s} {s} gave no URL: {s}", .{ if (claude) "claude" else "agy", if (claude) "auth login" else "login", try said(a, try child.output(a), null) });
                    return why.fail(a, "{s} がログインの URL を出しませんでした。", .{agent.label()});
                };
                shown.url = url;
                return .{ .pty = child };
            },
            .codex => return me.startCodexLogin(a, vars, shown, why),
        }
    }

    /// Waits for a login's CLI to show the URL to open and to ask for the code its page shows.
    fn waitForUrl(me: *Accounts, a: Allocator, child: *PtyChild, agent: Agent) Error!?[]const u8 {
        const start = Io.Clock.awake.now(me.io);
        while (@divTrunc(start.untilNow(me.io, .awake).nanoseconds, std.time.ns_per_ms) < URL_WAIT) {
            const seen = try child.output(a);
            if (try urlIn(a, seen)) |url| {
                if (std.mem.find(u8, seen, agent.asks()) != null) return url;
            }
            if (child.exited() != null) return urlIn(a, try child.output(a));
            try child.waitOutput();
        }
        return null;
    }

    /// Types the code Claude Code's (Antigravity's) page showed into its CLI, and waits until the login ends, or the CLI
    /// asks again.
    pub fn loginCode(me: *Accounts, a: Allocator, login_id: []const u8, given: []const u8, why: *Why) Error!Agent {
        const code = js.trim(given);
        var bad = code.len == 0 or code.len > 1000 or !std.unicode.utf8ValidateSlice(code);
        if (!bad) {
            var view = std.unicode.Utf8View.initUnchecked(code);
            var it = view.iterator();
            while (it.nextCodepoint()) |c| if (api.isControl(c)) {
                bad = true;
            };
        }
        if (bad) return why.fail(a, "コードが正しくありません。", .{});
        var agent: Agent = undefined;
        var child: *PtyChild = undefined;
        {
            me.lock();
            defer me.unlock();
            const i = me.slotOf(login_id) orelse return why.fail(a, NO_LOGIN, .{});
            const l = me.logins[i].?;
            if (l.ended) return why.fail(a, NO_LOGIN, .{});
            if (l.agent == .codex) return why.fail(a, "Codex のログインには、コードを送りません。", .{});
            agent = l.agent;
            child = (l.pty orelse return why.fail(a, NO_LOGIN, .{})).retain();
        }
        defer child.release();
        const asks = agent.asks();
        const asked = std.mem.count(u8, try child.output(a), asks);
        child.write(try std.fmt.allocPrint(a, "{s}\r", .{code})) catch return why.fail(a, NO_LOGIN, .{});
        const Outcome = union(enum) { ended: i32, asked_again, timeout };
        const outcome: Outcome = outcome: {
            const start = Io.Clock.awake.now(me.io);
            while (@divTrunc(start.untilNow(me.io, .awake).nanoseconds, std.time.ns_per_ms) < CODE_WAIT) {
                if (child.exited()) |c| break :outcome .{ .ended = c };
                if (std.mem.count(u8, try child.output(a), asks) > asked) break :outcome .asked_again;
                try child.waitOutput();
            }
            break :outcome .timeout;
        };
        const e: []const u8, const ended: bool = switch (outcome) {
            .ended => |c| done: {
                if (c == 0) {
                    var inner: Why = .{};
                    me.keepLogin(a, agent, login_id, &inner) catch |err| switch (err) {
                        error.Failed => {
                            try me.loginFailed(agent, login_id, inner.text, true);
                            why.text = inner.text;
                            return error.Failed;
                        },
                        else => return err,
                    };
                    return agent;
                }
                log("the login of {s} ended without logging in: {s}", .{ agent.label(), try said(a, try child.output(a), code) });
                // agy does not ask again after a code it did not take: the login is over.
                break :done .{ "ログインできませんでした。もう一度ログインを始めてください。", true };
            },
            .asked_again => .{ "コードが通りませんでした。ページのコードをもう一度送ってください。", false },
            .timeout => .{ "時間内にログインが終わりませんでした。", false },
        };
        try me.loginFailed(agent, login_id, e, ended);
        why.text = e;
        return error.Failed;
    }

    /// Saves the account a login logged in; or, when that account is listed already, renews its login (again.zig).
    fn keepLogin(me: *Accounts, a: Allocator, agent: Agent, login_id: []const u8, why: *Why) Error!void {
        var id: []const u8 = undefined;
        var folder: []const u8 = undefined;
        {
            me.lock();
            defer me.unlock();
            const i = me.slotOf(login_id) orelse return why.fail(a, NO_LOGIN, .{});
            const l = me.logins[i].?;
            l.ended = true;
            id = try a.dupe(u8, l.id);
            folder = try a.dupe(u8, l.dir orelse return why.fail(a, NO_LOGIN, .{}));
        }
        const st = try me.readState(a, agent, id);
        if (st.status != .available) return why.fail(a, "{s} にログインできませんでした。", .{agent.label()});
        // Before the folder is linked to "home"'s entries: what is asked of the CLI is of the login alone.
        const identity = try again.identity(me, a, agent, id);
        const same = if (identity) |i| try again.sameAccount(me, a, agent, i) else null;
        if (same) |same_id| if (identity != null and (std.mem.eql(u8, same_id, HOME) or again.canRenew(me, a, agent, folder))) {
            // From here, the folder is no longer the login's: given up now, it would take the row's away.
            {
                me.lock();
                defer me.unlock();
                const i = me.slotOf(login_id) orelse return why.fail(a, NO_LOGIN, .{});
                const l = me.logins[i].?;
                if (l.dir == null) return why.fail(a, NO_LOGIN, .{});
                l.dir = null;
            }
            if (std.mem.eql(u8, same_id, HOME)) {
                Io.Dir.cwd().deleteTree(me.io, folder) catch |e| log("cannot remove {s} {s}", .{ folder, try why_mod.osError(a, e) });
            } else {
                again.renew(me, a, agent, same_id, folder, identity.?, why) catch |e| {
                    Io.Dir.cwd().deleteTree(me.io, folder) catch {};
                    return e;
                };
                try me.putState(agent, same_id, st);
                if (agent == .claude) try me.loginRenewed(same_id, st.email);
            }
            if (me.takeLogin(login_id)) |l| me.freeLogin(l);
            log("logged {s} in again to the account {s}: none is added", .{ agent.label(), same_id });
            me.tellChanged();
            return;
        };
        me.prepareKept(a, agent, folder) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => {
                log("cannot make the folder {s} of the account {s}", .{ folder, try why_mod.osError(a, e) });
                return why.fail(a, "アカウントのフォルダーを用意できませんでした。", .{});
            },
        };
        // Its CLI has ended: what the login wrote in .claude.json is there, and stays.
        if (agent == .claude) try me.answerFirstStart(a, folder);
        if ((try me.ids(a, agent)).len >= MAX_ACCOUNTS) return why.fail(a, "保存できるアカウントは {d} 個までです。", .{MAX_ACCOUNTS});
        const Ctx = struct {
            agent: Agent,
            id: []const u8,
            identity: ?Identity,
            fn apply(c: @This(), na: Allocator, s: *Saved) Allocator.Error!void {
                const x = s.ofMut(c.agent);
                const list = try na.alloc([]const u8, x.accounts.len + 1);
                @memcpy(list[0..x.accounts.len], x.accounts);
                list[x.accounts.len] = try na.dupe(u8, c.id);
                x.accounts = list;
                if (c.identity) |i| try x.identities.put(na, list[list.len - 1], try clone(na, i));
            }
        };
        var inner: Why = .{};
        me.save(Ctx{ .agent = agent, .id = id, .identity = identity }, Ctx.apply, &inner, a) catch |e| switch (e) {
            error.Failed => {
                log("{s}", .{inner.text});
                return why.fail(a, NO_SAVE, .{});
            },
            else => return e,
        };
        try me.putState(agent, id, st);
        if (me.takeLogin(login_id)) |l| me.freeLogin(l);
        log("saved a new account of {s} ({s})", .{ agent.label(), id });
        me.tellChanged();
    }

    fn prepareKept(me: *Accounts, a: Allocator, agent: Agent, folder: []const u8) !void {
        for (agent.levels()) |level| {
            const here = if (level.dir.len == 0) folder else try std.fs.path.join(a, &.{ folder, level.dir });
            try keepOnly(a, me.io, here, level.own);
        }
        try me.linkHome(a, agent, folder);
    }

    /// Marks a login failed: it stays listed with why, until it is given up or another starts.
    fn loginFailed(me: *Accounts, agent: Agent, login_id: []const u8, message: []const u8, ended: bool) Allocator.Error!void {
        // Released once the lock is: releasing waits for the CLI to end.
        var child: ?*PtyChild = null;
        defer if (child) |c| c.release();
        {
            me.lock();
            defer me.unlock();
            if (me.slotOf(login_id)) |i| if (i == @backingInt(agent)) {
                const l = me.logins[i].?;
                l.shown.@"error" = try l.arena.allocator().dupe(u8, message);
                if (ended) {
                    l.ended = true;
                    if (l.pty) |c| {
                        c.kill();
                        child = c;
                        l.pty = null;
                    }
                }
            };
        }
        me.tellChanged();
    }

    fn startCodexLogin(me: *Accounts, a: Allocator, vars: []const util.EnvVar, shown: *p.AccountLogin, why: *Why) Error!Started {
        if (try me.codexAcp(a, vars)) |conn| {
            const got = try codex_acp.startLogin(a, conn, URL_WAIT, why);
            shown.url = got.url;
            shown.user_code = got.code;
            return .{ .codex_acp = got.login };
        }
        var inner: Why = .{};
        const rpc = StdioRpc.spawn(me.gpa, me.io, a, me.o.codex_bin, try codexEnv(a, vars), &inner) catch |e| switch (e) {
            error.Failed => {
                log("cannot start Codex's app-server to log in {s}", .{inner.text});
                return why.fail(a, "Codex のログインを始められませんでした。", .{});
            },
            else => return e,
        };
        errdefer rpc.close();
        var params = json.empty_object;
        try json.put(a, &params, "type", .{ .string = "chatgptDeviceCode" });
        const answer = rpc.request(a, "account/login/start", params, URL_WAIT, &inner) catch |e| switch (e) {
            error.Failed => {
                log("Codex did not start the login {s}", .{inner.text});
                return why.fail(a, "Codex がログインを始めませんでした。", .{});
            },
            else => return e,
        };
        const codex_login = json.Value.asString(answer.get("loginId"));
        const url = json.Value.asString(answer.get("verificationUrl"));
        const user_code = json.Value.asString(answer.get("userCode"));
        if (codex_login == null or url == null or user_code == null) {
            log("Codex's account/login/start gave no device code: {s}", .{try redacted(a, try json.stringifyAlloc(a, answer))});
            return why.fail(a, "Codex がログインの URL を出しませんでした。", .{});
        }
        shown.url = url.?;
        shown.user_code = user_code.?;
        return .{ .codex = .{ .rpc = rpc, .login = codex_login.? } };
    }

    /// Waits for Codex to say that the device code was used (account/login/completed), then saves the account. Takes
    /// `rpc`, `codex_login`, `login_id` and `cancel`.
    fn waitCodexLogin(me: *Accounts, rpc: *StdioRpc, codex_login: []const u8, login_id: []const u8, cancel: *Cancel) Io.Cancelable!void {
        defer me.gpa.free(codex_login);
        defer me.gpa.free(login_id);
        defer cancel.release(me.gpa);
        var closed = false;
        defer if (!closed) rpc.close();
        var arena: std.heap.ArenaAllocator = .init(me.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var failed: ?[]const u8 = null;
        var why: Why = .{};
        while (true) {
            if (cancel.flag.load(.acquire)) {
                var params = json.empty_object;
                json.put(a, &params, "loginId", .{ .string = codex_login }) catch return;
                _ = rpc.request(a, "account/login/cancel", params, COMMAND_TIMEOUT, &why) catch |e| switch (e) {
                    error.Canceled => return error.Canceled,
                    else => {},
                };
                return;
            }
            const n = rpc.notification(a, 100, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => null,
            };
            const told = n orelse {
                if (rpc.ended()) {
                    failed = "Codex のログインが途中で終わりました。";
                    break;
                }
                continue;
            };
            if (!std.mem.eql(u8, told.method, "account/login/completed")) continue;
            const theirs = json.Value.asString(told.params.get("loginId"));
            if (theirs) |t| if (!std.mem.eql(u8, t, codex_login)) continue;
            if (json.Value.asBool(told.params.get("success")) == true) break;
            const text = json.Value.asString(told.params.get("error")) orelse "";
            log("Codex's login failed {s}", .{redacted(a, text) catch ""});
            failed = "Codex にログインできませんでした。";
            break;
        }
        rpc.close();
        closed = true;
        if (failed == null) {
            me.keepLogin(a, .codex, login_id, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => failed = why.text,
                error.OutOfMemory => return log("out of memory keeping a login", .{}),
            };
        }
        if (failed) |e| me.loginFailed(.codex, login_id, e, true) catch {};
    }

    /// Waits for codex-acp's authenticate to be answered, then saves the account; given up, codex-acp is told.
    fn waitCodexAcpLogin(me: *Accounts, given: codex_acp.Login, login_id: []const u8, cancel: *Cancel) Io.Cancelable!void {
        defer me.gpa.free(login_id);
        defer cancel.release(me.gpa);
        var login = given;
        var arena: std.heap.ArenaAllocator = .init(me.gpa);
        defer arena.deinit();
        const a = arena.allocator();
        var why: Why = .{};
        const answer: ?codex_acp.Answer = answer: while (true) {
            if (cancel.flag.load(.acquire)) {
                login.cancel();
                login.close();
                return;
            }
            const r = login.wait(a, 100) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => break :answer null,
            };
            if (r) |x| break :answer x;
        };
        login.close();
        var failed: ?[]const u8 = null;
        if (answer) |x| switch (x) {
            .ok => {},
            .failed => |text| {
                log("Codex's login failed {s}", .{redacted(a, text) catch ""});
                failed = "Codex にログインできませんでした。";
            },
        } else failed = "Codex のログインが途中で終わりました。";
        if (failed == null) {
            me.keepLogin(a, .codex, login_id, &why) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                error.Failed => failed = why.text,
                error.OutOfMemory => return log("out of memory keeping a login", .{}),
            };
        }
        if (failed) |e| me.loginFailed(.codex, login_id, e, true) catch {};
    }
};

/// gasho-daemon's own environment, cleaned, with `vars`, as the agents' commands for accounts run with.
pub fn codexEnv(a: Allocator, vars: []const util.EnvVar) Allocator.Error![]const util.EnvVar {
    var all: std.ArrayList(util.EnvVar) = .empty;
    try all.appendSlice(a, try terminal_env.ownCleanEnv(a));
    try all.appendSlice(a, vars);
    return all.toOwnedSlice(a);
}
