use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A value that must not reach a response, a header, an outgoing request or a log: a key, a
/// token, a password or a pepper. It has no serializer and no `Display`, and its `Debug` shows
/// nothing. Code that needs the value reads it with `expose` where it uses it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T = String>(T);

impl<T> Secret<T> {
    pub fn new(value: T) -> Secret<T> {
        Secret(value)
    }

    pub fn expose(&self) -> &T {
        &self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Secret {
        Secret(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Secret {
        Secret(value.to_string())
    }
}

impl<T> std::fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Secret<T>, D::Error> {
        T::deserialize(d).map(Secret)
    }
}

/// A secret handed to its owner once, in the response that makes it: a temporary password, a
/// new token. It serializes as its text, so only a response body can carry it. It has no
/// `Display`, and its `Debug` shows nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Handed(String);

impl Handed {
    pub fn new(value: String) -> Handed {
        Handed(value)
    }

    pub fn expose(&self) -> &String {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Handed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handed(..)")
    }
}

impl Serialize for Handed {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{Handed, Secret};

    #[test]
    fn a_handed_secret_reaches_only_a_serialized_answer() {
        let h = Handed::new("abcd-efgh".to_string());
        assert_eq!(format!("{h:?}"), "Handed(..)");
        assert_eq!(serde_json::to_string(&h).expect("json"), "\"abcd-efgh\"");
        assert_eq!(h.expose(), "abcd-efgh");
    }

    #[test]
    fn a_secret_shows_nothing_of_itself() {
        let s = Secret::new("hunter2".to_string());
        assert_eq!(format!("{s:?}"), "Secret(..)");
        assert_eq!(s.expose(), "hunter2");
        let read: Secret = serde_json::from_str("\"x\"").expect("decodes");
        assert_eq!(read.into_inner(), "x");
    }
}
