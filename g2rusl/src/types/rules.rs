// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The rules of the parts: what an attribute may be beyond its type, and how the parts are used together.
use std::collections::{BTreeSet, HashMap, HashSet};

use super::*;
use crate::draw::SIZE;
use crate::send::{Opening, Runs};
use crate::tree::{Color, pitch};

/// What a Send may say that starts a piece of work: nouns before して or する, and verbs before て.
const WORKS: &[&str] = &[
    "実装",
    "修正",
    "マージ",
    "削除",
    "デプロイ",
    "リリース",
    "コミット",
    "リファクタ",
    "リファクタリング",
    "再起動",
    "変更",
    "更新",
    "追加",
    "作成",
    "着手",
    "起動",
    "ロールバック",
    "インストール",
];
const VERBS: &[&str] = &[
    "直し",
    "消し",
    "作っ",
    "始め",
    "流し",
    "戻し",
    "書き換え",
    "置き換え",
    "取り除い",
    "組み込ん",
    "上げ",
    "ようにし",
];

/// How a text that is made of pieces may start.
type Openings = BTreeSet<Opening>;

/// The words in `text` that ask for work to be started, if any do.
pub(super) fn asks_for_work(text: &str) -> Option<String> {
    // What follows "〜して" when it asks: not "〜しています", "〜してある".
    let asks = |after: &str| {
        after.chars().next().is_none_or(|c| !c.is_alphanumeric())
            || [
                "ください",
                "下さい",
                "ほしい",
                "欲しい",
                "くれ",
                "もら",
                "いただ",
                "頂",
                "おいて",
                "進め",
            ]
            .iter()
            .any(|w| after.starts_with(w))
    };
    let find = |word: &str, ends: &[&str]| {
        text.match_indices(word).find_map(|(at, _)| {
            let after = &text[at + word.len()..];
            ends.iter()
                .find(|end| after.strip_prefix(**end).is_some_and(asks))
                .map(|end| format!("{word}{end}"))
        })
    };
    WORKS
        .iter()
        .find_map(|w| {
            find(
                w,
                &[
                    "して",
                    "を進めて",
                    "を始めて",
                    "する",
                    "を頼む",
                    "をお願いします",
                    "お願いします",
                ],
            )
        })
        .or_else(|| VERBS.iter().find_map(|v| find(v, &["て", "で"])))
}

/// Whether `d` is a path as SVG writes it: commands with as many numbers as each takes, from an M.
pub(crate) fn is_path(d: &str) -> bool {
    let mut rest = d.trim_start();
    let mut command: Option<(char, usize)> = None;
    let mut numbers = 0usize;
    if !rest.starts_with(['M', 'm']) {
        return false;
    }
    while let Some(c) = rest.chars().next() {
        let takes = match c.to_ascii_uppercase() {
            'M' | 'L' | 'T' => Some(2),
            'H' | 'V' => Some(1),
            'C' => Some(6),
            'S' | 'Q' => Some(4),
            'A' => Some(7),
            'Z' => Some(0),
            _ => None,
        };
        if let Some(takes) = takes {
            if !complete(command, numbers) {
                return false;
            }
            command = Some((c, takes));
            numbers = 0;
            rest = &rest[1..];
        } else {
            // The flags of an arc may be written without a space after them.
            let flag = matches!(command, Some(('A' | 'a', _))) && matches!(numbers % 7, 3 | 4);
            let length = if flag {
                usize::from(matches!(c, '0' | '1'))
            } else {
                number_length(rest)
            };
            if length == 0 {
                return false;
            }
            rest = &rest[length..];
            numbers += 1;
        }
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(',') {
            rest = after.trim_start();
        }
    }
    complete(command, numbers)
}

fn complete(command: Option<(char, usize)>, numbers: usize) -> bool {
    match command {
        None => true,
        Some((_, 0)) => numbers == 0,
        Some((_, takes)) => numbers > 0 && numbers.is_multiple_of(takes),
    }
}

/// The length of the number `text` starts with; 0 when it does not.
fn number_length(text: &str) -> usize {
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut at = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if bytes.get(at) == Some(&b'.') {
        fraction = digits(at + 1);
        at += 1 + fraction;
    }
    if whole + fraction == 0 {
        return 0;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(at + 1), Some(b'+' | b'-')));
        let exponent = digits((at + 1 + sign).min(bytes.len()));
        if exponent > 0 {
            at += 1 + sign + exponent;
        }
    }
    at
}

/// The literal a value ends in: each of a condition's two.
fn ends<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match &e.kind {
        ExprKind::If(three) => {
            ends(&three[1], out);
            ends(&three[2], out);
        }
        _ => out.push(e),
    }
}

impl<'a> Checker<'a, '_> {
    /// What the attribute may be, by what it takes and by its part.
    pub(super) fn attribute(
        &mut self,
        el: &'a Element,
        takes: &'static catalog::Attribute,
        a: &'a Attribute,
        ty: &Type,
    ) {
        let span = a.value.span;
        let name = takes.name;
        let place = format!("<{}> の {name} ", el.name);
        match takes.takes {
            Takes::Word(words) => {
                self.want(ty, Takes::Text, span, &place);
                let mut all = Vec::new();
                ends(&a.value, &mut all);
                for e in all {
                    if let Some(word) = e.literal_text().filter(|w| !words.contains(w)) {
                        let message = format!("{name} に「{}」はありません。", shown(word));
                        self.error_with("T11", e.span, message, |c| {
                            let otherwise = format!("{} から選びます", words.join("・"));
                            c.perhaps(word, words.to_vec(), e.span, otherwise)
                        });
                    }
                }
            }
            Takes::Color => {
                self.want(ty, Takes::Text, span, &place);
                let mut all = Vec::new();
                ends(&a.value, &mut all);
                for e in all {
                    if let Some(word) = e.literal_text().filter(|w| Color::read(w).is_none()) {
                        let hint = format!("{} か、#rrggbb で書きます", Color::NAMES.join("・"));
                        self.error(
                            "T11",
                            e.span,
                            format!("{name} に「{}」という色はありません。", shown(word)),
                            hint,
                        );
                    }
                }
            }
            Takes::Any => {}
            other => self.want(ty, other, span, &place),
        }
        let point = |ty: &Type| match ty {
            Type::List(l) => match &l.of {
                Type::Any | Type::Nothing => true,
                Type::Record(r) => super::field(&r.fields, "x").is_some() && super::field(&r.fields, "y").is_some(),
                _ => false,
            },
            _ => true,
        };
        match (&*el.name, name) {
            ("Series" | "Path", "points") if !point(ty) => {
                let hint = "並び.map(p => ({ x: 数, y: 数 })) の形にします";
                self.error("T13", span, "points の 1 つずつに、x と y が要ります。", hint);
            }
            ("Surface", "heights") => {
                let rows = match ty {
                    Type::List(l) => match &l.of {
                        Type::List(row) => matches!(row.of, Type::Number | Type::Any | Type::Nothing),
                        Type::Any | Type::Nothing => true,
                        _ => false,
                    },
                    _ => true,
                };
                if !rows {
                    let hint = "並び.map(z => 並び.map(x => 高さ)) の形にします";
                    self.error("T13", span, "heights には、数の並びの並びを渡します。", hint);
                }
            }
            ("Path", "d") if a.value.literal_text().is_some_and(|d| !is_path(d)) => {
                let hint = "M から始め、M L H V C S Q T A Z と、それぞれに要るだけの数で書きます";
                self.error("T13", span, "d が SVG の道筋として読めません。", hint);
            }
            ("Note", "pitch") => {
                let wrong = match a.value.literal() {
                    Some(v @ (Value::Number(_) | Value::Text(_))) => pitch(v).is_none(),
                    Some(_) => true,
                    None => matches!(ty, Type::List(_) | Type::Record(_) | Type::Flag),
                };
                if wrong {
                    let hint = "\"C4\"・\"F#3\" のような音名か、20〜12000 の周波数（Hz）で書きます";
                    self.error("T14", span, "音の高さが読めません。", hint);
                }
            }
            ("Link", "href") if a.value.literal_text().is_some_and(|h| !h.starts_with("https://")) => {
                self.error(
                    "D05",
                    span,
                    "リンクは https:// だけです。",
                    "https:// で始まる URL にします",
                );
            }
            _ => {}
        }
    }

    /// The declaration of the state `el` binds, seen here.
    fn bound(&self, el: &Element) -> Option<&'a Declaration> {
        let state = self.state_of(el.value("bind")?)?;
        self.declared(state)
    }

    /// The rules of one part.
    pub(super) fn part_rules(&mut self, el: &'a Element, part: &'static Part, place: &Place) {
        let number = |name: &str| el.value(name).and_then(Expr::literal_number);
        let bound = self.bound(el);
        match part.name {
            "Slider" | "Step" => {
                if let (Some(min), Some(max), Some(at)) = (number("min"), number("max"), el.attribute("min")) {
                    if min >= max {
                        let message = format!("min（{min}）が max（{max}）より小さくありません。");
                        self.error("D02", at.span, message, "min に小さいほう、max に大きいほうを書きます");
                    } else if let Some(d) = bound
                        && let Some(first) = d.value.literal_number().filter(|n| *n < min || *n > max)
                    {
                        let message = format!(
                            "「{}」の初めの値 {first} が、<{}> の範囲（{min}〜{max}）の外です。",
                            self.text(d.name),
                            part.name
                        );
                        self.error(
                            "D02",
                            d.value.span,
                            message,
                            "初めの値を範囲に入れるか、min・max を広げます",
                        );
                    }
                }
            }
            "Canvas" | "Scene" => {
                let width = match el.attribute("width") {
                    Some(_) => number("width"),
                    None => Some(SIZE.0),
                };
                if let (Some(width), Some(height), Some(at)) = (width, number("height"), el.attribute("height"))
                    && height > width.max(1.0) * limits::TALL
                {
                    let message = format!(
                        "<{}> の height（{height}）が、width（{width}）の {} 倍を超えています。",
                        part.name,
                        limits::TALL
                    );
                    self.error("D02", at.span, message, too_tall());
                }
            }
            "Choice" | "Select" | "Segment" => self.options(el, part, bound),
            "Sound" => {
                if let Some(d) = bound.filter(|d| d.value.literal() == Some(&Value::Flag(true))) {
                    let name = self.text(d.name);
                    let hint = format!("state {name} = false から始めます");
                    self.error("D17", d.value.span, "音は、利用者が押すまで鳴らせません。", hint);
                }
            }
            "Send" => self.send(el),
            "Path" if el.value("d").is_none() && el.value("points").is_none() && !self.document.cut => {
                let hint = "d=\"M0 0 L10 10\" か points={並び} と書きます";
                self.error("T12", el.span, "<Path> に d か points が要ります。", hint);
            }
            _ => {}
        }
        if matches!(part.group, Group::Draw | Group::Solid)
            && el.attribute("bind").is_some()
            && el.attribute("value").is_none()
        {
            let message = format!("<{}> を押したときの value がありません。", part.name);
            self.error("T12", el.span, message, "value={…} に、state に入れる値を書きます");
        }
        if part.group == Group::Figure {
            self.figure(el, part, place);
        }
    }

    fn options(&mut self, el: &'a Element, part: &'static Part, bound: Option<&'a Declaration>) {
        // What is repeated, or shown on a condition, is counted and looked at when it is drawn.
        let Some(options) = written_options(el) else { return };
        let count = options.len();
        if part.name == "Choice" && !(2..=5).contains(&count) && !self.document.cut {
            let hint = options_hint(count);
            let message = format!("Choice の選択肢は 2〜5 個です（{count} 個あります）。");
            self.error("D03", el.span, message, hint);
        }
        let values: Option<Vec<&str>> = options.iter().map(|o| o.value("value")?.literal_text()).collect();
        let (Some(d), Some(values)) = (bound, values) else {
            return;
        };
        if let Some(first) = d.value.literal_text().filter(|t| !t.is_empty())
            && count > 0
            && !values.contains(&first)
        {
            let message = format!(
                "「{}」の初めの値「{}」が、選択肢にありません。",
                self.text(d.name),
                shown(first)
            );
            self.error_with("D03", d.value.span, message, |c| {
                let otherwise = "選んでいない状態で始めるなら \"\" にします".to_owned();
                c.perhaps(first, values, d.value.span, otherwise)
            });
        }
    }

    fn send(&mut self, el: &'a Element) {
        let starts = |e: &Element| {
            e.value("starts")
                .is_some_and(|v| v.literal() != Some(&Value::Flag(false)))
        };
        let primary = |e: &Element| e.value("style").is_none_or(|v| v.literal_text() == Some("primary"));
        self.sends.push(el);
        let count = self.sends.len();
        if count > limits::SENDS {
            let message = format!("会話に送るボタンは {} つまでです。", limits::SENDS);
            self.error(
                "D04",
                el.span,
                message,
                "選ぶものは Choice にまとめ、送るボタンは 1 つにします",
            );
            // Its text is not looked through: there may be as many as there are steps.
            return;
        }
        if primary(el) && self.sends.iter().filter(|e| primary(e)).count() > 1 {
            self.error(
                "D04",
                el.span,
                "主のボタンは 1 つだけです。",
                "もう片方に style=\"secondary\" を付けます",
            );
        }
        if starts(el) && self.sends.iter().filter(|e| starts(e)).count() > 1 {
            self.error(
                "D04",
                el.span,
                "引いて送るもの（starts）は 1 つだけです。",
                "もう片方の starts を外します",
            );
        }
        if let Some(text) = el.value("text")
            && let Some(runs) = self.runs(text)
        {
            let (message, hint) = runs.problem();
            self.error("D21", text.span, message, hint);
        }
        if !starts(el)
            && let Some(text) = el.value("text")
            && let Some(work) = asks_for_work(&self.said(text))
        {
            let message = format!("「{work}」と頼む文が、1 回押すだけで送れます。");
            self.warn(
                "D16",
                el.span,
                message,
                "作業を始める文なら starts を付けます（引いて送る形になります）",
            );
        }
    }

    /// What would run the text `e` makes, by what is written of it.
    fn runs(&self, e: &'a Expr) -> Option<Runs> {
        let openings = self.openings(e, &Openings::from([Opening::Blank]), 0, &mut HashMap::new());
        openings.into_iter().find_map(Opening::end)
    }

    /// How a text may start that has started as one of `from` and goes on with `e`, by what is written: a value that is
    /// calculated is taken for words, as `program::check` tries what comes of it. `known` has what was found of a name.
    fn openings(
        &self,
        e: &'a Expr,
        from: &Openings,
        depth: u32,
        known: &mut HashMap<(Name, Openings), Openings>,
    ) -> Openings {
        let (open, mut out): (Openings, Openings) = from.iter().partition(|o| o.is_open());
        if open.is_empty() {
            return out;
        }
        let depth = depth + 1;
        let words = || Openings::from([Opening::Words]);
        let read = match &e.kind {
            // Names go through as many others as there are.
            _ if depth > limits::CALLS => words(),
            ExprKind::Literal(Value::Text(text)) => open.iter().map(|o| o.read(text)).collect(),
            ExprKind::Template(parts) => parts
                .iter()
                .fold(open, |from, part| self.openings(part, &from, depth, known)),
            ExprKind::Binary(Operator::Add, two) => two
                .iter()
                .fold(open, |from, part| self.openings(part, &from, depth, known)),
            ExprKind::Binary(Operator::Or | Operator::And, two) => {
                let mut either = self.openings(&two[0], &open, depth, known);
                either.extend(self.openings(&two[1], &open, depth, known));
                either
            }
            ExprKind::If(three) => {
                let mut either = self.openings(&three[1], &open, depth, known);
                either.extend(self.openings(&three[2], &open, depth, known));
                either
            }
            ExprKind::Name(_) | ExprKind::Call(_) => match self.behind(e) {
                None => words(),
                Some((name, value)) => {
                    let key = (name, open);
                    match known.get(&key) {
                        Some(found) => found.clone(),
                        None => {
                            // Of a function that calls itself (an error of its own), while it is looked at.
                            known.insert(key.clone(), words());
                            let found = self.openings(value, &key.1, depth, known);
                            known.insert(key, found.clone());
                            found
                        }
                    }
                }
            },
            _ => words(),
        };
        out.extend(read);
        out
    }

    /// The value a name is declared as, or what a function of the text gives.
    fn behind(&self, e: &'a Expr) -> Option<(Name, &'a Expr)> {
        match &e.kind {
            ExprKind::Name(name) if self.local(*name).is_none() => self
                .declared(*name)
                .filter(|d| matches!(d.keyword, Keyword::Let | Keyword::Data))
                .map(|d| (*name, &d.value)),
            ExprKind::Call(call) => match &self.own_function(call)?.body {
                Body::Value(body) => Some((call.name, body)),
                Body::Part(_) => None,
            },
            _ => None,
        }
    }

    /// The words written in `e`, and in the values it names.
    fn said(&self, e: &'a Expr) -> String {
        let mut out = String::new();
        let mut seen: HashSet<Name> = HashSet::new();
        let mut left = vec![e];
        while let Some(e) = left.pop() {
            if let Some(text) = e.literal_text() {
                out.push_str(text);
                // What is between two pieces is a value: it does not end a sentence, and "。" would.
                out.push('。');
            }
            if let ExprKind::Name(name) = e.kind
                && seen.insert(name)
                && let Some(d) = self
                    .declared(name)
                    .filter(|d| matches!(d.keyword, Keyword::Let | Keyword::Data))
            {
                left.push(&d.value);
            }
            left.extend(e.under());
        }
        out
    }

    fn figure(&mut self, el: &'a Element, part: &'static Part, place: &Place) {
        let data = match part.name {
            "BarChart" | "DonutChart" => el.value("data"),
            "FunnelChart" => el.value("stages"),
            _ => None,
        };
        let count = match data {
            Some(e) => self.numbers(e),
            None => None,
        };
        if let Some(count) = count.filter(|n| *n <= 3) {
            let message = format!("数が {count} つだけの図です。");
            self.warn("D06", el.span, message, "3 つ以下なら文か Value で書きます");
        }
        if !place.source && el.attribute("source").is_none() {
            let hint = "コマンド・ファイル・URL を source に書きます";
            self.warn("D07", el.span, "数の出どころ（source）がありません。", hint);
        }
    }

    /// How many numbers a written list of records has.
    fn numbers(&mut self, e: &'a Expr) -> Option<usize> {
        let e = match e.kind {
            ExprKind::Name(name) => &self.declared(name)?.value,
            _ => e,
        };
        let ExprKind::List(items) = &e.kind else { return None };
        if !self.spend_on(items.len() * FIELDS_STEP, e.span) {
            return None;
        }
        let mut count = 0;
        for item in items {
            let ExprKind::Record(fields) = &item.kind else {
                return None;
            };
            count += fields.iter().filter(|(_, v)| v.literal_number().is_some()).count();
        }
        Some(count)
    }

    /// The rules of the parts together, once all of them are followed.
    pub(super) fn rules(&mut self, root: &'a Element) {
        if self.over {
            return;
        }
        if let Some(theme) = root.attribute("theme").filter(|_| !self.art && !self.document.lost) {
            let message = "theme（地の色）は、絵・立体・音のあるカードだけに付きます。";
            self.warn(
                "D20",
                theme.span,
                message,
                "theme を消します。ほかのカードは、画面の地の色のまま出ます",
            );
        }
        let actions = [self.sends.first(), self.sends.get(1)];
        if let ([Some(_), Some(second)], true) = (actions, self.inputs.is_empty()) {
            let span = second.span;
            self.warn(
                "D04",
                span,
                "選択肢ごとにボタンを並べています。",
                "Choice と Send 1 つにすると、送る前に見比べられます",
            );
        }
        self.other_choices(root);
        // What could not be read, or names nothing, may be where a name is meant.
        let astray = self.problems.iter().any(|p| matches!(p.code, "T01" | "T10"));
        if self.document.lost || astray {
            return;
        }
        let reached = self.uses.reached(root);
        let mut said = HashSet::new();
        let mut unused = Vec::new();
        for input in &self.inputs {
            let sound = &*input.element.name == "Sound";
            if !sound && !reached.contains(&input.state) && said.insert(input.state) {
                unused.push((input.span, &input.element.name, self.text(input.state)));
            }
        }
        let send = !self.sends.is_empty();
        for (span, part, name) in unused {
            let hint = if send {
                format!("Send の text に ${{{name}}} を入れるか、計算に使います")
            } else {
                "計算に使うか、Send で会話に送ります".to_owned()
            };
            self.error(
                "D10",
                span,
                format!("<{part}> の「{name}」を動かしても、何も変わりません。"),
                hint,
            );
        }
        let bound: HashSet<Name> = self.inputs.iter().map(|i| i.state).collect();
        for d in &self.document.declarations {
            if !reached.contains(&d.name) && !bound.contains(&d.name) {
                let message = format!("「{}」を使っていません。", self.text(d.name));
                self.warn("D11", d.span, message, "要らなければ消します");
            }
        }
    }

    /// Finds where a Choice's options are told apart with one of them left for last: whatever the person writes for
    /// 「その他」 is taken for that one.
    fn other_choices(&mut self, root: &'a Element) {
        let mut choices: HashMap<Name, Vec<&'a str>> = HashMap::new();
        for input in self.inputs.iter().filter(|i| &*i.element.name == "Choice") {
            let text = self.globals[input.state.index()]
                .as_ref()
                .is_some_and(|g| matches!(g.ty, Type::Text));
            let options = written_options(input.element)
                .and_then(|all| all.iter().map(|o| o.value("value")?.literal_text()).collect());
            if let (true, Some(options)) = (text, options) {
                choices.insert(input.state, options);
            }
        }
        if choices.is_empty() {
            return;
        }
        let mut found = Vec::new();
        for d in &self.document.declarations {
            chains(&d.value, &choices, &mut found);
        }
        element_chains(root, &choices, &mut found);
        for (span, state, last) in found {
            let name = self.text(state);
            let message = format!("「{name}」で「その他」を選ぶと、「{last}」のときの値になります。");
            let hint = format!("{name} == \"{last}\" も条件に書き、最後に、どれでもないときの値を書きます");
            self.warn("D19", span, message, hint);
        }
    }
}

/// The options of a part when each is written there, not repeated nor shown on a condition.
fn written_options(el: &Element) -> Option<Vec<&Element>> {
    let options = el.children.iter().filter(|c| !matches!(c, Child::Words(..)));
    options
        .map(|c| match c {
            Child::Part(e) if &*e.name == "Option" => Some(e),
            _ => None,
        })
        .collect()
}

/// How to mend a Choice that has not 2 to 5 options.
pub(crate) fn options_hint(count: usize) -> &'static str {
    if count > 5 {
        "Select を使います"
    } else {
        "選択肢を足すか、選ばせずに Send だけにします"
    }
}

/// How to mend a drawing that is higher than TALL.
pub(crate) fn too_tall() -> String {
    format!(
        "height を width の {} 倍までにします。長い一覧は、絵でなく Rows か DataTable で書きます",
        limits::TALL
    )
}

type Found<'a> = Vec<(Span, Name, &'a str)>;

fn element_chains<'a>(el: &'a Element, choices: &HashMap<Name, Vec<&'a str>>, found: &mut Found<'a>) {
    for a in &el.attributes {
        // How the chosen one is made to stand out: another choice is simply not it.
        let takes = el.part.and_then(|p| p.attribute(&a.name)).map(|a| a.takes);
        let look = matches!(takes, Some(Takes::Word(_) | Takes::Color))
            || matches!(&*a.name, "opacity" | "width" | "dash" | "radius" | "size");
        if !look {
            chains(&a.value, choices, found);
        }
    }
    for child in &el.children {
        match child {
            Child::Part(e) => element_chains(e, choices, found),
            Child::Value(e) => chains(e, choices, found),
            Child::Words(..) => {}
        }
    }
}

/// `state == "option"`, in either order.
fn compared(e: &Expr) -> Option<(Name, &str)> {
    let ExprKind::Binary(Operator::Equal, two) = &e.kind else {
        return None;
    };
    match (&two[0].kind, &two[1].kind) {
        (ExprKind::Name(name), _) => Some((*name, two[1].literal_text()?)),
        (_, ExprKind::Name(name)) => Some((*name, two[0].literal_text()?)),
        _ => None,
    }
}

fn chains<'a>(e: &'a Expr, choices: &HashMap<Name, Vec<&'a str>>, found: &mut Found<'a>) {
    if let ExprKind::Lambda(lambda) = &e.kind
        && let Body::Part(body) = &lambda.body
    {
        element_chains(body, choices, found);
    }
    let start = match &e.kind {
        ExprKind::If(three) => compared(&three[0]).filter(|(name, _)| choices.contains_key(name)),
        _ => None,
    };
    let Some((state, _)) = start else {
        for under in e.under() {
            chains(under, choices, found);
        }
        return;
    };
    let mut told = Vec::new();
    let mut last = e;
    while let ExprKind::If(three) = &last.kind {
        let Some((_, option)) = compared(&three[0]).filter(|(name, _)| *name == state) else {
            break;
        };
        told.push(option);
        chains(&three[1], choices, found);
        last = &three[2];
    }
    chains(last, choices, found);
    let left: Vec<&str> = choices[&state].iter().copied().filter(|o| !told.contains(o)).collect();
    if let [only] = left.as_slice() {
        found.push((e.span, state, only));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_asks_for_work() {
        for (text, expected) in [
            ("案 A で実装してください。", Some("実装して")),
            ("実装して", Some("実装して")),
            ("直して", Some("直して")),
            ("A を直してください。", Some("直して")),
            ("上限 3 秒で待つようにしてください。", Some("ようにして")),
            ("この値で実装する", Some("実装する")),
            ("消してほしい", Some("消して")),
            ("修正をお願いします", Some("修正をお願いします")),
            ("案 A で進めてください。", None),
            ("確かめました：起動、通知。", None),
            ("実装しました", None),
            ("もう直しています", None),
            ("A を選びました", None),
        ] {
            assert_eq!(asks_for_work(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn paths() {
        for d in [
            "M0 0",
            "M0 0 L10 10",
            "M165 68 L165 30 L60 30 M188 68 L188 48 L60 48",
            "m1-2.5.5.5z",
            "M0,0 10,10 20,0 Z",
            "M0 0 A5 5 0 01 10 10",
            "M0 0 C1 2 3 4 5 6 7 8 9 10 11 12",
            " M 1e2 -.5 H 3 V4 Q1 1 2 2 T 3 3 S 1 2 3 4",
        ] {
            assert!(is_path(d), "{d}");
        }
        for d in [
            "",
            "10 10 L5 5",
            "M",
            "M1",
            "M0 0 L1",
            "M0 0 X1 1",
            "M0 0 url(#a)",
            "M0 0 Z1",
            "M0 0 A5 5 0 2 1 1 1",
            "M0 0 L1 1あ",
        ] {
            assert!(!is_path(d), "{d}");
        }
    }
}
