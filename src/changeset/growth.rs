//! The complexity of the functions of a change, and the functions that the
//! change puts above a limit.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::build::{is_callable, Side};
use super::model::{ChangeState, Complexity, FindingKind, NewFinding, SymbolChange};
use super::moves::{pair, Unit};
use crate::analyzers::complexity::{self, FunctionResult};
use crate::config::{ComplexityConfig, Config};
use crate::core::{AnalysisContext, Analyzer as _, Result};
use crate::index::model::{Symbol, SymbolKind};

/// The complexity of each function of the files of one side.
pub(super) struct ComplexityMap {
    files: BTreeMap<String, Functions>,
    /// The files that are too large for the measure.
    pub over_size_limit: Vec<String>,
}

struct Functions {
    list: Vec<FunctionResult>,
    /// The positions of the functions that start on a line, in source order.
    by_line: HashMap<u32, Vec<usize>>,
}

impl Functions {
    fn new(list: Vec<FunctionResult>) -> Self {
        let mut by_line: HashMap<u32, Vec<usize>> = HashMap::new();
        for (position, function) in list.iter().enumerate() {
            by_line
                .entry(function.start_line)
                .or_default()
                .push(position);
        }
        Self { list, by_line }
    }

    /// The position of the function that has the symbol: the function with the
    /// same start line, or else the tightest function that has the name of the
    /// symbol and overlaps the range of the symbol. Of more than one function
    /// on the line, the one with the name of the symbol is first.
    fn of_symbol(&self, symbol: &Symbol) -> Option<usize> {
        let line = symbol.range.start_line;
        let end = symbol.range.end_line;
        if let Some(positions) = self.by_line.get(&line) {
            return positions
                .iter()
                .find(|position| self.list[**position].name == symbol.name)
                .or_else(|| positions.first())
                .copied();
        }
        self.list
            .iter()
            .enumerate()
            .filter(|(_, function)| {
                function.start_line <= end
                    && function.end_line >= line
                    && (function.name == symbol.name || function.name.ends_with(&symbol.name))
            })
            .min_by_key(|(_, function)| {
                (function.end_line - function.start_line, function.start_line)
            })
            .map(|(position, _)| position)
    }
}

impl ComplexityMap {
    pub fn of(side: &Side, paths: &BTreeSet<String>, config: &Config) -> Result<Self> {
        let files = side.subset(paths);
        let context = AnalysisContext::new(&files, config, None)
            .with_content_source(Arc::new(side.source.clone()));
        let analysis = complexity::Analyzer::default().analyze(&context)?;
        Ok(Self {
            files: analysis
                .files
                .into_iter()
                .map(|file| (file.file.replace('\\', "/"), Functions::new(file.functions)))
                .collect(),
            over_size_limit: analysis.summary.skipped_files,
        })
    }

    pub fn max_cyclomatic(&self, file: &str) -> Option<u32> {
        self.files
            .get(file)?
            .list
            .iter()
            .map(|function| function.metrics.cyclomatic)
            .max()
    }

    pub fn of_symbol(&self, file: &str, symbol: &Symbol) -> Option<Complexity> {
        let functions = self.files.get(file)?;
        let position = functions.of_symbol(symbol)?;
        Some(complexity_of(&functions.list[position]))
    }

    /// The functions that the index has no symbol for, for example a callback
    /// without a name, an accessor of a C# property, or an operator.
    fn without_symbol(&self, side: &Side) -> Vec<(&str, &FunctionResult)> {
        let mut with_symbol: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
        for file in &side.index.files {
            let Some((path, functions)) = self.files.get_key_value(&file.file) else {
                continue;
            };
            let known = with_symbol.entry(path).or_default();
            for symbol in &file.symbols {
                if is_callable(symbol.kind) && symbol.kind != SymbolKind::Macro {
                    known.extend(functions.of_symbol(symbol));
                }
            }
        }
        self.files
            .iter()
            .flat_map(|(file, functions)| {
                let known = with_symbol.get(file.as_str());
                functions
                    .list
                    .iter()
                    .enumerate()
                    .filter(move |(position, _)| !known.is_some_and(|set| set.contains(position)))
                    .map(move |(_, function)| (file.as_str(), function))
            })
            .collect()
    }
}

fn complexity_of(function: &FunctionResult) -> Complexity {
    Complexity {
        cyclomatic: function.metrics.cyclomatic,
        cognitive: function.metrics.cognitive,
    }
}

/// The text for a function that is above a limit and that is new, or whose
/// value above the limit also grew. `None` for each other function.
fn growth(
    name: &str,
    before: Option<Complexity>,
    after: Complexity,
    limits: &ComplexityConfig,
) -> Option<String> {
    let measures = [
        (
            "cyclomatic",
            before.map(|value| value.cyclomatic),
            after.cyclomatic,
            limits.cyclomatic_max,
        ),
        (
            "cognitive",
            before.map(|value| value.cognitive),
            after.cognitive,
            limits.cognitive_max,
        ),
    ];
    let parts: Vec<String> = measures
        .into_iter()
        .filter(|(_, before, after, limit)| {
            after > limit && before.is_none_or(|before| *after > before)
        })
        .map(|(measure, before, after, limit)| match before {
            Some(before) => format!("{measure} {before} -> {after} (limit {limit})"),
            None => format!("{measure} {after} (limit {limit})"),
        })
        .collect();
    (!parts.is_empty()).then(|| format!("{name}: {}", parts.join(", ")))
}

fn is_above(value: Complexity, limits: &ComplexityConfig) -> bool {
    value.cyclomatic > limits.cyclomatic_max || value.cognitive > limits.cognitive_max
}

/// The functions above a limit that the change adds, and the functions above a
/// limit whose value the change makes larger. A function that moved or that has
/// a new name has its value at the base. The function writes a note for a
/// function whose value at the base is not known.
pub(super) fn complex_functions(
    base: (&Side, &ComplexityMap),
    head: (&Side, &ComplexityMap),
    symbols: &[SymbolChange],
    renames: &BTreeMap<String, String>,
    limits: &ComplexityConfig,
    notes: &mut Vec<String>,
) -> Vec<NewFinding> {
    let mut findings = Vec::new();
    let mut unknown: Vec<&str> = Vec::new();
    let removed: HashMap<&str, Option<Complexity>> = symbols
        .iter()
        .filter(|symbol| symbol.state == ChangeState::Removed)
        .map(|symbol| (symbol.key.as_str(), symbol.complexity_before))
        .collect();
    for symbol in symbols {
        let Some(after) = symbol
            .complexity_after
            .filter(|value| is_above(*value, limits))
        else {
            continue;
        };
        let before = match &symbol.moved_from {
            Some(key) => removed.get(key.as_str()).copied().flatten(),
            None => symbol.complexity_before,
        };
        let is_new = symbol.moved_from.is_none() && symbol.state == ChangeState::Added;
        if before.is_none() && !is_new {
            unknown.push(&symbol.key);
            continue;
        }
        let detail = growth(&symbol.name, before, after, limits);
        findings.extend(detail.map(|detail| NewFinding {
            kind: FindingKind::Complexity,
            category: "complexity".into(),
            severity: String::new(),
            file: symbol.file.clone(),
            line: symbol.line,
            detail,
        }));
    }
    if !unknown.is_empty() {
        notes.push(format!(
            "Omen does not know the complexity at the base of {} function(s) above a limit, thus the new findings do not have them: {}.",
            unknown.len(),
            unknown.join(", ")
        ));
    }

    let old = base.1.without_symbol(base.0);
    let new = head.1.without_symbol(head.0);
    let old_units = units(base.0, &old, renames);
    let new_units = units(head.0, &new, &BTreeMap::new());
    for ((file, function), partner) in new.iter().zip(partners(&old_units, &new_units)) {
        let before = partner.map(|index: usize| complexity_of(old[index].1));
        let detail = growth(&function.name, before, complexity_of(function), limits);
        findings.extend(detail.map(|detail| NewFinding {
            kind: FindingKind::Complexity,
            category: "complexity".into(),
            severity: String::new(),
            file: file.to_string(),
            line: function.start_line,
            detail,
        }));
    }
    findings
}

/// The name of a function without a name has its place, which is not a part of
/// its identity.
fn name_of(function: &FunctionResult) -> &str {
    if function.name.starts_with("<anonymous>") {
        ""
    } else {
        &function.name
    }
}

fn units(
    side: &Side,
    functions: &[(&str, &FunctionResult)],
    renames: &BTreeMap<String, String>,
) -> Vec<Unit> {
    let mut lines_of: HashMap<&str, Vec<String>> = HashMap::new();
    functions
        .iter()
        .map(|(file, function)| {
            let lines = lines_of.entry(file).or_insert_with(|| {
                let content = side.content(file).unwrap_or_default();
                String::from_utf8_lossy(&content)
                    .split('\n')
                    .map(str::to_string)
                    .collect()
            });
            let start = (function.start_line as usize - 1).min(lines.len());
            let end = (function.end_line as usize).clamp(start, lines.len());
            let path = renames.get(*file).map_or(*file, String::as_str);
            Unit::new(path, name_of(function), &lines[start..end].join("\n"))
        })
        .collect()
}

/// The partner of each function at the base. A name that one function of the
/// file has on each side identifies the function. The text identifies each
/// other function.
fn partners(old: &[Unit], new: &[Unit]) -> Vec<Option<usize>> {
    let by_name = |units: &[Unit]| {
        let mut positions: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
        for (position, unit) in units.iter().enumerate() {
            if !unit.name.is_empty() {
                positions
                    .entry((unit.file.clone(), unit.name.clone()))
                    .or_default()
                    .push(position);
            }
        }
        positions
    };
    let old_names = by_name(old);
    let mut result = vec![None; new.len()];
    for (name, positions) in by_name(new) {
        if let ([position], Some([partner])) = (
            positions.as_slice(),
            old_names.get(&name).map(Vec::as_slice),
        ) {
            result[*position] = Some(*partner);
        }
    }
    let taken: BTreeSet<usize> = result.iter().flatten().copied().collect();
    let old_rest: Vec<usize> = (0..old.len()).filter(|i| !taken.contains(i)).collect();
    let new_rest: Vec<usize> = (0..new.len()).filter(|i| result[*i].is_none()).collect();
    let select = |units: &[Unit], positions: &[usize]| -> Vec<Unit> {
        positions.iter().map(|i| units[*i].clone()).collect()
    };
    let pairs = pair(&select(old, &old_rest), &select(new, &new_rest));
    for (position, partner) in new_rest.into_iter().zip(pairs) {
        result[position] = partner.map(|index| old_rest[index]);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(cyclomatic: u32, cognitive: u32) -> Complexity {
        Complexity {
            cyclomatic,
            cognitive,
        }
    }

    #[test]
    fn test_growth_names_only_the_measures_above_a_limit_that_grew() {
        let limits = ComplexityConfig {
            cyclomatic_max: 20,
            cognitive_max: 30,
            ..ComplexityConfig::default()
        };
        let growth = |before, after| growth("run", before, after, &limits);
        assert_eq!(growth(None, value(20, 30)), None);
        assert_eq!(
            growth(None, value(21, 31)).as_deref(),
            Some("run: cyclomatic 21 (limit 20), cognitive 31 (limit 30)")
        );
        assert_eq!(growth(Some(value(25, 40)), value(25, 39)), None);
        assert_eq!(
            growth(Some(value(25, 40)), value(24, 41)).as_deref(),
            Some("run: cognitive 40 -> 41 (limit 30)")
        );
        assert_eq!(
            growth(Some(value(2, 2)), value(21, 5)).as_deref(),
            Some("run: cyclomatic 2 -> 21 (limit 20)")
        );
    }

    #[test]
    fn test_a_name_that_is_unique_identifies_the_function() {
        let old = [
            Unit::new("a.cs", "P.get", "one\ntwo"),
            Unit::new("a.cs", "", "(x) =>\nif a\nif b"),
        ];
        let new = [
            Unit::new("a.cs", "", "(x) =>\nif a\nif b\nif c"),
            Unit::new("a.cs", "P.get", "three\nfour"),
            Unit::new("a.cs", "Q.get", "five"),
        ];
        assert_eq!(partners(&old, &new), [Some(1), Some(0), None]);
    }
}
