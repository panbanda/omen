//! The timing job of the CI names its test targets. A target with a timing
//! test that the job does not name would not run in any job.

use std::collections::BTreeSet;
use std::path::Path;

/// The `timing_` tests of `tests/` are in the targets that the timing job runs.
#[test]
fn the_timing_job_runs_each_target_with_a_timing_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workflow = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    let words: Vec<&str> = workflow.split_whitespace().collect();
    let named: BTreeSet<String> = words
        .windows(2)
        .filter(|pair| pair[0] == "--test")
        // The ledger job runs these targets with a different filter.
        .filter(|pair| !matches!(pair[1], "truth" | "corpus_truth" | "retrieval"))
        .map(|pair| pair[1].to_string())
        .collect();

    let mut with_timing_tests = BTreeSet::new();
    for entry in std::fs::read_dir(root.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        if text
            .lines()
            .any(|line| line.trim().starts_with("fn timing_"))
        {
            with_timing_tests.insert(path.file_stem().unwrap().to_string_lossy().to_string());
        }
    }

    assert_eq!(named, with_timing_tests);
    assert!(words.contains(&"--lib"), "the library has timing tests");
    assert!(workflow.contains("-- --ignored timing_"));
}

/// A Linux binary needs the C library of the image that links it. The label of
/// the newest image moves, thus a release then stops to run on the older
/// distributions.
#[test]
fn a_linux_release_has_a_fixed_image_and_a_fixed_c_library() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workflow = std::fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    let lines: Vec<&str> = workflow.lines().map(str::trim).collect();

    let mut with_c_library = 0;
    for (position, line) in lines.iter().enumerate() {
        if !(line.starts_with("- target:") && line.ends_with("-linux-gnu")) {
            continue;
        }
        let entry: Vec<&str> = lines[position + 1..]
            .iter()
            .copied()
            .take_while(|line| !line.is_empty() && !line.starts_with('-'))
            .collect();
        let image = entry.iter().find(|line| line.starts_with("os:")).unwrap();
        assert!(!image.ends_with("-latest"), "{line}: {image}");
        with_c_library += usize::from(entry.contains(&"glibc: \"2.28\""));
    }
    assert_eq!(with_c_library, 2);
}
