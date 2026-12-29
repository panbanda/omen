//! Names in Python, Ruby, PHP, and ECMAScript that a program binds again, and
//! names that the rules of these languages look up in a special way.

use super::binding_tests::edges;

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
