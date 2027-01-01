// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tests of claude.zig (those of mock_agents/claude.rs).

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const testing = std.testing;
const json = @import("../../base/json.zig");
const fs = @import("../../base/fs.zig");
const codec = @import("../../proto/codec.zig");
const p = @import("../../proto/protocol.zig");
const Why = @import("../../base/why.zig").Why;
const hooks = @import("../../core/hooks.zig");
const control = @import("../../core/control.zig");
const history = @import("../../session/history.zig");
const skills = @import("../../session/skills.zig");
const dialogs = @import("../../session/dialogs.zig");
const transcript = @import("../../session/transcript.zig");
const tokens = @import("../../session/tokens.zig");
const permissions = @import("../../session/permissions.zig");
const model_catalog = @import("../../session/model_catalog.zig");
const media = @import("../../repo/media.zig");
const sc = @import("../../visual/screen.zig");
const claude = @import("claude.zig");
const login = @import("login.zig");
const scenario = @import("scenario.zig");
const screen = @import("screen.zig");
const orchestration = @import("orchestration.zig");
const Value = json.Value;
const Session = claude.Session;
const io = testing.io;

const SID = "00000000-0000-4000-8000-0000000000aa";
const t_ = scenario.testing_;

const Fixture = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,

    fn init() !Fixture {
        return .{ .arena = .init(testing.allocator), .dir = try .init(io, testing.allocator, "gasho-") };
    }

    fn deinit(f: *Fixture) void {
        f.arena.deinit();
        f.dir.deinit();
    }

    fn a(f: *Fixture) Allocator {
        return f.arena.allocator();
    }

    fn path(f: *Fixture, name: []const u8) ![]const u8 {
        return f.dir.join(f.a(), name);
    }

    fn write(f: *Fixture, name: []const u8, text: []const u8) !void {
        try fs.write(io, try f.path(name), text, .{ .mode = 0o666 });
    }

    fn read(f: *Fixture, name: []const u8) ![]const u8 {
        return fs.readFile(f.a(), io, try f.path(name));
    }

    /// A session of the mock in the folder, whose PermissionRequest hook keeps what it is given in hook-input.json and
    /// prints hook-answer.json; `cwd` is its folder.
    fn session(f: *Fixture, cwd: []const u8) !*Session {
        const s = try Session.create(testing.allocator, io, .{
            .file = try f.path("t.jsonl"),
            .registry_file = try f.path("1.json"),
            .session_id = SID,
            .cwd = cwd,
            .model = "claude-opus-5-5",
            .model_name = "Opus 5.5",
            .sample_folder = "/w",
        });
        const kept = s.arena.allocator();
        const hook = try std.fmt.allocPrint(kept, "cat > '{0s}/hook-input.json'; cat '{0s}/hook-answer.json'", .{f.dir.path});
        s.settings = try settingsOf(kept, try json.from(kept, .{ .hooks = .{ .PermissionRequest = .{.{ .hooks = .{.{ .type = "command", .command = hook }} }} } }));
        s.ui.tui.banner = &BANNER;
        s.files = try f.dir.join(kept, "files");
        s.reactions = try f.dir.join(kept, "reactions");
        s.home = try kept.dupe(u8, f.dir.path);
        return s;
    }

    /// The transcript's records.
    fn records(f: *Fixture) ![]const Value {
        var out: std.ArrayList(Value) = .empty;
        var lines = std.mem.tokenizeScalar(u8, try f.read("t.jsonl"), '\n');
        while (lines.next()) |l| try out.append(f.a(), try json.parse(f.a(), l));
        return out.items;
    }

    /// The texts Claude wrote, in order.
    fn said(f: *Fixture) ![]const []const u8 {
        var out: std.ArrayList([]const u8) = .empty;
        for (try f.records()) |r| {
            if (!std.mem.eql(u8, str(r, "type"), "assistant")) continue;
            const b = firstBlock(r) orelse continue;
            if (Value.asString(b.get("text"))) |t| try out.append(f.a(), t);
        }
        return out.items;
    }

    fn lastSaid(f: *Fixture) ![]const u8 {
        const all = try f.said();
        return all[all.len - 1];
    }

    /// The results of the tools, in order.
    fn results(f: *Fixture) ![]const Result {
        var out: std.ArrayList(Result) = .empty;
        for (try f.records()) |r| {
            const b = firstBlock(r) orelse continue;
            if (!std.mem.eql(u8, str(b, "type"), "tool_result")) continue;
            const content = Value.asString(b.get("content")) orelse continue;
            try out.append(f.a(), .{ .content = content, .is_error = Value.asBool(b.get("is_error")) orelse continue });
        }
        return out.items;
    }
};

const Result = struct { content: []const u8, is_error: bool };

const BANNER = [_][]const u8{
    " ▐▛███▜▌   Claude Code v" ++ claude.VERSION,
    "▝▜█████▛▘  Opus 5.5 · Claude Max",
    "  ▘▘ ▝▝    /w",
};

fn settingsOf(a: Allocator, v: Value) ![]const Value {
    return a.dupe(Value, &.{v});
}

fn str(v: Value, key: []const u8) []const u8 {
    return Value.asString(v.get(key)) orelse "";
}

/// /message/content/0
fn firstBlock(r: Value) ?Value {
    const content = Value.asArray((r.get("message") orelse return null).get("content")) orelse return null;
    return if (content.len > 0) content[0] else null;
}

fn contains(text: []const u8, part: []const u8) bool {
    return std.mem.find(u8, text, part) != null;
}

fn tui(a: Allocator) claude.Tui {
    return .{ .arena = a, .banner = &BANNER };
}

/// The screen as gasho-daemon reads it from the terminal host's dump.
fn screenOf(a: Allocator, t: *const claude.Tui) !sc.Screen {
    return sc.readScreen(a, try std.mem.join(a, "\n", try t.render(a, 50, 50)));
}

/// A folder of the mocks with an account of Claude Code in it, as gasho-daemon makes it (mock.prepare).
fn mocksWithAccount(f: *Fixture) !struct { mocks: []const u8, dir: []const u8 } {
    const mocks = try f.path("mock-agents");
    const dir = try f.path("mock-agents/accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
    try fs.makeDirs(io, dir, 0o777);
    try fs.makeDirs(io, try f.path("mock-agents/claude"), 0o777);
    return .{ .mocks = mocks, .dir = dir };
}

test "the_models_are_answered_as_claude_code_does_so_that_they_are_known_before_any_session_has_run" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const request = try json.parse(a, model_catalog.request());
    const answer = try claude.controlAnswer(a, io, request);
    const catalog = (try model_catalog.catalogOf(a, try json.stringifyAlloc(a, answer))).?;
    try testing.expectEqual(model_catalog.ALIASES.len, catalog.len);
    for (catalog, model_catalog.ALIASES) |m, alias| try testing.expectEqualStrings(alias, m.value);
    for (catalog[1..]) |m| {
        // A session started on it is on the model of that name.
        const named = try claude.modelOf(a, m.value);
        try testing.expectEqualStrings(m.display_name, named[1]);
        try testing.expect(m.effort_levels != null);
    }
    // An input's `fast` goes by it (busy.rs, model_without_fast).
    var fast: std.ArrayList([]const u8) = .empty;
    for (catalog) |m| if (m.fast == true) try fast.append(a, m.value);
    try testing.expectEqualStrings("default,opus,fable", try std.mem.join(a, ",", fast.items));
}

test "auth_login_gives_the_url_asks_again_after_a_short_code_and_logs_the_account_in_as_gasho_daemon_reads_it" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const m = try mocksWithAccount(&f);
    const account = try login.Account.of(a, io, .claude, m.mocks, m.dir);
    const before = try claude.authStatus(a, io, account);
    try testing.expectEqual(1, before.code);
    try testing.expect(before.said.get("loggedIn").?.bool == false);
    var input: Io.Reader = .fixed("abc\n4/0AbCdEfGh#state\n");
    var out: Io.Writer.Allocating = .init(a);
    try testing.expectEqual(0, try claude.authLogin(a, io, account, &input, &out.writer));
    const said = out.written();
    // What accounts.rs waits for: the URL, and the question; asked again after the short code.
    try testing.expect(contains(said, "https://example.com/gasho-mock-login?agent=claude"));
    try testing.expectEqual(2, std.mem.count(u8, said, "Paste code here if prompted"));
    try testing.expect(contains(said, "Invalid code"));
    const st = try claude.authStatus(a, io, account);
    try testing.expectEqual(0, st.code);
    try testing.expectEqualStrings("claude-1@example.com", str(st.said, "email"));
    try testing.expectEqualStrings("pro", str(st.said, "subscriptionType"));
    // Only its login file, which gasho-daemon keeps of the folder (accounts.rs's CLAUDE_OWN).
    var d = try Io.Dir.cwd().openDir(io, m.dir, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    try testing.expectEqualStrings(".credentials.json", (try it.next(io)).?.name);
    try testing.expect(try it.next(io) == null);
    // "home" is another account.
    const home = try claude.authStatus(a, io, try login.Account.of(a, io, .claude, m.mocks, null));
    try testing.expectEqualStrings(login.HOME_EMAIL, str(home.said, "email"));
}

test "auth_login_ends_without_a_login_when_its_terminal_closes" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const m = try mocksWithAccount(&f);
    const account = try login.Account.of(a, io, .claude, m.mocks, m.dir);
    var input: Io.Reader = .fixed("ab\n");
    var out: Io.Writer.Allocating = .init(a);
    try testing.expectEqual(1, try claude.authLogin(a, io, account, &input, &out.writer));
    try testing.expect(try account.identity(a, io) == null);
}

test "the_screen_is_read_as_claude_codes_an_empty_box_and_a_model" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const t = tui(a);
    const s = try screenOf(a, &t);
    try testing.expectEqual(50, std.mem.count(u8, s.plain, "\n") + @intFromBool(!std.mem.endsWith(u8, s.plain, "\n")));
    try testing.expect(try sc.promptBoxLines(a, s.plain) != null);
    try testing.expectEqualStrings("", (try sc.typedInBox(a, s)).?);
    try testing.expectEqualStrings("Opus 5.5", (try sc.bannerModel(a, s.plain)).?);
    try testing.expect(try sc.statusLine(a, s.plain) == null);
}

test "the_permission_mode_it_started_in_is_read_from_under_the_box_as_claude_codes_fast_mode_or_not" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    var t = tui(a);
    const modes = [_]struct { ?[]const u8, ?[]const u8 }{
        .{ null, "manual" },
        .{ "default", "manual" },
        .{ "manual", "manual" },
        .{ "acceptEdits", "acceptEdits" },
        .{ "plan", "plan" },
        .{ "auto", "auto" },
        .{ "dontAsk", "dontAsk" },
        // Read as none on purpose (screen::permission_mode_shown).
        .{ "bypassPermissions", null },
    };
    for ([_]bool{ false, true }) |fast| {
        t.fast = fast;
        for (modes) |m| {
            t.permission_mode = m[0];
            const s = try screenOf(a, &t);
            const shown = try sc.permissionModeShown(a, s.plain);
            if (m[1]) |want| try testing.expectEqualStrings(want, shown.?) else try testing.expect(shown == null);
            try testing.expectEqual(fast, try sc.promptFast(a, s.plain));
        }
    }
}

test "the_box_is_read_under_the_figures_whatever_part_of_their_json_is_on_the_screen" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const reply = try scenario.replyTo(a, "図を見せて", null, 0, .claude);
    try testing.expectEqual(1, reply.steps.len);
    const text = reply.steps[0].text;
    var t = tui(a);
    t.busy = true;
    var written: std.ArrayList(u8) = .empty;
    try written.appendSlice(a, "⏺ ");
    for (try scenario.pieces(a, text)) |piece| {
        try written.appendSlice(a, piece);
        t.lines = .empty;
        var parts = std.mem.splitScalar(u8, written.items, '\n');
        while (parts.next()) |l| try t.addLine(l);
        var s = try screenOf(a, &t);
        var lines = std.mem.splitScalar(u8, s.plain, '\n');
        while (lines.next()) |l| {
            var width: usize = 0;
            var chars = (try std.unicode.Utf8View.init(l)).iterator();
            while (chars.nextCodepoint()) |c| width += claude.widthOf(c);
            try testing.expect(width <= 50);
        }
        try testing.expect(try sc.promptBoxLines(a, s.plain) != null);
        try testing.expectEqualStrings("", (try sc.typedInBox(a, s)).?);
        try testing.expect(try dialogs.permissionDialog(a, s.plain) == null);
        try t.input.appendSlice(a, "次の文");
        s = try screenOf(a, &t);
        try testing.expect(try sc.promptHolds(a, s, "次の文"));
        t.input.clearRetainingCapacity();
    }
}

test "what_is_typed_shows_in_the_box_and_a_long_paste_as_pasted_text" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    var t = tui(a);
    try t.input.appendSlice(a, "こんにちは、モックのエージェント");
    try testing.expect(try sc.promptHolds(a, try screenOf(a, &t), "こんにちは、モックのエージェント"));
    t.input.clearRetainingCapacity();
    const long = "x\nx\nx\nx\nx\nx\nx\nx\nx\nx\n";
    try t.input.appendSlice(a, long);
    try testing.expect(try sc.promptHolds(a, try screenOf(a, &t), long));
}

test "the_permission_dialog_is_read_as_claude_codes_with_the_command_between_its_dashes" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    var t = tui(a);
    var slot: claude.Slot = .{ .io = io };
    t.dialog = .{ .asked = .{ .command = t_.askedCommand() }, .slot = &slot };
    const s = (try screenOf(a, &t)).plain;
    const options = (try dialogs.permissionDialog(a, s)).?;
    try testing.expectEqual(3, options.len);
    try testing.expect(options[0].selected);
    const text = (try dialogs.permissionDialogText(a, s)).?;
    try testing.expect(text.top);
    try testing.expectEqualStrings("Bash command", std.mem.trim(u8, text.lines[0], " "));
    for (text.lines) |l| {
        if (std.mem.eql(u8, std.mem.trim(u8, l, " "), t_.askedCommand())) break;
    } else return error.TestUnexpectedResult;
    try testing.expect(try sc.atBottom(a, s, sc.permissionPromptRe(), 15));
}

test "keys_are_read_as_the_terminal_host_sends_them" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const read = try claude.keysOf(a, "あ\x1b[200~a\rb\x1b[201~\r\x1b\x1b[A\x1b[Z\x7f\x15");
    const k = read.keys;
    try testing.expectEqual(8, k.len);
    try testing.expectEqualStrings("あ", k[0].text);
    try testing.expectEqualStrings("a\nb", k[1].paste);
    const want = [_]std.meta.Tag(claude.Key){ .text, .paste, .enter, .esc, .up, .shift_tab, .backspace, .clear_line };
    for (k, want) |key, w| try testing.expectEqual(w, std.meta.activeTag(key));
    try testing.expectEqualStrings("", read.rest);
    const half = try claude.keysOf(a, "\x1b[200~half");
    try testing.expectEqual(0, half.keys.len);
    try testing.expectEqualStrings("\x1b[200~half", half.rest);
}

test "args_are_read_with_or_without_an_equals_sign" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const got = try claude.Args.of(a, &.{ "--remote-control=x", "--resume", "abc", "--fork-session", "--model=sonnet", "--permission-mode", "manual", "--settings", "{\"statusLine\":{\"command\":\"s\"}}" });
    try testing.expectEqualStrings("abc", got.resume_id.?);
    try testing.expect(got.fork);
    try testing.expectEqualStrings("sonnet", got.model.?);
    try testing.expectEqualStrings("manual", got.permission_mode.?);
    try testing.expectEqualStrings("s", str(got.settings.?.get("statusLine").?, "command"));
    try testing.expectEqualStrings("claude-sonnet-5-5", (try claude.modelOf(a, "sonnet"))[0]);
    const new = try claude.Args.of(a, &.{ "--session-id", "abc" });
    try testing.expectEqualStrings("abc", new.session_id.?);
    try testing.expect(new.resume_id == null);
}

test "hooks_are_found_by_event_and_matcher_and_a_decision_is_read_from_what_they_print" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const settings = [_]Value{
        try json.parse(a, "{\"hooks\":{\"PermissionRequest\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"a\",\"timeout\":3600}]}]}}"),
        try json.parse(a, "{\"hooks\":{\"PermissionRequest\":[{\"matcher\":\"AskUserQuestion\",\"hooks\":[{\"type\":\"command\",\"command\":\"b\"}]}]}}"),
    };
    const found = try claude.hooksFor(a, &settings, "PermissionRequest", "Bash");
    try testing.expectEqual(1, found.len);
    try testing.expectEqualStrings("a", found[0].command);
    try testing.expectEqual(3600, found[0].timeout_s);
    try testing.expectEqual(2, (try claude.hooksFor(a, &settings, "PermissionRequest", "AskUserQuestion")).len);
    const allow = (try claude.decisionOf(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}")).?;
    try testing.expect(allow.allow == null);
    const stop = (try claude.decisionOf(a, "{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"deny\",\"interrupt\":true}}}")).?;
    try testing.expect(stop.deny.stop and stop.deny.message == null);
    const updated = (try claude.decisionOf(a, "{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\",\"updatedInput\":{\"a\":1}}}}")).?;
    try testing.expect(updated.allow.?.eql(try json.parse(a, "{\"a\":1}")));
    const denied = (try claude.decisionOf(a, "{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"deny\",\"message\":\"m\",\"interrupt\":false}}}")).?;
    try testing.expect(!denied.deny.stop);
    try testing.expectEqualStrings("m", denied.deny.message.?);
    try testing.expect(try claude.decisionOf(a, "") == null);
    try testing.expectEqualStrings("{\"a\":1}", (try claude.runCommand(a, io, "cat", try json.parse(a, "{\"a\":1}"), 5)).?);
}

test "the_sample_transcript_is_read_by_gasho_as_a_past_conversation_with_its_turns" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const dir = f.dir.path;
    const id = "00000000-0000-4000-8000-00000000c1a0";
    var why: Why = .{};
    try claude.writeSample(a, io, dir, "/w", id, &why);
    // Written again, it is the same one: not a second.
    try claude.writeSample(a, io, dir, "/w", id, &why);
    const open: std.array_hash_map.String(void) = .empty;
    const past = try history.pastConversations(a, io, dir, "/w", false, &open, 10);
    try testing.expectEqual(1, past.len);
    try testing.expectEqualStrings(scenario.SAMPLE_TITLE, past[0].title.?);
    const text = try fs.readFile(a, io, try claude.transcriptFile(a, dir, "/w", id));
    // ls and touch, then the steps' two commands and their four set_steps.
    try testing.expectEqual(8, std.mem.count(u8, text, "\"type\":\"tool_use\""));
    try testing.expectEqual(4, std.mem.count(u8, text, "\"name\":\"mcp__gasho__set_steps\""));
    try testing.expect(contains(text, "isApiErrorMessage"));
    try testing.expect(contains(text, "\"cache_read_input_tokens\""));
}

test "a_cost_is_not_written_to_a_transcript_that_is_not_there" {
    var f = try Fixture.init();
    defer f.deinit();
    const file = try f.path("none.jsonl");
    var t: claude.Transcript = .init(testing.allocator, io, file, SID, "/w", "m");
    try t.cost(1.5);
    try testing.expectError(error.FileNotFound, fs.readFile(f.a(), io, file));
}

// The script of the steps: set_steps as Claude Code names a tool of Gasho's MCP server.
test "set_steps_is_named_as_claude_code_names_a_tool_of_gashos_mcp_server" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const input = t_.setStepsInput(0);
    const use = try claude.mcpUse(a, "toolu_1", "set_steps", input);
    try testing.expect(use.eql(try json.from(a, .{ .type = "tool_use", .id = "toolu_1", .name = "mcp__gasho__set_steps", .input = input })));
}

fn nameLess(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

fn commandNames(a: Allocator, dir: []const u8) ![]const []const u8 {
    var d = try Io.Dir.cwd().openDir(io, try claude.commandsDir(a, dir), .{ .iterate = true });
    defer d.close(io);
    var out: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (try it.next(io)) |e| try out.append(a, try a.dupe(u8, e.name));
    std.mem.sort([]const u8, out.items, {}, nameLess);
    return out.items;
}

// "/" lists the scenarios that Claude Code offers, as gasho-daemon reads the commands of Claude Code's folder, with their
// names and descriptions; what it puts in the box for one, typed, runs that scenario. A file added to the scenarios is
// listed too, and runs.
test "the_slash_lists_the_scenarios_of_claude_code_and_one_typed_from_it_runs" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const dir = try f.path("claude");
    const cwd = try f.path("w");
    try fs.makeDirs(io, cwd, 0o777);
    // One left from before, of a scenario that is no more.
    try fs.makeDirs(io, try claude.commandsDir(a, dir), 0o777);
    try f.write("claude/commands/mock/gone.md", "Gone\n");
    const scenarios = try t_.with(a, &.{t_.ADDED});
    var why: Why = .{};
    try claude.writeCommandsOf(a, io, dir, scenarios, &why);
    const listed = try skills.listSkills(a, io, .{ .claude_dir = dir, .claude_json = try f.path(".claude.json"), .cwd = cwd });
    const offered = try scenarios.offered(a, .claude);
    try testing.expectEqual(offered.len, listed.len);
    for (offered) |s| {
        const command = try s.command(a);
        for (listed) |got| {
            if (std.mem.eql(u8, got.name, command)) {
                try testing.expectEqualStrings(try s.listed(a), got.description.?);
                break;
            }
        } else return error.TestUnexpectedResult;
    }
    var ask = false;
    var hello = false;
    for (listed) |got| {
        if (std.mem.eql(u8, got.name, "mock:ask")) ask = std.mem.eql(u8, got.description.?, "許可：コマンドの実行の許可を求める");
        if (std.mem.eql(u8, got.name, "mock:hello")) hello = true;
    }
    try testing.expect(ask and hello);
    for (listed) |got| {
        // What the box has once it is chosen (Gasho.Web's prompt-input.tsx), as Enter takes it.
        const typed = try std.fmt.allocPrint(a, "/{s}", .{got.name});
        try testing.expect(claude.runsAScenario(typed[1..]));
        const chosen = try scenarios.choose(a, typed, null, .claude);
        try testing.expectEqualStrings(got.name, try chosen.command(a));
    }
    try testing.expect(!claude.runsAScenario("rename"));
    // Written again with the scenarios as they are, the added one is gone.
    try claude.writeCommandsOf(a, io, dir, scenario.all(), &why);
    try testing.expectEqualStrings(
        "ask.md background.md error.md figures.md files.md g2-choose.md g2-draw.md g2-live.md g2-move.md g2-solid.md " ++
            "g2-sound.md g2-wrong.md handoff.md images.md leave-plan.md limit-near.md limit.md long.md older-page-error.md " ++
            "orchestrate-ask.md orchestrate-limit.md orchestrate-mixed.md orchestrate-near.md orchestrate-read.md " ++
            "orchestrate-stop.md orchestrate-worktree.md plain.md plan.md question.md reaction.md screen-operate.md " ++
            "screen-refused.md screen.md steps.md subagent.md switches.md turn-ask.md turn-done.md wait.md",
        try std.mem.join(a, " ", try commandNames(a, dir)),
    );
}

const Seen = struct {
    ultracode: ?bool,
    fast: bool,
    meta_ultracode: ?bool,
    meta_fast: ?bool,
    status_fast: bool,
};

/// The entries gasho-daemon makes of the records `r` (transcript.rs, parse_record), and what it knows after them.
fn parsed(a: Allocator, r: []const Value, meta: *transcript.TranscriptMeta) ![]const p.TranscriptEntry {
    var out: std.ArrayList(p.TranscriptEntry) = .empty;
    for (r) |record| if (try transcript.parseRecord(a, record, meta)) |e| try out.append(a, e);
    return out.items;
}

fn look(f: *Fixture, s: *Session) !Seen {
    const a = f.a();
    const shot = try screenOf(a, &s.ui.tui);
    try testing.expectEqualStrings("", (try sc.typedInBox(a, shot)).?);
    var meta: transcript.TranscriptMeta = .init(testing.allocator);
    defer meta.deinit();
    _ = try parsed(a, try f.records(), &meta);
    const status = try json.parse(a, try f.read("status.json"));
    return .{
        .ultracode = try sc.promptRuleUltracode(a, shot.plain),
        .fast = try sc.promptFast(a, shot.plain),
        .meta_ultracode = meta.ultracode,
        .meta_fast = meta.fast,
        .status_fast = status.get("fast_mode").?.bool,
    };
}

test "ultracode_and_fast_mode_switch_as_claude_codes_do_and_gasho_reads_them_from_the_screen_transcript_and_status_line" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const s = try f.session("/w");
    defer s.destroy();
    s.status_line = try std.fmt.allocPrint(s.arena.allocator(), "cat > '{s}'", .{try f.path("status.json")});
    var queue: claude.Queue = .{ .gpa = testing.allocator, .io = io };
    defer queue.deinit();
    for ([_][]const u8{ "/effort ultracode on", "/fast on" }) |text| try testing.expect(!try s.submit(&queue, text));
    // Answered at once, as Claude Code's own commands: no turn.
    try testing.expect(queue.pop() == null);
    try testing.expectEqual(Seen{ .ultracode = true, .fast = true, .meta_ultracode = true, .meta_fast = true, .status_fast = true }, try look(&f, s));
    for ([_][]const u8{ "/effort ultracode off", "/fast off" }) |text| try testing.expect(!try s.submit(&queue, text));
    try testing.expectEqual(Seen{ .ultracode = false, .fast = false, .meta_ultracode = false, .meta_fast = false, .status_fast = false }, try look(&f, s));
    // A model without fast mode: refused with Claude Code's words, and the reason is read.
    var f2 = try Fixture.init();
    defer f2.deinit();
    const sonnet = try f2.session("/w");
    defer sonnet.destroy();
    sonnet.model_name = "Sonnet 5.5";
    try testing.expect(!try sonnet.submit(&queue, "/fast on"));
    try testing.expect(!sonnet.ui.tui.fast);
    var meta: transcript.TranscriptMeta = .init(testing.allocator);
    defer meta.deinit();
    _ = try parsed(a, try f2.records(), &meta);
    try testing.expect(meta.fast == null);
    try testing.expect(std.mem.startsWith(u8, meta.fast_refused.?, "Fast mode unavailable"));
    // Other commands are still the mock's to refuse.
    try testing.expect(!try s.submit(&queue, "/fast"));
    const lines = s.ui.tui.lines.items;
    try testing.expect(contains(lines[lines.len - 1].items, "モックでは使えません"));
}

/// Sends `text` as Enter does, runs the turn it starts, and gives what Claude wrote last.
fn send(f: *Fixture, s: *Session, queue: *claude.Queue, text: []const u8) ![]const u8 {
    try testing.expect(!try s.submit(queue, text));
    if (queue.pop()) |prompt| {
        defer testing.allocator.free(prompt);
        try s.runTurn(prompt);
    }
    const all = f.said() catch return "";
    return if (all.len > 0) all[all.len - 1] else "";
}

fn modeShown(f: *Fixture, s: *Session) ![]const u8 {
    return (try sc.permissionModeShown(f.a(), (try screenOf(f.a(), &s.ui.tui)).plain)) orelse "";
}

// 4rtofl/Gasho.Daemon#585
test "plan_and_a_goal_are_switched_as_claude_codes_and_told_and_plan_is_left_by_itself" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const hooked = try f.path("prompts.jsonl");
    const s = try f.session("/w");
    defer s.destroy();
    const kept = s.arena.allocator();
    const command = try std.fmt.allocPrint(kept, "cat >> '{0s}'; echo >> '{0s}'", .{hooked});
    s.settings = try std.mem.concat(kept, Value, &.{ s.settings, &.{try json.from(kept, .{ .hooks = .{ .UserPromptSubmit = .{.{ .hooks = .{.{ .type = "command", .command = command }} }} } })} });
    var queue: claude.Queue = .{ .gpa = testing.allocator, .io = io };
    defer queue.deinit();

    const first = try send(&f, s, &queue, "/mock:switches");
    try testing.expect(contains(first, "- Plan：オフ\n- Fast：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"));
    // Shift+Tab goes round the modes, and /plan goes to plan mode from any.
    for ([_][]const u8{ "acceptEdits", "plan", "auto", "manual" }) |want| {
        _ = try s.onKey(&queue, .shift_tab);
        try testing.expectEqualStrings(want, try modeShown(&f, s));
    }
    _ = try s.onKey(&queue, .shift_tab);
    _ = try send(&f, s, &queue, "/plan");
    try testing.expectEqualStrings("plan", try modeShown(&f, s));
    _ = try send(&f, s, &queue, "/goal 試験をすべて通す");
    const then = try send(&f, s, &queue, "/mock:switches");
    try testing.expect(contains(then, "- Plan：オン\n- Fast：オフ\n- ゴール：試験をすべて通す"));
    // Back in the mode it was in before.
    const left = try send(&f, s, &queue, "/mock:leave-plan");
    try testing.expect(contains(left, "- Plan：オフ"));
    try testing.expectEqualStrings("acceptEdits", try modeShown(&f, s));
    _ = try send(&f, s, &queue, "/mock:switches");

    // Its hooks say the mode, which is how gasho-daemon hears of it without the screen.
    var heard: std.ArrayList([]const u8) = .empty;
    var lines = std.mem.tokenizeScalar(u8, try f.read("prompts.jsonl"), '\n');
    while (lines.next()) |l| {
        const v = try json.parse(a, l);
        try heard.append(a, try std.fmt.allocPrint(a, "{s} {s}", .{ str(v, "prompt"), str(v, "permission_mode") }));
    }
    try testing.expectEqualStrings(
        "/mock:switches default|/goal 試験をすべて通す plan|/mock:switches plan|/mock:leave-plan plan|/mock:switches acceptEdits",
        try std.mem.join(a, "|", heard.items),
    );
}

/// What Gasho answers a PermissionRequest of `tool` with `input` (permissions.rs), as its hook prints it: the request is
/// read as gasho-daemon reads Claude Code's, then answered. Also the request as Gasho's card shows it.
const Card = struct {
    answer: []const u8,
    card: p.PermissionRequestInfo,
};

const Held = struct {
    requests: permissions.PermissionRequests,
    replies: std.ArrayList(*hooks.Reply) = .empty,

    fn init() Held {
        return .{ .requests = .init(testing.allocator) };
    }

    fn add(h: *Held, a: Allocator, payload: Value) !void {
        const reply = try hooks.Reply.create(testing.allocator);
        try h.replies.append(a, reply);
        _ = try h.requests.add(io, a, payload, reply, 0);
    }

    fn body(a: Allocator, r: *hooks.Reply) ![]const u8 {
        try testing.expect(r.event.isSet());
        return a.dupe(u8, r.body.?);
    }

    fn deinit(h: *Held) void {
        h.requests.deinit(io);
        for (h.replies.items) |r| {
            if (r.refs.fetchSub(1, .acq_rel) != 1) continue;
            if (r.body) |b| r.gpa.free(b);
            r.gpa.destroy(r);
        }
    }
};

fn gashoAnswers(a: Allocator, tool: []const u8, input: Value, decision: p.PermissionDecision, details: permissions.AnswerDetails) !Card {
    var held = Held.init();
    defer held.deinit();
    try held.add(a, try json.from(a, .{ .hook_event_name = "PermissionRequest", .session_id = SID, .tool_name = tool, .tool_input = input }));
    const card = (try held.requests.of(a, SID)).?[0];
    var why: Why = .{};
    try held.requests.answer(io, a, SID, card.id, decision, details, &why);
    return .{ .answer = try Held.body(a, held.replies.items[0]), .card = card };
}

fn picked(a: Allocator, i: i64) !permissions.AnswerDetails {
    const chosen = try a.dupe(p.Int, &.{i});
    return .{ .answers = try a.dupe(p.QuestionAnswer, &.{.{ .picked = chosen, .text = null }}) };
}

fn question() scenario.Question {
    for (scenario.all().get("question").?.steps) |s| if (s == .question) return s.question;
    unreachable;
}

// The question is AskUserQuestion: its PermissionRequest is Gasho's card of the question, and Gasho's answer (in
// updatedInput) is what the turn goes on with.
test "claudes_question_is_asked_through_the_hook_as_gashos_card_and_its_answer_is_quoted_after_it" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const q = question();
    const got = try gashoAnswers(a, claude.ASK_USER_QUESTION, try claude.questionInput(a, q), .allow, try picked(a, 1));
    const asked = got.card.questions.?;
    try testing.expectEqualStrings(q.question, asked[0].question);
    try testing.expectEqualStrings(q.header, asked[0].header.?);
    for (asked[0].options, [_][]const u8{ "表", "箇条書き", "文章" }) |o, label| try testing.expectEqualStrings(label, o.label);
    try f.write("hook-answer.json", got.answer);
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:question");
    // The hook was given the call as Claude Code gives it.
    const given = try json.parse(a, try f.read("hook-input.json"));
    try testing.expectEqualStrings(claude.ASK_USER_QUESTION, str(given, "tool_name"));
    try testing.expect(given.get("tool_input").?.eql(try claude.questionInput(a, q)));
    try testing.expectEqualStrings(SID, str(given, "session_id"));
    const texts = try f.said();
    try testing.expect(std.mem.startsWith(u8, texts[1], "「箇条書き」でまとめます。"));
    try testing.expect(contains(texts[texts.len - 1], "答え：箇条書き"));
    try testing.expect(contains((try f.results())[0].content, "=\"箇条書き\""));
    // gasho-daemon reads the question from the transcript, and then its answer.
    var used = false;
    var answered = false;
    for (try f.records()) |r| {
        if (firstBlock(r)) |b| if (std.mem.eql(u8, str(b, "name"), claude.ASK_USER_QUESTION)) {
            try testing.expect(b.get("input").?.eql(try claude.questionInput(a, q)));
            used = true;
        };
        if (r.get("toolUseResult")) |k| if (k.get("answers")) |answers| {
            try testing.expectEqualStrings("箇条書き", str(answers, q.question));
            answered = true;
        };
    }
    try testing.expect(used and answered);
}

// Refused in Gasho (deny, which stops the turn), the question stops the turn; refused with a message, the turn ends with
// the words of a question not answered.
test "claudes_question_refused_stops_the_turn" {
    const q = question();
    {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const got = try gashoAnswers(a, claude.ASK_USER_QUESTION, try claude.questionInput(a, q), .deny, .{});
        try f.write("hook-answer.json", got.answer);
        const s = try f.session("/w");
        defer s.destroy();
        try s.runTurn("/mock:question");
        try testing.expectEqual(1, (try f.said()).len);
        const records = try f.records();
        // The last record but the cost's.
        var i = records.len - 1;
        while (records[i].get("message") == null) i -= 1;
        try testing.expectEqualStrings("[Request interrupted by user for tool use]", str(records[i].get("message").?, "content"));
    }
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const got = try gashoAnswers(a, claude.ASK_USER_QUESTION, try claude.questionInput(a, q), .deny, .{ .message = "あとで決めます" });
    try f.write("hook-answer.json", got.answer);
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:question");
    try testing.expectEqualStrings(scenario.UNANSWERED_TEXT, try f.lastSaid());
    try testing.expect(contains((try f.results())[0].content, "あとで決めます"));
}

// The plan is ExitPlanMode: its PermissionRequest is Gasho's card of the plan. Approved, the turn goes on; refused, it
// stops.
test "the_plan_is_approved_through_the_hook_as_gashos_card_and_a_refusal_stops_the_turn" {
    var plan: []const u8 = "";
    for (scenario.all().get("plan").?.steps) |s| if (s == .plan) {
        plan = s.plan;
    };
    const cases = [_]struct { p.PermissionDecision, ?[]const u8, []const u8 }{
        .{ .allow, null, "計画どおりに終えました" },
        .{ .deny, null, "[Request interrupted by user for tool use]" },
        .{ .deny, "やめておきます", scenario.PLAN_REFUSED_TEXT },
    };
    for (cases) |c| {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const input = try json.from(a, .{ .plan = plan });
        const got = try gashoAnswers(a, claude.EXIT_PLAN_MODE, input, c[0], .{ .message = c[1] });
        try testing.expectEqualStrings(plan, got.card.plan.?);
        try testing.expectEqualStrings("見本の計画", got.card.summary.?);
        try f.write("hook-answer.json", got.answer);
        const s = try f.session("/w");
        defer s.destroy();
        try s.runTurn("/mock:plan");
        const given = try json.parse(a, try f.read("hook-input.json"));
        try testing.expectEqualStrings(claude.EXIT_PLAN_MODE, str(given, "tool_name"));
        try testing.expect(given.get("tool_input").?.eql(input));
        const records = try f.records();
        var i = records.len - 1;
        while (records[i].get("message") == null) i -= 1;
        const shown = if (std.mem.eql(u8, str(records[i], "type"), "user"))
            str(records[i].get("message").?, "content")
        else
            try f.lastSaid();
        try testing.expect(std.mem.startsWith(u8, shown, c[2]));
    }
}

/// A control socket that answers one line each of `answers`, and keeps what it was asked.
const Control = struct {
    server: Io.net.Server,
    socket: []const u8,
    answers: []const []const u8,
    arena: Allocator,
    heard: std.ArrayList(Value) = .empty,

    fn start(c: *Control, a: Allocator, socket: []const u8, answers: []const []const u8) !void {
        const address = try Io.net.UnixAddress.init(socket);
        c.* = .{ .server = try address.listen(io, .{}), .socket = socket, .answers = answers, .arena = a };
    }

    fn serve(c: *Control) void {
        for (c.answers) |answer| c.one(answer) catch return;
    }

    fn one(c: *Control, answer: []const u8) !void {
        var stream = try c.server.accept(io);
        defer stream.close(io);
        var rb: [4096]u8 = undefined;
        var r = stream.reader(io, &rb);
        var line: Io.Writer.Allocating = .init(c.arena);
        _ = try r.interface.streamDelimiter(&line.writer, '\n');
        try c.heard.append(c.arena, try json.parse(c.arena, line.written()));
        var wb: [4096]u8 = undefined;
        var w = stream.writer(io, &wb);
        try w.interface.print("{s}\n", .{answer});
        try w.interface.flush();
    }
};

// The wait is `gasho-daemon session wait`, run as Claude Code runs it: a Bash call, whose run tells the control socket
// session.wait with the session's id (control.rs). Then the long text, and the turn ends.
test "the_wait_tells_the_control_socket_with_the_sessions_id_and_the_turn_ends_with_the_long_text" {
    var waits_for: []const u8 = "";
    var then: []const u8 = "";
    for (scenario.all().get("wait").?.steps) |s| if (s == .wait) {
        waits_for = s.wait.waits_for;
        then = s.wait.then;
    };
    for ([_]bool{ true, false }) |ok| {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        var server: Control = undefined;
        const answers = [_][]const u8{if (ok) "{\"ok\":true}" else "{\"ok\":false,\"error\":\"not enabled\"}"};
        try server.start(a, try f.path("control.sock"), &answers);
        defer server.server.deinit(io);
        var task = try io.concurrent(Control.serve, .{&server});
        const s = try f.session("/w");
        defer s.destroy();
        s.control = server.socket;
        try s.runTurn("/mock:wait");
        task.await(io);
        try testing.expect(server.heard.items[0].eql(try control.waitRequest(a, SID, waits_for, then)));
        var commands: std.ArrayList([]const u8) = .empty;
        for (try f.records()) |r| if (firstBlock(r)) |b| if (b.get("input")) |i| if (Value.asString(i.get("command"))) |c| try commands.append(a, c);
        try testing.expectEqualStrings(try scenario.waitCommand(a, waits_for, then), commands.items[1]);
        const result = (try f.results())[1];
        if (ok) {
            try testing.expectEqualStrings(try scenario.waitOutput(a, SID, waits_for, then), result.content);
            try testing.expect(!result.is_error);
        } else try testing.expect(result.is_error and contains(result.content, "not enabled"));
        var listed: usize = 0;
        var lines = std.mem.splitScalar(u8, try f.lastSaid(), '\n');
        while (lines.next()) |l| {
            if (std.mem.startsWith(u8, l, "- ")) listed += 1;
        }
        try testing.expect(listed >= 3);
    }
    // With no control socket, the command fails as it does without a gasho-daemon.
    var f = try Fixture.init();
    defer f.deinit();
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:wait");
    try testing.expect((try f.results())[1].is_error);
}

/// A control socket that answers the two requests of `gasho-daemon automation edit`, keeping them in `heard`.
fn automationDaemon(server: *std.Io.net.Server, a: std.mem.Allocator, heard: *std.ArrayList(Value)) void {
    for (0..2) |_| {
        var c = server.accept(io) catch return;
        defer c.close(io);
        var in: [4096]u8 = undefined;
        var reader = c.reader(io, &in);
        const line = reader.interface.takeDelimiterExclusive('\n') catch return;
        const req = json.parse(a, a.dupe(u8, line) catch return) catch return;
        heard.append(a, req) catch return;
        const answer = if (std.mem.eql(u8, str(req, "op"), "automation.list"))
            "{\"ok\":true,\"active\":true,\"automations\":[{\"id\":\"r1\",\"name\":\"朝\",\"draft\":true,\"enabled\":false}]}\n"
        else
            "{\"ok\":true,\"automation\":{\"id\":\"r1\",\"name\":\"朝\",\"enabled\":true}}\n";
        var out: [4096]u8 = undefined;
        var writer = c.writer(io, &out);
        writer.interface.writeAll(answer) catch return;
        writer.interface.flush() catch return;
    }
}

// In a Reaction's conversation, `gasho-daemon automation edit <its id> …` defines it over the control socket, as the
// command does (system/automations_cli.zig); elsewhere the mock says it is no Reaction's and does nothing.
test "a_reactions_conversation_defines_it_with_the_automation_command_and_another_session_does_not" {
    {
        var f = try Fixture.init();
        defer f.deinit();
        const s = try f.session("/w");
        defer s.destroy();
        try s.runTurn("/mock:reaction");
        try testing.expectEqual(0, (try f.results()).len);
        try testing.expectEqualStrings(scenario.NOT_A_REACTION, try f.lastSaid());
    }
    var f = try Fixture.init();
    defer f.deinit();
    // A path of a unix socket is short.
    const socket = try std.fmt.allocPrint(f.a(), "/tmp/gasho-zig-mock-{d}.sock", .{std.c.getpid()});
    const address = try std.Io.net.UnixAddress.init(socket);
    var server = try address.listen(io, .{});
    defer std.Io.Dir.deleteFileAbsolute(io, socket) catch {};
    defer server.deinit(io);
    var heard: std.ArrayList(Value) = .empty;
    var answering = try io.concurrent(automationDaemon, .{ &server, f.a(), &heard });
    defer answering.cancel(io);
    try fs.makeDirs(io, try f.path("reactions/r1"), 0o777);
    const s = try f.session(try f.path("reactions/r1"));
    defer s.destroy();
    s.control = socket;
    try s.runTurn("/mock:reaction");
    answering.await(io);
    try testing.expectEqual(2, heard.items.len);
    try testing.expectEqualStrings("automation.list", str(heard.items[0], "op"));
    const want = "{\"op\":\"automation.update\",\"id\":\"r1\",\"automation\":{\"name\":\"朝\",\"trigger\":{\"type\":\"schedule\",\"at\":\"09:00\",\"days\":[\"mon\",\"tue\",\"wed\",\"thu\",\"fri\"]},\"folder\":{\"type\":\"path\",\"path\":\"/w\"},\"prompt\":\"/cur\"}}";
    try testing.expect((try json.parse(f.a(), want)).eql(heard.items[1]));
    var commands: usize = 0;
    for (try f.records()) |r| {
        const b = firstBlock(r) orelse continue;
        const input = b.get("input") orelse continue;
        const command = Value.asString(input.get("command")) orelse continue;
        commands += 1;
        try testing.expectEqualStrings("gasho-daemon automation edit r1 --on schedule --at 09:00 --days 'mon,tue,wed,thu,fri' --cwd /w --prompt /cur", command);
    }
    try testing.expectEqual(1, commands);
}

// The images: the PNG written in the session's folder before the text that shows it, and no tool shown for it.
test "the_images_write_the_png_in_the_folder_of_the_session_before_the_text" {
    var f = try Fixture.init();
    defer f.deinit();
    try fs.makeDirs(io, try f.path("work"), 0o777);
    const s = try f.session(try f.path("work"));
    defer s.destroy();
    try s.runTurn("画像を見せて");
    try testing.expectEqualStrings(scenario.IMAGE, try f.read("work/gasho-mock/mock-image.png"));
    try testing.expectEqual(0, (try f.results()).len);
    const said = try f.said();
    try testing.expectEqual(1, said.len);
    try testing.expect(contains(said[0], "![無い画像](gasho-mock/missing-image.png)"));
}

// Claude Code's dialog of a question and of a plan, as gasho-daemon reads the screen: the question is one, the plan's
// choices are not a permission's; the keys pick an option.
test "the_dialogs_of_the_question_and_the_plan_are_read_as_claude_codes_and_the_keys_answer_them" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const q = question();
    var t = tui(a);
    var slot: claude.Slot = .{ .io = io };
    t.dialog = .{ .asked = .{ .question = q }, .slot = &slot };
    var s = (try screenOf(a, &t)).plain;
    const found = (try sc.questionDialog(a, s)).?;
    try testing.expectEqualStrings(q.question, found.question.?);
    try testing.expect(try dialogs.permissionDialog(a, s) == null);
    const chosen = try t.dialog.?.choose(a, 2);
    const filled = chosen.allow.?;
    try testing.expectEqualStrings("文章", str(filled.get("answers").?, q.question));
    try testing.expectEqualStrings("文章", claude.answerOf(filled, q).?);
    var long_plan: std.ArrayList(u8) = .empty;
    for (0..40) |_| try long_plan.appendSlice(a, "# 計画\n");
    t.dialog = .{ .asked = .{ .plan = long_plan.items }, .slot = &slot };
    s = (try screenOf(a, &t)).plain;
    try testing.expect(try dialogs.permissionDialog(a, s) == null);
    try testing.expect(contains(s, "❯ 1. Yes, and auto-accept edits"));
    try testing.expect(contains(s, "3. No, keep planning"));
    try testing.expect((try t.dialog.?.choose(a, 0)).allow == null);
    try testing.expect((try t.dialog.?.choose(a, 2)).deny.stop);
}

// ---- Files sent, work in the background, subagents ----

/// Where the first record whose content holds a notice of Claude Code's is.
fn firstNotice(r: []const Value) usize {
    for (r, 0..) |v, i| {
        const origin = v.get("origin") orelse continue;
        if (std.mem.eql(u8, str(origin, "kind"), "task-notification")) return i;
    }
    unreachable;
}

// The files are SendUserFile's: put by the mock in its folder, and read by gasho-daemon as the files sent, each shown as
// what it is (images, a video, other files) and read whole as the Gasho screen asks for them.
test "the_files_are_sent_with_send_user_file_from_the_mocks_folder_shown_as_what_they_are_and_read_whole" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    {
        const s = try f.session("/w");
        defer s.destroy();
        try s.runTurn("/mock:files");
    }
    var meta: transcript.TranscriptMeta = .init(testing.allocator);
    defer meta.deinit();
    const entries = try parsed(a, try f.records(), &meta);
    var sent: std.ArrayList(p.SentFiles) = .empty;
    for (entries) |e| for (e.blocks) |b| if (b == .tool_use) if (b.tool_use.sent) |x| try sent.append(a, x);
    try testing.expectEqual(2, sent.items.len);
    var kinds: std.ArrayList([]const u8) = .empty;
    var paths: std.ArrayList([]const u8) = .empty;
    for (sent.items) |x| for (x.files) |file| {
        try kinds.append(a, @tagName(file.kind));
        try paths.append(a, file.path);
    };
    try testing.expectEqualStrings("image video file file", try std.mem.join(a, " ", kinds.items));
    try testing.expectEqualStrings("見本の画像と動画（モックが置いたファイルです）", sent.items[0].caption.?);
    const files = try f.path("files");
    // The only files the screen may read.
    try testing.expectEqual(paths.items.len, meta.sent_files.?.count());
    for (meta.sent_files.?.keys(), paths.items) |got, want| try testing.expectEqualStrings(want, got);
    const mimes = [_][]const u8{ "image/png", "video/mp4", "application/octet-stream", "application/octet-stream" };
    for (paths.items, mimes) |path, mime| {
        const name = std.fs.path.basename(path);
        try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}/{s}", .{ files, name }), path);
        var failed: media.Failed = .{};
        const part = try media.readMediaPart(a, io, path, 0, 1024 * 1024, &failed);
        const decoder = std.base64.standard.Decoder;
        const bytes = try a.alloc(u8, try decoder.calcSizeForSlice(part.data));
        try decoder.decode(bytes, part.data);
        try testing.expectEqualStrings(scenario.sample(name).?, bytes);
        try testing.expectEqualStrings(mime, part.mime);
    }
    // Sent again, the files are the same ones, written over.
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:files");
    var d = try Io.Dir.cwd().openDir(io, files, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    var n: usize = 0;
    while (try it.next(io)) |_| n += 1;
    try testing.expectEqual(4, n);
}

// The commands in the background are Bash with run_in_background: gasho-daemon lists each from its result while Claude
// Code says only commands run ("shell"), and takes it as ended at Claude Code's notice, which Claude answers.
test "the_commands_in_the_background_are_listed_from_their_results_until_claude_codes_notices_that_they_ended" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:background");
    s.finish();
    try testing.expectEqualStrings("idle", s.restStatus());
    const r = try f.records();
    {
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        _ = try parsed(a, r[0..firstNotice(r)], &meta);
        const listed = try meta.background.list(a);
        try testing.expectEqual(2, listed.len);
        const want = [_][2][]const u8{ .{ "試験を流す", "npm test" }, .{ "ビルドする", "npm run build" } };
        for (listed, want) |t, w| {
            try testing.expectEqualStrings("shell", @tagName(t.kind));
            try testing.expectEqualStrings(w[0], t.title);
            try testing.expectEqualStrings(w[1], t.command.?);
        }
        try testing.expectEqual(2, (try transcript.runningTasks(a, listed, .{ .status = "shell" }, null)).len);
    }
    // Each notice ends its command, and is a note of the conversation, not something the person said.
    var meta: transcript.TranscriptMeta = .init(testing.allocator);
    defer meta.deinit();
    const entries = try parsed(a, r, &meta);
    try testing.expectEqual(0, (try meta.background.list(a)).len);
    var notes: std.ArrayList([]const u8) = .empty;
    for (entries) |e| if (e.role == .system and e.blocks.len > 0 and e.blocks[0] == .text) try notes.append(a, e.blocks[0].text.text);
    try testing.expectEqualStrings(
        "Background command \"試験を流す\" completed (exit code 0)|Background command \"ビルドする\" completed (exit code 0)",
        try std.mem.join(a, "|", notes.items),
    );
    const texts = try f.said();
    try testing.expectEqualStrings(try scenario.endedText(a, "試験を流す"), texts[texts.len - 2]);
    try testing.expectEqualStrings(try scenario.endedText(a, "ビルドする"), texts[texts.len - 1]);
}

// A subagent is Agent: its own conversation is written aside (a sidechain, whose tokens are the session's too), its call
// is open while it works, and one in the background is listed until Claude Code's notice that it ended.
test "a_subagents_conversation_is_written_aside_and_one_in_the_background_is_listed_until_it_ends" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:subagent");
    s.finish();
    try testing.expectEqualStrings("idle", s.restStatus());
    const r = try f.records();
    var calls: std.ArrayList(usize) = .empty;
    for (r, 0..) |v, i| if (firstBlock(v)) |b| if (std.mem.eql(u8, str(b, "name"), claude.AGENT)) try calls.append(a, i);
    try testing.expectEqual(2, calls.items.len);
    const ids_of = calls.items;
    {
        // While the first works, its call is open (the screen shows it at work).
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        _ = try parsed(a, r[0 .. ids_of[0] + 1], &meta);
        const open = meta.open_calls.?.items;
        try testing.expectEqualStrings(claude.AGENT, open[open.len - 1].name);
        try testing.expectEqualStrings("README を読む", str(open[open.len - 1].input, "description"));
    }
    {
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        _ = try parsed(a, r[0..ids_of[1]], &meta);
        try testing.expect(meta.open_calls == null or meta.open_calls.?.items.len == 0);
        // A subagent that ran in the turn started nothing.
        try testing.expectEqual(0, (try meta.background.list(a)).len);
    }
    {
        // The one in the background, until the notice.
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        _ = try parsed(a, r[0..firstNotice(r)], &meta);
        const listed = try meta.background.list(a);
        try testing.expectEqual(1, listed.len);
        try testing.expectEqualStrings("agent", @tagName(listed[0].kind));
        try testing.expectEqualStrings("試験の書き方を調べる", listed[0].title);
    }
    {
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        _ = try parsed(a, r, &meta);
        try testing.expectEqual(0, (try meta.background.list(a)).len);
    }
    // Their conversations, beside the session's, as Claude Code keeps them.
    var ids: std.ArrayList([]const u8) = .empty;
    for (r) |v| if (v.get("toolUseResult")) |k| if (Value.asString(k.get("agentId"))) |id| try ids.append(a, id);
    try testing.expectEqual(2, ids.items.len);
    const want = [_][2][]const u8{ .{ "README.md を読んで", "- 見本のリポジトリです" }, .{ "tests の中を見て", "- 試験は tests の下に" } };
    for (ids.items, want) |id, w| {
        var side: std.ArrayList(Value) = .empty;
        var lines = std.mem.tokenizeScalar(u8, try f.read(try std.fmt.allocPrint(a, "t/subagents/agent-{s}.jsonl", .{id})), '\n');
        while (lines.next()) |l| try side.append(a, try json.parse(a, l));
        for (side.items) |v| {
            try testing.expect(v.get("isSidechain").?.bool);
            try testing.expectEqualStrings(id, str(v, "agentId"));
            try testing.expectEqualStrings(SID, str(v, "sessionId"));
        }
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        for (try parsed(a, side.items, &meta)) |e| try testing.expect(e.is_sidechain == true);
        try testing.expect(std.mem.startsWith(u8, str(side.items[0].get("message").?, "content"), w[0]));
        try testing.expect(std.mem.startsWith(u8, str(firstBlock(side.items[side.items.len - 1]).?, "text"), w[1]));
    }
    // The tokens of the session count its subagents' replies.
    var with = try tokens.TokenCounter.init(testing.allocator, try f.path("t.jsonl"), null);
    defer with.deinit();
    _ = try with.update(io);
    var alone = try Fixture.init();
    defer alone.deinit();
    try alone.write("t.jsonl", try f.read("t.jsonl"));
    var without = try tokens.TokenCounter.init(testing.allocator, try alone.path("t.jsonl"), null);
    defer without.deinit();
    _ = try without.update(io);
    try testing.expect(with.totals().output > without.totals().output);
    try testing.expectEqualStrings(try scenario.endedText(a, "試験の書き方を調べる"), try f.lastSaid());
}

const Turn = struct {
    session: *Session,
    ended: std.atomic.Value(bool) = .init(false),

    fn run(t: *Turn) void {
        t.session.runTurn("/mock:question") catch {};
        t.ended.store(true, .release);
    }
};

// Claude's question reaches Gasho through two PermissionRequest hooks: gasho-daemon's relay in the settings file, and
// the terminal host's question hook in --settings. Claude Code runs them at once, so gasho-daemon makes one card of the
// two (permissions.rs, add), and its one answer goes to both; the turn goes on at the first.
test "claudes_question_through_two_hooks_at_once_is_one_card_of_gasho_and_one_answer_goes_on" {
    var f = try Fixture.init();
    defer f.deinit();
    const a = f.a();
    const d = f.dir.path;
    const s = try f.session("/w");
    defer s.destroy();
    const kept = s.arena.allocator();
    // Each waits for its answer while there is the folder, so that none runs on after the test.
    var settings: [2]Value = undefined;
    for (0..2) |i| {
        const hook = try std.fmt.allocPrint(kept, "cat > '{0s}/in-{1d}.json'; while [ ! -f '{0s}/out-{1d}.json' ]; do [ -d '{0s}' ] || exit 1; sleep 0.02; done; cat '{0s}/out-{1d}.json'", .{ d, i + 1 });
        const entry = .{.{ .type = "command", .command = hook, .timeout = @as(i64, 3600) }};
        settings[i] = if (i == 0)
            try json.from(kept, .{ .hooks = .{ .PermissionRequest = .{.{ .hooks = entry }} } })
        else
            try json.from(kept, .{ .hooks = .{ .PermissionRequest = .{.{ .matcher = claude.ASK_USER_QUESTION, .hooks = entry }} } });
    }
    s.settings = try kept.dupe(Value, &settings);
    var turn: Turn = .{ .session = s };
    const thread = try std.Thread.spawn(.{}, Turn.run, .{&turn});
    // Both run before either is answered.
    var given: [2]?Value = .{ null, null };
    var waited: usize = 0;
    while (given[0] == null or given[1] == null) : (waited += 1) {
        try testing.expect(waited < 500);
        try io.sleep(.fromMilliseconds(20), .awake);
        for (&given, [_][]const u8{ "in-1.json", "in-2.json" }) |*to, name| {
            const text = f.read(name) catch continue;
            to.* = json.parse(a, text) catch null;
        }
    }
    // As gasho-daemon holds them: one card, whose one answer goes to both.
    var held = Held.init();
    defer held.deinit();
    for (given) |payload| {
        var v = payload.?;
        try json.put(a, &v, "hook_event_name", .{ .string = "PermissionRequest" });
        try held.add(a, v);
    }
    const cards = (try held.requests.of(a, SID)).?;
    try testing.expectEqual(1, cards.len);
    var why: Why = .{};
    try held.requests.answer(io, a, SID, cards[0].id, .allow, try picked(a, 0), &why);
    const first = try Held.body(a, held.replies.items[0]);
    const second = try Held.body(a, held.replies.items[1]);
    try testing.expectEqualStrings(first, second);
    // The first hook's answer is enough: the turn goes on while the other has not yet printed it. Under another name
    // until all of it is written: the hook reads the file as soon as it is there.
    try f.write("out-1.part", first);
    try fs.rename(io, try f.path("out-1.part"), try f.path("out-1.json"));
    waited = 0;
    while (!turn.ended.load(.acquire)) : (waited += 1) {
        try testing.expect(waited < 3000);
        try io.sleep(.fromMilliseconds(20), .awake);
    }
    thread.join();
    try testing.expect(std.mem.startsWith(u8, (try f.said())[1], "「表」でまとめます。"));
    try f.write("out-2.part", second);
    try fs.rename(io, try f.path("out-2.part"), try f.path("out-2.json"));
}

// ---- The screens (the Beta feature senju) ----

// Each screen tool goes to gasho-daemon's control socket with the key of --mcp-config, as `gasho-daemon mcp` sends it,
// and its answer is kept as Claude Code keeps an MCP tool's, its screenshot too: gasho-daemon reads it as a call of
// mcp__gasho__screen_* and its result. A refusal ends the turn; a session given no screen tools says so.
test "the_screen_tools_go_to_the_control_socket_and_a_refusal_ends_the_turn" {
    const Fake = screen.FakeDaemon;
    {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const devices = try json.parse(a, "{\"content\":[{\"type\":\"text\",\"text\":\"- モックの Senju（つながっている）\"}],\"isError\":false}");
        const d = try Fake.start(testing.allocator, io, &.{ devices, try Fake.shotAnswer(a), try Fake.shotAnswer(a) });
        defer d.deinit(testing.allocator, io);
        const s = try f.session("/w");
        defer s.destroy();
        s.screen = d.env;
        try s.runTurn("/mock:screen");
        const tools = [_][]const u8{ "screen_devices", "screen_screenshot", "screen_zoom" };
        try testing.expectEqual(3, d.asked.items.len);
        for (d.asked.items, tools) |asked, t| {
            try testing.expectEqualStrings(t, str(asked, "tool"));
            try testing.expectEqualStrings("screen.call", str(asked, "op"));
            try testing.expectEqualStrings("key-1", str(asked, "key"));
        }
        const r = try f.records();
        var used: std.ArrayList([]const u8) = .empty;
        var shots: std.ArrayList(Value) = .empty;
        for (r) |v| if (firstBlock(v)) |b| {
            if (std.mem.eql(u8, str(b, "type"), "tool_use")) try used.append(a, str(b, "name"));
            if (std.mem.eql(u8, str(b, "type"), "tool_result")) try shots.append(a, b);
        };
        try testing.expectEqualStrings("mcp__gasho__screen_devices mcp__gasho__screen_screenshot mcp__gasho__screen_zoom", try std.mem.join(a, " ", used.items));
        const block = shots.items[1].get("content").?.array.items[0];
        try testing.expectEqualStrings("image/png", str(block.get("source").?, "media_type"));
        var meta: transcript.TranscriptMeta = .init(testing.allocator);
        defer meta.deinit();
        const shown = try codec.stringify(a, try parsed(a, r, &meta));
        try testing.expect(contains(shown, "[image]\\nモックの Senju（つながっている）の画面"));
        try testing.expect(std.mem.startsWith(u8, try f.lastSaid(), "画面を撮って、一部を拡大しました"));
    }
    {
        // A refusal of the click: the turn ends there, and the type is not called.
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const d = try Fake.start(testing.allocator, io, &.{ try Fake.shotAnswer(a), try Fake.refusedAnswer(a, "利用者が断りました。") });
        defer d.deinit(testing.allocator, io);
        const s = try f.session("/w");
        defer s.destroy();
        s.screen = d.env;
        try s.runTurn("/mock:screen-operate");
        try testing.expectEqual(2, d.asked.items.len);
        var last: Value = .null;
        for (try f.records()) |v| if (firstBlock(v)) |b| if (std.mem.eql(u8, str(b, "type"), "tool_result")) {
            last = b;
        };
        try testing.expect(last.get("is_error").?.bool);
        try testing.expectEqualStrings("利用者が断りました。", str(last.get("content").?.array.items[0], "text"));
        try testing.expectEqualStrings(screen.REFUSED_TEXT, try f.lastSaid());
    }
    {
        // Refusals that the scenario goes on after.
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const d = try Fake.start(testing.allocator, io, &.{ try Fake.refusedAnswer(a, "止まっています。"), try Fake.refusedAnswer(a, "人の操作を待っています。") });
        defer d.deinit(testing.allocator, io);
        const s = try f.session("/w");
        defer s.destroy();
        s.screen = d.env;
        try s.runTurn("/mock:screen-refused");
        try testing.expectEqual(2, d.asked.items.len);
        try testing.expect(std.mem.startsWith(u8, try f.lastSaid(), "どちらも断られました"));
    }
    // Without the screen tools: no call, and it says so.
    var f = try Fixture.init();
    defer f.deinit();
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:screen");
    try testing.expect(contains(try f.lastSaid(), "Gasho の画面の道具がありません"));
    const results = try f.results();
    try testing.expect(results[results.len - 1].is_error);
}

// 4rtofl/Gasho.Daemon#501
test "the_orchestration_tools_go_to_the_control_socket_and_a_session_without_them_gives_nothing" {
    {
        var f = try Fixture.init();
        defer f.deinit();
        const a = f.a();
        const answers = try orchestration.helpers.answers(a);
        const d = try screen.FakeDaemon.start(testing.allocator, io, &answers);
        defer d.deinit(testing.allocator, io);
        const s = try f.session("/w");
        defer s.destroy();
        s.screen = d.env;
        try s.runTurn("/mock:orchestrate-ask");
        try orchestration.helpers.checkTurn(d, try f.lastSaid());
    }
    var f = try Fixture.init();
    defer f.deinit();
    const s = try f.session("/w");
    defer s.destroy();
    try s.runTurn("/mock:orchestrate-ask");
    try testing.expectEqualStrings(orchestration.NO_TOOLS_TEXT, try f.lastSaid());
}
