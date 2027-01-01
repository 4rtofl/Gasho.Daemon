// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The figures in a reply (visuals.rs, 4rtofl/Gasho.Epic#647): an agent places a ```gasho-ui block, whose content is
//! JSON, in the Markdown of its reply, and Gasho's screens draw it. gasho-daemon gives the agents what they need to
//! write a right block: the rule (RULE_TEXT, in the rule of the sessions it starts) and two tools of its MCP server
//! (mcp.rs), visual_guide (`guide`) and visual_check (visuals/check.zig).
//!
//! The catalog and the rule are the prototype's spec.ts. data-table, the tables of a reply (4rtofl/Gasho.Epic#851), is
//! given only to a session whose start asked for it (`table`): without it, neither visual_guide nor visual_check knows
//! it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");

pub const check = @import("visuals/check.zig");
pub const checkVisual = check.checkVisual;
pub const unfence = check.unfence;

/// The language of the block's fence.
pub const VISUAL_LANG = "gasho-ui";

/// The most bytes of a block's JSON: a larger block is refused by visual_check and not drawn by the screens.
pub const MAX_JSON_BYTES: usize = 64 * 1024;
/// The most points of a block.
pub const MAX_POINTS: usize = 2000;
/// The most series of a block: as many as colors in the screens' list (no color is used twice).
pub const MAX_SERIES: usize = 8;
/// The most columns of a table (data-table).
pub const MAX_COLUMNS: usize = 8;
/// The most rows of a table.
pub const MAX_ROWS: usize = 500;
/// The most cells of a table (its rows times its columns): as many as the points of a figure.
pub const MAX_CELLS: usize = MAX_POINTS;

/// The table's component, there only with the tables of a reply.
pub const DATA_TABLE = "data-table";

/// The names and titles of visual_guide and visual_check, as mcp.rs lists them.
pub const VISUAL_GUIDE = "visual_guide";
pub const VISUAL_CHECK = "visual_check";

/// The paragraph added to the rule of every agent's sessions given Gasho's MCP server with the figures' tools.
pub const RULE_TEXT = "返答で、数の比較・推移・内訳・段階・分布を見せると伝わりやすいときは、文中に gasho-ui のコードブロック（中身は JSON）を置くと、Gasho の画面が図にする。gasho-ui のブロックを置く前に、形を知っているつもりでも、必ず次の順に行う。(1) ToolSearch の道具があり、MCP の visual_guide と visual_check がまだ読み込まれていなければ、ToolSearch で 2 つを読み込む。(2) about に使う部品の名前を渡して visual_guide を呼び、形を読む。部品の名前が分からないときだけ、見せたいもの（推移・内訳など）を渡して選ぶ。(3) 読んだ形で書き、visual_check に通す。誤りが返ったら、直してもう一度通す。(4) visual_check が返したブロックを、手で直さずそのまま置く。記憶の形で書いたブロックは、図にならないことがある。数は、コマンドやファイルで確かめた値だけを使う。数が 3 つ以下なら文で書く。図の色や位置で指さず、読み取ってほしいことは文にも書く。";

/// The paragraph after RULE_TEXT for a session with the tables of a reply: a table is a data-table.
pub const TABLE_RULE_TEXT = "表は Markdown の表でなく、gasho-ui の data-table のブロックで書く。行が少なくても data-table を使う。Markdown の表は、セルが文章で表の部品では読みにくいとき（説明の長い比較など）だけに使う。";

const NotInReplies = struct { id: []const u8, why: []const u8 };

/// The components a reply cannot use, and why.
const NOT_IN_REPLIES = [_]NotInReplies{
    .{ .id = "live-line-chart", .why = "値を流し続けるデータ源が要るので、返答では使えません（段階 3 で別に設計）。過去のデータなら interactive-area-chart を使います。" },
    .{ .id = "pull-to-refresh", .why = "引っ張って取り直す操作の部品で、データを見せる部品ではありません。" },
};

/// Why a reply cannot use this component, if it cannot.
pub fn notInReplies(component: []const u8) ?[]const u8 {
    for (NOT_IN_REPLIES) |n| {
        if (std.mem.eql(u8, n.id, component)) return n.why;
    }
    return null;
}

/// A component, as visual_guide tells it: what it shows, when to use it and when not, and its shape.
pub const CatalogEntry = struct {
    id: []const u8,
    name: []const u8,
    shows: []const u8,
    when: []const u8,
    not: []const u8,
    shape: []const u8,
};

/// Every component, data-table last (`catalog` leaves it out without the tables of a reply).
pub const CATALOG = [10]CatalogEntry{
    .{
        .id = "stat-card",
        .name = "Stat Card",
        .shows = "答えの中心になる数（1〜4 個）と、その増減",
        .when = "結論が数のとき。前の期間との差や推移があると、増減のピルと小さな線が付く。",
        .not = "内訳や多くの項目の比較（→ bar-chart・donut-chart）。5 個以上は表のほうが読みやすい。",
        .shape = "{ \"stats\": [{ \"label\", \"value\", \"trend\"?, \"previous\"?, \"goodWhen\"?, \"period\"? }] }",
    },
    .{
        .id = "bar-chart",
        .name = "Bar Chart",
        .shows = "項目ごとの量の比較（stacked なら合計と内訳）",
        .when = "リポジトリ・月・エージェントなど、区切られた項目の量を比べるとき。",
        .not = "負の値（0 として描かれる）。項目が 24 を超える（ラベルが間引かれる）。割合だけを見せたい（→ donut-chart）。",
        .shape = "{ \"variant\"?: \"grouped\" | \"stacked\", \"series\": [{ \"key\", \"label\" }], \"data\": [{ \"label\", \"<key>\": 数 }] }",
    },
    .{
        .id = "donut-chart",
        .name = "Donut Chart",
        .shows = "全体の中の割合（上限に対する使用量なら semi）",
        .when = "合計に意味があり、項目が 5 個までの内訳。",
        .not = "項目が多い・値が近い（→ bar-chart）。推移。負の値。合計に意味がない（複数回答）。",
        .shape = "{ \"variant\"?: \"donut\" | \"semi\", \"data\": [{ \"label\", \"value\" }] }",
    },
    .{
        .id = "interactive-area-chart",
        .name = "Interactive Area Chart",
        .shows = "1 つの量の推移を、期間を切り替えて",
        .when = "1 つの量の推移を、7D・30D・1Y などの粒度で行き来して見せるとき。増えると悪い量（所要時間・費用）は goodWhen を down にする。",
        .not = "複数の系列の比較（系列は 1 つだけ）。期間の切替が要らない（→ stat-card の小さな線）。",
        .shape = "{ \"ranges\": { \"<期間>\": [{ \"date\": \"YYYY-MM-DD\", \"value\" }] }, \"defaultRange\"?, \"goodWhen\"? }",
    },
    .{
        .id = "funnel-chart",
        .name = "Funnel Chart",
        .shows = "段階を進むごとの減り方",
        .when = "各段階が前の段階の一部で、数が減っていく流れ（Issue → PR → マージ）。",
        .not = "順序のない項目（→ bar-chart）。途中で数が増える流れ。時間の推移。",
        .shape = "{ \"stages\": [{ \"label\", \"value\" }] }（進む順に）",
    },
    .{
        .id = "activity-heatmap",
        .name = "Activity Heatmap",
        .shows = "日ごとの多い少ない（暦）",
        .when = "長い期間の日ごとのムラ・習慣・空白を見せるとき（コミット、セッション、トークン）。",
        .not = "正確な値の比較（色は数段しかない）。期間が数日しかない。",
        .shape = "{ \"unit\": \"コミット\", \"days\": [{ \"date\": \"YYYY-MM-DD\", \"value\" }] }",
    },
    .{
        .id = "traffic-card",
        .name = "Traffic Card",
        .shows = "時間ごとの合計と、その出どころの内訳",
        .when = "日ごと・週ごとの合計と、出どころ（チャネル・エージェント）別の内訳を一緒に見せるとき。",
        .not = "内訳のない推移（→ interactive-area-chart）。出どころが 5 を超える。横軸が時間でない（→ bar-chart の stacked）。",
        .shape = "{ \"channels\": [{ \"id\", \"label\" }], \"ranges\": [{ \"id\", \"label\", \"points\": [{ \"label\", \"values\": { \"<id>\": 数 } }] }] }",
    },
    .{
        .id = "earnings",
        .name = "Earnings",
        .shows = "金額の合計・推移・出どころ",
        .when = "お金の合計と推移と内訳を 1 枚で見せるとき。費用なら goodWhen を down にする。",
        .not = "金額でない値（表記は通貨に固定）。内訳のない 1 つの数（→ stat-card）。",
        .shape = "{ \"currency\"?, \"goodWhen\"?, \"periods\": [{ \"id\", \"label\", \"previous\"?, \"trend\": [数], \"sources\": [{ \"id\", \"label\", \"amount\", \"change\"? }] }] }",
    },
    .{
        .id = "candlestick-chart",
        .name = "Candlestick Chart",
        .shows = "価格の値動き（始値・高値・安値・終値・出来高）",
        .when = "株価・暗号資産・為替など、OHLC に意味があるデータ。",
        .not = "OHLC を持たないふつうの推移（→ interactive-area-chart）。金融でないデータ。",
        .shape = "{ \"symbol\", \"name\"?, \"currency\"?, \"bars\": [{ \"time\": \"YYYY-MM-DD\", \"open\", \"high\", \"low\", \"close\", \"volume\"? }] }",
    },
    .{
        .id = DATA_TABLE,
        .name = "Data Table",
        .shows = "行と列の表。画面で並べ替え・検索・「さらに表示」ができ、列に数の推移（小さな線）と増減を出せる",
        .when = "表にするもの（ファイルの一覧・試験の結果・PR の一覧・数の比較）は、行が少なくても data-table で書く。Markdown の表は、セルが文章で表の部品では読みにくいとき（説明の長い比較など）だけに使う。",
        .not = "セルが長い文章の比較（→ Markdown の表）。1 つの量の推移だけ（→ interactive-area-chart）。列が 8 つ・行が 500・セルが 2000 を超える（分けるか、まとめる）。",
        .shape = "{ \"columns\": [{ \"key\", \"label\", \"type\": \"text\" | \"number\" | \"sparkline\" | \"delta\", \"primary\"?: true, \"format\"?, \"goodWhen\"? }], \"rows\": [{ \"<key>\": 値 }], \"defaultSort\"?: { \"key\", \"dir\"?: \"asc\" | \"desc\" } }。列の種類：text は文字列か数、number は数（format で表記）、sparkline は数の配列（推移。format で表記）、delta は増減の百分率の数（3.2 で +3.2%。goodWhen で良し悪し、省けば up）。format を省けばブロックの format。primary は行の名前の列（省けば最初の列）。行に無い key は空のセル。defaultSort は text・number・delta の列で、dir を省けば asc",
    },
};

/// The components there are: data-table only with the tables (`table`).
pub fn catalog(table: bool) []const CatalogEntry {
    return if (table) &CATALOG else CATALOG[0 .. CATALOG.len - 1];
}

/// The shape every block shares.
const COMMON_SHAPE =
    \\```gasho-ui
    \\{ "v": 1, "component": "<部品>", "title"?, "caption"?, "source"?, "format"?, …部品ごとの項目 }
    \\```
    \\- v：形の版。1（省けば 1）
    \\- component：部品の名前
    \\- title：題。caption：題の下の補足（期間など）。source：数の出どころ（コマンド、ファイル、URL）。図の下に出る
    \\- format：数の表記。{ "style"?: "number" | "percent" | "currency" | "duration", "unit"?: "件"（8 文字まで）, "currency"?: "JPY"（ISO 4217。style が currency のとき。既定は JPY）, "digits"?: 0〜6, "compact"?: true }。percent は 42 を 42% と書く（0.42 ではなく 42 を渡す）。duration は秒で渡す。unit は style を省いたとき（number）に付く。stat-card の各項目にも format を置ける
    \\- goodWhen（stat-card・earnings・interactive-area-chart）：増えたときに良いか。"up"・"down"・"neither"（earnings は up・down）。費用や所要時間、失敗の数は "down"
    \\- 日付は "YYYY-MM-DD" で書く
;

/// The limits and the rules of every block.
fn rules(arena: Allocator, table: bool) Allocator.Error![]const u8 {
    const table_limits = if (table)
        try std.fmt.allocPrint(arena, "- 表（data-table）は、列 {d} つ・行 {d}・セル（行 × 列）{d} まで\n", .{ MAX_COLUMNS, MAX_ROWS, MAX_CELLS })
    else
        "";
    var replies: std.ArrayList([]const u8) = .empty;
    for (NOT_IN_REPLIES) |n| try replies.append(arena, n.id);
    return std.fmt.allocPrint(
        arena,
        "## 上限\n" ++
            "- JSON は {d} KB まで、点は {d} 個まで\n" ++
            "- 系列（棒の系列・ドーナツの項目・出どころ）は {d} 個まで。小さいものは「その他」にまとめる\n" ++
            "{s}" ++
            "\n" ++
            "## 決まり\n" ++
            "- 色は選べない。画面が決まった色の並びから、系列の順に塗る。色や位置で指さず、読み取ってほしいことは文にも書く\n" ++
            "- 数は、コマンドやファイルで確かめた値だけを使う。source に出どころを書く\n" ++
            "- 数が 3 つ以下なら、図にせず文で書く\n" ++
            "- JSON だけを書く（関数・コメント・最後の要素の後ろの「,」は書けない）\n" ++
            "- 置く前に visual_check に通し、返ってきたブロックをそのまま置く\n" ++
            "- 返答では使えない部品：{s}",
        .{ MAX_JSON_BYTES / 1024, MAX_POINTS, MAX_SERIES, table_limits, try std.mem.join(arena, "・", replies.items) },
    );
}

fn entryText(arena: Allocator, e: CatalogEntry) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(
        arena,
        "### {s}（{s}）\n- 見せるもの：{s}\n- 使う場面：{s}\n- 使わない場面：{s}\n- 形：{s}",
        .{ e.id, e.name, e.shows, e.when, e.not, e.shape },
    );
}

/// `to_lowercase` with ' ' and '_' as '-', as far as it can make the ASCII of an id or a name (of the other
/// characters only the Kelvin sign lowercases to ASCII).
fn folded(arena: Allocator, s: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < s.len) {
        if (std.mem.startsWith(u8, s[i..], "\u{212a}")) {
            try out.append(arena, 'k');
            i += 3;
            continue;
        }
        const c = s[i];
        try out.append(arena, if (c == ' ' or c == '_') '-' else std.ascii.toLower(c));
        i += 1;
    }
    return out.items;
}

/// The component that `about` names (its id or its name, in any case), if it names one there is.
fn named(arena: Allocator, about: []const u8, table: bool) Allocator.Error!?CatalogEntry {
    const key = try folded(arena, js.trim(about));
    for (catalog(table)) |e| {
        if (std.mem.eql(u8, e.id, key) or std.mem.eql(u8, try folded(arena, e.name), key)) return e;
    }
    return null;
}

/// What visual_guide says, given a component's name or what is to be shown (`about`), or nothing: the component's
/// entry when `about` names one, else every component, with the shape they share, the limits and the rules. `table`:
/// whether data-table is there (the tables of a reply). In `arena`.
pub fn guide(arena: Allocator, about_given: ?[]const u8, table: bool) Allocator.Error![]const u8 {
    const about: ?[]const u8 = if (about_given) |a| (if (js.trim(a).len == 0) null else js.trim(a)) else null;
    var out: std.ArrayList(u8) = .empty;
    if (about) |a| {
        if (try named(arena, a, table)) |e| {
            try out.print(arena, "# 部品 {s}\n\n{s}\n", .{ e.id, try entryText(arena, e) });
        } else if (notInReplies(a)) |why| {
            try out.print(arena, "# {s} は返答で使えません\n\n{s}\n\n# 使える部品\n\n", .{ a, why });
            try out.appendSlice(arena, try catalogText(arena, table));
        } else {
            const otherwise = if (table)
                "合うものが無ければ、文で書く。表にするものは data-table で書く"
            else
                "合うものが無ければ、文か Markdown の表で書く";
            try out.print(arena, "# 見せたいもの：{s}\n\n見せたいものに合う部品を、下の「見せるもの・使う場面・使わない場面」から選ぶ。{s}。\n\n", .{ a, otherwise });
            try out.appendSlice(arena, try catalogText(arena, table));
        }
    } else {
        try out.appendSlice(arena, "# 使える部品\n\n");
        try out.appendSlice(arena, try catalogText(arena, table));
    }
    try out.print(arena, "\n## 共通の形\n\n{s}\n\n{s}\n", .{ COMMON_SHAPE, try rules(arena, table) });
    return out.items;
}

fn catalogText(arena: Allocator, table: bool) Allocator.Error![]const u8 {
    var parts: std.ArrayList([]const u8) = .empty;
    for (catalog(table)) |e| try parts.append(arena, try entryText(arena, e));
    return std.mem.concat(arena, u8, &.{ try std.mem.join(arena, "\n\n", parts.items), "\n" });
}

const TOOLS_JSON =
    \\[{"name":"visual_guide","title":"図の部品と形を調べる","description":"返答に置く gasho-ui のブロック（Gasho の画面が図にする）の部品の一覧と、各部品の見せるもの・使う場面・使わない場面・形、共通の形（v・component・title・caption・source・format）、上限、決まりを返す。about に部品の名前（bar-chart など）を渡すとその部品を、見せたいもの（「リポジトリ別の内訳」など）を渡すと選ぶための一覧を返す。","inputSchema":{"type":"object","properties":{"about":{"type":"string","description":"部品の名前（stat-card・bar-chart など）か、見せたいもの（比較・推移・内訳・段階・分布・値動き）。省けば、すべての部品"}}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"visual_check","title":"図のブロックを検査する","description":"gasho-ui のブロックの中身（JSON）を検査し、誤り（置けない）と警告（置けるが勧めない）を項目の場所つきで返す。誤りが無ければ、整えたブロック（gasho-ui のフェンスで囲んだもの）を返すので、それをそのまま返答に置く。","inputSchema":{"type":"object","properties":{"block":{"type":"string","description":"ブロックの中身の JSON。```gasho-ui のフェンスごと渡してもよい"}},"required":["block"]},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}}]
;

/// The tools visual_guide and visual_check, as tools/list says them (mcp.rs `visual_tools`).
pub fn tools(arena: Allocator) Allocator.Error![]const json.Value {
    const v = json.parse(arena, TOOLS_JSON) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => unreachable,
    };
    return v.array.items;
}
