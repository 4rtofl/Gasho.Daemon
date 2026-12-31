// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// permissions/tests.rs: permissions.test.ts and the part of permission-dialog.test.ts that tells which call a dialog is
// about (4rtofl/Gasho.Legacy 91a86d8).

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const perms = @import("permissions.zig");
const dialogs = @import("dialogs.zig");
const df = @import("dialog_fixtures.zig");
const fx = @import("../visual/screen_fixtures.zig");
const transcript = @import("transcript.zig");
const hooks = @import("../core/hooks.zig");
const json = @import("../base/json.zig");
const Value = json.Value;
const p = @import("../proto/protocol.zig");
const Why = @import("../base/why.zig").Why;

const io = testing.io;
const rule = df.rule;
const dashes = df.dashes;
const dialog = df.dialog;
const bottom = df.bottom;
const COMMAND_CHOICES = df.COMMAND_CHOICES;
const FILE_CHOICES = df.FILE_CHOICES;
const FIRST = df.FIRST;
const SECOND = df.SECOND;
const join = fx.join;
const replaced = fx.replaced;

fn parse(a: Allocator, text: []const u8) !Value {
    return json.parse(a, text);
}

fn expectJson(a: Allocator, want: []const u8, got: ?Value) !void {
    const w = try parse(a, want);
    if (got == null or !w.eql(got.?)) {
        std.debug.print("want {s}\ngot {?f}\n", .{ want, got });
        return error.TestExpectedEqual;
    }
}

/// The hook's request, with `extra` (an object) put over it; a null there leaves the member out.
fn request(a: Allocator, extra: []const u8) !Value {
    var r = try parse(a, REQUEST);
    const over = try parse(a, extra);
    for (over.object.keys(), over.object.values()) |k, v| {
        if (v == .null) _ = r.object.orderedRemove(k) else try json.put(a, &r, k, v);
    }
    return r;
}

const REQUEST = "{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"s1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"npm test\",\"description\":\"Run tests\"},\"permission_suggestions\":[{\"type\":\"addRules\",\"rules\":[{\"toolName\":\"Bash\",\"ruleContent\":\"npm test:*\"}],\"behavior\":\"allow\",\"destination\":\"localSettings\"}]}";
const QUESTIONS = "[{\"question\":\"Which color do you like?\",\"header\":\"Color\",\"options\":[{\"label\":\"Red\",\"description\":\"warm\"},{\"label\":\"Blue\",\"description\":\"cool\",\"preview\":\"■ blue\"}],\"multiSelect\":false},{\"question\":\"Which fruits do you eat?\",\"header\":\"Fruits\",\"options\":[{\"label\":\"Apple\",\"description\":\"Apple\"},{\"label\":\"Banana\",\"description\":\"Banana\"},{\"label\":\"Cherry\",\"description\":\"Cherry\"}],\"multiSelect\":true}]";

/// The requests, and the replies their hooks were given so far (in the order given).
const Setup = struct {
    arena: std.heap.ArenaAllocator,
    p: perms.PermissionRequests,
    /// The connections' ends of the replies (null: closed).
    replies: std.ArrayList(?*hooks.Reply) = .empty,
    taken: std.ArrayList(*hooks.Reply) = .empty,

    fn init() Setup {
        return .{ .arena = .init(testing.allocator), .p = .init(testing.allocator) };
    }

    fn deinit(s: *Setup) void {
        s.p.deinit(io);
        for (s.replies.items) |r| if (r) |x| release(x);
        s.arena.deinit();
    }

    /// A connection lets go of its reply: after it was sent, or before (the connection closed).
    fn release(r: *hooks.Reply) void {
        if (r.refs.fetchSub(1, .acq_rel) != 1) return;
        if (r.body) |b| r.gpa.free(b);
        r.gpa.destroy(r);
    }

    fn a(s: *Setup) Allocator {
        return s.arena.allocator();
    }

    fn add(s: *Setup, payload: Value) ![]const u8 {
        const reply = try hooks.Reply.create(testing.allocator);
        try s.replies.append(s.a(), reply);
        const added = try s.p.add(io, s.a(), payload, reply, 5);
        return added.id orelse "";
    }

    fn close(s: *Setup, i: usize) void {
        const r = s.replies.orderedRemove(i) orelse return;
        r.abandoned.store(true, .release);
        release(r);
    }

    fn closeAll(s: *Setup) void {
        while (s.replies.items.len > 0) s.close(s.replies.items.len - 1);
    }

    /// The replies given since the last call, oldest first: the body of each one answered.
    fn given(s: *Setup) ![]const ?Value {
        var out: std.ArrayList(?Value) = .empty;
        for (s.replies.items) |maybe| {
            const r = maybe orelse continue;
            if (!r.event.isSet()) continue;
            if (std.mem.findScalar(*hooks.Reply, s.taken.items, r) != null) continue;
            try s.taken.append(s.a(), r);
            try out.append(s.a(), if (r.body) |b| try parse(s.a(), try s.a().dupe(u8, b)) else null);
        }
        return out.items;
    }

    fn of(s: *Setup, session: []const u8) !?[]const p.PermissionRequestInfo {
        return s.p.of(s.a(), session);
    }

    fn answer(s: *Setup, session: []const u8, id: []const u8, decision: p.PermissionDecision, details: perms.AnswerDetails) !void {
        var why: Why = .{};
        try s.p.answer(io, s.a(), session, id, decision, details, &why);
    }

    /// The message of an answer that is refused.
    fn refused(s: *Setup, id: []const u8, decision: p.PermissionDecision, details: perms.AnswerDetails) ![]const u8 {
        var why: Why = .{};
        try testing.expectError(error.Failed, s.p.answer(io, s.a(), "s1", id, decision, details, &why));
        return why.text;
    }

    fn observe(s: *Setup, payload: []const u8) !bool {
        return s.p.observe(io, s.a(), try parse(s.a(), payload));
    }

    fn dropped(s: *Setup, id: []const u8) !?perms.Dropped {
        return s.p.dropped(io, s.a(), id);
    }
};

fn answers(a: Allocator, picked: []const []const p.Int) !perms.AnswerDetails {
    const all = try a.alloc(p.QuestionAnswer, picked.len);
    for (picked, all) |k, *out| out.* = .{ .picked = try a.dupe(p.Int, k) };
    return .{ .answers = all };
}

test "a request is held listed with its input and what always allows and answered with claude codes decision" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const id = try s.add(try request(a, "{}"));
    const info = (try s.of("s1")).?[0];
    try testing.expectEqualStrings("Bash", info.tool_name);
    try testing.expectEqualStrings("{\n  \"command\": \"npm test\",\n  \"description\": \"Run tests\"\n}", info.input);
    try testing.expectEqualStrings("npm test", info.summary.?);
    try testing.expectEqual(5, info.at);
    try testing.expectEqualStrings("Bash(npm test:*)", info.always.?);
    try testing.expectEqual(null, info.questions);
    try testing.expectEqual(0, (try s.given()).len);
    try s.answer("s1", id, .always, .{});
    const given = try s.given();
    try testing.expectEqual(1, given.len);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\",\"updatedPermissions\":[{\"type\":\"addRules\",\"rules\":[{\"toolName\":\"Bash\",\"ruleContent\":\"npm test:*\"}],\"behavior\":\"allow\",\"destination\":\"localSettings\"}]}}}", given[0]);
    try testing.expectEqual(null, try s.of("s1"));
    // Answered already: the second answer is an error.
    _ = try s.refused(id, .allow, .{});
}

const ALLOWED = "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\"}}}";

test "allow and deny" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const x = try s.add(try request(a, "{}"));
    const d = try s.add(try request(a, "{}"));
    // Only the session's own requests.
    var why: Why = .{};
    try testing.expectError(error.Failed, s.p.answer(io, a, "other-session", x, .allow, .{}, &why));
    try s.answer("s1", x, .allow, .{});
    try s.answer("s1", d, .deny, .{});
    const given = try s.given();
    try expectJson(a, ALLOWED, given[0]);
    const deny = given[1].?.get("hookSpecificOutput").?.get("decision").?;
    try testing.expectEqualStrings("deny", Value.asString(deny.get("behavior")).?);
    try testing.expectEqual(true, Value.asBool(deny.get("interrupt")).?);
    // A decision this version does not know allows, as permissions.ts does (anything but "deny"; "always" alone
    // applies the suggestions).
    const u = try s.add(try request(a, "{}"));
    try s.answer("s1", u, .unrecognized, .{});
    const last = try s.given();
    try testing.expectEqual(1, last.len);
    try expectJson(a, ALLOWED, last[0]);
}

const NO_SUGGESTIONS = "{\"permission_suggestions\":null}";

test "always cannot be answered without a suggestion" {
    var s: Setup = .init();
    defer s.deinit();
    const id = try s.add(try request(s.a(), NO_SUGGESTIONS));
    try testing.expectEqual(null, (try s.of("s1")).?[0].always);
    _ = try s.refused(id, .always, .{});
    try testing.expectEqual(1, (try s.of("s1")).?.len);
}

test "answered elsewhere the calls post tool use the end of the turn or the dialog closing let go of it with no decision" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    _ = try s.add(try request(a, "{}"));
    _ = try s.add(try request(a, "{\"tool_input\":{\"command\":\"ls\"}}"));
    // Another call of the same tool does not settle it.
    try testing.expect(!try s.observe("{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"pwd\"}}"));
    try testing.expectEqual(2, (try s.of("s1")).?.len);
    try testing.expect(try s.observe("{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"ls\"}}"));
    const left = (try s.of("s1")).?;
    try testing.expectEqual(1, left.len);
    try testing.expectEqualStrings("npm test", left[0].summary.?);
    var given = try s.given();
    try testing.expectEqual(1, given.len);
    try testing.expectEqual(null, given[0]);
    _ = try s.observe("{\"hook_event_name\":\"Stop\",\"session_id\":\"s1\"}");
    try testing.expectEqual(null, try s.of("s1"));
    given = try s.given();
    try testing.expectEqual(1, given.len);
    try testing.expectEqual(null, given[0]);

    // The status settles a request only once it has been seen waiting.
    _ = try s.add(try request(a, "{}"));
    try testing.expect(!s.p.status(io, "s1", .busy));
    try testing.expectEqual(1, (try s.of("s1")).?.len);
    _ = s.p.status(io, "s1", .waiting);
    try testing.expect(s.p.status(io, "s1", .busy));
    try testing.expectEqual(null, try s.of("s1"));
}

test "a request whose connection closed is dropped" {
    var s: Setup = .init();
    defer s.deinit();
    const id = try s.add(try request(s.a(), "{}"));
    // Its hook's connection is still open: nothing changes.
    try testing.expectEqual(null, try s.dropped(id));
    s.closeAll();
    const d = (try s.dropped(id)).?;
    try testing.expectEqualStrings("s1", d.session_id);
    try testing.expectEqualStrings("Bash", d.tool_name);
    try testing.expect(!d.expired);
    try testing.expectEqual(null, try s.of("s1"));
    try testing.expectEqual(null, try s.dropped(id));
}

fn ask(a: Allocator) !Value {
    return request(a, "{\"tool_name\":\"AskUserQuestion\",\"tool_input\":{\"questions\":" ++ QUESTIONS ++ "},\"permission_suggestions\":null}");
}

// Claude Code ends the question's hook at its timeout and asks the question in its own dialog in the terminal
// (4rtofl/Gasho.Daemon#148): the question stays, to be answered there from Gasho, until the session says it was
// answered. With two hooks for it (the person's own and the session's), it expires once both have ended.
test "a question whose hooks ended stays as expired and is answered on its dialog" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const id = try s.add(try ask(a));
    try testing.expectEqualStrings(id, try s.add(try ask(a)));
    s.close(0);
    try testing.expectEqual(null, try s.dropped(id));
    try testing.expectEqual(null, (try s.of("s1")).?[0].answer_as_message);
    s.closeAll();
    const d = (try s.dropped(id)).?;
    try testing.expect(d.expired);
    try testing.expectEqualStrings("Which color do you like?", d.summary);
    try testing.expectEqual(null, try s.dropped(id));
    const info = (try s.of("s1")).?[0];
    try testing.expectEqualStrings(id, info.id);
    try testing.expectEqual(true, info.answer_as_message.?);
    // Its hook is gone: it is not answered through it.
    _ = try s.refused(id, .allow, try answers(a, &.{ &.{0}, &.{1} }));
    try expectJson(a, QUESTIONS, (try s.p.expiredQuestion(a, "s1", id)).?.get("questions"));
    try testing.expectEqual(null, try s.p.expiredQuestion(a, "s2", id));

    // Where Gasho cannot reach the dialog, it is the terminal's only.
    try testing.expect(!s.p.terminalOnly("s1", id));
    try testing.expect(s.p.markTerminalOnly(id));
    try testing.expect(!s.p.markTerminalOnly(id));
    try testing.expect(s.p.terminalOnly("s1", id));
    try testing.expectEqual(null, (try s.of("s1")).?[0].answer_as_message);

    // Answered in the terminal: the session goes on.
    _ = s.p.status(io, "s1", .waiting);
    try testing.expect(s.p.status(io, "s1", .busy));
    try testing.expectEqual(null, try s.of("s1"));

    // Answered from Gasho on its dialog.
    const again = try s.add(try ask(a));
    s.closeAll();
    _ = try s.dropped(again);
    try testing.expect(s.p.forget(io, again));
    try testing.expectEqual(null, try s.of("s1"));
}

const ALLOW_RULE = "{\"type\":\"addRules\",\"rules\":[{\"toolName\":\"Bash\",\"ruleContent\":\"git log:*\"}],\"behavior\":\"allow\",\"destination\":\"localSettings\"}";
const DENY_RULE = "{\"type\":\"addRules\",\"rules\":[{\"toolName\":\"Bash\",\"ruleContent\":\"git log:*\"}],\"behavior\":\"deny\",\"destination\":\"localSettings\"}";
// As Claude Code sent them for a mkdir: a folder for the session and the edit mode. Neither is offered.
const FOLDER_AND_MODE = "{\"type\":\"addDirectories\",\"directories\":[\"/tmp/x\"],\"destination\":\"session\"},{\"type\":\"setMode\",\"mode\":\"acceptEdits\",\"destination\":\"session\"}";

test "always applies only the allow rules claude code suggests" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    _ = try s.add(try request(a, "{\"permission_suggestions\":[" ++ FOLDER_AND_MODE ++ "]}"));
    try testing.expectEqual(null, (try s.of("s1")).?[0].always);
    _ = s.p.settleSession(io, "s1");
    const id = try s.add(try request(a, "{\"permission_suggestions\":[" ++ FOLDER_AND_MODE ++ "," ++ ALLOW_RULE ++ "," ++ DENY_RULE ++ "]}"));
    try testing.expectEqualStrings("Bash(git log:*)", (try s.of("s1")).?[0].always.?);
    try s.answer("s1", id, .always, .{});
    const given = try s.given();
    const decision = given[given.len - 1].?.get("hookSpecificOutput").?.get("decision").?;
    try expectJson(a, "[" ++ ALLOW_RULE ++ "]", decision.get("updatedPermissions"));
    const read = try parse(a, "{\"type\":\"addRules\",\"rules\":[{\"toolName\":\"Read\"},{\"toolName\":\"Bash\",\"ruleContent\":\"ls:*\"}],\"behavior\":\"allow\",\"destination\":\"session\"}");
    try testing.expectEqualStrings("Read、Bash(ls:*)（このセッションのみ）", (try perms.alwaysLabel(a, &.{read})).?);
    try testing.expectEqual(null, try perms.alwaysLabel(a, &.{}));
}

test "claudes questions are listed as such and answered with the answers in the tools input" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const id = try s.add(try ask(a));
    const info = (try s.of("s1")).?[0];
    try testing.expectEqualStrings("Which color do you like?", info.summary.?);
    const want = [_]p.AskedQuestion{
        .{ .question = "Which color do you like?", .header = "Color", .options = &.{
            .{ .label = "Red", .description = "warm" },
            .{ .label = "Blue", .description = "cool", .preview = "■ blue" },
        } },
        // A description that only repeats the label is left out.
        .{ .question = "Which fruits do you eat?", .header = "Fruits", .options = &.{ .{ .label = "Apple" }, .{ .label = "Banana" }, .{ .label = "Cherry" } }, .multi_select = true },
    };
    try testing.expectEqualDeep(@as([]const p.AskedQuestion, &want), info.questions.?);
    // "allow" alone would leave Claude Code's dialog open: it is refused, and the request stays.
    try testing.expect(std.mem.find(u8, try s.refused(id, .allow, .{}), "すべての質問に答えて") != null);
    try testing.expect(std.mem.find(u8, try s.refused(id, .allow, try answers(a, &.{&.{1}})), "すべての質問に答えて") != null);
    try testing.expect(std.mem.find(u8, try s.refused(id, .allow, try answers(a, &.{ &.{ 0, 1 }, &.{0} })), "質問に合っていません") != null);
    try testing.expect(std.mem.find(u8, try s.refused(id, .allow, try answers(a, &.{ &.{2}, &.{0} })), "質問に合っていません") != null);
    _ = try s.refused(id, .always, .{});
    try testing.expectEqual(0, (try s.given()).len);
    try testing.expectEqual(1, (try s.of("s1")).?.len);

    const all = try a.dupe(p.QuestionAnswer, &.{ .{ .picked = &.{1} }, .{ .picked = &.{ 2, 0 }, .text = " and plums " } });
    try s.answer("s1", id, .allow, .{ .answers = all });
    const given = try s.given();
    try testing.expectEqual(1, given.len);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\",\"updatedInput\":{\"questions\":" ++ QUESTIONS ++ ",\"answers\":{\"Which color do you like?\":\"Blue\",\"Which fruits do you eat?\":\"Apple, Cherry, and plums\"}}}}}", given[0]);
    try testing.expectEqual(null, try s.of("s1"));
}

test "a question asked twice through two hooks is one card and its answer goes to both" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const x = try s.add(try ask(a));
    const y = try s.add(try ask(a));
    try testing.expectEqualStrings(x, y);
    try testing.expectEqual(1, (try s.of("s1")).?.len);
    try s.answer("s1", x, .deny, .{});
    try testing.expectEqual(2, (try s.given()).len);
}

fn one(a: Allocator, picked: []const p.Int, text: ?[]const u8) ![]const p.QuestionAnswer {
    return a.dupe(p.QuestionAnswer, &.{.{ .picked = try a.dupe(p.Int, picked), .text = text }});
}

test "an answer is the options chosen and what was written by the questions and labels as claude code sent them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const long = fx.rep("x", 5000);
    const input = try parse(a, "{\"questions\":[{\"question\":\"" ++ long ++ "\",\"options\":[{\"label\":\"" ++ long ++ "\"},{\"label\":\"B\"}]}]}");
    var why: Why = .{};
    // Gasho shows them clipped; the answer still names them whole.
    var got = try perms.questionAnswers(a, input, try one(a, &.{0}, null), &why);
    try testing.expectEqual(1, got.count());
    try testing.expectEqualStrings(long, got.get(long).?.string);
    got = try perms.questionAnswers(a, input, try one(a, &.{}, "  neither  "), &why);
    try testing.expectEqualStrings("neither", got.get(long).?.string);
    // A question that takes one answer: one option, or what was written.
    try testing.expectError(error.Failed, perms.questionAnswers(a, input, try one(a, &.{0}, "and B"), &why));
    try testing.expectError(error.Failed, perms.questionAnswers(a, input, try one(a, &.{}, "  "), &why));
    try testing.expectError(error.Failed, perms.questionAnswers(a, input, try one(a, &.{-1}, null), &why));
    try testing.expectError(error.Failed, perms.questionAnswers(a, input, &.{}, &why));
}

test "questions that are not as claude code sends them are a plain request which cannot be allowed from gasho" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    const id = try s.add(try request(a, "{\"tool_name\":\"AskUserQuestion\",\"tool_input\":{\"questions\":[{\"question\":\"?\"}]},\"permission_suggestions\":null}"));
    try testing.expectEqual(null, (try s.of("s1")).?[0].questions);
    try testing.expect(std.mem.find(u8, try s.refused(id, .allow, try answers(a, &.{&.{0}})), "ターミナルか公式アプリ") != null);
    // Denying still works: Claude stops.
    try s.answer("s1", id, .deny, .{});
}

const PLAN_INPUT = "{\"plan\":\"# Plan: create hello.txt\\n\\n1. Create `hello.txt`.\\n\",\"planFilePath\":\"/home/u/.claude/plans/x.md\"}";

test "a plan is listed with its title approved with the plan as claude code sent it and the mode to go on in or sent back" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    // As Claude Code sent it (2.1.325): the plan and its file are put into the input; no suggestions.
    const plan = try request(a, "{\"tool_name\":\"ExitPlanMode\",\"tool_input\":" ++ PLAN_INPUT ++ ",\"permission_suggestions\":null}");
    const first = try s.add(plan);
    try testing.expectEqualStrings("Plan: create hello.txt", (try s.of("s1")).?[0].summary.?);
    try testing.expectEqualStrings(Value.asString((try parse(a, PLAN_INPUT)).get("plan")).?, (try s.of("s1")).?[0].plan.?);
    try s.answer("s1", first, .allow, .{ .mode = .auto });
    // Without a mode (an older Gasho screen, or one this version does not know), Claude Code picks the mode.
    const b = try s.add(plan);
    try s.answer("s1", b, .allow, .{ .mode = .unrecognized });
    // Sent back with what to change: Claude is told it and plans again, instead of stopping.
    const c = try s.add(plan);
    try s.answer("s1", c, .deny, .{ .message = " Name it farewell.txt " });
    const d = try s.add(plan);
    try s.answer("s1", d, .deny, .{ .message = "   " });
    const given = try s.given();
    try testing.expectEqual(4, given.len);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\",\"updatedInput\":{\"plan\":\"# Plan: create hello.txt\\n\\n1. Create `hello.txt`.\\n\",\"planFilePath\":\"/home/u/.claude/plans/x.md\"},\"updatedPermissions\":[{\"type\":\"setMode\",\"mode\":\"auto\",\"destination\":\"session\"}]}}}", given[0]);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"allow\",\"updatedInput\":{\"plan\":\"# Plan: create hello.txt\\n\\n1. Create `hello.txt`.\\n\",\"planFilePath\":\"/home/u/.claude/plans/x.md\"}}}}", given[1]);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"The user declined this in Gasho and said:\\nName it farewell.txt\",\"interrupt\":false}}}", given[2]);
    try expectJson(a, "{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\"decision\":{\"behavior\":\"deny\",\"message\":\"The user denied this in Gasho.\",\"interrupt\":true}}}", given[3]);
}

test "a question or a plan answered in the terminal is let go of at its post tool use which carries the answers or no input" {
    var s: Setup = .init();
    defer s.deinit();
    const a = s.a();
    _ = try s.add(try ask(a));
    _ = try s.add(try request(a, "{\"tool_name\":\"ExitPlanMode\",\"tool_input\":{\"plan\":\"# P\",\"planFilePath\":\"/p.md\"},\"permission_suggestions\":null}"));
    // Another question does not settle it.
    const color = try json.stringifyAlloc(a, Value.asArray(try parse(a, QUESTIONS)).?[0]);
    _ = try s.observe(try std.fmt.allocPrint(a, "{{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s1\",\"tool_name\":\"AskUserQuestion\",\"tool_input\":{{\"questions\":[{s}],\"answers\":{{}}}}}}", .{color}));
    try testing.expectEqual(2, (try s.of("s1")).?.len);
    _ = try s.observe("{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s1\",\"tool_name\":\"AskUserQuestion\",\"tool_input\":{\"questions\":" ++ QUESTIONS ++ ",\"answers\":{\"Which color do you like?\":\"Red\"}}}");
    const left = (try s.of("s1")).?;
    try testing.expectEqual(1, left.len);
    try testing.expectEqualStrings("ExitPlanMode", left[0].tool_name);
    _ = try s.observe("{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"s1\",\"tool_name\":\"ExitPlanMode\",\"tool_input\":{}}");
    try testing.expectEqual(null, try s.of("s1"));
    const given = try s.given();
    try testing.expectEqual(2, given.len);
    try testing.expectEqual(null, given[0]);
    try testing.expectEqual(null, given[1]);
    try testing.expectEqualStrings("{\"command\":\"ls\"}", try perms.callKey(a, "Bash", try parse(a, "{\"command\":\"ls\"}")));
}

test "a question shown from the transcript is a request answered as a message by the questions as claude wrote them" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const input = try parse(a, "{\"questions\":" ++ QUESTIONS ++ "}");
    const r = (try perms.openQuestionRequest(a, .{ .tool_use_id = "toolu_9", .input = input, .at = 7 })).?;
    try testing.expectEqualStrings("question:toolu_9", r.id);
    try testing.expectEqualStrings("AskUserQuestion", r.tool_name);
    try testing.expectEqual(true, r.answer_as_message.?);
    try testing.expectEqual(7, r.at);
    try testing.expectEqual(2, r.questions.?.len);
    try testing.expectEqual(null, try perms.openQuestionRequest(a, .{ .tool_use_id = "x", .input = try parse(a, "{\"questions\":[{\"question\":\"?\"}]}") }));
    const given = try a.dupe(p.QuestionAnswer, &.{ .{ .picked = &.{1} }, .{ .picked = &.{0}, .text = "梨も" } });
    var why: Why = .{};
    const got = try perms.questionAnswers(a, input, given, &why);
    try testing.expectEqualStrings(try join(a, &.{
        "さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。",
        "- 「Which color do you like?」→ Blue",
        "- 「Which fruits do you eat?」→ Apple, 梨も",
    }), try perms.answersMessage(a, got, false));
}

// ---- which call a dialog is about (permission-dialog.test.ts) ----

/// `input` as JSON of the pairs given.
fn call(a: Allocator, id: []const u8, name: []const u8, input: anytype) !transcript.OpenCall {
    return .{ .tool_use_id = id, .name = name, .input = try json.from(a, input), .cwd = "/w" };
}

fn textOf(a: Allocator, screen: []const u8) !dialogs.DialogText {
    return try dialogs.permissionDialogText(a, screen) orelse error.NoDialog;
}

fn shown(a: Allocator, calls: []const transcript.OpenCall, screen: []const u8, want: ?[]const u8) !void {
    const got = try perms.shownCall(a, calls, try textOf(a, screen));
    if (want) |w| {
        try testing.expectEqualStrings(w, (got orelse return error.TestExpectedSome).tool_use_id);
    } else if (got) |g| {
        std.debug.print("expected no call, got {s}\n", .{g.tool_use_id});
        return error.TestExpectedEqual;
    }
}

fn dialogLines(a: Allocator, parts: []const []const []const u8) ![]const u8 {
    return fx.lines(a, parts);
}

fn command(a: Allocator, id: []const u8, cmd: []const u8) !transcript.OpenCall {
    return call(a, id, "Bash", .{ .command = cmd });
}

fn script(a: Allocator, first: []const u8) ![]const u8 {
    var l: std.ArrayList([]const u8) = .empty;
    try l.append(a, first);
    for (1..61) |i| try l.append(a, try std.fmt.allocPrint(a, "print({d})", .{i}));
    try l.append(a, "EOF");
    return join(a, l.items);
}

fn fetching(a: Allocator, url: []const []const u8) ![]const u8 {
    return dialogLines(a, &.{
        &.{ rule, " Fetch", " Claude wants to fetch content from example.com", dashes },
        url,
        &.{ " prompt: What is the title of this page? Answer", " with one word only.", dashes },
        try bottom(a, &.{ " Do you want to allow Claude to fetch this", " content?" }, &.{
            &.{"1. Yes"},
            &.{"2. Yes, and don't ask again for example.com"},
            &.{ "3. No, and tell Claude what to do differently", "   (esc)" },
        }, 0),
    });
}

fn fetch(a: Allocator, url: []const u8) !transcript.OpenCall {
    return call(a, "toolu_12", "WebFetch", .{ .url = url, .prompt = "What is the title of this page?" });
}

test "the dialogs text tells which of the calls without a result it is about or nothing is" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const calls = [_]transcript.OpenCall{ try command(a, "toolu_3", FIRST), try command(a, "toolu_4", SECOND) };
    const first = try dialog(a, 0, FIRST);
    // Claude Code asks about calls made at once in their order; the card follows the screen once it has been read.
    try testing.expectEqualStrings("toolu_3", (try perms.dialogCall(a, &calls, null)).?.tool_use_id);
    try testing.expectEqualStrings("toolu_4", (try perms.dialogCall(a, &calls, try textOf(a, try dialog(a, 0, SECOND)))).?.tool_use_id);
    try shown(a, &calls, first, "toolu_3");
    try shown(a, &calls, try dialog(a, 0, "touch third.txt"), null);
    // The command on the screen is the whole command: one that only starts like it is another.
    try shown(a, &.{try command(a, "toolu_5", FIRST ++ " && rm -rf build")}, first, null);
    // The same call twice is one; calls that differ and both fit are none.
    const twice = [_]transcript.OpenCall{ calls[0], calls[1], try command(a, "toolu_5", FIRST) };
    try shown(a, &twice, first, "toolu_3");
    // Spaces within a line are compared: only where a line wraps may one be left out.
    try shown(a, &.{try command(a, "toolu_5", "touch first- aaa.txt")}, first, null);
    try shown(a, &.{try command(a, "toolu_5", "rm -rf build /")}, try dialog(a, 0, "rm -rf build/"), null);

    // A command of more than one line: each has "│" on its left, and long ones wrap between words or inside one.
    const long = "printf 'this is a very long string that will certainly wrap across lines in a narrow terminal %s' first > long-output.txt && mkdir -p sub/dir\ncat long-output.txt";
    const wrapped = try dialogLines(a, &.{
        &.{
            rule,
            " Bash command",
            dashes,
            " │ printf 'this is a very long string that will",
            " │ certainly wrap across lines in a narrow",
            " │ terminal %s' first > long-output.txt && mkdir",
            " │ -p sub/dir",
            " │ cat long-output.txt",
            dashes,
        },
        try bottom(a, &.{" Do you want to proceed?"}, COMMAND_CHOICES, 0),
    });
    try shown(a, &.{try command(a, "toolu_6", long)}, wrapped, "toolu_6");

    // A script taller than the screen: its start is above it, and what the screen shows must be its end. Two scripts
    // that end alike are none.
    var cut_lines: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, try script(a, "python3 - <<'EOF'"), '\n');
    var i: usize = 0;
    while (it.next()) |l| : (i += 1) if (i >= 24) try cut_lines.append(a, try std.fmt.allocPrint(a, " │ {s}", .{l}));
    try cut_lines.appendSlice(a, &.{ dashes, " This command requires approval" });
    try cut_lines.appendSlice(a, try bottom(a, &.{" Do you want to proceed?"}, COMMAND_CHOICES, 0));
    const cut = try join(a, cut_lines.items);
    try testing.expect(!(try textOf(a, cut)).top);
    const heredoc = try command(a, "toolu_7", try script(a, "python3 - <<'EOF'"));
    try shown(a, &.{heredoc}, cut, "toolu_7");
    try shown(a, &.{ heredoc, try command(a, "toolu_8", try script(a, "python3 -u - <<'EOF'")) }, cut, null);
    try shown(a, &.{try command(a, "toolu_8", try replaced(a, try script(a, "python3 - <<'EOF'"), "print(40)", "print(41)"))}, cut, null);

    // A file's tool: the path below the heading is the file's, and the question ends with its name.
    const edit = try call(a, "toolu_9", "Edit", .{ .file_path = "/w/notes.txt", .old_string = "line two", .new_string = "line 2" });
    const write = try call(a, "toolu_10", "Write", .{ .file_path = "/w/new-file.txt", .content = "hello" });
    const editing = try dialogLines(a, &.{
        &.{ "⏺ Update(notes.txt)", "⏺ Write(new-file.txt)", rule, " Edit file", " notes.txt", dashes },
        &.{ " 1  line one", " 2 -line two", " 2 +line 2", " 3  line three", dashes },
        try bottom(a, &.{" Do you want to make this edit to notes.txt?"}, FILE_CHOICES, 0),
    });
    try shown(a, &.{ edit, write }, editing, "toolu_9");
    var creating: std.ArrayList([]const u8) = .empty;
    for (0..30) |n| try creating.append(a, try std.fmt.allocPrint(a, "  {d} {d}", .{ n + 41, n + 41 }));
    try creating.append(a, dashes);
    try creating.appendSlice(a, try bottom(a, &.{" Do you want to create new-file.txt?"}, FILE_CHOICES, 0));
    // When the dialog's top is above the screen, the path is not seen: nothing fits.
    try shown(a, &.{ edit, write }, try join(a, creating.items), null);
    // Another notes.txt has another path below the heading.
    const other = try call(a, "toolu_11", "Edit", .{ .file_path = "/w/sub/notes.txt", .old_string = "a", .new_string = "b" });
    try shown(a, &.{ edit, other }, editing, "toolu_9");
    try shown(a, &.{ edit, other }, try replaced(a, editing, " notes.txt\n", " sub/notes.txt\n"), "toolu_11");
    // The question tells the file's whole name and what the tool does to it.
    try shown(a, &.{edit}, try replaced(a, editing, "edit to notes.txt?", "edit to mynotes.txt?"), null);
    try shown(a, &.{try call(a, "toolu_11", "Write", .{ .file_path = "/w/notes.txt", .content = "a" })}, editing, null);
    // The count of dialogs waiting in a row is not part of the heading.
    try shown(a, &.{edit}, try replaced(a, editing, " Edit file", " Edit file      1 of 2"), "toolu_9");

    // A fetch shows its URL; other tools their name and the texts of their input.
    try shown(a, &.{try fetch(a, "https://example.com/")}, try fetching(a, &.{" url: https://example.com/"}), "toolu_12");
    try shown(a, &.{try fetch(a, "https://example.org/")}, try fetching(a, &.{" url: https://example.com/"}), null);
    // The URL on the screen is the whole URL, also when it wraps.
    try shown(a, &.{try fetch(a, "https://example.com/")}, try fetching(a, &.{" url: https://example.com/admin/delete"}), null);
    const long_url = "https://example.com/docs/a-rather-long-path/that-wraps/index.html";
    try shown(a, &.{try fetch(a, long_url)}, try fetching(a, &.{ " url: " ++ long_url[0..44], " " ++ long_url[44..] }), "toolu_12");
    const reading = try dialogLines(a, &.{
        &.{ rule, " Read file", dashes, " Read(/etc/hosts)", dashes },
        try bottom(a, &.{" Do you want to proceed?"}, &.{
            &.{"1. Yes"},
            &.{ "2. Yes, allow reading from /etc and", "   /private/etc during this session" },
            &.{"3. No"},
        }, 0),
    });
    const hosts_read = try call(a, "toolu_14", "Read", .{ .file_path = "/etc/hosts" });
    try shown(a, &.{ try call(a, "toolu_13", "Read", .{ .file_path = "/etc/passwd" }), hosts_read }, reading, "toolu_14");
    // The whole "Read(path)" is compared, also when a long path wraps inside a word.
    try shown(a, &.{try call(a, "toolu_14", "Read", .{ .file_path = "/etc/host" })}, reading, null);
    const far = "/private/tmp/claude-501/-Users-someone-Project/outside/notes.txt";
    const reading_far = try replaced(a, reading, " Read(/etc/hosts)", " Read(" ++ far[0..43] ++ "\n " ++ far[43..] ++ ")");
    try shown(a, &.{try call(a, "toolu_14", "Read", .{ .file_path = far })}, reading_far, "toolu_14");
    // The heading tells the kind of dialog: a command's description may hold another tool's name and input.
    const hosts = try dialogLines(a, &.{
        &.{ rule, " Bash command", " Tip: auto mode handles these prompts for you —", " choose \"switch to auto mode\" below", " Read the hosts file", dashes, " cat /etc/hosts", dashes },
        try bottom(a, &.{" Do you want to proceed?"}, COMMAND_CHOICES, 0),
    });
    const cat = try call(a, "toolu_15", "Bash", .{ .command = "cat /etc/hosts", .description = "Read the hosts file" });
    try shown(a, &.{hosts_read}, hosts, null);
    try shown(a, &.{cat}, hosts, "toolu_15");
    // A subagent's dialog (as Claude Code 2.1.327 shows it) is about a call of its own transcript: none of the
    // session's.
    try shown(a, &.{cat}, try replaced(a, hosts, " Bash command", " Bash command · from the general-purpose agent"), null);
    try shown(a, &.{cat}, try replaced(a, hosts, " Bash command", " Bash command\n · from the agent-with-a-name-too-long-for-the-line\n agent"), null);
    const agent_reading = try replaced(a, reading, " Read file", " Read file · from the general-purpose agent      1 of 2");
    try shown(a, &.{hosts_read}, agent_reading, null);
}
