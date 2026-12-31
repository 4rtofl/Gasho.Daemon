// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The skills and custom commands that a session's Claude Code takes after "/" (skills.rs), read where Claude Code
//! reads them (code.claude.com/docs/en/skills and …/plugins-reference): the person's ~/.claude, the session's folder
//! and those above it up to the top of its repository, the enabled plugins, and the skills synced from claude.ai.
//! Claude Code's built-in commands and bundled skills are inside Claude Code, so they are not here.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const Dir = std.Io.Dir;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const p = @import("../proto/protocol.zig");

const Value = json.Value;

/// Synced skills always answer to this prefix. Their bare name answers too, unless another command has it.
const SYNCED_PREFIX = "anthropic-skills:";
/// What is read of a SKILL.md or a command file: enough for its frontmatter and the start of its text.
const HEAD_BYTES = 16 * 1024;
const MAX_DESCRIPTION = 200;
const MAX_SKILLS = 1000;
/// How deep the folders of a commands folder are read ("a/b/c.md" is /a:b:c).
const MAX_COMMAND_DEPTH = 3;

pub const SkillPlaces = struct {
    /// ~/.claude
    claude_dir: []const u8,
    /// ~/.claude.json, which names the claude.ai account whose synced skills are used.
    claude_json: []const u8,
    /// The session's folder.
    cwd: []const u8,
    worktree: ?p.SessionWorktree = null,
    /// The plugins the session's Claude Code was started with (`--plugin-dir`): gasho-daemon's own.
    plugin_dirs: []const []const u8 = &.{},
};

/// A skill or a command file as read: the name its frontmatter gives, its description, whether "/" offers it.
const Entry = struct {
    name: ?[]const u8 = null,
    description: ?[]const u8 = null,
    invocable: bool = false,
};

/// An entry and what runs it: the folder of a skill, or the command of a command file or a plugin's skill.
const Named = struct {
    entry: Entry,
    key: []const u8,
};

const Settings = json.Object;

const Ctx = struct {
    arena: Allocator,
    io: Io,
};

/// A canceled operation is asked for again at the next one, and reads as nothing here.
fn keepCancel(io: Io, e: anyerror) void {
    if (e == error.Canceled) io.recancel();
}

fn join(c: Ctx, parts: []const []const u8) Allocator.Error![]const u8 {
    return std.fs.path.join(c.arena, parts);
}

/// What can be typed after "/" in a session's Claude Code, by name. The result is in `arena`.
pub fn listSkills(arena: Allocator, io: Io, places: SkillPlaces) Allocator.Error![]const p.SkillInfo {
    const c: Ctx = .{ .arena = arena, .io = io };
    var settings: [3]?Settings = undefined;
    for (&settings, [3][]const []const u8{
        &.{ places.claude_dir, "settings.json" },
        &.{ places.cwd, ".claude", "settings.json" },
        &.{ places.cwd, ".claude", "settings.local.json" },
    }) |*s, parts| s.* = try readJson(c, try join(c, parts));
    const overrides = try merged(c, &settings, "skillOverrides");
    const enabled = try merged(c, &settings, "enabledPlugins");

    const projects = try projectDirs(c, places.cwd, places.worktree);
    var skill_dirs: std.ArrayList([]const u8) = .empty;
    for (projects) |d| try skill_dirs.append(arena, try join(c, &.{ d, ".claude", "skills" }));
    // A linked worktree without skills of its own at its top gets those of the repository's main checkout.
    if (places.worktree) |wt| {
        if (!std.mem.eql(u8, wt.path, wt.repo) and contains(projects, try util.resolve(arena, wt.path)) and
            !isDir(c, try join(c, &.{ wt.path, ".claude", "skills" })))
            try skill_dirs.append(arena, try join(c, &.{ wt.repo, ".claude", "skills" }));
    }

    const personal = try skillsIn(c, try join(c, &.{ places.claude_dir, "skills" }), "synced");
    var project: std.ArrayList(Named) = .empty;
    for (skill_dirs.items) |d| try project.appendSlice(arena, try skillsIn(c, d, null));
    var personal_commands: std.ArrayList(Named) = .empty;
    try commandsIn(c, &personal_commands, try join(c, &.{ places.claude_dir, "commands" }), true, "", 0);
    var project_commands: std.ArrayList(Named) = .empty;
    for (projects) |d| try commandsIn(c, &project_commands, try join(c, &.{ d, ".claude", "commands" }), true, "", 0);
    const plugins = try pluginSkills(c, places, enabled);
    const synced = try syncedSkills(c, places);

    // The first of a name is the one Claude Code runs: a personal skill over a project one, a skill over a command.
    var add: Adder = .{ .arena = arena, .overrides = overrides };
    // In a folder of skills, the frontmatter's name is the command; the folder's name also runs it.
    for ([_][]const Named{ personal, project.items }) |list| for (list) |s| try add.one(&.{ s.entry.name, s.key }, s.entry, true);
    for ([_][]const Named{ personal_commands.items, project_commands.items }) |list| for (list) |s| try add.one(&.{s.key}, s.entry, true);
    for (plugins) |s| try add.one(&.{s.key}, s.entry, false);
    for (synced) |s| try add.one(&.{s.key}, s.entry, true);

    const out = add.out.items;
    // JavaScript compares the names by their UTF-16 code units.
    std.mem.sort(p.SkillInfo, out, {}, struct {
        fn f(_: void, a: p.SkillInfo, b: p.SkillInfo) bool {
            return utf16Less(a.name, b.name);
        }
    }.f);
    return out[0..@min(out.len, MAX_SKILLS)];
}

const Adder = struct {
    arena: Allocator,
    overrides: Settings,
    out: std.ArrayList(p.SkillInfo) = .empty,
    taken: std.array_hash_map.String(void) = .empty,

    fn one(a: *Adder, names: []const ?[]const u8, e: Entry, overridable: bool) Allocator.Error!void {
        const name = for (names) |n| {
            if (n) |x| if (!a.taken.contains(x)) break x;
        } else return;
        try a.taken.put(a.arena, name, {});
        if (!e.invocable) return;
        // skillOverrides name skills without a plugin's prefix (and plugins are not subject to them).
        const bare = if (std.mem.startsWith(u8, name, SYNCED_PREFIX)) name[SYNCED_PREFIX.len..] else name;
        if (overridable) if (a.overrides.get(bare)) |v| if (v == .string and std.mem.eql(u8, v.string, "off")) return;
        try a.out.append(a.arena, .{ .name = name, .description = e.description });
    }
};

/// Later files win, key by key: the folder's local settings over its shared ones over the person's.
fn merged(c: Ctx, settings: []const ?Settings, key: []const u8) Allocator.Error!Settings {
    var out: Settings = .empty;
    for (settings) |s| {
        const o = Value.asObject((s orelse continue).get(key)) orelse continue;
        for (o.keys(), o.values()) |k, v| try out.put(c.arena, k, v);
    }
    return out;
}

fn contains(list: []const []const u8, s: []const u8) bool {
    for (list) |x| if (std.mem.eql(u8, x, s)) return true;
    return false;
}

/// The order of two texts by their UTF-16 code units.
fn utf16Less(a: []const u8, b: []const u8) bool {
    var i: usize = 0;
    while (i < a.len and i < b.len and a[i] == b[i]) i += 1;
    if (i == a.len) return i < b.len;
    if (i == b.len) return false;
    // UTF-8 keeps the order of code points; UTF-16 differs only where a character outside the BMP (a lead byte of
    // 0xf0 and more, a surrogate in UTF-16) meets one of U+E000..U+FFFF (lead byte 0xee or 0xef).
    var at = i;
    while (at > 0 and a[at] & 0xc0 == 0x80) at -= 1;
    const x = a[at];
    const y = b[at];
    if (x >= 0xf0 and (y == 0xee or y == 0xef)) return true;
    if (y >= 0xf0 and (x == 0xee or x == 0xef)) return false;
    return a[i] < b[i];
}

/// The session's folder and those above it, up to the top of its worktree (only the folder, outside a repository).
fn projectDirs(c: Ctx, cwd: []const u8, worktree: ?p.SessionWorktree) Allocator.Error![]const []const u8 {
    var top = try util.resolve(c.arena, cwd);
    if (worktree) |w| if (try util.isInside(c.arena, cwd, w.path)) {
        top = try util.resolve(c.arena, w.path);
    };
    var dirs: std.ArrayList([]const u8) = .empty;
    var d = try util.resolve(c.arena, cwd);
    while (true) {
        try dirs.append(c.arena, d);
        const parent = std.fs.path.dirname(d) orelse return dirs.items;
        if (std.mem.eql(u8, d, top)) return dirs.items;
        d = parent;
    }
}

/// The skills of a skills folder (`<name>/SKILL.md`), with their folder's name.
fn skillsIn(c: Ctx, dir: []const u8, skip: ?[]const u8) Allocator.Error![]const Named {
    var out: std.ArrayList(Named) = .empty;
    for (try namesIn(c, dir)) |n| {
        if (skip) |s| if (std.mem.eql(u8, n, s)) continue;
        if (!validName(n)) continue;
        if (try readEntry(c, try join(c, &.{ dir, n, "SKILL.md" }))) |e| try out.append(c.arena, .{ .entry = e, .key = n });
    }
    return out.items;
}

/// The command files of a commands folder: "deploy.md" is /deploy, "frontend/component.md" /frontend:component.
fn commandsIn(c: Ctx, out: *std.ArrayList(Named), dir: []const u8, nested: bool, prefix: []const u8, depth: usize) Allocator.Error!void {
    for (try namesIn(c, dir)) |n| {
        const file = try join(c, &.{ dir, n });
        const stat: ?Dir.Stat = Dir.cwd().statFile(c.io, file, .{}) catch |e| blk: {
            keepCancel(c.io, e);
            break :blk null;
        };
        if (stat) |s| if (s.kind == .directory) {
            if (nested and depth < MAX_COMMAND_DEPTH and validName(n))
                try commandsIn(c, out, file, nested, try std.fmt.allocPrint(c.arena, "{s}{s}:", .{ prefix, n }), depth + 1);
            continue;
        };
        if (!std.mem.endsWith(u8, n, ".md")) continue;
        const base = n[0 .. n.len - 3];
        if (stat == null or stat.?.kind != .file or !validName(base)) continue;
        if (try readEntry(c, file)) |e|
            try out.append(c.arena, .{ .entry = e, .key = try std.fmt.allocPrint(c.arena, "{s}{s}", .{ prefix, base }) });
    }
}

fn notNull(v: ?Value) ?Value {
    const x = v orelse return null;
    return if (x.isNull()) null else x;
}

/// Whether a plugin is on: `enabled[id] ?? manifest.defaultEnabled ?? true`, which must be true. A plugin given with
/// `--plugin-dir` is (`always`).
const Use = struct {
    on: ?Value = null,
    always: bool = false,

    fn of(u: Use, manifest: Settings) bool {
        if (u.always) return true;
        const v = u.on orelse notNull(manifest.get("defaultEnabled")) orelse return true;
        return v == .bool and v.bool;
    }
};

fn isOneOf(v: ?Value, a: []const u8, b: []const u8) bool {
    const s = Value.asString(v) orelse return false;
    return std.mem.eql(u8, s, a) or std.mem.eql(u8, s, b);
}

/// The skills and commands of the plugins Claude Code loads in the session's folder, as "<plugin>:<name>".
fn pluginSkills(c: Ctx, places: SkillPlaces, enabled: Settings) Allocator.Error![]const Named {
    const installed = try readJson(c, try join(c, &.{ places.claude_dir, "plugins", "installed_plugins.json" }));
    const plugins: ?Settings = if (installed) |i| Value.asObject(i.get("plugins")) else null;
    var here: std.ArrayList([]const u8) = .empty;
    try here.append(c.arena, try util.resolve(c.arena, places.cwd));
    if (places.worktree) |w| try here.append(c.arena, try util.resolve(c.arena, w.path));
    var out: std.ArrayList(Named) = .empty;
    if (plugins) |map| for (map.keys(), map.values()) |id, list| {
        const installs = Value.asArray(list) orelse continue;
        const install: ?Value = for (installs) |i| {
            if (i != .object or !isOneOf(i.get("scope"), "project", "local")) continue;
            const pp = Value.asString(i.get("projectPath")) orelse continue;
            if (contains(here.items, try util.resolve(c.arena, pp))) break i;
        } else for (installs) |i| {
            if (i == .object and isOneOf(i.get("scope"), "user", "managed")) break i;
        } else null;
        const path = Value.asString((install orelse continue).get("installPath")) orelse continue;
        const fallback = id[0 .. std.mem.findScalar(u8, id, '@') orelse id.len];
        try pluginEntries(c, &out, try util.resolve(c.arena, path), fallback, .{ .on = notNull(enabled.get(id)) });
    };
    // A plugin given with --plugin-dir is loaded for that session whatever the settings say.
    for (places.plugin_dirs) |dir| {
        try pluginEntries(c, &out, try util.resolve(c.arena, dir), fileName(dir), .{ .always = true });
    }
    return out.items;
}

/// `Path::file_name`: the last part, none for "/" and "..".
fn fileName(path: []const u8) ?[]const u8 {
    var it = std.mem.splitBackwardsScalar(u8, path, '/');
    while (it.next()) |part| {
        if (part.len == 0 or std.mem.eql(u8, part, ".")) continue;
        return if (std.mem.eql(u8, part, "..")) null else part;
    }
    return null;
}

/// The skills and commands of the plugin in `root`, as "<plugin>:<name>"; none when `use` says it is off.
fn pluginEntries(c: Ctx, out: *std.ArrayList(Named), root: []const u8, fallback: ?[]const u8, use: Use) Allocator.Error!void {
    const manifest: Settings = try readJson(c, try join(c, &.{ root, ".claude-plugin", "plugin.json" })) orelse .empty;
    if (!use.of(manifest)) return;
    var name: ?[]const u8 = fallback;
    if (Value.asString(manifest.get("name"))) |n| if (validName(n)) {
        name = n;
    };
    const plugin = name orelse return;
    if (!validName(plugin)) return;
    const skills = try pluginSkillEntries(c, root, manifest, plugin);
    const commands = try pluginCommandEntries(c, root, manifest);
    const prefix = try std.fmt.allocPrint(c.arena, "{s}:", .{plugin});
    for (skills) |s| {
        const key = if (s.entry.name) |n|
            (if (std.mem.startsWith(u8, n, prefix)) n else try std.mem.concat(c.arena, u8, &.{ prefix, n }))
        else
            try std.mem.concat(c.arena, u8, &.{ prefix, s.key });
        try out.append(c.arena, .{ .entry = s.entry, .key = key });
    }
    for (commands) |s| try out.append(c.arena, .{ .entry = s.entry, .key = try std.mem.concat(c.arena, u8, &.{ prefix, s.key }) });
}

/// A plugin's skills: its `skills/` folder, the folders its manifest adds (each a folder of skills or one skill), or
/// the plugin itself when it is one SKILL.md. A folder's name that the "/" menu cannot show has those characters as
/// "-".
fn pluginSkillEntries(c: Ctx, root: []const u8, manifest: Settings, plugin: []const u8) Allocator.Error![]const Named {
    const listed = try pathsOf(c, root, manifest.get("skills"));
    const default_dir = try join(c, &.{ root, "skills" });
    var out: std.ArrayList(Named) = .empty;
    if (listed.len == 0 and !isDir(c, default_dir)) {
        if (try readEntry(c, try join(c, &.{ root, "SKILL.md" }))) |e| try out.append(c.arena, .{ .entry = e, .key = plugin });
        return out.items;
    }
    var dirs: std.ArrayList([]const u8) = .empty;
    try dirs.append(c.arena, default_dir);
    for (listed) |d| if (!std.mem.eql(u8, d, default_dir)) try dirs.append(c.arena, d);
    for (dirs.items) |dir| {
        if (try readEntry(c, try join(c, &.{ dir, "SKILL.md" }))) |one| {
            const key = if (std.mem.eql(u8, dir, root)) plugin else fileName(dir) orelse "";
            try out.append(c.arena, .{ .entry = one, .key = key });
            continue;
        }
        for (try namesIn(c, dir)) |n| {
            if (try readEntry(c, try join(c, &.{ dir, n, "SKILL.md" }))) |e|
                try out.append(c.arena, .{ .entry = e, .key = try dashRefused(c.arena, n) });
        }
    }
    return out.items;
}

/// `name` with "-" for each character a command's name cannot have.
fn dashRefused(arena: Allocator, name: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var view = std.unicode.Utf8View.initUnchecked(name).iterator();
    while (view.nextCodepointSlice()) |slice| {
        const cp = std.unicode.utf8Decode(slice) catch 0xfffd;
        try out.appendSlice(arena, if (refusedChar(cp)) "-" else slice);
    }
    return out.items;
}

/// A plugin's commands: its `commands/` folder (its files, not its folders), or what its manifest names instead.
fn pluginCommandEntries(c: Ctx, root: []const u8, manifest: Settings) Allocator.Error![]const Named {
    const declared = manifest.get("commands");
    var out: std.ArrayList(Named) = .empty;
    if (declared) |d| if (d == .object) {
        for (d.object.keys(), d.object.values()) |command, spec| {
            if (!validName(command) or spec != .object) continue;
            var file: ?[]const u8 = null;
            if (Value.asString(spec.get("source"))) |s| {
                const found = try pathsOf(c, root, .{ .string = s });
                if (found.len > 0) file = found[0];
            }
            var e: Entry = if (file) |f|
                try readEntry(c, f) orelse continue
            else if (Value.asString(spec.get("content"))) |content|
                try entryOf(c.arena, content)
            else
                continue;
            if (Value.asString(spec.get("description"))) |text| e.description = try oneLine(c.arena, text);
            try out.append(c.arena, .{ .entry = e, .key = command });
        }
        return out.items;
    };
    const listed: []const []const u8 = if (declared == null) blk: {
        const one = try c.arena.alloc([]const u8, 1);
        one[0] = try join(c, &.{ root, "commands" });
        break :blk one;
    } else try pathsOf(c, root, declared);
    for (listed) |path| {
        if (isDir(c, path)) {
            try commandsIn(c, &out, path, false, "", 0);
            continue;
        }
        const name = fileName(path) orelse "";
        const md = std.mem.endsWith(u8, name, ".md");
        const base = if (md) name[0 .. name.len - 3] else name;
        if (md and validName(base)) {
            if (try readEntry(c, path)) |e| try out.append(c.arena, .{ .entry = e, .key = base });
        }
    }
    return out.items;
}

/// The skills synced from the claude.ai account Claude Code is signed in with, as "anthropic-skills:<name>".
fn syncedSkills(c: Ctx, places: SkillPlaces) Allocator.Error![]const Named {
    const file = try readJson(c, places.claude_json) orelse return &.{};
    const account = file.get("oauthAccount") orelse return &.{};
    const org = Value.asString(account.get("organizationUuid")) orelse return &.{};
    const acc = Value.asString(account.get("accountUuid")) orelse return &.{};
    const folder = try std.fmt.allocPrint(c.arena, "{s}_{s}", .{ org, acc });
    if (!validName(folder)) return &.{};
    const list = try skillsIn(c, try join(c, &.{ places.claude_dir, "skills", "synced", folder }), null);
    const out = try c.arena.alloc(Named, list.len);
    for (list, out) |s, *o| o.* = .{
        .entry = s.entry,
        .key = try std.mem.concat(c.arena, u8, &.{ SYNCED_PREFIX, s.entry.name orelse s.key }),
    };
    return out;
}

/// The manifest's paths (one, or several) inside the plugin's folder; those outside it are not loaded.
fn pathsOf(c: Ctx, root: []const u8, value: ?Value) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    const v = value orelse return out.items;
    const items: []const Value = switch (v) {
        .string => &.{v},
        .array => |a| a.items,
        else => &.{},
    };
    for (items) |item| {
        if (item != .string) continue;
        const s = item.string;
        const joined = if (std.mem.startsWith(u8, s, "/")) s else try join(c, &.{ root, s });
        const path = try util.resolve(c.arena, joined);
        if (try util.isInside(c.arena, path, root)) try out.append(c.arena, path);
    }
    return out.items;
}

/// A SKILL.md or a command file, or null when there is none.
fn readEntry(c: Ctx, file: []const u8) Allocator.Error!?Entry {
    const text = try readHead(c, file) orelse return null;
    return try entryOf(c.arena, text);
}

fn entryOf(arena: Allocator, text: []const u8) Allocator.Error!Entry {
    const fm = try frontmatter(arena, text);
    // Without a description, Claude Code uses the first line of the text.
    var first: ?[]const u8 = null;
    var lines = std.mem.splitScalar(u8, fm.body, '\n');
    while (lines.next()) |l| {
        const t = js.trim(std.mem.trimStart(u8, l, "#"));
        if (t.len > 0) {
            first = t;
            break;
        }
    }
    const name = fm.get("name");
    var described = fm.get("description");
    if (described) |d| if (d.len == 0) {
        described = null;
    };
    const chosen = described orelse first;
    const invocable = fm.get("user-invocable") orelse "";
    const refused = for ([_][]const u8{ "false", "no", "off", "0" }) |w| {
        if (std.ascii.eqlIgnoreCase(invocable, w)) break true;
    } else false;
    return .{
        .name = if (name) |n| (if (validName(n)) n else null) else null,
        .description = if (chosen) |d| try oneLine(arena, d) else null,
        .invocable = !refused,
    };
}

pub const Field = struct { key: []const u8, value: []const u8 };

pub const Frontmatter = struct {
    fields: []const Field,
    body: []const u8,

    pub fn get(f: Frontmatter, key: []const u8) ?[]const u8 {
        for (f.fields) |x| if (std.mem.eql(u8, x.key, key)) return x.value;
        return null;
    }
};

/// `^(---|\.\.\.)\s*$`
fn isEnd(line: []const u8) bool {
    if (!std.mem.startsWith(u8, line, "---") and !std.mem.startsWith(u8, line, "...")) return false;
    return js.trim(line[3..]).len == 0;
}

fn startsBlank(s: []const u8) bool {
    return js.trimStart(s).len != s.len;
}

/// The top-level keys of a Markdown file's frontmatter (from a first line "---" to the next), each value as one line
/// of text: a quoted string, a block scalar ("|", ">") or a plain value over several lines. Nested values come as
/// text. The last of a key counts, in the place of its first.
pub fn frontmatter(arena: Allocator, text: []const u8) Allocator.Error!Frontmatter {
    const text_nb = if (std.mem.startsWith(u8, text, "\u{feff}")) text[3..] else text;
    var lines: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, text_nb, '\n');
    while (it.next()) |l| try lines.append(arena, if (std.mem.endsWith(u8, l, "\r")) l[0 .. l.len - 1] else l);
    var end: ?usize = null;
    if (std.mem.eql(u8, js.trimEnd(lines.items[0]), "---")) {
        for (lines.items[1..], 1..) |l, i| if (isEnd(l)) {
            end = i;
            break;
        };
    }
    const last = end orelse return .{ .fields = &.{}, .body = text };
    var fields: std.ArrayList(Field) = .empty;
    var i: usize = 1;
    while (i < last) : (i += 1) {
        const kv = keyLine(lines.items[i]) orelse continue;
        const first = js.trim(kv.rest);
        var parts: std.ArrayList([]const u8) = .empty;
        try parts.append(arena, first);
        while (i + 1 < last and (startsBlank(lines.items[i + 1]) or js.trim(lines.items[i + 1]).len == 0)) {
            i += 1;
            try parts.append(arena, js.trim(lines.items[i]));
        }
        const value = if (blockScalar(first))
            try std.mem.join(arena, " ", parts.items[1..])
        else if (std.mem.startsWith(u8, first, "\""))
            try doubleQuoted(arena, try std.mem.join(arena, " ", parts.items))
        else if (std.mem.startsWith(u8, first, "'")) blk: {
            var v: []const u8 = try std.mem.join(arena, " ", parts.items);
            if (std.mem.startsWith(u8, v, "'")) v = v[1..];
            if (std.mem.endsWith(u8, v, "'")) v = v[0 .. v.len - 1];
            break :blk try std.mem.replaceOwned(u8, arena, v, "''", "'");
        } else try std.mem.join(arena, " ", parts.items);
        const one = js.trim(try collapse(arena, value));
        for (fields.items) |*f| {
            if (std.mem.eql(u8, f.key, kv.key)) {
                f.value = one;
                break;
            }
        } else try fields.append(arena, .{ .key = kv.key, .value = one });
    }
    return .{ .fields = fields.items, .body = try std.mem.join(arena, "\n", lines.items[last + 1 ..]) };
}

const KeyLine = struct { key: []const u8, rest: []const u8 };

/// `^([A-Za-z0-9_-]+)\s*:(?:\s+(.*))?$`: a key and what follows it.
fn keyLine(line: []const u8) ?KeyLine {
    var n: usize = 0;
    while (n < line.len and (std.ascii.isAlphanumeric(line[n]) or line[n] == '_' or line[n] == '-')) n += 1;
    if (n == 0) return null;
    var rest = js.trimStart(line[n..]);
    if (rest.len == 0 or rest[0] != ':') return null;
    rest = rest[1..];
    if (rest.len == 0) return .{ .key = line[0..n], .rest = "" };
    // `\s+(.*)$`: a blank first, and `.` takes no line break.
    if (!startsBlank(rest)) return null;
    for ([_][]const u8{ "\n", "\r", "\u{2028}", "\u{2029}" }) |brk| if (std.mem.find(u8, rest, brk) != null) return null;
    return .{ .key = line[0..n], .rest = rest };
}

/// `^[|>][+-]?\d*(\s+#.*)?$`.
fn blockScalar(s: []const u8) bool {
    if (s.len == 0 or (s[0] != '|' and s[0] != '>')) return false;
    var rest = s[1..];
    if (rest.len > 0 and (rest[0] == '+' or rest[0] == '-')) rest = rest[1..];
    while (rest.len > 0 and std.ascii.isDigit(rest[0])) rest = rest[1..];
    if (rest.len == 0) return true;
    const t = js.trimStart(rest);
    return t.len < rest.len and std.mem.startsWith(u8, t, "#");
}

/// Blanks of any length as one space (`\s+` → " ").
fn collapse(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var blank = false;
    var view = std.unicode.Utf8View.initUnchecked(s).iterator();
    while (view.nextCodepointSlice()) |slice| {
        const cp = std.unicode.utf8Decode(slice) catch 0xfffd;
        if (js.isSpace(cp)) {
            blank = true;
            continue;
        }
        if (blank) {
            try out.append(arena, ' ');
            blank = false;
        }
        try out.appendSlice(arena, slice);
    }
    if (blank) try out.append(arena, ' ');
    return out.items;
}

fn doubleQuoted(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    if (json.parse(arena, s)) |v| {
        if (v == .string) return v.string;
    } else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => {},
    }
    // YAML escapes that JSON does not take: shown as written.
    var out = s;
    if (std.mem.startsWith(u8, out, "\"")) out = out[1..];
    if (std.mem.endsWith(u8, out, "\"")) out = out[0 .. out.len - 1];
    return out;
}

/// The text as one line of at most 200 characters, or null when there is nothing in it.
pub fn oneLine(arena: Allocator, s: []const u8) Allocator.Error!?[]const u8 {
    const t = js.trim(try collapse(arena, s));
    if (t.len == 0) return null;
    if (util.jsLen(t) <= MAX_DESCRIPTION) return t;
    // The first 199 code units; half of a character outside the BMP is U+FFFD.
    var units: usize = 0;
    var i: usize = 0;
    var half = false;
    while (i < t.len and units < MAX_DESCRIPTION - 1) {
        const n = std.unicode.utf8ByteSequenceLength(t[i]) catch 1;
        const u: usize = if (n == 4) 2 else 1;
        if (units + u > MAX_DESCRIPTION - 1) {
            half = true;
            break;
        }
        units += u;
        i += n;
    }
    return try std.mem.concat(arena, u8, &.{ t[0..@min(i, t.len)], if (half) "\u{fffd}" else "", "…" });
}

/// Characters Claude Code refuses in a command's name (blanks too: a name with them cannot be typed as one word):
/// `[\s<>\p{Cc}\p{Cf}\p{Co}\p{Cn}]`.
fn refusedChar(u: u21) bool {
    return js.isSpace(u) or
        u == '<' or
        u == '>' or
        u <= 0x1f or (u >= 0x7f and u <= 0x9f) or
        switch (u) {
            // Format characters (Cf) that names meet: soft hyphen, the zero-width and bidirectional marks, BOM.
            0xad, 0x600...0x605, 0x61c, 0x6dd, 0x70f, 0x180e, 0x200b...0x200f, 0x202a...0x202e, 0x2060...0x2064, 0x2066...0x206f, 0xfeff, 0xfff9...0xfffb => true,
            // Private use (Co).
            0xe000...0xf8ff, 0xf0000...0xffffd, 0x100000...0x10fffd => true,
            // Noncharacters, which are unassigned (Cn).
            0xfdd0...0xfdef => true,
            else => u & 0xfffe == 0xfffe,
        };
}

fn validName(n: []const u8) bool {
    const len = util.jsLen(n);
    if (len == 0 or len > 200 or n[0] == '.') return false;
    var view = std.unicode.Utf8View.initUnchecked(n).iterator();
    while (view.nextCodepoint()) |cp| if (refusedChar(cp)) return false;
    return true;
}

/// The names in a folder but the hidden ones, in the order of their UTF-16 code units.
fn namesIn(c: Ctx, dir: []const u8) Allocator.Error![]const []const u8 {
    var d = Dir.cwd().openDir(c.io, dir, .{ .iterate = true }) catch |e| {
        keepCancel(c.io, e);
        return &.{};
    };
    defer d.close(c.io);
    var names: std.ArrayList([]const u8) = .empty;
    var it = d.iterate();
    while (it.next(c.io) catch |e| blk: {
        keepCancel(c.io, e);
        break :blk null;
    }) |entry| {
        if (std.mem.startsWith(u8, entry.name, ".")) continue;
        const copy = try c.arena.dupe(u8, entry.name);
        try names.append(c.arena, try util.utf8Lossy(c.arena, copy));
    }
    std.mem.sort([]const u8, names.items, {}, struct {
        fn f(_: void, a: []const u8, b: []const u8) bool {
            return utf16Less(a, b);
        }
    }.f);
    return names.items;
}

fn isDir(c: Ctx, path: []const u8) bool {
    const st = Dir.cwd().statFile(c.io, path, .{}) catch |e| {
        keepCancel(c.io, e);
        return false;
    };
    return st.kind == .directory;
}

/// The start of a file, or null when it is not a file that can be read.
fn readHead(c: Ctx, file: []const u8) Allocator.Error!?[]const u8 {
    // A FIFO would block the open: only regular files are opened.
    const st = Dir.cwd().statFile(c.io, file, .{}) catch |e| {
        keepCancel(c.io, e);
        return null;
    };
    if (st.kind != .file) return null;
    const fh = Dir.cwd().openFile(c.io, file, .{}) catch |e| {
        keepCancel(c.io, e);
        return null;
    };
    defer fh.close(c.io);
    var buf: [HEAD_BYTES]u8 = undefined;
    var reader = fh.readerStreaming(c.io, &.{});
    const n = reader.interface.readSliceShort(&buf) catch {
        if (reader.err) |e| keepCancel(c.io, e);
        return null;
    };
    return try util.utf8Lossy(c.arena, try c.arena.dupe(u8, buf[0..n]));
}

fn readJson(c: Ctx, file: []const u8) Allocator.Error!?Settings {
    const text = fs.readText(c.arena, c.io, file) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => {
            keepCancel(c.io, e);
            return null;
        },
    };
    const v = json.parse(c.arena, text) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    return Value.asObject(v);
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;

fn write(io: Io, a: Allocator, root: []const u8, name: []const u8, text: []const u8) !void {
    const path = try std.fs.path.join(a, &.{ root, name });
    try fs.makeDirs(io, std.fs.path.dirname(path).?, 0o700);
    try fs.writePrivate(io, path, text);
}

test "frontmatter values" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const f = try frontmatter(a, "---\nname: a\ndescription: >\n  folded\n  text\nother: \"q\\u0041\"\nx: 'it''s'\n---\n# Title\n");
    const want = [_]Field{
        .{ .key = "name", .value = "a" },
        .{ .key = "description", .value = "folded text" },
        .{ .key = "other", .value = "qA" },
        .{ .key = "x", .value = "it's" },
    };
    try testing.expectEqual(want.len, f.fields.len);
    for (want, f.fields) |w, g| {
        try testing.expectEqualStrings(w.key, g.key);
        try testing.expectEqualStrings(w.value, g.value);
    }
    try testing.expectEqualStrings("# Title\n", f.body);
    const none = try frontmatter(a, "no frontmatter");
    try testing.expectEqual(@as(usize, 0), none.fields.len);
    try testing.expectEqualStrings("no frontmatter", none.body);
}

test "entries" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const e = try entryOf(a, "---\nuser-invocable: false\n---\n## Does things\n");
    try testing.expectEqualStrings("Does things", e.description.?);
    try testing.expect(!e.invocable);
    const long = try std.mem.concat(a, u8, &.{ "---\nname: bad name\ndescription: ", &@as([300]u8, @splat('a')), "\n---\n" });
    const f = try entryOf(a, long);
    try testing.expectEqual(@as(?[]const u8, null), f.name);
    try testing.expectEqual(@as(usize, 200), try std.unicode.utf8CountCodepoints(f.description.?));
}

test "names are ordered by their UTF-16 code units" {
    try testing.expect(utf16Less("a", "b"));
    try testing.expect(utf16Less("a", "ab"));
    try testing.expect(utf16Less("\u{10000}", "\u{e000}"));
    try testing.expect(!utf16Less("\u{e000}", "\u{10000}"));
    try testing.expect(utf16Less("\u{3000}", "\u{10000}"));
}

test "skills of a session" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-skills-");
    defer t.deinit();
    const claude = try t.join(a, ".claude");
    const repo = try t.join(a, "repo");
    const cwd = try t.join(a, "repo/app");
    try fs.makeDirs(io, cwd, 0o700);
    try write(io, a, claude, "skills/review/SKILL.md", "---\nname: impl-review\ndescription: Reviews\n---\n");
    try write(io, a, claude, "skills/off/SKILL.md", "---\ndescription: Off\n---\n");
    try write(io, a, claude, "commands/deploy.md", "Deploys it\n");
    try write(io, a, claude, "commands/front/comp.md", "---\ndescription: Component\n---\n");
    try write(io, a, claude, "settings.json", "{\"skillOverrides\":{\"off\":\"off\"},\"enabledPlugins\":{\"p@m\":true}}");
    try write(io, a, repo, ".claude/skills/review/SKILL.md", "---\ndescription: Project review\n---\n");
    try write(io, a, cwd, ".claude/commands/local.md", "Local\n");
    const plugin = try t.join(a, "plugins/p");
    try write(io, a, plugin, ".claude-plugin/plugin.json", "{\"name\":\"pl\"}");
    try write(io, a, plugin, "skills/do/SKILL.md", "---\ndescription: Does\n---\n");
    try write(io, a, plugin, "commands/run.md", "Runs\n");
    try write(io, a, claude, "plugins/installed_plugins.json", try std.fmt.allocPrint(a, "{{\"plugins\":{{\"p@m\":[{{\"scope\":\"user\",\"installPath\":\"{s}\"}}]}}}}", .{plugin}));
    try write(io, a, t.path, ".claude.json", "{\"oauthAccount\":{\"organizationUuid\":\"o\",\"accountUuid\":\"a\"}}");
    try write(io, a, claude, "skills/synced/o_a/pdf/SKILL.md", "---\ndescription: PDF\n---\n");
    const got = try listSkills(a, io, .{
        .claude_dir = claude,
        .claude_json = try t.join(a, ".claude.json"),
        .cwd = cwd,
        .worktree = .{ .path = repo, .repo = repo, .branch = null },
    });
    const want = [_][2][]const u8{
        .{ "anthropic-skills:pdf", "PDF" },
        .{ "deploy", "Deploys it" },
        .{ "front:comp", "Component" },
        .{ "impl-review", "Reviews" },
        .{ "local", "Local" },
        .{ "pl:do", "Does" },
        .{ "pl:run", "Runs" },
        .{ "review", "Project review" },
    };
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g.name);
        try testing.expectEqualStrings(w[1], g.description.?);
    }
}

// agent-worktrees.test.ts:80
test "the plugin has the skills, and the menu of a session started with it lists them under its name" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    // The plugin of the repository, from zig/ (where the tests run) or from the repository's root.
    const plugin: []const u8 = if (fs.exists(io, "../claude-plugin/.claude-plugin/plugin.json")) "../claude-plugin" else "claude-plugin";
    const manifest = (try readJson(.{ .arena = a, .io = io }, try std.fs.path.join(a, &.{ plugin, ".claude-plugin/plugin.json" }))).?;
    try testing.expectEqualStrings("gasho", manifest.get("name").?.string);
    var t = try fs.TempDir.init(io, testing.allocator, "gasho-skills-");
    defer t.deinit();
    var places: SkillPlaces = .{
        .claude_dir = try t.join(a, "claude"),
        .claude_json = try t.join(a, "claude.json"),
        .cwd = t.path,
        .plugin_dirs = &.{plugin},
    };
    const got = try listSkills(a, io, places);
    const want = [_][]const u8{
        "gasho:launch-gasho-session",
        "gasho:manage-gasho-automations",
        "gasho:remove-gasho-worktree",
        "gasho:verify-in-chrome",
    };
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| try testing.expectEqualStrings(w, g.name);
    places.plugin_dirs = &.{};
    try testing.expectEqual(@as(usize, 0), (try listSkills(a, io, places)).len);
}
