//! Names in Python, Ruby, PHP, and ECMAScript that a program binds again, and
//! names that the rules of these languages look up in a special way.

use super::binding_tests::{calls, edges};

fn php_rows(files: &[(&str, &str)]) -> Vec<String> {
    edges(files, "src/app.php")
}

#[test]
fn test_php_import_selects_the_class_for_each_case_of_the_name() {
    let class = "<?php\nnamespace App\\Db;\nclass Url {\n    function build() {}\n    static function make() {}\n}\n";
    // PHP does not compare the case of a class name.
    let own = "<?php\nnamespace App;\nuse App\\Db\\URL;\nfunction f(URL $y) {\n    $u = new URL();\n    $u->build();\n    $y->build();\n    url::make();\n}\n";
    let key = |name: &str| format!("src/Url.php#App\\Db::Url.{name}");
    let files = [("src/Url.php", class), ("src/app.php", own)];
    let rows = php_rows(&files);
    let edge = |callee: &str, name: &str| {
        let row = rows.iter().find(|row| row.starts_with(callee));
        row.is_some_and(|row| row.contains("src/Url.php#") && row.ends_with(name))
    };
    assert!(edge("$u.build", "build"), "{rows:?} {}", key("build"));
    assert!(edge("$y.build", "build"), "{rows:?}");
    assert!(edge("url", "make"), "{rows:?}");
    // The import names a class of a package.
    let other = own.replace("App\\Db\\URL", "GuzzleHttp\\URL");
    let files = [("src/Url.php", class), ("src/app.php", other.as_str())];
    let rows = calls(&files, "src/app.php");
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("src/Url.php") && row.contains("UniqueCandidate")),
        "{rows:?}"
    );
}

#[test]
fn test_php_name_starts_at_its_namespace() {
    for class in ["Pdo", "PDO"] {
        let own = format!(
            "<?php\nnamespace App\\Db;\nclass {class} {{\n    function __construct() {{}}\n    function query() {{}}\n}}\nfunction local() {{\n    $p = new PDO();\n    $p->query();\n}}\n"
        );
        let app = "<?php\nnamespace App;\nfunction f(\\PDO $q, Db\\PDO $r) {\n    $p = new \\PDO('x');\n    $p->query();\n    $q->query();\n    $r->query();\n    $n = new PDO();\n    $n->query();\n}\n";
        let files = [("src/Pdo.php", own.as_str()), ("src/app.php", app)];
        let edges_of = |file: &str| -> Vec<String> {
            edges(&files, file)
                .into_iter()
                .filter(|row| row.contains(" -> "))
                .map(|row| row.split(' ').next().unwrap_or_default().to_string())
                .collect()
        };
        assert_eq!(edges_of("src/app.php"), ["$r.query"], "{class}");
        assert_eq!(edges_of("src/Pdo.php"), ["PDO", "$p.query"], "{class}");
    }
}

#[test]
fn test_php_absolute_function_name_is_in_the_global_namespace() {
    let app = "<?php\nnamespace Safe;\nfunction json_encode($value) {\n    return \\json_encode($value);\n}\nfunction f() {\n    json_encode(1);\n    \\helper();\n    \\Safe\\f();\n    namespace\\f();\n}\n";
    let files = [
        ("src/app.php", app),
        ("src/helper.php", "<?php\nfunction helper() {}\n"),
    ];
    let rows = php_rows(&files);
    let targets: Vec<Option<&str>> = rows
        .iter()
        .map(|row| row.split_once('#').map(|(_, key)| key))
        .collect();
    assert_eq!(targets[0], None, "{rows:?}");
    assert!(
        targets[1..]
            .iter()
            .zip(["json_encode", "helper", "f", "f"])
            .all(|(target, name)| target.is_some_and(|target| target.ends_with(name))),
        "{rows:?}"
    );
}

#[test]
fn test_php_parent_class_is_the_class_with_the_full_name() {
    let own = "<?php\nnamespace App;\nclass Base {\n    function run() {}\n}\nclass Item extends \\Lib\\Base {\n    function go() {\n        $this->run();\n    }\n}\nclass Own extends \\App\\Base {\n    function go() {\n        $this->run();\n    }\n}\n";
    let rows = edges(&[("app.php", own)], "app.php");
    let certain = rows.iter().filter(|row| row.contains(" -> ")).count();
    assert_eq!((rows.len(), certain), (2, 1), "{rows:?}");
}

#[test]
fn test_php_anonymous_class_is_not_a_construct_of_its_method() {
    for (method, class) in [("Job", "Job"), ("job", "Job")] {
        for head in ["new class", "new class(1)", "new class(1) extends Base"] {
            let source = format!(
                "<?php\nclass Base {{\n}}\nclass {class} {{\n    function __construct() {{}}\n}}\nfunction f() {{\n    return {head} {{\n        function {method}() {{}}\n    }};\n}}\n"
            );
            assert_eq!(
                calls(&[("app.php", source.as_str())], "app.php"),
                Vec::<String>::new(),
                "{source}"
            );
        }
    }
}

fn aliases(files: &[(&str, &str)]) -> Vec<String> {
    let last = files[files.len() - 1].0;
    edges(files, last)
        .into_iter()
        .filter(|row| row.contains("plain"))
        .collect()
}

#[test]
fn test_ruby_alias_names_the_method_at_the_alias() {
    let caller = "class Use\n  def go\n    s = Sub.new\n    s.plain\n  end\nend\n";
    let parent = "class Store\n  def fetch; end\nend\n";
    // The class defines the method of its parent again after the alias.
    let sub = "class Sub < Store\n  alias_method :plain, :fetch\n  def fetch; end\nend\n";
    let files = [("a.rb", parent), ("b.rb", sub), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> a.rb#Store.fetch"]);
    // One class body defines the method two times.
    let twice = "class Sub\n  def fetch; end\n  alias plain fetch\n  def fetch; end\nend\n";
    let files = [("b.rb", twice), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch"]);
    let before = "class Sub\n  def fetch; end\n  def fetch; end\n  alias plain fetch\nend\n";
    let files = [("b.rb", before), ("c.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch~2"]);
    // A different file opens the class again.
    let own = "class Sub\n  def fetch; end\n  alias plain fetch\nend\n";
    let again = "class Sub\n  def fetch; end\nend\n";
    let files = [("b.rb", own), ("d.rb", again), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.fetch"]);
    let only = "class Sub\n  alias plain fetch\nend\n";
    let files = [("b.rb", only), ("d.rb", again), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> d.rb#Sub.fetch"]);
    // Two files give the method. The edge stays on the alias.
    let files = [
        ("b.rb", only),
        ("d.rb", again),
        ("e.rb", again),
        ("z.rb", caller),
    ];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
    // The class of a different file has only the later definition of this file.
    let later = "class Sub\n  alias plain fetch\n  def fetch; end\nend\n";
    let other = "class Sub\n  def other; end\nend\n";
    let files = [("b.rb", later), ("d.rb", other), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
}

/// `Kernel` has the methods of Ruby, thus a definition in a different file is
/// not the only method that the alias can name.
#[test]
fn test_ruby_alias_in_a_core_module_names_no_method_of_a_different_file() {
    let one = "module Kernel\n  alias_method :first_load, :load\n  def load(file)\n    first_load(file)\n  end\nend\n";
    let two = "module Kernel\n  def load(file)\n  end\nend\n";
    let rows = edges(&[("a.rb", one), ("b.rb", two)], "a.rb");
    assert!(
        rows.contains(&"first_load -> a.rb#Kernel.first_load".to_string()),
        "{rows:?}"
    );
}

/// `class << self` in a core class has the definition before the alias.
#[test]
fn test_ruby_alias_in_a_singleton_class_names_a_method_of_the_class() {
    let time = "class Time\n  class << self\n    def plain_with(value)\n    end\n    alias_method :plain_without, :plain\n    alias_method :plain, :plain_with\n  end\nend\n";
    let caller = "class Use\n  def go\n    Time.plain(1)\n    Time.plain_without(1)\n  end\nend\n";
    let files = [("a.rb", time), ("z.rb", caller)];
    let expected = [
        "Time.plain -> a.rb#Time.plain_with",
        "Time.plain_without -> a.rb#Time.plain_without",
    ];
    assert_eq!(aliases(&files), expected);
    // An alias for the instances does not name a method of the class.
    let sub = "class Sub\n  def self.fetch\n  end\n  alias plain fetch\nend\n";
    let caller = "class Use\n  def go\n    s = Sub.new\n    s.plain\n  end\nend\n";
    let files = [("b.rb", sub), ("z.rb", caller)];
    assert_eq!(aliases(&files), ["s.plain -> b.rb#Sub.plain"]);
}

#[test]
fn test_ruby_alias_cycle_gives_the_first_name() {
    let source = "class Sub\n  alias b a\n  alias a b\n  alias c none\n  def go\n    a\n    b\n    c\n  end\nend\n";
    let rows = edges(&[("a.rb", source)], "a.rb");
    for row in rows.iter().filter(|row| row.contains(" -> ")) {
        let (callee, key) = row.split_once(" -> ").unwrap_or_default();
        assert_eq!(key, format!("a.rb#Sub.{callee}"), "{rows:?}");
    }
}

/// The source of a class with a chain of `count` aliases and a call of each.
fn alias_chain(count: usize) -> String {
    let mut source = String::from("class Sub\n  def a0; end\n");
    for index in 1..=count {
        source.push_str(&format!("  alias a{index} a{}\n", index - 1));
    }
    source.push_str("  def go\n");
    for index in 1..=count {
        source.push_str(&format!("    a{index}()\n"));
    }
    source.push_str("  end\nend\n");
    source
}

#[test]
fn test_a_chain_of_ruby_aliases_has_one_target() {
    let source = alias_chain(200);
    let rows = edges(&[("a.rb", source.as_str())], "a.rb");
    let targets: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.split_once(" -> "))
        .map(|(_, target)| target)
        .collect();
    assert!(targets.len() >= 200, "{rows:?}");
    assert!(
        targets.iter().all(|target| *target == "a.rb#Sub.a0"),
        "{rows:?}"
    );
}
