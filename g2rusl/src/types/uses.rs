// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Which names a value or a part uses: what a change of a state reaches.
use std::collections::{HashMap, HashSet};

use crate::limits;
use crate::syntax::*;

pub(super) struct Uses<'a> {
    /// What is declared by a name: twice by an error.
    declared: HashMap<Name, Vec<&'a Declaration>>,
    /// What a function that returns parts uses otherwise than to bind it, what it is given among it. None while it is
    /// looked for.
    within: HashMap<Name, Option<HashSet<Name>>>,
    /// The functions being looked through.
    depth: u32,
}

impl<'a> Uses<'a> {
    pub fn new(document: &'a Document) -> Uses<'a> {
        let mut declared: HashMap<Name, Vec<&'a Declaration>> = HashMap::new();
        for d in &document.declarations {
            declared.entry(d.name).or_default().push(d);
        }
        Uses {
            declared,
            within: HashMap::new(),
            depth: 0,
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
            for d in self.declared.get(&name).cloned().unwrap_or_default() {
                for used in self.of(&d.value) {
                    if out.insert(used) {
                        left.push(used);
                    }
                }
            }
        }
        out
    }

    /// The function the text makes of this name: the last one, where there are two.
    fn function(&self, name: Name) -> Option<&'a Lambda> {
        self.declared.get(&name)?.iter().rev().find_map(|d| d.lambda())
    }

    fn expr(&mut self, e: &'a Expr, bound: &mut Vec<Name>, out: &mut HashSet<Name>) {
        match &e.kind {
            ExprKind::Name(name) if !bound.contains(name) => {
                out.insert(*name);
            }
            ExprKind::Call(call) => {
                if self.function(call.name).is_some() {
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
        self.function(function).is_some_and(|l| matches!(l.body, Body::Part(_)))
    }

    fn uses_given(&mut self, function: Name, place: usize) -> bool {
        let Some(lambda) = self.function(function) else {
            return true;
        };
        let (Body::Part(body), Some(name)) = (&lambda.body, lambda.parameters.get(place)) else {
            return true;
        };
        if !self.within.contains_key(&function) {
            // Functions go through as many others as there are.
            if self.depth >= limits::CALLS {
                return true;
            }
            self.within.insert(function, None);
            let mut used = HashSet::new();
            self.depth += 1;
            self.element(body, &mut Vec::new(), &mut used);
            self.depth -= 1;
            self.within.insert(function, Some(used));
        }
        // Of a function that calls itself (an error of its own), it is while it is looked for.
        self.within[&function].as_ref().is_none_or(|used| used.contains(name))
    }
}
