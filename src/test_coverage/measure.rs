//! The files of a coverage report as the files of a directory, with a check
//! that the report is for the content that omen reads.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::{parse_auto, CoverageData};
use crate::core::{Error, Result};
use crate::git::GitRepo;

/// The names of files that a sentence has.
const NAMED_FILES: usize = 5;

/// The executable lines of the files of one directory. Each path is from that
/// directory.
#[derive(Debug, Clone)]
pub struct Coverage {
    lines: HashMap<String, BTreeMap<u32, bool>>,
    /// The files whose executable lines are the first lines of statements.
    statement_starts: HashSet<String>,
    /// The time of the last change of the report.
    written: Option<SystemTime>,
}

/// What a report says about one file.
#[derive(Debug, PartialEq, Eq)]
pub enum FileLines<'a> {
    /// The executable lines, and whether each line ran.
    Known(&'a BTreeMap<u32, bool>),
    /// The report does not have the file.
    NotInReport,
    /// The report has an executable line that is not in the content of the
    /// file. Thus the report is for a different content, and no line of it is
    /// correct.
    OutOfDate,
}

/// A file that has no number, or whose numbers can be wrong.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FileRow {
    pub file: String,
    pub is_test: bool,
}

/// The files that a coverage report does not measure as they are now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportState {
    /// The files that the report does not have. They have no number.
    pub not_in_report: Vec<FileRow>,
    /// The files for which the report has a line that is not in the content.
    /// They have no number.
    pub out_of_date: Vec<FileRow>,
    /// The files that changed after the test run wrote the report. The numbers
    /// can be wrong.
    pub newer_than_report: Vec<FileRow>,
}

impl ReportState {
    pub fn sort(&mut self) {
        self.not_in_report.sort();
        self.out_of_date.sort();
        self.newer_than_report.sort();
    }

    /// One sentence for each list that has a file.
    pub fn sentences(&self) -> Vec<String> {
        [
            (
                &self.not_in_report,
                "The coverage report does not have",
                "thus the coverage does not count them",
            ),
            (
                &self.out_of_date,
                "The coverage report is for a different content of",
                "thus the coverage does not count them. Run the tests again",
            ),
            (
                &self.newer_than_report,
                "The coverage report is older than",
                "thus the coverage of them can be wrong. Run the tests again",
            ),
        ]
        .into_iter()
        .filter(|(files, ..)| !files.is_empty())
        .map(|(files, start, end)| format!("{start} {}, {end}.", named(files)))
        .collect()
    }
}

/// The number of files with the names of the first ones. The files that are
/// not test code come first.
fn named(files: &[FileRow]) -> String {
    let mut rows: Vec<&FileRow> = files.iter().collect();
    rows.sort_by_key(|row| (row.is_test, &row.file));
    let names: Vec<&str> = rows
        .iter()
        .take(NAMED_FILES)
        .map(|row| row.file.as_str())
        .collect();
    let more = files.len() - names.len();
    let more = if more > 0 {
        format!(", and {more} more")
    } else {
        String::new()
    };
    format!("{} file(s) ({}{more})", files.len(), names.join(", "))
}

impl Coverage {
    /// Reads a report for the files of `directory`. `files` has the files
    /// whose Go modules can be in the report.
    ///
    /// A path in the report is absolute, or relative to the directory, or
    /// relative to the repository, or it starts with the name of a Go module.
    /// It is an error when no file of the report is in the repository, and when
    /// the relative paths agree with the directory and with the repository.
    pub fn read(report: &Path, directory: &Path, files: &[PathBuf]) -> Result<Self> {
        let data = parse_auto(report)?;
        let written = std::fs::metadata(report)
            .and_then(|metadata| metadata.modified())
            .ok();
        let directory = directory.canonicalize()?;
        let repository = GitRepo::open(&directory)
            .and_then(|repo| Ok(repo.root().canonicalize()?))
            .unwrap_or_else(|_| directory.clone());
        let prefix = directory
            .strip_prefix(&repository)
            .unwrap_or(Path::new(""))
            .to_path_buf();
        let modules = go_modules(&repository, files.iter().map(|file| prefix.join(file)));
        let start = start_of_paths(&data, &directory, &repository, &modules, report)?;

        let is_empty = data.lines.is_empty();
        let example = data.lines.keys().min().cloned();
        let data = data.map_paths(|path| {
            let file = in_module(path, &modules).map(|file| repository.join(file));
            let file = file.unwrap_or_else(|| start.join(path));
            let file = file.canonicalize().ok()?;
            Some(file.strip_prefix(&repository).ok()?.to_path_buf())
        });
        if let (false, true, Some(example)) = (is_empty, data.lines.is_empty(), example) {
            return Err(Error::InvalidArgument(format!(
                "The coverage report {} has no file of {}. One file of the report is {}",
                report.display(),
                repository.display(),
                example.display()
            )));
        }
        let name = |path: &Path| {
            let path = path.strip_prefix(&prefix).ok()?;
            Some(path.to_string_lossy().replace('\\', "/"))
        };
        let mut lines: HashMap<String, BTreeMap<u32, bool>> = data
            .lines
            .into_iter()
            .filter_map(|(path, lines)| Some((name(&path)?, lines)))
            .collect();
        for lines in lines.values_mut() {
            // A tool uses the line 0 for code without a place in the file.
            lines.remove(&0);
        }
        Ok(Self {
            lines,
            statement_starts: data
                .statement_starts
                .iter()
                .filter_map(|path| name(path))
                .collect(),
            written,
        })
    }

    /// What the report says about a file with the given content.
    pub fn of_file(&self, file: &str, content: &[u8]) -> FileLines<'_> {
        let Some(lines) = self.lines.get(file) else {
            return FileLines::NotInReport;
        };
        let text: Vec<&[u8]> = content.split(|byte| *byte == b'\n').collect();
        let count = text.len() - usize::from(text.last().is_some_and(|last| last.is_empty()));
        let after_the_end = lines
            .last_key_value()
            .is_some_and(|(line, _)| *line as usize > count);
        let empty_statement = || {
            self.statement_starts.contains(file)
                && lines
                    .keys()
                    .any(|line| text[*line as usize - 1].trim_ascii().is_empty())
        };
        if after_the_end || empty_statement() {
            FileLines::OutOfDate
        } else {
            FileLines::Known(lines)
        }
    }

    /// The file changed after the report. A file that does not exist is not newer.
    pub fn is_older_than(&self, file: &Path) -> bool {
        let modified = std::fs::metadata(file).and_then(|metadata| metadata.modified());
        matches!((self.written, modified), (Some(written), Ok(modified)) if modified > written)
    }
}

/// The directory at which the relative paths of a report start: the directory
/// of the analysis or the repository, whichever has more of the files.
fn start_of_paths(
    data: &CoverageData,
    directory: &Path,
    repository: &Path,
    modules: &[(String, PathBuf)],
    report: &Path,
) -> Result<PathBuf> {
    let relative: Vec<&PathBuf> = data
        .lines
        .keys()
        .filter(|path| path.is_relative() && in_module(path, modules).is_none())
        .collect();
    let found = |start: &Path| {
        let files = relative.iter().filter(|path| start.join(path).is_file());
        files.count()
    };
    if directory == repository {
        return Ok(repository.to_path_buf());
    }
    match (found(directory), found(repository)) {
        (one, other) if one > other => Ok(directory.to_path_buf()),
        (one, other) if one < other || one == 0 => Ok(repository.to_path_buf()),
        _ => Err(Error::InvalidArgument(format!(
            "The paths of the coverage report {} can start at {} and at {}. Give the repository as the path, or write the report with absolute paths",
            report.display(),
            directory.display(),
            repository.display()
        ))),
    }
}

/// The path in the repository of a path that starts with the name of a Go module.
pub(super) fn in_module(path: &Path, modules: &[(String, PathBuf)]) -> Option<PathBuf> {
    modules
        .iter()
        .filter_map(|(name, directory)| Some((name, directory.join(path.strip_prefix(name).ok()?))))
        .max_by_key(|(name, _)| name.len())
        .map(|(_, path)| path)
}

/// The name and the directory of each Go module that has a file of the list.
/// The paths are from `root`.
pub fn go_modules(root: &Path, files: impl IntoIterator<Item = PathBuf>) -> Vec<(String, PathBuf)> {
    let directories: BTreeSet<PathBuf> = files
        .into_iter()
        .filter(|file| file.extension().is_some_and(|extension| extension == "go"))
        .flat_map(|file| {
            let above: Vec<PathBuf> = file.ancestors().skip(1).map(Path::to_path_buf).collect();
            above
        })
        .collect();
    directories
        .into_iter()
        .filter_map(|directory| {
            let manifest = root.join(&directory).join("go.mod");
            let text = std::fs::read_to_string(manifest).ok()?;
            let name = text.lines().find_map(|line| {
                let name = line.trim().strip_prefix("module ")?;
                Some(
                    name.split("//")
                        .next()?
                        .trim()
                        .trim_matches('"')
                        .to_string(),
                )
            })?;
            Some((name, directory))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, file: &str, text: &str) -> PathBuf {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn known(coverage: &Coverage, file: &str, content: &str) -> Option<Vec<(u32, bool)>> {
        match coverage.of_file(file, content.as_bytes()) {
            FileLines::Known(lines) => Some(lines.iter().map(|(l, ran)| (*l, *ran)).collect()),
            _ => None,
        }
    }

    #[test]
    fn test_a_file_that_the_report_does_not_have_has_no_number() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "a.c", "a\nb\n");
        let report = write(temp.path(), "lcov.info", "SF:a.c\nDA:1,1\nDA:2,0\nDA:0,1\n");
        let coverage = Coverage::read(&report, temp.path(), &[]).unwrap();
        assert_eq!(
            known(&coverage, "a.c", "a\nb\n"),
            Some(vec![(1, true), (2, false)])
        );
        assert_eq!(coverage.of_file("b.c", b"a\n"), FileLines::NotInReport);
    }

    #[test]
    fn test_a_line_that_the_content_does_not_have_makes_the_report_out_of_date() {
        let temp = tempfile::tempdir().unwrap();
        write(temp.path(), "a.c", "");
        write(temp.path(), "a.py", "");
        let report = write(temp.path(), "lcov.info", "SF:a.c\nDA:2,1\n");
        let coverage = Coverage::read(&report, temp.path(), &[]).unwrap();
        for (content, is_known) in [
            ("a\n", false),
            ("a", false),
            ("a\n\n", true),
            ("a\nb", true),
        ] {
            assert_eq!(
                known(&coverage, "a.c", content).is_some(),
                is_known,
                "{content:?}"
            );
        }
        // coverage.py gives the first line of a statement, which is not empty.
        let report = write(
            temp.path(),
            "coverage.json",
            r#"{"files":{"a.py":{"executed_lines":[2],"missing_lines":[]}}}"#,
        );
        let coverage = Coverage::read(&report, temp.path(), &[]).unwrap();
        assert!(known(&coverage, "a.py", "a = 1\nb = 2\n").is_some());
        assert_eq!(
            coverage.of_file("a.py", b"a = 1\n  \nb = 2\n"),
            FileLines::OutOfDate
        );
    }

    #[test]
    fn test_a_file_that_changed_after_the_report_is_newer() {
        let temp = tempfile::tempdir().unwrap();
        let file = write(temp.path(), "a.c", "a\n");
        let report = write(temp.path(), "lcov.info", "SF:a.c\nDA:1,1\n");
        let at = |path: &Path, seconds: u64| {
            let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(time).unwrap();
        };
        at(&report, 1000);
        at(&file, 1000);
        let coverage = Coverage::read(&report, temp.path(), &[]).unwrap();
        assert!(!coverage.is_older_than(&file));
        at(&file, 1001);
        assert!(coverage.is_older_than(&file));
        assert!(!coverage.is_older_than(&temp.path().join("absent.c")));
    }

    #[test]
    fn test_the_paths_start_at_the_directory_that_has_the_files() {
        let repo = crate::git::test_repo::TestRepo::new();
        let root = repo.path();
        repo.write("sub/a.c", "a\n")
            .write("sub/only.c", "a\n")
            .write("a.c", "a\n")
            .write("sub/go.go", "package a\n")
            .write("go.mod", "module example.com/shop // the module\n");
        let sub = root.join("sub");
        let read = |text: String| {
            let report = write(root, "lcov.info", &text);
            Coverage::read(&report, &sub, &[PathBuf::from("go.go")]).map(|coverage| {
                let mut files: Vec<String> = coverage.lines.into_keys().collect();
                files.sort();
                files
            })
        };
        let of = |files: &[&str]| -> String {
            files
                .iter()
                .map(|file| format!("SF:{file}\nDA:1,1\nend_of_record\n"))
                .collect()
        };
        assert_eq!(read(of(&["sub/a.c", "a.c"])).unwrap(), ["a.c"]);
        assert_eq!(read(of(&["a.c", "only.c"])).unwrap(), ["a.c", "only.c"]);
        let absolute = sub.join("a.c");
        assert_eq!(read(of(&[absolute.to_str().unwrap()])).unwrap(), ["a.c"]);
        assert_eq!(
            read(of(&["example.com/shop/sub/go.go"])).unwrap(),
            ["go.go"]
        );
        // The file `a.c` is in the directory and in the repository.
        let error = read(of(&["a.c"])).unwrap_err().to_string();
        assert!(error.contains("can start at"), "{error}");
        let error = read(of(&["/ci/build/a.c"])).unwrap_err().to_string();
        assert!(error.contains("/ci/build/a.c"), "{error}");
        // The report is for the repository, and it has no file of the directory.
        write(root, "top.c", "a\n");
        assert!(read(of(&["top.c"])).unwrap().is_empty());
    }

    #[test]
    fn test_a_sentence_names_the_files_that_are_not_test_code_first() {
        let row = |file: &str, is_test| FileRow {
            file: file.to_string(),
            is_test,
        };
        let mut state = ReportState::default();
        assert!(state.sentences().is_empty());
        state.not_in_report = vec![row("a_test.go", true), row("b.go", false)];
        assert_eq!(
            state.sentences(),
            ["The coverage report does not have 2 file(s) (b.go, a_test.go), thus the coverage does not count them."]
        );
    }
}
