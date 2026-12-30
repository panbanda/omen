//! The projects of one search: the root, and the projects that the caller adds.
//!
//! The symbols of all the projects are one TF-IDF corpus, so that the IDF
//! values reflect the full vocabulary of the projects.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::Config;
use crate::core::{Error, FileSet, NotAnalyzed, Result};

use super::search::{documents, SearchKind};
use super::tfidf::Corpus;
use super::{PendingWork, SearchConfig, SemanticSearch};

/// The indexes that one search reads.
pub struct Projects {
    searches: Vec<SemanticSearch>,
    /// The files of each project. An update sets them.
    files: Vec<FileSet>,
    /// The error of each index that omen could not open.
    problems: Vec<Option<Error>>,
    /// The label of each project. It is empty when the root is the only project.
    labels: Vec<String>,
}

impl Projects {
    /// Opens the index of `root` and of each project in `more`. A project
    /// without an index gets an empty index. When omen cannot open the file
    /// of an index, the empty index is in memory.
    pub fn open(root: &Path, more: &[PathBuf]) -> Result<Self> {
        let paths: Vec<&Path> = std::iter::once(root)
            .chain(more.iter().map(PathBuf::as_path))
            .collect();
        let config = SearchConfig::default();
        let mut searches = Vec::with_capacity(paths.len());
        let mut problems = Vec::with_capacity(paths.len());
        for path in &paths {
            let (search, problem) = match SemanticSearch::new(&config, path) {
                Ok(search) => (search, None),
                Err(problem) => (SemanticSearch::in_memory(&config, path)?, Some(problem)),
            };
            searches.push(search);
            problems.push(problem);
        }
        Ok(Self {
            labels: if more.is_empty() {
                Vec::new()
            } else {
                project_labels(&paths)
            },
            searches,
            files: Vec::new(),
            problems,
        })
    }

    /// Updates each index, so that it agrees with the files of its project.
    /// The index of the root obeys `config`, and the index of a different
    /// project obeys the configuration of that project.
    ///
    /// When omen cannot write the index of a project, as in a read-only
    /// directory, it makes the index in memory. The search then gives the same
    /// results, and `notify` gets the reason.
    pub fn update(&mut self, config: &Config, notify: &mut dyn FnMut(Notice<'_>)) -> Result<()> {
        self.files.clear();
        let projects = self.searches.iter_mut().zip(&mut self.problems);
        for (position, (search, problem)) in projects.enumerate() {
            let project = search.root_path.clone();
            let own;
            let config = if position == 0 {
                config
            } else {
                own = Config::load_default(&project)?;
                &own
            };
            let files = FileSet::from_path(&project, config)?;
            let updated = match problem.take() {
                Some(problem) => Err(problem),
                None => search.index_files(&files, &mut |work| {
                    notify(Notice::Update {
                        project: &project,
                        work,
                    });
                }),
            };
            if let Err(reason) = updated {
                let in_memory = SemanticSearch::in_memory(&SearchConfig::default(), &project)?;
                in_memory.index_files(&files, &mut |_| {})?;
                *search = in_memory;
                notify(Notice::InMemory {
                    project: &project,
                    reason: &reason,
                });
            }
            self.files.push(files);
        }
        Ok(())
    }

    /// The projects, with the root first.
    pub fn iter(&self) -> impl Iterator<Item = &SemanticSearch> {
        self.searches.iter()
    }

    /// The label of each project, with the root first. It is empty when the
    /// root is the only project. Each result then has a path without a label.
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// The files in which the search did not look, or not in all their code,
    /// after an update. A file that the filter does not accept is not there.
    pub fn not_analyzed(&self, filter: &FileFilter) -> Result<NotAnalyzed> {
        let mut all = NotAnalyzed::default();
        for (position, (search, files)) in self.searches.iter().zip(&self.files).enumerate() {
            let label = self.labels.get(position);
            let name = |file: &str| match label {
                Some(label) => format!("[{label}] {file}"),
                None => file.to_string(),
            };
            all.merge(search.not_analyzed(files, name, |file| filter.accepts(file))?);
        }
        Ok(all)
    }

    /// The symbols of one kind of all the projects.
    pub fn corpus(&self, kind: SearchKind) -> Result<Corpus> {
        let mut docs = Vec::new();
        for (position, search) in self.searches.iter().enumerate() {
            let label = self.labels.get(position).map(String::as_str);
            docs.extend(documents(&search.cache, kind, label)?);
        }
        Ok(Corpus::new(docs))
    }

    /// The filter for the `files` option of a search. Without files, it
    /// accepts each file.
    pub fn file_filter(
        &self,
        files: Option<&[&str]>,
    ) -> std::result::Result<FileFilter, UnknownLabel> {
        let labelled = !self.labels.is_empty();
        for file in files.unwrap_or_default() {
            match file_label(file) {
                Some(label) if labelled && !self.labels.iter().any(|known| known == label) => {
                    return Err(UnknownLabel {
                        file: file.to_string(),
                        label: label.to_string(),
                    });
                }
                _ => {}
            }
        }
        Ok(FileFilter {
            files: files.map(|files| files.iter().map(|file| file.to_string()).collect()),
            labelled,
        })
    }
}

/// A fact about the update of an index that the user must know.
#[derive(Debug)]
pub enum Notice<'a> {
    /// The update starts. An index that is up to date gives no notice.
    Update {
        project: &'a Path,
        work: PendingWork,
    },
    /// Omen cannot use the file of the index.
    InMemory {
        project: &'a Path,
        reason: &'a Error,
    },
}

impl std::fmt::Display for Notice<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Update { project, work } => write!(
                formatter,
                "Updating the search index of `{}`: {} files to read, {} files to remove.",
                project.display(),
                work.changed,
                work.removed
            ),
            Self::InMemory { project, reason } => write!(
                formatter,
                "Warning: omen cannot use the file `{}`: {reason}. The results are complete, \
                 but omen made the index of this search in memory and read each file of the \
                 project. Omen does this again in each search until it can write the file.",
                project.join(".omen").join("search.db").display()
            ),
        }
    }
}

/// The `files` option of a search. A plain path applies to each project. A
/// path with a `[label] ` before it, as in the `file` of a result, applies to
/// that project.
pub struct FileFilter {
    files: Option<HashSet<String>>,
    labelled: bool,
}

impl FileFilter {
    /// True if the search reads this file. The file has the form of a result.
    pub fn accepts(&self, file: &str) -> bool {
        self.files.as_ref().is_none_or(|files| {
            files.contains(file) || (self.labelled && files.contains(file_in_project(file)))
        })
    }
}

/// A path in `files` with a label that no project of the search has.
#[derive(Debug, PartialEq, Eq)]
pub struct UnknownLabel {
    pub file: String,
    pub label: String,
}

/// The state of each index that an engine comes from.
type EngineKey = Vec<(PathBuf, Option<String>, blake3::Hash)>;

/// The largest number of sets of projects for which the cache keeps engines.
/// An agent that searches in the root and in one other set of projects by turns
/// uses two.
const MAX_PROJECT_SETS: usize = 2;

/// The documents of one state of a set of projects, with their engines.
type Corpora = Vec<(SearchKind, Arc<Corpus>)>;

/// The documents and the fitted engines that a server keeps. The fit is most of
/// the time of a search, and its result is the same until an index changes.
#[derive(Default)]
pub struct EngineCache {
    /// The engines of the last search are at the end.
    engines: Vec<(EngineKey, Corpora)>,
}

impl EngineCache {
    /// The symbols of the projects in their present state.
    pub fn corpus(&mut self, projects: &Projects, kind: SearchKind) -> Result<Arc<Corpus>> {
        // In a read transaction, the digest and the symbols are of one state,
        // also when a different process writes the index.
        let transactions = projects
            .searches
            .iter()
            .map(|search| search.cache.transaction())
            .collect::<Result<Vec<_>>>()?;
        let mut key = EngineKey::new();
        for (position, search) in projects.searches.iter().enumerate() {
            key.push((
                search.root_path.clone(),
                projects.labels.get(position).cloned(),
                search.cache.files_digest()?,
            ));
        }
        let known = self.engines.iter().position(|(known, _)| *known == key);
        let (key, mut corpora) = match known {
            Some(position) => self.engines.remove(position),
            None => {
                let paths = |key: &EngineKey| -> Vec<PathBuf> {
                    key.iter().map(|(path, ..)| path.clone()).collect()
                };
                // The engines of an old state have no use.
                let current = paths(&key);
                self.engines.retain(|(old, _)| paths(old) != current);
                if self.engines.len() == MAX_PROJECT_SETS {
                    self.engines.remove(0);
                }
                (key, Corpora::new())
            }
        };
        let corpus = match corpora.iter().find(|(known, _)| *known == kind) {
            Some((_, corpus)) => Arc::clone(corpus),
            None => {
                let corpus = Arc::new(projects.corpus(kind)?);
                corpora.push((kind, Arc::clone(&corpus)));
                corpus
            }
        };
        drop(transactions);
        self.engines.push((key, corpora));
        Ok(corpus)
    }
}

/// The path of a result without the `[label] ` that a search in more than one
/// project puts before it.
pub fn file_in_project(file: &str) -> &str {
    file.strip_prefix('[')
        .and_then(|labelled| labelled.split_once("] "))
        .map_or(file, |(_, path)| path)
}

/// The label of a file in the `[label] path` form.
pub fn file_label(file: &str) -> Option<&str> {
    file.strip_prefix('[')
        .and_then(|labelled| labelled.split_once("] "))
        .map(|(label, _)| label)
}

/// The label of each project: the name of its directory, with a number after
/// the second and each subsequent use of one name.
fn project_labels(projects: &[&Path]) -> Vec<String> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    projects
        .iter()
        .map(|project| {
            let name = directory_name(project);
            let count = uses.entry(name.clone()).or_insert(0);
            *count += 1;
            if *count > 1 {
                format!("{name}-{count}")
            } else {
                name
            }
        })
        .collect()
}

/// The name of a directory. A path such as `.` has no name of its own, so the
/// name comes from the absolute path.
fn directory_name(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .file_name()
        .map_or_else(
            || "unknown".to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::search::ranked_definitions;
    use crate::semantic::tfidf::MatchBasis;
    use crate::semantic::SearchResult;

    /// A project with one indexed Rust file.
    fn write_project(path: &Path, source: &str) {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("lib.rs"), source).unwrap();
        index(path);
    }

    fn index(path: &Path) {
        SemanticSearch::new(&SearchConfig::default(), path)
            .unwrap()
            .index(&Config::default())
            .unwrap();
    }

    fn functions(projects: &Projects) -> Arc<Corpus> {
        Arc::new(projects.corpus(SearchKind::Function).unwrap())
    }

    fn search(corpus: &Corpus, query: &str) -> Vec<SearchResult> {
        let engine = corpus.engine(MatchBasis::Words);
        ranked_definitions(engine, query, usize::MAX, |_, _| true)
    }

    fn files(results: &[SearchResult]) -> Vec<&str> {
        results.iter().map(|result| result.file.as_str()).collect()
    }

    #[test]
    fn labels_are_the_names_of_the_directories_with_a_number_for_a_second_use() {
        let paths = ["/work/omen", "/work/app", "/other/omen", "/third/app"].map(Path::new);
        assert_eq!(project_labels(&paths), ["omen", "app", "omen-2", "app-2"]);
        assert_eq!(project_labels(&[Path::new("/")]), ["unknown"]);
        assert_eq!(project_labels(&[Path::new("/foo/bar/")]), ["bar"]);
    }

    #[test]
    fn the_label_of_the_current_directory_is_its_name() {
        let name = std::env::current_dir()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(project_labels(&[Path::new(".")]), [name]);
    }

    #[test]
    fn file_label_gives_the_label_of_a_labelled_path_only() {
        assert_eq!(file_label("[omen] src/main.rs"), Some("omen"));
        assert_eq!(file_label("src/main.rs"), None);
        assert_eq!(file_label("[id]/page.tsx"), None);
    }

    #[test]
    fn file_in_project_removes_only_the_project_label() {
        assert_eq!(file_in_project("[omen] src/main.rs"), "src/main.rs");
        assert_eq!(file_in_project("src/main.rs"), "src/main.rs");
        assert_eq!(file_in_project("[id]/page.tsx"), "[id]/page.tsx");
    }

    #[test]
    fn one_search_reads_the_symbols_of_all_the_projects() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (
            directory.path().join("a/app"),
            directory.path().join("b/app"),
        );
        write_project(&first, "pub fn parse_config() { read(); }\n");
        write_project(&second, "pub fn parse_args() { read(); }\n");

        let projects = Projects::open(&first, std::slice::from_ref(&second)).unwrap();
        let engine = functions(&projects);
        assert_eq!(engine.len(), 2);
        let results = search(&engine, "read");
        let mut found = files(&results);
        found.sort_unstable();
        assert_eq!(found, ["[app-2] lib.rs", "[app] lib.rs"]);

        let alone = Projects::open(&first, &[]).unwrap();
        assert_eq!(files(&search(&functions(&alone), "read")), ["lib.rs"]);
    }

    /// Updates the projects and gives the notices.
    fn update(projects: &mut Projects) -> Vec<String> {
        let mut notices = Vec::new();
        projects
            .update(&Config::default(), &mut |notice| {
                notices.push(notice.to_string());
            })
            .unwrap();
        notices
    }

    #[test]
    fn an_update_gives_a_notice_only_when_it_has_work() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("root");
        write_project(&root, "pub fn first() { read(); }\n");
        let mut projects = Projects::open(&root, &[]).unwrap();
        assert_eq!(update(&mut projects), [""; 0]);

        std::fs::remove_file(root.join("lib.rs")).unwrap();
        std::fs::write(root.join("a.rs"), "pub fn second() { read(); }\n").unwrap();
        std::fs::write(root.join("b.rs"), "pub fn third() { read(); }\n").unwrap();
        let notices = update(&mut projects);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].ends_with("2 files to read, 1 files to remove."),
            "{notices:?}"
        );
        assert_eq!(update(&mut projects), [""; 0]);
        let results = search(&functions(&projects), "read");
        assert_eq!(files(&results), ["a.rs", "b.rs"]);
    }

    /// `.omen` is a file here, so omen cannot make the file of the index. The
    /// test must not use the permissions of a directory: root ignores them.
    #[test]
    fn a_project_without_a_writable_index_is_searched_in_memory() {
        let directory = tempfile::tempdir().unwrap();
        let (root, other) = (
            directory.path().join("root"),
            directory.path().join("other"),
        );
        write_project(&root, "pub fn first() { read(); }\n");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("lib.rs"), "pub fn second() { read(); }\n").unwrap();
        std::fs::write(other.join(".omen"), "not a directory").unwrap();

        let mut projects = Projects::open(&root, std::slice::from_ref(&other)).unwrap();
        let notices = update(&mut projects);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("other/.omen/search.db"), "{notices:?}");
        assert!(notices[0].contains("in memory"), "{notices:?}");
        let results = search(&functions(&projects), "read");
        assert_eq!(files(&results), ["[other] lib.rs", "[root] lib.rs"]);

        // The file of the index is not a database.
        std::fs::remove_file(other.join(".omen")).unwrap();
        std::fs::create_dir(other.join(".omen")).unwrap();
        std::fs::write(other.join(".omen/search.db"), "text ".repeat(500)).unwrap();
        let mut projects = Projects::open(&other, &[]).unwrap();
        assert_eq!(update(&mut projects).len(), 1);
        assert_eq!(search(&functions(&projects), "read").len(), 1);
    }

    #[test]
    fn a_plain_path_applies_to_each_project_and_a_label_to_one() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (directory.path().join("one"), directory.path().join("two"));
        write_project(&first, "pub fn a() {}\n");
        write_project(&second, "pub fn b() {}\n");
        let projects = Projects::open(&first, &[second]).unwrap();

        let all = projects.file_filter(None).unwrap();
        assert!(all.accepts("[one] lib.rs"));
        let plain = projects.file_filter(Some(&["lib.rs"])).unwrap();
        assert!(plain.accepts("[one] lib.rs") && plain.accepts("[two] lib.rs"));
        assert!(!plain.accepts("[one] other.rs"));
        let labelled = projects.file_filter(Some(&["[two] lib.rs"])).unwrap();
        assert!(!labelled.accepts("[one] lib.rs") && labelled.accepts("[two] lib.rs"));
        assert_eq!(
            projects.file_filter(Some(&["[three] lib.rs"])).err(),
            Some(UnknownLabel {
                file: "[three] lib.rs".to_string(),
                label: "three".to_string(),
            })
        );

        // Without labels, a path that looks like a label is a path.
        let alone = Projects::open(&first, &[]).unwrap();
        let filter = alone.file_filter(Some(&["[three] lib.rs"])).unwrap();
        assert!(filter.accepts("[three] lib.rs") && !filter.accepts("lib.rs"));
    }

    #[test]
    fn the_cache_keeps_an_engine_until_the_index_changes() {
        let directory = tempfile::tempdir().unwrap();
        let (root, other, third) = (
            directory.path().join("root"),
            directory.path().join("other"),
            directory.path().join("third"),
        );
        write_project(&root, "pub fn first() { read(); }\n");
        write_project(&other, "pub fn second() { read(); }\n");
        write_project(&third, "pub fn third() { read(); }\n");
        let alone = || Projects::open(&root, &[]).unwrap();
        let both = || Projects::open(&root, std::slice::from_ref(&other)).unwrap();

        let mut cache = EngineCache::default();
        let engine = cache.corpus(&alone(), SearchKind::Function).unwrap();
        let labelled = cache.corpus(&both(), SearchKind::Function).unwrap();
        assert!(Arc::ptr_eq(
            &engine,
            &cache.corpus(&alone(), SearchKind::Function).unwrap()
        ));
        assert!(Arc::ptr_eq(
            &labelled,
            &cache.corpus(&both(), SearchKind::Function).unwrap()
        ));

        // The two kinds of one set of projects stay together, and a corpus
        // keeps the engine of each basis.
        let types = cache.corpus(&alone(), SearchKind::Type).unwrap();
        assert!(!Arc::ptr_eq(&engine, &types));
        let again = cache.corpus(&alone(), SearchKind::Type).unwrap();
        assert!(Arc::ptr_eq(&types, &again));
        let functions = cache.corpus(&alone(), SearchKind::Function).unwrap();
        assert!(Arc::ptr_eq(&engine, &functions));
        for basis in [MatchBasis::Words, MatchBasis::IdentifierParts] {
            assert!(std::ptr::eq(engine.engine(basis), functions.engine(basis)));
        }
        assert_eq!(cache.engines.len(), MAX_PROJECT_SETS);

        // A changed file, a new file, and a removed file each change the index.
        std::fs::write(root.join("lib.rs"), "pub fn changed() { read(); }\n").unwrap();
        index(&root);
        let changed = cache.corpus(&alone(), SearchKind::Function).unwrap();
        assert_eq!(search(&changed, "read")[0].symbol_name, "changed");
        assert_eq!(search(&changed, "read").len(), 1);
        std::fs::write(root.join("new.rs"), "pub fn added() { read(); }\n").unwrap();
        index(&root);
        assert_eq!(
            search(
                &cache.corpus(&alone(), SearchKind::Function).unwrap(),
                "read"
            )
            .len(),
            2
        );
        std::fs::remove_file(root.join("lib.rs")).unwrap();
        index(&root);
        let results = search(
            &cache.corpus(&alone(), SearchKind::Function).unwrap(),
            "read",
        );
        assert_eq!(files(&results), ["new.rs"]);
        assert_eq!(
            files(&search(
                &cache.corpus(&both(), SearchKind::Function).unwrap(),
                "added"
            ))
            .len(),
            1
        );

        let more = Projects::open(&root, std::slice::from_ref(&third)).unwrap();
        cache.corpus(&more, SearchKind::Function).unwrap();
        assert_eq!(cache.engines.len(), MAX_PROJECT_SETS);
    }
}
