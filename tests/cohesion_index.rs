//! The cohesion metrics come from the facts of the shared index. Each test
//! gives source text to the index and reads the metrics of one class.
//!
//! The truth harness has no cohesion dimension. Each language has a class
//! `Counter` with three fields and three methods. `increment` and `reset`
//! share the field `count`. `describe` uses only `label`. Thus LCOM is 2.
//! `increment` has one decision point, thus WMC is 4. `increment` and
//! `describe` each call one function, thus RFC is 5.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use omen::analyzers::cohesion::{Analysis, Analyzer, ClassMetrics};
use omen::core::Language;
use omen::index::build::{is_manifest, CodeIndex};
use omen::index::members::{class_model, ClassModel};

fn analyze(sources: &[(&str, &str)]) -> Analysis {
    let read = |path: &Path| {
        sources
            .iter()
            .find(|(name, _)| Path::new(name) == path)
            .map(|(_, text)| text.as_bytes().to_vec())
            .ok_or_else(|| omen::core::Error::git("no such file".to_string()))
    };
    // The project files are not source files. The index lists them.
    let (projects, files): (Vec<PathBuf>, Vec<PathBuf>) = sources
        .iter()
        .map(|(name, _)| PathBuf::from(name))
        .partition(|path| is_manifest(path));
    let list = |directory: &Path| -> Vec<PathBuf> {
        let directory = directory.strip_prefix(".").unwrap_or(directory);
        let mut found = projects.clone();
        found.retain(|path| path.parent() == Some(directory));
        found
    };
    let index = CodeIndex::build(Path::new("."), &files, &read, &list);
    Analyzer::new().analyze_index(&index, &HashSet::new())
}

fn class<'a>(analysis: &'a Analysis, name: &str) -> &'a ClassMetrics {
    let found: Vec<&ClassMetrics> = analysis
        .classes
        .iter()
        .filter(|class| class.class_name == name)
        .collect();
    assert_eq!(found.len(), 1, "{name}: {:?}", analysis.classes);
    found[0]
}

struct Expected {
    parent: Option<&'static str>,
}

fn check_counter(file: &str, source: &str, expected: Expected) {
    let analysis = analyze(&[(file, source)]);
    let counter = class(&analysis, "Counter");
    assert_eq!(counter.nom, 3, "{file}: methods {:?}", counter.methods);
    assert_eq!(counter.nof, 3, "{file}: fields {:?}", counter.fields);
    assert_eq!(counter.wmc, 4, "{file}");
    assert_eq!(counter.lcom, 2, "{file}");
    assert_eq!(counter.rfc, 5, "{file}");
    assert_eq!(counter.parent_class.as_deref(), expected.parent, "{file}");
}

#[test]
fn test_rust_struct_with_impl_block() {
    let source = "pub struct Counter {\n    count: u32,\n    step: u32,\n    label: String,\n}\n\nimpl Counter {\n    pub fn increment(&mut self) {\n        if self.step > 0 {\n            self.count += self.step;\n        }\n        audit();\n    }\n\n    pub fn reset(&mut self) {\n        self.count = 0;\n    }\n\n    pub fn describe(&self) -> String {\n        render(&self.label)\n    }\n}\n";
    check_counter("src/counter.rs", source, Expected { parent: None });
}

#[test]
fn test_rust_methods_of_two_impl_blocks_belong_to_one_struct() {
    let source = "pub struct Widget {\n    width: u32,\n    height: u32,\n}\n\nimpl Widget {\n    pub fn area(&self) -> u32 {\n        self.width * self.height\n    }\n}\n\nimpl Default for Widget {\n    fn default() -> Self {\n        Widget { width: 1, height: 1 }\n    }\n}\n";
    let analysis = analyze(&[("src/widget.rs", source)]);
    let widget = class(&analysis, "Widget");
    assert_eq!(widget.nom, 2);
    assert_eq!(widget.nof, 2);
    assert_eq!(widget.start_line, 1);
    assert_eq!(widget.end_line, 16);
}

#[test]
fn test_go_struct_with_receiver_methods() {
    let source = "package main\n\ntype Counter struct {\n\tcount int\n\tstep  int\n\tlabel string\n}\n\nfunc (c *Counter) Increment() {\n\tif c.step > 0 {\n\t\tc.count += c.step\n\t}\n\taudit()\n}\n\nfunc (c *Counter) Reset() {\n\tc.count = 0\n}\n\nfunc (c Counter) Describe() string {\n\treturn render(c.label)\n}\n";
    check_counter("counter.go", source, Expected { parent: None });
}

#[test]
fn test_go_receiver_name_is_not_guessed_from_its_length() {
    let source = "package main\n\ntype Counter struct {\n\tcount int\n\tlabel string\n}\n\nfunc (counter *Counter) Reset(other Counter) {\n\tcounter.count = 0\n\tother.label = \"\"\n}\n\nfunc (counter *Counter) Describe(w Counter) string {\n\treturn w.label\n}\n";
    let analysis = analyze(&[("counter.go", source)]);
    let counter = class(&analysis, "Counter");
    assert_eq!(counter.nom, 2);
    // Only the receiver reaches a field of the object. `other.label` and
    // `w.label` do not.
    assert_eq!(counter.lcom, 2);
}

#[test]
fn test_go_unexported_type_couples() {
    let source = "package shop\n\ntype worker struct{}\n\ntype Shop struct {\n\tw      worker\n\tname   string\n\tfailed error\n\tcode   rune\n}\n";
    let analysis = analyze(&[("shop.go", source)]);
    let shop = class(&analysis, "Shop");
    assert_eq!(shop.coupled_classes, ["worker"]);
    assert_eq!(shop.cbo, 1);
}

#[test]
fn test_go_type_with_a_one_character_name_couples() {
    let source = "package shop\n\ntype w struct{}\n\ntype Shop struct {\n\titem w\n}\n";
    let analysis = analyze(&[("shop.go", source)]);
    assert_eq!(class(&analysis, "Shop").coupled_classes, ["w"]);
    assert_eq!(class(&analysis, "Shop").cbo, 1);
}

#[test]
fn test_go_type_parameter_does_not_couple() {
    let source = "package box\n\ntype Box[T any] struct {\n\tvalue T\n}\n\nfunc (b *Box[T]) Get() T {\n\treturn b.value\n}\n";
    let analysis = analyze(&[("box.go", source)]);
    assert_eq!(class(&analysis, "Box").cbo, 0);
}

#[test]
fn test_go_methods_in_another_file_of_the_package_belong_to_the_struct() {
    let declaration = "package shop\n\ntype Cart struct {\n\titems int\n}\n";
    let methods = "package shop\n\nfunc (c *Cart) Add() {\n\tc.items++\n}\n\nfunc (c *Cart) Count() int {\n\treturn c.items\n}\n";
    let analysis = analyze(&[
        ("shop/cart.go", declaration),
        ("shop/cart_methods.go", methods),
    ]);
    let cart = class(&analysis, "Cart");
    assert_eq!(cart.nom, 2);
    assert_eq!(cart.lcom, 1);
}

#[test]
fn test_python_class() {
    let source = "class Counter(Base):\n    def increment(self):\n        if self.step > 0:\n            self.count = self.count + self.step\n        audit()\n\n    def reset(self):\n        self.count = 0\n        self.step = 1\n\n    def describe(self):\n        self.label = 'x'\n        return render(self.label)\n";
    check_counter(
        "counter.py",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_python_coupling_does_not_count_each_identifier() {
    let source = "class Order:\n    def total(self, price, quantity):\n        subtotal = price * quantity\n        return subtotal\n\n    def customer(self, who: Customer) -> Invoice:\n        return who\n";
    let analysis = analyze(&[("order.py", source)]);
    let order = class(&analysis, "Order");
    assert_eq!(order.coupled_classes, ["Customer", "Invoice"]);
    assert_eq!(order.cbo, 2);
}

#[test]
fn test_python_call_of_a_class_in_the_repository_couples() {
    let sources = [
        ("model.py", "class Invoice:\n    pass\n"),
        (
            "order.py",
            "from model import Invoice\n\nclass Order:\n    def bill(self):\n        return Invoice()\n",
        ),
    ];
    let analysis = analyze(&sources);
    assert_eq!(class(&analysis, "Order").coupled_classes, ["Invoice"]);
}

#[test]
fn test_ruby_class() {
    let source = "class Counter < Base\n  def increment\n    if @step > 0\n      @count = @count + @step\n    end\n    audit()\n  end\n\n  def reset\n    @count = 0\n  end\n\n  def describe\n    render(@label)\n  end\nend\n";
    check_counter(
        "counter.rb",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_ruby_module_is_a_class() {
    let source =
        "module Helpers\n  def one\n    @value\n  end\n\n  def two\n    @value\n  end\nend\n";
    let analysis = analyze(&[("helpers.rb", source)]);
    let helpers = class(&analysis, "Helpers");
    assert_eq!(helpers.nom, 2);
    assert_eq!(helpers.lcom, 1);
}

#[test]
fn test_java_class_with_fields_used_without_this() {
    let source = "class Counter extends Base {\n    private int count;\n    private int step;\n    private String label;\n\n    void increment() {\n        if (step > 0) {\n            count = count + step;\n        }\n        audit();\n    }\n\n    void reset() {\n        count = 0;\n    }\n\n    String describe() {\n        return render(label);\n    }\n}\n";
    check_counter(
        "Counter.java",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_java_this_access_and_local_that_hides_a_field() {
    let source = "class Box {\n    private int width;\n    private int height;\n\n    int area() {\n        return this.width * this.height;\n    }\n\n    int shadow(int height) {\n        int width = height;\n        return width;\n    }\n}\n";
    let analysis = analyze(&[("Box.java", source)]);
    let found = class(&analysis, "Box");
    // `shadow` names a parameter and a local variable, not the fields.
    assert_eq!(found.lcom, 2);
}

#[test]
fn test_java_interface_counts_its_methods() {
    let source = "interface Shape {\n    double area();\n    double perimeter();\n}\n";
    let analysis = analyze(&[("Shape.java", source)]);
    assert_eq!(class(&analysis, "Shape").nom, 2);
}

#[test]
fn test_csharp_class() {
    let source = "class Counter : Base\n{\n    private int count;\n    private int step;\n    private string label;\n\n    void Increment()\n    {\n        if (step > 0)\n        {\n            count = count + step;\n        }\n        Audit();\n    }\n\n    void Reset()\n    {\n        this.count = 0;\n    }\n\n    string Describe()\n    {\n        return Render(label);\n    }\n}\n";
    check_counter(
        "Counter.cs",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_csharp_record_positional_parameter_is_a_property() {
    let source = "public record Pair(int X)\n{\n    public int First() { return X; }\n    public int Second() { return X; }\n}\n";
    let analysis = analyze(&[("Pair.cs", source)]);
    let pair = class(&analysis, "Pair");
    assert_eq!(pair.nom, 2);
    assert_eq!(pair.fields, ["X"]);
    assert_eq!(pair.lcom, 1);
    let method = "public record Pair(int X)\n{\n    public int Add(int X) { return X; }\n    public int Second() { return X; }\n}\n";
    let analysis = analyze(&[("Pair.cs", method)]);
    assert_eq!(class(&analysis, "Pair").lcom, 2);
}

#[test]
fn test_csharp_property_is_a_field() {
    let source = "class Person\n{\n    public string Name { get; set; }\n    public int Age { get; set; }\n}\n";
    let analysis = analyze(&[("Person.cs", source)]);
    assert_eq!(class(&analysis, "Person").nof, 2);
}

#[test]
fn test_cpp_class_in_one_file() {
    let source = "class Counter : public Base {\n    int count;\n    int step;\n    std::string label;\n\npublic:\n    void increment() {\n        if (step > 0) {\n            count = count + step;\n        }\n        audit();\n    }\n\n    void reset() {\n        this->count = 0;\n    }\n\n    std::string describe() {\n        return render(label);\n    }\n};\n";
    check_counter(
        "counter.cpp",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_cpp_out_of_line_methods_belong_to_the_class_of_the_header() {
    let header = "class Counter {\n    int count;\n    int label;\n\npublic:\n    void increment();\n    void reset();\n    int describe();\n};\n";
    let source = "#include \"counter.h\"\n\nvoid Counter::increment() {\n    if (count > 0) {\n        count = count + 1;\n    }\n}\n\nvoid Counter::reset() {\n    count = 0;\n}\n\nint Counter::describe() {\n    return label;\n}\n";
    let analysis = analyze(&[("counter.h", header), ("counter.cpp", source)]);
    let counter = class(&analysis, "Counter");
    assert_eq!(counter.nom, 3, "methods {:?}", counter.methods);
    assert_eq!(counter.wmc, 4);
    assert_eq!(counter.lcom, 2);
}

fn typescript_counter() -> &'static str {
    "class Counter extends Base {\n  count = 0;\n  step = 1;\n  label = 'x';\n\n  increment() {\n    if (this.step > 0) {\n      this.count = this.count + this.step;\n    }\n    audit();\n  }\n\n  reset() {\n    this.count = 0;\n  }\n\n  describe() {\n    return render(this.label);\n  }\n}\n"
}

#[test]
fn test_typescript_class() {
    check_counter(
        "counter.ts",
        typescript_counter(),
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_tsx_class() {
    check_counter(
        "counter.tsx",
        typescript_counter(),
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_javascript_class() {
    check_counter(
        "counter.js",
        typescript_counter(),
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_jsx_class() {
    check_counter(
        "counter.jsx",
        typescript_counter(),
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_typescript_field_is_not_a_method() {
    let source = "class Box {\n  width = 1;\n  height = 2;\n  area() {\n    return this.width * this.height;\n  }\n}\n";
    let analysis = analyze(&[("box.ts", source)]);
    let found = class(&analysis, "Box");
    assert_eq!(found.nom, 1);
    assert_eq!(found.lcom, 1);
}

#[test]
fn test_javascript_new_expression_couples() {
    let source = "class Shop {\n  open() {\n    return new Door();\n  }\n}\n";
    let analysis = analyze(&[("shop.js", source)]);
    assert_eq!(class(&analysis, "Shop").coupled_classes, ["Door"]);
}

#[test]
fn test_php_class() {
    let source = "<?php\nclass Counter extends Base {\n    private $count = 0;\n    private $step = 1;\n    private $label = 'x';\n\n    function increment() {\n        if ($this->step > 0) {\n            $this->count = $this->count + $this->step;\n        }\n        audit();\n    }\n\n    function reset() {\n        $this->count = 0;\n    }\n\n    function describe() {\n        return render($this->label);\n    }\n}\n";
    check_counter(
        "Counter.php",
        source,
        Expected {
            parent: Some("Base"),
        },
    );
}

#[test]
fn test_php_promoted_constructor_parameter_is_a_field() {
    let source = "<?php\nclass Point {\n    public function __construct(private int $x, private int $y) {}\n\n    public function sum() {\n        return $this->x + $this->y;\n    }\n}\n";
    let analysis = analyze(&[("Point.php", source)]);
    let point = class(&analysis, "Point");
    assert_eq!(point.nof, 2);
    assert_eq!(point.lcom, 2);
}

#[test]
fn test_typescript_parameter_property_is_a_field() {
    let source = "export class A {\n  private count = 0;\n  constructor(private readonly repo: Repo, public log: Logger, plain: number, readonly size?: number) {}\n  m1() { return this.repo.find() + this.count; }\n  m2() { this.log.info('x'); }\n  m3() { return this.repo.save(); }\n}\nclass Repo { find() { return 1; } save() { return 2; } }\nclass Logger { info(_: string) {} }\n";
    for file in ["a.ts", "a.tsx"] {
        let analysis = analyze(&[(file, source)]);
        let found = class(&analysis, "A");
        let mut fields = found.fields.clone();
        fields.sort();
        assert_eq!(fields, ["count", "log", "repo", "size"], "{file}");
        assert_eq!(found.nof, 4, "{file}");
    }
}

#[test]
fn test_c_and_bash_have_no_class() {
    for language in [Language::C, Language::Bash] {
        assert!(
            matches!(class_model(language), ClassModel::NotApplicable(reason) if !reason.is_empty()),
            "{language}"
        );
    }
    let analysis = analyze(&[
        (
            "main.c",
            "struct Shop { int doors; };\nint open(struct Shop *shop) { return shop->doors; }\n",
        ),
        ("run.sh", "open() {\n  echo open\n}\n"),
    ]);
    assert!(analysis.classes.is_empty());
}

#[test]
fn test_nested_class_does_not_add_its_methods_to_the_outer_class() {
    let source = "class Outer:\n    def one(self):\n        pass\n\n    class Inner:\n        def two(self):\n            pass\n\n        def three(self):\n            pass\n";
    let analysis = analyze(&[("nested.py", source)]);
    assert_eq!(class(&analysis, "Outer").nom, 1);
    assert_eq!(class(&analysis, "Inner").nom, 2);
}

#[test]
fn test_function_in_a_method_belongs_to_the_method() {
    let source = "class Job:\n    def run(self):\n        def inner():\n            return self.state\n        if self.state:\n            return inner()\n\n    def stop(self):\n        self.state = 0\n";
    let analysis = analyze(&[("job.py", source)]);
    let job = class(&analysis, "Job");
    assert_eq!(job.nom, 2);
    assert_eq!(job.wmc, 3);
    assert_eq!(job.lcom, 1);
}

#[test]
fn test_inheritance_depth_and_children() {
    let sources = [
        ("a.py", "class A:\n    pass\n"),
        ("b.py", "class B(A):\n    pass\n"),
        ("c.py", "class C(B):\n    pass\n"),
    ];
    let analysis = analyze(&sources);
    assert_eq!(class(&analysis, "A").noc, 1);
    assert_eq!(class(&analysis, "B").dit, 1);
    assert_eq!(class(&analysis, "C").dit, 2);
}

#[test]
fn test_dit_is_the_longest_path_over_all_bases() {
    let python = "class Root: pass\nclass Deep(Root): pass\nclass Shallow: pass\nclass Leaf(Shallow, Deep): pass\n";
    let analysis = analyze(&[("a.py", python)]);
    assert_eq!(class(&analysis, "Leaf").dit, 2);
    assert_eq!(
        class(&analysis, "Leaf").parent_class.as_deref(),
        Some("Shallow")
    );
    assert_eq!(class(&analysis, "Deep").noc, 1);
    assert_eq!(class(&analysis, "Shallow").noc, 1);
    assert_eq!(class(&analysis, "Root").noc, 1);

    let cpp = "class Root {};\nclass Deep : public Root {};\nclass Shallow {};\nclass Leaf : public Shallow, public Deep {};\n";
    let analysis = analyze(&[("a.cpp", cpp)]);
    assert_eq!(class(&analysis, "Leaf").dit, 2);

    let java = "interface Root {}\ninterface Deep extends Root {}\ninterface Shallow {}\ninterface Leaf extends Shallow, Deep {}\n";
    let analysis = analyze(&[("A.java", java)]);
    assert_eq!(class(&analysis, "Leaf").dit, 2);
}

#[test]
fn test_dit_reads_generic_and_qualified_bases() {
    let python = "from typing import Generic\n\nclass Root: pass\nclass Deep(Root, Generic[T]): pass\nclass Shallow: pass\nclass Leaf(Shallow, Deep[int]): pass\n";
    let other = "import pkg.a\n\nclass Other(pkg.a.Leaf): pass\n";
    let analysis = analyze(&[
        ("pkg/__init__.py", ""),
        ("pkg/a.py", python),
        ("other.py", other),
    ]);
    assert_eq!(class(&analysis, "Leaf").dit, 2);
    assert_eq!(class(&analysis, "Other").dit, 3);

    let java =
        "package shop;\n\nclass Root<T> {}\nclass Deep extends Root<String> {}\nclass Leaf extends shop.Deep {}\n";
    let analysis = analyze(&[("shop/A.java", java)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);
    assert_eq!(class(&analysis, "Leaf").dit, 2);

    let csharp = "namespace Shop {\n    class Root<T> {}\n    class Deep : Root<int> {}\n    class Leaf : Shop.Deep {}\n}\n";
    let analysis = analyze(&[("A.cs", csharp)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);
    assert_eq!(class(&analysis, "Leaf").dit, 2);

    let cpp = "namespace shop {\ntemplate <typename T> class Root {};\nclass Deep : public Root<int> {};\n}\nclass Leaf : public shop::Deep {};\n";
    let analysis = analyze(&[("a.cpp", cpp)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);
    assert_eq!(class(&analysis, "Leaf").dit, 2);

    let typescript = "export class Root<T> {}\nexport class Deep extends Root<string> {}\n";
    let leaf = "import * as shop from './shop';\n\nclass Leaf extends shop.Deep {}\n";
    let analysis = analyze(&[("shop.ts", typescript), ("a.ts", leaf)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);
    assert_eq!(class(&analysis, "Leaf").dit, 2);

    let php = "<?php\nclass Root {}\nclass Deep extends \\Shop\\Root {}\n";
    let analysis = analyze(&[("a.php", php)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);

    let ruby = "class Root\nend\n\nclass Deep < Shop::Root\nend\n";
    let analysis = analyze(&[("a.rb", ruby)]);
    assert_eq!(class(&analysis, "Deep").dit, 1);
}

/// The DIT and the NOC of the class `name` of `file`.
fn depth_and_children(analysis: &Analysis, file: &str, name: &str) -> (u32, u32) {
    let found: Vec<&ClassMetrics> = analysis
        .classes
        .iter()
        .filter(|class| class.file == file && class.class_name == name)
        .collect();
    assert_eq!(found.len(), 1, "{file} {name}: {:?}", analysis.classes);
    (found[0].dit, found[0].noc)
}

#[test]
fn test_two_classes_with_one_name_have_two_hierarchies() {
    let first = "class Model: pass\nclass Auth(Model): pass\nclass User(Auth): pass\nclass Config: pass\nclass C1(Config): pass\nclass C2(Config): pass\n";
    let second = "class User: pass\nclass Config: pass\n";
    let analysis = analyze(&[("m1/a.py", first), ("m2/a.py", second)]);
    assert_eq!(depth_and_children(&analysis, "m1/a.py", "User"), (2, 0));
    assert_eq!(depth_and_children(&analysis, "m1/a.py", "Config"), (0, 2));
    assert_eq!(depth_and_children(&analysis, "m2/a.py", "User"), (0, 0));
    assert_eq!(depth_and_children(&analysis, "m2/a.py", "Config"), (0, 0));
}

#[test]
fn test_a_base_is_a_class_of_the_same_language() {
    let sources = [
        ("java/A.java", "class Base {}\nclass P extends Base {}\n"),
        ("js/a.js", "class Base {}\nclass P extends Base {}\n"),
        ("ts/a.ts", "class Base {}\nclass P extends Base {}\n"),
        ("tsx/a.tsx", "class Base {}\nclass P extends Base {}\n"),
        ("jsx/a.jsx", "class Base {}\nclass P extends Base {}\n"),
        ("py/a.py", "class Base: pass\nclass P(Base): pass\n"),
        ("rb/a.rb", "class Base\nend\n\nclass P < Base\nend\n"),
        (
            "php/a.php",
            "<?php\nclass Base {}\nclass P extends Base {}\n",
        ),
        ("cs/a.cs", "class Base {}\nclass P : Base {}\n"),
        ("cpp/a.cpp", "class Base {};\nclass P : public Base {};\n"),
    ];
    let analysis = analyze(
        &sources
            .iter()
            .copied()
            .chain([
                // Go and Rust have no inheritance. An embedded struct is a field.
                (
                    "go/a.go",
                    "package a\n\ntype Base struct{}\n\ntype P struct{ Base }\n",
                ),
                (
                    "rs/a.rs",
                    "pub struct Base;\n\npub struct P {\n    base: Base,\n}\n",
                ),
            ])
            .collect::<Vec<_>>(),
    );
    for (file, _) in sources {
        assert_eq!(
            depth_and_children(&analysis, file, "Base"),
            (0, 1),
            "{file}"
        );
        assert_eq!(depth_and_children(&analysis, file, "P"), (1, 0), "{file}");
    }
    for file in ["go/a.go", "rs/a.rs"] {
        assert_eq!(
            depth_and_children(&analysis, file, "Base"),
            (0, 0),
            "{file}"
        );
        assert_eq!(depth_and_children(&analysis, file, "P"), (0, 0), "{file}");
    }
}

#[test]
fn test_the_import_selects_the_base() {
    let deep = "class Root: pass\nclass Base(Root): pass\n";
    let flat = "class Base: pass\n";
    let use_deep = "from deep import Base\n\nclass Uses(Base): pass\n";
    let use_flat = "from flat import Base\n\nclass Uses(Base): pass\n";
    let analysis = analyze(&[
        ("deep.py", deep),
        ("flat.py", flat),
        ("a.py", use_deep),
        ("b.py", use_flat),
    ]);
    assert_eq!(depth_and_children(&analysis, "a.py", "Uses"), (2, 0));
    assert_eq!(depth_and_children(&analysis, "b.py", "Uses"), (1, 0));
    assert_eq!(depth_and_children(&analysis, "deep.py", "Base"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "flat.py", "Base"), (0, 1));
}

/// A class of the repository with the name of a base outside the repository
/// is not the base, also when it is the class itself.
#[test]
fn test_a_base_outside_the_repository_is_a_root() {
    let django = "from django.db import models\n\nclass Model(models.Model): pass\nclass Leaf(Model): pass\n";
    let analysis = analyze(&[("a.py", django), ("b.py", "class Model: pass\n")]);
    assert_eq!(depth_and_children(&analysis, "a.py", "Model"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "a.py", "Leaf"), (2, 0));
    assert_eq!(depth_and_children(&analysis, "b.py", "Model"), (0, 0));
}

/// The parts of one class are one node that has the bases of all the parts.
#[test]
fn test_the_parts_of_a_class_are_one_class_of_the_hierarchy() {
    let analysis = analyze(&[
        (
            "a.rb",
            "class Root\nend\n\nclass Base < Root\nend\n\nclass Leaf < Base\nend\n",
        ),
        ("b.rb", "class Base\n  def run\n  end\nend\n"),
    ]);
    assert_eq!(depth_and_children(&analysis, "a.rb", "Base"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "b.rb", "Base"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "a.rb", "Leaf"), (2, 0));

    let analysis = analyze(&[
        (
            "a.cs",
            "namespace Shop\n{\n    class Root {}\n    partial class Base : Root {}\n}\n",
        ),
        (
            "b.cs",
            "namespace Shop;\n\npartial class Base\n{\n    void Run() {}\n}\n\nclass Leaf : Base {}\n",
        ),
        ("c.cs", "namespace Other;\n\nclass Base {}\n"),
    ]);
    assert_eq!(depth_and_children(&analysis, "a.cs", "Base"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "b.cs", "Base"), (1, 1));
    assert_eq!(depth_and_children(&analysis, "b.cs", "Leaf"), (2, 0));
    assert_eq!(depth_and_children(&analysis, "c.cs", "Base"), (0, 0));

    // The class has the name of the namespace, and a part is in this class.
    let analysis = analyze(&[
        (
            "a.cs",
            "namespace Shop\n{\n    class Root {}\n    partial class Shop : Root\n    {\n        partial class Base : Root {}\n    }\n}\n",
        ),
        (
            "b.cs",
            "namespace Shop;\n\npartial class Shop\n{\n    void Run() {}\n    partial class Base\n    {\n        void Go() {}\n    }\n    class Leaf : Base {}\n}\n",
        ),
    ]);
    for file in ["a.cs", "b.cs"] {
        assert_eq!(depth_and_children(&analysis, file, "Shop"), (1, 0));
        assert_eq!(depth_and_children(&analysis, file, "Base"), (1, 1));
    }
    assert_eq!(depth_and_children(&analysis, "b.cs", "Leaf"), (2, 0));
}

#[test]
fn test_rust_variants_and_associated_functions_do_not_couple_to_their_names() {
    let source = "mod kinds {\n    pub enum Other { Q, W { x: u32 } }\n}\n\npub enum Kind { V0, V1 { x: u32 }, V2(u32) }\n\nimpl Kind {\n    pub fn own(&self) -> u32 {\n        match self {\n            Kind::V0 => 0,\n            Kind::V1 { x } => *x,\n            Self::V2(x) => *x + Self::zero(),\n        }\n    }\n\n    pub fn zero() -> u32 {\n        0\n    }\n}\n\npub struct User;\n\nimpl User {\n    pub fn other(other: &kinds::Other) -> u32 {\n        match other {\n            kinds::Other::Q => Vec::<u8>::new().len() as u32,\n            kinds::Other::W { x } => std::cmp::max(*x, String::new().len() as u32),\n        }\n    }\n}\n";
    let analysis = analyze(&[("a.rs", source)]);
    let kind = class(&analysis, "Kind");
    assert_eq!(kind.coupled_classes, [] as [&str; 0]);
    assert_eq!(kind.cbo, 0);
    assert_eq!(class(&analysis, "User").coupled_classes, ["Other", "Vec"]);
}

#[test]
fn test_a_static_field_connects_the_methods() {
    let cases = [
        ("a.php", "<?php\nclass St {\n    private static $n = 0;\n    public static function a() { self::$n++; }\n    public static function b() { return self::$n; }\n    public static function c() { return static::$n; }\n    public static function d() { return St::$n; }\n}\n", 4),
        ("a.py", "class St:\n    n = 0\n\n    @classmethod\n    def a(cls):\n        cls.n += 1\n\n    @classmethod\n    def b(cls):\n        return cls.n\n\n    @staticmethod\n    def c():\n        return St.n\n\n    def d(self):\n        return self.n\n", 4),
        ("a.cs", "class St\n{\n    static int n;\n    static void A() { n++; }\n    static int B() { return St.n; }\n}\n", 2),
        ("A.java", "class St {\n    static int n;\n    static void a() { n++; }\n    static int b() { return St.n; }\n    int c() { return this.n; }\n}\n", 3),
        ("a.cpp", "class St {\n    static int n;\n    static void a() { n++; }\n    static int b() { return St::n; }\n};\n", 2),
        ("a.js", "class St {\n    static n = 0;\n    static a() { St.n++; }\n    static b() { return this.n; }\n}\n", 2),
        ("a.ts", "class St {\n    static n = 0;\n    static a() { St.n++; }\n    static b() { return this.n; }\n}\n", 2),
        ("a.rb", "class St\n  @@n = 0\n\n  def a\n    @@n += 1\n  end\n\n  def b\n    @@n\n  end\nend\n", 2),
    ];
    for (file, source, methods) in cases {
        let analysis = analyze(&[(file, source)]);
        let st = class(&analysis, "St");
        assert_eq!(st.nom, methods, "{file}");
        assert_eq!(st.lcom, 1, "{file}");
        assert_eq!(st.nof, 1, "{file}: {:?}", st.fields);
    }
}

/// The name of a different class is not the object itself.
#[test]
fn test_a_static_field_of_a_different_class_does_not_connect_the_methods() {
    let python = "class St:\n    n = 0\n\n    def a(self):\n        return self.n\n\n    def b(self, cls):\n        return cls.n\n\n    def c(self):\n        return Other.n\n";
    let analysis = analyze(&[("a.py", python)]);
    assert_eq!(class(&analysis, "St").lcom, 3);
    let java = "class St {\n    static int n;\n    static void a() { n++; }\n    static int b() { return Other.n; }\n}\n";
    let analysis = analyze(&[("A.java", java)]);
    assert_eq!(class(&analysis, "St").lcom, 2);
}

#[test]
fn test_python_assignments_in_the_class_body_are_fields() {
    let source = "class Row:\n    a = b = 0\n    c, (d, *e) = make()\n    name: str = ''\n\n    def run(self):\n        local = 1\n        return local\n";
    let analysis = analyze(&[("a.py", source)]);
    assert_eq!(
        class(&analysis, "Row").fields,
        ["a", "b", "c", "d", "e", "name"]
    );
}

#[test]
fn test_csharp_primary_constructor_parameter_connects_the_methods() {
    for keyword in ["class", "struct"] {
        let source = format!("{keyword} Pc(int x, int y)\n{{\n    int A() {{ return x; }}\n    int B() {{ return x + 1; }}\n    int C(int y) {{ return y; }}\n}}\n");
        let analysis = analyze(&[("a.cs", &source)]);
        let class = class(&analysis, "Pc");
        assert_eq!(class.fields, ["x", "y"], "{keyword}");
        // `C` reads its own parameter, not the parameter of the class.
        assert_eq!(class.lcom, 2, "{keyword}");
    }
}

#[test]
fn test_dit_ends_when_the_bases_have_a_cycle() {
    let sources = [
        ("a.py", "class A(B, C): pass\n"),
        ("b.py", "class B(A): pass\n"),
        ("c.py", "class C: pass\n"),
    ];
    let analysis = analyze(&sources);
    assert!(class(&analysis, "A").dit <= 3);
}

#[test]
fn test_test_files_are_skipped_unless_asked() {
    let source = "class Hidden:\n    pass\n";
    let analysis = analyze(&[("tests/hidden_test.py", source)]);
    assert!(analysis.classes.is_empty());
}

#[test]
fn test_loop_keyword_adds_one_decision_point() {
    let cases: &[(&str, &str)] = &[
        ("a.go", "package a\n\ntype A struct{ n int }\n\nfunc (a *A) Run() {\n\tfor i := 0; i < a.n; i++ {\n\t}\n}\n"),
        ("a.rs", "struct A { n: u32 }\nimpl A {\n    fn run(&self) {\n        for _ in 0..self.n {}\n        while false {}\n    }\n}\n"),
        ("a.py", "class A:\n    def run(self):\n        for _ in range(3):\n            pass\n        while False:\n            pass\n"),
        ("A.java", "class A {\n    void run() {\n        for (int i = 0; i < 3; i++) {}\n        while (false) {}\n    }\n}\n"),
        ("a.ts", "class A {\n  run() {\n    for (let i = 0; i < 3; i++) {}\n    while (false) {}\n  }\n}\n"),
        ("a.rb", "class A\n  def run\n    while false\n    end\n    for i in 1..3\n    end\n  end\nend\n"),
    ];
    for (file, source) in cases {
        let analysis = analyze(&[(file, source)]);
        let found = class(&analysis, "A");
        let loops = if file.ends_with(".go") { 1 } else { 2 };
        assert_eq!(found.wmc, 1 + loops, "{file}");
    }
}

#[test]
fn test_calling_a_method_is_not_a_field_use() {
    let source = "class Shop:\n    def open(self):\n        self.log()\n\n    def log(self):\n        pass\n\n    def close(self):\n        self.window = 1\n";
    let analysis = analyze(&[("shop.py", source)]);
    let shop = class(&analysis, "Shop");
    assert_eq!(shop.nom, 3);
    assert_eq!(shop.nof, 1);
    // `open` and `log` are connected by the call. `close` has the field.
    assert_eq!(shop.lcom, 2);
}

#[test]
fn test_field_that_the_class_does_not_declare_still_connects_methods() {
    let source = "class Entity(Base):\n    def first(self):\n        return self.identifier\n\n    def second(self):\n        return self.identifier\n";
    let analysis = analyze(&[("entity.py", source)]);
    assert_eq!(class(&analysis, "Entity").lcom, 1);
}

#[test]
fn test_rfc_counts_a_called_method_one_time() {
    let source = "class Shop:\n    def open(self, door, window):\n        door.lock()\n        window.lock()\n        door.lock()\n";
    let analysis = analyze(&[("shop.py", source)]);
    let shop = class(&analysis, "Shop");
    assert_eq!(shop.nom, 1);
    assert_eq!(shop.rfc, 2);
}

#[test]
fn test_rfc_is_the_union_of_the_methods_and_the_called_methods() {
    let cases: &[(&str, &str)] = &[
        (
            "Door.java",
            "class Door {\n    void open() { close(); }\n    void close() {}\n}\n",
        ),
        (
            "door.py",
            "class Door:\n    def open(self):\n        self.close()\n\n    def close(self):\n        pass\n",
        ),
        (
            "door.rs",
            "struct Door;\nimpl Door {\n    fn open(&self) {\n        self.close();\n    }\n\n    fn close(&self) {}\n}\n",
        ),
        (
            "door.ts",
            "class Door {\n  open() {\n    this.close();\n  }\n\n  close() {}\n}\n",
        ),
    ];
    for (file, source) in cases {
        let analysis = analyze(&[(file, source)]);
        let door = class(&analysis, "Door");
        assert_eq!(door.nom, 2, "{file}");
        assert_eq!(door.rfc, 2, "{file}");
    }
}

#[test]
fn test_rfc_counts_a_constructor_call() {
    let java = "class Part {\n    Part() {}\n}\n\nclass Factory {\n    Part make() { return new Part(); }\n}\n";
    let analysis = analyze(&[("A.java", java)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);

    let no_constructor =
        "class Part {\n}\n\nclass Factory {\n    Part make() { return new Part(); }\n}\n";
    let analysis = analyze(&[("A.java", no_constructor)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);

    let csharp = "class Part {\n    public Part() {}\n}\n\nclass Factory {\n    Part Make() { return new Part(); }\n}\n";
    let analysis = analyze(&[("A.cs", csharp)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);

    let typescript = "class Part {\n  constructor() {}\n}\n\nclass Factory {\n  make() {\n    return new Part();\n  }\n}\n";
    let analysis = analyze(&[("a.ts", typescript)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
}

#[test]
fn test_rfc_counts_a_method_that_the_class_does_not_have() {
    let source = "class Door {\n    void open() { close(); lock(); }\n    void close() {}\n}\n";
    let analysis = analyze(&[("Door.java", source)]);
    assert_eq!(class(&analysis, "Door").rfc, 3);
}

#[test]
fn test_rfc_counts_two_resolved_methods_with_one_name_two_times() {
    let source = "package shop\n\ntype Door struct{}\n\nfunc (d Door) Lock() {}\n\ntype Window struct{}\n\nfunc (w Window) Lock() {}\n\ntype Shop struct{}\n\nfunc (s Shop) Close(door Door, window Window) {\n\tdoor.Lock()\n\twindow.Lock()\n}\n";
    let analysis = analyze(&[("shop.go", source)]);
    let shop = class(&analysis, "Shop");
    assert_eq!(shop.rfc, 3);
}

#[test]
fn test_csharp_interface_is_not_a_parent_class() {
    let source = "interface IShape\n{\n    double Area();\n}\n\nclass Circle : IShape\n{\n    public double Area() { return 1; }\n}\n\nclass Ring : Circle\n{\n}\n";
    let analysis = analyze(&[("Shapes.cs", source)]);
    assert_eq!(class(&analysis, "Circle").parent_class, None);
    assert_eq!(class(&analysis, "Circle").dit, 0);
    assert_eq!(
        class(&analysis, "Ring").parent_class.as_deref(),
        Some("Circle")
    );
    assert_eq!(class(&analysis, "Ring").dit, 1);
    assert_eq!(class(&analysis, "Circle").noc, 1);
}

#[test]
fn test_record_is_a_class() {
    let java = analyze(&[(
        "Point.java",
        "record Point(int x, int y) {\n    int sum() { return x + y; }\n}\n",
    )]);
    assert_eq!(class(&java, "Point").nom, 1);
    let csharp = analyze(&[("Size.cs", "record Size(double Width, double Height)\n{\n    public double Total() { return Width * Height; }\n}\n")]);
    assert_eq!(class(&csharp, "Size").nom, 1);
}

#[test]
fn test_csharp_struct_is_measured() {
    let source =
        "public struct Meter\n{\n    public int Twice(int value) { return value * 2; }\n}\n";
    let analysis = analyze(&[("Meter.cs", source)]);
    let meter = class(&analysis, "Meter");
    assert_eq!(meter.nom, 1);
    assert_eq!(meter.wmc, 1);
}

#[test]
fn test_java_enum_with_methods_is_measured() {
    let source = "enum Level {\n    LOW, HIGH;\n\n    private int weight;\n\n    int weight() { return weight; }\n\n    boolean isHigh() { return this == HIGH; }\n}\n";
    let analysis = analyze(&[("Level.java", source)]);
    let level = class(&analysis, "Level");
    assert_eq!(level.nom, 2);
    assert_eq!(level.nof, 1);
}

#[test]
fn test_rust_enum_and_trait_are_measured() {
    let source = "enum Mode {\n    Fast,\n    Slow,\n}\n\nimpl Mode {\n    fn rank(&self) -> u32 {\n        1\n    }\n}\n\ntrait Shape {\n    fn area(&self) -> u32;\n\n    fn double(&self) -> u32 {\n        self.area() * 2\n    }\n}\n\nstruct Square;\n\nimpl Shape for Square {\n    fn area(&self) -> u32 {\n        4\n    }\n}\n";
    let analysis = analyze(&[("lib.rs", source)]);
    assert_eq!(class(&analysis, "Mode").nom, 1);
    assert_eq!(class(&analysis, "Shape").nom, 2);
    assert_eq!(class(&analysis, "Square").nom, 1);
}

#[test]
fn test_php_enum_with_methods_is_measured() {
    let source = "<?php\nenum Signal {\n    case Stop;\n\n    public function code(): int {\n        return 0;\n    }\n}\n";
    let analysis = analyze(&[("Signal.php", source)]);
    let signal = class(&analysis, "Signal");
    assert_eq!(signal.nom, 1);
    assert_eq!(signal.wmc, 1);
}

#[test]
fn test_php_trait_is_measured() {
    let source = "<?php\ntrait Logs {\n    private $lines = [];\n\n    function add($line) { $this->lines[] = $line; }\n\n    function all() { return $this->lines; }\n}\n";
    let analysis = analyze(&[("Logs.php", source)]);
    let logs = class(&analysis, "Logs");
    assert_eq!(logs.nom, 2);
    assert_eq!(logs.lcom, 1);
}

#[test]
fn test_abstract_typescript_class_is_a_class() {
    let source = "abstract class Base {\n  abstract area(): number;\n  describe() {\n    return 'x';\n  }\n}\n";
    let analysis = analyze(&[("base.ts", source)]);
    assert_eq!(class(&analysis, "Base").nom, 2);
}

#[test]
fn test_class_does_not_couple_to_itself() {
    let java = "class Node {\n    Node next;\n    Node link(Node other) {\n        return other;\n    }\n}\n";
    let analysis = analyze(&[("Node.java", java)]);
    assert!(class(&analysis, "Node").coupled_classes.is_empty());
}

#[test]
fn test_ruby_superclass_has_no_operator_text() {
    let analysis = analyze(&[("a.rb", "class Base\nend\n\nclass Child < Base\nend\n")]);
    assert_eq!(
        class(&analysis, "Child").parent_class.as_deref(),
        Some("Base")
    );
    assert_eq!(class(&analysis, "Child").dit, 1);
    assert_eq!(class(&analysis, "Base").noc, 1);
}

#[test]
fn test_cpp_declaration_and_definition_are_one_method() {
    let header = "class Counter {\npublic:\n    void tick(int n);\n    void tick();\n};\n";
    let source = "#include \"counter.h\"\n\nvoid Counter::tick(int n) {\n    if (n > 0) {}\n}\n";
    let analysis = analyze(&[("counter.h", header), ("counter.cpp", source)]);
    let counter = class(&analysis, "Counter");
    assert_eq!(counter.nom, 2, "{:?}", counter.methods);
    assert_eq!(counter.wmc, 3);
}

#[test]
fn test_rust_impl_in_a_module_belongs_to_the_struct_of_that_module() {
    let source = "mod inner {\n    pub struct Part {\n        weight: u32,\n    }\n\n    impl Part {\n        pub fn weigh(&self) -> u32 {\n            self.weight\n        }\n    }\n}\n";
    let analysis = analyze(&[("lib.rs", source)]);
    let part = class(&analysis, "Part");
    assert_eq!(part.nom, 1);
    assert_eq!(part.nof, 1);
}

#[test]
fn test_methods_that_call_each_other_are_one_component() {
    let cases: &[(&str, &str)] = &[
        (
            "shop.py",
            "class Shop:\n    def open(self):\n        self.prepare()\n\n    def prepare(self):\n        self.door = 1\n\n    def close(self):\n        self.window = 1\n",
        ),
        (
            "Shop.java",
            "class Shop {\n    int door;\n    int window;\n\n    void open() {\n        prepare();\n    }\n\n    void prepare() {\n        door = 1;\n    }\n\n    void close() {\n        window = 1;\n    }\n}\n",
        ),
        (
            "shop.rs",
            "struct Shop {\n    door: u32,\n    window: u32,\n}\n\nimpl Shop {\n    fn open(&self) {\n        self.prepare();\n    }\n\n    fn prepare(&self) -> u32 {\n        self.door\n    }\n\n    fn close(&self) -> u32 {\n        self.window\n    }\n}\n",
        ),
        (
            "shop.ts",
            "class Shop {\n  door = 0;\n  window = 0;\n\n  open() {\n    this.prepare();\n  }\n\n  prepare() {\n    return this.door;\n  }\n\n  close() {\n    return this.window;\n  }\n}\n",
        ),
        (
            "shop.go",
            "package shop\n\ntype Shop struct {\n\tdoor   int\n\twindow int\n}\n\nfunc (s *Shop) Open() {\n\ts.Prepare()\n}\n\nfunc (s *Shop) Prepare() int {\n\treturn s.door\n}\n\nfunc (s *Shop) Close() int {\n\treturn s.window\n}\n",
        ),
        (
            "shop.rb",
            "class Shop\n  def open\n    self.prepare\n  end\n\n  def prepare\n    @door\n  end\n\n  def close\n    @window\n  end\nend\n",
        ),
    ];
    for (file, source) in cases {
        let analysis = analyze(&[(file, source)]);
        let shop = class(&analysis, "Shop");
        assert_eq!(shop.nom, 3, "{file}");
        assert_eq!(shop.lcom, 2, "{file}");
    }
}

#[test]
fn test_function_value_in_a_class_body_is_not_a_method() {
    let python = analyze(&[(
        "a.py",
        "class A:\n    key = lambda value: value\n\n    def run(self):\n        pass\n",
    )]);
    assert_eq!(class(&python, "A").nom, 1);
    let typescript = analyze(&[(
        "a.ts",
        "class A {\n  handler = () => 1;\n\n  run() {\n    return 2;\n  }\n}\n",
    )]);
    let found = class(&typescript, "A");
    assert_eq!(found.nom, 1);
    assert_eq!(found.fields, ["handler"]);
    let ruby = analyze(&[(
        "a.rb",
        "class A\n  parse = lambda do |value|\n    value\n  end\n\n  def run\n  end\nend\n",
    )]);
    assert_eq!(class(&ruby, "A").nom, 1);
}

#[test]
fn test_typescript_overload_signatures_are_one_method() {
    let source = "class Maker {\n  static create(a: string): Maker;\n  static create(a: number, b: number): Maker;\n  static create(a: any, b?: any): Maker {\n    return new Maker();\n  }\n}\n";
    let analysis = analyze(&[("maker.ts", source)]);
    assert_eq!(class(&analysis, "Maker").nom, 1);
}

#[test]
fn test_tuple_struct_field_connects_methods() {
    let source = "struct Wrapper(u32);\n\nimpl Wrapper {\n    fn get(&self) -> u32 {\n        self.0\n    }\n\n    fn double(&self) -> u32 {\n        self.0 * 2\n    }\n}\n";
    let analysis = analyze(&[("wrapper.rs", source)]);
    let wrapper = class(&analysis, "Wrapper");
    assert_eq!(wrapper.nom, 2);
    assert_eq!(wrapper.lcom, 1);
}

#[test]
fn test_analyzer_does_not_parse_source() {
    let source = include_str!("../src/analyzers/cohesion.rs");
    let code = source.split("#[cfg(test)]").next().unwrap();
    for forbidden in ["tree_sitter", "Parser", "extract_classes"] {
        assert!(
            !code.contains(forbidden),
            "cohesion.rs mentions {forbidden}"
        );
    }
}

#[test]
fn test_csharp_record_primary_base_is_the_parent() {
    let source = "record Root(int X);\nrecord Child(int X) : Root(X);\n";
    let analysis = analyze(&[("Records.cs", source)]);
    let child = class(&analysis, "Child");
    assert_eq!(child.parent_class.as_deref(), Some("Root"));
    assert_eq!(child.dit, 1);
    assert_eq!(class(&analysis, "Root").noc, 1);
}

#[test]
fn test_go_type_parameter_that_shadows_a_package_type_is_not_coupling() {
    let source = "package p\n\ntype T struct{}\n\ntype Box[T any] struct {\n\tvalue T\n}\n";
    let analysis = analyze(&[("box.go", source)]);
    assert_eq!(class(&analysis, "Box").cbo, 0);
}

#[test]
fn test_every_form_of_type_parameter_shadows_a_class() {
    let cases = [
        (
            "default.cpp",
            "class Item {};\ntemplate<class Item = int>\nclass Box {\n    Item value;\n};\n",
        ),
        (
            "variadic.cpp",
            "class Item {};\ntemplate<typename... Item>\nclass Box {\n    Item* value;\n};\n",
        ),
        (
            "template.cpp",
            "class Item {};\ntemplate<template<class> class Item>\nclass Box {\n    Item<int> value;\n};\n",
        ),
        (
            "class.py",
            "class Item:\n    pass\n\nclass Box[Item]:\n    def get(self, value: Item) -> Item:\n        return value\n",
        ),
        (
            "method.py",
            "class Item:\n    pass\n\nclass Box:\n    def get[Item](self, value: Item) -> Item:\n        return value\n",
        ),
    ];
    let mut failed = Vec::new();
    for (file, source) in cases {
        let analysis = analyze(&[(file, source)]);
        if class(&analysis, "Box").cbo != 0 {
            failed.push(file);
        }
    }
    assert!(failed.is_empty(), "coupled to a type parameter: {failed:?}");
}

#[test]
fn test_inner_template_template_parameter_is_not_in_scope_in_the_class() {
    let source = "class Item {};\n\ntemplate<template<class Item> class Holder>\nclass Box {\n    Item value;\n};\n";
    let analysis = analyze(&[("box.cpp", source)]);
    assert_eq!(class(&analysis, "Box").cbo, 1);
}

fn many_type_parameters_and_references_are_read_in_linear_time_at(
    size: usize,
) -> std::time::Duration {
    let count = size;
    let parameters: Vec<String> = (0..count).map(|index| format!("Param{index}")).collect();
    let mut source = format!("class Item {{}}\nclass Big<{}> {{\n", parameters.join(", "));
    for index in 0..count {
        source.push_str(&format!("    Param{index} field{index};\n"));
    }
    source.push_str("    Item shared;\n}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Big.java", &source)]);
    assert_eq!(class(&analysis, "Big").cbo, 1);
    started.elapsed()
}

#[test]
fn test_many_type_parameters_and_references_are_read_in_linear_time() {
    many_type_parameters_and_references_are_read_in_linear_time_at(2_000);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_type_parameters_and_references_are_read_in_linear_time() {
    let elapsed = many_type_parameters_and_references_are_read_in_linear_time_at(300_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

#[test]
fn test_inner_template_parameter_is_not_in_scope_in_the_default_argument() {
    let source = "template<class> class Item {};\n\nclass Box {\n    template<template<class Item> class Holder = Item>\n    void make();\n};\n";
    let analysis = analyze(&[("box.cpp", source)]);
    assert_eq!(class(&analysis, "Box").cbo, 1);
}

#[test]
fn test_go_receiver_type_parameters_are_in_scope_in_the_method() {
    let source = "package p\n\ntype T struct{}\n\ntype Box[T any] struct {\n\tvalue T\n}\n\nfunc (b Box[T]) Get() T {\n\treturn b.value\n}\n\nfunc (b *Box[T]) Put(next T) {\n\tb.value = next\n}\n";
    let analysis = analyze(&[("box.go", source)]);
    assert_eq!(class(&analysis, "Box").cbo, 0);
}

#[test]
fn test_type_parameter_that_shadows_a_class_is_not_coupling() {
    let cases = [
        (
            "Box.java",
            "class Item {}\nclass Box<Item> {\n    Item value;\n}\n",
        ),
        (
            "Box.cs",
            "class Item {}\nclass Box<Item> {\n    Item value;\n}\n",
        ),
        (
            "box.ts",
            "class Item {}\nclass Box<Item> {\n    value: Item;\n}\n",
        ),
        (
            "box.rs",
            "struct Item;\nstruct Box<Item> {\n    value: Item,\n}\n",
        ),
        (
            "box.cpp",
            "class Item {};\ntemplate <typename Item>\nclass Box {\n    Item value;\n};\n",
        ),
    ];
    for (file, source) in cases {
        let analysis = analyze(&[(file, source)]);
        assert_eq!(class(&analysis, "Box").cbo, 0, "{file}");
    }
}

#[test]
fn test_csharp_target_typed_new_counts_as_construction() {
    let source = "class Part {}\n\nclass Factory {\n    Part Make() { return new(); }\n}\n";
    let analysis = analyze(&[("Factory.cs", source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
}

#[test]
fn test_csharp_target_typed_new_into_a_nullable_value_type_is_not_a_construction() {
    let cases = [
        (
            "struct.cs",
            "struct Part {\n    public Part() {}\n}\n\nclass Factory {\n    Part? Make() => new();\n}\n",
            1,
        ),
        (
            "unknown.cs",
            "class Factory {\n    Part? Make() => new();\n}\n",
            1,
        ),
        (
            "class.cs",
            "class Part {}\n\nclass Factory {\n    Part? Make() => new();\n}\n",
            2,
        ),
    ];
    let mut failed = Vec::new();
    for (file, source, rfc) in cases {
        let analysis = analyze(&[(file, source)]);
        if class(&analysis, "Factory").rfc != rfc {
            failed.push(file);
        }
    }
    assert!(failed.is_empty(), "wrong rfc: {failed:?}");
}

#[test]
fn test_csharp_target_typed_new_under_a_type_parameter_abstains() {
    let cases = [
        "class Part {}\n\nclass Factory<Part> where Part : struct {\n    Part? Make() => new();\n}\n",
        "class Part {}\n\nclass Factory<Part> where Part : new() {\n    Part Make() => new();\n}\n",
        "class Part {}\n\nclass Factory {\n    Part Make<Part>() where Part : new() => new();\n}\n",
    ];
    let mut failed = Vec::new();
    for (position, source) in cases.iter().enumerate() {
        let analysis = analyze(&[("Factory.cs", source)]);
        if class(&analysis, "Factory").rfc != 1 {
            failed.push(position);
        }
    }
    assert!(
        failed.is_empty(),
        "constructed a type parameter: {failed:?}"
    );
}

fn csharp_target_typed_new_in_a_class_with_many_methods_is_linear_at(
    size: usize,
) -> std::time::Duration {
    let methods = size as u32;
    let mut source = String::from("class Part {}\n\nclass Factory<T> {\n");
    for index in 0..methods {
        source.push_str(&format!(
            "    void Make{index}() {{ Part part = new(); }}\n"
        ));
    }
    source.push_str("}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, methods + 1);
    started.elapsed()
}

#[test]
fn test_csharp_target_typed_new_in_a_class_with_many_methods_is_linear() {
    csharp_target_typed_new_in_a_class_with_many_methods_is_linear_at(2_000);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_target_typed_new_in_a_class_with_many_methods_is_linear() {
    let elapsed = csharp_target_typed_new_in_a_class_with_many_methods_is_linear_at(30_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

fn csharp_target_typed_new_in_a_class_with_many_members_at(
    size: usize,
    member: &str,
) -> std::time::Duration {
    let mut source = String::from("class Part {}\n\nclass Factory<T> {\n");
    for index in 0..size {
        source.push_str(&member.replace("{n}", &index.to_string()));
        source.push('\n');
    }
    source.push_str("}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 1);
    started.elapsed()
}

const FIELD_WITH_NEW: &str = "    Part part{n} = new();";
const PROPERTY_WITH_NEW: &str = "    Part Part{n} { get; } = new();";

#[test]
fn test_csharp_target_typed_new_in_fields_and_properties_is_linear() {
    csharp_target_typed_new_in_a_class_with_many_members_at(2_000, FIELD_WITH_NEW);
    csharp_target_typed_new_in_a_class_with_many_members_at(2_000, PROPERTY_WITH_NEW);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_target_typed_new_in_fields_is_linear() {
    let elapsed = csharp_target_typed_new_in_a_class_with_many_members_at(200_000, FIELD_WITH_NEW);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_target_typed_new_in_properties_is_linear() {
    let elapsed =
        csharp_target_typed_new_in_a_class_with_many_members_at(200_000, PROPERTY_WITH_NEW);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

fn csharp_many_returned_new_in_one_method_at(size: usize, header: &str, rfc: u32) -> Duration {
    let mut source = format!("class Part {{}}\n\nclass Factory {{\n    {header} {{\n");
    for _ in 0..size {
        source.push_str("        if (true) return new();\n");
    }
    source.push_str("        return null;\n    }\n}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, rfc, "{header}");
    started.elapsed()
}

type Duration = std::time::Duration;

#[test]
fn test_csharp_returned_new_in_one_method_depends_on_async() {
    csharp_many_returned_new_in_one_method_at(2_000, "Part Make()", 2);
    csharp_many_returned_new_in_one_method_at(2_000, "async Task<Part> Make()", 1);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_returned_new_in_one_method_is_linear() {
    let elapsed = csharp_many_returned_new_in_one_method_at(50_000, "Part Make()", 2);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

fn csharp_returned_new_in_a_method_with_many_attributes_at(size: usize) -> Duration {
    let mut source = String::from("class Part {}\n\nclass Factory {\n");
    for _ in 0..size {
        source.push_str("    [System.Obsolete]\n");
    }
    source.push_str("    Part Make() {\n");
    for _ in 0..size {
        source.push_str("        if (true) return new();\n");
    }
    source.push_str("        return null;\n    }\n}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
    started.elapsed()
}

#[test]
fn test_csharp_returned_new_in_a_method_with_many_attributes() {
    csharp_returned_new_in_a_method_with_many_attributes_at(2_000);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_returned_new_in_a_method_with_many_attributes_is_linear() {
    let elapsed = csharp_returned_new_in_a_method_with_many_attributes_at(20_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

fn csharp_target_typed_new_in_deeply_nested_blocks_is_linear_at(
    size: usize,
) -> std::time::Duration {
    let depth = size;
    let mut source = String::from("class Part {}\n\nclass Factory<T> {\n    void Make() {\n");
    for _ in 0..depth {
        source.push_str("{ Part part = new();\n");
    }
    source.push_str(&"}".repeat(depth));
    source.push_str("\n    }\n}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
    started.elapsed()
}

#[test]
fn test_csharp_target_typed_new_in_deeply_nested_blocks_is_linear() {
    csharp_target_typed_new_in_deeply_nested_blocks_is_linear_at(2_000);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_target_typed_new_in_deeply_nested_blocks_is_linear() {
    let elapsed = csharp_target_typed_new_in_deeply_nested_blocks_is_linear_at(5_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

fn csharp_returned_new_in_deeply_nested_blocks_is_linear_at(size: usize) -> std::time::Duration {
    let depth = size;
    let mut source = String::from("class Part {}\n\nclass Factory {\n    Part Make() {\n");
    for _ in 0..depth {
        source.push_str("{ if (true) return new();\n");
    }
    source.push_str(&"}".repeat(depth));
    source.push_str("\n    }\n}\n");
    let started = std::time::Instant::now();
    let analysis = analyze(&[("Factory.cs", &source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
    started.elapsed()
}

#[test]
fn test_csharp_returned_new_in_deeply_nested_blocks_is_linear() {
    csharp_returned_new_in_deeply_nested_blocks_is_linear_at(2_000);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_csharp_returned_new_in_deeply_nested_blocks_is_linear() {
    let elapsed = csharp_returned_new_in_deeply_nested_blocks_is_linear_at(5_000);
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
}

#[test]
fn test_csharp_qualified_type_is_not_hidden_by_a_type_parameter() {
    let source = "namespace Repo {\n    class Part {}\n}\n\nclass Factory<Part> where Part : struct {\n    Repo.Part? Make() => new();\n}\n";
    let analysis = analyze(&[("Factory.cs", source)]);
    assert_eq!(class(&analysis, "Factory").rfc, 2);
}

#[test]
fn test_csharp_nullable_target_typed_new_is_decided_by_the_repository_kinds() {
    let factory = "class Factory {\n    Part? Make() => new();\n}\n";
    let cases = [
        ("class Part {}\n", 2),
        ("record Part(int X);\n", 2),
        ("struct Part {}\n", 1),
        ("record struct Part(int X);\n", 1),
        ("class Part {}\nstruct Part2 {}\n", 2),
    ];
    let mut failed = Vec::new();
    for (part, rfc) in cases {
        let analysis = analyze(&[("Part.cs", part), ("Factory.cs", factory)]);
        if class(&analysis, "Factory").rfc != rfc {
            failed.push(part);
        }
    }
    assert!(failed.is_empty(), "wrong rfc: {failed:?}");
}

#[test]
fn test_csharp_target_typed_new_has_the_range_of_the_new_expression() {
    let source = "class Part {}\n\nclass Factory {\n    Part Make()\n    {\n        return new();\n    }\n}\n";
    let read = |_: &Path| Ok(source.as_bytes().to_vec());
    let list = |_: &Path| -> Vec<PathBuf> { Vec::new() };
    let files = vec![PathBuf::from("Factory.cs")];
    let index = CodeIndex::build(Path::new("."), &files, &read, &list);
    let constructions: Vec<_> = index.files[0]
        .references
        .iter()
        .filter(|reference| reference.name == "Part")
        .collect();
    assert_eq!(constructions.len(), 1);
    assert_eq!(constructions[0].name_range.start_line, 6);
    assert_eq!(constructions[0].name_range.start_column, 15);
}

#[test]
fn test_csharp_target_typed_new_reads_the_declared_type() {
    let declared = [
        "Part Make() => new();",
        "void Make() { Part part = new(); }",
        "Part? Make() { return new(); }",
    ];
    for member in declared {
        let source = format!("class Part {{}}\n\nclass Factory {{\n    {member}\n}}\n");
        let analysis = analyze(&[("Factory.cs", &source)]);
        assert_eq!(class(&analysis, "Factory").rfc, 2, "{member}");
    }
    let abstained = [
        "async Task<Part> Make() { return new(); }",
        "Part Make(Part other) { return other ?? new(); }",
    ];
    for member in abstained {
        let source = format!("class Part {{}}\n\nclass Factory {{\n    {member}\n}}\n");
        let analysis = analyze(&[("Factory.cs", &source)]);
        assert_eq!(class(&analysis, "Factory").rfc, 1, "{member}");
    }
}

/// The depth, the number of children, and the line of each class of a name,
/// in the order of the files and of the lines.
fn hierarchy_of(analysis: &Analysis, name: &str) -> Vec<(u32, u32)> {
    let mut found: Vec<&ClassMetrics> = analysis
        .classes
        .iter()
        .filter(|class| class.class_name == name)
        .collect();
    found.sort_by_key(|class| (class.file.clone(), class.start_line));
    found.iter().map(|class| (class.dit, class.noc)).collect()
}

/// `Result` and `Result<T>` are two types. The number of type arguments of a
/// base selects one of them.
#[test]
fn test_the_number_of_type_parameters_selects_a_csharp_base() {
    let result = [
        ("a.cs", "namespace N;\npublic class Result {}\n"),
        ("b.cs", "namespace N;\npublic class Result<T> : Result {}\n"),
        ("c.cs", "namespace N;\npublic class Err : Result<int> {}\n"),
        ("d.cs", "namespace N;\npublic class Plain : Result {}\n"),
        (
            "e.cs",
            "namespace N;\npublic class Full : N.Result<System.Collections.Generic.List<int>> {}\n",
        ),
        (
            "f.cs",
            "namespace N;\npublic class First(int a) : Result<int>(a), IDisposable {}\n",
        ),
    ];
    let one_file: String = std::iter::once("namespace N;\n".to_string())
        .chain(
            result
                .iter()
                .map(|(_, text)| text.replace("namespace N;\n", "")),
        )
        .collect();
    for analysis in [analyze(&result), analyze(&[("a.cs", one_file.as_str())])] {
        assert_eq!(hierarchy_of(&analysis, "Result"), [(0, 2), (1, 3)]);
        assert_eq!(hierarchy_of(&analysis, "Err"), [(2, 0)]);
        assert_eq!(hierarchy_of(&analysis, "Plain"), [(1, 0)]);
        assert_eq!(hierarchy_of(&analysis, "Full"), [(2, 0)]);
        assert_eq!(hierarchy_of(&analysis, "First"), [(2, 0)]);
    }

    let gen = [
        ("a.cs", "class Gen<T> {}\n"),
        ("b.cs", "class Gen {}\n"),
        ("c.cs", "class D1 : Gen<int> {}\n"),
        ("d.cs", "class D2 : Gen {}\n"),
    ];
    let one_file: String = gen.iter().map(|(_, text)| *text).collect();
    for analysis in [analyze(&gen), analyze(&[("a.cs", one_file.as_str())])] {
        assert_eq!(hierarchy_of(&analysis, "Gen"), [(0, 1), (0, 1)]);
        assert_eq!(hierarchy_of(&analysis, "D1"), [(1, 0)]);
        assert_eq!(hierarchy_of(&analysis, "D2"), [(1, 0)]);
    }
}

/// A callback without a name and a branch are not a part of the path of a
/// class. Two classes with one name in them are two classes.
#[test]
fn test_two_classes_with_one_name_in_one_file_have_two_hierarchies() {
    let js = "class Base {}\nit('a', () => { class Foo extends Base {} });\nit('b', () => { class Foo {} });\nit('c', function () { class Foo {} });\n";
    let python =
        "class Base: pass\nif True:\n    class Foo(Base): pass\nelse:\n    class Foo: pass\n";
    for file in ["a.js", "a.jsx", "a.ts", "a.tsx"] {
        let analysis = analyze(&[(file, js)]);
        assert_eq!(hierarchy_of(&analysis, "Foo"), [(1, 0), (0, 0), (0, 0)]);
        assert_eq!(hierarchy_of(&analysis, "Base"), [(0, 1)]);
    }
    let analysis = analyze(&[("a.py", python)]);
    assert_eq!(hierarchy_of(&analysis, "Foo"), [(1, 0), (0, 0)]);
}

/// The namespace of the class, one that contains it, and the `using`
/// directives of the file and of the project give the types of a name.
#[test]
fn test_a_csharp_base_is_a_visible_type() {
    let controller = "namespace App.Tests { class Controller {} }\n";
    let noc = |home: &str| {
        let analysis = analyze(&[("Home.cs", home), ("Tests.cs", controller)]);
        depth_and_children(&analysis, "Tests.cs", "Controller").1
    };
    assert_eq!(noc("namespace App.Web { class Home : Controller {} }\n"), 0);
    assert_eq!(noc("class Home : Controller {}\n"), 0);
    for home in [
        "namespace App.Tests { class Home : Controller {} }\n",
        "namespace App.Tests.Deep;\nclass Home : Controller {}\n",
        "using App.Tests;\nnamespace App.Web { class Home : Controller {} }\n",
        "global using App.Tests;\nnamespace App.Web { class Home : Controller {} }\n",
        "namespace App.Web { using Tests; class Home : Controller {} }\n",
        "namespace App.Web { class Home : Tests.Controller {} }\n",
        "namespace App.Web { class Home : App.Tests.Controller {} }\n",
        "namespace App.Web { class Home : global::App.Tests.Controller {} }\n",
        "using Base = App.Tests.Controller;\nnamespace App.Web { class Home : Base {} }\n",
    ] {
        assert_eq!(noc(home), 1, "{home}");
    }

    let global = "global using App.Tests;\n";
    let home = "namespace App.Web { class Home : Controller {} }\n";
    let analysis = analyze(&[
        ("Usings.cs", global),
        ("Home.cs", home),
        ("Tests.cs", controller),
    ]);
    assert_eq!(
        depth_and_children(&analysis, "Tests.cs", "Controller"),
        (0, 1)
    );
}

/// The package of a Java class and the namespace of a PHP class, with the
/// imports of the file, give the types of a name.
#[test]
fn test_a_java_and_a_php_base_is_a_visible_type() {
    let java = |uses: &str| {
        let analysis = analyze(&[
            ("ui/Handler.java", "package ui;\npublic class Handler {}\n"),
            ("app/W.java", uses),
        ]);
        depth_and_children(&analysis, "ui/Handler.java", "Handler").1
    };
    assert_eq!(java("package app;\nclass W extends Handler {}\n"), 0);
    assert_eq!(
        java("package app;\nimport android.os.Handler;\nclass W extends Handler {}\n"),
        0
    );
    for uses in [
        "package ui;\nclass W extends Handler {}\n",
        "package app;\nimport ui.Handler;\nclass W extends Handler {}\n",
        "package app;\nimport ui.*;\nclass W extends Handler {}\n",
        "package app;\nclass W extends ui.Handler {}\n",
    ] {
        assert_eq!(java(uses), 1, "{uses}");
    }

    let php = |uses: &str| {
        let analysis = analyze(&[
            ("a.php", "<?php\nnamespace Shop\\Ui;\nclass Handler {}\n"),
            ("b.php", uses),
        ]);
        depth_and_children(&analysis, "a.php", "Handler").1
    };
    assert_eq!(
        php("<?php\nnamespace App;\nclass W extends Handler {}\n"),
        0
    );
    assert_eq!(php("<?php\nclass W extends \\Handler {}\n"), 0);
    for uses in [
        "<?php\nnamespace Shop\\Ui;\nclass W extends Handler {}\n",
        "<?php\nnamespace App;\nuse Shop\\Ui\\Handler;\nclass W extends Handler {}\n",
        "<?php\nnamespace App;\nuse Shop\\Ui\\Handler as H;\nclass W extends H {}\n",
        "<?php\nnamespace App;\nuse Shop\\Ui;\nclass W extends Ui\\Handler {}\n",
        "<?php\nnamespace App;\nclass W extends \\Shop\\Ui\\Handler {}\n",
        "<?php\nnamespace Shop;\nclass W extends Ui\\Handler {}\n",
    ] {
        assert_eq!(php(uses), 1, "{uses}");
    }
}

/// The declarations of a TypeScript interface in one file are one interface.
#[test]
fn test_the_declarations_of_a_typescript_interface_are_one_base() {
    let source = "interface Shape { a(): void }\ninterface Shape { b(): void }\ninterface Round extends Shape {}\nclass Tool {}\ninterface Tool { c(): void }\nclass Saw extends Tool {}\n";
    let analysis = analyze(&[("a.ts", source)]);
    let saw = hierarchy_of(&analysis, "Saw");
    assert_eq!(saw, [(1, 0)]);
}

/// The body of a class can name a nested type that the class inherits. The
/// inherited type hides a type of the package or of the namespace.
#[test]
fn test_a_base_can_be_an_inherited_nested_type() {
    let hierarchy = |sources: &[(&str, &str)], names: &[&str]| -> Vec<(u32, u32)> {
        let analysis = analyze(sources);
        let of = |name: &&str| {
            let found = class(&analysis, name);
            (found.dit, found.noc)
        };
        names.iter().map(of).collect()
    };
    let java = "class Root {}\nclass Mid extends Root {}\nclass Base { static class Handler extends Mid {} }\nclass Sub extends Base { static class Mine extends Handler {} static class Qual extends Base.Handler {} }\n";
    assert_eq!(
        hierarchy(&[("A.java", java)], &["Handler", "Mine", "Qual"]),
        [(2, 2), (3, 0), (3, 0)]
    );
    let csharp = "class R {}\nclass Bas { public class Hand : R {} }\nclass Su : Bas { class Min : Hand {} class Qua : Bas.Hand {} }\n";
    assert_eq!(
        hierarchy(&[("a.cs", csharp)], &["Hand", "Min", "Qua"]),
        [(1, 2), (2, 0), (2, 0)]
    );

    // A qualifier can be a subclass, and a subclass can be far from the base.
    let java = "class Root {}\nclass Base { static class Handler extends Root {} }\nclass Sub extends Base {}\nclass Low extends Sub { class Deep { class Mine extends Handler {} } }\nclass Other extends Sub.Handler {}\n";
    assert_eq!(
        hierarchy(&[("A.java", java)], &["Handler", "Mine", "Other"]),
        [(1, 2), (2, 0), (2, 0)]
    );
    let csharp = "class R {}\nclass Bas<T> { public class Hand : R {} public class Hand<U> {} }\nclass Su : Bas<int> {}\nclass Low : Su { class Deep { class Min : Hand {} } }\nclass Oth : Su.Hand {}\nclass Gen : Bas<int>.Hand {}\n";
    assert_eq!(
        hierarchy(&[("a.cs", csharp)], &["Min", "Oth", "Gen"]),
        [(2, 0), (2, 0), (2, 0)]
    );

    // An inherited type comes before a type of the package, and an import of
    // the class and a full name give the class.
    let base = "package p;\npublic class Base { public static class Handler { } private static class Hidden { } static class Near { } }\n";
    for (file, text) in [
        ("q/Sub.java", "package q;\nimport p.Base;\nclass Sub extends Base { static class Mine extends Handler {} }\n"),
        ("q/Sub.java", "package q;\nimport p.*;\nclass Sub extends Base { static class Mine extends Sub.Handler {} }\n"),
        ("q/Sub.java", "package q;\nclass Sub extends p.Base { static class Mine extends q.Sub.Handler {} }\n"),
        ("q/Sub.java", "package q;\nimport x.Handler;\nclass Sub extends p.Base { static class Mine extends Handler {} }\n"),
    ] {
        let top = ("q/Handler.java", "package q;\nclass Handler {}\n");
        let analysis = analyze(&[("p/Base.java", base), top, (file, text)]);
        assert_eq!(depth_and_children(&analysis, "p/Base.java", "Handler"), (0, 1), "{text}");
        assert_eq!(depth_and_children(&analysis, "q/Handler.java", "Handler"), (0, 0), "{text}");
    }
    let base = "namespace P;\npublic class Base { public class Handler { } class Hidden { } }\n";
    for text in [
        "using P;\nnamespace Q;\nclass Sub : Base { class Mine : Handler {} }\n",
        "namespace Q;\nclass Sub : P.Base { class Mine : Q.Sub.Handler {} }\n",
        "namespace Q;\nclass Sub : global::P.Base { class Mine : global::Q.Sub.Handler {} }\n",
    ] {
        let top = ("h.cs", "namespace Q;\nclass Handler {}\n");
        let analysis = analyze(&[("b.cs", base), top, ("s.cs", text)]);
        assert_eq!(
            depth_and_children(&analysis, "b.cs", "Handler"),
            (0, 1),
            "{text}"
        );
        assert_eq!(
            depth_and_children(&analysis, "h.cs", "Handler"),
            (0, 0),
            "{text}"
        );
    }

    // A subclass does not inherit a type that it cannot use.
    let base = "package p;\npublic class Base { public static class Handler { } private static class Hidden { } static class Near { } }\n";
    for name in ["Hidden", "Near"] {
        let text = format!("package q;\nclass Sub extends p.Base {{ static class Mine extends {name} {{}} }}\nclass {name} {{}}\n");
        let analysis = analyze(&[("p/Base.java", base), ("q/Sub.java", &text)]);
        assert_eq!(depth_and_children(&analysis, "p/Base.java", name), (0, 0));
        assert_eq!(depth_and_children(&analysis, "q/Sub.java", name), (0, 1));
    }
    let text = "class Base { class Hidden {} }\nclass Hidden {}\nclass Sub : Base { class Mine : Hidden {} }\n";
    let analysis = analyze(&[("a.cs", text)]);
    assert_eq!(hierarchy_of(&analysis, "Hidden"), [(0, 0), (0, 1)]);
}

/// Invalid source can make a cycle of types. The search ends.
#[test]
fn test_a_cycle_of_inherited_nested_types_ends() {
    let java = "class A extends B.In { static class In extends C {} }\nclass B extends A.In { static class In extends C {} }\nclass C extends A { static class Out extends In {} static class In extends Out {} }\n";
    assert_eq!(analyze(&[("A.java", java)]).classes.len(), 7);
    let csharp = "class A : B.In { public class In : C {} }\nclass B : A.In { public class In : C {} }\nclass C : A { public class Out : In {} public class In : Out {} }\n";
    assert_eq!(analyze(&[("a.cs", csharp)]).classes.len(), 7);
}

/// The SDK makes a `global using` directive from each `Using` item of the
/// project, also from an item of the nearest `Directory.Build.props` file.
#[test]
fn test_a_using_item_of_a_csharp_project_gives_a_base() {
    let core = "namespace My.Core;\npublic class Root {}\npublic class Entity : Root {}\n";
    let app = "namespace My.App;\nclass Order : Entity {}\n";
    let item = |attributes: &str| {
        format!("<Project><ItemGroup><Using {attributes} /></ItemGroup></Project>")
    };
    let using = item("Include=\"My.Core\"");
    const EMPTY: &str = "<Project Sdk=\"Microsoft.NET.Sdk\"></Project>";
    // A base that is not found is a root, thus the depth is 1.
    let depth = |projects: &[(&str, &str)]| {
        let mut sources = vec![("Core/e.cs", core), ("App/o.cs", app)];
        sources.extend(projects);
        let analysis = analyze(&sources);
        let order = depth_and_children(&analysis, "App/o.cs", "Order").0;
        let entity = depth_and_children(&analysis, "Core/e.cs", "Entity").1;
        (order, entity)
    };
    fn own(text: &str) -> [(&str, &str); 2] {
        [("Core/Core.csproj", EMPTY), ("App/App.csproj", text)]
    }
    assert_eq!(depth(&own(&using)), (2, 1));
    for attributes in [
        "Include=\"My.Core\" Static=\"true\"",
        "Include=\"My.Core\" Alias=\"Core\"",
        "Include=\"My.Core\" Condition=\"true\"",
    ] {
        let text = item(attributes);
        assert_eq!(depth(&own(&text)), (1, 0), "{attributes}");
    }
    // The item of a different project does not apply.
    let other = [
        ("Core/Core.csproj", using.as_str()),
        ("App/App.csproj", EMPTY),
    ];
    assert_eq!(depth(&other), (1, 0));
    // The nearest properties file applies to each project below it.
    let inherited = [
        ("Directory.Build.props", using.as_str()),
        ("App/App.csproj", EMPTY),
    ];
    assert_eq!(depth(&inherited), (2, 1));
    let nearer = [
        ("Directory.Build.props", using.as_str()),
        ("App/Directory.Build.props", EMPTY),
        ("App/App.csproj", EMPTY),
    ];
    assert_eq!(depth(&nearer), (1, 0));
    let removed = item("Remove=\"My.Core\"");
    let removed = [
        ("Directory.Build.props", using.as_str()),
        ("App/App.csproj", &removed),
    ];
    assert_eq!(depth(&removed), (1, 0));
}

/// A nested type is not in scope at the base clause of a class outside its
/// container. The import, or the type of the module, is the base.
#[test]
fn test_a_nested_type_that_is_not_in_scope_is_not_a_base() {
    let children = |sources: &[(&str, &str)], name: &str| {
        let analysis = analyze(sources);
        let of = |file: &str| {
            let mut found: Vec<u32> = analysis
                .classes
                .iter()
                .filter(|class| class.file == file && class.class_name == name)
                .map(|class| class.noc)
                .collect();
            found.sort_unstable();
            found
        };
        sources.iter().map(|(file, _)| of(file)).collect::<Vec<_>>()
    };
    let none: Vec<u32> = Vec::new();
    // The other file has the base.
    for (user, base) in [
        (
            ("a.py", "from base import Config\nclass App(Config):\n    pass\nclass Model:\n    class Config:\n        pass\n"),
            ("base.py", "class Config:\n    pass\n"),
        ),
        (
            ("y/K.java", "package y;\nimport x.Config;\nclass K extends Config {}\nclass Other { static class Config {} }\n"),
            ("x/Config.java", "package x;\npublic class Config {}\n"),
        ),
        (
            ("a.ts", "import { Config } from \"./b\";\nclass K extends Config {}\nnamespace N { export class Config {} }\n"),
            ("b.ts", "export class Config {}\n"),
        ),
        (
            ("a.tsx", "import { Config } from \"./b\";\nclass K extends Config {}\nnamespace N { export class Config {} }\n"),
            ("b.ts", "export class Config {}\n"),
        ),
        (
            ("a.js", "import { Config } from \"./b.js\";\nclass K extends Config {}\nfunction make() { class Config {} return Config; }\n"),
            ("b.js", "export class Config {}\n"),
        ),
        (
            ("a.cpp", "#include \"b.h\"\nclass K : public Config {};\nstruct Model { struct Config {}; };\n"),
            ("b.h", "class Config {};\n"),
        ),
        (
            ("a.cs", "using Config = Lib.Config;\nclass K : Config {}\nclass Other { public class Config {} }\n"),
            ("b.cs", "namespace Lib { public class Config {} }\n"),
        ),
    ] {
        assert_eq!(children(&[user, base], "Config"), [[0], [1]], "{}", user.0);
    }
    // One file has both types.
    for (file, text) in [
        ("a.py", "class Config:\n    pass\nclass App(Config):\n    pass\nclass Model:\n    class Config:\n        pass\n"),
        ("a.ts", "class Config {}\nclass K extends Config {}\nnamespace N { export class Config {} }\n"),
        ("a.cpp", "class Config {};\nclass K : public Config {};\nstruct Model { struct Config {}; };\n"),
        ("A.java", "class Config {}\nclass K extends Config {}\nclass Other { static class Config {} }\n"),
        ("a.cs", "class Config {}\nclass K : Config {}\nclass Other { public class Config {} }\n"),
    ] {
        assert_eq!(children(&[(file, text)], "Config"), [[0, 1]], "{file}");
    }
    // The innermost scope gives the type. Python does not look in the class
    // around a class.
    for (file, text, expected) in [
        ("a.py", "class Config:\n    pass\nclass Model:\n    class Config:\n        pass\n    class Meta(Config):\n        pass\n", vec![0, 1]),
        ("b.py", "class Config:\n    pass\nclass Model:\n    class Config:\n        pass\n    class Meta:\n        class Low(Config):\n            pass\n", vec![0, 1]),
        ("a.ts", "class Config {}\nnamespace N { class Config {} namespace M { class K extends Config {} } }\n", vec![0, 1]),
        ("a.cpp", "class Config {};\nnamespace n { class Config {}; }\nnamespace n { class K : public Config {}; }\n", vec![0, 1]),
    ] {
        assert_eq!(children(&[(file, text)], "Config"), [expected], "{file}");
    }
    let hidden = "class Config:\n    pass\nclass Model:\n    class Config:\n        pass\n    class Meta:\n        class Low(Config):\n            pass\n";
    let analysis = analyze(&[("a.py", hidden)]);
    assert_eq!(hierarchy_of(&analysis, "Config")[0], (0, 1));
    // A class with the name of its imported base.
    let same = [
        (
            "a.py",
            "from base import Config\nclass Config(Config):\n    pass\n",
        ),
        ("base.py", "class Config:\n    pass\n"),
    ];
    assert_eq!(children(&same, "Config"), [[0], [1]]);
    // A later class with the same name extends the class before it.
    for (file, text) in [
        (
            "a.py",
            "class Config:\n    pass\nclass Config(Config):\n    pass\nclass Config(Config):\n    pass\n",
        ),
        (
            "a.ts",
            "function make() {\n  let Config = Outside;\n  Config = class {}\n  Config = class extends Config {}\n  Config = class extends Config {}\n}\n",
        ),
    ] {
        let analysis = analyze(&[(file, text)]);
        assert_eq!(
            hierarchy_of(&analysis, "Config"),
            [(0, 1), (1, 1), (2, 0)],
            "{file}"
        );
    }
    // The import is from outside the repository.
    let outside = "from lib import Config\nclass App(Config):\n    pass\nclass Model:\n    class Config:\n        pass\n";
    assert_eq!(
        children(&[("a.py", outside), ("b.py", "")], "Config"),
        [vec![0], none]
    );
}

/// WMC has the complexity of the functions of a class that are not methods.
/// The other metrics do not have them.
#[test]
fn test_wmc_has_the_accessors_of_a_class() {
    let source = "class Money {\n  int x;\n  public int A { get { if (x > 1) { return 1; } return 2; } set { if (value > 1 || value < 0) { x = 1; } } }\n  public int B => x > 1 ? 1 : 2;\n  public int Auto { get; set; }\n  public int this[int i] => i > 1 ? 1 : 2;\n  public int this[string s] { get { return s == null ? 1 : 2; } }\n  public static Money operator +(Money a, Money b) { if (a == null) { return b; } return a; }\n  public static implicit operator int(Money a) { return a == null ? 1 : 2; }\n  public event Handler Done { add { if (x > 1) { Add(value); } } remove { } }\n  void M() { }\n  interface I { int D => 1; }\n  enum E { One }\n}\n";
    let analysis = analyze(&[("a.cs", source)]);
    let money = class(&analysis, "Money");
    // The accessors have 2 + 3 + 2 + 2 + 2 + 2 + 2 + 2 + 1, and the method has 1.
    assert_eq!((money.wmc, money.nom, money.lcom), (19, 1, 1));
    assert_eq!(money.methods.len(), 1);
    assert_eq!(class(&analysis, "I").wmc, 1);

    let source = "<?php\nclass Box {\n  private int $n = 0;\n  public int $size { get { return $this->n > 1 ? 1 : 2; } set { if ($value > 1) { $this->n = $value; } } }\n  public int $short { get => $this->n; }\n  function m() { if ($this->n) { return 1; } return new class { public int $in { get => 1; } }; }\n}\n";
    let analysis = analyze(&[("a.php", source)]);
    let found = class(&analysis, "Box");
    assert_eq!((found.wmc, found.nom), (7, 1));
}
