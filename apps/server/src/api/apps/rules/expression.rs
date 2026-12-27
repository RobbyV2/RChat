//! A bounded precedence parser. Parse and type-check both operands before
//! using either result, so negation and short circuiting cannot swallow errors.
use super::operations::{Check, Kind, Term};
use super::{Actor, ApiError, Result, named};
use serde_json::Value;
use std::borrow::Cow;

#[derive(Clone, Copy)]
pub(super) enum GrantScope {
    Disabled,
    New,
    Existing,
}

pub(super) struct Scope<'a> {
    pub def: Option<&'a Value>,
    pub coll: &'a Value,
    pub actor: Option<&'a Actor>,
    pub author: &'a str,
    pub values: &'a Value,
    pub old: Option<&'a Value>,
    pub signal: bool,
    pub record_grants: GrantScope,
}

impl<'a> Scope<'a> {
    pub(super) fn schema(def: &'a Value, coll: &'a Value) -> Self {
        Self {
            def: Some(def),
            coll,
            actor: None,
            author: "",
            values: &Value::Null,
            old: None,
            signal: false,
            record_grants: if coll.is_object() {
                GrantScope::Existing
            } else {
                GrantScope::Disabled
            },
        }
    }

    pub(super) fn row(
        def: &'a Value,
        coll: &'a Value,
        actor: &'a Actor,
        author: &'a str,
        values: &'a Value,
    ) -> Self {
        Self {
            actor: Some(actor),
            author,
            values,
            ..Self::schema(def, coll)
        }
    }

    #[cfg(test)]
    pub(super) fn untyped(actor: &'a Actor, author: &'a str, values: &'a Value) -> Self {
        Self {
            def: None,
            ..Self::row(&Value::Null, &Value::Null, actor, author, values)
        }
    }

    pub(super) fn test(&self, value: &Value, field: &str) -> Result<bool> {
        let source = value
            .as_str()
            .ok_or_else(|| ApiError::invalid("Expected a rule.", field))?;
        self.evaluate(source)
            .map_err(|message| ApiError::invalid(message, field))
    }

    pub(super) fn evaluate(&self, source: &str) -> Check<bool> {
        if source.len() > 8192 || source.chars().count() > 2048 || source.contains('\0') {
            return Err("A rule needs at most 2048 characters and no NUL.");
        }
        if self.actor.is_some_and(|actor| actor.name.is_empty()) {
            return Err("Expected a member.");
        }
        let mut parser = Parser {
            scope: self,
            rest: source,
            nodes: 0,
            grants: 0,
        };
        let result = parser.expr(1, 0)?;
        parser.space();
        if !parser.rest.is_empty() {
            return Err("Unexpected text after the rule.");
        }
        result.truth()
    }
}

struct Parser<'a, 's> {
    scope: &'s Scope<'a>,
    rest: &'s str,
    nodes: u16,
    grants: u8,
}

impl<'a, 's> Parser<'a, 's> {
    fn space(&mut self) {
        loop {
            self.rest = self.rest.trim_start();
            if !self.rest.starts_with('#') {
                return;
            }
            self.rest = self.rest.split_once('\n').map_or("", |(_, tail)| tail);
        }
    }

    fn take(&mut self, token: &str) -> bool {
        self.space();
        if let Some(next) = self.rest.strip_prefix(token) {
            self.rest = next;
            return true;
        }
        false
    }

    fn need(&mut self, token: &str) -> Check<()> {
        if self.take(token) {
            Ok(())
        } else {
            Err("Missing punctuation in rule.")
        }
    }

    fn count(&mut self) -> Check<()> {
        self.nodes += 1;
        if self.nodes > 256 {
            Err("Use at most 256 parts in a rule.")
        } else {
            Ok(())
        }
    }

    fn identifier(&mut self) -> Check<&'s str> {
        self.space();
        if !self.rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return Err("Expected a name.");
        }
        let end = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let (name, tail) = self.rest.split_at(end);
        self.rest = tail;
        Ok(name)
    }

    fn string(&mut self) -> Check<String> {
        self.need("\"")?;
        let mut text = String::new();
        let mut chars = self.rest.chars();
        for _ in 0..=256 {
            match chars.next() {
                Some('"') => {
                    self.rest = chars.as_str();
                    return Ok(text);
                }
                Some('\\') => match chars.next() {
                    Some(c @ ('"' | '\\')) => text.push(c),
                    Some('n') => text.push('\n'),
                    _ => return Err("Invalid string escape."),
                },
                Some(c) if !c.is_control() => text.push(c),
                _ => return Err("Invalid string literal."),
            }
        }
        Err("Use at most 256 characters in a rule string.")
    }

    fn number(&mut self) -> Check<Term<'a>> {
        let mut end = self.rest.bytes().take_while(u8::is_ascii_digit).count();
        if self.rest[end..].starts_with('.') {
            let digits = self.rest[end + 1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            if digits == 0 {
                return Err("Expected digits after the decimal point.");
            }
            end += digits + 1;
        }
        let (literal, rest) = self.rest.split_at(end);
        self.rest = rest;
        let number = literal.parse::<f64>().map_err(|_| "Invalid number.")?;
        if number > super::fields::MAX_NUMBER {
            return Err("Number out of range.");
        }
        Ok(Term::new(Kind::Number, number))
    }

    fn operator(&mut self) -> Option<(&'static str, u8)> {
        self.space();
        for (op, precedence) in [
            ("||", 1),
            ("&&", 2),
            ("==", 3),
            ("!=", 3),
            ("<=", 3),
            (">=", 3),
            ("<", 3),
            (">", 3),
            ("in", 3),
            ("+", 4),
            ("-", 4),
        ] {
            if let Some(tail) = self.rest.strip_prefix(op) {
                if op == "in" && tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                    return None;
                }
                return Some((op, precedence));
            }
        }
        None
    }

    fn expr(&mut self, min: u8, depth: u8) -> Check<Term<'a>> {
        if depth >= 16 {
            return Err("A rule may be at most 16 levels deep.");
        }
        self.count()?;
        let mut left = self.atom(depth + 1)?;
        let mut compared = false;
        while let Some((op, precedence)) = self.operator() {
            if precedence < min {
                break;
            }
            if precedence == 3 && compared {
                return Err("Comparisons do not chain. Use && between them.");
            }
            compared = precedence == 3;
            self.count()?;
            self.rest = &self.rest[op.len()..];
            let right = self.expr(precedence + 1, depth + 1)?;
            left = left.binary(op, right)?;
            if left.height > 16 {
                return Err("A rule may be at most 16 levels deep.");
            }
        }
        if left.height > 16 {
            return Err("A rule may be at most 16 levels deep.");
        }
        Ok(left)
    }

    fn arguments(&mut self, end: &str, max: usize, depth: u8) -> Check<Vec<Term<'a>>> {
        let mut items = Vec::new();
        if self.take(end) {
            return Ok(items);
        }
        loop {
            if items.len() >= max {
                return Err("Too many items in the rule.");
            }
            items.push(self.expr(1, depth)?);
            if self.take(end) {
                return Ok(items);
            }
            self.need(",")?;
        }
    }

    fn atom(&mut self, depth: u8) -> Check<Term<'a>> {
        if self.take("!") {
            return self.expr(5, depth)?.unary("!");
        }
        if self.take("-") {
            return self.expr(5, depth)?.unary("-");
        }
        if self.take("(") {
            let term = self.expr(1, depth)?;
            self.need(")")?;
            return Ok(term);
        }
        if self.take("[") {
            return Term::list(self.arguments("]", 64, depth)?);
        }
        if self.rest.starts_with('"') {
            return Ok(Term::new(Kind::Literal, self.string()?));
        }
        if self.rest.starts_with(|c: char| c.is_ascii_digit()) {
            return self.number();
        }
        let name = self.identifier()?;
        match name {
            "true" | "false" => Ok(Term::new(Kind::Boolean, name == "true")),
            "null" => Ok(Term::new(Kind::Null, Value::Null)),
            "now" => Ok(Term::new(Kind::Time, self.scope.actor.map(|a| a.now))),
            "me" => self.member(),
            _ if self.take("(") => Term::function(name, &self.arguments(")", 2, depth)?),
            _ => self.path(name),
        }
    }

    fn member(&mut self) -> Check<Term<'a>> {
        let actor = self.scope.actor;
        if !self.take(".") {
            return Ok(Term::new(Kind::Member, actor.map(|a| a.name.as_str())));
        }
        let property = self.identifier()?;
        let answer = match property {
            "id" => return Ok(Term::new(Kind::Member, actor.map(|a| a.name.as_str()))),
            "member" => actor.is_none_or(|a| !a.remote && a.link.is_none()),
            "link" => {
                self.need("(")?;
                let name = self.string()?;
                self.need(")")?;
                if !self
                    .scope
                    .def
                    .is_some_and(|def| named(&def["links"], &name).is_some())
                {
                    return Err("Unknown app link.");
                }
                actor.and_then(|a| a.link.as_deref()) == Some(name.as_str())
            }
            "guest" => false,
            "owner" => actor.is_some_and(|a| a.owner),
            "admin" => actor.is_some_and(|a| a.manager),
            "can" => self.permission()?,
            "role" => {
                self.need("(")?;
                let name = self.string()?;
                self.need(")")?;
                if !super::definition::role_name(&name)
                    || self
                        .scope
                        .def
                        .is_some_and(|def| named(&def["roles"], &name).is_none())
                {
                    return Err("Unknown app role.");
                }
                actor.is_some_and(|a| a.roles.contains(&name))
            }
            _ => return Err("Unsupported member permission."),
        };
        Ok(Term::new(Kind::Boolean, answer))
    }

    fn permission(&mut self) -> Check<bool> {
        let scope = self.scope;
        if scope.signal || matches!(scope.record_grants, GrantScope::Disabled) {
            return Err("Privileges need an existing record.");
        }
        self.grants += 1;
        if self.grants > 8 {
            return Err("Use at most eight privilege checks in one rule.");
        }
        self.need("(")?;
        let name = self.string()?;
        if !scope.def.is_some_and(|def| super::privilege(def, &name)) {
            return Err("Unknown app privilege.");
        }
        if self.take(",") {
            self.count()?;
            let mut key = self.identifier()?;
            if key == "record" {
                self.need(".")?;
                key = self.identifier()?;
            }
            if key != "id" {
                return Err("A privilege may only be checked on this record.");
            }
        }
        self.need(")")?;
        if matches!(scope.record_grants, GrantScope::New) {
            // No direct grants can exist yet, even if a client id is reused.
            return Ok(false);
        }
        let Some(actor) = scope.actor else {
            return Ok(false);
        };
        // An omitted record binding is an evaluation error even under !.
        let id = actor
            .record
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or("Missing record for privilege check.")?;
        Ok(actor.grants.allows(Some(id), &name))
    }

    fn path(&mut self, first: &'s str) -> Check<Term<'a>> {
        let scope = self.scope;
        let mut values = scope.values;
        let mut key = match first {
            "record" | "old" if !scope.signal => {
                if first == "old" {
                    values = scope
                        .old
                        .ok_or("Old values are only available on updates.")?;
                }
                self.need(".")?;
                self.identifier()?
            }
            "args" if scope.signal => {
                self.need(".")?;
                self.identifier()?
            }
            "record" | "old" | "args" | "it" | "route" => return Err("Unavailable rule scope."),
            _ => first,
        };
        if key == "author" && !scope.signal {
            if scope.actor.is_some() && scope.author.is_empty() {
                return Err("Missing record author.");
            }
            return Ok(Term::new(Kind::Member, scope.author));
        }

        let mut fields = &scope.coll["fields"];
        for height in 1..=16 {
            let field = named(fields, key);
            if scope.def.is_some() && field.is_none() {
                return Err("Unknown field in rule.");
            }
            values = match values.get(key) {
                Some(value) => value,
                None if scope.def.is_some() => &Value::Null,
                None => return Err("Unknown field in rule."),
            };
            if !self.take(".") {
                let ty = match field {
                    Some(field) => Kind::field(field, 0)?,
                    None => Kind::infer(values)?,
                };
                return Ok(Term {
                    ty,
                    value: Cow::Borrowed(values),
                    height,
                });
            }
            self.count()?;
            match field {
                Some(field) if field["type"] == "object" => fields = &field["fields"],
                None if values.is_object() => (),
                _ => return Err("Only object fields can be followed in this rule."),
            }
            key = self.identifier()?;
        }
        Err("A field path is too deep.")
    }
}
