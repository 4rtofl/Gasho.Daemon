// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Which names a value or a part uses: what a change of a state reaches.
use std::collections::{HashMap, HashSet};

use crate::syntax::*;

pub(super) struct Uses<'a> {
    document: &'a Document,
    /// The functions the text makes, by name.
    functions: HashMap<Name, &'a Lambda>,
    /// Whether a function that returns parts uses what it is given (its place) otherwise than to bind it.
    given: HashMap<(Name, usize), bool>,
}

impl<'a> Uses<'a> {
    pub fn new(document: &'a Document) -> Uses<'a> {
        let functions = document
            .declarations
            .iter()
            .filter_map(|d| Some((d.name, d.lambda()?)))
            .collect();
        Uses {
            document,
            functions,
            given: HashMap::new(),
        }
    }

    /// The names `e` uses, in no order.
    pub fn of(&mut self, e: &'a Expr) -> HashSet<Name> {
        let mut out = HashSet::new();
        self.expr(e, &mut Vec::new(), &mut out);
        out
    }

    /// Every name the parts under `root` use, through the declarations they use.
    pub fn reached(&mut self, root: &'a Element) -> HashSet<Name> {
        let mut out = HashSet::new();
        self.element(root, &mut Vec::new(), &mut out);
        let mut left: Vec<Name> = out.iter().copied().collect();
        while let Some(name) = left.pop() {
            for d in self.document.declarations.iter().filter(|d| d.name == name) {
                for used in self.of(&d.value) {
                    if out.insert(used) {
                        left.push(used);
                    }
                }
            }
        }
        out
    }

    fn expr(&mut self, e: &'a Expr, bound: &mut Vec<Name>, out: &mut HashSet<Name>) {
        match &e.kind {
            ExprKind::Name(name) if !bound.contains(name) => {
                out.insert(*name);
            }
            ExprKind::Call(call) => {
                if self.functions.contains_key(&call.name) {
                    out.insert(call.name);
                }
            }
            ExprKind::Lambda(lambda) => {
                let start = bound.len();
                bound.extend(&lambda.parameters);
                match &lambda.body {
                    Body::Value(body) => self.expr(body, bound, out),
                    Body::Part(body) => self.element(body, bound, out),
                }
                bound.truncate(start);
                return;
            }
            _ => {}
        }
        for under in e.under() {
            self.expr(under, bound, out);
        }
    }

    fn element(&mut self, el: &'a Element, bound: &mut Vec<Name>, out: &mut HashSet<Name>) {
        for a in el.attributes.iter().filter(|a| &*a.name != "bind") {
            self.expr(&a.value, bound, out);
        }
        let start = bound.len();
        bound.extend(el.item.iter().flat_map(|(item, index)| [*item, *index]));
        for child in &el.children {
            match child {
                Child::Words(..) => {}
                Child::Part(e) => self.element(e, bound, out),
                Child::Value(e) => match &e.kind {
                    ExprKind::Call(call) if self.returns_parts(call.name) => {
                        out.insert(call.name);
                        for (i, argument) in call.arguments.iter().enumerate() {
                            // A state given only to be bound is not used by that.
                            if !matches!(argument.kind, ExprKind::Name(_)) || self.uses_given(call.name, i) {
                                self.expr(argument, bound, out);
                            }
                        }
                    }
                    _ => self.expr(e, bound, out),
                },
            }
        }
        bound.truncate(start);
    }

    fn returns_parts(&self, function: Name) -> bool {
        self.functions
            .get(&function)
            .is_some_and(|l| matches!(l.body, Body::Part(_)))
    }

    fn uses_given(&mut self, function: Name, place: usize) -> bool {
        if let Some(known) = self.given.get(&(function, place)) {
            return *known;
        }
        // Of a function that calls itself (an error of its own), the answer while it is looked for.
        self.given.insert((function, place), true);
        let Some(lambda) = self.functions.get(&function).copied() else {
            return true;
        };
        let (Body::Part(body), Some(name)) = (&lambda.body, lambda.parameters.get(place)) else {
            return true;
        };
        let mut out = HashSet::new();
        self.element(body, &mut Vec::new(), &mut out);
        let uses = out.contains(name);
        self.given.insert((function, place), uses);
        uses
    }
}
