//! The source files that a report says nothing about, or not all.
//!
//! A report without a finding can mean that the code is clean, or that omen
//! did not read the code. This block tells the difference: the files of the
//! programming languages that omen does not support, the files whose tree has
//! a syntax error, and the files over the size limit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::language::unsupported_language;
use super::{FileSet, Selection};

/// The key of the block in a report and in the envelope of an MCP tool.
pub const NOT_ANALYZED: &str = "not_analyzed";

/// The number of files that a list names. `total` has the number of all files.
const NAMED_FILES: usize = 5;

/// The number of files of one language that omen does not support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageFiles {
    pub language: String,
    pub files: usize,
}

/// A number of files, and the names of the first files in path order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedFiles {
    pub total: usize,
    pub files: Vec<String>,
}

impl NamedFiles {
    /// `None` without files. The files are in path order.
    fn of<'a>(files: impl IntoIterator<Item = &'a String>) -> Option<Self> {
        let files: Vec<&String> = files.into_iter().collect();
        (!files.is_empty()).then(|| Self {
            total: files.len(),
            files: files.into_iter().take(NAMED_FILES).cloned().collect(),
        })
    }
}

/// The block. A part without files is not in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotAnalyzed {
    /// The languages without support, with the most files first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported_languages: Vec<LanguageFiles>,
    /// The files whose tree has a syntax error. The analysis read them, and it
    /// can miss the code near the error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax_errors: Option<NamedFiles>,
    /// The files that are too large for the measure of the complexity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_size_limit: Option<NamedFiles>,
}

impl NotAnalyzed {
    /// The block of a set of files, with the files that the index found to
    /// have a syntax error.
    pub fn of_index<'a>(
        files: &FileSet,
        syntax_errors: impl IntoIterator<Item = &'a String>,
    ) -> Self {
        Self {
            unsupported_languages: count_languages(files.unsupported(), 0),
            syntax_errors: NamedFiles::of(syntax_errors),
            over_size_limit: None,
        }
    }

    /// The block of the files of an analysis that does not read the Vue
    /// components.
    pub fn of_files<'a>(
        files: &FileSet,
        syntax_errors: impl IntoIterator<Item = &'a String>,
    ) -> Self {
        Self {
            unsupported_languages: count_languages(files.unsupported(), files.components().len()),
            ..Self::of_index(files, syntax_errors)
        }
    }

    /// Adds the block of different files. The names stay the first names of
    /// all, because each list has its first names.
    pub fn merge(&mut self, other: Self) {
        for one in other.unsupported_languages {
            let known = self.unsupported_languages.iter_mut();
            match known.into_iter().find(|at| at.language == one.language) {
                Some(known) => known.files += one.files,
                None => self.unsupported_languages.push(one),
            }
        }
        sort_languages(&mut self.unsupported_languages);
        merge_files(&mut self.syntax_errors, other.syntax_errors);
        merge_files(&mut self.over_size_limit, other.over_size_limit);
    }

    /// Adds the files that are too large for the measure of the complexity.
    pub fn with_over_size_limit<'a>(mut self, files: impl IntoIterator<Item = &'a String>) -> Self {
        self.over_size_limit = NamedFiles::of(files);
        self
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Files of the scope are source code that the analysis did not read.
    pub fn has_unread_files(&self) -> bool {
        !self.unsupported_languages.is_empty() || self.over_size_limit.is_some()
    }

    /// One sentence for a person. `None` when there is nothing to say. The
    /// files over the size limit have their own warning.
    pub fn sentence(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.unsupported_languages.is_empty() {
            let total: usize = self.unsupported_languages.iter().map(|one| one.files).sum();
            let languages: Vec<String> = self
                .unsupported_languages
                .iter()
                .map(|one| format!("{} {}", one.language, one.files))
                .collect();
            parts.push(format!(
                "omen did not analyze {total} source {} of a language that this analysis does not support ({})",
                files_word(total),
                languages.join(", ")
            ));
        }
        if let Some(errors) = &self.syntax_errors {
            let more = errors.total - errors.files.len();
            let names = errors.files.join(", ");
            let more = if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            };
            parts.push(format!(
                "{} {} {} syntax errors, thus the result can miss code ({names}{more})",
                errors.total,
                files_word(errors.total),
                if errors.total == 1 { "has" } else { "have" }
            ));
        }
        (!parts.is_empty()).then(|| format!("Note: {}.", parts.join(". ")))
    }

    /// Adds the block to a report: to its summary, or to the report itself
    /// when it has no summary. An empty block adds nothing.
    pub fn add_to(&self, report: &mut Value) {
        if self.is_empty() {
            return;
        }
        let Ok(block) = serde_json::to_value(self) else {
            return;
        };
        let has_summary = report.get("summary").is_some_and(Value::is_object);
        let place = if has_summary {
            report.get_mut("summary")
        } else {
            Some(report)
        };
        if let Some(Value::Object(fields)) = place {
            fields.insert(NOT_ANALYZED.to_string(), block);
        }
    }
}

fn merge_files(files: &mut Option<NamedFiles>, other: Option<NamedFiles>) {
    let Some(other) = other else {
        return;
    };
    let Some(files) = files else {
        *files = Some(other);
        return;
    };
    files.total += other.total;
    files.files.extend(other.files);
    files.files.sort();
    files.files.truncate(NAMED_FILES);
}

fn sort_languages(languages: &mut [LanguageFiles]) {
    languages
        .sort_by(|left, right| (right.files, &left.language).cmp(&(left.files, &right.language)));
}

fn files_word(count: usize) -> &'static str {
    if count == 1 {
        "file"
    } else {
        "files"
    }
}

/// The files of each language, with the most files first. `components` is the
/// number of Vue components that the analysis did not read.
fn count_languages<'a>(
    files: impl IntoIterator<Item = &'a PathBuf>,
    components: usize,
) -> Vec<LanguageFiles> {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for language in files
        .into_iter()
        .filter_map(|path| unsupported_language(path))
    {
        *counts.entry(language).or_default() += 1;
    }
    if components > 0 {
        counts.insert("Vue", components);
    }
    let mut languages: Vec<LanguageFiles> = counts
        .into_iter()
        .map(|(language, files)| LanguageFiles {
            language: language.to_string(),
            files,
        })
        .collect();
    sort_languages(&mut languages);
    languages
}

/// What the analyzers of one context found when they read the files. Each
/// analyzer that has a tree writes to it, thus no file is parsed again.
#[derive(Debug, Default)]
pub(super) struct ReadLog {
    syntax_errors: Mutex<BTreeSet<String>>,
    over_size_limit: Mutex<BTreeSet<String>>,
    /// An analyzer read the index, which has the Vue components.
    components: AtomicBool,
}

impl ReadLog {
    pub(super) fn syntax_error(&self, file: &Path) {
        self.syntax_errors.lock().insert(name_of(file));
    }

    pub(super) fn over_size_limit(&self, file: &Path) {
        self.over_size_limit.lock().insert(name_of(file));
    }

    pub(super) fn components(&self) {
        self.components.store(true, Ordering::Relaxed);
    }

    /// Adds what an other log has.
    pub(super) fn absorb(&self, other: &Self) {
        let files = other.syntax_errors.lock().clone();
        self.syntax_errors.lock().extend(files);
        let files = other.over_size_limit.lock().clone();
        self.over_size_limit.lock().extend(files);
        if other.components.load(Ordering::Relaxed) {
            self.components();
        }
    }

    /// The block for the files that the filters select.
    pub(super) fn block(&self, files: &FileSet, selection: Option<&Selection>) -> NotAnalyzed {
        let is_selected = |file: &Path| selection.is_none_or(|selection| selection.contains(file));
        let named = |files: &Mutex<BTreeSet<String>>| {
            NamedFiles::of(
                files
                    .lock()
                    .iter()
                    .filter(|file| is_selected(Path::new(file))),
            )
        };
        let components = if self.components.load(Ordering::Relaxed) {
            0
        } else {
            let components = files.components().iter();
            components.filter(|file| is_selected(file)).count()
        };
        let unsupported = files.unsupported().iter().filter(|file| is_selected(file));
        NotAnalyzed {
            unsupported_languages: count_languages(unsupported, components),
            syntax_errors: named(&self.syntax_errors),
            over_size_limit: named(&self.over_size_limit),
        }
    }
}

fn name_of(file: &Path) -> String {
    file.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(files: &[&str], errors: &[&str]) -> NotAnalyzed {
        let set = FileSet::from_files(
            PathBuf::from("."),
            files.iter().map(PathBuf::from).collect(),
        );
        let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
        NotAnalyzed::of_index(&set, &errors)
    }

    #[test]
    fn a_block_without_files_adds_nothing_and_has_no_sentence() {
        let block = block(&["a.py", "notes.md"], &[]);
        let mut report = json!({"summary": {"total": 1}});
        block.add_to(&mut report);
        assert_eq!(report, json!({"summary": {"total": 1}}));
        assert_eq!(block.sentence(), None);
    }

    #[test]
    fn two_blocks_give_the_counts_and_the_first_names_of_all_the_files() {
        let mut both = block(&["a.kt"], &["b.py", "d.py", "f.py", "h.py", "j.py", "l.py"]);
        both.merge(block(&["b.kt", "c.swift"], &["a.py", "c.py"]));
        both.merge(block(&["d.swift", "e.swift"], &[]));
        assert_eq!(
            serde_json::to_value(&both).unwrap(),
            json!({
                "unsupported_languages": [
                    {"language": "Swift", "files": 3},
                    {"language": "Kotlin", "files": 2}
                ],
                "syntax_errors": {"total": 8, "files": ["a.py", "b.py", "c.py", "d.py", "f.py"]}
            })
        );
    }

    #[test]
    fn a_component_is_in_the_block_of_an_analysis_that_does_not_read_it() {
        let files = ["App.vue", "a.py"].map(PathBuf::from).to_vec();
        let set = FileSet::from_files(PathBuf::from("."), files);
        assert!(NotAnalyzed::of_index(&set, []).is_empty());
        let block = NotAnalyzed::of_files(&set, []);
        assert_eq!(block.unsupported_languages[0].language, "Vue");
        assert!(block.has_unread_files());
    }

    #[test]
    fn the_block_counts_each_language_and_names_the_first_files() {
        let errors = ["a.py", "b.py", "c.py", "d.py", "e.py", "f.py"];
        let block = block(&["x.kt", "y.swift", "z.KTS", "a.py"], &errors);
        let expected = json!({
            "unsupported_languages": [
                {"language": "Kotlin", "files": 2},
                {"language": "Swift", "files": 1}
            ],
            "syntax_errors": {"total": 6, "files": ["a.py", "b.py", "c.py", "d.py", "e.py"]}
        });
        let mut with_summary = json!({"summary": {}});
        block.add_to(&mut with_summary);
        assert_eq!(with_summary["summary"]["not_analyzed"], expected);
        let mut without_summary = json!({"items": []});
        block.add_to(&mut without_summary);
        assert_eq!(without_summary["not_analyzed"], expected);
        assert_eq!(
            block.sentence().unwrap(),
            "Note: omen did not analyze 3 source files of a language that this analysis does not \
             support (Kotlin 2, Swift 1). 6 files have syntax errors, thus the result can miss \
             code (a.py, b.py, c.py, d.py, e.py, and 1 more)."
        );
    }
}
