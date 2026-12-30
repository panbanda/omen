//! The use of a coverage report in mutation testing: only the mutants on the
//! covered lines run. The module [`crate::test_coverage`] reads the report.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::{Mutant, MutationResult};

pub use crate::test_coverage::*;

impl CoverageData {
    /// Filter mutants to only those on covered lines.
    ///
    /// Returns a tuple of (covered_mutants, uncovered_mutants).
    pub fn filter_covered(&self, mutants: Vec<Mutant>) -> (Vec<Mutant>, Vec<Mutant>) {
        let mut covered = Vec::new();
        let mut uncovered = Vec::new();

        for mutant in mutants {
            if self.is_covered(&mutant.file_path, mutant.line) {
                covered.push(mutant);
            } else {
                uncovered.push(mutant);
            }
        }

        (covered, uncovered)
    }

    /// Calculate coverage-weighted mutation score.
    ///
    /// This weights each mutant by whether it's on a covered line.
    /// Mutants on covered lines that survive are worse than mutants on
    /// uncovered lines that survive (since uncovered lines aren't tested anyway).
    ///
    /// Formula: weighted_score = covered_killed / covered_total
    /// This only counts mutants on covered lines, giving a more accurate
    /// picture of test effectiveness.
    pub fn weighted_score(&self, results: &[MutationResult]) -> f64 {
        let mut covered_killed = 0;
        let mut covered_total = 0;

        for result in results {
            if self.is_covered(&result.mutant.file_path, result.mutant.line)
                && result.status.counts_for_score()
            {
                covered_total += 1;
                if result.status.is_killed() {
                    covered_killed += 1;
                }
            }
        }

        if covered_total == 0 {
            return 0.0;
        }

        covered_killed as f64 / covered_total as f64
    }
}

/// Mutation-coverage matrix mapping mutants to tests and vice versa.
///
/// This allows efficient lookup of which tests are relevant for a given mutant.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoverageMatrix {
    /// Map from mutant ID to test names that cover the mutant's location.
    pub mutant_to_tests: HashMap<String, Vec<String>>,
    /// Map from test name to mutant IDs that the test covers.
    pub test_to_mutants: HashMap<String, Vec<String>>,
}

impl CoverageMatrix {
    /// Build a coverage matrix from coverage data and mutants.
    ///
    /// Note: This is a simplified implementation that maps mutants to tests
    /// based on file coverage. For full accuracy, you'd need per-test coverage.
    pub fn build(_coverage: &CoverageData, mutants: &[Mutant]) -> Self {
        let mut mutant_to_tests: HashMap<String, Vec<String>> = HashMap::new();
        let mut test_to_mutants: HashMap<String, Vec<String>> = HashMap::new();

        // For each mutant, we create a placeholder test entry
        // In practice, this would be populated from per-test coverage data
        for mutant in mutants {
            let test_name = format!("test_{}", mutant.file_path.display());
            mutant_to_tests
                .entry(mutant.id.clone())
                .or_default()
                .push(test_name.clone());
            test_to_mutants
                .entry(test_name)
                .or_default()
                .push(mutant.id.clone());
        }

        Self {
            mutant_to_tests,
            test_to_mutants,
        }
    }

    /// Get tests relevant to a specific mutant.
    pub fn get_relevant_tests(&self, mutant_id: &str) -> &[String] {
        self.mutant_to_tests
            .get(mutant_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Get mutants covered by a specific test.
    pub fn get_covered_mutants(&self, test_name: &str) -> &[String] {
        self.test_to_mutants
            .get(test_name)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::*;
    use crate::analyzers::mutation::MutantStatus;

    fn make_mutant(id: &str, path: &str, line: u32) -> Mutant {
        Mutant::new(id, path, "CRR", line, 1, "42", "0", "test mutation", (0, 2))
    }

    fn make_result(mutant: Mutant, status: MutantStatus) -> MutationResult {
        MutationResult::new(mutant, status, 100)
    }

    #[test]
    fn test_coverage_data_filter_covered_separates_mutants() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        lines.insert(20);
        coverage.files.insert(path, lines);

        let mutants = vec![
            make_mutant("1", "src/main.rs", 10),  // covered
            make_mutant("2", "src/main.rs", 15),  // not covered
            make_mutant("3", "src/main.rs", 20),  // covered
            make_mutant("4", "src/other.rs", 10), // different file
        ];

        let (covered, uncovered) = coverage.filter_covered(mutants);

        assert_eq!(covered.len(), 2);
        assert_eq!(uncovered.len(), 2);
        assert_eq!(covered[0].id, "1");
        assert_eq!(covered[1].id, "3");
        assert_eq!(uncovered[0].id, "2");
        assert_eq!(uncovered[1].id, "4");
    }

    #[test]
    fn test_coverage_data_filter_covered_empty_mutants() {
        let coverage = CoverageData::new();
        let (covered, uncovered) = coverage.filter_covered(vec![]);

        assert!(covered.is_empty());
        assert!(uncovered.is_empty());
    }

    #[test]
    fn test_coverage_data_filter_covered_all_covered() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(1);
        lines.insert(2);
        lines.insert(3);
        coverage.files.insert(path, lines);

        let mutants = vec![
            make_mutant("1", "src/main.rs", 1),
            make_mutant("2", "src/main.rs", 2),
            make_mutant("3", "src/main.rs", 3),
        ];

        let (covered, uncovered) = coverage.filter_covered(mutants);

        assert_eq!(covered.len(), 3);
        assert!(uncovered.is_empty());
    }

    #[test]
    fn test_coverage_data_filter_covered_none_covered() {
        let coverage = CoverageData::new();

        let mutants = vec![
            make_mutant("1", "src/main.rs", 1),
            make_mutant("2", "src/main.rs", 2),
        ];

        let (covered, uncovered) = coverage.filter_covered(mutants);

        assert!(covered.is_empty());
        assert_eq!(uncovered.len(), 2);
    }

    #[test]
    fn test_coverage_data_weighted_score_all_killed() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        lines.insert(20);
        coverage.files.insert(path, lines);

        let results = vec![
            make_result(make_mutant("1", "src/main.rs", 10), MutantStatus::Killed),
            make_result(make_mutant("2", "src/main.rs", 20), MutantStatus::Killed),
        ];

        let score = coverage.weighted_score(&results);
        assert!((score - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_coverage_data_weighted_score_mixed() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        lines.insert(20);
        coverage.files.insert(path, lines);

        let results = vec![
            make_result(make_mutant("1", "src/main.rs", 10), MutantStatus::Killed),
            make_result(make_mutant("2", "src/main.rs", 20), MutantStatus::Survived),
        ];

        let score = coverage.weighted_score(&results);
        assert!((score - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_coverage_data_weighted_score_ignores_uncovered() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        coverage.files.insert(path, lines);

        let results = vec![
            make_result(make_mutant("1", "src/main.rs", 10), MutantStatus::Killed),
            make_result(make_mutant("2", "src/main.rs", 99), MutantStatus::Survived), // uncovered
        ];

        // Only the covered mutant (killed) should count
        let score = coverage.weighted_score(&results);
        assert!((score - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_coverage_data_weighted_score_empty() {
        let coverage = CoverageData::new();
        let results: Vec<MutationResult> = vec![];

        let score = coverage.weighted_score(&results);
        assert!((score - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_coverage_data_weighted_score_no_covered_mutants() {
        let coverage = CoverageData::new();
        let results = vec![make_result(
            make_mutant("1", "src/main.rs", 10),
            MutantStatus::Survived,
        )];

        let score = coverage.weighted_score(&results);
        assert!((score - 0.0).abs() < f64::EPSILON);
    }

    // ========================================================================
    // CoverageMatrix tests
    // ========================================================================

    #[test]
    fn test_coverage_matrix_build() {
        let coverage = CoverageData::new();
        let mutants = vec![
            make_mutant("1", "src/main.rs", 10),
            make_mutant("2", "src/lib.rs", 20),
        ];

        let matrix = CoverageMatrix::build(&coverage, &mutants);

        assert_eq!(matrix.mutant_to_tests.len(), 2);
        assert!(matrix.mutant_to_tests.contains_key("1"));
        assert!(matrix.mutant_to_tests.contains_key("2"));
    }

    #[test]
    fn test_coverage_matrix_get_relevant_tests() {
        let coverage = CoverageData::new();
        let mutants = vec![make_mutant("1", "src/main.rs", 10)];

        let matrix = CoverageMatrix::build(&coverage, &mutants);

        let tests = matrix.get_relevant_tests("1");
        assert!(!tests.is_empty());
        assert!(tests[0].contains("src/main.rs"));
    }

    #[test]
    fn test_coverage_matrix_get_relevant_tests_unknown_mutant() {
        let matrix = CoverageMatrix::default();
        let tests = matrix.get_relevant_tests("nonexistent");
        assert!(tests.is_empty());
    }

    #[test]
    fn test_coverage_matrix_get_covered_mutants() {
        let coverage = CoverageData::new();
        let mutants = vec![make_mutant("1", "src/main.rs", 10)];

        let matrix = CoverageMatrix::build(&coverage, &mutants);

        let test_name = format!("test_{}", "src/main.rs");
        let covered = matrix.get_covered_mutants(&test_name);
        assert_eq!(covered.len(), 1);
        assert_eq!(covered[0], "1");
    }

    #[test]
    fn test_coverage_matrix_get_covered_mutants_unknown_test() {
        let matrix = CoverageMatrix::default();
        let covered = matrix.get_covered_mutants("nonexistent_test");
        assert!(covered.is_empty());
    }

    #[test]
    fn test_coverage_matrix_serialization() {
        let coverage = CoverageData::new();
        let mutants = vec![make_mutant("1", "test.rs", 10)];
        let matrix = CoverageMatrix::build(&coverage, &mutants);

        let json = serde_json::to_string(&matrix).expect("serialize");
        let deserialized: CoverageMatrix = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(deserialized.mutant_to_tests.len(), 1);
    }
}
