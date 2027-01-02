// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What g2_guide says: how G2RUSL is written. Without `about` it is the short guide, which is enough for a card of
//! values to change and choose (4rtofl/Gasho.Epic#2228); `about` names the topics that go on from it. The parts, their
//! attributes, the functions, what `live` gives and the limits are read from the crate's tables, and the figures'
//! shapes from visual_guide's, so that the guide says what g2_check takes; the rest is prose (the prototype's guide of
//! 4rtofl/Gasho.Daemon#409).
use g2rusl::catalog::{Attribute, Function, GITHUB, Group, Holds, PARTS, Part, SESSION, Takes, Within};
use g2rusl::limits;

use crate::visuals;

/// The texts the whole guide ends with, the first of them the short one's: the crate's own fixtures, as the topics'
/// examples are, so that they stay ones that pass.
pub(crate) const EXAMPLES: [&str; 3] = [
    include_str!("../../../g2rusl/fixtures/good/choose.g2"),
    include_str!("../../../g2rusl/fixtures/good/sun.g2"),
    include_str!("../../../g2rusl/fixtures/good/seq.g2"),
];

/// The groups of parts, in the order the whole guide tells them, and those the short guide has.
const GROUPS: [Group; 7] = [
    Group::Show,
    Group::Act,
    Group::Draw,
    Group::Solid,
    Group::Sound,
    Group::Figure,
    Group::Repeat,
];
const BASIC: [Group; 3] = [Group::Show, Group::Act, Group::Repeat];

/// What `about` may name: what the short guide leaves out.
pub(crate) struct Topic {
    pub name: &'static str,
    /// When to read it.
    when: &'static str,
    /// Its parts.
    group: Option<Group>,
    /// What `live` gives that goes with them.
    lives: &'static [Live],
    pub example: &'static str,
}

pub(crate) const TOPICS: [Topic; 5] = [
    Topic {
        name: "絵",
        when: "形・位置・動きを絵で見せるとき（Canvas の図解や、押して選ぶ絵）と、値につれて変わるグラフを描くとき（Plot）",
        group: Some(Group::Draw),
        lives: &[Live::Clock],
        example: include_str!("../../../g2rusl/fixtures/good/retry.g2"),
    },
    Topic {
        name: "立体",
        when: "奥行きのある形や向きを、回して見せるとき（Scene）",
        group: Some(Group::Solid),
        lives: &[Live::Clock],
        example: include_str!("../../../g2rusl/fixtures/good/helix.g2"),
    },
    Topic {
        name: "音",
        when: "音を鳴らして聞かせるとき（Sound と Note）",
        group: Some(Group::Sound),
        lives: &[Live::Sound],
        example: include_str!("../../../g2rusl/fixtures/good/beats.g2"),
    },
    Topic {
        name: "live",
        when: "プルリクエスト・CI・この会話のセッションの、いまの値を出すとき",
        group: None,
        lives: &Live::ALL,
        example: include_str!("../../../g2rusl/fixtures/good/live.g2"),
    },
    Topic {
        name: "図",
        when: "gasho-ui の図（StatCard・BarChart・DataTable など）を、カードの値につなげて出すとき",
        group: Some(Group::Figure),
        lives: &[],
        example: include_str!("../../../g2rusl/fixtures/good/explore.g2"),
    },
];

/// What `about` names the whole guide by.
pub(crate) const ALL: &str = "すべて";

const DECLARATIONS: &str = r#"# G2RUSL の書き方

返答に置く、動くカードの言葉。JSX に似せてあるが、JavaScript ではない。
1 つの文は「宣言」のあとに「部品 1 つ（ふつうは Card）」。書いたら g2_check に通し、返った札の行だけを返答に置く。

## 宣言
- data 名前 = 値      変わらない値（数・文字列・true/false・並び [ ]・{ }）
- state 名前 = 値     利用者の操作で変わる値。初めの値を書く
- let 名前 = 式       計算した値。操作のたびに計算し直す
- live 名前 = 元      いまの値を Gasho が入れる。元は次の 4 つ。読めるまでは、どの項目も空
"#;

const EXPRESSIONS: &str = r#"
## 式
属性は 名前={式} か 名前="文字列"、文の中は {式} と書く（<Text>合わせて {count(slow)} 本です。</Text>）。中身は開きと閉じのタグの間に書き、無ければ /> で終える。true を渡す属性は、名前だけでよい。
くり返しと分かれ目：<Each of={並び} as="p">…</Each>、<If test={条件}>…</If>。Each の中では p_index が 0 からの番号になる。
文に入れた数（{式} でも `${ }` でも、Send の text でも）は、読みやすく丸めて桁区切りを付ける（1234567 は 1,234,567、3.14159 は 3.14）。ID・ポート番号・細かい桁の要る値は、文字列の state で受ける（state port = "8080" と <Field bind={port} label="ポート" kind="text" />）。変わらない値なら、文字列の data にする。
+ - * / %、== != < > <= >=、&& || !、条件 ? 値 : 値、`文 ${式}`。
{ } の値は 値.項目 か 値["項目"] で引く。並び[番号] で 1 つ引ける。並び.項目 で、その項目だけの並びになる（jobs.minutes）。並び.filter(x => 条件) と 並び.map((x, i) => 値) が使える。i は 0 からの番号。{ } を返すときは ({ … }) と囲む。
自分の関数：let 名前 = (x, y) => 式。同じ式や色の決まりを何度も書くときに使う。部品も返せる（let gear = (x, n) => <Group x={x}>…</Group>。使う所には {gear(100, 12)}）。自分を呼ぶことはできない。
くり返しの計算：range(0, 回数).scan(初めの値, (前, i) => 次の値)。初めの値から順に、途中の値が全部入った並びが返る。
0 で割る・空の並びの平均・無い項目は「無い値」になり、画面には「—」と出る。無い値・false・0・空の文字列・空の並びは、条件で成り立たない。
代入・ほかの関数・イベント（onClick など）・className は書けない。
"#;

const FUNCTIONS_ABOUT: &str = r#"- round の 2 つめは小数の桁。clamp は（値, 下, 上）。join の 2 つめは区切り。mix は 2 つの値の間を 0〜1 で取る。range は（始め, 終わりの手前, 刻み）。sin・cos は度
- 形（format）："percent"|"currency"|"duration"（秒で渡す）か { style, digits, unit, currency }。percent は 42 を 42% と書く
"#;

/// What is said of the parts of a heading, besides their lines.
fn about(group: Group) -> (&'static str, &'static str) {
    match group {
        Group::Show => (
            "見せる",
            "- theme は、絵・立体・音・Plot のあるカードの地の色。地は ink #0a0a0a、ocean #0b5fd9、rose #f1dcdb、violet #7a35e8、forest #12382b、amber #f7d58a、paper #f7f5f0。省くと ink\n\
             - Link は https だけ\n",
        ),
        Group::Act => (
            "する（bind で state につなぐ）",
            "- Send の text は送る文、中身はボタンの名前。Option の label を省くと value が名前になる。重さなどは badge と tone で付ける\n\
             - Choice には「その他」（自分で書く）を Gasho が足す。選んだ値で分けるときは、どの選択肢でもない値の場合も書く\n\
             - 一歩ずつ進めるものは Step（前へ・次へ）、続けて変わる量は Slider、少ない選択肢は Segment\n\
             - つなぐ state には値が要る（null は誤り。選んでいない状態は \"\"、Checklist は [ ]）。初めの値は、選択肢か範囲の中にする\n\
             - 同じ state につなげる入力は 1 つ（くり返しで 2 つ出しても誤り）。選択肢を持つ部品だけは、くり返しの中で分けてつなげる（<Each of={groups} as=\"g\"><Checklist bind={picks} label={g.name}>…</Checklist></Each>）\n\
             - 選択肢から消えた値は、state の初めの値（それも無ければ先頭の選択肢）に戻る。Checklist は、消えた項目だけが外れる。範囲の外の値は範囲に入る\n\
             - Slider と Step の範囲は ±9,007,199,254,740,991 まで。大きな数は、万・億などの単位で数える\n",
        ),
        Group::Draw => (
            "描く（自由な絵・図解・動き。Canvas の中に形を並べる）",
            "- 座標は Canvas の width・height の中の数。左上が 0,0、y は下へ増える。角度は度。width は 400 前後にする（狭い画面で文字が読める大きさ）\n\
             - 色は役割の名前 ink（文字と主役）・soft（控えめな線）・faint（薄い線）・accent（差し色）・bg（地）と、系列の c1〜c6、または \"#rrggbb\"。役割の色は theme に合わせて変わる\n\
             - fill は面の色、stroke は線の色、width は線の太さ、dash は点線（[4, 4]）、opacity は 0〜1\n\
             - あとに書いた形が上に重なる。Rect の x・y は左上、Circle・Tag・Group の x・y は中心。Circle は ry を書くと楕円になる\n\
             - Path の d は SVG と同じ。d の代わりに points（{ x, y } の並び）でも書ける。close で閉じる\n\
             - Line に arrow と書くと、終わりに矢印が付く。Tag は番号などの小さな札\n\
             - Label は折り返さない。x は align の側の端、y は文字の中央。文字の幅の見当は、全角が size、半角が size の 6 割。Tag はそれに 14 を足した幅で、高さ 20（size 11）\n\
             - Group は中の形をまとめて動かす。rotate は中心のまわりを時計回り。値が変わると、その間を滑らかに動く。clock で毎コマ変わる値は、そのまま描く\n\
             - 押して選ぶ形には bind と value を書く（押すと state に value が入る。並びの state なら、入れる・外す）\n\
             - Series の points は { x, y } の並び。x は文字列か数、y は数。Series を重ねると、同じ図に重なる\n\
             - 動くものには、止める Play（true/false の state）を付ける\n",
        ),
        Group::Solid => (
            "立体（引いて向きを変えられる。Scene の中に並べる）",
            "- x は右、y は上、z は手前。size は横幅に入る長さ。角度は度。yaw（横に回す）・pitch（見下ろす）は見る向き\n\
             - Tube は 2 点を結ぶ筒。r2 を 0 にすると円すい（矢印の先）。Sphere・Box・Mark・Body の x・y・z は中心。Mark は点と短い文字\n\
             - Surface の heights は、奥から手前への行の並びで、1 行は左から右への高さの並び。color は低い所、color2 は高い所の色\n\
             - Body は中をまとめて動かし、回す。turnX・turnY・turnZ は、その軸の＋の側から見て反時計回り。掛かる順は Z・X・Y\n",
        ),
        Group::Sound => (
            "音（利用者が押したときだけ鳴る）",
            "- Sound の bind は false から始まる state。押すボタンも Gasho が出す（Play は要らない）。loop でくり返し、length でくり返しの長さを決める。鳴らしながら値を変えると、音も変わる\n\
             - Note の pitch は \"C4\"・\"F#3\" の音名か周波数（Hz）、at は始まりの秒、length は長さの秒、volume は 0〜1、fade は鳴ったあと小さくなる。同じ at に並べると和音になる\n",
        ),
        Group::Figure => (
            "図（gasho-ui の図。Card の外に 1 つだけ置いてもよい）",
            "- 中身の形は次のとおり（? は省ける）。各項目が、そのまま属性になる（\"stats\": [ … ] は stats={[ … ]}）\n",
        ),
        Group::Repeat => (
            "くり返しと分かれ目",
            "- いちばん外と、中身が文の部品（Text など）には置けない。文の中では 条件 ? 文 : 文 を使う\n",
        ),
    }
}

const RULES: &str = r#"- 使うのは、利用者が動かす・選ぶ・印を付けると早く済むときか、形・位置・動き・仕組みを見せると分かるときだけ。1 文で足りるなら使わない。1 つの返答に 1 枚
- Choice は 2〜5 個（Each と If で描いたあとの数）。多ければ Select。主の Send は 1 つ
- 送ると実装・修正・削除・マージなどの作業が始まる Send には starts を付ける（引いて送る形になる。1 枚に 1 つ）。選んで答えるだけ、結果を伝えるだけの Send には付けない
- 値をつないだ部品は、計算に使うか、Send の text に入れて会話に返す（どちらも無いと誤りになる）。Send は押すとその文を利用者の発言として送る。ほかのことはできない
- Send の text に「!」か「/」で始まる文は送れない（誤りになる）。シェルのコマンドや、/clear・/model などのコマンドとして流れるため。/home/… のような道で始まる文は送れる。利用者が書く値で始めるときも、前に言葉を付ける
- Send の text には「@」で始まる言葉（@src/main.rs）も、どこにも書けない（誤りになる）。エージェントがファイルを読み込むため。「@」を付けずに書く
- 選んだものは、色だけでなく太さや Tag でも分かるようにする。絵の名前と読み取ってほしいことを label に書く
- 確かめていない初めの値には assumed を付ける。計算の式と丸めは <Text style="small"> に書く
- 数は、コマンドやファイルで確かめた値だけを使い、出どころを source に書く。数が 3 つ以下なら図にしない
- 結論は、カードの外（返答の文）に先に書く
"#;

fn attribute(a: &Attribute) -> String {
    format!(
        "{}{}: {}",
        a.name,
        if a.required { "*" } else { "" },
        a.takes.describe()
    )
}

fn holds(h: Holds) -> String {
    match h {
        Holds::Nothing => "中身なし".into(),
        Holds::Words => "中身は文".into(),
        Holds::Parts => "中身は部品と文".into(),
        Holds::Shapes => "中身は形・Each・If".into(),
        Holds::Solids => "中身は立体・Each・If".into(),
        Holds::Only(names) => format!("中身は {}", names.join("・")),
    }
}

/// Where the part `name`, which may be wherever what it holds may, is placed: in what holds parts, but for those of
/// them that take only others (as the crate's check has it).
fn placed(name: &str) -> String {
    let without: Vec<&str> = PARTS
        .iter()
        .filter(|p| p.within != Within::Anywhere)
        .filter(|p| matches!(p.holds, Holds::Only(names) if !names.contains(&name)))
        .map(|p| p.name)
        .collect();
    let except = if without.is_empty() {
        "（どれでも）".into()
    } else {
        format!("（{} の中には置けない）", without.join("・"))
    };
    format!("- <{name}> を置ける所：中に部品・形・立体・選択肢・行・線・音を並べる部品の中{except}\n")
}

/// The attributes said once for a group: those that more than one of its parts takes in the same way, and that its
/// parts' own lines then leave out.
fn shared(group: Group) -> Vec<&'static Attribute> {
    let names: &[&str] = match group {
        Group::Draw => &["fill", "stroke", "width", "dash", "opacity", "rotate", "bind", "value"],
        Group::Solid => &["color", "opacity", "bind", "value"],
        Group::Figure => &["title", "caption", "source", "format"],
        _ => &[],
    };
    names
        .iter()
        .filter_map(|n| {
            of(group)
                .filter(|p| takes_shared(p))
                .find_map(|p| p.attribute(n).filter(|a| !a.required))
        })
        .collect()
}

/// Whether the shared attributes of its group are for it: the frames and what is in a Plot have their own alone.
fn takes_shared(p: &Part) -> bool {
    matches!(p.within, Within::Canvas | Within::Scene) || p.group == Group::Figure
}

fn of(group: Group) -> impl Iterator<Item = &'static Part> {
    PARTS.iter().filter(move |p| p.group == group)
}

/// A part's line. An attribute of `shared` is left out where the part takes it as it is said there.
fn line(p: &Part, shared: &[&Attribute]) -> String {
    let is_shared = |a: &Attribute| {
        takes_shared(p)
            && shared
                .iter()
                .any(|s| s.name == a.name && s.takes == a.takes && s.required == a.required)
    };
    let own: Vec<String> = p.attributes().filter(|a| !is_shared(a)).map(attribute).collect();
    let inner = if p.within == Within::Anywhere {
        "中身は、置いた所に置けるもの".into()
    } else {
        holds(p.holds)
    };
    let mut out = format!("- <{}> {inner}", p.name);
    if !own.is_empty() {
        out.push_str(&format!("。{}", own.join("、")));
    }
    out
}

/// The shared attributes, each with the parts that do not take it.
fn shared_line(group: Group, shared: &[&Attribute]) -> String {
    let said: Vec<String> = shared
        .iter()
        .map(|a| {
            let without: Vec<&str> = of(group)
                .filter(|p| takes_shared(p) && p.attribute(a.name).is_none())
                .map(|p| p.name)
                .collect();
            let except = if without.is_empty() {
                String::new()
            } else {
                format!("（{} には無い）", without.join("・"))
            };
            format!("{}{except}", attribute(a))
        })
        .collect();
    format!("- 共通の属性：{}\n", said.join("、"))
}

/// The entry of visual_guide's table for a figure's part.
pub(crate) fn figure_of(name: &str) -> Option<&'static visuals::CatalogEntry> {
    let mut id = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !id.is_empty() {
            id.push('-');
        }
        id.push(c.to_ascii_lowercase());
    }
    let long = format!("interactive-{id}");
    visuals::CATALOG.iter().find(|e| e.id == id || e.id == long)
}

/// The parts of a group: their lines, and what is said of them.
fn parts(group: Group) -> String {
    let (title, notes) = about(group);
    let shared = shared(group);
    let mut out = format!("### {title}\n");
    for p in of(group) {
        out.push_str(&line(p, &shared));
        out.push('\n');
    }
    if !shared.is_empty() {
        out.push_str(&shared_line(group, &shared));
    }
    for p in of(group).filter(|p| p.within == Within::Anywhere) {
        out.push_str(&placed(p.name));
    }
    out.push_str(notes);
    if group == Group::Figure {
        for (p, e) in of(group).filter_map(|p| Some((p, figure_of(p.name)?))) {
            out.push_str(&format!("  - {}：{}。{}\n", p.name, e.shows, e.shape));
        }
    }
    out
}

fn fields(of: &[(&str, Takes)]) -> String {
    of.iter()
        .map(|(name, takes)| format!("{name}（{}）", takes.describe()))
        .collect::<Vec<_>>()
        .join("・")
}

/// What `live` is given from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Live {
    Github,
    Session,
    Clock,
    Sound,
}

impl Live {
    const ALL: [Live; 4] = [Live::Github, Live::Session, Live::Clock, Live::Sound];

    /// As it is written.
    fn call(self) -> &'static str {
        match self {
            Live::Github => "github(\"所有者/リポジトリ#番号\")",
            Live::Session => "session()",
            Live::Clock => "clock(速さ)",
            Live::Sound => "sound()",
        }
    }

    /// Its line: what it gives.
    fn line(self) -> String {
        let gives = match self {
            Live::Github => format!(
                "プルリクエスト。{}。state は \"open\"|\"closed\"|\"merged\"、checks は \"pending\"|\"success\"|\"failure\"。画面には日本語に言い換えて出す",
                fields(GITHUB)
            ),
            Live::Session => format!("この会話のセッション。{}", fields(SESSION)),
            Live::Clock => {
                "動きの元になる数。0 から始まり、1 秒に「速さ」だけ進む（live t = clock(moving ? 1 : 0)）".into()
            }
            Live::Sound => "いま鳴っている位置（秒）。止まっているときは 0".into(),
        };
        format!("  - {}：{gives}\n", self.call())
    }
}

/// A function as it is called: what it takes ("?" where it may be left out), and what it gives.
fn function(f: Function) -> String {
    let (takes, needed) = f.takes();
    let takes: Vec<String> = takes
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{}{}", t.describe(), if i < needed { "" } else { "?" }))
        .collect();
    let many = if f.takes_many() { ", …" } else { "" };
    format!("{}({}{many}) → {}", f.name(), takes.join(", "), f.gives().describe())
}

fn functions() -> String {
    let all: Vec<String> = Function::NAMES
        .iter()
        .filter_map(|n| Function::from_name(n))
        .map(function)
        .collect();
    format!("\n## 関数\n{}\n{FUNCTIONS_ABOUT}", all.join("、"))
}

fn sizes() -> String {
    format!(
        "\n## 上限\n文 {} KB、部品 {}、部品の深さ {}、くり返しと、1 つの部品の選択肢と、Plot の線はそれぞれ {}（超えた分は省かれる）、絵と立体の高さは幅の {} 倍、形と立体 {}、関数の引数 {} 個、部品を返す関数 {} 回、送る Send {} つ、音 {} 秒と {} 音、range と scan {} 件。\n",
        limits::SOURCE / 1024,
        limits::NODES,
        limits::DEPTH,
        limits::ITEMS,
        limits::TALL,
        limits::SHAPES,
        limits::PARAMETERS,
        limits::PART_CALLS,
        limits::SENDS,
        limits::SOUND_SECONDS,
        limits::NOTES,
        limits::SEQUENCE,
    )
}

fn examples(of: &[&str]) -> String {
    let all: Vec<&str> = of.iter().map(|e| e.trim_end()).collect();
    format!("\n## 例\n{}\n", all.join("\n\n"))
}

/// The guide with these `lives` under the declarations, these groups of parts and these examples.
fn written(lives: &str, groups: &[Group], of: &[&str]) -> String {
    let mut out = String::from(DECLARATIONS);
    out.push_str(lives);
    out.push_str(EXPRESSIONS);
    out.push_str(&functions());
    out.push_str("\n## 部品（* は必ず書く）\n");
    out.extend(groups.iter().map(|g| parts(*g)));
    out.push_str(&sizes());
    out.push_str("\n## 決まり\n");
    out.push_str(RULES);
    out.push_str(&examples(of));
    out
}

/// The whole guide.
pub fn guide() -> String {
    let lives: String = Live::ALL.map(Live::line).concat();
    written(&lives, &GROUPS, &EXAMPLES)
}

/// The short guide: what every card needs, and the topics that go on from it.
fn short() -> String {
    let lives = format!(
        "  - {}。項目と使い方は、about の live\n",
        Live::ALL.map(Live::call).join("・")
    );
    format!(
        "{}\n## 続き\nここに無い部品を使うなら、書く前に、about に次の名前を渡して読む（「絵、live」のように、いくつでも渡せる）。\n{}",
        written(&lives, &BASIC, &EXAMPLES[..1]),
        index()
    )
}

/// What `about` may be, each with when to read it.
fn index() -> String {
    let mut out: String = TOPICS.iter().map(|t| format!("- {}：{}\n", t.name, t.when)).collect();
    out.push_str(&format!("- {ALL}：基本の書き方と、上の全部を 1 度に読むとき（長い）\n"));
    out
}

/// What these topics say, in one: their parts, what `live` gives for them, and their examples.
fn told(topics: &[&Topic]) -> String {
    let names: Vec<&str> = topics.iter().map(|t| t.name).collect();
    let mut out = format!(
        "# G2RUSL の書き方の続き：{}\n\n基本の書き方（about を省いた {}）の続き。* は必ず書く\n\n",
        names.join("・"),
        super::GUIDE
    );
    out.extend(topics.iter().filter_map(|t| t.group).map(parts));
    let lives: String = Live::ALL
        .into_iter()
        .filter(|l| topics.iter().any(|t| t.lives.contains(l)))
        .map(Live::line)
        .collect();
    if !lives.is_empty() {
        out.push_str(&format!("### live の元（live 名前 = 元）\n{lives}"));
    }
    out.push_str(&examples(&topics.iter().map(|t| t.example).collect::<Vec<_>>()));
    out
}

/// What g2_guide says, given the topics to read (`about`, several of them apart by 「、」「,」「・」) or nothing. What is
/// no topic is said, with the list of those there are, before what the others say.
pub fn read(about: Option<&str>) -> String {
    let asked: Vec<&str> = about
        .unwrap_or_default()
        .split(['、', ',', '・'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    if asked.is_empty() {
        return short();
    }
    let is = |name: &str, a: &str| a.to_lowercase() == name;
    let unknown: Vec<String> = asked
        .iter()
        .filter(|a| !is(ALL, a) && !TOPICS.iter().any(|t| is(t.name, a)))
        .map(|a| format!("「{a}」"))
        .collect();
    let topics: Vec<&Topic> = TOPICS.iter().filter(|t| asked.iter().any(|a| is(t.name, a))).collect();
    let mut out = String::new();
    if !unknown.is_empty() {
        out.push_str(&format!(
            "{}という項目はありません。about に渡せるのは、次の項目です（省くと、基本の書き方）。\n{}",
            unknown.concat(),
            index()
        ));
    }
    let said = if asked.iter().any(|a| is(ALL, a)) {
        guide()
    } else if topics.is_empty() {
        return out;
    } else {
        told(&topics)
    };
    if !out.is_empty() {
        out.push('\n');
    }
    out + &said
}
