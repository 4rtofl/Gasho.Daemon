// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Setting up gasho-daemon on a working server (setup.rs): `doctor` checks what is in place, and `service print` writes
//! the file that keeps the daemon running (a systemd user service on Linux, a launchd agent on macOS) with this
//! machine's paths. On Linux, /bin/sh starts `current`'s gasho-daemon if it has one, else Node.js on the TypeScript
//! gasho-daemon's lib/cli.js (SERVICE_SCRIPT in install.zig). On macOS, launchd starts the copy of current's
//! gasho-daemon, which does the same as it starts.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const http = @import("../base/http.zig");
const ws = @import("../base/ws.zig");
const task = @import("../base/task.zig");
const Why = @import("../base/why.zig").Why;
const regex = @import("../visual/regex.zig");
const config = @import("../core/config.zig");
const hooks = @import("../core/hooks.zig");
const machine = @import("../core/machine.zig");
const guard = @import("accounts/guard.zig");
const install = @import("install.zig");
const self_update = @import("self_update.zig");
const embed = @import("embed");
const Layout = install.Layout;

/// One line of `doctor`: ✓ in place, ! missing but only a feature is lost, ✗ the daemon cannot work.
pub const Level = enum { ok, warn, fail };

pub const Check = struct {
    level: Level,
    name: []const u8,
    detail: []const u8,
    /// What to do about it.
    hint: ?[]const u8 = null,
};

fn check(level: Level, name: []const u8, detail: []const u8, hint: ?[]const u8) Check {
    return .{ .level = level, .name = name, .detail = detail, .hint = hint };
}

/// "v24.1.0", "git version 2.43.0", "2.1.323 (Claude Code)" → {24, 1, 0} …
pub fn versionOf(text: []const u8) ?[3]u64 {
    const m = regex.of("(\\d+)\\.(\\d+)(?:\\.(\\d+))?").match(text) orelse return null;
    var out: [3]u64 = undefined;
    for (&out, 1..) |*n, i| n.* = if (m.group(i)) |g| std.fmt.parseInt(u64, g, 10) catch return null else 0;
    return out;
}

pub fn atLeast(found: []const u64, min: []const u64) bool {
    for (min, 0..) |b, i| {
        const a = if (i < found.len) found[i] else 0;
        if (a != b) return a > b;
    }
    return true;
}

/// Runs a command to see what is installed: null when it is not installed; its output (stdout and stderr, trimmed) when
/// it ran, also when it failed (gh auth status fails when logged out), "error" when that is empty.
fn probe(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8) error{ OutOfMemory, Canceled }!?[]const u8 {
    var failure: util.RunError = .{};
    if (util.runBoth(arena, io, cmd, args, .{ .timeout_ms = 10_000 }, &failure)) |o| {
        return js.trim(try std.mem.concat(arena, u8, &.{ o.stdout, o.stderr }));
    } else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        error.Failed => {
            if (failure.not_found) return null;
            const said = js.trim(try std.mem.concat(arena, u8, &.{ failure.stdout, failure.stderr }));
            return if (said.len == 0) "error" else said;
        },
    }
}

/// probe, without what only says "error".
fn probeOk(arena: Allocator, io: Io, cmd: []const u8, args: []const []const u8) !?[]const u8 {
    const v = try probe(arena, io, cmd, args) orelse return null;
    return if (std.mem.eql(u8, v, "error")) null else v;
}

/// Whether something listens on `socket` (the daemon's hook server, so the daemon is running).
pub fn listening(io: Io, socket: []const u8) bool {
    const address = Io.net.UnixAddress.init(socket) catch return false;
    const stream = address.connect(io) catch return false;
    stream.close(io);
    return true;
}

/// The status the Gasho server answers at its address with, or null when it cannot be reached in 5 s.
fn serverStatus(arena: Allocator, io: Io, server: []const u8) error{ OutOfMemory, Canceled }!?u16 {
    var ca = http.bundleFromPem(arena, io, embed.cacert_pem) catch return null;
    const res = http.send(arena, io, .{ .url = server, .timeout = .fromSeconds(5), .ca = &ca }) catch |e| switch (@as(anyerror, e)) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return null,
    };
    return res.status;
}

/// Whether the Gasho server's WebSocket opens at `server` (hub_client::opens).
fn opens(arena: Allocator, io: Io, server: []const u8) error{ OutOfMemory, Canceled }!bool {
    var why: Why = .{};
    const url = config.daemonUrl(arena, server, &why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return false,
    };
    var ca = http.bundleFromPem(arena, io, embed.cacert_pem) catch return false;
    const conn = task.withTimeout(io, .fromSeconds(5), ws.Connection.open, .{ arena, io, url, &ca }) catch |e| switch (@as(anyerror, e)) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return false,
    };
    conn.close();
    return true;
}

/// The URL that `server` names as the Gasho server and gasho-daemon does not go to by itself (config.mayFollow): this
/// machine is to be registered again. Null while `server` opens the WebSocket, and when GASHO_HUB_URL names the
/// connection.
fn elsewhereCheck(arena: Allocator, io: Io, server: []const u8, daemon: []const u8) error{ OutOfMemory, Canceled }!?Check {
    if (util.getenv("GASHO_HUB_URL") != null) return null;
    const n = switch (try config.discoverHub(arena, io, server)) {
        .not_followed => |n| n,
        else => return null,
    };
    if (try opens(arena, io, server)) return null;
    const reason = switch (n.why) {
        .invalid => "URL が正しくない",
        .user_name => "ユーザー名の入った URL",
        .other_host => "別のホスト",
        .http => "https から http への変更",
    };
    return check(
        .fail,
        "Gasho サーバー",
        try std.fmt.allocPrint(arena, "{s} は、Gasho サーバーの URL として {s} を案内していますが、自動では移りません（{s}）", .{ server, n.to, reason }),
        try std.fmt.allocPrint(arena, "Gasho サーバーの URL を確かめて、登録し直してください: {s} register --server <URL> --code <コード>", .{daemon}),
    );
}

/// The registration's http URL, which `register` and the log tell of too (config.httpNotice).
fn httpCheck(arena: Allocator, server: []const u8) Allocator.Error!?Check {
    if (try config.httpNotice(arena, server) == null) return null;
    return check(
        .warn,
        "http の登録",
        try std.fmt.allocPrint(arena, "{s} との通信は暗号化されません", .{server}),
        "信頼できるネットワークの中だけで使ってください。持ち出すマシンは、Tailscale のアドレスか https の URL で登録し直してください",
    );
}

pub const DoctorInput = struct {
    claude_bin: []const u8,
    gh_bin: []const u8,
    hook_port: u16,
    /// The socket the hooks arrive on (hookSocketOf).
    hook_socket: []const u8,
    /// What gasho-daemon says of itself on its control socket (daemon.status), when it runs.
    status: ?json.Value,
    settings_file: []const u8,
    /// The service's file (serviceFile), for the Node.js it runs.
    service_file: ?[]const u8,
    /// How to type gasho-daemon here, for the hints (see install.zig).
    command: []const u8,
    /// The Node.js the plugins' daemon parts run on (and the service runs the TypeScript gasho-daemon with).
    node: []const u8,
    /// The terminal host beside this program.
    terminal_host: []const u8,
    /// The program `hooks install` would write into the hooks now (lastingProgram).
    hooks_program: []const u8,
};

fn hostname(arena: Allocator) Allocator.Error![]const u8 {
    var buf: [256]u8 = @splat(0);
    if (std.c.gethostname(&buf, buf.len) != 0) return "";
    const end = std.mem.findScalar(u8, &buf, 0) orelse buf.len;
    return util.utf8Lossy(arena, try arena.dupe(u8, buf[0..end]));
}

/// What gasho-daemon needs on this machine, and what each missing thing costs.
pub fn doctor(arena: Allocator, io: Io, o: DoctorInput) ![]const Check {
    const daemon = o.command;
    var checks: std.ArrayList(Check) = .empty;
    // Node.js runs only the plugins' daemon parts: without it, the rest works.
    const node_hint = "プラグインの daemon の部分を動かすのに使います（無いと、その部分だけが動きません）。Node.js 24 以上を入れてください";
    if (try probeOk(arena, io, o.node, &.{"--version"})) |v| {
        const version = std.mem.trimStart(u8, v, "v");
        const n = versionOf(version);
        const ok = if (n) |x| atLeast(&x, &.{24}) else false;
        try checks.append(arena, check(if (ok) .ok else .warn, "Node.js", version, if (ok) null else node_hint));
    } else {
        try checks.append(arena, check(.warn, "Node.js", "見つかりません", node_hint));
    }

    var why: Why = .{};
    const file = try config.credentialsPath(arena);
    if (config.loadCredentials(arena, io, file, &why)) |creds| {
        const name = if (creds.name.len == 0) try hostname(arena) else creds.name;
        try checks.append(arena, check(.ok, "登録", try std.fmt.allocPrint(arena, "「{s}」として {s} に登録済み", .{ name, creds.server }), null));
        if (try httpCheck(arena, creds.server)) |c| try checks.append(arena, c);
        const status = try serverStatus(arena, io, creds.server);
        const elsewhere = try elsewhereCheck(arena, io, creds.server, daemon);
        try checks.append(arena, elsewhere orelse if (status) |s| (if (s == 403)
            check(.fail, "Gasho サーバー", "このマシンからの接続が許可されていません", "Gasho サーバーの GASHO_ALLOW_NETS に、このマシンのネットワークを入れてください")
        else
            check(.ok, "Gasho サーバー", "つながります", null)) else check(
            .fail,
            "Gasho サーバー",
            try std.fmt.allocPrint(arena, "{s} につながりません", .{creds.server}),
            "Gasho サーバーが動いているか、アドレスが合っているかを確かめてください",
        ));
    } else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => try checks.append(arena, check(
            .fail,
            "登録",
            try std.fmt.allocPrint(arena, "{s} がありません", .{file}),
            try std.fmt.allocPrint(arena, "Gasho サーバーで登録コードを出し、{s} register --server http://<Gasho サーバー>:7742 --code <コード>", .{daemon}),
        )),
    }

    if (try probeOk(arena, io, o.claude_bin, &.{"--version"})) |c| {
        const first = if (std.mem.findScalar(u8, c, '\n')) |i| c[0..i] else c;
        try checks.append(arena, check(.ok, "Claude Code", first, null));
    } else {
        try checks.append(arena, check(
            .fail,
            "Claude Code",
            try std.fmt.allocPrint(arena, "{s} が見つかりません", .{o.claude_bin}),
            "Claude Code を入れて、端末で一度 claude を起動してログインしてください（パスが違うときは GASHO_CLAUDE_BIN）",
        ));
    }

    var host_runs = install.executable(o.terminal_host);
    if (host_runs) host_runs = try probeOk(arena, io, o.terminal_host, &.{"--version"}) != null;
    try checks.append(arena, if (host_runs and machine.terminalWorks()) check(.ok, "端末", "セッションの端末を作れます", null) else check(
        .warn,
        "端末",
        "作れません",
        try std.fmt.allocPrint(arena, "Gasho からセッションを起動して指示を送るのに使います（ないと見るだけになります）。gasho-daemon と同じフォルダーに、動く gasho-terminal-host が要ります（{s}）", .{o.terminal_host}),
    ));

    if (try probe(arena, io, "git", &.{"--version"})) |g| {
        try checks.append(arena, check(.ok, "git", try dotted(arena, versionOf(g)), null));
    } else {
        try checks.append(arena, check(.warn, "git", "ありません", "ブランチグラフに使います"));
    }

    const gh_hint_clone = "GitHub プラグインの Issues と Pull requests と、新しいセッションの「GitHub から clone」に使います。";
    if (try probeOk(arena, io, o.gh_bin, &.{"--version"})) |gh| {
        const auth = try probe(arena, io, o.gh_bin, &.{ "auth", "status" });
        const logged_in = if (auth) |a| std.ascii.findIgnoreCase(a, "logged in to") != null else false;
        try checks.append(arena, if (logged_in)
            check(.ok, "GitHub CLI", try std.fmt.allocPrint(arena, "{s}、ログイン済み", .{try dotted(arena, versionOf(gh))}), null)
        else
            check(.warn, "GitHub CLI", "ログインしていません", gh_hint_clone ++ "gh auth login でログインしてください"));
    } else {
        try checks.append(arena, check(.warn, "GitHub CLI", "ありません", gh_hint_clone ++ "gh を入れて gh auth login でログインしてください"));
    }

    const settings: []const u8 = fs.readText(arena, io, o.settings_file) catch "";
    try checks.append(arena, try hooksCheck(arena, io, settings, o.settings_file, o.hook_port, o.hooks_program));

    const answers = listening(io, o.hook_socket);
    try daemonChecks(arena, &checks, daemon, o.hook_port, o.hook_socket, answers, o.status);
    try checks.append(arena, try chromeHostCheck(arena, io, try nativeHostDirs(arena, util.homeDir())));
    if (o.service_file) |f| {
        if (fs.readText(arena, io, f)) |text| {
            if (try serviceNodeCheck(arena, text, daemon, Resolver{ .io = io })) |c| try checks.append(arena, c);
        } else |_| {}
    }
    return checks.items;
}

/// Whether gasho-daemon runs and the hooks reach it: `answers`, its hook socket takes connections; `status`, what it says
/// of itself on its control socket (daemon.status, with where it could not listen for the hooks).
pub fn daemonChecks(arena: Allocator, checks: *std.ArrayList(Check), daemon: []const u8, port: u16, socket: []const u8, answers: bool, status: ?json.Value) Allocator.Error!void {
    const said = struct {
        fn get(s: ?json.Value, k: []const u8) ?[]const u8 {
            const v = s orelse return null;
            return json.Value.asString(v.get(k));
        }
    }.get;
    try checks.append(arena, if (answers)
        check(.ok, "daemon", try std.fmt.allocPrint(arena, "動いています（{s}）", .{socket}), null)
    else if (status != null)
        check(
            .warn,
            "daemon",
            try std.fmt.allocPrint(arena, "動いていますが、hook を受けられません（{s}{s}）", .{
                socket,
                if (said(status, "hookSocketError")) |e| try std.fmt.allocPrint(arena, ": {s}", .{e}) else "",
            }),
            "通知と、Gasho からの権限の確認や質問への回答が使えません。gasho-daemon のログを見て、起動し直してください",
        )
    else
        check(.warn, "daemon", "動いていません", try std.fmt.allocPrint(arena, "{s} run で動かすか、常駐させてください（{s} service install）", .{ daemon, daemon })));
    if (said(status, "hookPortError")) |e| {
        try checks.append(arena, check(
            .warn,
            "hooks の番号",
            try std.fmt.allocPrint(arena, "127.0.0.1:{d} が使えません（{s}）", .{ port, e }),
            "前の版の gasho-daemon で始めたセッションの、質問と状態行だけが届きません（休止して再開すると届きます）。ほかの hook は届きます",
        ));
    }
}

/// Whether the state folder, its accounts' folders and accounts.json are their owner's alone (4rtofl/Gasho.Epic#497).
pub fn modesCheck(arena: Allocator, io: Io, state_dir: []const u8) Allocator.Error!Check {
    const wide = try guard.tooWide(arena, io, state_dir);
    if (wide.len == 0) return check(.ok, "アカウントの保護", "state のフォルダーとアカウントは持ち主だけが読めます", null);
    var listed: std.ArrayList([]const u8) = .empty;
    var fixes: std.ArrayList([]const u8) = .empty;
    for (wide) |w| {
        try listed.append(arena, try std.fmt.allocPrint(arena, "{s}（{o}）", .{ w.path, w.mode }));
        try fixes.append(arena, try std.fmt.allocPrint(arena, "chmod {o} '{s}'", .{ w.want, w.path }));
    }
    return check(
        .warn,
        "アカウントの保護",
        try std.fmt.allocPrint(arena, "ほかの利用者も読めます: {s}", .{try std.mem.join(arena, "、", listed.items)}),
        try std.fmt.allocPrint(arena, "アカウントのログインが、このマシンのほかの利用者から読めます。持ち主で {s} を流してください", .{try std.mem.join(arena, "; ", fixes.items)}),
    );
}

fn containsText(list: []const []const u8, x: []const u8) bool {
    for (list) |y| if (std.mem.eql(u8, x, y)) return true;
    return false;
}

/// Whether Claude Code's settings (the text of `file`) send its hooks to the gasho-daemon of `port`, in the form that
/// reaches it (its socket), and by a program that is there: `program`, the one `hooks install` would write now.
pub fn hooksCheck(arena: Allocator, io: Io, settings: []const u8, file: []const u8, port: u16, program: []const u8) !Check {
    const relayed = try hooks.installedHookEvents(arena, settings, port, .command);
    const programs = try hooks.relayPrograms(arena, settings, port);
    const again = "hooks install をもう一度実行してください";
    var missing: std.ArrayList([]const u8) = .empty;
    for (programs) |p| if (!try runnable(arena, io, p)) try missing.append(arena, if (p.len == 0) "（空）" else p);
    if (missing.items.len > 0) return check(
        .fail,
        "hooks",
        try std.fmt.allocPrint(arena, "動かすプログラムがありません（{s}）", .{try std.mem.join(arena, "、", missing.items)}),
        "このままでは hook がすべて失敗し、権限の確認が Gasho に出ません。hooks install をもう一度実行してください",
    );
    for (programs) |other| {
        if (!samePath(other, program)) return check(.warn, "hooks", try std.fmt.allocPrint(arena, "{s} を動かします（今の gasho-daemon は {s}）", .{ other, program }), again);
    }
    if (relayed.len == 0 and (try hooks.installedHookEvents(arena, settings, port, .http)).len > 0)
        return check(.warn, "hooks", "古い形（HTTP）です", "この形の hook は、gasho-daemon に届きません。hooks install をもう一度実行してください");
    if (relayed.len == 0) return check(
        .warn,
        "hooks",
        "入っていません",
        "通知（応答の完了、確認待ち）と、Gasho からの権限の確認への回答に使います。docs/daemon-setup.md の「通知を使う」を見てください",
    );
    if (!containsText(relayed, "PermissionRequest")) return check(.warn, "hooks", "PermissionRequest が入っていません", "Gasho から権限の確認に答えるのに使います。hooks install をもう一度実行してください");
    return check(.ok, "hooks", try std.fmt.allocPrint(arena, "{s} に入っています", .{file}), null);
}

/// `Path::new(a) == b`: the components compared (a doubled or trailing "/" is not another path).
fn samePath(a: []const u8, b: []const u8) bool {
    if (std.mem.startsWith(u8, a, "/") != std.mem.startsWith(u8, b, "/")) return false;
    var x = std.mem.tokenizeScalar(u8, a, '/');
    var y = std.mem.tokenizeScalar(u8, b, '/');
    while (true) {
        const p = x.next();
        const q = y.next();
        if (p == null or q == null) return p == null and q == null;
        if (!std.mem.eql(u8, p.?, q.?)) return false;
    }
}

/// Whether a hook's command can run `program`: a path to a file that may be run, or a name found on PATH.
fn runnable(arena: Allocator, io: Io, program: []const u8) Allocator.Error!bool {
    if (program.len == 0) return false;
    if (std.mem.findScalar(u8, program, '/') != null) return install.executable(program) and self_update.isFile(io, program);
    return try self_update.which(arena, io, program) != null;
}

fn dotted(arena: Allocator, v: ?[3]u64) Allocator.Error![]const u8 {
    const n = v orelse return "";
    return std.fmt.allocPrint(arena, "{d}.{d}.{d}", .{ n[0], n[1], n[2] });
}

/// The native messaging host through which the Claude extension in Chrome reaches Claude Code (Claude in Chrome).
pub const CHROME_HOST = "com.anthropic.claude_code_browser_extension.json";

pub const HostDir = struct { browser: []const u8, dir: []const u8 };

/// The folders of NativeMessagingHosts of the browsers Claude in Chrome works with, on this platform, by name.
pub fn nativeHostDirs(arena: Allocator, home: []const u8) Allocator.Error![]const HostDir {
    return nativeHostDirsOn(arena, home, install.os_name);
}

/// nativeHostDirs on the system `os` names (std::env::consts::OS).
pub fn nativeHostDirsOn(arena: Allocator, home: []const u8, os: []const u8) Allocator.Error![]const HostDir {
    const mac = std.mem.eql(u8, os, "macos");
    if (!mac and !std.mem.eql(u8, os, "linux")) return &.{};
    const base = if (mac) "Library/Application Support" else ".config";
    const names = [_][3][]const u8{
        .{ "Chrome", "Google/Chrome", "google-chrome" },
        .{ "Chromium", "Chromium", "chromium" },
        .{ "Edge", "Microsoft Edge", "microsoft-edge" },
        .{ "Brave", "BraveSoftware/Brave-Browser", "BraveSoftware/Brave-Browser" },
    };
    const out = try arena.alloc(HostDir, names.len);
    for (names, out) |n, *d| d.* = .{ .browser = n[0], .dir = try install.join(arena, &.{ home, base, n[if (mac) 1 else 2], "NativeMessagingHosts" }) };
    return out;
}

/// Whether a Chrome on this machine can reach Claude Code (Claude in Chrome): the native messaging host's file in one of
/// the browsers' folders, and the program it names.
pub fn chromeHostCheck(arena: Allocator, io: Io, dirs: []const HostDir) Allocator.Error!Check {
    const name = "Claude in Chrome";
    const why_text = "セッションが Chrome を操作して Web アプリを確かめるのに使います（gasho-daemon session fork --chrome）";
    if (dirs.len == 0) {
        var parts = std.mem.splitScalar(u8, install.machine(), '-');
        return check(.warn, name, try std.fmt.allocPrint(arena, "このマシン（{s}）では確かめられません", .{parts.first()}), why_text);
    }
    var ok: std.ArrayList([]const u8) = .empty;
    var broken: std.ArrayList([]const u8) = .empty;
    for (dirs) |d| {
        const text = fs.readText(arena, io, try install.join(arena, &.{ d.dir, CHROME_HOST })) catch continue;
        var runs = false;
        if (json.parse(arena, text)) |v| {
            if (json.Value.asString(v.get("path"))) |p| runs = install.executable(p);
        } else |e| if (e == error.OutOfMemory) return error.OutOfMemory;
        try (if (runs) &ok else &broken).append(arena, d.browser);
    }
    if (ok.items.len > 0) return check(
        .ok,
        name,
        try std.fmt.allocPrint(arena, "{s} の native messaging host があります（拡張機能が入っているかは、ここからは確かめられません）", .{try std.mem.join(arena, "・", ok.items)}),
        null,
    );
    if (broken.items.len > 0) return check(
        .warn,
        name,
        try std.fmt.allocPrint(arena, "{s} の native messaging host が起動するプログラムがありません", .{try std.mem.join(arena, "・", broken.items)}),
        try std.fmt.allocPrint(arena, "{s}。端末で一度 claude --chrome を起動すると、作り直されます", .{why_text}),
    );
    return check(.ok, name, "このマシンの Chrome にはつながりません（native messaging host なし）。同じ claude.ai アカウントでサインインした、別のコンピューターの Chrome の拡張機能にはつながります", null);
}

/// Whether the service's file runs Node.js from Homebrew's folder for one version, which `brew upgrade` removes; null
/// when the file names no Node.js. `resolver.realpath(arena, file)` gives where a path leads.
pub fn serviceNodeCheck(arena: Allocator, text: []const u8, command: []const u8, resolver: anytype) Allocator.Error!?Check {
    const node = try serviceNode(arena, text) orelse return null;
    if (try cellarNode(arena, node) == null) return check(.ok, "常駐の Node.js", node, null);
    const better = try stableNode(arena, node, resolver);
    const hint = if (std.mem.eql(u8, better, node))
        try std.fmt.allocPrint(arena, "brew upgrade node で消えると、daemon が起動できなくなります。{s} service install をもう一度実行してください（版が変わっても変わらないパスにします）", .{command})
    else
        try std.fmt.allocPrint(arena, "brew upgrade node で消えると、daemon が起動できなくなります。{s} service install をもう一度実行すると、{s} にします", .{ command, better });
    return check(.warn, "常駐の Node.js", try std.fmt.allocPrint(arena, "Homebrew の版ごとのフォルダーです（{s}）", .{node}), hint);
}

fn mark(level: Level) []const u8 {
    return switch (level) {
        .ok => "✓",
        .warn => "!",
        .fail => "✗",
    };
}

/// Columns a text takes in a terminal: CJK and other wide characters take two.
fn columns(s: []const u8) usize {
    var n: usize = 0;
    var it: std.unicode.Utf8Iterator = .{ .bytes = s, .i = 0 };
    while (it.nextCodepoint()) |c| n += if (c > 0x2e7f) 2 else 1;
    return n;
}

pub fn formatChecks(arena: Allocator, checks: []const Check, version: []const u8) Allocator.Error![]const u8 {
    var width: usize = 0;
    for (checks) |c| width = @max(width, columns(c.name));
    width += 2;
    var out: std.ArrayList(u8) = .empty;
    try out.print(arena, "gasho-daemon {s} のセットアップの確認\n\n", .{version});
    var fails: usize = 0;
    var warns: usize = 0;
    for (checks) |c| {
        try out.print(arena, "{s} {s}", .{ mark(c.level), c.name });
        try out.appendNTimes(arena, ' ', width - columns(c.name));
        try out.print(arena, "{s}\n", .{c.detail});
        if (c.hint) |h| try out.print(arena, "    → {s}\n", .{h});
        if (c.level == .fail) fails += 1;
        if (c.level == .warn) warns += 1;
    }
    try out.append(arena, '\n');
    if (fails > 0) {
        try out.print(arena, "✗ が {d} 件あります。直してから daemon を動かしてください。", .{fails});
    } else if (warns > 0) {
        try out.appendSlice(arena, "daemon は動かせます。! の機能は、入れるまで使えません。");
    } else try out.appendSlice(arena, "すべて揃っています。");
    return out.items;
}

// ---- keeping the daemon running -------------------------------------------------------------------------------------

/// Where the daemon's own settings go (GASHO_HOOK_SECRET and the like); the daemon reads it when it starts.
pub const ENV_FILE = "~/.config/gasho/daemon.env";

pub const ServiceInput = struct {
    /// The command that runs gasho-daemon, before "run" (see serviceCommand in install.zig).
    argv: []const []const u8,
    /// The folder it runs in.
    cwd: []const u8,
    /// PATH for the daemon: Node.js, Claude Code, gh and git must be found in it.
    path: []const u8,
    home: []const u8,
};

/// Folders npm puts first on PATH while it runs a command: they mean nothing to a service, and npx's may be gone later.
fn addedByNpm(dir: []const u8) bool {
    const d = if (std.mem.endsWith(u8, dir, "/")) dir[0 .. dir.len - 1] else dir;
    return std.mem.eql(u8, d, "node_modules/.bin") or std.mem.endsWith(u8, d, "/node_modules/.bin") or
        std.mem.indexOf(u8, dir, "/_npx/") != null or std.mem.endsWith(u8, d, "/node-gyp-bin");
}

/// The PATH the service gets: Node.js's folder first (when there is one), then this shell's PATH.
pub fn servicePath(arena: Allocator, node: []const u8, env_path: ?[]const u8) Allocator.Error![]const u8 {
    var dirs: std.ArrayList([]const u8) = .empty;
    if (std.mem.findScalar(u8, node, '/') != null) {
        const d = std.fs.path.dirname(node) orelse ".";
        try dirs.append(arena, d);
    }
    var it = std.mem.splitScalar(u8, env_path orelse "", ':');
    while (it.next()) |d| {
        if (d.len == 0 or addedByNpm(d) or containsText(dirs.items, d)) continue;
        try dirs.append(arena, d);
    }
    return std.mem.join(arena, ":", dirs.items);
}

fn replaced(arena: Allocator, text: []const u8, from: []const u8, to: []const u8) Allocator.Error![]const u8 {
    return std.mem.replaceOwned(u8, arena, text, from, to);
}

fn systemdQuote(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    const a = try replaced(arena, s, "\\", "\\\\");
    const b = try replaced(arena, a, "\"", "\\\"");
    return std.fmt.allocPrint(arena, "\"{s}\"", .{try replaced(arena, b, "%", "%%")});
}

/// ExecStart also expands "$NAME", and makes "$$" a "$" (SERVICE_SCRIPT has "$1" and the like).
fn execQuote(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    return replaced(arena, try systemdQuote(arena, s), "$", "$$");
}

/// A systemd user service (~/.config/systemd/user/gasho-daemon.service).
pub fn systemdUnit(arena: Allocator, o: ServiceInput) Allocator.Error![]const u8 {
    const exec = try arena.alloc([]const u8, o.argv.len);
    for (o.argv, exec) |a, *to| to.* = try execQuote(arena, a);
    return std.fmt.allocPrint(arena,
        \\[Unit]
        \\Description=gasho-daemon (Gasho の working server)
        \\After=network-online.target
        \\Wants=network-online.target
        \\
        \\[Service]
        \\Type=simple
        \\WorkingDirectory={s}
        \\ExecStart={s} run
        \\Environment={s}
        \\# GASHO_HOOK_SECRET などは、ここではなく {s} に書く（gasho-daemon が起動するときに読む）
        \\Restart=on-failure
        \\RestartSec=5
        \\
        \\[Install]
        \\WantedBy=default.target
        \\
    , .{
        try replaced(arena, o.cwd, "%", "%%"),
        try std.mem.join(arena, " ", exec),
        try systemdQuote(arena, try std.fmt.allocPrint(arena, "PATH={s}", .{o.path})),
        ENV_FILE,
    });
}

fn xml(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out = try replaced(arena, s, "&", "&amp;");
    out = try replaced(arena, out, "<", "&lt;");
    out = try replaced(arena, out, ">", "&gt;");
    return replaced(arena, out, "\"", "&quot;");
}

/// The label of the launchd agent.
pub const LAUNCHD_LABEL = "local.gasho.daemon";

/// The name of the systemd user service.
pub const SYSTEMD_UNIT = "gasho-daemon.service";

/// Where `service install` writes the service's file: null on a system without systemd or launchd.
pub fn serviceFile(arena: Allocator, home: []const u8) Allocator.Error!?[]const u8 {
    return serviceFileOn(arena, home, install.os_name, util.getenv("XDG_CONFIG_HOME"));
}

/// serviceFile on the system `os` names, with XDG_CONFIG_HOME at `xdg_config`.
pub fn serviceFileOn(arena: Allocator, home: []const u8, os: []const u8, xdg_config: ?[]const u8) Allocator.Error!?[]const u8 {
    if (std.mem.eql(u8, os, "linux")) {
        const base = if (xdg_config) |x| (if (x.len > 0) x else try install.join(arena, &.{ home, ".config" })) else try install.join(arena, &.{ home, ".config" });
        return try install.join(arena, &.{ base, "systemd", "user", SYSTEMD_UNIT });
    }
    if (std.mem.eql(u8, os, "macos")) return try install.join(arena, &.{ home, "Library", "LaunchAgents", LAUNCHD_LABEL ++ ".plist" });
    return null;
}

/// How long launchd's agent may take to go after `launchctl bootout`, in steps of launchd_poll seconds (10 s).
pub const LAUNCHD_GONE_POLLS = 50;
const launchd_poll = "0.2";
/// How many quiet tries of `launchctl bootstrap`, a second apart, come before its last one (whose error is shown).
pub const LAUNCHD_BOOTSTRAP_RETRIES = 5;

/// A command the service manager is given; one that may fail does so quietly.
pub const ServiceStep = struct {
    argv: []const []const u8,
    may_fail: bool,
};

fn step(arena: Allocator, argv: []const []const u8, may_fail: bool) Allocator.Error!ServiceStep {
    return .{ .argv = try arena.dupe([]const u8, argv), .may_fail = may_fail };
}

/// The form of a service's file for `layout`: copy starts the copy at the path that stays, script runs SERVICE_SCRIPT on
/// `current`, ts_script runs TS_SERVICE_SCRIPT on current's package and cli runs Node.js on current's lib/cli.js.
pub const ServiceForm = enum { copy, script, ts_script, cli };

pub fn serviceForm(arena: Allocator, text: []const u8, layout: Layout) Allocator.Error!?ServiceForm {
    const argv = try serviceArgv(arena, text) orelse return null;
    const at = struct {
        fn is(a: []const []const u8, i: usize, x: []const u8) bool {
            return i < a.len and std.mem.eql(u8, a[i], x);
        }
    }.is;
    if (argv.len == 2 and at(argv, 0, layout.service_copy) and at(argv, 1, "run")) return .copy;
    const shell = at(argv, 0, "/bin/sh") and at(argv, 1, "-c");
    if (shell and at(argv, 2, install.SERVICE_SCRIPT) and at(argv, 5, layout.current)) return .script;
    if (shell and at(argv, 2, install.TS_SERVICE_SCRIPT) and at(argv, 5, try install.tsPackageIn(arena, layout.current))) return .ts_script;
    if (argv.len == 3 and at(argv, 1, try install.cliIn(arena, layout.current)) and at(argv, 2, "run")) return .cli;
    return null;
}

/// launchd's commands that replace a loaded agent with the one in `file`: bootout (it may fail), then wait until launchd
/// has let the agent go, then bootstrap. The scripts get their values as arguments, never quoted into them.
pub fn launchdReplaceCommands(arena: Allocator, label: []const u8, file: []const u8, uid: u32) Allocator.Error![]const ServiceStep {
    const domain = try std.fmt.allocPrint(arena, "gui/{d}", .{uid});
    const target = try std.fmt.allocPrint(arena, "{s}/{s}", .{ domain, label });
    const wait = std.fmt.comptimePrint("i=0; while launchctl print \"$1\" >/dev/null 2>&1; do i=$((i+1)); [ \"$i\" -ge {d} ] && exit 0; sleep {s}; done", .{ LAUNCHD_GONE_POLLS, launchd_poll });
    const bootstrap = std.fmt.comptimePrint("n=0; until launchctl bootstrap \"$1\" \"$2\" 2>/dev/null; do n=$((n+1)); sleep 1; if [ \"$n\" -ge {d} ]; then exec launchctl bootstrap \"$1\" \"$2\"; fi; done", .{LAUNCHD_BOOTSTRAP_RETRIES});
    return arena.dupe(ServiceStep, &.{
        try step(arena, &.{ "launchctl", "bootout", target }, true),
        try step(arena, &.{ "/bin/sh", "-c", wait, "sh", target }, true),
        try step(arena, &.{ "/bin/sh", "-c", bootstrap, "sh", domain, file }, false),
    });
}

/// The commands that make the service manager read the service's file again and start the daemon with it.
pub fn activateCommands(arena: Allocator, file: []const u8, uid: u32) Allocator.Error![]const ServiceStep {
    return activateCommandsOn(arena, install.os_name, file, uid);
}

/// activateCommands on the system `os` names: launchd on macOS, systemd elsewhere.
pub fn activateCommandsOn(arena: Allocator, os: []const u8, file: []const u8, uid: u32) Allocator.Error![]const ServiceStep {
    if (std.mem.eql(u8, os, "macos")) return launchdReplaceCommands(arena, LAUNCHD_LABEL, file, uid);
    const unit = "gasho-daemon";
    return arena.dupe(ServiceStep, &.{
        try step(arena, &.{ "systemctl", "--user", "daemon-reload" }, false),
        try step(arena, &.{ "systemctl", "--user", "enable", unit }, false),
        try step(arena, &.{ "systemctl", "--user", "restart", unit }, false),
    });
}

/// A launchd agent (~/Library/LaunchAgents/local.gasho.daemon.plist).
pub fn launchdPlist(arena: Allocator, o: ServiceInput) Allocator.Error![]const u8 {
    const log_file = try xml(arena, try install.join(arena, &.{ o.home, "Library/Logs/gasho-daemon.log" }));
    var args: std.ArrayList(u8) = .empty;
    for (o.argv) |a| try args.print(arena, "    <string>{s}</string>\n", .{try xml(arena, a)});
    try args.appendSlice(arena, "    <string>run</string>");
    return std.fmt.allocPrint(arena,
        \\<?xml version="1.0" encoding="UTF-8"?>
        \\<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        \\<plist version="1.0">
        \\<dict>
        \\  <key>Label</key>
        \\  <string>{s}</string>
        \\  <key>ProgramArguments</key>
        \\  <array>
        \\{s}
        \\  </array>
        \\  <key>WorkingDirectory</key>
        \\  <string>{s}</string>
        \\  <key>EnvironmentVariables</key>
        \\  <dict>
        \\    <key>PATH</key>
        \\    <string>{s}</string>
        \\  </dict>
        \\  <key>RunAtLoad</key>
        \\  <true/>
        \\  <key>KeepAlive</key>
        \\  <true/>
        \\  <key>ThrottleInterval</key>
        \\  <integer>5</integer>
        \\  <key>StandardOutPath</key>
        \\  <string>{s}</string>
        \\  <key>StandardErrorPath</key>
        \\  <string>{s}</string>
        \\</dict>
        \\</plist>
        \\
    , .{ LAUNCHD_LABEL, args.items, try xml(arena, o.cwd), try xml(arena, o.path), log_file, log_file });
}

// ---- the Node.js the service's file names (node-path.ts) -------------------------------------------------------------

pub const Cellar = struct { prefix: []const u8, formula: []const u8 };

/// Homebrew's folder of a version of its node formula: the prefix it is under, and the formula (node, node@24).
pub fn cellarNode(arena: Allocator, node: []const u8) Allocator.Error!?Cellar {
    const m = regex.of("^(.*)/Cellar/(node(?:@[^/]+)?)/[^/]+/bin/node$").match(node) orelse return null;
    const prefix = m.group(1) orelse "";
    return .{
        .prefix = if (prefix.len == 0) "/" else try arena.dupe(u8, prefix),
        .formula = try arena.dupe(u8, m.group(2).?),
    };
}

/// Where a path leads (std::fs::canonicalize).
pub const Resolver = struct {
    io: Io,

    pub fn realpath(r: Resolver, arena: Allocator, file: []const u8) ?[]const u8 {
        return fs.canonicalize(arena, r.io, file) catch null;
    }
};

/// A path to `node` that stays the same across Homebrew's versions and leads to the same file: the formula's link in opt,
/// then the one in bin. Any other path, or one whose links lead elsewhere, is kept as it is.
pub fn stableNode(arena: Allocator, node: []const u8, resolver: anytype) Allocator.Error![]const u8 {
    const c = try cellarNode(arena, node) orelse return node;
    const target = resolver.realpath(arena, node) orelse return node;
    const base = if (std.mem.eql(u8, c.prefix, "/")) "" else c.prefix;
    for ([_][]const u8{
        try std.fmt.allocPrint(arena, "{s}/opt/{s}/bin/node", .{ base, c.formula }),
        try std.fmt.allocPrint(arena, "{s}/bin/node", .{base}),
    }) |link| {
        if (resolver.realpath(arena, link)) |to| if (std.mem.eql(u8, to, target)) return link;
    }
    return node;
}

fn unescapeXml(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out = try replaced(arena, s, "&quot;", "\"");
    out = try replaced(arena, out, "&lt;", "<");
    out = try replaced(arena, out, "&gt;", ">");
    return replaced(arena, out, "&amp;", "&");
}

/// The words of systemd's ExecStart: quoted ones (with \x, %% and $$ undone) and bare ones.
fn execWords(arena: Allocator, line: []const u8) Allocator.Error![]const []const u8 {
    const word = regex.of("\"((?:[^\"\\\\]|\\\\.)*)\"|(\\S+)");
    var words: std.ArrayList([]const u8) = .empty;
    var from: usize = 0;
    while (from < line.len) {
        const m = regex.matchWith(word.compiledPattern(), line, from) orelse break;
        if (m.group(1)) |quoted| {
            var out: std.ArrayList(u8) = .empty;
            var i: usize = 0;
            while (i < quoted.len) : (i += 1) {
                if (quoted[i] == '\\' and i + 1 < quoted.len) i += 1;
                try out.append(arena, quoted[i]);
            }
            try words.append(arena, try replaced(arena, try replaced(arena, out.items, "%%", "%"), "$$", "$"));
        } else try words.append(arena, m.group(2).?);
        from = m.end();
    }
    return words.items;
}

/// The command a service's file runs: the words of systemd's ExecStart, or launchd's ProgramArguments.
pub fn serviceArgv(arena: Allocator, text: []const u8) Allocator.Error!?[]const []const u8 {
    if (regex.of("(?m)^ExecStart=(.*)$").match(text)) |m| return try execWords(arena, m.group(1).?);
    const m = regex.of("<key>ProgramArguments</key>\\s*<array>([\\s\\S]*?)</array>").match(text) orelse return null;
    const inner = m.group(1).?;
    var words: std.ArrayList([]const u8) = .empty;
    const string = regex.of("<string>([^<]*)</string>");
    var from: usize = 0;
    while (from < inner.len) {
        const s = regex.matchWith(string.compiledPattern(), inner, from) orelse break;
        try words.append(arena, try unescapeXml(arena, s.group(1).?));
        from = s.end();
    }
    return words.items;
}

/// The Node.js a service's file runs: the one SERVICE_SCRIPT (or TS_SERVICE_SCRIPT) is given, or the first word of the
/// command; null when that is gasho-daemon itself, which names no Node.js.
pub fn serviceNode(arena: Allocator, text: []const u8) Allocator.Error!?[]const u8 {
    const argv = try serviceArgv(arena, text) orelse return null;
    if (argv.len > 2 and std.mem.eql(u8, argv[0], "/bin/sh") and std.mem.eql(u8, argv[1], "-c") and
        (std.mem.eql(u8, argv[2], install.SERVICE_SCRIPT) or std.mem.eql(u8, argv[2], install.TS_SERVICE_SCRIPT)))
    {
        return if (argv.len > 4) argv[4] else null;
    }
    if (argv.len == 0) return null;
    if (std.mem.eql(u8, std.fs.path.basename(argv[0]), install.PROGRAM)) return null;
    return argv[0];
}

/// The value of `key` in a launchd agent: the <string> after <key>key</key> (the first one). `key` has no character a
/// pattern takes otherwise.
fn plistString(arena: Allocator, text: []const u8, comptime key: []const u8) Allocator.Error!?[]const u8 {
    const m = regex.of("<key>" ++ key ++ "</key>\\s*<string>([^<]*)</string>").match(text) orelse return null;
    return try unescapeXml(arena, m.group(1).?);
}

/// A launchd agent of the form before on macOS (SERVICE_SCRIPT on `current`), as `service install` wrote it, with the same
/// PATH, folders and Node.js but for what launchd starts: the copy. Only when the whole file is what `service install`
/// wrote with them, so that nothing put in by hand is lost; null otherwise, and for a systemd unit.
pub fn copyPlistOf(arena: Allocator, text: []const u8, layout: Layout) Allocator.Error!?[]const u8 {
    if (try serviceForm(arena, text, layout) != .script) return null;
    const node = try serviceNode(arena, text) orelse return null;
    const home = try plistString(arena, text, "WorkingDirectory") orelse return null;
    const path = try plistString(arena, text, "PATH") orelse return null;
    const before = try launchdPlist(arena, .{ .argv = try install.managedArgv(arena, node, layout), .cwd = home, .path = path, .home = home });
    if (!std.mem.eql(u8, before, text)) return null;
    return try launchdPlist(arena, .{ .argv = try install.copyArgv(arena, layout), .cwd = home, .path = path, .home = home });
}

test {
    _ = @import("setup_test.zig");
}
