//! Checked operations shared by the definition checker and row evaluator.
//! A missing field keeps its declared type even though its value is null.
use serde_json::Value;
use std::borrow::Cow;

pub(super) type Check<T> = Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind<'a> {
    Null,
    Boolean,
    Number,
    Time,
    Duration,
    Member,
    Role,
    Ref(&'a Value),
    Text,
    Literal,
    Choice(&'a [Value]),
    List(Box<Self>),
    Object,
    Doc,
}

impl<'a> Kind<'a> {
    pub(super) fn field(field: &'a Value, depth: u8) -> Check<Self> {
        if depth > 16 {
            return Err("Field nesting is too deep.");
        }
        Ok(match field["type"].as_str() {
            Some("text" | "markdown") => Self::Text,
            Some("number") => Self::Number,
            Some("time") => Self::Time,
            Some("bool") => Self::Boolean,
            Some("user") => Self::Member,
            Some("role") => Self::Role,
            Some("ref") => Self::Ref(&field["ref"]),
            Some("choice") => {
                let item = Self::Choice(field["choices"].as_array().ok_or("Missing choices.")?);
                if field["multiple"] == true {
                    Self::List(Box::new(item))
                } else {
                    item
                }
            }
            Some("list") => Self::List(Box::new(Self::field(&field["of"], depth + 1)?)),
            Some("object") => Self::Object,
            Some("doc") => Self::Doc,
            _ => return Err("Unknown field type."),
        })
    }

    pub(super) fn infer(value: &Value) -> Check<Self> {
        match value {
            Value::Bool(_) => Ok(Self::Boolean),
            Value::String(s) if !s.contains('\0') => Ok(Self::Text),
            Value::Number(_) if super::fields::number(value).is_some() => Ok(Self::Number),
            Value::Array(list) => {
                let mut kind = Self::Null;
                for item in list {
                    if !matches!(item, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
                        return Err("Expected a list of scalars.");
                    }
                    let ty = Self::infer(item)?;
                    if kind != Self::Null && kind != ty {
                        return Err("Mixed list types.");
                    }
                    kind = ty;
                }
                Ok(Self::List(Box::new(kind)))
            }
            Value::Null => Ok(Self::Null),
            Value::Object(_) => Ok(Self::Object),
            _ => Err("Invalid field value."),
        }
    }

    fn text(&self) -> bool {
        matches!(
            self,
            Self::Text | Self::Literal | Self::Choice(_) | Self::Role
        )
    }

    fn numeric(&self) -> bool {
        matches!(self, Self::Time | Self::Number | Self::Duration)
    }

    fn scalar(&self) -> bool {
        !matches!(self, Self::Object | Self::List(_) | Self::Doc)
    }
}

pub(super) struct Term<'a> {
    pub ty: Kind<'a>,
    pub value: Cow<'a, Value>,
    pub height: u8,
}

impl<'a> Term<'a> {
    pub(super) fn new(ty: Kind<'a>, value: impl Into<Value>) -> Self {
        Self {
            ty,
            value: Cow::Owned(value.into()),
            height: 1,
        }
    }

    pub(super) fn truth(&self) -> Check<bool> {
        if self.ty != Kind::Boolean {
            return Err("Expected a yes-or-no expression.");
        }
        Ok(self.value.as_bool().unwrap_or(false))
    }

    fn boolean(value: bool) -> Self {
        Self::new(Kind::Boolean, value)
    }

    pub(super) fn unary(self, op: &str) -> Check<Self> {
        let mut result = match op {
            "!" => Self::boolean(!self.truth()?),
            "-" if matches!(self.ty, Kind::Number | Kind::Duration) => {
                Self::new(self.ty, self.value.as_f64().map(|x| -x))
            }
            _ => return Err("Invalid unary operation."),
        };
        result.height = self.height + 1;
        Ok(result)
    }

    pub(super) fn binary(self, op: &str, rhs: Self) -> Check<Self> {
        let mut result = match op {
            "&&" | "||" => {
                // Both sides must type-check, even in true || invalid.
                let (left, right) = (self.truth()?, rhs.truth()?);
                Self::boolean(if op == "&&" {
                    left && right
                } else {
                    left || right
                })
            }
            "==" | "!=" => {
                comparable(&self, &rhs)?;
                Self::boolean(equal(&self.value, &rhs.value) == (op == "=="))
            }
            "<" | "<=" | ">" | ">=" if self.ty.numeric() && self.ty == rhs.ty => Self::boolean(
                self.value
                    .as_f64()
                    .zip(rhs.value.as_f64())
                    .is_some_and(|(a, b)| match op {
                        "<" => a < b,
                        "<=" => a <= b,
                        ">" => a > b,
                        _ => a >= b,
                    }),
            ),
            "in" => Self::boolean(rhs.contains(&self)?),
            "+" | "-" => {
                use Kind::*;
                let ty = match (&self.ty, &rhs.ty, op) {
                    (Number, Number, _) => Number,
                    (Duration, Duration, _) | (Time, Time, "-") => Duration,
                    (Time, Duration, _) | (Duration, Time, "+") => Time,
                    _ => return Err("Invalid arithmetic operands."),
                };
                let number = self
                    .value
                    .as_f64()
                    .zip(rhs.value.as_f64())
                    .map(|(a, b)| if op == "+" { a + b } else { a - b });
                Self::new(ty, number)
            }
            _ => return Err("Invalid comparison."),
        };
        result.height = self.height.max(rhs.height) + 1;
        Ok(result)
    }

    pub(super) fn list(items: Vec<Self>) -> Check<Self> {
        if let Some(choice_type) = items.iter().find(|item| matches!(item.ty, Kind::Choice(_))) {
            for item in &items {
                choice(&choice_type.ty, item)?;
            }
        }
        let mut ty = Kind::Null;
        let mut height = 1;
        let mut values = Vec::with_capacity(items.len());
        for item in items {
            if !item.ty.scalar() {
                return Err("Expected a scalar list item.");
            }
            if item.ty != Kind::Null {
                if ty != Kind::Null && ty != item.ty && !(ty.text() && item.ty.text()) {
                    return Err("All list items must have the same type.");
                }
                if ty == Kind::Null {
                    ty = item.ty;
                }
            }
            height = height.max(item.height + 1);
            values.push(item.value.into_owned());
        }
        Ok(Self {
            ty: Kind::List(Box::new(ty)),
            value: Cow::Owned(Value::Array(values)),
            height,
        })
    }

    fn contains(&self, item: &Self) -> Check<bool> {
        let Kind::List(ty) = &self.ty else {
            return Err("Expected a list.");
        };
        if !ty.scalar()
            || !item.ty.scalar()
            || !(**ty == item.ty
                || **ty == Kind::Null
                || item.ty == Kind::Null
                || (ty.text() && item.ty.text()))
        {
            return Err("Wrong list item type.");
        }
        choice(ty, item)?;
        if let (Kind::Choice(choices), Kind::Literal) = (&item.ty, &**ty)
            && self
                .value
                .as_array()
                .is_some_and(|list| list.iter().any(|v| !v.is_null() && !choices.contains(v)))
        {
            return Err("Unknown choice.");
        }
        Ok(!item.value.is_null()
            && self
                .value
                .as_array()
                .is_some_and(|list| list.iter().any(|v| equal(v, &item.value))))
    }

    pub(super) fn function(name: &str, args: &[Self]) -> Check<Self> {
        let mut result = match args {
            [a] if name == "is_set" => Self::boolean(!a.value.is_null()),
            [a] if name == "len" && (a.ty.text() || matches!(a.ty, Kind::List(_))) => Self::new(
                Kind::Number,
                a.value
                    .as_str()
                    .map(|s| s.chars().count())
                    .or_else(|| a.value.as_array().map(Vec::len)),
            ),
            [a] if name == "lower" && a.ty.text() => {
                Self::new(Kind::Text, a.value.as_str().map(str::to_ascii_lowercase))
            }
            [a] if a.ty == Kind::Number && matches!(name, "days" | "hours" | "minutes") => {
                let factor = match name {
                    "days" => 86_400_000.,
                    "hours" => 3_600_000.,
                    _ => 60_000.,
                };
                Self::new(Kind::Duration, a.value.as_f64().map(|n| n * factor))
            }
            [a, b] if name == "contains" && matches!(a.ty, Kind::List(_)) => {
                Self::boolean(a.contains(b)?)
            }
            [a, b] if matches!(name, "starts_with" | "contains") && a.ty.text() && b.ty.text() => {
                Self::boolean(
                    a.value
                        .as_str()
                        .zip(b.value.as_str())
                        .is_some_and(|(s, part)| {
                            if name == "starts_with" {
                                s.starts_with(part)
                            } else {
                                s.contains(part)
                            }
                        }),
                )
            }
            _ => return Err("Unknown function or wrong arguments."),
        };
        result.height = args.iter().map(|a| a.height).max().unwrap_or(0) + 1;
        Ok(result)
    }
}

fn choice(ty: &Kind<'_>, other: &Term<'_>) -> Check<()> {
    if let Kind::Choice(choices) = ty
        && other.ty == Kind::Literal
        && !choices.contains(&other.value)
    {
        return Err("Unknown choice.");
    }
    Ok(())
}

fn comparable(a: &Term<'_>, b: &Term<'_>) -> Check<()> {
    if a.ty == Kind::Doc || b.ty == Kind::Doc {
        return Err("Use is_set on documents.");
    }
    if a.ty == Kind::Null || b.ty == Kind::Null {
        return Ok(());
    }
    if !a.ty.scalar() || !b.ty.scalar() || !(a.ty == b.ty || (a.ty.text() && b.ty.text())) {
        return Err("Cannot compare these types.");
    }
    choice(&a.ty, b)?;
    choice(&b.ty, a)
}

fn equal(a: &Value, b: &Value) -> bool {
    if a.is_number() && b.is_number() {
        a.as_f64() == b.as_f64()
    } else {
        a == b
    }
}
