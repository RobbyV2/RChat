use std::ops::Deref;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A list of at most `N` items. Only `cut`, which drops what is past `N`, and `try_from`,
/// which refuses a longer list, make one; on the wire it is a plain array, and a longer array
/// does not decode.
#[derive(Clone, PartialEq, Eq)]
pub struct Bounded<T, const N: usize>(Vec<T>);

impl<T, const N: usize> Bounded<T, N> {
    pub fn cut(mut items: Vec<T>) -> Bounded<T, N> {
        items.truncate(N);
        Bounded(items)
    }

    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<T: std::fmt::Debug, const N: usize> std::fmt::Debug for Bounded<T, N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl<T, const N: usize> Default for Bounded<T, N> {
    fn default() -> Bounded<T, N> {
        Bounded(Vec::new())
    }
}

impl<T, const N: usize> TryFrom<Vec<T>> for Bounded<T, N> {
    type Error = Vec<T>;

    fn try_from(items: Vec<T>) -> Result<Bounded<T, N>, Vec<T>> {
        match items.len() <= N {
            true => Ok(Bounded(items)),
            false => Err(items),
        }
    }
}

impl<T, const N: usize> Deref for Bounded<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

/// Collecting cuts at `N`, like `cut`.
impl<T, const N: usize> FromIterator<T> for Bounded<T, N> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Bounded<T, N> {
        Bounded(items.into_iter().take(N).collect())
    }
}

impl<T, const N: usize> IntoIterator for Bounded<T, N> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<T: PartialEq, const N: usize> PartialEq<Vec<T>> for Bounded<T, N> {
    fn eq(&self, other: &Vec<T>) -> bool {
        &self.0 == other
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a Bounded<T, N> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<T: Serialize, const N: usize> Serialize for Bounded<T, N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Bounded<T, N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Bounded<T, N>, D::Error> {
        let items = Vec::<T>::deserialize(d)?;
        Bounded::try_from(items)
            .map_err(|items| serde::de::Error::invalid_length(items.len(), &"a shorter list"))
    }
}

#[cfg(test)]
mod tests {
    use super::Bounded;

    #[test]
    fn a_list_holds_at_most_its_bound() {
        assert_eq!(Bounded::<u8, 2>::cut(vec![1, 2, 3]).into_vec(), [1, 2]);
        assert!(Bounded::<u8, 2>::try_from(vec![1, 2, 3]).is_err());
        assert_eq!(&*Bounded::<u8, 2>::try_from(vec![1]).expect("fits"), [1]);
        let wire = serde_json::to_string(&Bounded::<u8, 3>::cut(vec![1, 2])).expect("json");
        assert_eq!(wire, "[1,2]");
        assert!(serde_json::from_str::<Bounded<u8, 1>>("[1,2]").is_err());
        assert_eq!(
            serde_json::from_str::<Bounded<u8, 2>>("[1,2]")
                .expect("decodes")
                .into_vec(),
            [1, 2]
        );
    }
}
