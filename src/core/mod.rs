//! Core types and traits for code analysis.

mod analyzer;
mod atomic_file;
mod content_source;
pub mod decimal;
mod error;
pub(crate) mod file_set;
mod language;
mod not_analyzed;
pub mod progress;
mod selection;
mod source_file;
mod utils;

pub use analyzer::{AnalysisContext, AnalysisResult, Analyzer, RowFilter, Summary};
pub use atomic_file::write_atomically;
pub use content_source::{ContentSource, FilesystemSource, TreeSource};
pub use error::{Error, Result};
pub use file_set::FileSet;
pub use language::{is_dot_h, HeaderLanguage, Language};
pub use not_analyzed::{LanguageFiles, NamedFiles, NotAnalyzed, NOT_ANALYZED};
pub use progress::{create_progress, create_spinner, is_tty, ProgressBuilder, ProgressTracker};
pub use selection::Selection;
pub use source_file::SourceFile;
pub use utils::{full_days, hex, is_test_file, percentile, rfc3339};

#[cfg(test)]
mod shared_helper_tests {
    use super::{full_days, hex, is_test_file, percentile, rfc3339};
    use std::path::Path;

    #[test]
    fn test_percentile_uses_rounded_len_minus_one_index() {
        let values: Vec<u32> = (1..=10).collect();
        assert_eq!(percentile(&values, 90.0), 9);
    }

    #[test]
    fn test_rfc3339_has_a_numeric_offset_and_the_fraction_of_a_second() {
        let time = jiff::Timestamp::new(1_710_273_601, 0).unwrap();
        assert_eq!(rfc3339(time), "2024-03-12T20:00:01+00:00");
        let time = jiff::Timestamp::new(1_710_273_601, 123_456_789).unwrap();
        assert_eq!(rfc3339(time), "2024-03-12T20:00:01.123456789+00:00");
        assert_eq!(rfc3339(time).parse::<jiff::Timestamp>().unwrap(), time);
    }

    #[test]
    fn test_full_days_cuts_toward_zero() {
        let at = |seconds| jiff::Timestamp::from_second(seconds).unwrap();
        assert_eq!(full_days(at(0), at(86_399)), 0);
        assert_eq!(full_days(at(0), at(86_400)), 1);
        assert_eq!(full_days(at(86_399), at(0)), 0);
        assert_eq!(full_days(at(3 * 86_400), at(0)), -3);
    }

    #[test]
    fn test_hex_keeps_the_leading_zero_of_each_byte() {
        assert_eq!(hex(&[0x00, 0x0f, 0xa0, 0xff]), "000fa0ff");
    }

    #[test]
    fn test_percentile_handles_empty_and_endpoints() {
        assert_eq!(percentile::<u32>(&[], 90.0), 0);
        assert_eq!(percentile(&[10, 20, 30], 0.0), 10);
        assert_eq!(percentile(&[10, 20, 30], 100.0), 30);
    }

    #[test]
    fn test_is_test_file_uses_path_components_not_substrings() {
        assert!(!is_test_file(Path::new("src/contest_runner.rs")));
        assert!(!is_test_file(Path::new("test.rs")));
        assert!(is_test_file(Path::new("src/test_utils.rs")));
        assert!(is_test_file(Path::new("packages/app/__tests__/app.ts")));
        assert!(is_test_file(Path::new("src/test/java/FooTest.java")));
        assert!(is_test_file(Path::new("spec/models/user_spec.rb")));
    }
}
