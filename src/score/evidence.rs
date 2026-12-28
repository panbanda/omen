//! Tells if an analyzer result has data for a component of the score.
//!
//! A result without data is not a good result. Its component thus has no part
//! in the score, and the score names it with the reason.

use crate::analyzers;

pub(super) const NO_FILES: &str = "the code has no source files";

pub(super) trait Evidence {
    /// The reason that the result cannot give a score, if there is one.
    fn missing(&self) -> Option<&'static str>;
}

macro_rules! evidence {
    ($analyzer:ident, $count:expr, $reason:expr) => {
        impl Evidence for analyzers::$analyzer::Analysis {
            fn missing(&self) -> Option<&'static str> {
                let count: fn(&Self) -> usize = $count;
                (count(self) == 0).then_some($reason)
            }
        }
    };
}

evidence!(
    complexity,
    |r| r.summary.total_functions,
    "the code has no functions"
);
evidence!(
    deadcode,
    |r| r.summary.total_definitions,
    "the code has no definitions"
);
evidence!(
    churn,
    |r| r.summary.total_files_changed,
    "the window has no change of a file"
);
evidence!(duplicates, |r| r.total_files_scanned, NO_FILES);
evidence!(
    cohesion,
    |r| r.summary.total_classes,
    "the code has no classes"
);
evidence!(
    ownership,
    |r| r.summary.total_files,
    "git gives no owner for the files"
);
evidence!(defect, |r| r.summary.total_files, NO_FILES);
evidence!(tdg, |r| r.total_files, NO_FILES);
evidence!(
    graph,
    |r| r.summary.total_nodes,
    "the dependency graph has no nodes"
);
evidence!(
    smells,
    |r| r.summary.total_components,
    "the dependency graph has no components"
);
