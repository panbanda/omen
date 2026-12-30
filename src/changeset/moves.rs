//! Finds the functions that a change moved or renamed.
//!
//! A function that moved to another file, or that has a new name, shows as one
//! removed symbol and one added symbol. This module pairs the two. The rule is
//! the rule of git for a renamed file: the text decides, and the two texts must
//! have more than half of their lines in common.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

/// A function of the base that the head has in a different place or with a
/// different name.
#[derive(Debug, Clone)]
pub(super) struct Move {
    /// The path at the base.
    pub file: String,
    /// The first line and the last line at the base.
    pub lines: (u32, u32),
    pub name: String,
    pub to_file: String,
    pub to_name: String,
}

/// The functions that moved, by their place at the base.
pub(super) struct Places<'a> {
    /// The functions of each file, in the order of the first line.
    of_file: HashMap<&'a str, Vec<&'a Move>>,
}

impl<'a> Places<'a> {
    pub fn new(moves: &'a [Move]) -> Self {
        let mut of_file: HashMap<&str, Vec<&Move>> = HashMap::new();
        for one in moves {
            of_file.entry(&one.file).or_default().push(one);
        }
        for functions in of_file.values_mut() {
            functions.sort_by_key(|one| (one.lines.0, Reverse(one.lines.1)));
        }
        Self { of_file }
    }

    /// The innermost function that has the line.
    pub fn around(&self, file: &str, line: u32) -> Option<&'a Move> {
        let functions = self.of_file.get(file)?;
        let end = functions.partition_point(|one| one.lines.0 <= line);
        functions[..end]
            .iter()
            .rev()
            .find(|one| one.lines.1 >= line)
            .copied()
    }
}

/// A function that only one side has.
#[derive(Debug, Clone)]
pub(super) struct Unit {
    /// The file. For the base, the path that the head has for the file.
    pub file: String,
    pub name: String,
    /// The lines that have a letter or a digit. The spaces do not count, and a
    /// mark is in place of the name of the function.
    lines: Vec<String>,
}

impl Unit {
    pub fn new(file: &str, name: &str, text: &str) -> Self {
        let lines = text
            .lines()
            .map(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                replace_word(&words.join(" "), name, "\0")
            })
            .filter(|line| line.contains(|c: char| c.is_alphanumeric()))
            .collect();
        Self {
            file: file.to_string(),
            name: name.to_string(),
            lines,
        }
    }

    /// The lines as a sorted multiset: each line with the number of its copy.
    fn counted_lines(&self) -> Vec<(&str, usize)> {
        let mut copies: HashMap<&str, usize> = HashMap::new();
        let mut counted: Vec<(&str, usize)> = self
            .lines
            .iter()
            .map(|line| {
                let copy = copies.entry(line).or_default();
                *copy += 1;
                (line.as_str(), *copy)
            })
            .collect();
        counted.sort_unstable();
        counted
    }
}

/// Replaces each occurrence of `word` that is not a part of a longer word.
pub(super) fn replace_word(text: &str, word: &str, with: &str) -> String {
    if word.is_empty() {
        return text.to_string();
    }
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut result = String::with_capacity(text.len());
    let mut copied = 0;
    for (start, _) in text.match_indices(word) {
        let end = start + word.len();
        if text[..start].ends_with(in_word) || text[end..].starts_with(in_word) {
            continue;
        }
        result.push_str(&text[copied..start]);
        result.push_str(with);
        copied = end;
    }
    result.push_str(&text[copied..]);
    result
}

/// For each function of `new`, the position of the function of `old` that it
/// was, or `None` for a function that is new.
///
/// The functions with the same text come first. Then the functions with the
/// largest part of their lines in common come first, as git pairs the files.
pub(super) fn pair(old: &[Unit], new: &[Unit]) -> Vec<Option<usize>> {
    let mut pairs = Pairs {
        of_new: vec![None; new.len()],
        old_used: vec![false; old.len()],
    };

    // The place and the name select one of the functions with the same text.
    type Place = fn(&Unit) -> (&str, &str);
    // The text and the place.
    type Key<'a> = (&'a [String], (&'a str, &'a str));
    let places: [Place; 4] = [
        |unit| (&unit.file, &unit.name),
        |unit| ("", &unit.name),
        |unit| (&unit.file, ""),
        |_| ("", ""),
    ];
    for place in places {
        let mut free: HashMap<Key<'_>, Vec<usize>> = HashMap::new();
        for (index, unit) in old.iter().enumerate().rev() {
            if !pairs.old_used[index] {
                free.entry((unit.lines.as_slice(), place(unit)))
                    .or_default()
                    .push(index);
            }
        }
        for (index, unit) in new.iter().enumerate() {
            if pairs.of_new[index].is_none() {
                if let Some(found) = free
                    .get_mut(&(unit.lines.as_slice(), place(unit)))
                    .and_then(Vec::pop)
                {
                    pairs.add(found, index);
                }
            }
        }
    }

    let mut similar = similar_pairs(old, new, &pairs);
    similar.sort_unstable();
    for (_, new_index, old_index) in similar {
        if pairs.of_new[new_index].is_none() && !pairs.old_used[old_index] {
            pairs.add(old_index, new_index);
        }
    }
    pairs.of_new
}

struct Pairs {
    of_new: Vec<Option<usize>>,
    old_used: Vec<bool>,
}

impl Pairs {
    fn add(&mut self, old: usize, new: usize) {
        self.of_new[new] = Some(old);
        self.old_used[old] = true;
    }
}

/// The rarest half of the lines, rounded up.
fn rarest<'a>(
    lines: &[(&'a str, usize)],
    frequency: &HashMap<(&str, usize), usize>,
) -> Vec<(&'a str, usize)> {
    let mut ordered = lines.to_vec();
    ordered.sort_unstable_by_key(|line| (frequency[line], *line));
    ordered.truncate(lines.len() - lines.len() / 2);
    ordered
}

/// The order of a pair: the largest similarity in millionths, then the same
/// name, then the same file.
type Rank = (Reverse<usize>, bool, bool);

/// The pairs of the functions without a partner that have more than half of
/// their lines in common, with their rank.
///
/// Two functions with more than half of the lines of the longer one in common
/// share one of the rarest lines of each: of `n` lines, one of the
/// `n - (n / 2 + 1) + 1` rarest. Only the pairs with such a line are compared,
/// and no pair is missed.
fn similar_pairs(old: &[Unit], new: &[Unit], pairs: &Pairs) -> Vec<(Rank, usize, usize)> {
    let old_lines: BTreeMap<usize, Vec<(&str, usize)>> = (0..old.len())
        .filter(|index| !pairs.old_used[*index])
        .map(|index| (index, old[index].counted_lines()))
        .collect();
    let new_lines: BTreeMap<usize, Vec<(&str, usize)>> = (0..new.len())
        .filter(|index| pairs.of_new[*index].is_none())
        .map(|index| (index, new[index].counted_lines()))
        .collect();
    let mut frequency: HashMap<(&str, usize), usize> = HashMap::new();
    for line in old_lines.values().chain(new_lines.values()).flatten() {
        *frequency.entry(*line).or_default() += 1;
    }
    let mut index: HashMap<(&str, usize), Vec<usize>> = HashMap::new();
    for (old_index, lines) in &old_lines {
        for line in rarest(lines, &frequency) {
            index.entry(line).or_default().push(*old_index);
        }
    }

    let mut found = Vec::new();
    for (new_index, lines) in &new_lines {
        let mut candidates: Vec<usize> = rarest(lines, &frequency)
            .iter()
            .filter_map(|line| index.get(line))
            .flatten()
            .copied()
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        for old_index in candidates {
            let others = &old_lines[&old_index];
            let shared = shared_lines(others, lines);
            let longest = others.len().max(lines.len());
            if shared * 2 > longest {
                let rank = (
                    Reverse(shared * 1_000_000 / longest),
                    old[old_index].name != new[*new_index].name,
                    old[old_index].file != new[*new_index].file,
                );
                found.push((rank, *new_index, old_index));
            }
        }
    }
    found
}

fn shared_lines(left: &[(&str, usize)], right: &[(&str, usize)]) -> usize {
    let (mut i, mut j, mut shared) = (0, 0, 0);
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(file: &str, name: &str, text: &str) -> Unit {
        Unit::new(file, name, text)
    }

    #[test]
    fn test_a_word_is_replaced_only_when_it_is_whole() {
        assert_eq!(
            replace_word("run(rerun, run_all, run)", "run", "X"),
            "X(rerun, run_all, X)"
        );
        assert_eq!(replace_word("run", "", "X"), "run");
    }

    #[test]
    fn test_a_function_with_a_new_name_and_new_spaces_is_the_same_function() {
        let old = [unit("a.rs", "fact", "fn fact(n: u32) {\n  fact(n - 1)\n}")];
        let new = [unit(
            "b.rs",
            "product",
            "fn product(n: u32) {\n\n        product(n - 1)\n    }",
        )];
        assert_eq!(pair(&old, &new), [Some(0)]);
    }

    #[test]
    fn test_the_same_text_prefers_the_same_name() {
        let text = |name: &str| format!("def {name}(x):\n    raise NotImplementedError");
        let old = [
            unit("a.py", "first", &text("first")),
            unit("a.py", "second", &text("second")),
        ];
        let new = [
            unit("b.py", "second", &text("second")),
            unit("b.py", "other", &text("other")),
            unit("b.py", "third", &text("third")),
        ];
        assert_eq!(pair(&old, &new), [Some(1), Some(0), None]);
    }

    #[test]
    fn test_more_than_half_of_the_lines_must_be_the_same() {
        let old = [unit("a.py", "f", "def f(x):\n  a = 1\n  b = 2\n  c = 3")];
        let three = [unit("b.py", "f", "def f(x):\n  a = 1\n  b = 2\n  c = 4")];
        let two = [unit("b.py", "f", "def f(x):\n  a = 1\n  b = 3\n  c = 4")];
        assert_eq!(pair(&old, &three), [Some(0)]);
        assert_eq!(pair(&old, &two), [None]);
    }

    #[test]
    fn test_the_most_similar_function_is_the_partner() {
        let lines = |count: usize, first: usize| -> String {
            (first..first + count)
                .map(|n| format!("line_{n}\n"))
                .collect()
        };
        let old = [
            unit("a.rs", "one", &lines(10, 0)),
            unit("a.rs", "two", &lines(10, 3)),
        ];
        let new = [unit("a.rs", "three", &lines(10, 4))];
        assert_eq!(pair(&old, &new), [Some(1)]);
    }
}
