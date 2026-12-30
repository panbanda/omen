//! Feature flag detection analyzer.
//!
//! Detects feature flags from common providers and assesses staleness based on
//! git history. Supports LaunchDarkly, Flipper, Split, Unleash, environment
//! variables, and custom providers defined via tree-sitter queries in the
//! configuration.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use jiff::Timestamp;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use streaming_iterator::StreamingIterator;
use tree_sitter::{Node, Query, QueryCursor};

use crate::config::CustomProvider;
use crate::core::{
    full_days, is_dot_h, rfc3339, AnalysisContext, Analyzer as AnalyzerTrait, Error, Language,
    Result, RowFilter,
};
use crate::parser::{get_tree_sitter_language, Parser};

/// Feature flags analyzer configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Expected time-to-live for flags in days.
    pub expected_ttl_days: u32,
    /// Providers to detect (empty = all).
    pub providers: Vec<String>,
    /// Include git history for staleness detection.
    pub include_git: bool,
    /// File spread threshold for high complexity.
    pub file_spread_warning: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            expected_ttl_days: 14,
            providers: Vec::new(),
            include_git: true,
            file_spread_warning: 4,
        }
    }
}

/// Feature flags analyzer.
pub struct Analyzer {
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
            config: Config::default(),
        }
    }

    pub fn with_config(config: Config) -> Self {
        Self { config }
    }

    pub fn with_expected_ttl(mut self, days: u32) -> Self {
        self.config.expected_ttl_days = days;
        self
    }

    pub fn with_providers(mut self, providers: Vec<String>) -> Self {
        self.config.providers = providers;
        self
    }

    pub fn with_git_history(mut self, include: bool) -> Self {
        self.config.include_git = include;
        self
    }

    /// Analyze a repository for feature flags using only the analyzer's internal config.
    pub fn analyze_repo(&self, repo_path: &Path) -> Result<Analysis> {
        use crate::config::Config as AppConfig;
        use crate::core::FileSet;

        let config = AppConfig::default();
        let file_set = FileSet::from_path(repo_path, &config)?;
        let ctx = AnalysisContext::new(&file_set, &config, Some(repo_path));

        self.analyze_with_config(
            &ctx,
            self.config.expected_ttl_days,
            &self.config.providers,
            &[],
        )
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "flags"
    }

    fn description(&self) -> &'static str {
        "Find feature flags and assess staleness"
    }

    /// A flag is a row when one of its references is in a selected file. The
    /// row keeps all its references, because its spread, its age, and its
    /// priority come from all of them.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis.flags.retain(|flag| {
                flag.references
                    .iter()
                    .any(|reference| selection.contains(&reference.file))
            });
            analysis.summary = calculate_summary(&analysis.flags);
            analysis.stale_count = analysis.summary.stale_flags;
        })
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let expected_ttl_days = ctx.config.feature_flags.stale_days;

        let providers = if !ctx.config.feature_flags.providers.is_empty() {
            &ctx.config.feature_flags.providers
        } else {
            &self.config.providers
        };

        self.analyze_with_config(
            ctx,
            expected_ttl_days,
            providers,
            &ctx.config.feature_flags.custom_providers,
        )
    }
}

/// Built-in provider definition using tree-sitter queries.
struct BuiltinProvider {
    name: &'static str,
    languages: &'static [Language],
    query: &'static str,
}

/// Get built-in providers with tree-sitter queries.
fn get_builtin_providers() -> Vec<BuiltinProvider> {
    vec![
        // Flipper (Ruby) - element reference: Flipper[:flag] or Flipper['flag']
        BuiltinProvider {
            name: "flipper",
            languages: &[Language::Ruby],
            query: r#"
                ; Flipper[:symbol] or Flipper["string"]
                (element_reference
                    object: (constant) @_receiver
                    (simple_symbol) @key
                    (#eq? @_receiver "Flipper"))

                (element_reference
                    object: (constant) @_receiver
                    (string (string_content) @key)
                    (#eq? @_receiver "Flipper"))

                ; Flipper.enable(:symbol) and similar method calls
                (call
                    receiver: (constant) @_receiver
                    method: (identifier) @_method
                    arguments: (argument_list
                        (simple_symbol) @key)
                    (#eq? @_receiver "Flipper")
                    (#match? @_method "^(enabled\\?|enable|disable|add|remove|exist\\?)$"))

                ; Flipper.enable("string") and similar method calls
                (call
                    receiver: (constant) @_receiver
                    method: (identifier) @_method
                    arguments: (argument_list
                        (string (string_content) @key))
                    (#eq? @_receiver "Flipper")
                    (#match? @_method "^(enabled\\?|enable|disable|add|remove|exist\\?)$"))
            "#,
        },
        // LaunchDarkly (JavaScript/TypeScript)
        BuiltinProvider {
            name: "launchdarkly",
            languages: &[
                Language::JavaScript,
                Language::TypeScript,
                Language::Tsx,
                Language::Jsx,
            ],
            query: r#"
                ; client.variation("flag-key", ...)
                (call_expression
                    function: (member_expression
                        property: (property_identifier) @_method)
                    arguments: (arguments
                        (string (string_fragment) @key))
                    (#match? @_method "^(variation|boolVariation|stringVariation|intVariation|floatVariation|jsonVariation)$"))
            "#,
        },
        // Split (JavaScript/TypeScript)
        BuiltinProvider {
            name: "split",
            languages: &[
                Language::JavaScript,
                Language::TypeScript,
                Language::Tsx,
                Language::Jsx,
            ],
            query: r#"
                ; client.getTreatment(user, "flag-key")
                (call_expression
                    function: (member_expression
                        property: (property_identifier) @_method)
                    arguments: (arguments
                        (_)
                        (string (string_fragment) @key))
                    (#match? @_method "^(getTreatment|getTreatments)$"))
            "#,
        },
        // Unleash (JavaScript/TypeScript)
        BuiltinProvider {
            name: "unleash",
            languages: &[
                Language::JavaScript,
                Language::TypeScript,
                Language::Tsx,
                Language::Jsx,
            ],
            query: r#"
                ; client.isEnabled("flag-key")
                (call_expression
                    function: (member_expression
                        property: (property_identifier) @_method)
                    arguments: (arguments
                        (string (string_fragment) @key))
                    (#eq? @_method "isEnabled"))
            "#,
        },
        // Unleash (Python)
        BuiltinProvider {
            name: "unleash",
            languages: &[Language::Python],
            query: r#"
                ; client.is_enabled("flag-key")
                (call
                    function: (attribute
                        attribute: (identifier) @_method)
                    arguments: (argument_list
                        (string (string_content) @key))
                    (#eq? @_method "is_enabled"))
            "#,
        },
        // ENV-based feature flags (Ruby)
        BuiltinProvider {
            name: "env",
            languages: &[Language::Ruby],
            query: r#"
                ; ENV["FEATURE_X"] or ENV['FEATURE_X']
                (element_reference
                    object: (constant) @_receiver
                    (string (string_content) @key)
                    (#eq? @_receiver "ENV")
                    (#match? @key "^FEATURE_"))
            "#,
        },
        // ENV-based feature flags (JavaScript/TypeScript)
        BuiltinProvider {
            name: "env",
            languages: &[
                Language::JavaScript,
                Language::TypeScript,
                Language::Tsx,
                Language::Jsx,
            ],
            query: r#"
                ; process.env.FEATURE_X or process.env["FEATURE_X"]
                (member_expression
                    object: (member_expression
                        object: (identifier) @_process
                        property: (property_identifier) @_env)
                    property: (property_identifier) @key
                    (#eq? @_process "process")
                    (#eq? @_env "env")
                    (#match? @key "^FEATURE_"))

                (subscript_expression
                    object: (member_expression
                        object: (identifier) @_process
                        property: (property_identifier) @_env)
                    index: (string (string_fragment) @key)
                    (#eq? @_process "process")
                    (#eq? @_env "env")
                    (#match? @key "^FEATURE_"))
            "#,
        },
        // ENV-based feature flags (Python)
        BuiltinProvider {
            name: "env",
            languages: &[Language::Python],
            query: r#"
                ; os.environ["FEATURE_X"] or os.environ.get("FEATURE_X")
                (subscript
                    value: (attribute
                        object: (identifier) @_os
                        attribute: (identifier) @_environ)
                    subscript: (string (string_content) @key)
                    (#eq? @_os "os")
                    (#eq? @_environ "environ")
                    (#match? @key "^FEATURE_"))

                (call
                    function: (attribute
                        object: (attribute
                            object: (identifier) @_os
                            attribute: (identifier) @_environ)
                        attribute: (identifier) @_get)
                    arguments: (argument_list
                        (string (string_content) @key))
                    (#eq? @_os "os")
                    (#eq? @_environ "environ")
                    (#eq? @_get "get")
                    (#match? @key "^FEATURE_"))
            "#,
        },
    ]
}

/// Parse a language name (e.g., "ruby", "python") to a Language enum.
fn parse_language_name(name: &str) -> Option<Language> {
    match name.to_lowercase().as_str() {
        "go" | "golang" => Some(Language::Go),
        "rust" | "rs" => Some(Language::Rust),
        "python" | "py" => Some(Language::Python),
        "typescript" | "ts" => Some(Language::TypeScript),
        "javascript" | "js" => Some(Language::JavaScript),
        "tsx" => Some(Language::Tsx),
        "jsx" => Some(Language::Jsx),
        "java" => Some(Language::Java),
        "c" => Some(Language::C),
        "cpp" | "c++" => Some(Language::Cpp),
        "csharp" | "c#" | "cs" => Some(Language::CSharp),
        "ruby" | "rb" => Some(Language::Ruby),
        "php" => Some(Language::Php),
        "bash" | "sh" | "shell" => Some(Language::Bash),
        _ => None,
    }
}

/// The query of one provider for one language.
struct ProviderQuery {
    provider: String,
    query: Query,
    /// The captures that give the key of a flag.
    keys: Vec<u32>,
}

/// The queries for each language, in the order of the providers.
type ProviderQueries = HashMap<Language, Vec<ProviderQuery>>;

const LANGUAGES: [Language; 14] = [
    Language::Go,
    Language::Rust,
    Language::Python,
    Language::TypeScript,
    Language::JavaScript,
    Language::Tsx,
    Language::Jsx,
    Language::Java,
    Language::C,
    Language::Cpp,
    Language::CSharp,
    Language::Ruby,
    Language::Php,
    Language::Bash,
];

/// The reason that a query is not usable.
enum QueryProblem {
    /// The grammar of the language does not accept the query.
    Language(String),
    /// No language can use the query.
    Query(String),
}

impl QueryProblem {
    fn text(self) -> String {
        match self {
            Self::Language(text) | Self::Query(text) => text,
        }
    }
}

impl ProviderQuery {
    fn new(
        provider: &str,
        language: Language,
        query: &str,
    ) -> std::result::Result<Self, QueryProblem> {
        let refused = |error: String| {
            QueryProblem::Language(format!(
                "the query does not compile for {language}: {error}"
            ))
        };
        let grammar =
            get_tree_sitter_language(language).map_err(|error| refused(error.to_string()))?;
        let query = Query::new(&grammar, query).map_err(|error| refused(error.to_string()))?;
        let keys: Vec<u32> = query
            .capture_names()
            .iter()
            .zip(0..)
            .filter(|(name, _)| matches!(**name, "key" | "flag_key"))
            .map(|(_, index)| index)
            .collect();
        if keys.is_empty() {
            return Err(QueryProblem::Query(
                "the query has no capture @key or @flag_key".to_string(),
            ));
        }
        Ok(Self {
            provider: provider.to_string(),
            query,
            keys,
        })
    }

    /// The line and the key of each flag in the tree. Lines start at 1.
    fn flags(&self, root: Node<'_>, source: &[u8]) -> Vec<(u32, String)> {
        let mut found = Vec::new();
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&self.query, root, source);
        while let Some(query_match) = matches.next() {
            for capture in query_match.captures() {
                if !self.keys.contains(&capture.index) {
                    continue;
                }
                let key = capture
                    .node
                    .utf8_text(source)
                    .unwrap_or("")
                    .trim_matches(|c| c == '"' || c == '\'' || c == ':');
                if !key.is_empty() {
                    let line = capture.node.start_position().row as u32 + 1;
                    found.push((line, key.to_string()));
                }
            }
        }
        found
    }
}

/// The names of the built-in providers, in order.
pub(crate) fn builtin_provider_names() -> BTreeSet<&'static str> {
    get_builtin_providers()
        .iter()
        .map(|builtin| builtin.name)
        .collect()
}

/// Checks the providers of the configuration. A provider that can find
/// nothing gives an error: a name that is not built in, a language that omen
/// does not know, a query that compiles for none of its languages, and a query
/// without a key. The result has a warning for each language of a custom
/// provider for which the query does not compile.
pub fn check_providers(
    providers: &[String],
    custom_providers: &[CustomProvider],
) -> Result<Vec<String>> {
    provider_queries(providers, custom_providers).map(|(_, warnings)| warnings)
}

/// The queries of the providers, and the warnings. See `check_providers`.
fn provider_queries(
    providers: &[String],
    custom_providers: &[CustomProvider],
) -> Result<(ProviderQueries, Vec<String>)> {
    let names = builtin_provider_names();
    let is_custom = |name: &str| custom_providers.iter().any(|custom| custom.name == name);
    for provider in providers {
        if !names.contains(provider.as_str()) && !is_custom(provider) {
            let names: Vec<&str> = names.into_iter().collect();
            return Err(Error::config(format!(
                "feature_flags.providers: the provider {provider:?} does not exist. The built-in providers are {}.",
                names.join(", ")
            )));
        }
    }
    let mut queries = ProviderQueries::new();
    let mut warnings = Vec::new();
    for builtin in get_builtin_providers() {
        if !providers.iter().any(|provider| provider == builtin.name) {
            continue;
        }
        for &language in builtin.languages {
            let query =
                ProviderQuery::new(builtin.name, language, builtin.query).map_err(|problem| {
                    Error::config(format!("provider {:?}: {}", builtin.name, problem.text()))
                })?;
            queries.entry(language).or_default().push(query);
        }
    }
    for custom in custom_providers {
        let about = |problem: &str| {
            format!(
                "feature_flags.custom_providers {:?}: {problem}",
                custom.name
            )
        };
        let mut languages: Vec<Language> = Vec::new();
        for name in &custom.languages {
            let language = parse_language_name(name).ok_or_else(|| {
                Error::config(about(&format!("the language {name:?} does not exist")))
            })?;
            if !languages.contains(&language) {
                languages.push(language);
            }
        }
        // Without a list, the provider is for each language that has the
        // node kinds of the query.
        let listed = !languages.is_empty();
        if !listed {
            languages.extend(LANGUAGES);
        }
        let mut refused = Vec::new();
        let mut compiled = false;
        for language in languages {
            match ProviderQuery::new(&custom.name, language, &custom.query) {
                Ok(query) => {
                    compiled = true;
                    queries.entry(language).or_default().push(query);
                }
                Err(QueryProblem::Language(problem)) => refused.push(problem),
                Err(QueryProblem::Query(problem)) => return Err(Error::config(about(&problem))),
            }
        }
        match refused.first() {
            Some(problem) if !compiled => return Err(Error::config(about(problem))),
            _ if listed => warnings.extend(refused.iter().map(|problem| {
                about(&format!(
                    "{problem}. The provider finds no flags in this language."
                ))
            })),
            _ => {}
        }
    }
    Ok((queries, warnings))
}

impl Analyzer {
    /// Analyze a repository with explicit config parameters.
    ///
    /// Built-in providers only run if explicitly listed in `providers`.
    /// If `providers` is empty, no built-in detection runs (only custom providers).
    fn analyze_with_config(
        &self,
        ctx: &AnalysisContext<'_>,
        expected_ttl_days: u32,
        providers: &[String],
        custom_providers: &[CustomProvider],
    ) -> Result<Analysis> {
        let (queries, _) = provider_queries(providers, custom_providers)?;

        // Get files from context
        let files: Vec<_> = ctx.files.iter().collect();

        // Process files in parallel
        let references: Vec<FlagReference> = files
            .par_iter()
            .flat_map(|path| {
                let mut file_refs = Vec::new();

                let language = match Language::detect(path) {
                    Some(lang) => lang,
                    None => return file_refs,
                };
                if !has_queries(&queries, language, is_dot_h(path)) {
                    return file_refs;
                }

                // Read file via context (supports both filesystem and git tree)
                let content = match ctx.read_file(path) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(s) => s,
                        Err(_) => return file_refs,
                    },
                    Err(_) => return file_refs,
                };

                let rel_path = path
                    .strip_prefix(ctx.root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .to_string();

                // Parse the file once with thread-local parser
                let parser = Parser::new();
                let parse_result = match parser.parse(content.as_bytes(), language, path) {
                    Ok(result) => result,
                    Err(_) => return file_refs,
                };
                ctx.note_tree(Path::new(&rel_path), &parse_result);

                let root = parse_result.root_node();
                for query in queries.get(&parse_result.language).into_iter().flatten() {
                    let flags = query.flags(root, &parse_result.source);
                    file_refs.extend(flags.into_iter().map(|(line, key)| FlagReference {
                        file: rel_path.clone(),
                        line,
                        key,
                        provider: query.provider.clone(),
                    }));
                }

                file_refs
            })
            .collect();

        // Group by flag key
        let mut flags_map: HashMap<String, Vec<FlagReference>> = HashMap::new();
        for reference in references {
            flags_map
                .entry(reference.key.clone())
                .or_default()
                .push(reference);
        }

        // Build flag analysis
        let mut flags: Vec<FeatureFlag> = Vec::new();

        // Check if git is available for staleness detection
        let has_git = self.config.include_git
            && std::process::Command::new("git")
                .current_dir(ctx.root)
                .args(["rev-parse", "--git-dir"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);

        // The commits that added or removed a reference of each flag
        let flag_timestamps: HashMap<String, (Option<i64>, Option<i64>)> = if has_git {
            let keys: BTreeSet<&str> = flags_map.keys().map(String::as_str).collect();
            flag_timestamps(ctx.root, &keys, &queries)
        } else {
            HashMap::new()
        };

        for (key, refs) in flags_map {
            let provider = refs.first().map(|r| r.provider.clone()).unwrap_or_default();
            let file_spread = refs
                .iter()
                .map(|r| &r.file)
                .collect::<std::collections::HashSet<_>>()
                .len();

            // Calculate staleness from flag-level git pickaxe data
            let (first_seen, last_seen, age_days, stale) = if has_git {
                calculate_staleness_from_flag_timestamps(&flag_timestamps, &key, expected_ttl_days)
            } else {
                (None, None, 0, false)
            };

            let references: Vec<FlagReferenceOutput> = refs
                .iter()
                .map(|r| FlagReferenceOutput {
                    file: r.file.clone(),
                    line: r.line,
                })
                .collect();

            flags.push(FeatureFlag {
                key,
                provider,
                references,
                first_seen,
                last_seen,
                age_days,
                stale,
                file_spread,
                priority: FlagPriority::default(),
            });
        }

        // Compute risk-based priority using per-file complexity.
        // Flags in high-complexity files are higher risk because conditional
        // branches there are more likely to cause bugs.
        let complexity_analyzer = crate::analyzers::complexity::Analyzer::new();
        let unique_flag_files: std::collections::HashSet<String> = flags
            .iter()
            .flat_map(|f| f.references.iter().map(|r| r.file.clone()))
            .collect();

        crate::analyzers::complexity::warn_over_size_limit(
            ctx.root,
            unique_flag_files.iter().map(Path::new),
        );
        let file_complexity: HashMap<String, u32> = unique_flag_files
            .iter()
            .filter_map(|rel_path| {
                let full_path = ctx.root.join(rel_path);
                complexity_analyzer
                    .analyze_file(&full_path)
                    .ok()
                    .map(|r| (rel_path.clone(), r.total_cyclomatic))
            })
            .collect();

        for flag in &mut flags {
            let max_complexity = flag
                .references
                .iter()
                .filter_map(|r| file_complexity.get(&r.file))
                .copied()
                .max()
                .unwrap_or(0);

            // Score: complexity drives the risk level.
            // Thresholds based on typical per-file cyclomatic complexity.
            let level = if max_complexity >= 50 {
                "Critical"
            } else if max_complexity >= 20 {
                "High"
            } else if max_complexity >= 10 {
                "Medium"
            } else {
                "Low"
            };

            flag.priority = FlagPriority {
                level: level.to_string(),
                score: max_complexity as f64,
                max_complexity,
            };
        }

        // Sort by priority score descending, then staleness. The key breaks a
        // tie, because the flags come from a map.
        flags.sort_by(|a, b| {
            b.priority
                .score
                .partial_cmp(&a.priority.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| match (a.stale, b.stale) {
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    _ => b.age_days.cmp(&a.age_days),
                })
                .then_with(|| a.key.cmp(&b.key))
        });

        let summary = calculate_summary(&flags);

        Ok(Analysis {
            generated_at: rfc3339(Timestamp::now()),
            flags,
            stale_count: summary.stale_flags,
            summary,
        })
    }
}

/// Whether a file can have a flag. A `.h` file is C or C++, and only its
/// content tells which one.
fn has_queries(queries: &ProviderQueries, language: Language, is_dot_h: bool) -> bool {
    queries.contains_key(&language)
        || is_dot_h
            && [Language::C, Language::Cpp]
                .iter()
                .any(|l| queries.contains_key(l))
}

/// Calculate summary statistics.
fn calculate_summary(flags: &[FeatureFlag]) -> AnalysisSummary {
    let mut by_provider: HashMap<String, usize> = HashMap::new();
    let mut stale_flags = 0;

    for flag in flags {
        *by_provider.entry(flag.provider.clone()).or_insert(0) += 1;
        if flag.stale {
            stale_flags += 1;
        }
    }

    AnalysisSummary {
        total_flags: flags.len(),
        stale_flags,
        by_provider,
    }
}

/// The largest length of the pattern of one `git log`. Linux limits one
/// argument to 128 KiB.
const MAX_PATTERN_BYTES: usize = 64 * 1024;

/// One file that one commit changed.
struct FileChange {
    time: i64,
    /// The path before and after the commit, as git writes it.
    old_path: String,
    new_path: String,
    /// The file before and after the commit.
    before: Option<Blob>,
    after: Option<Blob>,
}

/// The content of one file and the language of its path.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Blob {
    id: gix::ObjectId,
    language: Language,
    /// The path has the extension `.h`, thus the content gives the language.
    is_dot_h: bool,
}

/// The time of the first commit and of the last commit of `HEAD` that changed
/// the number of references of each flag.
///
/// A reference can change on a line without the text of its key, as when a
/// call on two lines gets a different method. Thus each commit that changed a
/// file that had the text, also with an earlier name of the file, is a
/// candidate. The queries of the providers read the file before and after the
/// commit, and they tell if a reference changed.
fn flag_timestamps(
    root: &Path,
    keys: &BTreeSet<&str>,
    queries: &ProviderQueries,
) -> HashMap<String, (Option<i64>, Option<i64>)> {
    let Ok(repository) = gix::discover(root) else {
        return HashMap::new();
    };
    let repository = repository.into_sync();
    let with_text: HashSet<String> = key_patterns(keys)
        .iter()
        .flat_map(|pattern| file_changes(root, Some(pattern), queries))
        .flat_map(|change| [change.old_path, change.new_path])
        .collect();
    if with_text.is_empty() {
        return HashMap::new();
    }
    let mut changes = file_changes(root, None, queries);
    let paths = with_other_names(with_text, &changes);
    changes.retain(|change| paths.contains(&change.old_path) || paths.contains(&change.new_path));
    // A blob without the text of a key has no reference, so omen does not
    // parse it. Without a pattern, omen parses each blob.
    let first_lines = keys.iter().filter_map(|key| key.lines().next());
    let text_of_a_key = regex::bytes::RegexBuilder::new(
        &first_lines.map(regex::escape).collect::<Vec<_>>().join("|"),
    )
    .size_limit(usize::MAX)
    .build()
    .ok();

    let blobs: HashSet<Blob> = changes
        .iter()
        .flat_map(|change| [change.before, change.after])
        .flatten()
        .collect();
    let counts: HashMap<Blob, BTreeMap<String, usize>> = blobs
        .into_par_iter()
        .filter_map(|blob| {
            let repository = repository.to_thread_local();
            let source = repository.find_object(blob.id).ok()?.detach().data;
            if text_of_a_key
                .as_ref()
                .is_some_and(|text| !text.is_match(&source))
            {
                return Some((blob, BTreeMap::new()));
            }
            let path = Path::new(if blob.is_dot_h { "a.h" } else { "" });
            let parsed = Parser::new().parse(&source, blob.language, path).ok()?;
            let mut count: BTreeMap<String, usize> = BTreeMap::new();
            for query in queries.get(&parsed.language).into_iter().flatten() {
                for (_, key) in query.flags(parsed.root_node(), &source) {
                    *count.entry(key).or_default() += 1;
                }
            }
            Some((blob, count))
        })
        .collect();

    let mut found: HashMap<String, (Option<i64>, Option<i64>)> = HashMap::new();
    let none = BTreeMap::new();
    for change in &changes {
        let count_of = |side: Option<Blob>| match side {
            None => Some(&none),
            Some(blob) => counts.get(&blob),
        };
        // A blob that the clone does not have tells nothing.
        let (Some(before), Some(after)) = (count_of(change.before), count_of(change.after)) else {
            continue;
        };
        for key in before.keys().chain(after.keys()) {
            let (old, new) = (before.get(key).copied(), after.get(key).copied());
            if old == new || !keys.contains(key.as_str()) {
                continue;
            }
            let (first, last) = found.entry(key.clone()).or_default();
            if new > old {
                *first = Some(first.map_or(change.time, |time| time.min(change.time)));
            }
            *last = Some(last.map_or(change.time, |time| time.max(change.time)));
        }
    }
    found
}

/// The extended regular expressions that match the text of any key.
fn key_patterns(keys: &BTreeSet<&str>) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();
    // Git matches one line, so the first line of a key stands for the key.
    for key in keys.iter().filter_map(|key| key.lines().next()) {
        let mut escaped = String::new();
        for character in key.chars() {
            if "\\.[]{}()*+?^$|".contains(character) {
                escaped.push('\\');
            }
            escaped.push(character);
        }
        match patterns.last_mut() {
            Some(pattern) if pattern.len() + escaped.len() < MAX_PATTERN_BYTES => {
                pattern.push('|');
                pattern.push_str(&escaped);
            }
            _ => patterns.push(escaped),
        }
    }
    patterns
}

/// The paths, and each other name of these files in the renames of `HEAD`.
fn with_other_names(mut paths: HashSet<String>, changes: &[FileChange]) -> HashSet<String> {
    let mut names: HashMap<&str, Vec<&str>> = HashMap::new();
    for change in changes {
        if change.old_path != change.new_path {
            let (old, new) = (change.old_path.as_str(), change.new_path.as_str());
            names.entry(old).or_default().push(new);
            names.entry(new).or_default().push(old);
        }
    }
    let mut pending: Vec<String> = paths.iter().cloned().collect();
    while let Some(path) = pending.pop() {
        for name in names.remove(path.as_str()).unwrap_or_default() {
            if paths.insert(name.to_string()) {
                pending.push(name.to_string());
            }
        }
    }
    paths
}

/// The changes of `HEAD` in the languages of the queries. With a pattern, only
/// the changes that add or remove a line with the pattern. A file that moved
/// keeps its earlier content as the content before the commit.
fn file_changes(root: &Path, pattern: Option<&str>, queries: &ProviderQueries) -> Vec<FileChange> {
    const COMMIT: char = '\u{1}';
    let mut command = std::process::Command::new("git");
    command
        .current_dir(root)
        .args(["-c", "log.showSignature=false", "-c", "log.follow=false"])
        .args(["log", "HEAD", "--format=%x01%at", "--raw", "--no-abbrev"])
        .args(["-M", "--text", "--no-ext-diff", "--no-textconv"])
        .args(pattern.map(|pattern| format!("-G{pattern}")))
        .arg("--");
    let languages: BTreeSet<&str> = queries
        .keys()
        .flat_map(|language| {
            let header = (*language == Language::Cpp).then_some("**/*.h");
            language.glob_patterns().iter().copied().chain(header)
        })
        .collect();
    command.args(
        languages
            .iter()
            .map(|glob| format!(":(top,glob,icase){glob}")),
    );
    let output = match command.output() {
        Ok(output) if output.status.success() => output.stdout,
        _ => return Vec::new(),
    };

    let mut changes = Vec::new();
    let mut time = 0;
    for line in String::from_utf8_lossy(&output).lines() {
        if let Some(text) = line.strip_prefix(COMMIT) {
            time = text.trim().parse().unwrap_or(0);
            continue;
        }
        // `:100644 100644 <before> <after> R090<TAB><old path><TAB><new path>`
        let Some((facts, paths)) = line
            .strip_prefix(':')
            .and_then(|line| line.split_once('\t'))
        else {
            continue;
        };
        let ids: Vec<&str> = facts.split(' ').skip(2).take(2).collect();
        let [before, after] = ids.as_slice() else {
            continue;
        };
        let (old_path, new_path) = paths.split_once('\t').unwrap_or((paths, paths));
        let blob = |id: &str, path: &str| {
            let id = gix::ObjectId::from_hex(id.as_bytes()).ok()?;
            // Git puts a path with special characters in quotation marks.
            let path = Path::new(path.trim_matches('"'));
            let language = Language::detect(path)?;
            (!id.is_null()).then_some(Blob {
                id,
                language,
                is_dot_h: is_dot_h(path),
            })
        };
        changes.push(FileChange {
            time,
            before: blob(before, old_path),
            after: blob(after, new_path),
            old_path: old_path.to_string(),
            new_path: new_path.to_string(),
        });
    }
    changes
}

/// Calculate staleness from the times of the commits that changed the flag.
fn calculate_staleness_from_flag_timestamps(
    timestamps: &HashMap<String, (Option<i64>, Option<i64>)>,
    key: &str,
    expected_ttl_days: u32,
) -> (Option<String>, Option<String>, u32, bool) {
    let (first_ts, last_ts) = timestamps.get(key).copied().unwrap_or((None, None));

    let first_seen = first_ts.and_then(|ts| Timestamp::from_second(ts).ok());
    let last_seen = last_ts.and_then(|ts| Timestamp::from_second(ts).ok());

    let age_days = first_seen
        .map(|fs| full_days(fs, Timestamp::now()).max(0) as u32)
        .unwrap_or(0);

    let stale = age_days > expected_ttl_days;

    (
        first_seen.map(rfc3339),
        last_seen.map(rfc3339),
        age_days,
        stale,
    )
}

/// Internal flag reference during collection.
struct FlagReference {
    file: String,
    line: u32,
    key: String,
    provider: String,
}

/// Feature flag analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub generated_at: String,
    pub flags: Vec<FeatureFlag>,
    pub stale_count: usize,
    pub summary: AnalysisSummary,
}

/// A detected feature flag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatureFlag {
    pub key: String,
    pub provider: String,
    pub references: Vec<FlagReferenceOutput>,
    pub first_seen: Option<String>,
    pub last_seen: Option<String>,
    pub age_days: u32,
    pub stale: bool,
    pub file_spread: usize,
    pub priority: FlagPriority,
}

/// Risk-based priority for a feature flag.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlagPriority {
    pub level: String,
    pub score: f64,
    /// Max cyclomatic complexity across files containing this flag.
    pub max_complexity: u32,
}

/// A reference to a flag in code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlagReferenceOutput {
    pub file: String,
    pub line: u32,
}

/// Summary statistics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    pub total_flags: usize,
    pub stale_flags: usize,
    pub by_provider: HashMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config as AppConfig;
    use crate::core::FileSet;

    /// Helper to create an AnalysisContext from a path for testing.
    fn create_test_context(path: &Path) -> (FileSet, AppConfig) {
        let config = AppConfig::default();
        let file_set = FileSet::from_path(path, &config).unwrap();
        (file_set, config)
    }

    #[test]
    fn the_dates_of_a_flag_keep_a_numeric_utc_offset() {
        let day = 86_400;
        let dates = HashMap::from([("flag".to_string(), (Some(0), Some(19_000 * day + 5)))]);
        let (first, last, age, stale) =
            calculate_staleness_from_flag_timestamps(&dates, "flag", 14);
        assert_eq!(first.as_deref(), Some("1970-01-01T00:00:00+00:00"));
        assert_eq!(last.as_deref(), Some("2022-01-08T00:00:05+00:00"));
        assert!(age > 19_000 && stale);
        assert_eq!(
            calculate_staleness_from_flag_timestamps(&dates, "other", 14),
            (None, None, 0, false)
        );
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.config.expected_ttl_days, 14);
        assert!(analyzer.config.providers.is_empty());
    }

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert_eq!(config.expected_ttl_days, 14);
        assert!(config.include_git);
        assert_eq!(config.file_spread_warning, 4);
    }

    #[test]
    fn test_analyzer_with_expected_ttl() {
        let analyzer = Analyzer::new().with_expected_ttl(30);
        assert_eq!(analyzer.config.expected_ttl_days, 30);
    }

    #[test]
    fn test_analyzer_with_providers() {
        let analyzer = Analyzer::new().with_providers(vec!["launchdarkly".to_string()]);
        assert_eq!(analyzer.config.providers.len(), 1);
        assert_eq!(analyzer.config.providers[0], "launchdarkly");
    }

    #[test]
    fn test_analyzer_trait_implementation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "flags");
        assert!(analyzer.description().contains("feature flags"));
    }

    #[test]
    fn test_builtin_providers_exist() {
        let providers = get_builtin_providers();
        assert!(!providers.is_empty());

        let names: Vec<&str> = providers.iter().map(|p| p.name).collect();
        assert!(names.contains(&"flipper"));
        assert!(names.contains(&"launchdarkly"));
        assert!(names.contains(&"split"));
        assert!(names.contains(&"unleash"));
        assert!(names.contains(&"env"));
    }

    #[test]
    fn test_flipper_symbol_detection() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, "Flipper[:my_feature]").unwrap();

        let analyzer = Analyzer::new();
        let providers = vec!["flipper".to_string()];
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        let result = analyzer
            .analyze_with_config(&ctx, 14, &providers, &[])
            .unwrap();

        assert_eq!(result.flags.len(), 1);
        assert_eq!(result.flags[0].key, "my_feature");
        assert_eq!(result.flags[0].provider, "flipper");
    }

    #[test]
    fn test_flipper_string_detection() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, r#"Flipper["my_feature"]"#).unwrap();

        let analyzer = Analyzer::new();
        let providers = vec!["flipper".to_string()];
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        let result = analyzer
            .analyze_with_config(&ctx, 14, &providers, &[])
            .unwrap();

        assert_eq!(result.flags.len(), 1);
        assert_eq!(result.flags[0].key, "my_feature");
    }

    #[test]
    fn test_flipper_enable_detection() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, "Flipper.enable(:test_flag)").unwrap();

        let analyzer = Analyzer::new();
        let providers = vec!["flipper".to_string()];
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        let result = analyzer
            .analyze_with_config(&ctx, 14, &providers, &[])
            .unwrap();

        assert_eq!(result.flags.len(), 1);
        assert_eq!(result.flags[0].key, "test_flag");
    }

    #[test]
    fn test_flipper_enabled_detection() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, "Flipper.enabled?(:check_flag)").unwrap();

        let analyzer = Analyzer::new();
        let providers = vec!["flipper".to_string()];
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        let result = analyzer
            .analyze_with_config(&ctx, 14, &providers, &[])
            .unwrap();

        assert_eq!(result.flags.len(), 1);
        assert_eq!(result.flags[0].key, "check_flag");
    }

    #[test]
    fn test_calculate_summary_empty() {
        let summary = calculate_summary(&[]);
        assert_eq!(summary.total_flags, 0);
        assert_eq!(summary.stale_flags, 0);
        assert!(summary.by_provider.is_empty());
    }

    #[test]
    fn test_calculate_summary_with_flags() {
        let flags = vec![
            FeatureFlag {
                key: "flag1".to_string(),
                provider: "launchdarkly".to_string(),
                references: vec![],
                first_seen: None,
                last_seen: None,
                age_days: 10,
                stale: false,
                file_spread: 1,
                priority: FlagPriority::default(),
            },
            FeatureFlag {
                key: "flag2".to_string(),
                provider: "launchdarkly".to_string(),
                references: vec![],
                first_seen: None,
                last_seen: None,
                age_days: 30,
                stale: true,
                file_spread: 2,
                priority: FlagPriority::default(),
            },
            FeatureFlag {
                key: "flag3".to_string(),
                provider: "flipper".to_string(),
                references: vec![],
                first_seen: None,
                last_seen: None,
                age_days: 5,
                stale: false,
                file_spread: 1,
                priority: FlagPriority::default(),
            },
        ];

        let summary = calculate_summary(&flags);
        assert_eq!(summary.total_flags, 3);
        assert_eq!(summary.stale_flags, 1);
        assert_eq!(summary.by_provider.get("launchdarkly"), Some(&2));
        assert_eq!(summary.by_provider.get("flipper"), Some(&1));
    }

    #[test]
    fn test_feature_flag_serialization() {
        let flag = FeatureFlag {
            key: "test-flag".to_string(),
            provider: "launchdarkly".to_string(),
            references: vec![FlagReferenceOutput {
                file: "src/main.rs".to_string(),
                line: 10,
            }],
            first_seen: Some("2024-01-01T00:00:00Z".to_string()),
            last_seen: Some("2024-01-15T00:00:00Z".to_string()),
            age_days: 15,
            stale: true,
            file_spread: 1,
            priority: FlagPriority {
                level: "High".to_string(),
                score: 25.0,
                max_complexity: 25,
            },
        };

        let json = serde_json::to_string(&flag).unwrap();
        assert!(json.contains("\"test-flag\""));
        assert!(json.contains("\"launchdarkly\""));
        assert!(json.contains("\"High\""));
        assert!(json.contains("\"stale\":true"));

        let parsed: FeatureFlag = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.key, "test-flag");
        assert!(parsed.stale);
    }

    #[test]
    fn test_flag_priority_levels() {
        // Verify the threshold logic directly
        let cases = vec![
            (5, "Low"),       // < 10
            (10, "Medium"),   // >= 10
            (19, "Medium"),   // < 20
            (20, "High"),     // >= 20
            (49, "High"),     // < 50
            (50, "Critical"), // >= 50
            (200, "Critical"),
        ];
        for (complexity, expected_level) in cases {
            let level = if complexity >= 50 {
                "Critical"
            } else if complexity >= 20 {
                "High"
            } else if complexity >= 10 {
                "Medium"
            } else {
                "Low"
            };
            assert_eq!(
                level, expected_level,
                "complexity {complexity} should be {expected_level}, got {level}"
            );
        }
    }

    #[test]
    fn test_analysis_serialization() {
        let analysis = Analysis {
            generated_at: "2024-01-01T00:00:00Z".to_string(),
            flags: vec![],
            stale_count: 0,
            summary: AnalysisSummary::default(),
        };

        let json = serde_json::to_string(&analysis).unwrap();
        assert!(json.contains("generated_at"));

        let parsed: Analysis = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.flags.len(), 0);
    }

    #[test]
    fn test_empty_providers_no_builtin_detection() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, "Flipper[:ld_flag]").unwrap();

        let analyzer = Analyzer::new();
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        // Empty providers means no built-in patterns run
        let result = analyzer.analyze_with_config(&ctx, 14, &[], &[]).unwrap();

        assert_eq!(result.flags.len(), 0);
    }

    #[test]
    fn test_explicit_provider_enabling() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");
        std::fs::write(&file_path, "Flipper[:flipper_flag]").unwrap();

        let analyzer = Analyzer::new();
        let providers = vec!["flipper".to_string()];
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));

        // With flipper explicitly enabled, it should find the flag
        let result = analyzer
            .analyze_with_config(&ctx, 14, &providers, &[])
            .unwrap();

        assert_eq!(result.flags.len(), 1);
        assert_eq!(result.flags[0].provider, "flipper");
    }

    #[test]
    fn test_custom_provider_with_treesitter_query() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rb");

        // Ruby code with custom feature flag pattern
        std::fs::write(
            &file_path,
            r#"
class FlagService
  def enabled?(flag_name)
    MyFeature.enabled?("custom_feature_x")
  end
end
"#,
        )
        .unwrap();

        let custom_provider = CustomProvider {
            name: "my_feature_system".to_string(),
            languages: vec!["ruby".to_string()],
            // Tree-sitter query to find MyFeature.enabled? calls
            query: r#"
                (call
                    receiver: (constant) @receiver
                    method: (identifier) @method
                    arguments: (argument_list
                        (string (string_content) @key)))
                (#eq? @receiver "MyFeature")
                (#eq? @method "enabled?")
            "#
            .to_string(),
        };

        let analyzer = Analyzer::new();
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));
        let result = analyzer
            .analyze_with_config(&ctx, 14, &[], &[custom_provider])
            .unwrap();

        // Should find the custom feature flag
        let custom_flags: Vec<_> = result
            .flags
            .iter()
            .filter(|f| f.provider == "my_feature_system")
            .collect();
        assert_eq!(custom_flags.len(), 1);
        assert_eq!(custom_flags[0].key, "custom_feature_x");
    }

    #[test]
    fn test_custom_provider_language_filtering() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();

        // Create a Python file
        let py_file = temp_dir.path().join("test.py");
        std::fs::write(&py_file, r#"flag = is_enabled("python_flag")"#).unwrap();

        // Create a Ruby file
        let rb_file = temp_dir.path().join("test.rb");
        std::fs::write(&rb_file, r#"flag = is_enabled("ruby_flag")"#).unwrap();

        // Custom provider that only applies to Ruby
        let custom_provider = CustomProvider {
            name: "ruby_only".to_string(),
            languages: vec!["ruby".to_string()],
            query:
                r#"(call method: (identifier) @method arguments: (argument_list (string) @key))"#
                    .to_string(),
        };

        let analyzer = Analyzer::new();
        let (file_set, config) = create_test_context(temp_dir.path());
        let ctx = AnalysisContext::new(&file_set, &config, Some(temp_dir.path()));
        let result = analyzer
            .analyze_with_config(&ctx, 14, &[], &[custom_provider])
            .unwrap();

        // Should only find flags from Ruby files for this provider
        let ruby_only_flags: Vec<_> = result
            .flags
            .iter()
            .filter(|f| f.provider == "ruby_only")
            .collect();

        // The custom provider should only match the Ruby file
        for flag in &ruby_only_flags {
            assert!(
                flag.references.iter().all(|r| r.file.ends_with(".rb")),
                "Expected only Ruby files, got: {:?}",
                flag.references
            );
        }
    }

    fn custom(languages: &[&str], query: &str) -> CustomProvider {
        CustomProvider {
            name: "own".to_string(),
            languages: languages.iter().map(|name| name.to_string()).collect(),
            query: query.to_string(),
        }
    }

    /// The files of `path` and the keys of the flags, in the order of the report.
    fn keys_with(
        path: &Path,
        providers: &[&str],
        custom_providers: &[CustomProvider],
    ) -> Result<Vec<String>> {
        let providers: Vec<String> = providers.iter().map(|name| name.to_string()).collect();
        let (file_set, config) = create_test_context(path);
        let ctx = AnalysisContext::new(&file_set, &config, Some(path));
        let analysis =
            Analyzer::new().analyze_with_config(&ctx, 14, &providers, custom_providers)?;
        Ok(analysis.flags.into_iter().map(|flag| flag.key).collect())
    }

    const RUBY_CALL: &str =
        "(call receiver: (constant) arguments: (argument_list (simple_symbol) @flag_key))";

    #[test]
    fn test_custom_provider_accepts_each_name_of_a_language() {
        let directory = tempfile::TempDir::new().unwrap();
        std::fs::write(directory.path().join("a.rb"), "Feature.on?(:one)\n").unwrap();
        std::fs::write(directory.path().join("a.ts"), "feature('two');\n").unwrap();
        for languages in [&["ruby"][..], &["rb"], &["Ruby", "rb"], &[]] {
            let found = keys_with(directory.path(), &[], &[custom(languages, RUBY_CALL)]).unwrap();
            assert_eq!(found, ["one"], "{languages:?}");
        }
        let query = "(call_expression arguments: (arguments (string (string_fragment) @key)))";
        for name in ["typescript", "ts"] {
            let found = keys_with(directory.path(), &[], &[custom(&[name], query)]).unwrap();
            assert_eq!(found, ["two"], "{name}");
        }
    }

    #[test]
    fn test_each_language_name_is_a_language_of_the_empty_list() {
        for name in [
            "go",
            "rust",
            "python",
            "typescript",
            "javascript",
            "tsx",
            "jsx",
            "java",
            "c",
            "cpp",
            "csharp",
            "ruby",
            "php",
            "bash",
        ] {
            let language = parse_language_name(name).unwrap();
            assert!(LANGUAGES.contains(&language), "{name}");
        }
    }

    #[test]
    fn test_incorrect_provider_is_an_error() {
        let directory = tempfile::TempDir::new().unwrap();
        std::fs::write(directory.path().join("a.rb"), "Feature.on?(:one)\n").unwrap();
        let cases: &[(&[&str], Option<CustomProvider>, &str)] = &[
            (&["generic"], None, "\"generic\" does not exist"),
            (
                &["flipper", "lauchdarkly"],
                None,
                "\"lauchdarkly\" does not exist",
            ),
            (
                &[],
                Some(custom(&["rubby"], RUBY_CALL)),
                "\"rubby\" does not exist",
            ),
            (
                &[],
                Some(custom(&["ruby"], "((((")),
                "does not compile for Ruby",
            ),
            (
                &[],
                Some(custom(&["go", "python"], RUBY_CALL)),
                "does not compile for Go",
            ),
            (
                &[],
                Some(custom(&[], "(nonsense @key)")),
                "does not compile for",
            ),
            (
                &[],
                Some(custom(&["ruby"], "(call) @flagkey")),
                "no capture @key",
            ),
            (
                &[],
                Some(custom(&["go", "ruby"], "(call) @flagkey")),
                "no capture @key",
            ),
            (&[], Some(custom(&[], "(call) @flagkey")), "no capture @key"),
        ];
        for (providers, custom, expected) in cases {
            let error = keys_with(directory.path(), providers, custom.as_slice())
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("Configuration error"), "{error}");
            assert!(error.contains(expected), "{error}");
        }
        // The name of a custom provider is a provider.
        let own = custom(&["ruby"], RUBY_CALL);
        assert_eq!(
            keys_with(directory.path(), &["own"], &[own]).unwrap(),
            ["one"]
        );
    }

    /// The example of omen 5.1.0 had this list of languages, and the grammar of
    /// Python has no `constant`.
    #[test]
    fn test_a_listed_language_that_does_not_accept_the_query_gives_a_warning() {
        let directory = tempfile::TempDir::new().unwrap();
        std::fs::write(directory.path().join("a.rb"), "Feature.on?(:one)\n").unwrap();
        std::fs::write(directory.path().join("a.py"), "x = 1\n").unwrap();
        for (languages, refused) in [
            (&["ruby", "python"][..], &["Python"][..]),
            (&["go", "ruby", "python"][..], &["Go", "Python"][..]),
            (&["ruby"][..], &[][..]),
            // Without a list, a language is not a request of the user.
            (&[][..], &[][..]),
        ] {
            let own = [custom(languages, RUBY_CALL)];
            assert_eq!(keys_with(directory.path(), &[], &own).unwrap(), ["one"]);
            let warnings = check_providers(&[], &own).unwrap();
            assert_eq!(warnings.len(), refused.len(), "{warnings:?}");
            for (warning, language) in warnings.iter().zip(refused) {
                for part in ["\"own\"", &format!("does not compile for {language}: ")] {
                    assert!(warning.contains(part), "{warning}");
                }
            }
        }
    }

    #[test]
    fn test_equal_flags_are_in_the_order_of_the_key() {
        let directory = tempfile::TempDir::new().unwrap();
        let names = [
            "delta", "beta", "zulu", "alpha", "gamma", "echo", "kilo", "lima",
        ];
        let code: String = names
            .iter()
            .map(|name| format!("Flipper.enabled?(:{name})\n"))
            .collect();
        std::fs::write(directory.path().join("a.rb"), code).unwrap();
        let mut sorted = names;
        sorted.sort_unstable();
        assert_eq!(
            keys_with(directory.path(), &["flipper"], &[]).unwrap(),
            sorted
        );
    }

    fn git(directory: &Path, arguments: &[&str], date: &str) {
        let output = std::process::Command::new("git")
            .current_dir(directory)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(arguments)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    /// The commit that adds the text of a key is not the introduction of the
    /// flag. Only a reference in the history of `HEAD` is.
    #[test]
    fn test_first_seen_is_the_first_commit_with_a_reference() {
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path();
        let write = |name: &str, text: &str| std::fs::write(path.join(name), text).unwrap();
        let commit = |date: &str| {
            git(path, &["add", "-A"], date);
            git(path, &["commit", "-q", "-m", "change"], date);
        };
        git(path, &["init", "-q", "-b", "main"], "2020-01-01T00:00:00Z");
        write("README.md", "Welcome to the beta of search_v2_old\n");
        write("a.rb", "# the beta of (new)\nputs 'beta'\n");
        commit("2020-01-01T00:00:00Z");
        // A branch that is not merged is not in the history of `HEAD`.
        git(
            path,
            &["checkout", "-q", "-b", "other"],
            "2020-01-01T00:00:00Z",
        );
        write("other.rb", "Flipper.enabled?(:beta)\n");
        commit("2020-06-01T00:00:00Z");
        git(path, &["checkout", "-q", "main"], "2020-06-01T00:00:00Z");
        // The text moves from a comment into a reference in one commit.
        write("a.rb", "Flipper.enabled?(:beta)\nputs 'beta'\n");
        write("b.rb", "Flipper.enabled?('a.b (new)')\n");
        commit("2021-01-01T00:00:00Z");
        // A file that moves keeps the date, and one more reference is a change.
        std::fs::rename(path.join("a.rb"), path.join("c.rb")).unwrap();
        commit("2022-01-01T00:00:00Z");
        write(
            "c.rb",
            "Flipper.enabled?(:beta)\nputs 'beta'\nFlipper.enable(:beta)\n",
        );
        commit("2023-01-01T00:00:00Z");
        write(
            "c.rb",
            "# beta\nFlipper.enabled?(:beta)\nputs 'beta'\nFlipper.enable(:beta)\n",
        );
        commit("2024-01-01T00:00:00Z");

        let (file_set, config) = create_test_context(path);
        let ctx = AnalysisContext::new(&file_set, &config, Some(path));
        let analysis = Analyzer::new()
            .analyze_with_config(&ctx, 14, &["flipper".to_string()], &[])
            .unwrap();
        let dates: Vec<(&str, &str, &str)> = analysis
            .flags
            .iter()
            .map(|flag| {
                (
                    flag.key.as_str(),
                    &flag.first_seen.as_deref().unwrap()[..10],
                    &flag.last_seen.as_deref().unwrap()[..10],
                )
            })
            .collect();
        assert_eq!(
            dates,
            [
                ("a.b (new)", "2021-01-01", "2021-01-01"),
                ("beta", "2021-01-01", "2023-01-01"),
            ]
        );
    }

    /// The date of a commit, and the files that it changes with their content.
    /// A file without content is removed.
    type Step<'a> = (&'a str, &'a [(&'a str, Option<&'a str>)]);

    /// Makes one commit for each step. Gives `first_seen` and
    /// `last_seen` of the only flag.
    fn dates_after(steps: &[Step<'_>]) -> (Option<String>, Option<String>) {
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path();
        git(path, &["init", "-q", "-b", "main"], "2019-01-01T00:00:00Z");
        for (date, files) in steps {
            for (name, content) in *files {
                match content {
                    Some(content) => std::fs::write(path.join(name), content).unwrap(),
                    None => std::fs::remove_file(path.join(name)).unwrap(),
                }
            }
            let date = format!("{date}T00:00:00Z");
            git(path, &["add", "-A"], &date);
            git(path, &["commit", "-q", "-m", "change"], &date);
        }
        let (file_set, config) = create_test_context(path);
        let ctx = AnalysisContext::new(&file_set, &config, Some(path));
        let analysis = Analyzer::new()
            .analyze_with_config(&ctx, 14, &["flipper".to_string()], &[])
            .unwrap();
        assert_eq!(analysis.flags.len(), 1);
        let day = |date: &Option<String>| date.as_ref().map(|date| date[..10].to_string());
        let flag = &analysis.flags[0];
        assert_eq!(flag.stale, flag.first_seen.is_some());
        (day(&flag.first_seen), day(&flag.last_seen))
    }

    /// A commit can add or remove a reference on a line without the key.
    #[test]
    fn test_the_dates_do_not_need_a_change_of_the_line_of_the_key() {
        let old = "class A\n  Old.on?(\n    :beta)\nend\n";
        let new = "class A\n  Flipper.enabled?(\n    :beta)\nend\n";
        let more = format!("{new}Flipper.enabled?(:beta)\n");
        let less = format!("{old}Flipper.enabled?(:beta)\n");
        let day = |day: &str| Some(day.to_string());

        let only_the_method = [
            ("2020-01-01", &[("a.rb", Some(old))][..]),
            ("2021-01-01", &[("a.rb", Some(new))][..]),
        ];
        assert_eq!(
            dates_after(&only_the_method),
            (day("2021-01-01"), day("2021-01-01"))
        );
        // A later reference on one line does not move the first date.
        let later = [
            only_the_method[0],
            only_the_method[1],
            ("2022-01-01", &[("a.rb", Some(more.as_str()))][..]),
        ];
        assert_eq!(dates_after(&later), (day("2021-01-01"), day("2022-01-01")));
        // The last commit removes one reference and keeps the line of the key.
        let removed = [
            only_the_method[0],
            ("2021-01-01", &[("a.rb", Some(more.as_str()))][..]),
            ("2023-01-01", &[("a.rb", Some(less.as_str()))][..]),
        ];
        assert_eq!(
            dates_after(&removed),
            (day("2021-01-01"), day("2023-01-01"))
        );
        // A file that moved two times has the text only from its first name.
        let moved = [
            only_the_method[0],
            ("2020-02-01", &[("a.rb", None), ("b.rb", Some(old))][..]),
            ("2020-03-01", &[("b.rb", None), ("c.rb", Some(old))][..]),
            ("2021-05-01", &[("c.rb", Some(new))][..]),
            ("2021-06-01", &[("other.rb", Some("puts 1\n"))][..]),
        ];
        assert_eq!(dates_after(&moved), (day("2021-05-01"), day("2021-05-01")));
    }

    /// The content of a `.h` file gives its language, now and in the history.
    #[test]
    fn test_a_cpp_header_with_the_extension_h_has_the_flags_of_cpp() {
        let query = "(call_expression function: (qualified_identifier) \
                     arguments: (argument_list (string_literal (string_content) @key)))";
        let cpp = "namespace a {\nclass B {\n  bool on() { return Flags::on(\"beta\"); }\n};\n}\n";
        let c = "int on(const char *name);\nstatic int a(void) { return on(\"beta\"); }\n";
        let directory = tempfile::TempDir::new().unwrap();
        let path = directory.path();
        git(path, &["init", "-q", "-b", "main"], "2020-01-01T00:00:00Z");
        for (date, text) in [("2020-01-01T00:00:00Z", c), ("2021-01-01T00:00:00Z", cpp)] {
            std::fs::write(path.join("a.h"), text).unwrap();
            git(path, &["add", "-A"], date);
            git(path, &["commit", "-q", "-m", "change"], date);
        }
        let (file_set, config) = create_test_context(path);
        let ctx = AnalysisContext::new(&file_set, &config, Some(path));
        for languages in [&["cpp"][..], &["c", "cpp"]] {
            let analysis = Analyzer::new()
                .analyze_with_config(&ctx, 14, &[], &[custom(languages, query)])
                .unwrap();
            let [flag] = analysis.flags.as_slice() else {
                panic!("{languages:?}: {:?}", analysis.flags);
            };
            assert_eq!(flag.key, "beta");
            assert_eq!(&flag.first_seen.as_deref().unwrap()[..10], "2021-01-01");
        }
    }

    #[test]
    fn test_key_patterns_are_short_enough_for_one_argument() {
        let keys: Vec<String> = (0..5_000)
            .map(|n| format!("flag.{n:05}.{}", "x".repeat(30)))
            .collect();
        let keys: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
        let patterns = key_patterns(&keys);
        assert!(patterns.len() > 1);
        assert!(patterns
            .iter()
            .all(|pattern| pattern.len() <= MAX_PATTERN_BYTES));
        let alternatives: usize = patterns.iter().map(|p| p.split('|').count()).sum();
        assert_eq!(alternatives, 5_000);
        assert!(patterns[0].starts_with("flag\\.00000\\."));
    }
}
