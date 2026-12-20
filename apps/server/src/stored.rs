//! JSON columns, decoded once where a row is read: into a typed value, or into the fields of
//! an object. Text that is not valid JSON of that shape reads as nothing.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// The column's text as `T`, or `None` when it is not JSON of that shape.
pub fn parse<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_str(text).ok()
}

/// The fields of a JSON object column.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields(Map<String, Value>);

impl Fields {
    /// `None` when the text is not a JSON object.
    pub fn parse(text: &str) -> Option<Fields> {
        parse(text).map(Fields)
    }

    /// No fields when the text is not a JSON object.
    pub fn or_empty(text: &str) -> Fields {
        Fields::parse(text).unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    pub fn into_map(self) -> Map<String, Value> {
        self.0
    }

    pub fn into_value(self) -> Value {
        Value::Object(self.0)
    }
}

pub(crate) use rchat_wire::text_enum;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_reads_as_its_shape_or_nothing() {
        assert_eq!(parse::<Vec<i64>>("[1,2]"), Some(vec![1, 2]));
        assert_eq!(parse::<Vec<i64>>("{\"a\":1}"), None);
        assert_eq!(parse::<Vec<i64>>("nope"), None);
        let fields = Fields::parse("{\"reason\":\"spam\"}").expect("object");
        assert_eq!(fields.get("reason"), Some(&Value::from("spam")));
        assert_eq!(Fields::parse("[1]"), None);
        assert_eq!(Fields::or_empty("null").into_value(), serde_json::json!({}));
    }

    text_enum! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Fruit {
            Apple = "apple",
            Pear = "pear",
        }
    }

    #[test]
    fn a_text_enum_reads_back_every_name_it_writes() {
        assert_eq!(Fruit::ALL, &[Fruit::Apple, Fruit::Pear]);
        for fruit in Fruit::ALL {
            assert_eq!(Fruit::from_text(fruit.as_str()), Some(*fruit));
        }
        assert_eq!(Fruit::Pear.as_str(), "pear");
        assert_eq!(Fruit::from_text("plum"), None);
    }
}
