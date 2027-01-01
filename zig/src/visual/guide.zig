// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What g2_guide says (g2/guide.rs): how G2RUSL is written. The parts, their attributes, the functions, what `live`
//! gives and the limits are read from G2RUSL's tables, and the figures' shapes from visual_guide's, so that the guide
//! says what g2_check takes; the rest is prose (the prototype's guide of 4rtofl/Gasho.Daemon#409).

const std = @import("std");
const Allocator = std.mem.Allocator;
const g = @import("g2rusl/root.zig");
const limits = g.limits;
const catalog = g.catalog;
const Part = catalog.Part;
const Attribute = catalog.Attribute;
const Group = catalog.Group;
const visuals = @import("visuals.zig");

const E = Allocator.Error;

/// The texts it ends with: G2RUSL's own fixtures, so that they stay ones that pass (build.zig's "embed").
pub const EXAMPLES = @import("embed").g2_examples;

const DECLARATIONS =
    \\# G2RUSL の書き方
    \\
    \\返答に置く、動くカードの言葉。JSX に似せてあるが、JavaScript ではない。
    \\1 つの文は「宣言」のあとに「部品 1 つ（ふつうは Card）」。書いたら g2_check に通し、返った札の行だけを返答に置く。
    \\
    \\## 宣言
    \\- data 名前 = 値      変わらない値（数・文字列・true/false・並び [ ]・{ }）
    \\- state 名前 = 値     利用者の操作で変わる値。初めの値を書く
    \\- let 名前 = 式       計算した値。操作のたびに計算し直す
    \\- live 名前 = 元      いまの値を Gasho が入れる。元は次の 4 つ。読めるまでは、どの項目も空
    \\
;

const EXPRESSIONS =
    \\
    \\## 式
    \\属性は 名前={式} か 名前="文字列"、文の中は {式} と書く（<Text>合わせて {count(slow)} 本です。</Text>）。中身は開きと閉じのタグの間に書き、無ければ /> で終える。true を渡す属性は、名前だけでよい。
    \\くり返しと分かれ目：<Each of={並び} as="p">…</Each>、<If test={条件}>…</If>。Each の中では p_index が 0 からの番号になる。
    \\文に入れた数（{式} でも `${ }` でも、Send の text でも）は、読みやすく丸めて桁区切りを付ける（1234567 は 1,234,567、3.14159 は 3.14）。ID・ポート番号・細かい桁の要る値は、文字列の state で受ける（state port = "8080" と <Field bind={port} label="ポート" kind="text" />）。変わらない値なら、文字列の data にする。
    \\+ - * / %、== != < > <= >=、&& || !、条件 ? 値 : 値、`文 ${式}`。
    \\{ } の値は 値.項目 か 値["項目"] で引く。並び[番号] で 1 つ引ける。並び.項目 で、その項目だけの並びになる（jobs.minutes）。並び.filter(x => 条件) と 並び.map((x, i) => 値) が使える。i は 0 からの番号。{ } を返すときは ({ … }) と囲む。
    \\自分の関数：let 名前 = (x, y) => 式。同じ式や色の決まりを何度も書くときに使う。部品も返せる（let gear = (x, n) => <Group x={x}>…</Group>。使う所には {gear(100, 12)}）。自分を呼ぶことはできない。
    \\くり返しの計算：range(0, 回数).scan(初めの値, (前, i) => 次の値)。初めの値から順に、途中の値が全部入った並びが返る。
    \\0 で割る・空の並びの平均・無い項目は「無い値」になり、画面には「—」と出る。無い値・false・0・空の文字列・空の並びは、条件で成り立たない。
    \\代入・ほかの関数・イベント（onClick など）・className は書けない。
    \\
;

const FUNCTIONS_ABOUT =
    \\- round の 2 つめは小数の桁。clamp は（値, 下, 上）。join の 2 つめは区切り。mix は 2 つの値の間を 0〜1 で取る。range は（始め, 終わりの手前, 刻み）。sin・cos は度
    \\- 形（format）："percent"|"currency"|"duration"（秒で渡す）か { style, digits, unit, currency }。percent は 42 を 42% と書く
    \\
;

const RULES =
    \\- 使うのは、利用者が動かす・選ぶ・印を付けると早く済むときか、形・位置・動き・仕組みを見せると分かるときだけ。1 文で足りるなら使わない。1 つの返答に 1 枚
    \\- Choice は 2〜5 個（Each と If で描いたあとの数）。多ければ Select。主の Send は 1 つ
    \\- 送ると実装・修正・削除・マージなどの作業が始まる Send には starts を付ける（引いて送る形になる。1 枚に 1 つ）。選んで答えるだけ、結果を伝えるだけの Send には付けない
    \\- 値をつないだ部品は、計算に使うか、Send の text に入れて会話に返す（どちらも無いと誤りになる）。Send は押すとその文を利用者の発言として送る。ほかのことはできない
    \\- Send の text に「!」か「/」で始まる文は送れない（誤りになる）。シェルのコマンドや、/clear・/model などのコマンドとして流れるため。/home/… のような道で始まる文は送れる。利用者が書く値で始めるときも、前に言葉を付ける
    \\- Send の text には「@」で始まる言葉（@src/main.rs）も、どこにも書けない（誤りになる）。エージェントがファイルを読み込むため。「@」を付けずに書く
    \\- 選んだものは、色だけでなく太さや Tag でも分かるようにする。絵の名前と読み取ってほしいことを label に書く
    \\- 確かめていない初めの値には assumed を付ける。計算の式と丸めは <Text style="small"> に書く
    \\- 数は、コマンドやファイルで確かめた値だけを使い、出どころを source に書く。数が 3 つ以下なら図にしない
    \\- 結論は、カードの外（返答の文）に先に書く
    \\
;

const About = struct { title: []const u8, notes: []const u8 };

/// What is said of the parts of a heading, besides their lines.
fn about(group: Group) About {
    return switch (group) {
        .show => .{ .title = "見せる", .notes = "- theme は、絵・立体・音・Plot のあるカードの地の色。地は ink #0a0a0a、ocean #0b5fd9、rose #f1dcdb、violet #7a35e8、forest #12382b、amber #f7d58a、paper #f7f5f0。省くと ink\n- Link は https だけ\n" },
        .act => .{ .title = "する（bind で state につなぐ）", .notes = "- Send の text は送る文、中身はボタンの名前。Option の label を省くと value が名前になる。重さなどは badge と tone で付ける\n- Choice には「その他」（自分で書く）を Gasho が足す。選んだ値で分けるときは、どの選択肢でもない値の場合も書く\n- 一歩ずつ進めるものは Step（前へ・次へ）、続けて変わる量は Slider、少ない選択肢は Segment\n- つなぐ state には値が要る（null は誤り。選んでいない状態は \"\"、Checklist は [ ]）。初めの値は、選択肢か範囲の中にする\n- 同じ state につなげる入力は 1 つ（くり返しで 2 つ出しても誤り）。選択肢を持つ部品だけは、くり返しの中で分けてつなげる（<Each of={groups} as=\"g\"><Checklist bind={picks} label={g.name}>…</Checklist></Each>）\n- 選択肢から消えた値は、state の初めの値（それも無ければ先頭の選択肢）に戻る。Checklist は、消えた項目だけが外れる。範囲の外の値は範囲に入る\n- Slider と Step の範囲は ±9,007,199,254,740,991 まで。大きな数は、万・億などの単位で数える\n" },
        .draw => .{ .title = "描く（自由な絵・図解・動き。Canvas の中に形を並べる）", .notes = "- 座標は Canvas の width・height の中の数。左上が 0,0、y は下へ増える。角度は度。width は 400 前後にする（狭い画面で文字が読める大きさ）\n- 色は役割の名前 ink（文字と主役）・soft（控えめな線）・faint（薄い線）・accent（差し色）・bg（地）と、系列の c1〜c6、または \"#rrggbb\"。役割の色は theme に合わせて変わる\n- fill は面の色、stroke は線の色、width は線の太さ、dash は点線（[4, 4]）、opacity は 0〜1\n- あとに書いた形が上に重なる。Rect の x・y は左上、Circle・Tag・Group の x・y は中心。Circle は ry を書くと楕円になる\n- Path の d は SVG と同じ。d の代わりに points（{ x, y } の並び）でも書ける。close で閉じる\n- Line に arrow と書くと、終わりに矢印が付く。Tag は番号などの小さな札\n- Label は折り返さない。x は align の側の端、y は文字の中央。文字の幅の見当は、全角が size、半角が size の 6 割。Tag はそれに 14 を足した幅で、高さ 20（size 11）\n- Group は中の形をまとめて動かす。rotate は中心のまわりを時計回り。値が変わると、その間を滑らかに動く。clock で毎コマ変わる値は、そのまま描く\n- 押して選ぶ形には bind と value を書く（押すと state に value が入る。並びの state なら、入れる・外す）\n- Series の points は { x, y } の並び。x は文字列か数、y は数。Series を重ねると、同じ図に重なる\n- 動くものには、止める Play（true/false の state）を付ける\n" },
        .solid => .{ .title = "立体（引いて向きを変えられる。Scene の中に並べる）", .notes = "- x は右、y は上、z は手前。size は横幅に入る長さ。角度は度。yaw（横に回す）・pitch（見下ろす）は見る向き\n- Tube は 2 点を結ぶ筒。r2 を 0 にすると円すい（矢印の先）。Sphere・Box・Mark・Body の x・y・z は中心。Mark は点と短い文字\n- Surface の heights は、奥から手前への行の並びで、1 行は左から右への高さの並び。color は低い所、color2 は高い所の色\n- Body は中をまとめて動かし、回す。turnX・turnY・turnZ は、その軸の＋の側から見て反時計回り。掛かる順は Z・X・Y\n" },
        .sound => .{ .title = "音（利用者が押したときだけ鳴る）", .notes = "- Sound の bind は false から始まる state。押すボタンも Gasho が出す（Play は要らない）。loop でくり返し、length でくり返しの長さを決める。鳴らしながら値を変えると、音も変わる\n- Note の pitch は \"C4\"・\"F#3\" の音名か周波数（Hz）、at は始まりの秒、length は長さの秒、volume は 0〜1、fade は鳴ったあと小さくなる。同じ at に並べると和音になる\n" },
        .figure => .{ .title = "図（gasho-ui の図。Card の外に 1 つだけ置いてもよい）", .notes = "- 中身の形は次のとおり（? は省ける）。各項目が、そのまま属性になる（\"stats\": [ … ] は stats={[ … ]}）\n" },
        .repeat => .{ .title = "くり返しと分かれ目", .notes = "- いちばん外と、中身が文の部品（Text など）には置けない。文の中では 条件 ? 文 : 文 を使う\n" },
    };
}

fn attribute(a: Allocator, x: Attribute) E![]const u8 {
    return std.fmt.allocPrint(a, "{s}{s}: {s}", .{ x.name, if (x.required) "*" else "", try x.takes.describe(a) });
}

fn holds(a: Allocator, h: catalog.Holds) E![]const u8 {
    return switch (h) {
        .nothing => "中身なし",
        .words => "中身は文",
        .parts => "中身は部品と文",
        .shapes => "中身は形・Each・If",
        .solids => "中身は立体・Each・If",
        .only => |names| try std.fmt.allocPrint(a, "中身は {s}", .{try std.mem.join(a, "・", names)}),
    };
}

/// Where the part `name`, which may be wherever what it holds may, is placed: in what holds parts, but for those of
/// them that take only others (as G2RUSL's check has it).
fn placed(a: Allocator, out: *std.ArrayList(u8), name: []const u8) E!void {
    var without: std.ArrayList([]const u8) = .empty;
    for (catalog.PARTS) |*p| {
        if (p.within == .anywhere) continue;
        if (p.holds != .only) continue;
        const taken = for (p.holds.only) |n| {
            if (std.mem.eql(u8, n, name)) break true;
        } else false;
        if (!taken) try without.append(a, p.name);
    }
    const except = if (without.items.len == 0)
        "（どれでも）"
    else
        try std.fmt.allocPrint(a, "（{s} の中には置けない）", .{try std.mem.join(a, "・", without.items)});
    try out.print(a, "- <{s}> を置ける所：中に部品・形・立体・選択肢・行・線・音を並べる部品の中{s}\n", .{ name, except });
}

/// The attributes said once for a group: those that more than one of its parts takes in the same way, and that its
/// parts' own lines then leave out.
fn shared(a: Allocator, group: Group) E![]const *const Attribute {
    const names: []const []const u8 = switch (group) {
        .draw => &.{ "fill", "stroke", "width", "dash", "opacity", "rotate", "bind", "value" },
        .solid => &.{ "color", "opacity", "bind", "value" },
        .figure => &.{ "title", "caption", "source", "format" },
        else => &.{},
    };
    var out: std.ArrayList(*const Attribute) = .empty;
    for (names) |n| {
        for (catalog.PARTS) |*p| {
            if (p.group != group or !takesShared(p)) continue;
            const x = p.attribute(n) orelse continue;
            if (x.required) continue;
            try out.append(a, x);
            break;
        }
    }
    return out.items;
}

/// Whether the shared attributes of its group are for it: the frames and what is in a Plot have their own alone.
fn takesShared(p: *const Part) bool {
    return p.within == .canvas or p.within == .scene or p.group == .figure;
}

/// A part's line. An attribute of `shared_` is left out where the part takes it as it is said there.
fn line(a: Allocator, out: *std.ArrayList(u8), p: *const Part, shared_: []const *const Attribute) E!void {
    var own: std.ArrayList([]const u8) = .empty;
    var it = p.attributes();
    while (it.next()) |x| {
        const is_shared = takesShared(p) and for (shared_) |s| {
            if (std.mem.eql(u8, s.name, x.name) and s.takes.eql(x.takes) and s.required == x.required) break true;
        } else false;
        if (!is_shared) try own.append(a, try attribute(a, x.*));
    }
    const inner = if (p.within == .anywhere) "中身は、置いた所に置けるもの" else try holds(a, p.holds);
    try out.print(a, "- <{s}> {s}", .{ p.name, inner });
    if (own.items.len != 0) try out.print(a, "。{s}", .{try std.mem.join(a, "、", own.items)});
}

/// The shared attributes, each with the parts that do not take it.
fn sharedLine(a: Allocator, out: *std.ArrayList(u8), group: Group, shared_: []const *const Attribute) E!void {
    var said: std.ArrayList([]const u8) = .empty;
    for (shared_) |x| {
        var without: std.ArrayList([]const u8) = .empty;
        for (catalog.PARTS) |*p| {
            if (p.group == group and takesShared(p) and p.attribute(x.name) == null) try without.append(a, p.name);
        }
        const except = if (without.items.len == 0)
            ""
        else
            try std.fmt.allocPrint(a, "（{s} には無い）", .{try std.mem.join(a, "・", without.items)});
        try said.append(a, try std.fmt.allocPrint(a, "{s}{s}", .{ try attribute(a, x.*), except }));
    }
    try out.print(a, "- 共通の属性：{s}\n", .{try std.mem.join(a, "、", said.items)});
}

/// The entry of visual_guide's table for a figure's part. `a` holds the name it is looked for by.
pub fn figureOf(a: Allocator, name: []const u8) E!?*const visuals.CatalogEntry {
    var id: std.ArrayList(u8) = .empty;
    for (name) |c| {
        if (std.ascii.isUpper(c) and id.items.len != 0) try id.append(a, '-');
        try id.append(a, std.ascii.toLower(c));
    }
    const long = try std.fmt.allocPrint(a, "interactive-{s}", .{id.items});
    for (&visuals.CATALOG) |*e| {
        if (std.mem.eql(u8, e.id, id.items) or std.mem.eql(u8, e.id, long)) return e;
    }
    return null;
}

fn parts(a: Allocator, out: *std.ArrayList(u8)) E!void {
    try out.appendSlice(a, "\n## 部品（* は必ず書く）\n");
    for ([_]Group{ .show, .act, .draw, .solid, .sound, .figure, .repeat }) |group| {
        const said = about(group);
        const shared_ = try shared(a, group);
        try out.print(a, "### {s}\n", .{said.title});
        for (catalog.PARTS) |*p| {
            if (p.group != group) continue;
            try line(a, out, p, shared_);
            try out.append(a, '\n');
        }
        if (shared_.len != 0) try sharedLine(a, out, group, shared_);
        for (catalog.PARTS) |*p| {
            if (p.group == group and p.within == .anywhere) try placed(a, out, p.name);
        }
        try out.appendSlice(a, said.notes);
        if (group == .figure) {
            for (catalog.PARTS) |*p| {
                if (p.group != group) continue;
                const e = try figureOf(a, p.name) orelse continue;
                try out.print(a, "  - {s}：{s}。{s}\n", .{ p.name, e.shows, e.shape });
            }
        }
    }
}

fn fields(a: Allocator, of: []const catalog.LiveField) E![]const u8 {
    var list: std.ArrayList([]const u8) = .empty;
    for (of) |f| try list.append(a, try std.fmt.allocPrint(a, "{s}（{s}）", .{ f.name, try f.takes.describe(a) }));
    return std.mem.join(a, "・", list.items);
}

fn lives(a: Allocator, out: *std.ArrayList(u8)) E!void {
    try out.appendSlice(a, "  - github(\"所有者/リポジトリ#番号\")：プルリクエスト。");
    try out.appendSlice(a, try fields(a, catalog.GITHUB));
    try out.appendSlice(a, "。state は \"open\"|\"closed\"|\"merged\"、checks は \"pending\"|\"success\"|\"failure\"。画面には日本語に言い換えて出す\n  - session()：この会話のセッション。");
    try out.appendSlice(a, try fields(a, catalog.SESSION));
    try out.appendSlice(a, "\n  - clock(速さ)：動きの元になる数。0 から始まり、1 秒に「速さ」だけ進む（live t = clock(moving ? 1 : 0)）\n  - sound()：いま鳴っている位置（秒）。止まっているときは 0\n");
}

/// The functions as they are called: what each takes ("?" where it may be left out), and what it gives.
fn functions(a: Allocator, out: *std.ArrayList(u8)) E!void {
    var all: std.ArrayList([]const u8) = .empty;
    for (catalog.Function.NAMES) |n| {
        const f = catalog.Function.fromName(n) orelse continue;
        const signature = f.takes();
        var takes: std.ArrayList([]const u8) = .empty;
        for (signature.takes, 0..) |t, i| {
            try takes.append(a, try std.fmt.allocPrint(a, "{s}{s}", .{ try t.describe(a), if (i < signature.needed) "" else "?" }));
        }
        const many: []const u8 = if (f.takesMany()) ", …" else "";
        try all.append(a, try std.fmt.allocPrint(a, "{s}({s}{s}) → {s}", .{ f.name(), try std.mem.join(a, ", ", takes.items), many, try f.gives().describe(a) }));
    }
    try out.print(a, "\n## 関数\n{s}\n{s}", .{ try std.mem.join(a, "、", all.items), FUNCTIONS_ABOUT });
}

fn sizes(a: Allocator, out: *std.ArrayList(u8)) E!void {
    try out.print(a, "\n## 上限\n文 {d} KB、部品 {d}、部品の深さ {d}、くり返しと、1 つの部品の選択肢と、Plot の線はそれぞれ {d}（超えた分は省かれる）、絵と立体の高さは幅の {d} 倍、形と立体 {d}、関数の引数 {d} 個、部品を返す関数 {d} 回、送る Send {d} つ、音 {d} 秒と {d} 音、range と scan {d} 件。\n", .{ limits.SOURCE / 1024, limits.NODES, limits.DEPTH, limits.ITEMS, limits.TALL, limits.SHAPES, limits.PARAMETERS, limits.PART_CALLS, limits.SENDS, limits.SOUND_SECONDS, limits.NOTES, limits.SEQUENCE });
}

/// What g2_guide says. In `arena`.
pub fn guide(arena: Allocator) E![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    try out.appendSlice(arena, DECLARATIONS);
    try lives(arena, &out);
    try out.appendSlice(arena, EXPRESSIONS);
    try functions(arena, &out);
    try parts(arena, &out);
    try sizes(arena, &out);
    try out.appendSlice(arena, "\n## 決まり\n");
    try out.appendSlice(arena, RULES);
    try out.appendSlice(arena, "\n## 例\n");
    for (EXAMPLES, 0..) |example, i| {
        if (i > 0) try out.appendSlice(arena, "\n\n");
        try out.appendSlice(arena, @import("screen.zig").trimEndWhite(example));
    }
    try out.append(arena, '\n');
    return out.items;
}
