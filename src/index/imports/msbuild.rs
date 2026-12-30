//! The global usings that a C# project declares in MSBuild files.
//!
//! The .NET SDK makes a `global using` directive from each `Using` item. The
//! items are in the `.csproj` file and in the nearest `Directory.Build.props`
//! file in the directory of the project or above it, and MSBuild reads the
//! `Directory.Build.props` file first.
//!
//! The index does not evaluate MSBuild. It does not read an item with a
//! `Condition` on the item or on its group, a value with a property, a
//! different item, or a wildcard, an item in `Choose` or in `Target`, and the
//! files that an `Import` or an SDK adds.

use std::collections::{BTreeMap, HashSet};

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// The path of a `Using` item in a project file.
const ITEM_PATH: [&str; 2] = ["Project", "ItemGroup"];

/// One operation on the list of the global usings.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    Include(Vec<String>),
    Remove(Vec<String>),
}

/// The `Using` items of the project files of a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectUsings {
    /// The operations of each `.csproj` file, by the directory of the file.
    projects: BTreeMap<String, Vec<Vec<Operation>>>,
    /// The operations of each `Directory.Build.props` file, by its directory.
    properties: BTreeMap<String, Vec<Operation>>,
}

pub fn is_csharp_project(file_name: &str) -> bool {
    let extension = file_name.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("csproj"))
}

pub fn is_build_properties(file_name: &str) -> bool {
    file_name == "Directory.Build.props"
}

impl ProjectUsings {
    pub fn add_project(&mut self, directory: &str, text: &str) {
        let projects = self.projects.entry(directory.to_string()).or_default();
        projects.push(operations(text));
    }

    pub fn add_properties(&mut self, directory: &str, text: &str) {
        let found = operations(text);
        self.properties.insert(directory.to_string(), found);
    }

    /// The namespaces of the global usings of the projects in `directory`, in
    /// the order of the files, each one time.
    pub fn of_project(&self, directory: &str) -> Vec<&str> {
        let mut here = directory;
        let inherited = loop {
            if let Some(found) = self.properties.get(here) {
                break found.as_slice();
            }
            if here.is_empty() {
                break &[];
            }
            here = super::directory(here);
        };
        let mut all: Vec<&str> = Vec::new();
        let mut seen = HashSet::new();
        for project in self.projects.get(directory).into_iter().flatten() {
            let mut namespaces: Vec<&str> = Vec::new();
            for operation in inherited.iter().chain(project) {
                match operation {
                    Operation::Include(values) => {
                        namespaces.extend(values.iter().map(String::as_str));
                    }
                    Operation::Remove(values) => namespaces.retain(|namespace| {
                        !values
                            .iter()
                            .any(|value| value.eq_ignore_ascii_case(namespace))
                    }),
                }
            }
            namespaces.retain(|namespace| seen.insert(*namespace));
            all.extend(namespaces);
        }
        all
    }
}

/// The values of an item list that name a namespace.
fn values(text: &str) -> Vec<String> {
    text.split(';')
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.contains(['$', '@', '%', '*', '?']))
        .map(str::to_string)
        .collect()
}

/// The `Using` item that the reader is in.
#[derive(Default)]
struct Item {
    include: String,
    exclude: String,
    remove: String,
    is_static: bool,
    has_alias: bool,
}

impl Item {
    /// Reads the metadata `name`, in an attribute or in a child element.
    fn set_metadata(&mut self, name: &str, value: &str) {
        let value = value.trim();
        if name.eq_ignore_ascii_case("Static") {
            self.is_static = value.eq_ignore_ascii_case("true");
        } else if name.eq_ignore_ascii_case("Alias") {
            self.has_alias = !value.is_empty();
        }
    }

    fn operation(&self) -> Option<Operation> {
        let removed = values(&self.remove);
        if !removed.is_empty() {
            return Some(Operation::Remove(removed));
        }
        // An alias and a static using do not give the types of a namespace.
        if self.is_static || self.has_alias {
            return None;
        }
        let excluded = values(&self.exclude);
        let mut included = values(&self.include);
        included.retain(|value| {
            !excluded
                .iter()
                .any(|other| other.eq_ignore_ascii_case(value))
        });
        (!included.is_empty()).then_some(Operation::Include(included))
    }
}

/// The attributes of an element. `None` when an attribute is not valid XML.
fn attributes(element: &BytesStart<'_>) -> Option<Vec<(String, String)>> {
    element
        .attributes()
        .map(|attribute| {
            let attribute = attribute.ok()?;
            let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;
            let name = attribute.key.as_ref().to_string();
            Some((name, value.into_owned()))
        })
        .collect()
}

/// The `Using` operations of a project file, in the order of the file. A file
/// that is not valid XML gives none.
fn operations(text: &str) -> Vec<Operation> {
    read_operations(text.trim_start_matches('\u{feff}')).unwrap_or_default()
}

fn read_operations(text: &str) -> Option<Vec<Operation>> {
    let mut reader = Reader::from_str(text);
    let mut found = Vec::new();
    // The names of the open elements. A group with a condition has an empty
    // name, so that no item of it has the path of an item.
    let mut open: Vec<String> = Vec::new();
    let mut item: Option<Item> = None;
    let mut value = String::new();
    loop {
        let event = reader.read_event().ok()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name().as_ref().to_string();
                let attributes = attributes(&element)?;
                let is_conditional = attributes.iter().any(|(key, _)| key == "Condition");
                let is_item = open == ITEM_PATH && name.eq_ignore_ascii_case("Using");
                if is_item && !is_conditional {
                    let mut read = Item::default();
                    for (key, value) in attributes {
                        match key.as_str() {
                            "Include" => read.include = value,
                            "Exclude" => read.exclude = value,
                            "Remove" => read.remove = value,
                            _ => read.set_metadata(&key, &value),
                        }
                    }
                    item = Some(read);
                }
                value.clear();
                if is_empty {
                    if is_item {
                        found.extend(item.take().and_then(|item| item.operation()));
                    }
                } else {
                    let is_group = open.len() < ITEM_PATH.len();
                    open.push(match is_group && is_conditional {
                        true => String::new(),
                        false => name,
                    });
                }
            }
            Event::End(_) => {
                let name = open.pop()?;
                if open.len() == ITEM_PATH.len() {
                    found.extend(item.take().and_then(|item| item.operation()));
                } else if open.len() == ITEM_PATH.len() + 1 {
                    if let Some(item) = &mut item {
                        item.set_metadata(&name, &value);
                    }
                }
                value.clear();
            }
            Event::Text(text) => value.push_str(&text.xml10_content()),
            Event::CData(text) => value.push_str(&text.xml10_content()),
            Event::GeneralRef(_) => value.push('&'),
            Event::Eof => return open.is_empty().then_some(found),
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usings(properties: &[(&str, &str)], project: &str) -> Vec<String> {
        let mut found = ProjectUsings::default();
        for (directory, text) in properties {
            found.add_properties(directory, text);
        }
        found.add_project("src/App", project);
        let namespaces = found.of_project("src/App").into_iter();
        namespaces.map(str::to_string).collect()
    }

    fn project(items: &str) -> String {
        format!("<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup>{items}</ItemGroup></Project>")
    }

    #[test]
    fn test_the_using_items_of_a_project() {
        let text = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- <Using Include=\"No\" /> -->\n<Project>\n  <PropertyGroup><Using Include=\"No\" /></PropertyGroup>\n  <ItemGroup>\n    <Using Include=\"My.Core\" />\n    <using Include=\" A ; B;;$(Name);C.*\"></using>\n    <Using Include=\"System.Math\" Static=\"True\" />\n    <Using Include=\"Lib.Type\" Alias=\"Type\" />\n    <Using Include=\"Lib.Other\"><Alias>Other</Alias></Using>\n    <Using Include=\"Lib.Kind\"><Static>true</Static></Using>\n    <Using Include=\"D\" Static=\"false\"><Alias></Alias></Using>\n    <Using Include=\"E;F\" Exclude=\"f\" />\n    <Reference Include=\"No\" />\n  </ItemGroup>\n</Project>";
        assert_eq!(usings(&[], text), ["My.Core", "A", "B", "D", "E"]);
    }

    #[test]
    fn test_a_condition_is_not_evaluated() {
        let text = "<Project><ItemGroup Condition=\"'$(A)' == ''\"><Using Include=\"A\" /></ItemGroup><ItemGroup><Using Include=\"B\" Condition=\"true\" /><Using Include=\"C\" /></ItemGroup><Choose><When Condition=\"true\"><ItemGroup><Using Include=\"D\" /></ItemGroup></When></Choose><Target Name=\"T\"><ItemGroup><Using Include=\"E\" /></ItemGroup></Target></Project>";
        assert_eq!(usings(&[], text), ["C"]);
    }

    #[test]
    fn test_the_nearest_properties_file_comes_before_the_project() {
        let near = project("<Using Include=\"Near\" /><Using Include=\"Gone\" />");
        let far = project("<Using Include=\"Far\" />");
        let own = project("<Using Remove=\"gone\" /><Using Include=\"Own\" />");
        let other = [("", far.as_str()), ("other", near.as_str())];
        assert_eq!(usings(&other, &own), ["Far", "Own"]);
        let both = [("", far.as_str()), ("src", near.as_str())];
        assert_eq!(usings(&both, &own), ["Near", "Own"]);
    }

    #[test]
    fn test_a_file_that_is_not_valid_gives_no_using() {
        for text in [
            "",
            "text",
            "<Project><ItemGroup><Using Include=\"A\" /></Project>",
            "<Project><ItemGroup><Using Include=\"A\" />",
            "<Project><ItemGroup><Using Include=A /></ItemGroup></Project>",
        ] {
            assert!(usings(&[], text).is_empty(), "{text}");
        }
    }

    #[test]
    fn test_deep_elements_do_not_overflow_the_stack() {
        let depth = 100_000;
        let text = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(usings(&[], &text).is_empty());
    }
}
