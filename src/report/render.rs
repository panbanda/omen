//! HTML report rendering using minijinja templating.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use minijinja::value::Serde;
use minijinja::{context, AutoEscape, Environment, Value};
use pulldown_cmark::{html, Event, Options, Parser, Tag, TagEnd};

use crate::core::Result;
use crate::core::{is_dot_h, HeaderLanguage, Language};
use crate::report::types::*;

/// The embedded HTML template (matches Go version exactly).
const TEMPLATE_HTML: &str = include_str!("template.html");
/// Tailwind + shadcn design tokens, compiled offline from assets/report/input.css
/// via `bun run build`. Embedded at build time; the crate build never runs Tailwind.
const REPORT_CSS: &str = include_str!("report.css");

/// The node cap of the change graph in the report. The comment for a pull
/// request has a lower cap, because its space is smaller.
const CHANGES_GRAPH_MAX_NODES: usize = 200;

/// Renderer handles HTML report generation.
pub struct Renderer {
    env: Environment<'static>,
    /// The directory of the insight files. Without it, the directory
    /// `insights` of the data directory has them.
    insights: Option<PathBuf>,
}

impl Renderer {
    /// Create a new renderer with the embedded template.
    pub fn new() -> Result<Self> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::Html);

        // Add template filters (equivalent to Go's template.FuncMap)
        env.add_filter("rel_path", rel_path);
        env.add_filter("markdown", markdown_filter);
        env.add_filter("history_window", history_window);
        env.add_filter("score_class", score_class);
        env.add_filter("hotspot_badge", hotspot_badge);
        env.add_filter("priority_badge", priority_badge);
        env.add_filter("churn_badge", churn_badge);
        env.add_filter("limit", limit_filter);
        env.add_filter("lower", |s: &str| s.to_lowercase());
        env.add_filter("title", title_case);
        env.add_filter("truncate", truncate);
        env.add_filter("truncate_path", truncate_path);
        env.add_filter("num", num_format);
        env.add_filter("tojson", tojson_filter);
        env.add_filter("lang_from_path", lang_from_path);
        env.add_filter("coupling_badge", coupling_badge);
        env.add_filter("grade_class", grade_class);
        env.add_filter("smell_type_label", smell_type_label);
        env.add_filter("instability_class", instability_class);

        // Add template functions
        env.add_function("percent", percent);
        env.add_function("count_severity", count_severity);
        env.add_function("filter_severity", filter_severity);
        env.add_function("flag_files_tooltip", flag_files_tooltip);

        // Add the template
        env.add_template("report", TEMPLATE_HTML)?;

        Ok(Self {
            env,
            insights: None,
        })
    }

    /// Read the insight files from this directory.
    pub fn with_insights(mut self, directory: Option<PathBuf>) -> Result<Self> {
        if let Some(directory) = &directory {
            if !directory.is_dir() {
                return Err(crate::core::Error::config(format!(
                    "the insights directory {} does not exist",
                    directory.display()
                )));
            }
        }
        self.insights = directory;
        Ok(self)
    }

    /// Render generates HTML from the data directory into a byte buffer.
    pub fn render_to_bytes(&self, data_dir: &Path) -> Result<Vec<u8>> {
        let problems = crate::report::generation::check(
            data_dir,
            &crate::commands::report::EXPECTED_DATA_FILES,
        );
        if !problems.is_empty() {
            return Err(crate::core::Error::config(format!(
                "the data directory has files of more than one generation; run `omen report generate` again: {}",
                problems.join("; ")
            )));
        }
        let data = self.load_data(data_dir)?;
        let roots = &data.metadata.paths;

        let hotspots_json = data.hotspots.as_ref().map(|h| {
            let annotations = data
                .hotspots_insight
                .as_ref()
                .map(|i| i.item_annotations.as_slice());
            build_hotspots_json(&h.files, roots, annotations)
        });
        let satd_json = data.satd.as_ref().map(|s| {
            let annotations = data
                .satd_insight
                .as_ref()
                .map(|i| i.item_annotations.as_slice());
            build_satd_json(&s.items, roots, annotations)
        });
        let churn_json = data.churn.as_ref().map(|c| build_churn_json(&c.files));
        let cohesion_json = data
            .cohesion
            .as_ref()
            .map(|c| build_cohesion_json(&c.classes));
        let graph_json = data
            .graph
            .as_ref()
            .map(|g| build_graph_json(&g.nodes, roots));
        let tdg_json = data.tdg.as_ref().map(|t| build_tdg_json(&t.files, roots));
        let temporal_json = data
            .temporal
            .as_ref()
            .map(|t| build_temporal_json(&t.couplings, roots));

        let changes_rows = data.changes.as_ref().map(ChangesRow::rows);
        let changes_graph_json = data.changes.as_ref().and_then(|changes| {
            serde_json::to_value(crate::changeset::graph::view(
                &changes.graph,
                CHANGES_GRAPH_MAX_NODES,
            ))
            .ok()
        });

        let security_json = data.security.as_ref().map(build_security_json);
        let event_descriptions = event_descriptions(&data);
        let event_months = event_months(&data);

        let tmpl = self.env.get_template("report")?;
        let rendered = tmpl.render(context! {
            ReportCss => Value::from_safe_string(REPORT_CSS.to_string()),
            Metadata => Serde(data.metadata),
            Score => Serde(data.score),
            HasScore => data.has_score,
            ScoreClass => data.score_class,
            Complexity => Serde(data.complexity),
            Hotspots => Serde(data.hotspots),
            SATD => Serde(data.satd),
            Churn => Serde(data.churn),
            Ownership => Serde(data.ownership),
            Duplicates => Serde(data.duplicates),
            Cohesion => Serde(data.cohesion),
            Flags => Serde(data.flags),
            Trend => Serde(data.trend),
            Summary => Serde(data.summary),
            HotspotsInsight => Serde(data.hotspots_insight),
            SATDInsight => Serde(data.satd_insight),
            TrendsInsight => Serde(data.trends_insight),
            EventDescriptions => event_descriptions,
            EventMonths => event_months,
            ChurnInsight => Serde(data.churn_insight),
            DuplicationInsight => Serde(data.duplication_insight),
            ComponentsInsight => Serde(data.components_insight),
            FlagsInsight => Serde(data.flags_insight),
            OwnershipInsight => Serde(data.ownership_insight),
            Temporal => Serde(data.temporal),
            TemporalInsight => Serde(data.temporal_insight),
            Smells => Serde(data.smells),
            SmellsInsight => Serde(data.smells_insight),
            Changes => Serde(data.changes),
            ChangesRows => Serde(changes_rows),
            ChangesGraphJson => Serde(changes_graph_json),
            Stubs => Serde(data.stubs),
            StubsInsight => Serde(data.stubs_insight),
            Security => Serde(data.security),
            SecurityInsight => Serde(data.security_insight),
            SecurityJson => Serde(security_json),
            Graph => Serde(data.graph),
            GraphInsight => Serde(data.graph_insight),
            Tdg => Serde(data.tdg),
            TdgInsight => Serde(data.tdg_insight),
            ComponentTrends => Serde(data.component_trends),
            SATDStats => Serde(data.satd_stats),
            HotspotsTableJson => Serde(hotspots_json),
            SATDTableJson => Serde(satd_json),
            ChurnTableJson => Serde(churn_json),
            CohesionTableJson => Serde(cohesion_json),
            GraphTableJson => Serde(graph_json),
            TdgTableJson => Serde(tdg_json),
            TemporalTableJson => Serde(temporal_json),
        })?;

        let minified = minify_html_output(rendered.as_bytes());
        Ok(minified)
    }

    /// Render generates HTML from the data directory and writes to the output.
    pub fn render<W: Write>(&self, data_dir: &Path, writer: &mut W) -> Result<()> {
        let output = self.render_to_bytes(data_dir)?;
        writer.write_all(&output)?;
        Ok(())
    }

    /// Render to a file, also producing a `.html.gz` companion.
    pub fn render_to_file(&self, data_dir: &Path, output_path: &Path) -> Result<()> {
        let output = self.render_to_bytes(data_dir)?;

        fs::write(output_path, &output)?;

        let gz_path = output_path.with_extension("html.gz");
        let gz_file = fs::File::create(&gz_path)?;
        let mut encoder = GzEncoder::new(gz_file, Compression::default());
        encoder.write_all(&output)?;
        encoder.finish()?;

        Ok(())
    }

    /// Return the gzip companion path for a given output path.
    pub fn gz_path(output_path: &Path) -> std::path::PathBuf {
        output_path.with_extension("html.gz")
    }

    /// The files of the data directory and of the insights that the report
    /// cannot read, with the reason for each. A missing file is not a problem.
    pub fn problems(&self, data_dir: &Path) -> Vec<String> {
        self.load(data_dir).1
    }

    /// Load all JSON data files and transform for rendering.
    fn load_data(&self, data_dir: &Path) -> Result<RenderData> {
        let (data, problems) = self.load(data_dir);
        if !problems.is_empty() {
            return Err(crate::core::Error::config(format!(
                "the report cannot read some files: {}",
                problems.join("; ")
            )));
        }
        Ok(data)
    }

    fn load(&self, data_dir: &Path) -> (RenderData, Vec<String>) {
        let mut data = RenderData::default();
        let mut files = Files::new(data_dir, "");

        // Load metadata
        if let Some(metadata) = files.load::<Metadata>("metadata.json") {
            data.metadata = metadata;
        }

        // Load score (handle both flat and nested component formats)
        if let Some(raw) = files.load::<ScoreRaw>("score.json") {
            let mut components = HashMap::new();
            for (name, comp) in raw.components {
                components.insert(name, comp.score.round() as i32);
            }
            data.has_score = true;
            data.score = ScoreData {
                score: raw.overall_score.round() as i32,
                passed: raw.overall_score >= 60.0,
                files_analyzed: raw.summary.files_analyzed,
                components,
            };
        }
        data.compute_score_class();

        // Load complexity and compute averages
        if let Some(raw) = files.load::<ComplexityRaw>("complexity.json") {
            data.complexity = Some(ComplexityData {
                avg_cyclomatic: raw.summary.avg_cyclomatic,
                avg_cognitive: raw.summary.avg_cognitive,
            });
        }

        // Load hotspots and compute summary if needed
        if let Some(mut hotspots) = files.load::<HotspotsData>("hotspot.json") {
            // Compute max_score/avg_score if not present (summary is None or has default values)
            let needs_compute = !hotspots.files.is_empty()
                && (hotspots.summary.is_none()
                    || hotspots
                        .summary
                        .as_ref()
                        .is_some_and(|s| s.max_score == 0.0));
            if needs_compute {
                let max_score = hotspots
                    .files
                    .iter()
                    .map(|f| f.hotspot_score)
                    .fold(0.0f64, f64::max);
                let total_score: f64 = hotspots.files.iter().map(|f| f.hotspot_score).sum();
                let avg_score = total_score / hotspots.files.len() as f64;
                if let Some(ref mut summary) = hotspots.summary {
                    summary.max_score = max_score;
                    summary.avg_score = avg_score;
                } else {
                    hotspots.summary = Some(HotspotSummary {
                        max_score,
                        avg_score,
                        ..Default::default()
                    });
                }
            }
            data.hotspots = Some(hotspots);
        }

        // Load SATD and sort by severity (Critical > High > Medium > Low)
        if let Some(mut satd) = files.load::<SATDData>("satd.json") {
            satd.items
                .sort_by_key(|item| std::cmp::Reverse(severity_order(&item.severity)));
            data.satd = Some(satd);
            data.compute_satd_stats();
        }

        // Load churn and compute summary
        if let Some(mut churn) = files.load::<ChurnData>("churn.json") {
            churn.summary.unique_files = churn.files.len() as i32;
            let mut total_commits = 0;
            let mut total_added = 0;
            let mut total_deleted = 0;
            for f in &churn.files {
                total_commits += f.commits;
                total_added += f.additions;
                total_deleted += f.deletions;
            }
            churn.summary.total_commits = total_commits;
            churn.summary.total_added = total_added;
            churn.summary.total_deleted = total_deleted;
            data.churn = Some(churn);
        }

        // Load ownership and transform for display
        if let Some(mut ownership) = files.load::<OwnershipData>("ownership.json") {
            ownership.bus_factor = ownership.summary.bus_factor;
            ownership.knowledge_silos = ownership.summary.silo_count;
            ownership.total_files = ownership.summary.total_files;
            ownership.top_owners = ownership
                .summary
                .top_contributors
                .iter()
                .map(|c| OwnerInfo {
                    name: c.name.clone(),
                    files_owned: c.files_owned,
                })
                .collect();
            data.ownership = Some(ownership);
        }

        // Load duplicates and transform for display
        if let Some(mut duplicates) = files.load::<DuplicatesData>("clones.json") {
            duplicates.clone_groups = duplicates.summary.total_groups;
            duplicates.duplicate_lines = duplicates.summary.duplicated_lines;
            duplicates.total_lines = duplicates.summary.total_lines;
            // Convert ratio to percentage
            duplicates.duplication_ratio = duplicates.summary.duplication_ratio * 100.0;
            data.duplicates = Some(duplicates);
        }

        // Load cohesion
        if let Some(cohesion) = files.load::<CohesionData>("cohesion.json") {
            data.cohesion = Some(cohesion);
        }

        // Load flags (priorities computed by the flags analyzer)
        if let Some(flags) = files.load::<FlagsData>("flags.json") {
            data.flags = Some(flags);
        }

        // Load temporal coupling
        if let Some(temporal) = files.load::<TemporalData>("temporal.json") {
            data.temporal = Some(temporal);
        }

        // Load the attack surface
        if let Some(security) = files.load::<SecurityData>("security.json") {
            data.security = Some(security);
        }

        // Load architectural smells
        if let Some(smells) = files.load::<SmellsData>("smells.json") {
            data.smells = Some(smells);
        }

        // Load stubs (incomplete code)
        if let Some(stubs) = files.load::<StubsData>("stubs.json") {
            data.stubs = Some(stubs);
        }

        // Load the changes since `--ref`
        if let Some(changes) = files.load::<ChangesData>("diff.json") {
            data.changes = Some(changes);
        }

        // Load dependency graph
        if let Some(graph) = files.load::<GraphData>("graph.json") {
            data.graph = Some(graph);
        }

        // Load TDG (technical debt gradient) and sort by score ascending (worst first)
        if let Some(mut tdg) = files.load::<TdgData>("tdg.json") {
            tdg.files.sort_by(|a, b| {
                a.total
                    .partial_cmp(&b.total)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            // Normalize grade_distribution keys from Debug format ("APlus") to display ("A+").
            // The grade_distribution HashMap uses format!("{:?}", grade) which gives variant
            // names, while average_grade and file grades use serde rename ("A+").
            tdg.grade_distribution = tdg
                .grade_distribution
                .into_iter()
                .map(|(k, v)| (normalize_grade_key(&k), v))
                .collect();
            data.tdg = Some(tdg);
        }

        // Load trend
        if let Some(trend) = files.load::<TrendData>("trend.json") {
            data.component_trends = trend.component_trends.clone();
            data.trend = Some(trend);
        }

        // Load insights if available
        let insights_dir = match &self.insights {
            Some(directory) => directory.clone(),
            None => data_dir.join("insights"),
        };
        let mut insights = Files::new(&insights_dir, "insights/");
        data.summary = insights.load("summary.json");
        data.hotspots_insight = insights.load("hotspots.json");
        data.satd_insight = insights.load("satd.json");
        data.trends_insight = insights.load("trends.json");
        data.churn_insight = insights.load("churn.json");
        data.duplication_insight = insights.load("duplication.json");
        data.components_insight = insights.load("components.json");
        data.flags_insight = insights.load("flags.json");
        data.ownership_insight = insights.load("ownership.json");
        data.temporal_insight = insights.load("temporal.json");
        data.smells_insight = insights.load("smells.json");
        data.security_insight = insights.load("security.json");
        data.stubs_insight = insights.load("stubs.json");
        data.graph_insight = insights.load("graph.json");
        data.tdg_insight = insights.load("tdg.json");
        insights.warn_about_unknown_files();

        let mut problems = files.problems;
        problems.append(&mut insights.problems);
        (data, problems)
    }
}

/// Reads the JSON files of one directory and keeps the problems.
struct Files<'a> {
    directory: &'a Path,
    /// The start of a file name in a message.
    prefix: &'a str,
    names: Vec<&'static str>,
    problems: Vec<String>,
}

impl<'a> Files<'a> {
    fn new(directory: &'a Path, prefix: &'a str) -> Self {
        Self {
            directory,
            prefix,
            names: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// The content of a file. A file that does not exist, and a file with the
    /// error of its analyzer or agent, have no section in the report.
    fn load<T: serde::de::DeserializeOwned>(&mut self, name: &'static str) -> Option<T> {
        #[derive(serde::Deserialize)]
        struct Failure {
            error: serde_json::Value,
        }

        self.names.push(name);
        let path = self.directory.join(name);
        if !path.exists() {
            return None;
        }
        let content = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                self.problems
                    .push(format!("{}{name}: {error}", self.prefix));
                return None;
            }
        };
        if let Ok(Failure { error }) = serde_json::from_str(&content) {
            eprintln!(
                "Warning: the report has no section for {}{name}: {}",
                self.prefix,
                error
                    .as_str()
                    .map_or_else(|| error.to_string(), str::to_string)
            );
            return None;
        }
        match serde_json::from_str(&content) {
            Ok(value) => Some(value),
            Err(error) => {
                self.problems
                    .push(format!("{}{name}: {error}", self.prefix));
                None
            }
        }
    }

    /// The report has no section for a file with an unknown name.
    fn warn_about_unknown_files(&self) {
        let Ok(entries) = fs::read_dir(self.directory) else {
            return;
        };
        let mut unknown: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json") && !self.names.contains(&name.as_str()))
            .collect();
        unknown.sort();
        for name in unknown {
            eprintln!("Warning: the report does not use {}{name}", self.prefix);
        }
    }
}

/// The description of each notable event, from the annotation of its component
/// for its month. An event without an annotation has an empty text.
fn event_descriptions(data: &RenderData) -> Vec<String> {
    let events = data
        .trends_insight
        .iter()
        .flat_map(|insight| &insight.historical_events);
    events
        .map(|event| {
            let month = month_of_period(&event.period);
            data.components_insight
                .iter()
                .filter_map(|insight| {
                    insight
                        .component_annotations
                        .get(&event.primary_driver.to_lowercase())
                })
                .flatten()
                .find(|annotation| annotation.date == month)
                .map(|annotation| annotation.description.clone())
                .unwrap_or_default()
        })
        .collect()
}

/// The month of each notable event, for the attribute `data-month`. The script
/// of the report uses it to find the notable commits of the month.
fn event_months(data: &RenderData) -> Vec<String> {
    data.trends_insight
        .iter()
        .flat_map(|insight| &insight.historical_events)
        .map(|event| month_of_period(&event.period))
        .collect()
}

/// The month `2016-10` of the period `Oct 2016`. An annotation has this form.
fn month_of_period(period: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = period.split_once(' ').and_then(|(name, year)| {
        let index = MONTHS.iter().position(|month| *month == name)?;
        Some(format!("{year}-{:02}", index + 1))
    });
    month.unwrap_or_else(|| period.to_string())
}

/// The directory of a file, or `.` for a file in the root.
fn component_of(file: &str) -> String {
    match file.rsplit_once('/') {
        Some((directory, _)) => directory.to_string(),
        None => ".".to_string(),
    }
}

fn symbol_name(key: &str) -> &str {
    key.rsplit_once('#').map_or(key, |(_, name)| name)
}

/// The data of the section "Attack surface": the matrix of entry kind by sink category, the
/// Sankey flow (entry kind, component, sink category), the rows of the entry point table,
/// and nothing that is not in `security.json`. The Sankey does not draw the call graph.
fn build_security_json(report: &SecurityData) -> serde_json::Value {
    use crate::index::security::reach::EdgeKind;
    use std::collections::{BTreeMap, BTreeSet};

    let entries: BTreeMap<&str, &crate::index::security::entry::EntryPoint> = report
        .entry_points
        .iter()
        .map(|entry| (entry.key.as_str(), entry))
        .collect();
    let sinks: BTreeMap<&str, &crate::index::security::Sink> = report
        .sinks
        .iter()
        .map(|sink| (sink.key.as_str(), sink))
        .collect();
    let mut cells: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut entry_to_component: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut component_to_category: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut by_entry: BTreeMap<&str, Vec<&crate::index::security::reach::SinkPath>> =
        BTreeMap::new();
    for path in &report.paths {
        let (Some(entry), Some(sink)) = (
            entries.get(path.entry.as_str()),
            sinks.get(path.sink.as_str()),
        ) else {
            continue;
        };
        let kind = entry.kind.name().to_string();
        let category = sink.category.name().to_string();
        let component = component_of(&sink.file);
        *cells.entry((kind.clone(), category.clone())).or_insert(0) += 1;
        *entry_to_component
            .entry((kind, component.clone()))
            .or_insert(0) += 1;
        *component_to_category
            .entry((component, category))
            .or_insert(0) += 1;
        by_entry.entry(path.entry.as_str()).or_default().push(path);
    }
    let kinds: BTreeSet<&str> = cells.keys().map(|(kind, _)| kind.as_str()).collect();
    let categories: BTreeSet<&str> = cells
        .keys()
        .map(|(_, category)| category.as_str())
        .collect();
    let rows: Vec<Vec<usize>> = kinds
        .iter()
        .map(|kind| {
            categories
                .iter()
                .map(|category| {
                    cells
                        .get(&(kind.to_string(), category.to_string()))
                        .copied()
                        .unwrap_or(0)
                })
                .collect()
        })
        .collect();
    let mut node_names: BTreeSet<String> = BTreeSet::new();
    let mut links = Vec::new();
    for ((kind, component), value) in &entry_to_component {
        let (source, target) = (format!("entry: {kind}"), format!("component: {component}"));
        node_names.insert(source.clone());
        node_names.insert(target.clone());
        links.push(serde_json::json!({"source": source, "target": target, "value": value}));
    }
    for ((component, category), value) in &component_to_category {
        let (source, target) = (
            format!("component: {component}"),
            format!("sink: {category}"),
        );
        node_names.insert(source.clone());
        node_names.insert(target.clone());
        links.push(serde_json::json!({"source": source, "target": target, "value": value}));
    }
    let entry_rows: Vec<serde_json::Value> = report
        .entry_points
        .iter()
        .filter(|entry| !entry.in_test)
        .map(|entry| {
            let paths = by_entry.get(entry.key.as_str()).cloned().unwrap_or_default();
            let reached: BTreeSet<&str> = paths
                .iter()
                .filter_map(|path| sinks.get(path.sink.as_str()))
                .map(|sink| sink.category.name())
                .collect();
            let shortest = paths.iter().map(|path| path.steps.len()).min();
            let hops: Vec<serde_json::Value> = paths
                .iter()
                .filter_map(|path| {
                    let sink = sinks.get(path.sink.as_str())?;
                    Some(serde_json::json!({
                        "sink": format!("{} (CWE-{})", sink.category.name(), sink.cwe),
                        "location": format!("{}:{}", sink.file, sink.range.start_line),
                        "steps": path.steps.iter().map(|step| match (step.basis, step.edge) {
                            (Some(basis), EdgeKind::FunctionReference) => format!(
                                "{} (function reference, {})",
                                symbol_name(&step.symbol),
                                basis.name()
                            ),
                            (Some(basis), EdgeKind::Call) => {
                                format!("{} ({})", symbol_name(&step.symbol), basis.name())
                            }
                            (None, _) => symbol_name(&step.symbol).to_string(),
                        }).collect::<Vec<_>>(),
                    }))
                })
                .collect();
            serde_json::json!({
                "kind": entry.kind.name(),
                "framework": entry.framework,
                "route": entry.route.as_ref().map(|route| format!("{} {}", route.method, route.path_text())),
                "handler": entry.symbol.as_deref().map(symbol_name),
                "guards": entry.guards,
                "guards_text": entry.guards_text(),
                "guards_complete": entry.guards_complete,
                "guards_unknown_reason": entry.guards_unknown_reason.map(|reason| reason.name()),
                "categories": reached,
                "shortest": shortest,
                "hops": hops,
                "location": format!("{}:{}", entry.file, entry.range.start_line),
            })
        })
        .collect();
    serde_json::json!({
        "kinds": kinds,
        "categories": categories,
        "matrix": rows,
        "sankey": {
            "nodes": node_names.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>(),
            "links": links,
        },
        "entries": entry_rows,
    })
}

/// Convert severity string to numeric order for sorting.
/// Higher values = higher severity (for descending sort).
fn severity_order(severity: &str) -> u8 {
    match severity.to_lowercase().as_str() {
        "critical" => 4,
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    }
}

// ============================================================================
// Template Filters
// ============================================================================

/// Strip root prefix from path for relative display.
fn rel_path(path: &str, roots: Option<Vec<String>>) -> String {
    rel_path_ref(path, roots.as_deref().unwrap_or(&[]))
}

/// Same as `rel_path` but takes a slice, avoiding per-call allocation.
fn rel_path_ref(path: &str, roots: &[String]) -> String {
    if roots.is_empty() {
        return path.to_string();
    }
    let mut root = roots[0].clone();
    if !root.ends_with('/') {
        root.push('/');
    }
    path.strip_prefix(&root).unwrap_or(path).to_string()
}

/// Convert markdown to HTML.
fn markdown_filter(s: &str) -> Value {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);

    // Tells for each open link or image if the output has it.
    let mut open_targets: Vec<bool> = Vec::new();
    let parser = Parser::new_ext(s, options).filter(|event| match event {
        Event::Html(_) | Event::InlineHtml(_) => false,
        Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
            open_targets.push(is_safe_url(dest_url));
            open_targets.last() == Some(&true)
        }
        Event::End(TagEnd::Link | TagEnd::Image) => open_targets.pop() == Some(true),
        _ => true,
    });
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);

    Value::from_safe_string(html_output)
}

/// Tells if a browser cannot run the target of a link as a program. A URL
/// without a scheme is relative.
fn is_safe_url(url: &str) -> bool {
    let start = url.split(['/', '?', '#']).next().unwrap_or_default();
    match start.split_once(':') {
        Some((scheme, _)) => ["http", "https", "mailto"]
            .iter()
            .any(|safe| scheme.eq_ignore_ascii_case(safe)),
        None => true,
    }
}

/// The history window that the data of a section covers.
fn history_window(window: Value) -> String {
    let attribute = |name: &str| window.get_attr(name).ok().filter(|value| !value.is_none());
    let mut text = match attribute("days").filter(|days| !days.is_undefined()) {
        Some(days) => format!("History window: {days} days."),
        None => "History window: all the history.".to_string(),
    };
    if let Some(note) = attribute("history_note").filter(|note| !note.is_undefined()) {
        text.push_str(&format!(" {note}"));
    }
    text
}

/// Get CSS class based on score value.
fn score_class(score: i32) -> &'static str {
    if score >= 80 {
        "good"
    } else if score >= 60 {
        "warning"
    } else {
        "danger"
    }
}

/// Get badge class based on hotspot score.
fn hotspot_badge(score: f64) -> &'static str {
    if score >= 0.7 {
        "critical"
    } else if score >= 0.5 {
        "high"
    } else if score >= 0.3 {
        "medium"
    } else {
        "low"
    }
}

/// Get badge class based on priority string.
fn priority_badge(priority: &str) -> &'static str {
    match priority.to_uppercase().as_str() {
        "CRITICAL" => "critical",
        "HIGH" => "high",
        "MEDIUM" => "medium",
        _ => "low",
    }
}

/// Get badge class based on churn score.
fn churn_badge(score: f64) -> &'static str {
    if score >= 0.3 {
        "critical"
    } else if score >= 0.1 {
        "high"
    } else if score >= 0.02 {
        "medium"
    } else {
        "low"
    }
}

/// Limit array to n items.
fn limit_filter(items: Value, n: usize) -> Value {
    if let Ok(iter) = items.try_iter() {
        let limited: Vec<Value> = iter.take(n).collect();
        Value::from_iter(limited)
    } else {
        items
    }
}

/// Title case a string.
fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().chain(chars).collect(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Truncate string to n characters.
fn truncate(s: &str, n: usize) -> String {
    if s.len() > n {
        let end = s.floor_char_boundary(n);
        format!("{}...", &s[..end])
    } else {
        s.to_string()
    }
}

/// Truncate path intelligently, keeping filename visible.
fn truncate_path(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }

    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() <= 2 {
        let end = s.floor_char_boundary(n.saturating_sub(3));
        return format!("{}...", &s[..end]);
    }

    let filename = parts.last().unwrap_or(&"");
    if filename.len() >= n.saturating_sub(3) {
        let start = filename.floor_char_boundary(filename.len().saturating_sub(n - 3));
        return format!("...{}", &filename[start..]);
    }

    let remaining = n.saturating_sub(filename.len()).saturating_sub(4);
    let prefix = parts[..parts.len() - 1].join("/");
    let truncated_prefix = if prefix.len() > remaining {
        let start = prefix.floor_char_boundary(prefix.len() - remaining);
        &prefix[start..]
    } else {
        &prefix
    };

    format!(".../{}/{}", truncated_prefix, filename)
}

/// Convert a value to JSON that is safe to embed in HTML script elements.
fn tojson_filter(value: Value) -> Value {
    let json = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string());
    let escaped = json
        .replace('&', r"\u0026")
        .replace('<', r"\u003c")
        .replace('>', r"\u003e")
        .replace('\'', r"\u0027")
        .replace('\u{2028}', r"\u2028")
        .replace('\u{2029}', r"\u2029");
    Value::from_safe_string(escaped)
}

/// Format number with thousands separator.
fn num_format(n: Value) -> String {
    let num = n.as_i64().unwrap_or(0);
    let negative = num < 0;
    let s = num.unsigned_abs().to_string();
    let mut result = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (chars.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(*c);
    }
    if negative {
        result.insert(0, '-');
    }
    result
}

// ============================================================================
// Template Functions
// ============================================================================

/// Calculate percentage.
fn percent(a: i32, b: i32) -> f64 {
    if b == 0 {
        0.0
    } else {
        (a as f64) / (b as f64) * 100.0
    }
}

/// Count items with given severity.
fn count_severity(items: Vec<Value>, severity: &str) -> i32 {
    items
        .iter()
        .filter(|item| {
            if let Ok(sev) = item.get_attr("severity") {
                sev.as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(severity))
            } else {
                false
            }
        })
        .count() as i32
}

/// Filter items by severities.
fn filter_severity(items: Vec<Value>, severities: Vec<String>) -> Vec<Value> {
    let severity_set: std::collections::HashSet<String> =
        severities.iter().map(|s| s.to_lowercase()).collect();

    items
        .into_iter()
        .filter(|item| {
            if let Ok(sev) = item.get_attr("severity") {
                sev.as_str()
                    .is_some_and(|s| severity_set.contains(&s.to_lowercase()))
            } else {
                false
            }
        })
        .collect()
}

/// Map a file path to its language display name. The renderer has no source, so
/// a `.h` file has the two languages that its path permits.
fn lang_from_path(path: &str) -> String {
    let path = Path::new(path);
    if is_dot_h(path) && HeaderLanguage::of_process() == HeaderLanguage::Auto {
        return "C/C++".to_string();
    }
    Language::detect(path)
        .map(|l: Language| l.display_name().to_string())
        .unwrap_or_default()
}

/// Generate tooltip for flag file references.
fn flag_files_tooltip(refs: Vec<Value>, roots: Option<Vec<String>>) -> String {
    if refs.is_empty() {
        return "No file references".to_string();
    }

    let root = roots
        .and_then(|r| r.into_iter().next())
        .map(|mut r| {
            if !r.ends_with('/') {
                r.push('/');
            }
            r
        })
        .unwrap_or_default();

    let mut seen: BTreeMap<String, Vec<u32>> = BTreeMap::new();

    for ref_val in refs {
        let file = ref_val
            .get_attr("file")
            .ok()
            .map(|v| {
                let s = v.to_string();
                s.strip_prefix(&root).unwrap_or(&s).to_string()
            })
            .unwrap_or_default();

        let line = ref_val
            .get_attr("line")
            .ok()
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as u32;

        seen.entry(file).or_default().push(line);
    }

    seen.into_iter()
        .map(|(file, mut lines)| {
            lines.sort_unstable();
            let line_strs: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            format!("{}:{}", file, line_strs.join(","))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Normalize TDG grade keys from Debug format to display format.
/// "APlus" -> "A+", "AMinus" -> "A-", "B" -> "B", etc.
fn normalize_grade_key(key: &str) -> String {
    match key {
        "APlus" => "A+".to_string(),
        "AMinus" => "A-".to_string(),
        "BPlus" => "B+".to_string(),
        "BMinus" => "B-".to_string(),
        "CPlus" => "C+".to_string(),
        "CMinus" => "C-".to_string(),
        other => other.to_string(),
    }
}

/// Get badge class based on temporal coupling strength.
fn coupling_badge(strength: f64) -> &'static str {
    if strength >= 0.5 {
        "critical"
    } else if strength >= 0.3 {
        "high"
    } else if strength >= 0.1 {
        "medium"
    } else {
        "low"
    }
}

/// Get CSS class based on TDG grade letter.
fn grade_class(grade: &str) -> &'static str {
    match grade.chars().next() {
        Some('A') => "good",
        Some('B') => "good",
        Some('C') => "warning",
        Some('D') => "warning",
        _ => "danger",
    }
}

/// Convert SmellType enum name to human-readable label.
fn smell_type_label(s: &str) -> String {
    match s {
        "CyclicDependency" => "Cyclic Dependency".to_string(),
        "UnstableDependency" => "Unstable Dependency".to_string(),
        "Hub" | "HubLikeDependency" => "Hub Dependency".to_string(),
        "CentralConnector" | "GodComponent" | "GodClass" => "Central Connector".to_string(),
        "FeatureEnvy" => "Feature Envy".to_string(),
        _ => s.to_string(),
    }
}

/// Get CSS class based on instability value.
fn instability_class(instability: f64) -> &'static str {
    if instability >= 0.7 {
        "danger"
    } else if instability >= 0.3 {
        "warning"
    } else {
        "good"
    }
}

// ============================================================================
// HTML Minification
// ============================================================================

fn minify_html_output(input: &[u8]) -> Vec<u8> {
    let cfg = minify_html::Cfg {
        // JS minification decodes JSON's script-safe Unicode escapes back into literal tags.
        minify_js: false,
        minify_css: true,
        ..Default::default()
    };
    minify_html::minify(input, &cfg)
}

// ============================================================================
// JSON Table Data Builders
// ============================================================================

/// Convert rows to a template value for simple-datatables' `data` option.
fn rows_to_json(rows: &[Vec<String>]) -> Value {
    Value::from(Serde(rows))
}

/// Renders an analyst annotation as a verified/unverified badge followed by its
/// comment, so a reader can tell a confirmed defect from an unchecked comment
/// marker. `evidence`, when present, is surfaced as a title tooltip.
fn annotation_cell(comment: &str, verified: bool, evidence: &str) -> String {
    let (badge_class, status) = if verified {
        ("badge-success", "Verified")
    } else {
        ("badge-warning", "Unverified")
    };
    let title = if evidence.is_empty() {
        String::new()
    } else {
        format!(" title=\"{}\"", html_escape(evidence))
    };
    format!(
        "<span class=\"badge {badge_class}\"{title}>{status}</span> {}",
        html_escape(comment)
    )
}

fn build_hotspots_json(
    files: &[HotspotItem],
    roots: &[String],
    annotations: Option<&[FileAnnotation]>,
) -> Value {
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|item| {
            let path = rel_path_ref(&item.path, roots);
            let lang = lang_from_path(&item.path);
            let score = item.hotspot_score;
            let badge = hotspot_badge(score);
            let mut row = vec![
                format!("<code>{}</code>", html_escape(&truncate_path(&path, 60))),
                lang,
                format!("<span class=\"badge {badge}\">{:.3}</span>", score),
                item.commits.to_string(),
                format!("{:.1}", item.avg_cognitive),
            ];
            if let Some(annotations) = annotations {
                let note = annotations
                    .iter()
                    .find(|a| rel_path_ref(&a.file, roots) == path)
                    .map(|a| annotation_cell(&a.comment, a.verified, &a.evidence))
                    .unwrap_or_default();
                row.push(note);
            }
            row
        })
        .collect();
    rows_to_json(&rows)
}

fn build_satd_json(
    items: &[SATDItem],
    roots: &[String],
    annotations: Option<&[SATDAnnotation]>,
) -> Value {
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let sev_lower = item.severity.to_lowercase();
            let path = rel_path_ref(&item.file, roots);
            let lang = lang_from_path(&item.file);
            let mut row = vec![
                format!(
                    "<span class=\"badge {sev_lower}\">{}</span>",
                    html_escape(&item.severity)
                ),
                html_escape(&item.category),
                format!("<code>{}</code>", html_escape(&truncate_path(&path, 50))),
                lang,
                item.line.to_string(),
                html_escape(&item.content),
            ];
            if let Some(annotations) = annotations {
                let note = annotations
                    .iter()
                    .find(|a| rel_path_ref(&a.file, roots) == path && a.line == item.line)
                    .map(|a| annotation_cell(&a.comment, a.verified, &a.evidence))
                    .unwrap_or_default();
                row.push(note);
            }
            row
        })
        .collect();
    rows_to_json(&rows)
}

fn build_churn_json(files: &[ChurnFile]) -> Value {
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|item| {
            let lang = lang_from_path(&item.file);
            let badge = churn_badge(item.churn_score);
            vec![
                format!("<code>{}</code>", html_escape(&item.file)),
                lang,
                item.commits.to_string(),
                item.authors.len().to_string(),
                format!(
                    "<span class=\"badge {badge}\">{:.3}</span>",
                    item.churn_score
                ),
            ]
        })
        .collect();
    rows_to_json(&rows)
}

fn build_cohesion_json(classes: &[CohesionClass]) -> Value {
    let rows: Vec<Vec<String>> = classes
        .iter()
        .map(|item| {
            let lcom_class = if item.lcom > 50 {
                "critical"
            } else if item.lcom > 20 {
                "high"
            } else {
                "medium"
            };
            vec![
                format!("<code>{}</code>", html_escape(&item.class_name)),
                html_escape(&truncate_path(&item.path, 40)),
                html_escape(&item.language),
                format!("<span class=\"badge {lcom_class}\">{}</span>", item.lcom),
                item.wmc.to_string(),
                item.cbo.to_string(),
            ]
        })
        .collect();
    rows_to_json(&rows)
}

fn build_graph_json(nodes: &[GraphNode], roots: &[String]) -> Value {
    let rows: Vec<Vec<String>> = nodes
        .iter()
        .map(|node| {
            let path = rel_path_ref(&node.path, roots);
            let lang = lang_from_path(&node.path);
            let inst_class = instability_class(node.instability);
            vec![
                format!("<code>{}</code>", html_escape(&truncate_path(&path, 50))),
                lang,
                format!("{:.4}", node.pagerank),
                format!("{:.4}", node.betweenness),
                node.in_degree.to_string(),
                node.out_degree.to_string(),
                format!(
                    "<span class=\"{inst_class}\">{:.2}</span>",
                    node.instability
                ),
            ]
        })
        .collect();
    rows_to_json(&rows)
}

fn build_tdg_json(files: &[TdgFile], roots: &[String]) -> Value {
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|item| {
            let path = rel_path_ref(&item.file_path, roots);
            let lang = lang_from_path(&item.file_path);
            let score_class_val = score_class(item.total.round() as i32);
            let grade_class_val = grade_class(&item.grade);
            vec![
                format!("<code>{}</code>", html_escape(&truncate_path(&path, 50))),
                lang,
                format!("<span class=\"{score_class_val}\">{:.1}</span>", item.total),
                format!(
                    "<span class=\"badge {grade_class_val}\">{}</span>",
                    html_escape(&item.grade)
                ),
                format!("{:.1}", item.structural_complexity),
                format!("{:.1}", item.semantic_complexity),
                format!("{:.1}", item.duplication_ratio),
                format!("{:.1}", item.coupling_score),
            ]
        })
        .collect();
    rows_to_json(&rows)
}

fn build_temporal_json(couplings: &[TemporalCoupling], roots: &[String]) -> Value {
    let rows: Vec<Vec<String>> = couplings
        .iter()
        .map(|item| {
            let path_a = rel_path_ref(&item.file_a, roots);
            let path_b = rel_path_ref(&item.file_b, roots);
            let badge = coupling_badge(item.coupling_strength);
            vec![
                format!("<code>{}</code>", html_escape(&truncate_path(&path_a, 40))),
                format!("<code>{}</code>", html_escape(&truncate_path(&path_b, 40))),
                item.cochange_count.to_string(),
                format!(
                    "<span class=\"badge {badge}\">{:.2}</span>",
                    item.coupling_strength
                ),
            ]
        })
        .collect();
    rows_to_json(&rows)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Write a data file. A data directory needs `metadata.json`, so the function writes a
    /// minimal one if the directory has none.
    fn write_fixture(path: &Path, value: serde_json::Value) {
        fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
        let metadata = path.with_file_name("metadata.json");
        if !metadata.exists() {
            fs::write(
                metadata,
                r#"{"repository":"test","generated_at":"2026-01-01T00:00:00Z","since":"1y","omen_version":"test"}"#,
            )
            .unwrap();
        }
    }

    #[test]
    fn test_renderer_escapes_repo_data_in_html_and_scripts() {
        let data_dir = tempfile::tempdir().unwrap();
        let insights_dir = data_dir.path().join("insights");
        fs::create_dir(&insights_dir).unwrap();

        write_fixture(
            &data_dir.path().join("ownership.json"),
            json!({
                "summary": {
                    "total_files": 2,
                    "bus_factor": 1,
                    "top_contributors": [
                        { "name": "');alert(document.domain);//", "files_owned": 1 },
                        { "name": "Normal Author", "files_owned": 1 }
                    ]
                }
            }),
        );
        write_fixture(
            &data_dir.path().join("trend.json"),
            json!({
                "points": [{
                    "date": "2026-08-01",
                    "score": 75,
                    "notable_commits": ["</script><script>alert(1)</script>"]
                }]
            }),
        );
        write_fixture(
            &data_dir.path().join("hotspot.json"),
            json!({
                "files": [{
                    "file": "x');fetch('http://evil')//.rs",
                    "hotspot_score": 0.9,
                    "commits": 3,
                    "avg_cognitive": 4.0
                }]
            }),
        );
        write_fixture(
            &data_dir.path().join("flags.json"),
            json!({
                "flags": [{
                    "flag_key": "<svg onload=alert(1)>",
                    "provider": "test"
                }]
            }),
        );
        write_fixture(
            &insights_dir.join("summary.json"),
            json!({
                "executive_summary": "<img src=x onerror=alert(1)> hello **bold**"
            }),
        );

        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        let html = String::from_utf8(output).unwrap();

        assert!(!html.contains("<script>alert"));
        assert!(!html.contains("');alert("));
        assert!(!html.contains("x');fetch("));
        assert!(!html.contains("<img src=x onerror=alert(1)>"));
        assert!(!html.contains("onerror=alert"));
        assert!(!html.contains("<svg onload=alert(1)>"));
        assert!(html.contains(r"\u003c/script\u003e\u003cscript\u003ealert(1)"));
        assert!(html.contains(r"x\u0027);fetch(\u0027http://evil\u0027)//.rs"));
        assert!(html.contains(r#"window.__td_hotspots=[["\u003ccode\u003e"#));
        assert!(!html.contains("window.__td_hotspots=[[&#34;"));
        assert!(html.contains("hello"));
        assert!(html.contains("&lt;svg onload=alert(1)>"));
        assert!(html.contains("Normal Author"));
        assert!(html.contains("<strong>bold</strong>"));
    }

    /// The browser gets HTML that the renderer made, and it does not parse
    /// Markdown. Thus the HTML of an insight file is never in the page.
    #[test]
    fn test_the_description_of_an_event_has_no_html_of_the_insight_file() {
        let data_dir = tempfile::tempdir().unwrap();
        let insights_dir = data_dir.path().join("insights");
        fs::create_dir(&insights_dir).unwrap();
        write_fixture(
            &data_dir.path().join("trend.json"),
            json!({"points": [
                {"date": "2026-08-01", "score": 75},
                {"date": "2026-09-01", "score": 60}
            ]}),
        );
        write_fixture(
            &insights_dir.join("trends.json"),
            json!({
                "section_insight": "text",
                "historical_events": [{"period": "Sep 2026", "change": -15, "primary_driver": "complexity"}]
            }),
        );
        write_fixture(
            &insights_dir.join("components.json"),
            json!({"component_annotations": {"complexity": [{
                "date": "2026-09", "label": "Large", "from": 80, "to": 60,
                "description": "**bold** <img src=x onerror=alert(1)> [link](javascript:alert(2))"
            }]}}),
        );
        let html = render_directory(data_dir.path());
        assert!(!html.contains("marked"));
        let cell = html.split("data-driver=").nth(1).unwrap();
        let cell = &cell[..cell.find("</table>").unwrap()];
        assert!(cell.contains("<strong>bold</strong>"), "{cell}");
        assert!(!cell.contains("onerror"), "{cell}");
        assert!(!cell.contains("javascript:"), "{cell}");
    }

    /// The script gives an event without an annotation the notable commits of
    /// its month. The row and the table of the commits must have the same key.
    #[test]
    fn test_the_row_of_an_event_has_the_month_of_its_notable_commits() {
        let data_dir = tempfile::tempdir().unwrap();
        let insights_dir = data_dir.path().join("insights");
        fs::create_dir(&insights_dir).unwrap();
        write_fixture(
            &data_dir.path().join("trend.json"),
            json!({"points": [
                {"date": "2026-09-01", "score": 65, "notable_commits": ["sep commit"]}
            ]}),
        );
        write_fixture(
            &insights_dir.join("trends.json"),
            json!({
                "section_insight": "text",
                "historical_events": [
                    {"period": "Sep 2026", "change": -15, "primary_driver": "complexity"},
                    {"period": "2026-09", "change": -15, "primary_driver": "complexity"},
                    {"period": "Jan 2026", "change": 3, "primary_driver": "satd"}
                ]
            }),
        );
        let html = render_directory(data_dir.path());
        let months: Vec<&str> = html
            .split("data-month=")
            .skip(1)
            .map(|rest| rest.trim_start_matches('"').get(..7).unwrap())
            .collect();
        assert_eq!(months, ["2026-09", "2026-09", "2026-01"]);
        // The key of the commits is the month of the date, `2026-09`.
        assert!(html.contains("sep commit"));
        assert!(html.contains("pt.date.substring(0, 7)"));
        assert!(html.contains("commits = notableCommitsByPeriod[month]"));
        assert!(html.contains("month = row.getAttribute('data-month')"));
        assert!(!html.contains("notableCommitsByPeriod[period]"));
    }

    /// The report does not show a missing score as the score 0 with the grade F.
    #[test]
    fn test_a_missing_score_or_component_is_not_the_value_zero() {
        let data_dir = tempfile::tempdir().unwrap();
        let score = data_dir.path().join("score.json");
        write_fixture(&score, json!({"error": "There is nothing to score"}));
        let html = render_directory(data_dir.path());
        assert!(html.contains("The data has no health score"));
        assert!(!html.contains("Overall health score"));
        assert!(!html.contains("Attention Needed"));

        write_fixture(
            &score,
            json!({"overall_score": 90.0, "components": {"complexity": {"score": 90.0}}}),
        );
        let html = render_directory(data_dir.path());
        assert!(html.contains("Overall health score"));
        assert!(html.contains("['Complexity', 90]"));
        assert!(html.contains("['Cohesion', null]"));
    }

    #[test]
    fn test_the_tooltip_of_a_flag_has_the_files_in_order() {
        let reference = |file: &str, line: u32| context! { file => file, line => line };
        let tooltip = || {
            flag_files_tooltip(
                vec![
                    reference("/r/src/d.rs", 4),
                    reference("/r/src/b.rs", 20),
                    reference("/r/src/a.rs", 7),
                    reference("/r/src/b.rs", 3),
                    reference("/r/src/c.rs", 1),
                ],
                Some(vec!["/r".to_string()]),
            )
        };
        for _ in 0..8 {
            assert_eq!(
                tooltip(),
                "src/a.rs:7\nsrc/b.rs:3,20\nsrc/c.rs:1\nsrc/d.rs:4"
            );
        }
    }

    #[test]
    fn test_renderer_includes_stubs_section() {
        let data_dir = tempfile::tempdir().unwrap();
        let insights_dir = data_dir.path().join("insights");
        fs::create_dir(&insights_dir).unwrap();
        write_fixture(
            &insights_dir.join("stubs.json"),
            json!({ "section_insight": "Two reachable **todo!()** calls remain." }),
        );
        write_fixture(
            &data_dir.path().join("stubs.json"),
            json!({
                "stubs": [{
                    "file": "src/<img src=x onerror=alert(1)>.rs",
                    "line": 7,
                    "lines": [7],
                    "category": "not_implemented",
                    "categories": ["not_implemented"],
                    "severity": "high",
                    "snippet": "fn f() { todo!() }",
                    "language": "rust"
                }],
                "by_category": { "not_implemented": 1 },
                "summary": {
                    "total_stubs": 1,
                    "high_severity": 1,
                    "medium_severity": 0,
                    "low_severity": 0
                }
            }),
        );

        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        let html = String::from_utf8(output).unwrap();

        // Section, sidebar link, and stub content render.
        assert!(html.contains(r#"id=stubs"#) || html.contains(r#"id="stubs""#));
        assert!(html.contains("Incomplete Code"));
        assert!(html.contains("Total Stubs"));
        assert!(html.contains("fn f() { todo!() }"));
        // Insight narrative renders as markdown.
        assert!(html.contains("Two reachable"));
        assert!(html.contains("<strong>todo!()</strong>"));
        // Malicious file path is HTML-escaped: the tag's angle brackets become
        // entities, so it renders as inert text rather than a live element.
        assert!(!html.contains("<img src=x onerror=alert(1)>"));
        assert!(html.contains("&lt;img src=x onerror=alert(1)>"));
    }

    #[test]
    fn test_renderer_stubs_empty_state() {
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(
            &data_dir.path().join("stubs.json"),
            json!({
                "stubs": [],
                "by_category": {},
                "summary": {
                    "total_stubs": 0,
                    "high_severity": 0,
                    "medium_severity": 0,
                    "low_severity": 0
                }
            }),
        );

        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        let html = String::from_utf8(output).unwrap();

        assert!(html.contains("Incomplete Code"));
        assert!(html.contains("No incomplete code detected"));
    }

    #[test]
    fn test_tojson_escapes_script_sensitive_characters() {
        let encoded = tojson_filter(Value::from("<>&'\u{2028}\u{2029}"));

        assert_eq!(
            encoded.as_str(),
            Some(r#""\u003c\u003e\u0026\u0027\u2028\u2029""#)
        );
        assert!(encoded.is_safe());
    }

    #[test]
    fn test_score_class() {
        assert_eq!(score_class(85), "good");
        assert_eq!(score_class(80), "good");
        assert_eq!(score_class(70), "warning");
        assert_eq!(score_class(60), "warning");
        assert_eq!(score_class(50), "danger");
    }

    #[test]
    fn test_hotspot_badge() {
        assert_eq!(hotspot_badge(0.8), "critical");
        assert_eq!(hotspot_badge(0.7), "critical");
        assert_eq!(hotspot_badge(0.6), "high");
        assert_eq!(hotspot_badge(0.5), "high");
        assert_eq!(hotspot_badge(0.4), "medium");
        assert_eq!(hotspot_badge(0.3), "medium");
        assert_eq!(hotspot_badge(0.2), "low");
    }

    #[test]
    fn test_truncate_path() {
        assert_eq!(truncate_path("short.rs", 20), "short.rs");
        // Path gets truncated with prefix
        let result = truncate_path("src/analyzers/complexity/mod.rs", 25);
        assert!(result.starts_with("..."));
        assert!(result.ends_with("mod.rs"));
        assert!(result.len() <= 30); // Some flexibility for ellipsis
    }

    #[test]
    fn test_title_case() {
        assert_eq!(title_case("hello world"), "Hello World");
        assert_eq!(title_case("TEST"), "TEST");
    }

    #[test]
    fn test_num_format() {
        assert_eq!(num_format(Value::from(1234567)), "1,234,567");
        assert_eq!(num_format(Value::from(123)), "123");
    }

    #[test]
    fn test_percent() {
        assert!((percent(1, 4) - 25.0).abs() < f64::EPSILON);
        assert!((percent(0, 0) - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_lang_from_path() {
        assert_eq!(lang_from_path("src/main.rs"), "Rust");
        assert_eq!(lang_from_path("app/server.go"), "Go");
        assert_eq!(lang_from_path("lib/utils.py"), "Python");
        assert_eq!(lang_from_path("index.tsx"), "TSX");
        assert_eq!(lang_from_path("area.h"), "C/C++");
        assert_eq!(lang_from_path("area.hpp"), "C++");
        assert_eq!(lang_from_path("README.md"), "");
    }

    #[test]
    fn test_coupling_badge() {
        assert_eq!(coupling_badge(0.6), "critical");
        assert_eq!(coupling_badge(0.5), "critical");
        assert_eq!(coupling_badge(0.4), "high");
        assert_eq!(coupling_badge(0.3), "high");
        assert_eq!(coupling_badge(0.2), "medium");
        assert_eq!(coupling_badge(0.1), "medium");
        assert_eq!(coupling_badge(0.05), "low");
    }

    #[test]
    fn test_grade_class() {
        assert_eq!(grade_class("A+"), "good");
        assert_eq!(grade_class("A"), "good");
        assert_eq!(grade_class("B"), "good");
        assert_eq!(grade_class("C"), "warning");
        assert_eq!(grade_class("D"), "warning");
        assert_eq!(grade_class("F"), "danger");
    }

    #[test]
    fn test_smell_type_label() {
        assert_eq!(smell_type_label("CyclicDependency"), "Cyclic Dependency");
        assert_eq!(smell_type_label("Hub"), "Hub Dependency");
        assert_eq!(smell_type_label("CentralConnector"), "Central Connector");
        assert_eq!(smell_type_label("Unknown"), "Unknown");
    }

    #[test]
    fn test_instability_class() {
        assert_eq!(instability_class(0.8), "danger");
        assert_eq!(instability_class(0.5), "warning");
        assert_eq!(instability_class(0.2), "good");
    }

    #[test]
    fn test_truncate_ascii() {
        assert_eq!(truncate("Hello, world!", 5), "Hello...");
        assert_eq!(truncate("Hi", 10), "Hi");
    }

    #[test]
    fn test_truncate_multibyte_utf8() {
        // Each CJK char is 3 bytes. "Hello, " is 7 bytes + 2*3=6 bytes = 13 bytes total.
        let s = "Hello, \u{4e16}\u{754c}"; // "Hello, world" in Chinese
        let result = truncate(s, 8);
        // n=8 falls after the space but inside the first CJK char.
        // floor_char_boundary(8) should back up to 7 (after the space).
        assert!(result.ends_with("..."));
        assert!(!result.contains('\u{4e16}'));
    }

    #[test]
    fn test_truncate_emoji() {
        let s = "Hello \u{1F600}\u{1F601}\u{1F602}"; // emoji are 4 bytes each
        let result = truncate(s, 7);
        // n=7 falls inside the first emoji (bytes 6..10).
        // floor_char_boundary(7) should back up to 6.
        assert_eq!(result, "Hello ...");
    }

    #[test]
    fn test_truncate_mid_multibyte() {
        // 2-byte chars: each e-acute is 2 bytes
        let s = "\u{00e9}\u{00e9}\u{00e9}\u{00e9}\u{00e9}"; // 5 chars, 10 bytes
        let result = truncate(s, 3);
        // n=3 falls in the middle of the second char. floor_char_boundary(3) -> 2.
        assert!(result.ends_with("..."));
        // Should contain exactly 1 e-acute
        assert_eq!(result.chars().filter(|&c| c == '\u{00e9}').count(), 1);
    }

    #[test]
    fn test_truncate_edge_cases() {
        assert_eq!(truncate("", 0), "");
        assert_eq!(truncate("", 5), "");
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abc", 0), "...");
        assert_eq!(truncate("abcd", 3), "abc...");
        assert_eq!(truncate("abc", 100), "abc");
    }

    #[test]
    fn test_num_format_negative() {
        assert_eq!(num_format(Value::from(-42)), "-42");
        assert_eq!(num_format(Value::from(-1234)), "-1,234");
        assert_eq!(num_format(Value::from(-1234567)), "-1,234,567");
    }

    #[test]
    fn test_num_format_zero() {
        assert_eq!(num_format(Value::from(0)), "0");
    }

    #[test]
    fn test_num_format_large() {
        assert_eq!(num_format(Value::from(1_000_000)), "1,000,000");
        assert_eq!(num_format(Value::from(1_000_000_000)), "1,000,000,000");
        assert_eq!(num_format(Value::from(999)), "999");
        assert_eq!(num_format(Value::from(1000)), "1,000");
    }

    #[test]
    fn test_truncate_path_multibyte() {
        // Path with CJK filename
        let s = "src/components/\u{30c6}\u{30b9}\u{30c8}.rs"; // katakana "test"
        let result = truncate_path(s, 20);
        // Should not panic
        assert!(result.len() <= 30);
    }

    #[test]
    fn test_rel_path() {
        assert_eq!(
            rel_path(
                "/home/user/repo/src/main.rs",
                Some(vec!["/home/user/repo".to_string()])
            ),
            "src/main.rs"
        );
        assert_eq!(rel_path("src/main.rs", None), "src/main.rs");
    }

    #[test]
    fn test_html_escape() {
        assert_eq!(html_escape("hello"), "hello");
        assert_eq!(html_escape("<b>bold</b>"), "&lt;b&gt;bold&lt;/b&gt;");
        assert_eq!(html_escape("a & b"), "a &amp; b");
        assert_eq!(html_escape(r#"say "hi""#), "say &quot;hi&quot;");
        assert_eq!(html_escape("</script>"), "&lt;/script&gt;");
    }

    #[test]
    fn test_build_hotspots_json() {
        let files = vec![
            HotspotItem {
                path: "/root/src/main.rs".to_string(),
                hotspot_score: 0.85,
                commits: 42,
                avg_cognitive: 12.3,
            },
            HotspotItem {
                path: "/root/src/lib.rs".to_string(),
                hotspot_score: 0.15,
                commits: 5,
                avg_cognitive: 2.0,
            },
        ];
        let roots = vec!["/root".to_string()];
        let json = tojson_filter(build_hotspots_json(&files, &roots, None));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].len(), 5);
        assert!(parsed[0][0].contains("<code>"));
        assert!(parsed[0][0].contains("src/main.rs"));
        assert!(parsed[0][2].contains("critical"));
        assert!(parsed[1][2].contains("low"));
        assert_eq!(parsed[0][3], "42");
    }

    #[test]
    fn test_build_hotspots_json_with_unverified_annotation() {
        let files = vec![HotspotItem {
            path: "/root/src/main.rs".to_string(),
            hotspot_score: 0.85,
            commits: 42,
            avg_cognitive: 12.3,
        }];
        let roots = vec!["/root".to_string()];
        let annotations = vec![FileAnnotation {
            file: "/root/src/main.rs".to_string(),
            comment: "TODO says this leaks memory".to_string(),
            verified: false,
            evidence: String::new(),
        }];
        let json = tojson_filter(build_hotspots_json(&files, &roots, Some(&annotations)));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed[0].len(), 6);
        assert!(parsed[0][5].contains("badge-warning"));
        assert!(parsed[0][5].contains("Unverified"));
        assert!(parsed[0][5].contains("TODO says this leaks memory"));
    }

    #[test]
    fn test_build_hotspots_json_with_verified_annotation() {
        let files = vec![HotspotItem {
            path: "/root/src/main.rs".to_string(),
            hotspot_score: 0.85,
            commits: 42,
            avg_cognitive: 12.3,
        }];
        let roots = vec!["/root".to_string()];
        let annotations = vec![FileAnnotation {
            file: "/root/src/main.rs".to_string(),
            comment: "confirmed unbounded recursion".to_string(),
            verified: true,
            evidence: "read main.rs:10-40, recursion has no base case".to_string(),
        }];
        let json = tojson_filter(build_hotspots_json(&files, &roots, Some(&annotations)));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed[0].len(), 6);
        assert!(parsed[0][5].contains("badge-success"));
        assert!(parsed[0][5].contains("Verified"));
        assert!(parsed[0][5].contains("read main.rs:10-40, recursion has no base case"));
    }

    #[test]
    fn test_build_satd_json_without_annotations() {
        let items = vec![SATDItem {
            file: "/root/src/main.rs".to_string(),
            line: 10,
            severity: "high".to_string(),
            category: "defect".to_string(),
            content: "TODO: fix this".to_string(),
        }];
        let roots = vec!["/root".to_string()];
        let json = tojson_filter(build_satd_json(&items, &roots, None));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed[0].len(), 6);
    }

    #[test]
    fn test_build_satd_json_with_unverified_annotation() {
        let items = vec![SATDItem {
            file: "/root/src/main.rs".to_string(),
            line: 10,
            severity: "high".to_string(),
            category: "defect".to_string(),
            content: "TODO: fix this".to_string(),
        }];
        let roots = vec!["/root".to_string()];
        let annotations = vec![SATDAnnotation {
            file: "/root/src/main.rs".to_string(),
            line: 10,
            comment: "restates the TODO".to_string(),
            verified: false,
            evidence: String::new(),
        }];
        let json = tojson_filter(build_satd_json(&items, &roots, Some(&annotations)));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed[0].len(), 7);
        assert!(parsed[0][6].contains("badge-warning"));
        assert!(parsed[0][6].contains("Unverified"));
        assert!(parsed[0][6].contains("restates the TODO"));
    }

    #[test]
    fn test_build_satd_json_annotation_line_mismatch_not_applied() {
        let items = vec![SATDItem {
            file: "/root/src/main.rs".to_string(),
            line: 10,
            severity: "high".to_string(),
            category: "defect".to_string(),
            content: "TODO: fix this".to_string(),
        }];
        let roots = vec!["/root".to_string()];
        let annotations = vec![SATDAnnotation {
            file: "/root/src/main.rs".to_string(),
            line: 99,
            comment: "unrelated".to_string(),
            verified: true,
            evidence: String::new(),
        }];
        let json = tojson_filter(build_satd_json(&items, &roots, Some(&annotations)));
        let parsed: Vec<Vec<String>> = serde_json::from_str(json.as_str().unwrap()).unwrap();
        assert_eq!(parsed[0].len(), 7);
        assert_eq!(parsed[0][6], "");
    }

    #[test]
    fn test_build_temporal_json_empty() {
        let json = tojson_filter(build_temporal_json(&[], &[]));
        assert_eq!(json.as_str(), Some("[]"));
    }

    #[test]
    fn test_rel_path_ref() {
        let roots = vec!["/home/user/repo".to_string()];
        assert_eq!(
            rel_path_ref("/home/user/repo/src/main.rs", &roots),
            "src/main.rs"
        );
        assert_eq!(rel_path_ref("src/main.rs", &[]), "src/main.rs");
    }

    #[test]
    fn test_renderer_new_returns_result() {
        // Renderer::new() returns Result, not a panicking Default.
        let renderer = Renderer::new();
        assert!(renderer.is_ok());
    }

    #[test]
    fn test_template_uses_shadcn_report_structure() {
        assert!(TEMPLATE_HTML.contains("class=\"report-shell\""));
        assert!(TEMPLATE_HTML.contains("class=\"report-nav\""));
        assert!(TEMPLATE_HTML.contains("class=\"report-main\""));
        assert!(TEMPLATE_HTML.contains("class=\"hero-grade badge"));
        assert!(TEMPLATE_HTML.contains("class=\"table-wrap\""));
        assert!(TEMPLATE_HTML.contains("class=\"report-table\""));
        assert!(TEMPLATE_HTML.contains("class=\"insight\""));
        assert!(TEMPLATE_HTML.contains("getComputedStyle(document.documentElement)"));
        assert!(TEMPLATE_HTML.contains("setAttribute('data-theme'"));
        assert_eq!(TEMPLATE_HTML.matches("<style>").count(), 1);
        assert!(!TEMPLATE_HTML.contains("--bg-primary"));
        assert!(!TEMPLATE_HTML.contains("class=\"section\""));
        assert!(!TEMPLATE_HTML.contains("class=\"table-container\""));
    }

    fn changes_fixture() -> serde_json::Value {
        let symbol =
            |key: &str, state: &str, before: serde_json::Value, after: serde_json::Value| {
                json!({
                    "key": key,
                    "name": "run",
                    "kind": "function",
                    "file": "src/a.rs",
                    "line": 3,
                    "state": state,
                    "signature_before": null,
                    "signature_after": null,
                    "complexity_before": before,
                    "complexity_after": after,
                    "direct_callers": [],
                    "transitive_callers": 2,
                    "weakest_basis": "same_file"
                })
            };
        json!({
            "target": "v1.0.0",
            "base": "aaaaaaa",
            "head": "bbbbbbb",
            "summary": {
                "files_changed": 1, "lines_added": 4, "lines_deleted": 1,
                "symbols_added": 1, "symbols_removed": 0, "symbols_changed": 1,
                "callers_affected": 1, "cyclomatic_before": 2, "cyclomatic_after": 5,
                "new_stubs": 0, "new_satd": 0, "hotspots_touched": 0
            },
            "symbols": [
                symbol(
                    "src/a.rs#run<script>",
                    "changed",
                    json!({"cyclomatic": 2, "cognitive": 1}),
                    json!({"cyclomatic": 5, "cognitive": 4}),
                ),
                symbol("src/a.rs#fresh", "added", json!(null), json!({"cyclomatic": 1, "cognitive": 0})),
            ],
            "files": [],
            "new_findings": [],
            "graph": {
                "nodes": [
                    {"key": "src/a.rs#run<script>", "label": "run<script>", "file": "src/a.rs", "component": "src", "state": "changed"},
                    {"key": "src/a.rs#fresh", "label": "fresh", "file": "src/a.rs", "component": "src", "state": "added"}
                ],
                "edges": [
                    {"from": "src/a.rs#run<script>", "to": "src/a.rs#fresh", "state": "added"}
                ]
            }
        })
    }

    const SECURITY_APP: &str = "import os\nfrom flask import Flask\n\napp = Flask(__name__)\n\n@app.route(\"/run\", methods=[\"POST\"])\ndef run_command():\n    return helper()\n\ndef helper():\n    os.system(\"x\" + os.environ[\"A\"])\n\ndef dead(expression):\n    eval(expression)\n";

    fn security_report() -> crate::analyzers::security::Report {
        crate::analyzers::security::Report::from_analysis(
            crate::index::security::analysis::analyze_sources(
                &[("src/app.py", SECURITY_APP)],
                crate::index::view::DEFAULT_MIN_BASIS,
            ),
        )
    }

    fn render_directory(data_dir: &std::path::Path) -> String {
        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir, &mut output)
            .unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn test_security_data_round_trips_through_json() {
        let text = serde_json::to_string(&security_report()).unwrap();
        let back: std::result::Result<crate::analyzers::security::Report, serde_json::Error> =
            serde_json::from_str(&text);
        assert!(back.is_ok(), "{:?}", back.err());
    }

    #[test]
    fn test_renderer_includes_the_attack_surface_section() {
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(
            &data_dir.path().join("security.json"),
            serde_json::to_value(security_report()).unwrap(),
        );
        let html = render_directory(data_dir.path());
        assert!(html.contains("id=\"attack-surface\"") || html.contains("id=attack-surface"));
        assert!(html.contains("Attack surface"));
        assert!(
            html.contains("does not mean that the code is safe"),
            "the coverage statement"
        );
        assert!(html.contains("window.__td_security="));
        assert!(html.contains("securitySankey"));
        assert!(html.contains("POST /run"));
        assert!(html.contains("command_execution"));
        assert!(html.contains("Sinks with no known entry"));
        assert!(html.contains("Choke points"));
        assert!(html.contains("entry: http_handler"));
        assert!(html.contains("component: src"));
        assert!(html.contains("Declared guards"));
        assert!(
            html.contains("unknown (layer_not_read)"),
            "the state of a guard list that is not complete"
        );
    }

    #[test]
    fn test_renderer_marks_a_step_that_is_a_function_reference() {
        let source = "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route(\"/run\", methods=[\"POST\"])\ndef run_command(pool):\n    def load():\n        eval(pool.code)\n\n    pool.submit(load)\n";
        let report = crate::analyzers::security::Report::from_analysis(
            crate::index::security::analysis::analyze_sources(
                &[("src/app.py", source)],
                crate::index::view::DEFAULT_MIN_BASIS,
            ),
        );
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(
            &data_dir.path().join("security.json"),
            serde_json::to_value(report).unwrap(),
        );
        let html = render_directory(data_dir.path());
        assert!(html.contains("(function reference, lexical_scope)"));
    }

    #[test]
    fn test_renderer_omits_the_attack_surface_without_security_data() {
        let data_dir = tempfile::tempdir().unwrap();
        let html = render_directory(data_dir.path());
        assert!(!html.contains("id=\"attack-surface\"") && !html.contains("id=attack-surface"));
    }

    #[test]
    fn test_changes_section_shows_the_security_block_of_the_change() {
        let base = crate::index::security::analysis::analyze_sources(
            &[("src/app.py", "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route(\"/run\")\ndef run_command():\n    return 1\n")],
            crate::index::view::DEFAULT_MIN_BASIS,
        );
        let head = crate::index::security::analysis::analyze_sources(
            &[("src/app.py", SECURITY_APP)],
            crate::index::view::DEFAULT_MIN_BASIS,
        );
        let security = crate::changeset::security::diff(&base, &head, &Default::default());
        let mut changes = changes_fixture();
        changes["security"] = serde_json::to_value(&security).unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(&data_dir.path().join("diff.json"), changes);
        write_fixture(
            &data_dir.path().join("security.json"),
            serde_json::to_value(security_report()).unwrap(),
        );
        let html = render_directory(data_dir.path());
        assert!(html.contains("Entry-to-sink paths"));
        assert!(html.contains("Security sinks"));
        assert!(html.contains("Sinks added since"));
        assert!(
            html.contains("id=security-added-table")
                || html.contains("id=\"security-added-table\"")
        );
    }

    fn render_with_changes() -> String {
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(&data_dir.path().join("diff.json"), changes_fixture());
        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn test_renderer_omits_the_changes_section_without_diff_data() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        let html = String::from_utf8(output).unwrap();
        assert!(!html.contains("id=changes") && !html.contains("id=\"changes\""));
    }

    #[test]
    fn test_renderer_includes_the_changes_section() {
        let html = render_with_changes();
        assert!(html.contains("id=changes") || html.contains("id=\"changes\""));
        assert!(html.contains("Changes since"));
        assert!(html.contains("v1.0.0"));
    }

    #[test]
    fn test_changes_section_has_one_legend_with_the_four_states() {
        let html = render_with_changes();
        assert_eq!(
            html.matches("id=changes-legend").count()
                + html.matches("id=\"changes-legend\"").count(),
            1
        );
        for state in ["added", "removed", "changed", "unchanged"] {
            assert!(html.contains(&format!("diff-{state}")), "{state}");
        }
    }

    #[test]
    fn test_changes_section_shows_complexity_before_and_after_with_a_coloured_delta() {
        let html = render_with_changes();
        assert!(html.contains("delta-up"));
        assert!(html.contains("+3"));
    }

    #[test]
    fn test_changes_section_escapes_symbol_names() {
        let html = render_with_changes();
        assert!(!html.contains("run<script>"));
        assert!(html.contains("run&lt;script"));
    }

    #[test]
    fn test_changes_graph_tooltip_escapes_the_name_of_a_symbol() {
        let mut fixture = changes_fixture();
        let hostile = "<img src=x onerror=alert(1)>";
        fixture["graph"]["nodes"][0]["label"] = json!(hostile);
        let data_dir = tempfile::tempdir().unwrap();
        write_fixture(&data_dir.path().join("diff.json"), fixture);
        let mut output = Vec::new();
        Renderer::new()
            .unwrap()
            .render(data_dir.path(), &mut output)
            .unwrap();
        let html = String::from_utf8(output).unwrap();
        assert!(!html.contains(hostile));
        assert!(html.contains("\\u003cimg src=x onerror=alert(1)\\u003e"));

        let start = TEMPLATE_HTML
            .find("getElementById('changesGraph')")
            .expect("graph chart");
        let script = &TEMPLATE_HTML[start..];
        let tooltip = &script[script.find("tooltip:").expect("tooltip")..];
        let formatter = &tooltip[..tooltip.find("legend:").expect("end of tooltip")];
        assert!(formatter.contains("escapeHtml("), "{formatter}");
        assert!(
            !formatter.contains("return params.data.name"),
            "{formatter}"
        );
        assert!(TEMPLATE_HTML.contains("function escapeHtml("));
    }

    #[test]
    fn test_changes_graph_data_uses_the_capped_view() {
        let html = render_with_changes();
        assert!(html.contains("window.__td_changes_graph="));
        assert!(html.contains("\\u003cscript\\u003e"));
    }

    #[test]
    fn test_report_stylesheet_defines_the_diff_tokens_once() {
        for state in ["added", "removed", "changed", "unchanged"] {
            assert!(REPORT_CSS.contains(&format!("--diff-{state}:")), "{state}");
        }
        assert!(!TEMPLATE_HTML.contains("--diff-added:"));
    }
}
