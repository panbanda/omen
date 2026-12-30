//! The names of the scopes that contain a definition.

use std::sync::Arc;

/// A path of names, the outer name first. A path shares the memory of the
/// path that contains it, so that each level of a deep nesting adds one name,
/// and not a copy of all the names above it.
///
/// Two paths are equal when their names are equal. The comparison and the hash
/// read the digest of the names, and not each name.
#[derive(Clone, Default)]
pub struct NamePath(Option<Arc<Level>>);

struct Level {
    parent: NamePath,
    name: Box<str>,
    /// The number of names.
    length: usize,
    /// The number of bytes of all the names.
    bytes: usize,
    /// The start of the BLAKE3 hash of the digest of the parent and the name.
    digest: u128,
}

impl NamePath {
    /// The path that has `name` after the names of this path.
    pub fn child(&self, name: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&self.digest().to_le_bytes());
        hasher.update(name.as_bytes());
        let mut digest = [0; 16];
        digest.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
        Self(Some(Arc::new(Level {
            length: self.len() + 1,
            bytes: self.bytes() + name.len(),
            digest: u128::from_le_bytes(digest),
            name: name.into(),
            parent: self.clone(),
        })))
    }

    /// The number of names.
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |level| level.length)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// The number of bytes of all the names.
    pub fn bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |level| level.bytes)
    }

    /// A number that stands for the names. Zero is the empty path.
    pub fn digest(&self) -> u128 {
        self.0.as_ref().map_or(0, |level| level.digest)
    }

    pub fn last(&self) -> Option<&str> {
        self.0.as_ref().map(|level| &*level.name)
    }

    /// The path without its last name.
    pub fn parent(&self) -> Option<&NamePath> {
        self.0.as_ref().map(|level| &level.parent)
    }

    /// The names from the last one to the first one.
    pub fn inner_first(&self) -> impl Iterator<Item = &str> {
        std::iter::successors(self.0.as_deref(), |level| level.parent.0.as_deref())
            .map(|level| &*level.name)
    }

    /// The names from the first one to the last one.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.inner_first().collect();
        names.reverse();
        names
    }

    /// The names with `separator` between them.
    pub fn join(&self, separator: &str) -> String {
        self.names().join(separator)
    }

    /// The last names of the path are `names`.
    pub fn ends_with<T: AsRef<str>>(&self, names: &[T]) -> bool {
        names.len() <= self.len()
            && self
                .inner_first()
                .zip(names.iter().rev())
                .all(|(left, right)| left == right.as_ref())
    }

    /// The names of the path are `names`.
    pub fn is<T: AsRef<str>>(&self, names: &[T]) -> bool {
        names.len() == self.len() && self.ends_with(names)
    }
}

impl<T: AsRef<str>> Extend<T> for NamePath {
    fn extend<I: IntoIterator<Item = T>>(&mut self, names: I) {
        for name in names {
            *self = self.child(name.as_ref());
        }
    }
}

impl<T: AsRef<str>> FromIterator<T> for NamePath {
    fn from_iter<I: IntoIterator<Item = T>>(names: I) -> Self {
        let mut path = Self::default();
        path.extend(names);
        path
    }
}

impl PartialEq for NamePath {
    fn eq(&self, other: &Self) -> bool {
        self.digest() == other.digest()
    }
}

impl Eq for NamePath {}

impl std::hash::Hash for NamePath {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.digest().hash(state);
    }
}

impl std::fmt::Debug for NamePath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.names()).finish()
    }
}

/// A loop in place of the recursion of the derived drop, because a deep
/// nesting gives a long chain of levels.
impl Drop for NamePath {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(mut level) = next.and_then(Arc::into_inner) {
            next = level.parent.0.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(names: &[&str]) -> NamePath {
        names.iter().collect()
    }

    #[test]
    fn test_equal_names_give_equal_paths() {
        let hash = std::hash::BuildHasher::hash_one;
        let state = std::hash::RandomState::new();
        assert_eq!(path(&["A", "B"]), path(&["A", "B"]));
        assert_eq!(
            hash(&state, path(&["A", "B"])),
            hash(&state, path(&["A", "B"]))
        );
        assert_ne!(path(&["A", "B"]), path(&["B", "A"]));
        assert_ne!(path(&["AB"]), path(&["A", "B"]));
        assert_ne!(path(&["A"]), NamePath::default());
        assert_ne!(path(&[""]), NamePath::default());
    }

    #[test]
    fn test_the_parts_of_a_path() {
        let full = path(&["A", "B", "C"]);
        assert_eq!(full.names(), ["A", "B", "C"]);
        assert_eq!(full.join("::"), "A::B::C");
        assert_eq!(full.last(), Some("C"));
        assert_eq!(full.parent(), Some(&path(&["A", "B"])));
        assert_eq!((full.len(), full.bytes()), (3, 3));
        assert!(full.ends_with(&["B", "C"]));
        assert!(full.ends_with(&[] as &[&str]));
        assert!(!full.ends_with(&["A", "B"]));
        assert!(!path(&["C"]).ends_with(&["B", "C"]));
        assert!(full.is(&["A", "B", "C"]));
        assert!(!full.is(&["B", "C"]));
        assert!(NamePath::default().is(&[] as &[&str]));
        assert_eq!(NamePath::default().parent(), None);
    }

    #[test]
    fn test_a_child_shares_the_memory_of_its_parent() {
        let parent = path(&["A", "B"]);
        let child = parent.child("C");
        let shared = child.parent().and_then(NamePath::last).unwrap();
        assert_eq!(shared.as_ptr(), parent.last().unwrap().as_ptr());
    }

    #[test]
    fn test_a_long_path_does_not_overflow_the_stack() {
        crate::parser::deep::on_small_stack(|| {
            let names = std::iter::repeat_n("A", crate::parser::deep::DEPTH);
            let long: NamePath = names.collect();
            assert_eq!(long.len(), crate::parser::deep::DEPTH);
            assert_eq!(long, long.clone());
            drop(long);
        });
    }
}
