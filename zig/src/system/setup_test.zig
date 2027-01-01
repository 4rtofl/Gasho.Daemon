// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// setup/tests.rs: the service's files, the PATH it gets, the checks of `doctor`, and the Node.js the service names.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const hooks = @import("../core/hooks.zig");
const install = @import("install.zig");
const installer = @import("installer.zig");
const setup = @import("setup.zig");
const Why = @import("../base/why.zig").Why;
const Level = setup.Level;
const t = std.testing;
const eql = t.expectEqualStrings;
const contains = @import("test_support.zig").contains;

/// The service's file the TypeScript gasho-daemon 0.41.0 writes (on Linux x64).
fn fixture(a: Allocator, name: []const u8) ![]const u8 {
    var up: []const u8 = "";
    for (0..6) |_| {
        const file = try std.mem.concat(a, u8, &.{ up, "daemon/tests/fixtures/service/", name });
        if (fs.readText(a, t.io, file)) |text| return text else |_| {}
        up = try std.mem.concat(a, u8, &.{ up, "../" });
    }
    return error.FixtureNotFound;
}

fn expectWords(expected: []const []const u8, actual: []const []const u8) !void {
    try t.expectEqual(expected.len, actual.len);
    for (expected, actual) |e, x| try eql(e, x);
}

/// The command the TypeScript gasho-daemon 0.41.0's `service install` writes (TS_SERVICE_SCRIPT on current's package).
fn tsArgv(a: Allocator, node: []const u8, layout: install.Layout) ![]const []const u8 {
    return a.dupe([]const u8, &.{ "/bin/sh", "-c", install.TS_SERVICE_SCRIPT, "gasho-daemon", node, try install.tsPackageIn(a, layout.current), "native/linux-x64/gasho-daemon" });
}

test "the_services_files_are_written_as_the_typescript_gasho_daemon_writes_them_and_each_form_is_told_apart" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const layout = try install.layoutIn(a, "/home/u/.local/share/gasho/daemon");
    const node = "/opt/node 24/bin/node";
    const path = try setup.servicePath(a, node, "/usr/bin:/home/u/.npm/_npx/x/node_modules/.bin:/opt/node 24/bin:/home/u/100%/bin");
    var input: setup.ServiceInput = .{ .argv = try tsArgv(a, node, layout), .cwd = "/home/u", .path = path, .home = "/home/u" };
    const unit_fixture = try fixture(a, "gasho-daemon.service");
    const plist_fixture = try fixture(a, "local.gasho.daemon.plist");
    // Byte for byte the TypeScript one's, given its command: the rest of the file is the same in either.
    try eql(unit_fixture, try setup.systemdUnit(a, input));
    try eql(plist_fixture, try setup.launchdPlist(a, input));
    for ([_][]const u8{ unit_fixture, plist_fixture }) |text| {
        try t.expectEqual(setup.ServiceForm.ts_script, (try setup.serviceForm(a, text, layout)).?);
        try eql(node, (try setup.serviceNode(a, text)).?);
    }
    // The form `gasho-daemon install` writes: read back as it was written, with the Node.js for the TypeScript one.
    const argv = try install.managedArgv(a, node, layout);
    input.argv = argv;
    for ([_][]const u8{ try setup.systemdUnit(a, input), try setup.launchdPlist(a, input) }) |text| {
        try t.expectEqual(setup.ServiceForm.script, (try setup.serviceForm(a, text, layout)).?);
        try expectWords(try std.mem.concat(a, []const u8, &.{ argv, &.{"run"} }), (try setup.serviceArgv(a, text)).?);
        try eql(node, (try setup.serviceNode(a, text)).?);
    }
    // The form the TypeScript `service install` wrote before 0.41.0, and another layout's.
    var cli = input;
    cli.argv = &.{ node, try install.cliIn(a, layout.current) };
    try t.expectEqual(setup.ServiceForm.cli, (try setup.serviceForm(a, try setup.systemdUnit(a, cli), layout)).?);
    const elsewhere = try install.layoutIn(a, "/elsewhere");
    try t.expect(try setup.serviceForm(a, try setup.systemdUnit(a, input), elsewhere) == null);
    try t.expect(try setup.serviceForm(a, "nothing", layout) == null);
}

test "the_services_script_runs_as_systemd_and_launchd_give_it_its_words" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-setup-");
    defer dir.deinit();
    const layout = try install.layoutIn(a, dir.path);
    const version = try dir.join(a, "versions/1.0.0");
    const binary = try install.binaryIn(a, version);
    try Dir.cwd().createDirPath(t.io, version);
    try util.writeProgram(t.io, binary, "#!/bin/sh\necho \"rust $*\"\n");
    try Dir.cwd().symLink(t.io, "versions/1.0.0", layout.current, .{});
    const argv = try install.managedArgv(a, "/no/node", layout);
    const unit = try setup.systemdUnit(a, .{ .argv = argv, .cwd = "/", .path = "/usr/bin:/bin", .home = "/h" });
    const words = (try setup.serviceArgv(a, unit)).?;
    var failure: util.RunError = .{};
    const out = try util.runBoth(a, t.io, words[0], words[1..], .{}, &failure);
    try eql("rust run\n", out.stdout);
}

test "versions_are_read_from_what_the_tools_print_and_compared" {
    try t.expectEqual([3]u64{ 24, 22, 2 }, setup.versionOf("v24.22.2").?);
    try t.expectEqual([3]u64{ 0, 45, 1 }, setup.versionOf("zellij 0.45.1").?);
    try t.expectEqual([3]u64{ 2, 1, 323 }, setup.versionOf("2.1.323 (Claude Code)").?);
    try t.expectEqual([3]u64{ 2, 43, 0 }, setup.versionOf("git version 2.43").?);
    try t.expect(setup.versionOf("no version") == null);
    try t.expect(setup.atLeast(&.{ 0, 45, 1 }, &.{ 0, 45 }));
    try t.expect(!setup.atLeast(&.{ 0, 44, 9 }, &.{ 0, 45 }));
    try t.expect(setup.atLeast(&.{ 25, 0, 0 }, &.{24}));
}

test "the_service_gets_nodes_folder_first_then_the_shells_path_each_once_without_what_npx_puts_on_it" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try eql("/opt/node/bin:/usr/bin:/home/u/.local/bin", try setup.servicePath(a, "/opt/node/bin/node", "/usr/bin:/opt/node/bin:/home/u/.local/bin"));
    try eql("/usr/bin", try setup.servicePath(a, "/usr/bin/node", null));
    // No Node.js found ("node", as node_of says then): the shell's PATH alone.
    try eql("/usr/bin:/bin", try setup.servicePath(a, "node", "/usr/bin:/bin"));
    const npx_path = try std.mem.join(a, ":", &.{
        "/home/u/.npm/_npx/24d82d1acaca0cc6/node_modules/.bin",
        "/home/u/node_modules/.bin",
        "/home/node_modules/.bin",
        "/node_modules/.bin",
        "/opt/node/lib/node_modules/npm/node_modules/@npmcli/run-script/lib/node-gyp-bin",
        "/opt/node/bin",
        "/home/u/.local/bin",
        "/usr/bin",
    });
    try eql("/opt/node/bin:/home/u/.local/bin:/usr/bin", try setup.servicePath(a, "/opt/node/bin/node", npx_path));
}

test "the_systemd_unit_quotes_its_command_and_escapes_percent_and_the_launchd_agent_escapes_xml" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const repo = "/home/u/repos/Gasho 100%";
    const unit = try setup.systemdUnit(a, .{ .argv = &.{ "/opt/node 24/bin/node", repo ++ "/x" }, .cwd = repo, .path = "/opt/node 24/bin:/usr/bin", .home = "/home/u" });
    try contains(unit, "\nWorkingDirectory=/home/u/repos/Gasho 100%%\n");
    try contains(unit, "\nExecStart=\"/opt/node 24/bin/node\" \"/home/u/repos/Gasho 100%%/x\" run\n");
    try contains(unit, "\nEnvironment=\"PATH=/opt/node 24/bin:/usr/bin\"\n");
    const mac = "/Users/u/Gasho & <co>'s";
    const plist = try setup.launchdPlist(a, .{ .argv = &.{ "/opt/node 24/bin/node", mac ++ "/x" }, .cwd = mac, .path = "/usr/bin", .home = "/Users/u" });
    try contains(plist, "<string>/Users/u/Gasho &amp; &lt;co&gt;'s/x</string>");
    try t.expect(std.mem.indexOf(u8, plist, "& <co>") == null);
    try contains(plist, "<string>/Users/u/Library/Logs/gasho-daemon.log</string>");
}

test "the_checks_are_listed_with_their_marks_the_names_lined_up_and_a_summary" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const text = try setup.formatChecks(a, &.{
        .{ .level = .ok, .name = "Node.js", .detail = "24.22.2" },
        .{ .level = .warn, .name = "GitHub CLI", .detail = "ログインしていません", .hint = "gh auth login" },
        .{ .level = .fail, .name = "登録", .detail = "ありません", .hint = "register" },
    }, "0.9.0");
    var lines = std.mem.splitScalar(u8, text, '\n');
    var all: std.ArrayList([]const u8) = .empty;
    while (lines.next()) |l| try all.append(a, l);
    try eql("gasho-daemon 0.9.0 のセットアップの確認", all.items[0]);
    try eql("✓ Node.js     24.22.2", all.items[2]);
    try eql("! GitHub CLI  ログインしていません", all.items[3]);
    try eql("    → gh auth login", all.items[4]);
    try eql("✗ 登録        ありません", all.items[5]);
    try contains(text, "✗ が 1 件あります");
}

fn settingsOf(a: Allocator, config: json.Value) ![]const u8 {
    var v = json.empty_object;
    try json.put(a, &v, "hooks", config);
    return js.stringify(a, v);
}

test "doctor_takes_the_relays_hooks_for_installed_and_asks_for_them_again_in_place_of_http_ones" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const file = "/h/.claude/settings.json";
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-setup-");
    defer dir.deinit();
    const program = try dir.join(a, "gasho-daemon");
    try util.writeProgram(t.io, program, "#!/bin/sh\n");
    var c = try setup.hooksCheck(a, t.io, try settingsOf(a, try hooks.hooksConfig(a, program, 7741)), file, 7741, program);
    try t.expectEqual(Level.ok, c.level);
    try eql("/h/.claude/settings.json に入っています", c.detail);
    var without = try hooks.hooksConfig(a, program, 7741);
    _ = without.object.orderedRemove("PermissionRequest");
    c = try setup.hooksCheck(a, t.io, try settingsOf(a, without), file, 7741, program);
    try t.expectEqual(Level.warn, c.level);
    try eql("PermissionRequest が入っていません", c.detail);
    c = try setup.hooksCheck(a, t.io, "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"http\",\"url\":\"http://127.0.0.1:7741/hooks\"}]}]}}", file, 7741, program);
    try t.expectEqual(Level.warn, c.level);
    try eql("古い形（HTTP）です", c.detail);
    // Another daemon's port.
    c = try setup.hooksCheck(a, t.io, try settingsOf(a, try hooks.hooksConfig(a, program, 7811)), file, 7741, program);
    try t.expectEqual(Level.warn, c.level);
    try eql("入っていません", c.detail);
}

// 4rtofl/Gasho.Epic#1425
test "doctor_takes_gasho_daemon_for_running_by_its_hook_socket_and_tells_what_keeps_the_hooks_from_arriving" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const of = struct {
        fn of(al: Allocator, answers: bool, status: ?[]const u8) ![]const setup.Check {
            var list: std.ArrayList(setup.Check) = .empty;
            try setup.daemonChecks(al, &list, "gasho-daemon", 7741, "/state/hooks-7741.sock", answers, if (status) |s| try json.parse(al, s) else null);
            return list.items;
        }
    }.of;
    var c = try of(a, true, "{\"ok\":true,\"hookSocketError\":null,\"hookPortError\":null}");
    try t.expectEqual(1, c.len);
    try t.expectEqual(Level.ok, c[0].level);
    try eql("動いています（/state/hooks-7741.sock）", c[0].detail);
    // Another program has the port: the hooks arrive, and only the sessions an older version started lose something.
    c = try of(a, true, "{\"ok\":true,\"hookPortError\":\"Address already in use\"}");
    try t.expectEqual(2, c.len);
    try t.expectEqual(Level.ok, c[0].level);
    try eql("動いています（/state/hooks-7741.sock）", c[0].detail);
    try t.expectEqual(Level.warn, c[1].level);
    try eql("127.0.0.1:7741 が使えません（Address already in use）", c[1].detail);
    // It runs, without its hook socket.
    c = try of(a, false, "{\"ok\":true,\"hookSocketError\":\"the path is too long\"}");
    try t.expectEqual(1, c.len);
    try t.expectEqual(Level.warn, c[0].level);
    try eql("動いていますが、hook を受けられません（/state/hooks-7741.sock: the path is too long）", c[0].detail);
    c = try of(a, false, null);
    try t.expectEqual(1, c.len);
    try t.expectEqual(Level.warn, c[0].level);
    try eql("動いていません", c[0].detail);
}

test "doctor_fails_the_relays_hooks_whose_program_is_gone_and_warns_of_one_other_than_this" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-setup-");
    defer dir.deinit();
    const names = [_][]const u8{ "current-gasho-daemon", "it's built", "not-runnable" };
    var made: [3][]const u8 = undefined;
    for (names, &made, [_]u32{ 0o755, 0o755, 0o644 }) |n, *p, mode| {
        p.* = try dir.join(a, n);
        try util.writeProgram(t.io, p.*, "#!/bin/sh\n");
        try fs.setMode(t.io, p.*, mode);
    }
    const current, const built, const not_runnable = made;
    const of = struct {
        fn of(al: Allocator, hooks_program: []const u8, program: []const u8) !setup.Check {
            return setup.hooksCheck(al, t.io, try settingsOf(al, try hooks.hooksConfig(al, hooks_program, 7741)), "/h/.claude/settings.json", 7741, program);
        }
    }.of;
    // Built from a clone, then removed (cargo clean) or moved: every hook would fail.
    for ([_][]const u8{ try dir.join(a, "target/release/gasho-daemon"), not_runnable, "" }) |gone| {
        const c = try of(a, gone, current);
        try t.expectEqual(Level.fail, c.level);
        try eql(try std.fmt.allocPrint(a, "動かすプログラムがありません（{s}）", .{if (gone.len == 0) "（空）" else gone}), c.detail);
    }
    // There and runnable, but not the gasho-daemon hooks install would write now.
    const c = try of(a, built, current);
    try t.expectEqual(Level.warn, c.level);
    try eql(try std.fmt.allocPrint(a, "{s} を動かします（今の gasho-daemon は {s}）", .{ built, current }), c.detail);
    try t.expectEqual(Level.ok, (try of(a, current, current)).level);
}

test "claude_in_chrome_the_native_messaging_host_is_looked_for_in_each_browsers_folder_and_the_program_it_names_must_run" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-setup-");
    defer dir.deinit();
    const chrome = try dir.join(a, "chrome");
    const edge = try dir.join(a, "edge");
    const dirs = [_]setup.HostDir{ .{ .browser = "Chrome", .dir = chrome }, .{ .browser = "Edge", .dir = edge } };
    const none = try setup.chromeHostCheck(a, t.io, &dirs);
    try t.expectEqual(Level.ok, none.level);
    try contains(none.detail, "このマシンの Chrome にはつながりません");

    try Dir.cwd().createDirPath(t.io, edge);
    try fs.write(t.io, try install.join(a, &.{ edge, setup.CHROME_HOST }), try std.fmt.allocPrint(a, "{{\"path\":\"{s}/gone.sh\"}}", .{dir.path}), .{});
    const broken = try setup.chromeHostCheck(a, t.io, &dirs);
    try t.expectEqual(Level.warn, broken.level);
    try contains(broken.detail, "Edge の native messaging host が起動するプログラムがありません");

    const program = try dir.join(a, "host.sh");
    try util.writeProgram(t.io, program, "#!/bin/sh\n");
    try Dir.cwd().createDirPath(t.io, chrome);
    try fs.write(t.io, try install.join(a, &.{ chrome, setup.CHROME_HOST }), try std.fmt.allocPrint(a, "{{\"path\":\"{s}\"}}", .{program}), .{});
    const ok = try setup.chromeHostCheck(a, t.io, &dirs);
    try t.expectEqual(Level.ok, ok.level);
    try t.expect(std.mem.startsWith(u8, ok.detail, "Chrome の native messaging host があります"));
}

// setup.test.ts:349
test "the_browsers_folders_of_native_messaging_hosts_are_those_of_macos_and_linux" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const mac = try setup.nativeHostDirsOn(a, "/h", "macos");
    try eql("Chrome", mac[0].browser);
    try eql("/h/Library/Application Support/Google/Chrome/NativeMessagingHosts", mac[0].dir);
    const linux = try setup.nativeHostDirsOn(a, "/h", "linux");
    try eql("Chrome", linux[0].browser);
    try eql("/h/.config/google-chrome/NativeMessagingHosts", linux[0].dir);
    try t.expectEqual(0, (try setup.nativeHostDirsOn(a, "/h", "windows")).len);
    // This machine's are those of its system.
    const here = try setup.nativeHostDirs(a, "/h");
    const named = try setup.nativeHostDirsOn(a, "/h", install.os_name);
    try t.expectEqual(named.len, here.len);
    for (here, named) |x, y| try eql(y.dir, x.dir);
}

/// A resolver with the links of a table; `cellar` leads to itself.
const Links = struct {
    cellar: []const u8,
    map: []const [2][]const u8 = &.{},
    looked_up: ?*usize = null,

    pub fn realpath(l: Links, _: Allocator, f: []const u8) ?[]const u8 {
        if (l.looked_up) |n| n.* += 1;
        if (std.mem.eql(u8, f, l.cellar)) return l.cellar;
        for (l.map) |e| if (std.mem.eql(u8, f, e[0])) return e[1];
        return null;
    }
};

/// Every path leads to `to`, or to itself when null.
const To = struct {
    to: ?[]const u8 = null,

    pub fn realpath(r: To, _: Allocator, f: []const u8) ?[]const u8 {
        return r.to orelse f;
    }
};

test "homebrews_folder_for_a_version_of_node_is_recognized_and_the_service_names_a_link_that_stays" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var c = (try setup.cellarNode(a, "/opt/homebrew/Cellar/node/26.13.0_1/bin/node")).?;
    try eql("/opt/homebrew", c.prefix);
    try eql("node", c.formula);
    c = (try setup.cellarNode(a, "/usr/local/Cellar/node@24/24.22.2/bin/node")).?;
    try eql("/usr/local", c.prefix);
    try eql("node@24", c.formula);
    for ([_][]const u8{
        "/opt/homebrew/bin/node",
        "/opt/homebrew/opt/node/bin/node",
        "/home/u/.local/opt/node-v24.22.2-linux-x64/bin/node",
        "/home/u/.nvm/versions/node/v24.22.2/bin/node",
    }) |other| try t.expect(try setup.cellarNode(a, other) == null);
    const cellar = "/opt/homebrew/Cellar/node/26.13.0_1/bin/node";
    const opt: Links = .{ .cellar = cellar, .map = &.{.{ "/opt/homebrew/opt/node/bin/node", cellar }} };
    try eql("/opt/homebrew/opt/node/bin/node", try setup.stableNode(a, cellar, opt));
    const bin: Links = .{ .cellar = cellar, .map = &.{.{ "/opt/homebrew/bin/node", cellar }} };
    try eql("/opt/homebrew/bin/node", try setup.stableNode(a, cellar, bin));
    // bin/node is another formula's (node@24 linked), opt/node is gone: the Cellar path stays.
    const other: Links = .{ .cellar = cellar, .map = &.{.{ "/opt/homebrew/bin/node", "/opt/homebrew/Cellar/node@24/24.22.2/bin/node" }} };
    try eql(cellar, try setup.stableNode(a, cellar, other));
    var looked_up: usize = 0;
    const never: Links = .{ .cellar = cellar, .looked_up = &looked_up };
    for ([_][]const u8{ "/home/u/.local/opt/node-v24.22.2-linux-x64/bin/node", "/usr/bin/node" }) |node| try eql(node, try setup.stableNode(a, node, never));
    try t.expectEqual(0, looked_up);
}

// node-path.test.ts:42
test "a_keg_only_node_24_not_linked_in_bin_gets_its_link_in_opt" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // A Homebrew prefix: Cellar/node@24/<version>/bin/node, and opt/node@24 linked to it; no bin/node.
    var tmp = try fs.TempDir.init(t.io, t.allocator, "gasho-brew-");
    defer tmp.deinit();
    const prefix = try fs.canonicalize(a, t.io, tmp.path);
    const keg = try install.join(a, &.{ prefix, "Cellar/node@24/24.22.2" });
    try Dir.cwd().createDirPath(t.io, try install.join(a, &.{ keg, "bin" }));
    try fs.write(t.io, try install.join(a, &.{ keg, "bin/node" }), "", .{});
    try Dir.cwd().createDirPath(t.io, try install.join(a, &.{ prefix, "opt" }));
    try Dir.cwd().symLink(t.io, "../Cellar/node@24/24.22.2", try install.join(a, &.{ prefix, "opt/node@24" }), .{});
    const resolver: setup.Resolver = .{ .io = t.io };
    const node = resolver.realpath(a, try install.join(a, &.{ keg, "bin/node" })).?;
    try eql(try install.join(a, &.{ prefix, "opt/node@24/bin/node" }), try setup.stableNode(a, node, resolver));
}

fn unitOf(a: Allocator, node: []const u8) ![]const u8 {
    return setup.launchdPlist(a, .{ .argv = &.{ node, "/h/cli.js" }, .cwd = "/h", .path = "/usr/bin", .home = "/h" });
}

test "the_nodejs_of_a_services_file_is_read_back_and_doctor_warns_about_homebrews_folder_for_one_version" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const quoted = "/opt/n%de \"x\"/bin/node";
    const input: setup.ServiceInput = .{ .argv = &.{ quoted, "/h/cli.js" }, .cwd = "/h", .path = "/usr/bin", .home = "/h" };
    try eql(quoted, (try setup.serviceNode(a, try setup.systemdUnit(a, input))).?);
    try eql("/a&b/<n>/node", (try setup.serviceNode(a, try unitOf(a, "/a&b/<n>/node"))).?);
    try eql("/usr/bin/node", (try setup.serviceNode(a, "ExecStart=/usr/bin/node /h/cli.js run\n")).?);
    try t.expect(try setup.serviceNode(a, "nothing here") == null);

    const cellar = "/opt/homebrew/Cellar/node/26.13.0_1/bin/node";
    const warn = (try setup.serviceNodeCheck(a, try unitOf(a, cellar), "npx gasho-daemon", To{ .to = "/opt/homebrew/opt/node/bin/node" })).?;
    try t.expectEqual(Level.warn, warn.level);
    try contains(warn.detail, "26.13.0_1");
    try contains(warn.hint.?, "/opt/homebrew/opt/node/bin/node");
    const same = (try setup.serviceNodeCheck(a, try unitOf(a, cellar), "npx gasho-daemon", To{})).?;
    try contains(same.hint.?, "版が変わっても変わらないパス");
    const ok = (try setup.serviceNodeCheck(a, try unitOf(a, "/opt/homebrew/opt/node/bin/node"), "x", To{})).?;
    try t.expectEqual(Level.ok, ok.level);
    try t.expect(try setup.serviceNodeCheck(a, "", "x", To{}) == null);
}

test "on_macos_launchd_starts_the_copy_itself_and_the_agent_of_the_form_before_is_rewritten_to_it_only_as_written" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const layout = try install.layoutIn(a, "/Users/u/.local/share/gasho/daemon");
    const node = "/opt/homebrew/opt/node/bin/node";
    const path = try setup.servicePath(a, node, "/usr/bin:/bin");
    const plist = struct {
        fn of(al: Allocator, argv: []const []const u8, p: []const u8) ![]const u8 {
            return setup.launchdPlist(al, .{ .argv = argv, .cwd = "/Users/u", .path = p, .home = "/Users/u" });
        }
    }.of;
    // The program launchd starts (launchctl print's program) is the copy, at the path that stays across versions:
    // macOS keeps what the user allowed by that path.
    const copy = try plist(a, try install.copyArgv(a, layout), path);
    try t.expectEqual(setup.ServiceForm.copy, (try setup.serviceForm(a, copy, layout)).?);
    try expectWords(&.{ "/Users/u/.local/share/gasho/daemon/gasho-daemon", "run" }, (try setup.serviceArgv(a, copy)).?);
    // It names no Node.js: the TypeScript one runs on the first node on the service's PATH, Node.js's folder first.
    try t.expect(try setup.serviceNode(a, copy) == null);
    try t.expect(std.mem.startsWith(u8, path, "/opt/homebrew/opt/node/bin:"));

    // The agent of the form before (SERVICE_SCRIPT on current), as `service install` wrote it: the same file but for
    // what launchd starts.
    const before = try plist(a, try install.managedArgv(a, node, layout), path);
    try eql(copy, (try setup.copyPlistOf(a, before, layout)).?);
    // The copy's already, a systemd unit, one changed by hand, another layout's: left as they are.
    try t.expect(try setup.copyPlistOf(a, copy, layout) == null);
    const unit = try setup.systemdUnit(a, .{ .argv = try install.managedArgv(a, node, layout), .cwd = "/Users/u", .path = path, .home = "/Users/u" });
    try t.expect(try setup.copyPlistOf(a, unit, layout) == null);
    const by_hand = try std.mem.replaceOwned(u8, a, before, "<integer>5</integer>", "<integer>10</integer>");
    try t.expect(!std.mem.eql(u8, by_hand, before));
    try t.expect(try setup.copyPlistOf(a, by_hand, layout) == null);
    try t.expect(try setup.copyPlistOf(a, before, try install.layoutIn(a, "/elsewhere")) == null);
}

test "launchd_replaces_the_agent_as_the_typescript_one_does" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const steps = try setup.launchdReplaceCommands(a, "local.gasho.daemon", "/h/a.plist", 501);
    try expectWords(&.{ "launchctl", "bootout", "gui/501/local.gasho.daemon" }, steps[0].argv);
    try t.expect(steps[0].may_fail and steps[1].may_fail and !steps[2].may_fail);
    try eql("i=0; while launchctl print \"$1\" >/dev/null 2>&1; do i=$((i+1)); [ \"$i\" -ge 50 ] && exit 0; sleep 0.2; done", steps[1].argv[2]);
    try expectWords(&.{
        "/bin/sh",
        "-c",
        "n=0; until launchctl bootstrap \"$1\" \"$2\" 2>/dev/null; do n=$((n+1)); sleep 1; if [ \"$n\" -ge 5 ]; then exec launchctl bootstrap \"$1\" \"$2\"; fi; done",
        "sh",
        "gui/501",
        "/h/a.plist",
    }, steps[2].argv);
}

test "service_install_writes_the_unit_where_systemd_or_launchd_reads_it_and_restarts_the_daemon_with_it" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const unit = struct {
        fn of(al: Allocator, home: []const u8, xdg: ?[]const u8) ![]const u8 {
            return (try setup.serviceFileOn(al, home, "linux", xdg)).?;
        }
    }.of;
    try eql("/home/u/.config/systemd/user/gasho-daemon.service", try unit(a, "/home/u", null));
    try eql(try unit(a, "/home/u", null), try unit(a, "/home/u", ""));
    try eql("/cfg/systemd/user/gasho-daemon.service", try unit(a, "/home/u", "/cfg"));
    try eql("/Users/u/Library/LaunchAgents/local.gasho.daemon.plist", (try setup.serviceFileOn(a, "/Users/u", "macos", "/cfg")).?);
    try t.expect(try setup.serviceFileOn(a, "C:/u", "windows", null) == null);
    const linux = try setup.activateCommandsOn(a, "linux", "/x", 1000);
    var joined: [3][]const u8 = undefined;
    for (linux, &joined) |s, *j| {
        j.* = try std.mem.join(a, " ", s.argv);
        try t.expect(!s.may_fail);
    }
    try expectWords(&.{ "systemctl --user daemon-reload", "systemctl --user enable gasho-daemon", "systemctl --user restart gasho-daemon" }, &joined);
    // launchd: bootout, wait until the agent is gone, bootstrap (tried again on failure); run below.
    const plist = "/Users/u/Library/LaunchAgents/local.gasho.daemon.plist";
    const mac = try setup.activateCommandsOn(a, "macos", plist, 501);
    const replace = try setup.launchdReplaceCommands(a, setup.LAUNCHD_LABEL, plist, 501);
    try t.expectEqual(replace.len, mac.len);
    for (replace, mac) |x, y| {
        try expectWords(x.argv, y.argv);
        try t.expectEqual(x.may_fail, y.may_fail);
    }
}

// launchd.test.ts: the commands that replace the agent, run against a fake launchctl that behaves as the one in
// 4rtofl/Gasho.Legacy#87: bootout returns while the old agent is still registered, and bootstrap fails with 5
// (Input/output error) until launchd has let it go. This machine's launchd and systemd are not touched.

const FAKE_LAUNCHCTL =
    \\#!/bin/sh
    \\dir=$(dirname "$0")
    \\echo "$*" >> "$dir/calls"
    \\left=$(cat "$dir/left" 2>/dev/null || echo 0)
    \\fails=$(cat "$dir/fails" 2>/dev/null || echo 0)
    \\case "$1" in
    \\  bootout) exit 0 ;;
    \\  print)
    \\    if [ "$left" -gt 0 ]; then echo $((left - 1)) > "$dir/left"; exit 0; fi
    \\    echo "Could not find service" >&2; exit 113 ;;
    \\  bootstrap)
    \\    if [ "$left" -gt 0 ] || [ "$fails" -gt 0 ]; then
    \\      [ "$fails" -gt 0 ] && echo $((fails - 1)) > "$dir/fails"
    \\      echo "Bootstrap failed: 5: Input/output error" >&2; exit 5
    \\    fi
    \\    exit 0 ;;
    \\esac
    \\
;

/// A sleep that only notes how long it was asked to wait.
const FAKE_SLEEP = "#!/bin/sh\necho \"$*\" >> \"$(dirname \"$0\")/slept\"\n";

const BOOTSTRAP = "bootstrap gui/501 /Users/u/Library/LaunchAgents/local.gasho.daemon.plist";
const PRINT = "print gui/501/local.gasho.daemon";

const Replaced = struct {
    calls: []const []const u8,
    slept: []const []const u8,
    @"error": ?[]const u8,
};

fn linesOf(a: Allocator, file: []const u8) ![]const []const u8 {
    const text = fs.readText(a, t.io, file) catch return &.{};
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.tokenizeScalar(u8, text, '\n');
    while (it.next()) |l| try out.append(a, l);
    return out.items;
}

/// Runs the commands as `gasho-daemon install` does on macOS (installer.activate), with the fakes first on PATH.
/// `left`: how many more `launchctl print` find the old agent; `fails`: how many bootstraps fail anyway.
fn replaceAgent(a: Allocator, left: u32, fails: u32) !Replaced {
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-launchd-");
    defer dir.deinit();
    try util.writeProgram(t.io, try dir.join(a, "launchctl"), FAKE_LAUNCHCTL);
    try util.writeProgram(t.io, try dir.join(a, "sleep"), FAKE_SLEEP);
    try fs.write(t.io, try dir.join(a, "left"), try std.fmt.allocPrint(a, "{d}", .{left}), .{});
    try fs.write(t.io, try dir.join(a, "fails"), try std.fmt.allocPrint(a, "{d}", .{fails}), .{});
    const path = try std.fmt.allocPrint(a, "{s}:{s}", .{ dir.path, util.getenv("PATH") orelse "" });
    var why: Why = .{};
    var said: ?[]const u8 = null;
    installer.runSteps(a, t.io, try setup.activateCommandsOn(a, "macos", "/Users/u/Library/LaunchAgents/local.gasho.daemon.plist", 501), path, &why) catch |e| switch (e) {
        error.Failed => said = why.text,
        else => return e,
    };
    return .{ .calls = try linesOf(a, try dir.join(a, "calls")), .slept = try linesOf(a, try dir.join(a, "slept")), .@"error" = said };
}

test "bootstrap_waits_until_launchd_has_let_the_old_agent_go_after_bootout" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const r = try replaceAgent(arena.allocator(), 3, 0);
    try t.expect(r.@"error" == null);
    try expectWords(&.{ "bootout gui/501/local.gasho.daemon", PRINT, PRINT, PRINT, PRINT, BOOTSTRAP }, r.calls);
    try expectWords(&.{ "0.2", "0.2", "0.2" }, r.slept);
}

test "an_agent_that_was_not_loaded_is_bootstrapped_at_once" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const r = try replaceAgent(arena.allocator(), 0, 0);
    try t.expect(r.@"error" == null);
    try expectWords(&.{ "bootout gui/501/local.gasho.daemon", PRINT, BOOTSTRAP }, r.calls);
    try t.expectEqual(0, r.slept.len);
}

test "a_bootstrap_that_fails_anyway_is_tried_again_a_second_later" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const r = try replaceAgent(arena.allocator(), 0, 2);
    try t.expect(r.@"error" == null);
    try expectWords(&.{ BOOTSTRAP, BOOTSTRAP, BOOTSTRAP }, r.calls[2..]);
    try expectWords(&.{ "1", "1" }, r.slept);
}

test "bootstrap_gives_up_after_its_tries_with_launchctls_error_of_the_last_one" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const r = try replaceAgent(arena.allocator(), 0, 100);
    var n: usize = 0;
    for (r.calls) |c| {
        if (std.mem.eql(u8, c, BOOTSTRAP)) n += 1;
    }
    try t.expectEqual(setup.LAUNCHD_BOOTSTRAP_RETRIES + 1, n);
    // The last try is not quiet: launchctl's error goes to stderr as it is, and the step fails with its status.
    try contains(r.@"error".?, "exit status: 5");
}

test "doctor_tells_what_of_the_state_folder_others_can_read_and_how_to_narrow_it" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var dir = try fs.TempDir.init(t.io, t.allocator, "gasho-setup-");
    defer dir.deinit();
    try fs.setMode(t.io, dir.path, 0o700);
    const accounts = try dir.join(a, "accounts.json");
    try fs.write(t.io, accounts, "{}", .{});
    try fs.setMode(t.io, accounts, 0o600);
    try t.expectEqual(Level.ok, (try setup.modesCheck(a, t.io, dir.path)).level);
    try fs.setMode(t.io, accounts, 0o644);
    const c = try setup.modesCheck(a, t.io, dir.path);
    try t.expectEqual(Level.warn, c.level);
    try contains(c.detail, "accounts.json（644）");
    try contains(c.hint.?, try std.fmt.allocPrint(a, "chmod 600 '{s}'", .{accounts}));
}
