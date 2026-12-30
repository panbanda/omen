//! Code analyzers for various metrics and issues.

pub mod changes;
pub mod churn;
pub mod cohesion;
pub mod complexity;
pub mod deadcode;
pub mod defect;
pub mod duplicates;
pub mod flags;
pub mod graph;
pub mod hotspot;
pub mod impact;
#[cfg(feature = "mutation")]
pub mod mutation;
pub mod outline;
pub mod ownership;
pub mod repomap;
pub mod satd;
pub mod security;
pub mod smells;
pub mod stubs;
pub mod tdg;
pub mod temporal;
pub mod weak_tests;

// Re-export analyzer types for convenience
pub use complexity::Analyzer as ComplexityAnalyzer;
pub use satd::Analyzer as SatdAnalyzer;
pub use stubs::Analyzer as StubsAnalyzer;
