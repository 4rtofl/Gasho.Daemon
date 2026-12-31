// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gh_args/tests.rs.

const std = @import("std");
const testing = std.testing;
const gh = @import("../gh_args.zig");
const table = @import("table.zig");

const Kind = gh.Kind;
const File = gh.File;

const Case = struct {
    arena: std.heap.ArenaAllocator,

    fn init() Case {
        return .{ .arena = .init(testing.allocator) };
    }

    fn deinit(c: *Case) void {
        c.arena.deinit();
    }

    fn print(c: *Case, comptime fmt: []const u8, values: anytype) []const u8 {
        return std.fmt.allocPrint(c.arena.allocator(), fmt, values) catch @panic("OOM");
    }

    fn join(c: *Case, a: []const []const u8, b: []const []const u8) []const []const u8 {
        return std.mem.concat(c.arena.allocator(), []const u8, &.{ a, b }) catch @panic("OOM");
    }

    /// Allowed with exactly these files.
    fn ok(c: *Case, kind: Kind, a: []const []const u8, files: []const File) !void {
        var why: []const u8 = "";
        const got = gh.check(c.arena.allocator(), kind, a, &why) catch |e| {
            std.debug.print("{t} refuses {f}: {s}\n", .{ kind, fmtArgs(a), why });
            return e;
        };
        try testing.expectEqualSlices(File, files, got);
    }

    /// Why it is refused.
    fn whyOf(c: *Case, kind: Kind, a: []const []const u8) ![]const u8 {
        var said: []const u8 = "";
        if (gh.check(c.arena.allocator(), kind, a, &said)) |_| {
            std.debug.print("{t} allows {f}\n", .{ kind, fmtArgs(a) });
            return error.Allowed;
        } else |e| switch (e) {
            error.Refused => return said,
            error.OutOfMemory => return e,
        }
    }

    fn read(c: *Case, a: []const []const u8) !void {
        _ = try c.whyOf(.read, a);
    }

    fn write(c: *Case, a: []const []const u8) !void {
        _ = try c.whyOf(.write, a);
    }

    fn says(c: *Case, kind: Kind, a: []const []const u8, part: []const u8) !void {
        const said = try c.whyOf(kind, a);
        if (std.mem.indexOf(u8, said, part) == null) {
            std.debug.print("{f}: {s} does not say {s}\n", .{ fmtArgs(a), said, part });
            return error.OtherReason;
        }
    }
};

fn fmtArgs(a: []const []const u8) std.fmt.Alt([]const []const u8, formatArgs) {
    return .{ .data = a };
}

fn formatArgs(a: []const []const u8, w: *std.Io.Writer) std.Io.Writer.Error!void {
    for (a) |x| try w.print("\"{s}\" ", .{x});
}

const none: []const File = &.{};
const repo = [_][]const u8{ "--repo", "o/r" };

test "what the plugins give gh is allowed" {
    var c = Case.init();
    defer c.deinit();
    const a = c.arena.allocator();
    for (table.read) |row| try c.ok(.read, row.args, none);
    for (table.write) |row| {
        var why: []const u8 = "";
        const files = gh.check(a, .write, row.args, &why) catch |e| {
            std.debug.print("{s}: {s}\n", .{ row.from, why });
            return e;
        };
        var named: usize = 0;
        for (row.args) |x| {
            if (std.mem.indexOf(u8, x, "DATA_DIR") != null) named += 1;
        }
        try testing.expectEqual(named, files.len);
        for (files) |f| try testing.expectEqualStrings("DATA_DIR/body.md", row.args[f.index][f.start..]);
    }
    try testing.expect(table.read.len > 60 and table.write.len > 40);
}

test "what changes github is refused in read" {
    var c = Case.init();
    defer c.deinit();
    for (table.write) |row| try c.read(row.args);
    try c.says(.read, &.{ "issue", "close", "1", "--repo", "o/r" }, "github.write");
    try c.says(.write, &.{ "issue", "view", "1", "--repo", "o/r" }, "github.read");
    for ([_][]const []const u8{
        // A field alone makes a POST of it.
        &.{ "api", "repos/o/r/labels", "-f", "name=x" },
        &.{ "api", "repos/o/r/labels", "-fname=x" },
        &.{ "api", "repos/o/r/labels", "-F", "name=x" },
        &.{ "api", "repos/o/r/labels", "--field=name=x" },
        &.{ "api", "repos/o/r/labels", "--raw-field", "name=x" },
        &.{ "api", "-X", "POST", "repos/o/r/labels" },
        &.{ "api", "-XPOST", "repos/o/r/labels" },
        &.{ "api", "-X=POST", "repos/o/r/labels" },
        &.{ "api", "--method", "DELETE", "repos/o/r" },
        &.{ "api", "--method=PATCH", "repos/o/r" },
        &.{ "api", "--input", "x.json", "repos/o/r/labels" },
        &.{ "api", "--input=-", "repos/o/r/labels" },
        &.{ "api", "/graphql" },
        &.{ "api", "%67raphql" },
    }) |a| try c.read(a);
}

test "what is not listed is refused" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const []const u8{
        &.{""},
        &.{},
        &.{"pr"},
        &.{ "auth", "token", "--hostname", "github.com" },
        &.{ "auth", "status" },
        &.{ "alias", "set", "x", "y" },
        &.{ "extension", "install", "o/gh-x" },
        &.{ "config", "get", "git_protocol" },
        &.{ "secret", "list" },
        &.{ "repo", "delete", "o/r" },
        &.{ "repo", "clone", "o/r" },
        &.{ "pr", "checkout", "1" },
        &.{ "pr", "diff", "1" },
        &.{ "run", "download", "1" },
        &.{ "workflow", "run", "x" },
        &.{ "gist", "list" },
        &.{ "my-alias", "1" },
        // An alias of gh's own, another case, and flags before the subcommand.
        &.{ "pr", "ls" },
        &.{ "PR", "list" },
        &.{ "--repo", "o/r", "pr", "list" },
        &.{ "pr", "--repo", "o/r", "list" },
        &.{ "-R", "o/r", "issue", "close", "1" },
        &.{ "--", "pr", "list" },
        &.{"pr list"},
        &.{"api"},
        &.{ "--hostname=x", "api", "user" },
    }) |a| {
        try c.read(a);
        try c.write(a);
    }
    for ([_][]const []const u8{
        &.{"--web"},
        &.{"-w"},
        &.{"-dw"},
        &.{ "-wR", "o/r" },
        &.{ "--template", "{{.}}" },
        &.{"--template={{.}}"},
        &.{ "-t", "{{.}}" },
        &.{"-t{{.}}"},
        &.{ "--hostname", "x" },
        &.{"--help"},
        &.{"-h"},
        &.{ "--rep", "o/r" },
        &.{ "--Repo", "o/r" },
        &.{ "---repo", "o/r" },
        &.{"--=x"},
        &.{"-é"},
        &.{ "--", "x" },
        &.{"--"},
        &.{"-"},
        &.{"x"},
        &.{"a\x00b"},
        &.{"--limit"},
        &.{ "--limit", "x" },
        &.{"--limit=-1"},
        &.{"--draft=maybe"},
        &.{ "--json", "number;x" },
        &.{"--json="},
    }) |more| try c.read(c.join(&(.{ "pr", "list" } ++ repo), more));
    for ([_][]const []const u8{
        &.{ "issue", "view", "1", "--web" },
        &.{ "issue", "view", "1", "-cw" },
        &.{ "pr", "checks", "1", "--watch" },
        &.{ "run", "view", "1", "--web" },
    }) |a| try c.read(c.join(a, &repo));
    for ([_][]const []const u8{
        &.{ "pr", "merge", "1", "--squash", "--admin" },
        &.{ "pr", "comment", "1", "--web" },
        &.{ "issue", "comment", "1", "--editor" },
        &.{ "issue", "comment", "1", "-e" },
        &.{ "issue", "delete", "1", "--yes" },
        &.{ "pr", "create", "--fill" },
        &.{ "pr", "review", "1", "--approve" },
    }) |a| try c.write(c.join(a, &repo));
    for ([_][]const []const u8{
        &.{ "api", "user", "--paginate" },
        &.{ "api", "user", "--include" },
        &.{ "api", "user", "-i" },
        &.{ "api", "user", "--verbose" },
        &.{ "api", "user", "--cache", "1h" },
        &.{ "api", "user", "-H", "Accept: x" },
        &.{ "api", "user", "--header=Authorization: x" },
        &.{ "api", "user", "--preview", "x" },
        &.{ "api", "user", "--silent" },
        &.{ "api", "user", "emails" },
    }) |a| try c.read(a);
    try testing.expectEqualStrings(
        "このプラグインは、gh の「pr list」をこの引数では使えません。オプション「--web」は使えません（使えるのは、" ++
            "Gasho.Daemon の docs/wasm-plugins.md にあるものだけです）。",
        try c.whyOf(.read, &.{ "pr", "list", "--repo", "o/r", "--web" }),
    );
}

test "flags are read as gh reads them" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const []const u8{
        &.{ "pr", "list", "-R", "o/r", "-L", "5", "-s", "all" },
        &.{ "pr", "list", "-Ro/r", "-L5", "-s=all" },
        &.{ "pr", "list", "-R=o/r", "-dL5" },
        &.{ "pr", "list", "--draft=false", "--repo=github.com/o/r" },
        &.{ "pr", "list", "--repo", "o/r", "--search", "--web" },
        &.{ "pr", "list", "--repo", "o/r", "-S--web" },
        &.{ "pr", "view", "--repo", "o/r", "1", "-c" },
        &.{ "run", "list", "-R", "o/r", "-w", "ci.yml" },
        &.{ "api", "user", "-q", ".login" },
        &.{ "api", "repos/o/r/labels", "--jq", ".[].environments" },
        &.{ "api", "/repos/o/r/compare/main...o:feat" },
    }) |a| try c.ok(.read, a, none);
    // The value of --search here is "--repo": o/r is an argument of its own, and there is no --repo.
    try c.read(&.{ "pr", "list", "--search", "--repo", "o/r" });
    try c.read(&.{ "pr", "list", "--repo", "o/r", "--search" });
    try c.ok(.write, &.{ "pr", "edit", "1", "-Ro/r", "-F/d/a", "-t", "t" }, &.{.{ .index = 4, .start = 2 }});
    try c.ok(.write, &.{ "pr", "edit", "1", "-Ro/r", "-F=/d/a" }, &.{.{ .index = 4, .start = 3 }});
    try c.ok(.write, &.{ "pr", "edit", "1", "-Ro/r", "--body-file", "/d/a" }, &.{.{ .index = 5, .start = 0 }});
    try c.ok(.write, &.{ "api", "-XPOST", "repos/o/r/labels", "-Fdescription=@/d/a", "-flabels[]=x", "-fa[b][]=y" }, &.{.{ .index = 3, .start = 15 }});
}

test "another host is refused" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const u8{
        "example.com/o/r",
        "https://github.com/o/r",
        "https://example.com/o/r",
        "git@example.com:o/r",
        "github.com/github.com/o/r",
        "GITHUB.example/o/r",
        "o",
        "o/",
        "/r",
        "o/..",
        "o/r/",
        "",
        "{owner}/{repo}",
    }) |r| {
        try c.says(.read, &.{ "pr", "list", "--repo", r }, "github.com");
        try c.read(&.{ "pr", "list", c.print("-R{s}", .{r}) });
        try c.read(&.{ "pr", "list", "--repo", "o/r", c.print("--repo={s}", .{r}) });
        try c.write(&.{ "issue", "transfer", "1", r, "--repo", "o/r" });
        try c.write(&.{ "pr", "ready", "1", "-R", r });
    }
    // Without --repo, gh asks git in the folder gasho-daemon runs in.
    try c.says(.read, &.{ "pr", "list" }, "--repo");
    for ([_][]const u8{ "https://example.com/o/r/pull/1", "#1", "feat/x", "", "1 ", "-1" }) |n| {
        try c.read(&.{ "pr", "view", n, "--repo", "o/r" });
        try c.read(&.{ "run", "view", n, "--repo", "o/r" });
        try c.write(&.{ "pr", "close", n, "--repo", "o/r" });
    }
    try c.read(&.{ "pr", "view", "--repo", "o/r" });
    try c.write(&.{ "issue", "close", "1", "2", "--repo", "o/r" });
    try c.read(&.{ "repo", "list", "example.com/o" });
    try c.read(&.{ "repo", "list" });
    for ([_][]const u8{
        "https://example.com/x",
        "https://api.github.com/user",
        "http://localhost/x",
        "//example.com/x",
        "",
        "/",
        "repos//r",
        "repos/o/r/../../../graphql",
        "repos/o/r/%2e%2E/x",
        "./user",
        "repos/{owner}/{repo}",
        "repos/:owner/:repo/pulls",
        "repos/o/r/branches/:branch",
        "repos/o/r issues",
        "repos/o/r#x",
        "repos\\o\\r",
        "repos/o/é",
    }) |path| {
        try c.read(&.{ "api", path });
        try c.write(&.{ "api", "--method", "POST", path });
    }
    try c.read(&.{ "api", "--hostname", "example.com", "user" });
    try c.read(&.{ "api", "--hostname=github.com", "user" });
    try c.write(&.{ "api", "--method", "POST", "--hostname=example.com", "user/repos" });
}

test "files stdin and the environment are refused" {
    var c = Case.init();
    defer c.deinit();
    const query = "query=query($x: String) { viewer { login } }";
    for ([_][]const u8{ "x=@/etc/passwd", "x=@-", "x=@", "x={owner}", "x=:branch" }) |value| {
        try c.read(&.{ "api", "graphql", "-f", query, "-F", value });
    }
    try c.read(&.{ "api", "graphql", "-F", "query=@query.graphql" });
    try c.write(&.{ "api", "graphql", "-F", "query=@query.graphql" });
    try c.write(&.{ "api", "graphql", "-F", "query=query { viewer { login } }" });
    try c.write(&.{ "api", "--method", "POST", "--input", "x", "repos/o/r/labels" });
    try c.write(&.{ "api", "--method", "POST", "repos/o/r/labels", "-F", "x={branch}" });
    for ([_][]const u8{
        "env",
        "env.HOME",
        "$ENV",
        "$ENV.PATH",
        ".[] | env",
        "\"\\(env)\"",
        "$ENV|keys",
        "import \"x\" as x; .",
        "include \"x\"; .",
    }) |program| {
        try c.says(.read, &.{ "api", "user", "--jq", program }, "--jq");
        try c.read(&.{ "api", "user", c.print("-q{s}", .{program}) });
        try c.read(&.{ "pr", "list", "--repo", "o/r", "--json", "number", c.print("--jq={s}", .{program}) });
        try c.write(&.{ "api", "--method", "POST", "repos/o/r/labels", "--jq", program });
    }
    for ([_][]const u8{ "user", "repos/o/r" }) |path| {
        try c.read(&.{ "api", path, "--template", "{{.}}" });
        try c.write(&.{ "api", "--method", "POST", path, "-t", "{{.}}" });
    }
}

test "a write of the api names its method and plain fields" {
    var c = Case.init();
    defer c.deinit();
    try c.says(.write, &.{ "api", "repos/o/r/labels", "-f", "name=x" }, "--method");
    for ([_][]const u8{ "GET", "HEAD", "post", "", "POST x" }) |method| {
        try c.write(&.{ "api", "--method", method, "repos/o/r/labels" });
    }
    for ([_][]const u8{ "name", "=x", "a b=x", "a[=x", "a]=x", "[a]=x", "a[b]c=x", "a[[b]]=x" }) |field| {
        try c.write(&.{ "api", "--method", "POST", "repos/o/r/labels", "-f", field });
    }
}

test "a graphql document is read for its operations" {
    var c = Case.init();
    defer c.deinit();
    const ask = struct {
        fn args(case: *Case, query: []const u8) []const []const u8 {
            return case.join(&.{ "api", "graphql", "-f" }, &.{case.print("query={s}", .{query})});
        }
    }.args;
    for ([_][]const u8{
        "{ viewer { login } }",
        "query { viewer { login } }",
        "query A($a: [Int!]! = [1, -2.5e3], $b: In = {k: \"}\"}) @d(x: {y: 1}) { a }",
        "query { a(b: \"\\\"} query { x }\") }",
        "query { ...f } fragment f on Mutation @d { a { x } }",
        "query A { a }, query B { b }",
        "query {\r\n\ta # é }\r\n}",
    }) |query| {
        try c.ok(.read, ask(&c, query), none);
        try c.ok(.write, ask(&c, query), none);
    }
    for ([_][]const u8{
        "mutation { x }",
        "mutation M($a: ID!) { x(a: $a) }",
        "  ,\n mutation{x}",
        "# query\nmutation { x }",
        "query A { a } mutation B { x }",
        "{ a } mutation { x }",
        "query A { a(b: \"\\\\\") } mutation B { x } # \")",
        "fragment f on T { a } mutation { x }",
        // The word alone is refused in github.read, wherever this reads it: GitHub may read the document otherwise.
        "# mutation { x }\nquery { a }",
        "query { a(b: \"mutation { x }\") }",
        "query mutation { mutation }",
    }) |query| {
        try c.says(.read, ask(&c, query), "github.write");
        try c.ok(.write, ask(&c, query), none);
    }
    for ([_][]const u8{ "# subscription\nquery { a }", "query { a(b: \"subscription\") }" }) |query| {
        try c.read(ask(&c, query));
    }
    for ([_][]const u8{
        "subscription { x }",
        "query A { a } subscription B { x }",
        "",
        " ",
        "# query { a }",
        "query",
        "query A",
        "query A B { a }",
        "query { a",
        "query { a } }",
        "query { a ) }",
        "query ($a: Int { a } mutation { x }",
        "query { a(b: \"x) }",
        "query { a(b: \"x\n\") }",
        "query { a(b: \"x\\\n\") }",
        // Where a block string ends is not said the same everywhere: none is taken.
        "query { a(b: \"\"\"x\"\"\") }",
        "query { a(b: \"\"\"x) }",
        "\"\"\"x\"\"\" query { a }",
        "query { a } # \"\"\"",
        "query A { a(b: \"\"\"\\\\\"\"\") } mutation B { x } # \"\"\") }",
        "query A { a(b: \"\"\"x\"\"\"\") } mutation B { x } # \") }",
        "query { a } # x\rmutation { x }",
        "\rquery { a }",
        "\u{feff}query { a }",
        "query { a } x",
        "query { a } \"x\"",
        "QUERY { a }",
        "fragment f on T { a }",
        "fragment on on T { a }",
        "query @ { a }",
        "query { a } extend type T { a: Int }",
        "query { a .. b }",
        "query { a % b }",
        "@file",
    }) |query| {
        try c.read(ask(&c, query));
        try c.write(ask(&c, query));
    }
    var why: []const u8 = "";
    const got = try gh.graphql.operations(c.arena.allocator(), "query A { a } mutation B { b } subscription C { c } { d }", &why);
    try testing.expectEqualSlices(gh.graphql.Operation, &.{ .query, .mutation, .subscription, .query }, got);
}

test "a graphql request has one query and plain variables" {
    var c = Case.init();
    defer c.deinit();
    const query = "query=query($a: String) { viewer { login } }";
    try c.ok(.read, &.{ "api", "graphql", "-f", query, "-f", "a=@x {owner}", "-F", "n=1", "-f", "operationName=A" }, none);
    for ([_][]const []const u8{
        &.{ "-f", "a=1" },
        &.{},
        &.{ "-f", query, "-f", "query=mutation { x }" },
        &.{ "-f", query, "-f", "query[]=mutation { x }" },
        &.{ "-f", query, "-f", "query[a]=x" },
        &.{ "-f", query, "-f", "a=1", "-F", "a=2" },
        &.{ "-f", query, "-f", "a" },
        &.{ "-f", query, "--method", "GET" },
        &.{ "-f", query, "--method", "POST" },
        &.{ "-f", query, "graphql" },
        &.{ "-f", " query=query { a }" },
    }) |more| {
        try c.read(c.join(&.{ "api", "graphql" }, more));
        try c.write(c.join(&.{ "api", "graphql" }, more));
    }
}

test "a mutation behind a string that ends elsewhere is refused" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const u8{ "mutation", "subscription", "query" }) |keyword| {
        const query = c.print("query=query A {{ __type(name: \"\"\"\\\"\"\"\"\") {{ name }} }} {s} M {{ x }} #\"\"\") {{ name }} }}", .{keyword});
        for ([_][]const []const u8{ &.{}, &.{ "-f", "operationName=M" } }) |more| {
            const a = c.join(&.{ "api", "graphql", "-f", query }, more);
            try c.read(a);
            try c.write(a);
        }
    }
}

test "credentials of graphql are refused" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const u8{ "tempCloneToken", "recoveryCodes" }) |field| {
        for ([_][]const u8{
            c.print("query=query {{ repository(owner: \"o\", name: \"r\") {{ {s} }} }}", .{field}),
            c.print("query=query {{ a: b {{ x: {s} }} }}", .{field}),
            c.print("query=mutation {{ x {{ {s} }} }}", .{field}),
        }) |query| {
            try c.read(&.{ "api", "graphql", "-f", query });
            try c.says(.write, &.{ "api", "graphql", "-f", query }, field);
        }
    }
}

test "only the listed paths of the api are allowed" {
    var c = Case.init();
    defer c.deinit();
    for ([_][]const u8{
        "user",
        "/user",
        "rate_limit",
        "user/packages?package_type=npm",
        "orgs/o/packages",
        "users/o/packages/npm/%40o%2Fpkg/versions",
        "repos/o/r/assignees",
        "repos/o/r/branches/feat%2Fx",
        "repos/o/r/commits?sha=x",
        "repos/o/r/compare/main...o:feat%2Fx",
        "repos/o/r/issues/1/comments",
        "repos/o/r/labels",
        "repos/o/r/milestones",
        "repos/o/r/pulls/1/files",
        "repos/o/r/actions/runs/1/jobs",
        "repos/o/r/actions/jobs/1/logs",
        "repos/o/r/actions/workflows",
        "%72epos/o/r/%69ssues",
    }) |path| try c.ok(.read, &.{ "api", path }, none);
    for ([_][]const u8{
        "repos/o/r",
        "repos/o/r?x=issues",
        "repos/o",
        "repos",
        "repos/o/r/hooks",
        "repos/o/r/keys",
        "repos/o/r/actions",
        "repos/o/r/actions/variables",
        "repos/o/r/actions/secrets",
        "repos/o/r/actions/runners",
        "repos/o/r/secret-scanning/alerts",
        "repos/o/r/environments",
        "repos/o/r/contents/x",
        "repos/o/r/Issues",
        "repos/o/r/issues2",
        "repositories/1",
        "user/keys",
        "user/emails",
        "user/repos",
        "users/o",
        "orgs/o",
        "orgs/o/hooks",
        "orgs//packages",
        "orgs/o%2Fx/packages",
        "rate_limit/x",
        "notifications",
        "gists",
        "applications/x/token",
        // What is encoded counts as what it is.
        "repos%2Fo/r/issues",
        "repos/o%2Fr/issues",
        "repos/o/r%2Fhooks/issues",
        "repos/o/r/issues%2F..%2Fhooks",
        "repos/o/r/issues/..%2Fhooks",
        "repos/o/r/issues/x%2F..%2F..%2Fhooks",
        "repos/o/r/issues/%2E%2E/hooks",
        "repos/o/r/issues/x%2F%2Fy",
        "repos/o/r/issues/%252E%252E/hooks",
        "repos/o/r/issues/%5C..%5Chooks",
        "repos/o/r/issues/%00",
        "repos/o/r/issues/%zz",
    }) |path| try c.says(.read, &.{ "api", path }, "path");
    for ([_][]const u8{
        "repos/o/r/issues/1",
        "repos/o/r/labels",
        "repos/o/r/milestones/1",
        "repos/o/r/pulls/1/requested_reviewers",
    }) |path| try c.ok(.write, &.{ "api", "--method", "POST", path }, none);
    for ([_][]const u8{
        "repos/o/r",
        "repos/o/r/keys",
        "repos/o/r/hooks",
        "repos/o/r/collaborators/x",
        "repos/o/r/actions/runners/registration-token",
        "repos/o/r/actions/runs/1",
        "repos/o/r/branches/main/protection",
        "repos/o/r/assignees",
        "repos/o/r/git/refs",
        "repos/o/r/merges",
        "user",
        "user/repos",
        "user/packages/npm/x",
        "orgs/o/packages/npm/x",
        "orgs/o/repos",
    }) |path| {
        for ([_][]const u8{ "POST", "PATCH", "PUT", "DELETE" }) |method| {
            try c.says(.write, &.{ "api", "--method", method, path }, "path");
        }
    }
}

test "a write names the repository it changes" {
    var c = Case.init();
    defer c.deinit();
    const a = c.arena.allocator();
    var why: []const u8 = "";
    for ([_][]const []const u8{
        &.{ "issue", "pin", "1", "--repo", "O/r" },
        &.{ "issue", "pin", "1", "-Ro/R" },
        &.{ "issue", "pin", "1", "--repo=github.com/o/r" },
        &.{ "issue", "transfer", "1", "o/other", "--repo", "o/r" },
        &.{ "api", "--method", "POST", "repos/o/r/labels" },
        &.{ "api", "--method", "POST", "/repos/%6F/R/labels" },
        // GraphQL names what it changes by an ID.
        &.{ "api", "graphql", "-f", "query=mutation { x }" },
    }) |args| {
        try c.ok(.write, args, none);
        try gh.sameRepository(a, args, "o/r", &why);
        try gh.sameRepository(a, args, "O/R", &why);
    }
    for ([_][]const []const u8{
        &.{ "issue", "pin", "1", "--repo", "o/other" },
        // gh takes the last one.
        &.{ "issue", "pin", "1", "--repo", "o/r", "--repo", "o/other" },
        &.{ "issue", "pin", "1", "--repo", "o/other", "-R", "o/r" },
        &.{ "issue", "transfer", "1", "o/r", "--repo", "o/other" },
        &.{ "api", "--method", "POST", "repos/o/other/labels" },
        &.{ "api", "--method", "POST", "repos/other/r/labels", "-f", "name=repos/o/r" },
    }) |args| {
        try c.ok(.write, args, none);
        try testing.expectError(error.Refused, gh.sameRepository(a, args, "o/r", &why));
        try testing.expect(std.mem.indexOf(u8, why, "options.repo") != null);
    }
    for ([_][]const u8{ "", "r", "o/r/x" }) |r| {
        try testing.expectError(error.Refused, gh.sameRepository(a, &.{ "issue", "pin", "1", "--repo", "o/r" }, r, &why));
    }
}
