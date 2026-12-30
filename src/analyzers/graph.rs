//! Dependency graph analyzer.
//!
//! Builds a directed graph of file dependencies, calculates graph metrics,
//! detects cycles, and outputs Mermaid diagrams.
//!
//! # Key Metrics
//!
//! - **PageRank**: Importance based on incoming edges
//!   Reference: Page, Brin, Motwani, Winograd (1999) "The PageRank Citation Ranking"
//!   Damping factor 0.85 is the canonical value.
//!
//! - **Betweenness Centrality**: How often a node appears on shortest paths
//!   Reference: Brandes, U. (2001) "A Faster Algorithm for Betweenness Centrality"
//!
//! - **Instability**: out_degree / (in_degree + out_degree)
//!   Reference: Martin, R.C. (2003) "Agile Software Development"
//!   Measures tendency to change (1.0 = maximally unstable, 0.0 = maximally stable)
//!
//! - **Cycle Detection**: Uses Tarjan's SCC algorithm
//!   Reference: Tarjan, R. (1972) "Depth-first search and linear graph algorithms"
//!
//! # Known Limitation
//!
//! PageRank implementation does not redistribute dangling node mass uniformly,
//! which may slightly affect scores in sparse graphs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::visit::EdgeRef;
use petgraph::Direction;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Result, RowFilter};
use crate::index::dependencies::{
    build_dependency_graph, file_dependencies, file_import_specifiers,
};
use crate::index::graph::{cyclic_components, pagerank, PageRankOptions};
use crate::parser::Parser;

/// Graph analyzer configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// PageRank damping factor (default: 0.85).
    pub damping: f64,
    /// PageRank max iterations (default: 100).
    pub max_iterations: usize,
    /// PageRank convergence tolerance (default: 1e-6).
    pub tolerance: f64,
    /// Resolve relative imports to absolute paths.
    pub resolve_imports: bool,
    /// Include external dependencies.
    pub include_external: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            damping: 0.85,
            max_iterations: 100,
            tolerance: 1e-6,
            resolve_imports: true,
            include_external: false,
        }
    }
}

/// Graph analyzer.
pub struct Analyzer {
    #[allow(dead_code)]
    parser: Parser,
    config: Config,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            parser: Parser::new(),
            config: Config::default(),
        }
    }

    pub fn with_config(config: Config) -> Self {
        Self {
            parser: Parser::new(),
            config,
        }
    }

    /// Analyze a directory and build dependency graph.
    pub fn analyze_project(&self, root: &Path) -> Result<Analysis> {
        use crate::config::Config as AppConfig;
        use crate::core::FileSet;

        let config = AppConfig::default();
        let file_set = FileSet::from_path(root, &config)?;
        let ctx = AnalysisContext::new(&file_set, &config, Some(root));
        self.analyze_files(&ctx)
    }

    /// Analyze a set of files and build dependency graph.
    /// Uses ctx.read_file() to support both filesystem and git tree sources.
    pub fn analyze_files(&self, ctx: &AnalysisContext<'_>) -> Result<Analysis> {
        let index = ctx.code_index()?;
        // Shared with `smells`, so the two analyzers cannot disagree on the
        // edges that they build for the same input.
        let file_imports = if self.config.resolve_imports {
            file_dependencies(&index, self.config.include_external)
        } else {
            file_import_specifiers(&index)
        };

        // Build graph applying the shared edge rules (no self-loops, no
        // parallel edges for a repeated import) -- the same rules `smells`
        // applies, via the same function.
        let (graph, node_indices) =
            build_dependency_graph(&file_imports, self.config.include_external);

        // Calculate metrics
        let scores = pagerank(
            &graph,
            &PageRankOptions {
                damping: self.config.damping,
                max_iterations: self.config.max_iterations,
                tolerance: self.config.tolerance,
            },
        );
        let betweenness = self.calculate_betweenness(&graph);
        // A cycle is a set of files, thus the order of the traversal has no
        // meaning. The members of each cycle and the cycles are in sorted order.
        let mut cycles: Vec<Vec<String>> = cyclic_components(&graph)
            .into_iter()
            .map(|component| {
                let mut members: Vec<String> = component
                    .into_iter()
                    .map(|idx| graph[idx].clone())
                    .collect();
                members.sort();
                members
            })
            .collect();
        cycles.sort();

        // Build nodes with metrics
        let mut nodes: Vec<Node> = Vec::new();
        for (path, &idx) in &node_indices {
            let in_deg = graph.edges_directed(idx, Direction::Incoming).count();
            let out_deg = graph.edges_directed(idx, Direction::Outgoing).count();
            let total_deg = in_deg + out_deg;
            let instability = if total_deg > 0 {
                out_deg as f64 / total_deg as f64
            } else {
                0.0
            };

            nodes.push(Node {
                file: path.clone(),
                pagerank: scores[idx.index()],
                betweenness: *betweenness.get(&idx).unwrap_or(&0.0),
                in_degree: in_deg,
                out_degree: out_deg,
                instability,
            });
        }

        // The node list comes from a `HashMap`. The path makes the order total.
        nodes.sort_by(|a, b| {
            b.pagerank
                .total_cmp(&a.pagerank)
                .then_with(|| a.file.cmp(&b.file))
        });

        // Build edges list
        let mut edges: Vec<Edge> = graph
            .edge_references()
            .map(|e| {
                let from = &graph[e.source()];
                let to = &graph[e.target()];
                Edge {
                    from: from.clone(),
                    to: to.clone(),
                }
            })
            .collect();
        edges.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));

        // Calculate summary
        let total_nodes = nodes.len();
        let total_edges = edges.len();
        let avg_degree = if total_nodes > 0 {
            (2.0 * total_edges as f64) / total_nodes as f64
        } else {
            0.0
        };

        Ok(Analysis {
            nodes,
            edges,
            cycles,
            summary: AnalysisSummary {
                total_nodes,
                total_edges,
                avg_degree,
                cycle_count: 0, // Will be set from cycles.len()
            },
        })
    }

    /// Calculate betweenness centrality using Brandes' algorithm with parallel BFS.
    fn calculate_betweenness(&self, graph: &DiGraph<String, ()>) -> HashMap<NodeIndex, f64> {
        let n = graph.node_count();
        if n <= 2 {
            return graph.node_indices().map(|idx| (idx, 0.0)).collect();
        }

        // Use all nodes as sources (no sampling - per project requirements)
        let sources: Vec<NodeIndex> = graph.node_indices().collect();

        struct BetweennessState {
            dist: Vec<i32>,
            sigma: Vec<f64>,
            delta: Vec<f64>,
            predecessors: Vec<Vec<u32>>,
            stack: Vec<usize>,
            queue: VecDeque<usize>,
        }

        impl BetweennessState {
            fn new(n: usize) -> Self {
                Self {
                    dist: vec![-1; n],
                    sigma: vec![0.0; n],
                    delta: vec![0.0; n],
                    predecessors: (0..n).map(|_| Vec::new()).collect(),
                    stack: Vec::with_capacity(n),
                    queue: VecDeque::with_capacity(n),
                }
            }

            fn reset_scratch(&mut self) {
                self.dist.fill(-1);
                self.sigma.fill(0.0);
                self.delta.fill(0.0);
                for predecessors in &mut self.predecessors {
                    predecessors.clear();
                }
                self.stack.clear();
                self.queue.clear();
            }

            /// Adds the dependencies of each node on `source` to `totals`.
            fn accumulate(
                &mut self,
                graph: &DiGraph<String, ()>,
                source: NodeIndex,
                totals: &mut [f64],
            ) {
                self.reset_scratch();
                let source_idx = source.index();
                self.dist[source_idx] = 0;
                self.sigma[source_idx] = 1.0;
                self.queue.push_back(source_idx);

                // BFS
                while let Some(v) = self.queue.pop_front() {
                    self.stack.push(v);
                    let v_dist = self.dist[v];

                    for edge in graph.edges_directed(NodeIndex::new(v), Direction::Outgoing) {
                        let w = edge.target().index();

                        // First visit
                        if self.dist[w] < 0 {
                            self.dist[w] = v_dist + 1;
                            self.queue.push_back(w);
                        }

                        // Shortest path via v
                        if self.dist[w] == v_dist + 1 {
                            self.sigma[w] += self.sigma[v];
                            self.predecessors[w].push(v as u32);
                        }
                    }
                }

                // Accumulate dependencies
                while let Some(w) = self.stack.pop() {
                    for predecessor_index in 0..self.predecessors[w].len() {
                        let v = self.predecessors[w][predecessor_index] as usize;
                        let coeff = (self.sigma[v] / self.sigma[w]) * (1.0 + self.delta[w]);
                        self.delta[v] += coeff;
                    }
                    if w != source_idx {
                        totals[w] += self.delta[w];
                    }
                }
            }
        }

        // A sum of floating-point numbers depends on the order of its terms.
        // Thus each chunk of sources has a fixed size and is summed in source
        // order, and the totals of the chunks are added in chunk order. The
        // number of threads does not change any order. The chunks run in
        // waves, so the memory is proportional to the size of a wave.
        const SOURCES_PER_CHUNK: usize = 16;
        const CHUNKS_PER_WAVE: usize = 64;
        let mut totals = vec![0.0; n];
        for wave in sources.chunks(SOURCES_PER_CHUNK * CHUNKS_PER_WAVE) {
            let chunk_totals: Vec<Vec<f64>> = wave
                .par_chunks(SOURCES_PER_CHUNK)
                .map_init(
                    || BetweennessState::new(n),
                    |state, chunk| {
                        let mut chunk_total = vec![0.0; n];
                        for source in chunk {
                            state.accumulate(graph, *source, &mut chunk_total);
                        }
                        chunk_total
                    },
                )
                .collect();
            for chunk_total in chunk_totals {
                for (total, value) in totals.iter_mut().zip(chunk_total) {
                    *total += value;
                }
            }
        }

        // Normalize betweenness scores
        let norm = if n > 2 {
            1.0 / ((n - 1) * (n - 2)) as f64
        } else {
            1.0
        };

        let mut betweenness: HashMap<NodeIndex, f64> = graph
            .node_indices()
            .map(|node| (node, totals[node.index()]))
            .collect();
        for value in betweenness.values_mut() {
            *value *= norm;
        }

        betweenness
    }

    /// Generate Mermaid diagram.
    pub fn to_mermaid(&self, analysis: &Analysis) -> String {
        let mut output = String::from("graph TD\n");

        // Create node definitions with sanitized IDs
        let mut node_ids: HashMap<&str, String> = HashMap::new();
        for (i, node) in analysis.nodes.iter().enumerate() {
            let id = format!("n{i}");
            node_ids.insert(&node.file, id.clone());

            // Format label with metrics
            let label = format!(
                "{}\\nPR:{:.3} In:{} Out:{}",
                sanitize_mermaid_label(&node.file),
                node.pagerank,
                node.in_degree,
                node.out_degree
            );
            output.push_str(&format!("    {id}[\"{label}\"]\n"));
        }

        // Add edges
        for edge in &analysis.edges {
            if let (Some(from_id), Some(to_id)) = (
                node_ids.get(edge.from.as_str()),
                node_ids.get(edge.to.as_str()),
            ) {
                output.push_str(&format!("    {} --> {}\n", from_id, to_id));
            }
        }

        // Style cycle nodes
        if !analysis.cycles.is_empty() {
            output.push_str("\n    %% Cycle nodes\n");
            let cycle_nodes: HashSet<&str> = analysis
                .cycles
                .iter()
                .flatten()
                .map(|s| s.as_str())
                .collect();

            for node in &cycle_nodes {
                if let Some(id) = node_ids.get(node) {
                    output.push_str(&format!("    style {id} fill:#f96\n"));
                }
            }
        }

        output
    }

    /// Generate DOT format (Graphviz).
    pub fn to_dot(&self, analysis: &Analysis) -> String {
        let mut output = String::from("digraph G {\n");
        output.push_str("    rankdir=LR;\n");
        output.push_str("    node [shape=box];\n\n");

        // Create node definitions
        let mut node_ids: HashMap<&str, String> = HashMap::new();
        for (i, node) in analysis.nodes.iter().enumerate() {
            let id = format!("n{i}");
            node_ids.insert(&node.file, id.clone());

            let label = format!(
                "{}\\nPageRank: {:.3}\\nIn: {} Out: {}",
                node.file.replace('"', "\\\""),
                node.pagerank,
                node.in_degree,
                node.out_degree
            );
            output.push_str(&format!("    {id} [label=\"{label}\"];\n"));
        }

        output.push('\n');

        // Add edges
        for edge in &analysis.edges {
            if let (Some(from_id), Some(to_id)) = (
                node_ids.get(edge.from.as_str()),
                node_ids.get(edge.to.as_str()),
            ) {
                output.push_str(&format!("    {} -> {};\n", from_id, to_id));
            }
        }

        output.push_str("}\n");
        output
    }
}

fn sanitize_mermaid_label(s: &str) -> String {
    s.replace(['/', '.', '-'], "_").replace('"', "'")
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "graph"
    }

    fn description(&self) -> &'static str {
        "Map module dependencies, calculate PageRank/centrality"
    }

    /// The rank and the degrees of a file come from the full graph. An edge is
    /// a row when one of its two files is selected, and a cycle is a row when
    /// one of its files is.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis.nodes.retain(|row| selection.contains(&row.file));
            analysis
                .edges
                .retain(|row| selection.contains(&row.from) || selection.contains(&row.to));
            analysis
                .cycles
                .retain(|files| files.iter().any(|file| selection.contains(file)));
            let connections: usize = analysis
                .nodes
                .iter()
                .map(|node| node.in_degree + node.out_degree)
                .sum();
            analysis.summary = AnalysisSummary {
                total_nodes: analysis.nodes.len(),
                total_edges: analysis.edges.len(),
                avg_degree: match analysis.nodes.len() {
                    0 => 0.0,
                    nodes => connections as f64 / nodes as f64,
                },
                cycle_count: analysis.cycles.len(),
            };
        })
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let mut analysis = self.analyze_files(ctx)?;
        analysis.summary.cycle_count = analysis.cycles.len();
        Ok(analysis)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub cycles: Vec<Vec<String>>,
    pub summary: AnalysisSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub file: String,
    pub pagerank: f64,
    pub betweenness: f64,
    pub in_degree: usize,
    pub out_degree: usize,
    pub instability: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    pub total_nodes: usize,
    pub total_edges: usize,
    pub avg_degree: f64,
    pub cycle_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write files (relative path -> content) into a fresh temp dir and build
    /// the dependency graph over it from the filesystem.
    fn analyze_fixture(files: &[(&str, &str)]) -> Analysis {
        let temp_dir = tempfile::tempdir().unwrap();
        for (rel_path, content) in files {
            let full_path = temp_dir.path().join(rel_path);
            std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
            std::fs::write(full_path, content).unwrap();
        }

        let analyzer = Analyzer::new();
        let mut analysis = analyzer.analyze_project(temp_dir.path()).unwrap();
        analysis.summary.cycle_count = analysis.cycles.len();
        analysis
    }

    #[test]
    fn test_no_false_cycle_for_rust_sibling_modules_via_parent() {
        // Bug 2: tdg and defect each import a sibling module (hotspot)
        // through a grouped `use crate::analyzers::{hotspot};`. Neither tdg
        // nor defect actually depend on each other, or on analyzers/mod.rs
        // as anything but their container -- so no cycle should be reported.
        let analysis = analyze_fixture(&[
            ("src/lib.rs", "pub mod analyzers;\n"),
            (
                "src/analyzers/mod.rs",
                "pub mod tdg;\npub mod defect;\npub mod hotspot;\n",
            ),
            (
                "src/analyzers/tdg.rs",
                "use crate::analyzers::{hotspot};\npub fn a() {}\n",
            ),
            (
                "src/analyzers/defect.rs",
                "use crate::analyzers::{hotspot};\npub fn b() {}\n",
            ),
            ("src/analyzers/hotspot.rs", "pub fn h() {}\n"),
        ]);

        assert_eq!(
            analysis.summary.cycle_count, 0,
            "no cycle should be reported for sibling modules through a parent, found: {:?}",
            analysis.cycles
        );
    }

    #[test]
    fn test_real_rust_cycle_is_still_detected() {
        // Do not over-correct: a genuine two-module cycle must still be caught.
        let analysis = analyze_fixture(&[
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/a.rs", "use crate::b;\npub fn f() { b::g(); }\n"),
            ("src/b.rs", "use crate::a;\npub fn g() { a::f(); }\n"),
        ]);

        assert_eq!(
            analysis.summary.cycle_count, 1,
            "the real a.rs <-> b.rs cycle must still be reported, cycles: {:?}",
            analysis.cycles
        );
    }

    #[test]
    fn test_real_rust_cycle_via_item_not_submodule_is_still_detected() {
        // Regression: `use crate::a::{b};` where `b` is a function defined
        // directly in a.rs (not a submodule file `a/b.rs`) must still
        // resolve to a.rs. Over-correcting the grouped-import expansion so
        // that per-leaf resolution gives up when `a/b.rs` doesn't exist
        // silently drops the real a.rs <-> c.rs dependency and hides the
        // cycle.
        let analysis = analyze_fixture(&[
            ("src/lib.rs", "pub mod a;\npub mod c;\n"),
            ("src/a.rs", "use crate::c;\npub fn b() {}\n"),
            ("src/c.rs", "use crate::a::{b};\n"),
        ]);

        assert_eq!(
            analysis.summary.cycle_count, 1,
            "the real a.rs <-> c.rs cycle must still be reported, cycles: {:?}",
            analysis.cycles
        );
    }

    /// An import of a Go package does not give its `_test.go` files. Thus a
    /// test that imports a package which imports the tested package is not
    /// a cycle.
    #[test]
    fn test_go_import_gives_no_edge_to_a_test_file() {
        let analysis = analyze_fixture(&[
            ("go.mod", "module example.com/shop\n"),
            ("a/a.go", "package a\n\nfunc A() {}\n"),
            (
                "a/a_test.go",
                "package a\n\nimport \"example.com/shop/b\"\n\nfunc TestA() { b.B() }\n",
            ),
            (
                "b/b.go",
                "package b\n\nimport \"example.com/shop/a\"\n\nfunc B() { a.A() }\n",
            ),
        ]);
        let edges: Vec<(&str, &str)> = analysis
            .edges
            .iter()
            .map(|edge| (edge.from.as_str(), edge.to.as_str()))
            .collect();
        assert_eq!(edges, [("a/a_test.go", "b/b.go"), ("b/b.go", "a/a.go")]);
        assert!(analysis.cycles.is_empty(), "{:?}", analysis.cycles);
    }

    #[test]
    fn test_graph_and_smells_agree_on_edges_and_cycles() {
        // graph and smells must build the SAME edge set -- not just the same
        // cycle count -- for the same input, since they now share both the
        // resolver and the extraction/edge-building step. Includes: a real
        // cross-package cycle, a self-import (must not become a self-loop
        // edge in either), and a barrel re-export (`export * from`, the
        // issue #479 monorepo pattern).
        use crate::analyzers::smells;
        use crate::config::Config;
        use crate::core::{AnalysisContext, FileSet};
        use crate::index::dependencies::{build_dependency_graph, file_dependencies};
        use std::collections::HashSet;

        let files: &[(&str, &str)] = &[
            (
                "packages/brain/src/types.ts",
                "import type { M } from '../../mcp/src/types.js';\nexport type B = M;\n",
            ),
            ("packages/mcp/src/types.ts", "export type M = number;\n"),
            ("a.ts", "import { b } from './b.js';\nexport const a = b;\n"),
            ("b.ts", "import { a } from './a.js';\nexport const b = a;\n"),
            (
                "self.ts",
                "import { helper } from './self.js';\nexport function helper() {}\n",
            ),
            ("pkg/index.ts", "export * from './widget';\n"),
            ("pkg/widget.ts", "export const widget = 1;\n"),
        ];

        let temp_dir = tempfile::tempdir().unwrap();
        for (rel_path, content) in files {
            let full_path = temp_dir.path().join(rel_path);
            std::fs::create_dir_all(full_path.parent().unwrap()).unwrap();
            std::fs::write(full_path, content).unwrap();
        }

        let graph_analysis = Analyzer::new().analyze_project(temp_dir.path()).unwrap();

        let config = Config::default();
        let file_set = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));
        let smells_analysis = smells::Analyzer::new().analyze_repo(&ctx).unwrap();

        // graph's public edge list, as a set: must have no self-loops and no
        // duplicate (parallel) edges.
        let graph_edges: HashSet<(String, String)> = graph_analysis
            .edges
            .iter()
            .map(|e| (e.from.clone(), e.to.clone()))
            .collect();
        assert_eq!(
            graph_edges.len(),
            graph_analysis.edges.len(),
            "graph's edge list must not contain duplicates"
        );
        assert!(
            graph_edges.iter().all(|(from, to)| from != to),
            "graph's edge list must not contain self-loops: {:?}",
            graph_edges
        );

        // Independently rebuild the canonical edge set via the exact shared
        // functions both analyzers call, and require graph's public edges
        // to match it exactly.
        let file_imports = file_dependencies(&ctx.code_index().unwrap(), false);
        let (canonical_graph, canonical_indices) = build_dependency_graph(&file_imports, false);
        let canonical_edges: HashSet<(String, String)> = canonical_graph
            .edge_indices()
            .map(|e| {
                let (from, to) = canonical_graph.edge_endpoints(e).unwrap();
                (canonical_graph[from].clone(), canonical_graph[to].clone())
            })
            .collect();
        assert_eq!(
            graph_edges, canonical_edges,
            "graph's public edges must match the canonical shared-builder edge set"
        );

        // smells doesn't expose raw edges, but its per-file fan_in/fan_out
        // are derived directly from its internal graph's degrees -- if that
        // graph has the same edge set as the canonical one, these must
        // match graph's public in_degree/out_degree for every file exactly.
        let graph_degrees: HashMap<&str, (usize, usize)> = graph_analysis
            .nodes
            .iter()
            .map(|n| (n.file.as_str(), (n.in_degree, n.out_degree)))
            .collect();
        for component in &smells_analysis.components {
            let (expected_in, expected_out) = graph_degrees
                .get(component.id.as_str())
                .unwrap_or_else(|| panic!("graph has no node for {}", component.id));
            assert_eq!(
                (component.fan_in, component.fan_out),
                (*expected_in, *expected_out),
                "fan_in/fan_out for {} must match graph's in_degree/out_degree",
                component.id
            );
        }
        assert_eq!(smells_analysis.components.len(), graph_analysis.nodes.len());

        // canonical builder must also agree with graph's degree sequence,
        // and with cycle counts on both sides.
        for (path, &idx) in &canonical_indices {
            let in_deg = canonical_graph
                .edges_directed(idx, Direction::Incoming)
                .count();
            let out_deg = canonical_graph
                .edges_directed(idx, Direction::Outgoing)
                .count();
            let (expected_in, expected_out) = graph_degrees[path.as_str()];
            assert_eq!((in_deg, out_deg), (expected_in, expected_out));
        }

        assert_eq!(
            graph_analysis.cycles.len(),
            smells_analysis.summary.cyclic_count,
            "graph and smells must agree on cycle count: graph={:?} smells cyclic_count={}",
            graph_analysis.cycles,
            smells_analysis.summary.cyclic_count
        );
        // The known real cycle (a.ts <-> b.ts) is the only one either should
        // find; the self-import and the barrel re-export must not add any.
        assert_eq!(graph_analysis.cycles.len(), 1);
    }

    #[test]
    fn test_nodes_with_equal_scores_are_in_path_order() {
        let names: Vec<String> = (0..24)
            .map(|number| format!("file_{number:02}.py"))
            .collect();
        let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "")).collect();

        let analysis = analyze_fixture(&files);

        let paths: Vec<&str> = analysis
            .nodes
            .iter()
            .map(|node| node.file.as_str())
            .collect();
        assert_eq!(paths, names);
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "graph");
    }

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert!((config.damping - 0.85).abs() < 0.001);
        assert_eq!(config.max_iterations, 100);
        assert!((config.tolerance - 1e-6).abs() < 1e-10);
    }

    #[test]
    fn test_betweenness_empty() {
        let analyzer = Analyzer::new();
        let graph: DiGraph<String, ()> = DiGraph::new();
        let betweenness = analyzer.calculate_betweenness(&graph);
        assert!(betweenness.is_empty());
    }

    /// A graph of `nodes` nodes with pseudo-random edges and many shortest
    /// paths of equal length, so that the sums of the betweenness have many
    /// terms of different sizes.
    fn tangled_graph(nodes: usize) -> DiGraph<String, ()> {
        let mut graph: DiGraph<String, ()> = DiGraph::new();
        let indices: Vec<NodeIndex> = (0..nodes)
            .map(|node| graph.add_node(format!("f{node}.rs")))
            .collect();
        let mut seed: u64 = 7;
        for (position, from) in indices.iter().enumerate() {
            for _ in 0..4 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let to = (seed >> 33) as usize % nodes;
                if to != position {
                    graph.add_edge(*from, indices[to], ());
                }
            }
        }
        graph
    }

    /// The betweenness of each node is the same bits for each number of
    /// threads and for each run. A sum of floating-point numbers depends on
    /// the order of its terms, thus the order must not depend on the threads.
    #[test]
    fn test_betweenness_is_identical_for_each_number_of_threads() {
        let graph = tangled_graph(1_500);
        let bits = |threads: usize| -> Vec<u64> {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap();
            let betweenness = pool.install(|| Analyzer::new().calculate_betweenness(&graph));
            graph
                .node_indices()
                .map(|node| betweenness[&node].to_bits())
                .collect()
        };
        let expected = bits(1);
        for threads in [2, 3, 4, 8, 2, 3, 4, 8] {
            assert!(bits(threads) == expected, "{threads} threads");
        }
    }

    #[test]
    fn test_betweenness_linear_graph() {
        let analyzer = Analyzer::new();
        let mut graph: DiGraph<String, ()> = DiGraph::new();
        let a = graph.add_node("a.rs".to_string());
        let b = graph.add_node("b.rs".to_string());
        let c = graph.add_node("c.rs".to_string());
        graph.add_edge(a, b, ());
        graph.add_edge(b, c, ());

        let betweenness = analyzer.calculate_betweenness(&graph);
        // Node b is on all shortest paths from a to c
        assert!(
            betweenness[&b] > 0.0,
            "Central node should have positive betweenness"
        );
    }

    #[test]
    fn test_instability_calculation() {
        // A node with only outgoing edges has instability = 1.0 (most unstable)
        // A node with only incoming edges has instability = 0.0 (most stable)
        let _analyzer = Analyzer::new(); // Ensure Analyzer compiles
        let mut graph: DiGraph<String, ()> = DiGraph::new();
        let a = graph.add_node("a.rs".to_string());
        let b = graph.add_node("b.rs".to_string());
        let c = graph.add_node("c.rs".to_string());
        graph.add_edge(a, b, ());
        graph.add_edge(a, c, ());

        // a: out=2, in=0 -> instability = 2/2 = 1.0
        // b: out=0, in=1 -> instability = 0/1 = 0.0
        // c: out=0, in=1 -> instability = 0/1 = 0.0
        let in_a = graph.edges_directed(a, Direction::Incoming).count();
        let out_a = graph.edges_directed(a, Direction::Outgoing).count();
        let instability_a = out_a as f64 / (in_a + out_a) as f64;
        assert!((instability_a - 1.0).abs() < 0.001);

        let in_b = graph.edges_directed(b, Direction::Incoming).count();
        let out_b = graph.edges_directed(b, Direction::Outgoing).count();
        let instability_b = out_b as f64 / (in_b + out_b) as f64;
        assert!((instability_b - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_mermaid_generation() {
        let analyzer = Analyzer::new();
        let analysis = Analysis {
            nodes: vec![
                Node {
                    file: "src/main.rs".to_string(),
                    pagerank: 0.5,
                    betweenness: 0.2,
                    in_degree: 2,
                    out_degree: 1,
                    instability: 0.333,
                },
                Node {
                    file: "src/lib.rs".to_string(),
                    pagerank: 0.5,
                    betweenness: 0.0,
                    in_degree: 1,
                    out_degree: 2,
                    instability: 0.666,
                },
            ],
            edges: vec![Edge {
                from: "src/main.rs".to_string(),
                to: "src/lib.rs".to_string(),
            }],
            cycles: vec![],
            summary: AnalysisSummary::default(),
        };

        let mermaid = analyzer.to_mermaid(&analysis);
        assert!(mermaid.starts_with("graph TD"));
        assert!(mermaid.contains("n0"));
        assert!(mermaid.contains("n1"));
        assert!(mermaid.contains("-->"));
    }

    #[test]
    fn test_mermaid_with_cycles() {
        let analyzer = Analyzer::new();
        let analysis = Analysis {
            nodes: vec![
                Node {
                    file: "a.rs".to_string(),
                    pagerank: 0.33,
                    betweenness: 0.0,
                    in_degree: 1,
                    out_degree: 1,
                    instability: 0.5,
                },
                Node {
                    file: "b.rs".to_string(),
                    pagerank: 0.33,
                    betweenness: 0.0,
                    in_degree: 1,
                    out_degree: 1,
                    instability: 0.5,
                },
            ],
            edges: vec![
                Edge {
                    from: "a.rs".to_string(),
                    to: "b.rs".to_string(),
                },
                Edge {
                    from: "b.rs".to_string(),
                    to: "a.rs".to_string(),
                },
            ],
            cycles: vec![vec!["a.rs".to_string(), "b.rs".to_string()]],
            summary: AnalysisSummary::default(),
        };

        let mermaid = analyzer.to_mermaid(&analysis);
        assert!(mermaid.contains("Cycle nodes"));
        assert!(mermaid.contains("style"));
        assert!(mermaid.contains("fill:#f96"));
    }

    #[test]
    fn test_dot_generation() {
        let analyzer = Analyzer::new();
        let analysis = Analysis {
            nodes: vec![Node {
                file: "main.rs".to_string(),
                pagerank: 1.0,
                betweenness: 0.0,
                in_degree: 0,
                out_degree: 0,
                instability: 0.0,
            }],
            edges: vec![],
            cycles: vec![],
            summary: AnalysisSummary::default(),
        };

        let dot = analyzer.to_dot(&analysis);
        assert!(dot.starts_with("digraph G"));
        assert!(dot.contains("rankdir=LR"));
        assert!(dot.contains("node [shape=box]"));
        assert!(dot.contains("PageRank"));
    }

    #[test]
    fn test_sanitize_mermaid_label() {
        assert_eq!(sanitize_mermaid_label("src/main.rs"), "src_main_rs");
        assert_eq!(sanitize_mermaid_label("my-file.ts"), "my_file_ts");
        assert_eq!(sanitize_mermaid_label("path/to/file"), "path_to_file");
    }

    #[test]
    fn test_analysis_summary() {
        let summary = AnalysisSummary {
            total_nodes: 10,
            total_edges: 15,
            avg_degree: 3.0,
            cycle_count: 2,
        };
        assert_eq!(summary.total_nodes, 10);
        assert_eq!(summary.total_edges, 15);
        assert!((summary.avg_degree - 3.0).abs() < 0.001);
        assert_eq!(summary.cycle_count, 2);
    }

    #[test]
    fn test_node_fields() {
        let node = Node {
            file: "test.rs".to_string(),
            pagerank: 0.42,
            betweenness: 0.15,
            in_degree: 3,
            out_degree: 2,
            instability: 0.4,
        };
        assert_eq!(node.file, "test.rs");
        assert!((node.pagerank - 0.42).abs() < 0.001);
        assert!((node.betweenness - 0.15).abs() < 0.001);
        assert_eq!(node.in_degree, 3);
        assert_eq!(node.out_degree, 2);
        assert!((node.instability - 0.4).abs() < 0.001);
    }

    #[test]
    fn test_edge_fields() {
        let edge = Edge {
            from: "a.rs".to_string(),
            to: "b.rs".to_string(),
        };
        assert_eq!(edge.from, "a.rs");
        assert_eq!(edge.to, "b.rs");
    }
}
