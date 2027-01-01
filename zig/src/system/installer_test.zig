// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// installer/tests.rs: `gasho-daemon install` in a layout in a temporary folder. The service manager is a stand-in: this
// machine's launchd and systemd are not touched.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const install = @import("install.zig");
const installer = @import("installer.zig");
const self_update = @import("self_update.zig");
const setup = @import("setup.zig");
const Layout = install.Layout;
const t = std.testing;
const eql = t.expectEqualStrings;
const contains = @import("test_support.zig").contains;

fn writeExec(a: Allocator, file: []const u8, text: []const u8) !void {
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(file).?);
    _ = a;
    try util.writeProgram(t.io, file, text);
}

fn read(a: Allocator, file: []const u8) ![]const u8 {
    return fs.readText(a, t.io, file);
}

fn join(a: Allocator, parts: []const []const u8) ![]const u8 {
    return install.join(a, parts);
}

/// A release as install.sh unpacks it: gasho-daemon (which says its version), gasho-terminal-host and claude-plugin/.
fn unpacked(a: Allocator, dir: []const u8, version: []const u8) !void {
    try writeExec(a, try join(a, &.{ dir, "gasho-daemon" }), try std.fmt.allocPrint(a, "#!/bin/sh\necho {s}\n", .{version}));
    try writeExec(a, try join(a, &.{ dir, "gasho-terminal-host" }), "#!/bin/sh\n");
    const skill = try join(a, &.{ dir, "claude-plugin/skills/launch-gasho-session/SKILL.md" });
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(skill).?);
    try fs.write(t.io, skill, "skill\n", .{});
}

/// The TypeScript gasho-daemon as its `service install` put it in `versions`.
fn typescript(a: Allocator, layout: Layout, version: []const u8) !void {
    const cli = try install.cliIn(a, try install.versionDir(a, layout, version));
    try Dir.cwd().createDirPath(t.io, std.fs.path.dirname(cli).?);
    try fs.write(t.io, cli, try std.fmt.allocPrint(a, "console.log(\"{s}\");\n", .{version}), .{});
}

fn lessThan(_: void, x: []const u8, y: []const u8) bool {
    return std.mem.lessThan(u8, x, y);
}

fn listing(a: Allocator, dir: []const u8) ![]const []const u8 {
    var d = try Dir.cwd().openDir(t.io, dir, .{ .iterate = true });
    defer d.close(t.io);
    var names: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (try it.next(t.io)) |e| try names.append(a, try a.dupe(u8, e.name));
    std.mem.sort([]const u8, names.items, {}, lessThan);
    return names.items;
}

fn expectList(expected: []const []const u8, actual: []const []const u8) !void {
    try t.expectEqual(expected.len, actual.len);
    for (expected, actual) |e, x| try eql(e, x);
}

fn readLink(a: Allocator, path: []const u8) ![]const u8 {
    var buf: [4096]u8 = undefined;
    const n = try Dir.cwd().readLink(t.io, path, &buf);
    return a.dupe(u8, buf[0..n]);
}

fn gone(path: []const u8) bool {
    _ = Dir.cwd().statFile(t.io, path, .{ .follow_symlinks = false }) catch return true;
    return false;
}

fn isLink(path: []const u8) bool {
    const s = Dir.cwd().statFile(t.io, path, .{ .follow_symlinks = false }) catch return false;
    return s.kind == .sym_link;
}

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,

    fn init() !Fixture {
        return .{ .arena = .init(t.allocator), .dir = try fs.TempDir.init(t.io, t.allocator, "gasho-installer-") };
    }
    fn deinit(f: *Fixture) void {
        f.dir.deinit();
        f.arena.deinit();
    }
};

test "install_takes_a_registration_or_nothing" {
    var arena: std.heap.ArenaAllocator = .init(t.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const none = try installer.parseArgs(a, &.{}, null, &why);
    try t.expect(none.server == null and none.code == null and none.name == null and !none.allow_http);
    const server = [_][]const u8{ "--server", "http://g:7740", "--name", "box" };
    const both = server ++ [_][]const u8{ "--code", "123456" };
    // The code of the environment, when there is none in the arguments.
    for ([_]installer.InstallArgs{
        try installer.parseArgs(a, &both, null, &why),
        try installer.parseArgs(a, &server, "123456", &why),
        try installer.parseArgs(a, &both, "654321", &why),
    }) |r| {
        try eql("http://g:7740", r.server.?);
        try eql("123456", r.code.?);
        try eql("box", r.name.?);
        try t.expect(!r.allow_http);
    }
    try t.expectError(error.Failed, installer.parseArgs(a, &.{}, "123456", &why));
    // 4rtofl/Gasho.Daemon#389, 4: --allow-http takes no value, with the code in either place.
    const allow = [_][]const u8{"--allow-http"};
    for ([_]installer.InstallArgs{
        try installer.parseArgs(a, &(allow ++ both), null, &why),
        try installer.parseArgs(a, &(allow ++ server), "123456", &why),
    }) |r| {
        try eql("123456", r.code.?);
        try t.expect(r.allow_http);
    }
    try t.expectError(error.Failed, installer.parseArgs(a, &allow, "123456", &why));
    for ([_][]const []const u8{
        &.{ "--server", "http://g:7740" },
        &.{ "--code", "1" },
        &.{ "--name", "box" },
        &.{"--allow-http"},
        &.{ "--server", "--code", "1" },
        &.{"--code"},
        &.{ "--version", "1.0.0" },
    }) |bad| try t.expectError(error.Failed, installer.parseArgs(a, bad, null, &why));
}

test "a_release_is_copied_flat_into_its_folder_through_a_hidden_one_with_the_link_for_the_typescript_skills" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const from = try f.dir.join(a, "unpacked");
    try unpacked(a, from, "1.0.0");
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));

    const placed = try installer.placeRelease(a, t.io, l, "1.0.0", from, &why);
    try eql(try install.versionDir(a, l, "1.0.0"), placed);
    // Nothing hidden is left.
    try expectList(&.{"1.0.0"}, try listing(a, l.versions));
    try expectList(&.{ "claude-plugin", "gasho-daemon", "gasho-terminal-host", "node_modules" }, try listing(a, placed));
    _ = try read(a, try join(a, &.{ placed, "claude-plugin/skills/launch-gasho-session/SKILL.md" }));
    const mode = (try Dir.cwd().statFile(t.io, try join(a, &.{ placed, "gasho-terminal-host" }), .{})).permissions;
    try t.expectEqual(0o755, @backingInt(mode) & 0o777);
    const program = (try install.programIn(a, t.io, placed, "node")).?;
    try expectList(&.{try install.binaryIn(a, placed)}, program);

    // What the TypeScript skills call through `current` runs the release's gasho-daemon.
    try self_update.switchTo(a, t.io, l, "1.0.0");
    const skills = try join(a, &.{ l.current, "node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon" });
    try eql("../../../../gasho-daemon", try readLink(a, skills));
    var failure: util.RunError = .{};
    const out = try util.runBoth(a, t.io, skills, &.{}, .{}, &failure);
    try eql("1.0.0\n", out.stdout);
    // And it is not taken for the TypeScript one's package.
    try t.expect(gone(try install.cliIn(a, placed)));
}

// A TypeScript version gone back to from a release takes the release for installed by its program at
// node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon: without it, it would neither go back to the release
// when its trial fails nor show it as the previous version (Gasho.Daemon#37).
test "a_placed_release_has_the_program_where_the_typescript_one_looks_for_it" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const from = try f.dir.join(a, "unpacked");
    try unpacked(a, from, "1.0.0");
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    const placed = try installer.placeRelease(a, t.io, l, "1.0.0", from, &why);

    const link = try join(a, &.{ placed, try std.fmt.allocPrint(a, "node_modules/@4rtofl/gasho-daemon/native/{s}/gasho-daemon", .{install.machine()}) });
    try eql(try join(a, &.{ placed, try installer.tsProgramLink(a) }), link);
    // fs.accessSync(binaryIn(dir), X_OK) holds, and it runs the release's gasho-daemon.
    const runs = struct {
        fn runs(al: Allocator, at: []const u8) !void {
            try t.expect(install.executable(at));
            var failure: util.RunError = .{};
            const out = try util.runBoth(al, t.io, at, &.{}, .{}, &failure);
            try eql("1.0.0\n", out.stdout);
        }
    }.runs;
    try runs(a, link);

    // A release put in place before the link was made (1.0.9 and older) gets it from `gasho-daemon install`.
    try Dir.cwd().deleteTree(t.io, try join(a, &.{ placed, "node_modules" }));
    _ = try installer.placeRelease(a, t.io, l, "1.0.0", from, &why);
    try runs(a, link);
    try t.expect(isLink(try join(a, &.{ placed, installer.TS_SKILLS_LINK })));
}

test "a_whole_release_in_place_is_kept_and_a_half_one_replaced" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    const from = try f.dir.join(a, "unpacked");
    try unpacked(a, from, "1.0.0");

    // Installed already (it may run the sessions' terminals): kept as it is, even from another unpacked release.
    const there = try install.versionDir(a, l, "1.0.0");
    try unpacked(a, there, "1.0.0-there");
    _ = try installer.placeRelease(a, t.io, l, "1.0.0", from, &why);
    try eql("#!/bin/sh\necho 1.0.0-there\n", try read(a, try install.binaryIn(a, there)));
    try t.expect(isLink(try join(a, &.{ there, installer.TS_SKILLS_LINK })));

    // Run from versions/<version> itself (gasho-daemon install from the installed one): nothing is copied.
    try eql(there, try installer.placeRelease(a, t.io, l, "1.0.0", there, &why));

    // Half a release (by hand, or cut short) is replaced.
    const plugin = try join(a, &.{ there, "claude-plugin" });
    try Dir.cwd().deleteTree(t.io, plugin);
    _ = try installer.placeRelease(a, t.io, l, "1.0.0", from, &why);
    try t.expect(!gone(plugin));
    try eql("#!/bin/sh\necho 1.0.0\n", try read(a, try install.binaryIn(a, there)));

    // Not from a release: nothing changes.
    const bare = try f.dir.join(a, "bare");
    try writeExec(a, try join(a, &.{ bare, "gasho-daemon" }), "#!/bin/sh\n");
    try t.expectError(error.Failed, installer.placeRelease(a, t.io, l, "1.1.0", bare, &why));
    try contains(why.text, "no whole release");
    try expectList(&.{"1.0.0"}, try listing(a, l.versions));
}

test "the_link_in_local_bin_goes_to_current_and_a_file_there_is_left_alone" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const home = try f.dir.join(a, "home");
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    const link = try join(a, &.{ home, ".local/bin/gasho-daemon" });
    const target = try join(a, &.{ l.current, "gasho-daemon" });

    try eql(link, (try installer.linkBin(a, t.io, l, home)).linked);
    try eql(target, try readLink(a, link));
    // Again: as it is.
    try eql(link, (try installer.linkBin(a, t.io, l, home)).linked);
    // A link elsewhere (an old install) is replaced.
    try Dir.cwd().deleteFile(t.io, link);
    try Dir.cwd().symLink(t.io, "/old/gasho-daemon", link, .{});
    _ = try installer.linkBin(a, t.io, l, home);
    try eql(target, try readLink(a, link));
    try expectList(&.{"gasho-daemon"}, try listing(a, try join(a, &.{ home, ".local/bin" })));
    // A file that is no link: left.
    try Dir.cwd().deleteFile(t.io, link);
    try fs.write(t.io, link, "mine", .{});
    try eql(link, (try installer.linkBin(a, t.io, l, home)).taken);
    try eql("mine", try read(a, link));
}

test "local_bin_is_put_on_path_once_in_the_file_of_the_login_shell" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    try t.expect(installer.onPath("/h/.local/bin", "/usr/bin:/h/.local/bin/"));
    try t.expect(!installer.onPath("/h/.local/bin", "/usr/bin::/h/.local/binx"));
    const export_line = "export PATH=\"$HOME/.local/bin:$PATH\"";
    var rc = try installer.rcFor(a, t.io, "/h", "/bin/zsh", null, true);
    try eql("/h/.zshrc", rc.file);
    try eql(export_line, rc.line);
    try eql("/h/.config/zsh/.zshrc", (try installer.rcFor(a, t.io, "/h", "/usr/bin/zsh", "/h/.config/zsh", false)).file);
    try eql("/h/.bashrc", (try installer.rcFor(a, t.io, "/h", "/bin/bash", null, false)).file);
    try eql("/h/.bash_profile", (try installer.rcFor(a, t.io, "/h", "/bin/bash", null, true)).file);
    rc = try installer.rcFor(a, t.io, "/h", "/usr/bin/fish", null, false);
    try eql("/h/.config/fish/conf.d/gasho-daemon.fish", rc.file);
    try eql("fish_add_path \"$HOME/.local/bin\"", rc.line);
    try eql("/h/.profile", (try installer.rcFor(a, t.io, "/h", "", null, false)).file);

    const bashrc = try f.dir.join(a, ".bashrc");
    try fs.write(t.io, bashrc, "alias ll='ls -l'", .{});
    try t.expect(try installer.addLine(a, t.io, bashrc, export_line));
    try t.expect(!try installer.addLine(a, t.io, bashrc, export_line));
    try eql(try std.fmt.allocPrint(a, "alias ll='ls -l'\n\n{s}\n{s}\n", .{ installer.RC_MARK, export_line }), try read(a, bashrc));
    // A file that is not there yet (fish's conf.d).
    const fish = try f.dir.join(a, "conf.d/gasho-daemon.fish");
    try t.expect(try installer.addLine(a, t.io, fish, "fish_add_path x"));
    try eql(try std.fmt.allocPrint(a, "\n{s}\nfish_add_path x\n", .{installer.RC_MARK}), try read(a, fish));
}

fn homeWith(a: Allocator, f: *Fixture, name: []const u8, files: []const []const u8) ![]const u8 {
    const home = try f.dir.join(a, name);
    try Dir.cwd().createDirPath(t.io, home);
    for (files) |x| try fs.write(t.io, try join(a, &.{ home, x }), "export FOO=1\n", .{});
    return home;
}

test "on_macos_the_line_goes_to_the_file_a_login_bash_reads" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    // ~/.profile alone: a new ~/.bash_profile would keep bash from reading it.
    const home = try homeWith(a, &f, "one", &.{".profile"});
    var rc = try installer.rcFor(a, t.io, home, "/bin/bash", null, true);
    try eql(try join(a, &.{ home, ".profile" }), rc.file);
    try t.expect(try installer.addLine(a, t.io, rc.file, rc.line));
    try expectList(&.{".profile"}, try listing(a, home));
    try eql(try std.fmt.allocPrint(a, "export FOO=1\n\n{s}\n{s}\n", .{ installer.RC_MARK, rc.line }), try read(a, rc.file));
    // The line stays the only one when a file that bash reads first is made after it.
    try fs.write(t.io, try join(a, &.{ home, ".bash_profile" }), ". ~/.profile\n", .{});
    rc = try installer.rcFor(a, t.io, home, "/bin/bash", null, true);
    try eql(try join(a, &.{ home, ".profile" }), rc.file);
    try t.expect(!try installer.addLine(a, t.io, rc.file, rc.line));

    const cases = [_]struct { there: []const []const u8, read: []const u8 }{
        .{ .there = &.{ ".bash_login", ".profile" }, .read = ".bash_login" },
        .{ .there = &.{ ".bash_profile", ".profile" }, .read = ".bash_profile" },
        .{ .there = &.{ ".bash_profile", ".bash_login", ".profile" }, .read = ".bash_profile" },
        .{ .there = &.{}, .read = ".bash_profile" },
    };
    for (cases, 0..) |c, i| {
        const h = try homeWith(a, &f, try std.fmt.allocPrint(a, "case{d}", .{i}), c.there);
        try eql(try join(a, &.{ h, c.read }), (try installer.rcFor(a, t.io, h, "/bin/bash", null, true)).file);
    }
    // Elsewhere what is in the home does not matter.
    const other = try homeWith(a, &f, "other", &.{".profile"});
    try eql(try join(a, &.{ other, ".bashrc" }), (try installer.rcFor(a, t.io, other, "/bin/bash", null, false)).file);
    try eql(try join(a, &.{ other, ".zshrc" }), (try installer.rcFor(a, t.io, other, "/bin/zsh", null, true)).file);
}

test "the_service_s_file_is_written_when_it_changes_and_the_one_before_kept" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const file = try f.dir.join(a, "systemd/user/gasho-daemon.service");
    const bak = try std.mem.concat(a, u8, &.{ file, ".bak" });
    try t.expect(try installer.writeServiceFile(a, t.io, file, "one", &why));
    try t.expect(gone(bak));
    try t.expect(!try installer.writeServiceFile(a, t.io, file, "one", &why));
    try t.expect(try installer.writeServiceFile(a, t.io, file, "two", &why));
    try eql("two", try read(a, file));
    try eql("one", try read(a, bak));
}

const TooBig = struct { file: []const u8 };

fn writeTooBig(c: TooBig) anyerror!void {
    var arena: std.heap.ArenaAllocator = .init(std.heap.page_allocator);
    var why: Why = .{};
    // More than the block there is room for, which is enough for the .bak of the one before.
    const text: [8192]u8 = @splat('x');
    _ = installer.writeServiceFile(arena.allocator(), t.io, c.file, &text, &why) catch return;
    return error.WrittenAllTheSame;
}

// 4rtofl/Gasho.Epic#1626
test "a_service_s_file_that_cannot_be_written_whole_stays_as_it_was" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const file = try f.dir.join(a, "gasho-daemon.service");
    try fs.write(t.io, file, "before\n", .{});
    const term = try util.inChildWithLittleRoom(1, false, TooBig{ .file = file }, writeTooBig);
    try t.expectEqual(@as(u8, 0), term.exited);
    try eql("before\n", try read(a, file));
    try expectList(&.{ "gasho-daemon.service", "gasho-daemon.service.bak" }, try listing(a, f.dir.path));
}

fn plistOf(a: Allocator, home: []const u8, argv: []const []const u8) ![]const u8 {
    return setup.launchdPlist(a, .{ .argv = argv, .cwd = home, .path = "/usr/bin:/bin", .home = home });
}

test "the_copy_is_put_in_place_before_the_agent_that_starts_it_is_written" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    try Dir.cwd().createDirPath(t.io, l.root);
    const program = try f.dir.join(a, "unpacked/gasho-daemon");
    try writeExec(a, program, "#!/bin/sh\necho 1.0.0\n");
    const home = f.dir.path;
    // The agent of the form before starts current through /bin/sh: no copy.
    try installer.placeCopyFor(a, t.io, l, try plistOf(a, home, try install.managedArgv(a, "/n/node", l)), program, &why);
    try t.expect(gone(l.service_copy));
    // launchd cannot start a copy that is not there.
    try installer.placeCopyFor(a, t.io, l, try plistOf(a, home, try install.copyArgv(a, l)), program, &why);
    try eql(try read(a, program), try read(a, l.service_copy));
    // Where it cannot be put, it says so, before the agent is written.
    const nowhere = try install.layoutIn(a, try f.dir.join(a, "not-there"));
    try t.expectError(error.Failed, installer.placeCopyFor(a, t.io, nowhere, try plistOf(a, home, try install.copyArgv(a, nowhere)), program, &why));
    try contains(why.text, nowhere.service_copy);
}

test "what_is_installed_decides_how_it_is_taken_over" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    try t.expectEqual(.nothing, std.meta.activeTag(try installer.found(a, t.io, l, "1.0.0")));
    try typescript(a, l, "0.41.0");
    try self_update.switchTo(a, t.io, l, "0.41.0");
    try eql("0.41.0", (try installer.found(a, t.io, l, "1.0.0")).other);
    try unpacked(a, try install.versionDir(a, l, "1.0.0"), "1.0.0");
    try self_update.switchTo(a, t.io, l, "1.0.0");
    try t.expectEqual(.this, std.meta.activeTag(try installer.found(a, t.io, l, "1.0.0")));
    try eql("1.0.0", (try installer.found(a, t.io, l, "1.1.0")).other);
    // `current` to a version no longer there: as if nothing were installed.
    try self_update.switchTo(a, t.io, l, "0.40.0");
    try t.expectEqual(.nothing, std.meta.activeTag(try installer.found(a, t.io, l, "1.0.0")));
}

test "a_trial_is_seen_to_end_confirmed_or_gone_back_by_the_files_the_versions_write" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    try typescript(a, l, "0.41.0");
    try unpacked(a, try install.versionDir(a, l, "1.0.0"), "1.0.0");
    try self_update.switchTo(a, t.io, l, "0.41.0");
    const since: i64 = 1_000;
    const counted = "{\"from\":\"0.41.0\",\"to\":\"1.0.0\",\"at\":1000,\"starts\":1}";

    try self_update.beginTrial(a, t.io, l, "0.41.0", "1.0.0", since);
    try eql("1.0.0", (try self_update.currentVersion(a, t.io, l)).?);
    try t.expect(try installer.trialEnd(a, t.io, l, "0.41.0", "1.0.0", since) == null);
    // Counted by its first start: still on trial.
    try fs.write(t.io, l.trial_file, counted, .{});
    try t.expect(try installer.trialEnd(a, t.io, l, "0.41.0", "1.0.0", since) == null);

    // Confirmed: the version removes its trial.
    try Dir.cwd().deleteFile(t.io, l.trial_file);
    try t.expectEqual(.confirmed, std.meta.activeTag((try installer.trialEnd(a, t.io, l, "0.41.0", "1.0.0", since)).?));

    // Gone back by itself (startOnTrial): `current` to the version before, and why.
    try self_update.beginTrial(a, t.io, l, "0.41.0", "1.0.0", since);
    try fs.write(t.io, l.trial_file, counted, .{});
    try eql("0.41.0", (try self_update.startOnTrial(a, t.io, l, "1.0.0", 2_000)).?);
    const end = (try installer.trialEnd(a, t.io, l, "0.41.0", "1.0.0", since)).?;
    try eql("起動したあと、確かめが済む前に止まりました。", end.rolled_back.?);
    // One that went back before this switch does not count.
    try t.expect(try installer.trialEnd(a, t.io, l, "0.41.0", "1.0.0", 3_000) == null);
    try t.expect(try installer.waitForTrial(a, t.io, l, "0.41.0", "1.0.0", 3_000, .fromMilliseconds(10)) == null);
    try t.expectEqual(180, installer.trialWait(60_000).toSeconds());
}

test "the_service_managers_commands_run_in_turn_and_one_that_fails_stops_them_with_why" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const out = try f.dir.join(a, "ran");
    const step = struct {
        fn step(al: Allocator, at: []const u8, script: []const u8, may_fail: bool) !setup.ServiceStep {
            return .{ .argv = try al.dupe([]const u8, &.{ "/bin/sh", "-c", script, "sh", at }), .may_fail = may_fail };
        }
    }.step;
    try installer.runSteps(a, t.io, &.{
        try step(a, out, "echo one >> \"$1\"; exit 3", true),
        try step(a, out, "echo two >> \"$1\"", false),
    }, null, &why);
    try eql("one\ntwo\n", try read(a, out));
    // A step that fails and may not stops them, with which and why.
    try t.expectError(error.Failed, installer.runSteps(a, t.io, &.{
        try step(a, out, "exit 1", false),
        try step(a, out, "echo three >> \"$1\"", false),
    }, null, &why));
    try t.expect(std.mem.startsWith(u8, why.text, "/bin/sh -c exit 1 sh "));
    try contains(why.text, "exit status: 1");
    try eql("one\ntwo\n", try read(a, out));
}

/// A service manager that notes the file it is given and refuses it.
const Refusing = struct {
    given: std.ArrayList([]const u8) = .empty,

    fn call(ctx: ?*anyopaque, arena: Allocator, io: Io, file: []const u8, why: *Why) installer.Error!void {
        const r: *Refusing = @ptrCast(@alignCast(ctx.?));
        try r.given.append(arena, fs.readText(arena, io, file) catch return why.fail(arena, "unreadable", .{}));
        return why.fail(arena, "refused", .{});
    }
};

// 4rtofl/Gasho.Epic#1626: the record was written after `current` was switched, and what failed there undid nothing.
test "a_take_over_that_fails_leaves_the_version_before_its_records_and_its_service_s_file" {
    const RECORD = "{\"from\":\"0.40.0\",\"to\":\"0.41.0\",\"at\":1}\n";
    for ([_][]const u8{ "the record", "the switch", "the start" }) |what| {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.arena.allocator();
        var why: Why = .{};
        const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
        try typescript(a, l, "0.41.0");
        try unpacked(a, try install.versionDir(a, l, "1.0.0"), "1.0.0");
        try self_update.switchTo(a, t.io, l, "0.41.0");
        const file = try f.dir.join(a, "gasho-daemon.service");
        try fs.write(t.io, file, "before\n", .{});
        if (std.mem.eql(u8, what, "the record")) {
            // A folder at its place.
            try Dir.cwd().createDirPath(t.io, try join(a, &.{ l.update_file, "x" }));
        } else try fs.write(t.io, l.update_file, RECORD, .{});
        if (std.mem.eql(u8, what, "the switch")) {
            // A folder where switchTo makes the link aside.
            try Dir.cwd().createDirPath(t.io, try std.fmt.allocPrint(a, "{s}/current.{d}/x", .{ l.root, std.c.getpid() }));
        }
        var refusing: Refusing = .{};
        try t.expectError(error.Failed, installer.takeOver(a, t.io, l, file, "now\n", "0.41.0", "1.0.0", 1_000, .{ .ctx = &refusing, .call = Refusing.call }, &why));
        try contains(why.text, "so gasho-daemon 0.41.0 stays: ");
        try eql("0.41.0", (try self_update.currentVersion(a, t.io, l)).?);
        try eql("before\n", try read(a, file));
        try t.expect(gone(l.trial_file));
        if (!std.mem.eql(u8, what, "the record")) try eql(RECORD, try read(a, l.update_file));
        // The service manager is asked only once all is written, and then given the file before again.
        try expectList(if (std.mem.eql(u8, what, "the start")) &.{ "now\n", "before\n" } else &.{}, refusing.given.items);
    }
}

/// A stand-in for launchctl (self-update.test.ts): the agent it has loaded is the file `loaded` beside it (a copy of the
/// plist bootstrapped; none when it is not there). `bootout-fails`: bootout fails and the agent stays; `refuse`:
/// bootstrap fails for a plist with the text in it.
const FAKE_LAUNCHCTL =
    \\#!/bin/sh
    \\dir=$(dirname "$0")
    \\case "$1" in
    \\  print) [ -f "$dir/loaded" ] ;;
    \\  bootout) [ -f "$dir/bootout-fails" ] && exit 5; rm -f "$dir/loaded" ;;
    \\  bootstrap)
    \\    if [ -f "$dir/loaded" ] || { [ -f "$dir/refuse" ] && grep -qF -- "$(cat "$dir/refuse")" "$3"; }; then
    \\      echo "Bootstrap failed: 5: Input/output error" >&2
    \\      exit 5
    \\    fi
    \\    cp "$3" "$dir/loaded" ;;
    \\esac
    \\
;

const Launchd = struct {
    path: []const u8,

    fn call(ctx: ?*anyopaque, arena: Allocator, io: Io, file: []const u8, why: *Why) installer.Error!void {
        const l: *const Launchd = @ptrCast(@alignCast(ctx.?));
        return installer.runSteps(arena, io, try setup.activateCommandsOn(arena, "macos", file, 501), l.path, why);
    }
};

test "when_launchd_cannot_load_the_agent_of_the_version_taken_over_to_all_goes_back_and_launchd_loads_the_one_before" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.arena.allocator();
    var why: Why = .{};
    const bin = try f.dir.join(a, "bin");
    try writeExec(a, try join(a, &.{ bin, "launchctl" }), FAKE_LAUNCHCTL);
    try writeExec(a, try join(a, &.{ bin, "sleep" }), "#!/bin/sh\n");
    var launchd: Launchd = .{ .path = try std.fmt.allocPrint(a, "{s}:{s}", .{ bin, util.getenv("PATH") orelse "" }) };
    const l = try install.layoutIn(a, try f.dir.join(a, "daemon"));
    const home = f.dir.path;
    const file = try f.dir.join(a, "local.gasho.daemon.plist");
    // The TypeScript gasho-daemon's agent before (Node.js on its lib/cli.js), and the one `gasho-daemon install` writes.
    const before = try plistOf(a, home, &.{ "/n/node", try install.cliIn(a, l.current) });
    const now = try plistOf(a, home, try install.managedArgv(a, "/n/node", l));
    const loaded = try join(a, &.{ bin, "loaded" });

    // The TypeScript one installed and run by launchd, then taken over by 1.0.0.
    const Take = struct {
        fn run(al: Allocator, layout: Layout, b: []const u8, plist: []const u8, old: []const u8, new: []const u8, ld: *Launchd, fake: ?[2][]const u8, w: *Why) !void {
            try Dir.cwd().deleteTree(t.io, layout.root);
            for ([_][]const u8{ "refuse", "bootout-fails" }) |x| Dir.cwd().deleteFile(t.io, try install.join(al, &.{ b, x })) catch {};
            try typescript(al, layout, "0.41.0");
            try unpacked(al, try install.versionDir(al, layout, "1.0.0"), "1.0.0");
            try self_update.switchTo(al, t.io, layout, "0.41.0");
            try fs.write(t.io, plist, old, .{});
            try fs.write(t.io, try install.join(al, &.{ b, "loaded" }), old, .{});
            if (fake) |x| try fs.write(t.io, try install.join(al, &.{ b, x[0] }), x[1], .{});
            return installer.takeOver(al, t.io, layout, plist, new, "0.41.0", "1.0.0", 1_000, .{ .ctx = ld, .call = Launchd.call }, w);
        }
    };

    try Take.run(a, l, bin, file, before, now, &launchd, null, &why);
    try eql(now, try read(a, file));
    try eql(now, try read(a, loaded));
    try eql("1.0.0", (try self_update.currentVersion(a, t.io, l)).?);
    try t.expect(!gone(l.trial_file) and !gone(l.update_file));

    // bootstrap fails for the agent of 1.0.0, after bootout: its file goes back, and launchd loads that (gasho-daemon
    // is not left stopped), with the version before.
    try t.expectError(error.Failed, Take.run(a, l, bin, file, before, now, &launchd, .{ "refuse", "<string>/bin/sh</string>" }, &why));
    try t.expect(std.mem.startsWith(u8, why.text, "could not restart the service, so gasho-daemon 0.41.0 stays: "));
    try eql(before, try read(a, file));
    try eql(before, try read(a, loaded));
    try eql(before, try read(a, try std.mem.concat(a, u8, &.{ file, ".bak" })));
    try eql("0.41.0", (try self_update.currentVersion(a, t.io, l)).?);
    try t.expect(gone(l.trial_file) and gone(l.update_file));

    // bootout fails quietly and the agent before stays loaded: its file goes back to it too, with the version before,
    // so that neither runs against the other's file.
    try t.expectError(error.Failed, Take.run(a, l, bin, file, before, now, &launchd, .{ "bootout-fails", "1" }, &why));
    try eql(before, try read(a, file));
    try eql(before, try read(a, loaded));
    try eql("0.41.0", (try self_update.currentVersion(a, t.io, l)).?);
    try t.expect(gone(l.trial_file) and gone(l.update_file));
}
