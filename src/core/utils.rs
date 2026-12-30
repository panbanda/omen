use std::path::Path;

use jiff::tz::Offset;
use jiff::Timestamp;

/// Return the percentile at the rounded `p / 100 * (len - 1)` index.
///
/// This definition selects the nearest observed value without interpolation.
/// The input must already be sorted. Empty inputs return `T::default()`.
pub fn percentile<T: Copy + Default>(sorted: &[T], p: f64) -> T {
    if sorted.is_empty() {
        return T::default();
    }

    let percentile = p.clamp(0.0, 100.0);
    let index = (percentile / 100.0 * (sorted.len() - 1) as f64).round() as usize;
    sorted[index]
}

/// Return whether a path follows a supported test-file convention.
pub fn is_test_file(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    let normalized = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let parts: Vec<&str> = normalized.split('/').collect();

    if parts.iter().any(|part| {
        matches!(
            *part,
            "test"
                | "tests"
                | "spec"
                | "specs"
                | "__tests__"
                | "__mocks__"
                | "test_helpers"
                | "testdata"
                | "fixtures"
        )
    }) {
        return true;
    }

    let Some(filename) = parts.last() else {
        return false;
    };
    filename.starts_with("test_")
        || filename.contains("_test.")
        || filename.contains("_spec.")
        || (filename.matches('.').count() >= 2
            && filename
                .split('.')
                .rev()
                .nth(1)
                .is_some_and(|segment| segment == "test" || segment == "spec"))
}

/// The RFC 3339 text of `time` in UTC, with the numeric offset `+00:00`.
pub fn rfc3339(time: Timestamp) -> String {
    time.display_with_offset(Offset::UTC).to_string()
}

/// The number of full days of 24 hours from `start` to `end`. It is negative when `end` is
/// before `start`.
pub fn full_days(start: Timestamp, end: Timestamp) -> i64 {
    end.duration_since(start).as_hours() / 24
}

/// The lowercase hexadecimal text of `bytes`, for a digest.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
