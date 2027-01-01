// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What changes with what: through every name a value uses, whichever of them is declared first.
use std::collections::HashSet;

use crate::syntax::*;

/// The names a value or a part uses, its functions' too. Those given inside of it (`given`) are among them: a name may
/// be both.
#[derive(Default)]
pub(crate) struct Used {
    pub names: HashSet<Name>,
    pub given: HashSet<Name>,
}

impl Used {
    pub fn expr(&mut self, e: &Expr) {
        let mut left = vec![e];
        while let Some(e) = left.pop() {
            match &e.kind {
                ExprKind::Name(name) => {
                    self.names.insert(*name);
                }
                ExprKind::Call(call) if call.function.is_none() => {
                    self.names.insert(call.name);
                }
                ExprKind::Lambda(lambda) => {
                    self.given.extend(&lambda.parameters);
                    if let Body::Part(body) = &lambda.body {
                        self.element(body);
                    }
                }
                _ => {}
            }
            left.extend(e.under());
        }
    }

    pub fn element(&mut self, el: &Element) {
        for a in &el.attributes {
            self.expr(&a.value);
        }
        self.given
            .extend(el.item.iter().flat_map(|(item, index)| [*item, *index]));
        for child in &el.children {
            match child {
                Child::Words(..) => {}
                Child::Part(e) => self.element(e),
                Child::Value(e) => self.expr(e),
            }
        }
    }
}

/// By name: whether it changes with one of the declarations `from` takes. A name a function gives itself is taken for
/// the declared one of the same name: it may only be said to change where it does not.
pub(crate) fn reached(document: &Document, from: impl Fn(&Declaration) -> bool) -> Vec<bool> {
    // By name: the declarations that use it.
    let mut users: Vec<Vec<Name>> = vec![Vec::new(); document.names.len()];
    let mut out = vec![false; document.names.len()];
    let mut left = Vec::new();
    for d in &document.declarations {
        let mut used = Used::default();
        used.expr(&d.value);
        for name in used.names {
            users[name.index()].push(d.name);
        }
        if from(d) {
            left.push(d.name);
        }
    }
    while let Some(name) = left.pop() {
        if !std::mem::replace(&mut out[name.index()], true) {
            left.extend(&users[name.index()]);
        }
    }
    out
}

/// What a text reads from the app (`live`), as `check` sees it: nothing of it is known yet.
pub(crate) struct Unread {
    any: bool,
    /// By name: whether it hangs on it.
    names: Vec<bool>,
    declared: Vec<bool>,
}

impl Unread {
    pub fn new(document: &Document) -> Unread {
        let mut declared = vec![false; document.names.len()];
        for d in &document.declarations {
            declared[d.name.index()] = true;
        }
        Unread {
            any: document.declarations.iter().any(|d| d.keyword == Keyword::Live),
            names: reached(document, |d| d.keyword == Keyword::Live),
            declared,
        }
    }

    /// Whether what is `used` may hang on it. What a name given around it is, is not known.
    pub fn is_in(&self, used: &Used) -> bool {
        let given = |name: &Name| !self.declared[name.index()] && !used.given.contains(name);
        self.any && used.names.iter().any(|name| self.names[name.index()] || given(name))
    }
}
