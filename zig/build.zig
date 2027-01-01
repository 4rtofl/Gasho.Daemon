// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds gasho-daemon, gasho-terminal-host and gasho-plugin-host (see README.md). The Rust crates that Zig has no
// equivalent of are in shim/ (a static library, built by cargo with the lock file of shim/, without the network).

const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{ .default_target = defaultTarget(b) });
    // With a preferred mode, standardOptimizeOption gives it for every --release=…: keep fast and small as asked for.
    const preferred = b.standardOptimizeOption(.{ .preferred_optimize_mode = .safe });
    const optimize: std.builtin.Optimize = switch (b.graph.release_mode) {
        .fast => .fast,
        .small => .small,
        else => preferred,
    };
    const release = optimize != .debug;

    const embed = embedded(b);

    const shim = cargoBuild(b, release, target.result);

    const exes = [_]struct { name: []const u8, root: []const u8 }{
        .{ .name = "gasho-daemon", .root = "src/main.zig" },
        .{ .name = "gasho-terminal-host", .root = "src/terminal_host.zig" },
        .{ .name = "gasho-plugin-host", .root = "src/plugin_host.zig" },
    };
    const check = b.step("check", "compile without linking (also for another target, e.g. -Dtarget=aarch64-macos)");
    var host_exe: ?std.Build.LazyPath = null;
    var plugin_exe: ?std.Build.LazyPath = null;
    var daemon_exe: ?std.Build.LazyPath = null;
    for (exes) |e| {
        const mod = module(b, e.root, target, optimize, embed);
        mod.strip = release;
        const exe = b.addExecutable(.{ .name = e.name, .root_module = mod });
        mod.addObjectFile(shim.library);
        mod.linkSystemLibrary("unwind", .{});
        exe.step.dependOn(&shim.step.step);
        b.installArtifact(exe);
        if (std.mem.eql(u8, e.name, "gasho-daemon")) daemon_exe = exe.getEmittedBin();
        if (std.mem.eql(u8, e.name, "gasho-terminal-host")) host_exe = exe.getEmittedBin();
        if (std.mem.eql(u8, e.name, "gasho-plugin-host")) plugin_exe = exe.getEmittedBin();
        const object = b.addObject(.{ .name = e.name, .root_module = module(b, e.root, target, optimize, embed) });
        check.dependOn(&object.step);
    }

    const test_mod = module(b, "src/tests.zig", target, optimize, embed);
    test_mod.addObjectFile(shim.library);
    test_mod.linkSystemLibrary("unwind", .{});
    // The programs the tests run, unless GASHO_TEST_HOST or GASHO_TEST_PLUGIN_HOST name others (the Rust ones, to
    // compare the two).
    const paths = b.addOptions();
    paths.addOptionPath("terminal_host", host_exe.?);
    paths.addOptionPath("plugin_host", plugin_exe.?);
    paths.addOptionPath("daemon", daemon_exe.?);
    test_mod.addImport("test_paths", paths.createModule());
    const tests = b.addTest(.{ .root_module = test_mod, .filters = b.option([]const []const u8, "test-filter", "run only tests whose name contains this") orelse &.{} });
    tests.step.dependOn(&shim.step.step);
    const run_tests = b.addRunArtifact(tests);
    // The tests read the environment (the components of the plugins' tests, GASHO_TEST_HOST), which is not in the
    // cache's key: never take a result from the cache.
    run_tests.has_side_effects = true;
    b.step("test", "run the tests").dependOn(&run_tests.step);

    const protogen = b.addExecutable(.{
        .name = "protogen",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/protogen.zig"),
            .target = b.graph.host,
            .optimize = .debug,
        }),
    });
    const gen = b.addRunArtifact(protogen);
    gen.addArg(rootPath(b, "../protocol/schema/protocol.schema.json"));
    gen.addArg(rootPath(b, "src/proto/generated.zig"));
    gen.has_side_effects = true;
    b.step("protogen", "write src/proto/generated.zig from the schema").dependOn(&gen.step);
}

/// The CPU of the releases: x86-64-v3 (as the Rust release's .cargo/config is measured).
fn defaultTarget(b: *std.Build) std.Target.Query {
    if (b.graph.host.result.cpu.arch == .x86_64) {
        return .{ .cpu_model = .{ .explicit = &std.Target.x86.cpu.x86_64_v3 } };
    }
    return .{};
}

fn module(
    b: *std.Build,
    root: []const u8,
    target: std.Build.ResolvedTarget,
    optimize: std.builtin.OptimizeMode,
    embed: *std.Build.Module,
) *std.Build.Module {
    const m = b.createModule(.{
        .root_source_file = b.path(root),
        .target = target,
        .optimize = optimize,
        .link_libc = true,
    });
    m.addImport("embed", embed);
    return m;
}

const Shim = struct { step: *std.Build.Step.Run, library: std.Build.LazyPath };

fn cargoBuild(b: *std.Build, release: bool, target: std.Target) Shim {
    const home = b.graph.environ_map.get("HOME") orelse "";
    const cargo = b.option([]const u8, "cargo", "the cargo to build shim/ with") orelse
        b.fmt("{s}/.cargo/bin/cargo", .{home});
    const target_dir = b.option([]const u8, "cargo-target", "cargo's target folder (default $CARGO_TARGET_DIR, else shim/target)") orelse
        b.graph.environ_map.get("CARGO_TARGET_DIR") orelse rootPath(b, "shim/target");
    const run = b.addSystemCommand(&.{ cargo, "build", "--offline", "--locked", "--quiet", "-j3" });
    run.addArg("--manifest-path");
    run.addArg(rootPath(b, "shim/Cargo.toml"));
    run.addArgs(&.{ "--target-dir", target_dir });
    if (release) run.addArg("--release");
    if (target.cpu.arch == .x86_64) run.setEnvironmentVariable("RUSTFLAGS", "-Ctarget-cpu=x86-64-v3");
    // cargo decides what is stale.
    run.has_side_effects = true;
    const lib = b.fmt("{s}/{s}/libgasho_zig_shim.a", .{ target_dir, if (release) "release" else "debug" });
    return .{ .step = run, .library = .{ .cwd_relative = lib } };
}

/// A module "embed" with what the Rust build.rs embeds: the version of gasho-daemon (DAEMON_VERSION of daemon.rs, which
/// the release writes) and the scenarios and samples of the mock agents.
fn embedded(b: *std.Build) *std.Build.Module {
    const io = b.graph.io;
    const arena = b.graph.arena;
    const files = b.addWriteFiles();
    var out: std.ArrayList(u8) = .empty;

    const daemon_rs = std.Io.Dir.cwd().readFileAlloc(io, rootPath(b, "../daemon/src/daemon.rs"), arena, .unlimited) catch @panic("daemon.rs cannot be read");
    const marker = "pub const DAEMON_VERSION: &str = \"";
    const at = std.mem.indexOf(u8, daemon_rs, marker) orelse @panic("DAEMON_VERSION not found");
    const rest = daemon_rs[at + marker.len ..];
    const version = rest[0 .. std.mem.indexOfScalar(u8, rest, '"') orelse @panic("DAEMON_VERSION is not closed")];
    append(&out, arena, b.fmt("pub const daemon_version = \"{s}\";\n", .{version}));
    append(&out, arena, b.fmt("pub const cacert_pem = @embedFile(\"cacert.pem\");\n", .{}));
    _ = files.addCopyFile(b.path("vendor/cacert.pem"), "cacert.pem");
    // The browser's script that runs in every page (browser/page.rs's include_str!).
    append(&out, arena, "pub const page_js = @embedFile(\"page.js\");\n");
    _ = files.addCopyFile(.{ .cwd_relative = rootPath(b, "../daemon/src/browser/page.js") }, "page.js");

    append(&out, arena, "pub const File = struct { name: []const u8, data: []const u8 };\n");
    for ([_][2][]const u8{ .{ "scenarios", "mock_scenarios" }, .{ "samples", "mock_samples" } }) |folder| {
        const dir = rootPath(b, b.fmt("../daemon/src/mock_agents/{s}", .{folder[0]}));
        var d = std.Io.Dir.cwd().openDir(io, dir, .{ .iterate = true }) catch @panic("mock_agents folder cannot be read");
        defer d.close(io);
        var names: std.ArrayList([]const u8) = .empty;
        var it = d.iterate();
        while (it.next(io) catch @panic("cannot list")) |entry| {
            if (entry.kind == .file) names.append(arena, arena.dupe(u8, entry.name) catch @panic("OOM")) catch @panic("OOM");
        }
        std.mem.sort([]const u8, names.items, {}, struct {
            fn lessThan(_: void, a: []const u8, c: []const u8) bool {
                return std.mem.lessThan(u8, a, c);
            }
        }.lessThan);
        append(&out, arena, b.fmt("pub const {s} = [_]File{{\n", .{folder[1]}));
        for (names.items) |n| {
            const sub = b.fmt("{s}/{s}", .{ folder[0], n });
            _ = files.addCopyFile(.{ .cwd_relative = b.fmt("{s}/{s}", .{ dir, n }) }, sub);
            append(&out, arena, b.fmt("    .{{ .name = \"{s}\", .data = @embedFile(\"{s}\") }},\n", .{ n, sub }));
        }
        append(&out, arena, "};\n");
    }
    // The mocks' image, and for their tests what their answers were (mock_agents/scenario.rs).
    append(&out, arena, "pub const mock_image = @embedFile(\"mock-image.png\");\n");
    _ = files.addCopyFile(.{ .cwd_relative = rootPath(b, "../daemon/src/mock_agents/mock-image.png") }, "mock-image.png");
    append(&out, arena, "pub const mock_replies_json = @embedFile(\"mock-replies.json\");\n");
    _ = files.addCopyFile(.{ .cwd_relative = rootPath(b, "../daemon/src/mock_agents/testdata/replies.json") }, "mock-replies.json");
    // The texts g2_guide ends with (g2/guide.rs's EXAMPLES).
    append(&out, arena, "pub const g2_examples = [_][]const u8{\n");
    for ([_][]const u8{ "choose.g2", "sun.g2", "seq.g2" }) |n| {
        _ = files.addCopyFile(.{ .cwd_relative = rootPath(b, b.fmt("../g2rusl/fixtures/good/{s}", .{n})) }, b.fmt("g2/{s}", .{n}));
        append(&out, arena, b.fmt("    @embedFile(\"g2/{s}\"),\n", .{n}));
    }
    append(&out, arena, "};\n");
    const root = files.add("embed.zig", out.items);
    return b.createModule(.{ .root_source_file = root });
}

fn append(out: *std.ArrayList(u8), arena: std.mem.Allocator, s: []const u8) void {
    out.appendSlice(arena, s) catch @panic("OOM");
}

/// The path of `sub` under this folder.
fn rootPath(b: *std.Build, sub: []const u8) []const u8 {
    const joined = b.root.resolvePosix(b.graph.arena, sub) catch @panic("OOM");
    return joined.toString(b.graph.arena) catch @panic("OOM");
}
