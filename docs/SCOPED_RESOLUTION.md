# Scoped resolution: development proof

This PR advances lexical scope, import identity, and resolution provenance. It
does not implement a compiler type checker or a complete alias/re-export graph.

## Changes

- Function-body byte ranges constrain nested definitions to their enclosing
  function, including same-line source. The nearest visible nested definition
  shadows a file-level candidate.
- Top-level Rust `use ... as ...` and TS/JS named import aliases preserve both
  local and original names. An import in a function binds its name in that
  function only.
- Relative TS/JS imports resolve against the caller directory, not arbitrary
  files with the same basename. Source `.ts` for runtime `.js` imports and
  directory `index` files are recognized.
- `self`/`this` evidence retains the receiver and narrows candidates by the
  enclosing type name extracted by the parser. This is syntactic evidence,
  not runtime dispatch proof.
- New `lexical_scope`, `imported_alias`, and `enclosing_type` resolution bases
  disclose why a candidate was selected. Existing uncertainty is retained.

## Reproduction and results

The four initial regression tests failed on the parent before implementation.
Seven expanded tests now check shadowing, sibling invisibility, alias targets,
relative path collisions, enclosing-type hints, nested shadowing of imports,
and exclusion of block-local aliases. Location assertions distinguish same-name
targets; the edge benchmark alone cannot do that.

Eight source-reviewed development fixtures in `tests/fixtures/quality/scoped.json`
are scored with the existing harness (three repetitions, alternating order):

| Direct edges | Baseline | Candidate |
| --- | ---: | ---: |
| Correct | 1 | 7 |
| False | 1 | 0 |
| Missed | 6 | 0 |

Baseline is the archived `aa8aafe` binary whose hash is recorded in the previous
benchmark. PR #508 did not change its CLI graph semantics. Candidate hashes and
all case-level measurements are in `docs/benchmarks/scoped-*.json`.

```sh
cargo test --test scoped_resolution --test call_resolution
omen -f json benchmark --baseline /path/to/baseline \
  --candidate /path/to/candidate --baseline-label aa8aafe \
  --candidate-label scoped-resolution --corpus tests/fixtures/quality/scoped.json \
  --repetitions 3 --enforce
```

Repeat with `corpus.json` and `real.json` for existing regression protection.
Tests are development evidence, not independent held-out accuracy. Arbitrary
receiver types, namespace-qualified type identity, lexical variables/parameters,
conditional rebinding, wildcard/default imports, re-exports, Go package aliases,
Ruby dynamic constants, reflection and overload/trait dispatch remain incomplete.
Signatures and graph evidence can still contain unresolved or incorrect candidates;
never interpret absent edges as proof of change safety.

## Rust workspaces, `cfg` twins, and a wrapped `self`

The index reads each `Cargo.toml` file as TOML data. It does not run `cargo`,
and it does not read the lockfile.

### Crates

The manifest gives the root file of each crate of a package:

- The library is the file of `[lib] path`, or `src/lib.rs`.
- Each `path` of `[[bin]]`, `[[example]]`, `[[test]]`, and `[[bench]]` is a root.
- `src/main.rs`, the build script, and each file in `src/bin`, `examples`,
  `tests`, and `benches` is a root. A key such as `autobins = false` stops this
  rule for its directory.

A root file has its child modules in its own directory, for each name of the
root file. Thus `mod command;` in `src/util.rs` is `src/command.rs` when
`[lib] path` is `src/util.rs`. `crate::` in a module names that root file.

The first name of a path can be the name of a crate. The manifest nearest to
the file tells which crate it is:

| The manifest has | The name refers to |
| --- | --- |
| The name as its own library | The library of the package, also from its binary |
| A dependency with `path` | The library of the package in that directory |
| A dependency with `workspace = true` | The entry of `[workspace.dependencies]` in the workspace manifest |
| A dependency that a `[patch]` table gives a `path` | The library of the package in that directory |
| A dependency without a directory | A crate outside the repository: the status is `external` |
| A dependency whose package has a different `[lib] name` | The library of that package, by the name of the library |
| No dependency with the name | No crate: the call has no edge from this rule |

The key of a dependency is the name in the source, also when `package` gives a
different package. A name has `_` for `-`. A crate of the repository that the
manifest does not make a dependency is not a target, also when it has the name.
A dependency whose directory is not in the index gives no edge and is not
`external`.

One case uses the name of a package as evidence. A dependency has
`workspace = true`, and the index does not have the `[workspace.dependencies]`
table. Then the one package of the repository with that library name is the
target. Two packages with the name give no target.

### Paths, types, and modules

- A path that names a module file or a crate comes before a type that has the
  last name of the path. A module in a file of a different crate can have the
  name of a crate, and it is not the target.
- `kit::Type::method` resolves only when the module file of `kit` defines
  `Type`, or exports it again with `pub use`, also with a wildcard.
- A type can come from a wildcard import. The module of the import defines the
  type, or exports it again, as a prelude does.
- The first name of a path can be a module in the file. Thus
  `use perf as backend;` and `use perf::reset;` resolve to `mod perf { ... }`
  of the file. A crate or a function with the same name is not the target.
- Two imports of one type in one file give one type.

### `cfg` twins

Rust permits two definitions of one function when `cfg` attributes make sure
that no build has the two. The index keeps the two symbols: `extract_zip` and
`extract_zip~2`. A call that finds only such definitions has an edge to each of
them. The status is `unique_candidate`, and the basis is the basis of the rule
that found them.

The definitions are twins only when all these conditions are true:

- They are in one file, with one name, one kind, and one container path.
- Each definition has a `#[cfg(...)]` attribute, on itself or on an item that
  contains it.
- No two definitions have the same `cfg` text.
- The `impl` blocks that contain them have the same text before the body.

The last condition keeps `impl A for T` and `impl B for T` apart, because one
build can have the two. A call that finds a twin and a different definition
stays `ambiguous`. A candidate that has only the name gets no edge from this rule.

An entry point `main` with twins is one entry point. Its symbol is the first
twin in the file, and a path starts only at that twin. A sink that only a
later twin reaches has no path from this entry point.

### A local name that holds `self` in a wrapper

A method call on a local name resolves as a call on `self` when the first
value of the name is one of these texts:

- `Arc::new(self)` and `Rc::new(self)`
- `Arc::clone(self)`, `Arc::clone(&self)`, and the same forms of `Rc`
- `self.clone()`

The basis is `enclosing_type`. The rule reads the text of the `let` statement.
It does not infer a type. The rule does not apply in these two cases:

- The file can see a type of the repository that has the name of the wrapper.
- The enclosing type has no member with the name of the call.

### Measured results

The baseline is `main` at `0d77c1d`. The two binaries are release builds. The
numbers are the `resolution_summary` of `omen -f json impact`.

| Repository | Call sites | Edges before | Edges after |
| --- | ---: | ---: | ---: |
| zed-industries/zed at `df5cf7b` | 706,551 | 108,911 | 209,543 |
| omen at `0d77c1d` | 47,233 | 12,784 | 12,878 |
| BurntSushi/ripgrep at `3fce3b5` | 14,836 | 6,362 | 6,421 |

These repositories are development data, not a held-out evaluation.

- A comparison of the edges of each call site on zed gave 111,283 new edges
  and 10,165 edges that the baseline had and that are not there now.
- 9,753 of these were edges to a test fixture of a lint tool that defines a
  second `gpui` crate. The baseline selected its types by name.
- 401 went to a method of a trait implementation in a different crate. The
  call now has an edge to the method of the type itself.
- 8 had a receiver of a different type, and the call has no edge now.
- 3 were correct edges, and the call has no edge now. Two calls of
  `TextSummary::from` find two `From` implementations. One call finds a
  function that has a twin in a different file.
- On omen and on ripgrep, no edge of the baseline is absent.
- An author read 40 of the 80,408 new edges between crates of zed: each
  2,010th edge in sorted order. The target was correct for each of the 40.
  This is a sample, and it is not a measurement of all edges.
- The entry points of zed go from 162 to 156, because six `main` functions
  have a twin. One path from a twin of `main` to a sink in that twin is absent.
- The paired benchmark gave no change on `corpus.json` (28 cases),
  `scoped.json` (8 cases), and `real.json` (42 cases). These corpora have no
  workspace case, thus they show no gain.
- The processor time of `omen impact` on zed was 21.3 s before and 22.5 s
  after: the median of seven runs on a host with other work.

### Limits

- A path through a module in the file after the name of a crate, such as
  `util::inner::run` with `mod inner { ... }` in the root file, does not resolve.
- A wildcard import of such a module, as `use kit::prelude::*` with
  `mod prelude { ... }` in the root file, gives each name that the root file
  exports. The index does not limit the names to the names of that module.
- An import and a crate can have one name in the two namespaces of Rust, as
  `use languages::language;` and the crate `language` have. A path that starts
  with that name then reads the import, and it can stay without a target.
- `#[path = "..."]` on a `mod` item, `extern crate ... as`, and a re-export of
  a crate with a new name are not read.
- A twin in a different file, as `#[cfg(unix)] mod imp;` with two files gives,
  is not a twin for the index.
- A type has the methods that its traits define with a body. A trait that a
  blanket `impl<T> Trait for T` implements gives no method to a type.

## Go packages, embedded fields, and interfaces

### Rules

- A Go qualifier of a type is always the name of an imported package. When
  no import of the file has the qualifier as its name, the package is not in
  the repository, and the type is not a repository type.
- A struct has the methods and the fields of each field that it embeds. An
  interface has the methods of each interface that it embeds. Two embedded
  types at one depth with the same method make the call ambiguous.
- A `_test.go` file is not a part of the package that an import gives. Only
  a test file of the same directory sees it, and a `_test` package is a
  different package. A bare name follows the same rules.
- `f[T](x)` with one argument has the syntax of a conversion to a generic
  type. It is a call of `f`. A name that is a type gives no edge.
- Only a local name, an import, or a definition of the package hides a Go
  builtin. A call of a predeclared type, as `string(x)`, is external.
- Go has no extension methods. A call on a value of a type of an external
  package is external, also when a repository method has the name.

### Calls through an interface

A call on a value whose declared type is a Go interface of the repository
gives no edge. The syntax does not tell the dynamic type, and a wrong edge
is worse than no edge. The call is ambiguous, with the basis
`implementation`. The candidates are:

- The method of the interface.
- The method of each repository type that implements the interface.

A type implements the interface when it has each method name of the
interface: its own method, or a method that an embedded field promotes.
An embedded interface of the repository gives the methods that it declares.
The rule does not compare the signatures, and an embedded interface outside the
repository adds no name. Thus the candidates can include a type that the
compiler does not accept. The argument types and the `cfg` twins do not
select one candidate. Dead code counts each candidate as used.

Dead code also keeps a method alive when its type has each method name of an
interface of the repository that has the name of the method.

### Limits

- tree-sitter-go 0.25.0 does not parse a method with type parameters, as
  Go 1.27 permits: `func (f *Flash) Error[T string | template.HTML](...)`.
  The method is not in the index, and the calls of it have no edge. The case
  `tests/fixtures/truth/go/generic_methods` and the ledger record this.
- `new(f())`, as Go 1.26 permits, has the syntax of a type. The call of `f`
  in it is not recorded.

## Local names, types of values, and callees

### Which name a call finds

- A name that a pattern binds is a local name, and it hides a function with the
  same name. This applies to a tuple, a destructuring declaration, a loop, a
  `match` or `case` arm, a closure parameter, `with ... as`, `except ... as`, a
  `catch` parameter, a Java `instanceof` or record pattern, a C# `is`, `out`, or
  `switch` pattern, a Go type switch, a range and a `select` case, and a C++
  structured binding. The name is visible only in its block.
- A function in a function value without a name, as in the callback of
  `describe`, has an edge from each call in the block of its name.
- Python `global name` gives an import of the name in a function to the file.
- An import in a function binds the name in that function. The nearest binding
  of a name gives the target. A Rust `use`, and a JavaScript or TypeScript
  `const` or `let` with `require()` or `await import()`, bind the name only in
  their block. A `var` binds it in the full function.
  When the same function also defines the name, as
  `except ImportError` does with a fallback, an import from outside the
  repository leaves the edge to the definition, and an import from the repository
  gives two candidates and no edge. When the function also gives the name a value
  other than `None`, or has a parameter with the name, the call has no edge.
- The names in the body of a Python class are visible in that body only. A method
  of the class finds the name of the module.
- C++ `::name()` starts at the global scope. It does not call a method or a
  function of a namespace, and `::a::name()` needs the full path. C++
  `using a::name;` in a function hides `name` in the scopes around its block.
  When the repository does not have `a::name`, the functions with the name are
  candidates without an edge, because the types of the arguments can select one.
- Python `import a.b` binds the name `a`, the package. `a.run()` calls a function
  of `a/__init__.py`, and `a.b.run()` calls a function of the module. A module is
  not a function.
- In Rust, `super` and `self` in an inline module start at that module.
- In Java, C#, and C++, a bare call finds the member of the nearest type around
  it that has the name. When a type between them has a parent class outside the
  repository, the member is only a candidate, because the parent class can have
  the name too. A C++ member hides a function of the namespace around its type.
  Java `Outer.this.name()` is a call on the object of `Outer`. A
  nested Ruby class does not get the methods of the class around it.
- The parameters of a callback in C and C++ are names of the callback. `code` in
  `void on(void (*done)(int code))` does not hide a function `code` in `on`.
- PHP does not compare the case of the names of functions, methods, and types.
  A name with the same case comes first. Two definitions whose names differ
  only in case give candidates and no edge.
- A PHP type has one full name. A `use` line gives the first name of the path, a
  leading `\` starts at the global namespace, and each other name starts at the
  namespace of the file. A type of the repository is the target only when its full
  name is equal, without the case. Thus `\PDO` is not `App\Db\PDO`.
- PHP `new class { ... }` names no type and gives no reference.

### The type of a value

- A value of a variable gives its type only when the full value is one call or
  one construction. `flag ? make() : other()` gives no type.
- In Python, Ruby, PHP, and ECMAScript, one function can bind a name many times. A
  use sees the last binding that always runs before it, and each binding between
  the two that can run. In a loop, it also sees the bindings that follow it in the
  loop. In a function value or an inner function, it sees all later bindings of the
  outer scope. A call of a member has an edge only when the types of all these
  bindings are known and give the same member. A null value, as `None`, gives no
  type and does not count. A use that sees more than 64 bindings has no type.
- A TypeScript name keeps its declared type, or the type of its first value. A
  later value with no known type does not change it. In Python, a value with no
  known type has the annotated type of the name.
- A variable that a Ruby block or a PHP function value makes is visible in that
  block or function value only.
- The name of `except Type as name` and of `rescue Type => name` has the type in
  its clause only.
- A type in a pattern, a cast, a conversion, or a type assertion gives the type
  of the receiver: `(value as Type).run()`, `((Type) value).run()`,
  `value.(*Type).Run()`, and `static_cast<Type *>(value)->run()`.
- A type parameter is not a type of the repository, also when the repository
  has a type with the name `T`. A call on a value of the type `T`, a call of
  `T::make()`, and `new T()` give no edge. This applies to Rust, Go, Java, C#,
  C++, and TypeScript, but the last two forms are values in TypeScript.
- When a method gives a type parameter of its containing type, the type argument
  of the receiver gives the type. `entry.remove()` with
  `fn remove(self) -> T` in `impl<T> Entry<T>` gives a `Handle` when the
  declared type of `entry` is `Entry<Handle>`. The receiver must be a local name
  with a declared type. A field or an expression gives no type.
- `with Type() as name` gives the type that `__enter__` returns. When the method
  returns `self`, this is the type itself.

### Base types

The name of a base type gives a type in this order:

1. The types of the scopes around the type that has the base clause, the
   innermost scope first. A nested type of a different scope is not in scope.
   Python code in a class does not see the names of the classes around it.
2. In Java and C#, a scope that is a type also has the nested types that it
   inherits. They come before the types of the next scope. `Sub.Handler` can
   name `Base.Handler`. A nested type that the subclass cannot use, such as a
   `private` one, is not inherited.
3. The imports of the file.
4. The other types that the file can see: the package or the namespace, the
   wildcard imports, and the global usings of a C# project.

A Python, JavaScript, or TypeScript class with the name of its base extends the
class with that name before it, and not itself.

When these rules give no type, a language without namespaces uses the types
with the name.

The global usings of a C# project are its `global using` directives and the
`Using` items of its `.csproj` file and of the nearest `Directory.Build.props`
file in the directory of the project or above it. `Remove` removes an item.
Omen does not evaluate MSBuild, and it does not read:

- An item with `Static` or `Alias`, because it does not give the types of a
  namespace.
- An item with a `Condition` on the item or on its group, and an item in
  `Choose` or in `Target`.
- A value with a property, a different item, or a wildcard.
- The items that an `Import`, `Directory.Build.targets`, or `ImplicitUsings`
  adds.

### Members of a type

- The parts of a C# `partial` type are one type. The parts are in one project
  and have one namespace, one name, the same containing types, and the same
  number of type parameters. Each declaration must have `partial`.
  `namespace Name;` and `namespace Name { }` are the same namespace.
- A method of a Rust `impl<T> Trait for T` or `for &mut T` is a member of the
  trait implementation and of no type `T`.
- A PHP type has the methods of the traits that it uses. The order is the
  methods of the type, of its traits, and of the base class. Two traits with one
  method give candidates and no edge.
- Ruby `alias` and `alias_method`, and PHP `use Logs { log as write; }`, define a
  method. A call of the second name has an edge to the method with the first name.
  In Ruby this is the method at the place of the alias: the last definition before
  the alias in the class body, then the definition in a different file that opens
  the class, and then the method of a parent. When more than one definition is
  possible, the edge stays on the alias. This is also so in a Ruby core class or
  module, as `Kernel`, when no definition is before the alias.
  Dead code does not report a second name. Ruby `define_method` with a literal
  name defines a method.
- Each name of a Go field declaration, as `a, b *Service`, is a field.
- A trait is not a parent class: the counts of children and of the inheritance
  depth do not include it.

### Callees and arguments

- The type arguments of a call are not a part of its name: `Make<int>()`,
  `make::<u8>()`, `Stack::<u8>::new()`, and `Make[int]()`. A C++ cast is not a call.
- A JSX element calls its component, a function or a class that the file defines
  or imports. An element with a plain name in lower case is an element of the
  host and gives no reference.
- A Java enum constant calls a constructor that the enum declares.
- A comment is not an argument. A parameter with a default value and a parameter
  for the rest of the arguments accept a range of argument counts. When two or
  more overloads accept a call, the types of the arguments select one of them, or
  the call is ambiguous.
- When the types do not select one overload, Java, C#, and C++ select the overload
  that has exactly the parameters of the call. The other overloads must have the
  same types at the positions of the arguments, and take the call only with a
  parameter for the rest of the arguments or, in C#, with a default value.
  Thus `info(text())` calls `info(String)` and not `info(String, Object...)`. In
  Java a parameter of the type `Object` takes each argument, thus `check(a, "b")`
  calls `check(Object, Object)` and not `check(Object, String, Object...)`. The
  call stays ambiguous when one argument at the place of the rest can be the
  array itself, when a C# argument has the name of its parameter, when the place
  of the call cannot use the exact overload in Java or C#, and, in C++, when the
  other overload has a default value or a C ellipsis.
- The type of a C and C++ parameter has the pointer, reference, and array marks
  of its declarator. Thus `pick(pointer)` selects `pick<int *>` and not `pick<int>`.
  The names of the parameters of a callback are not a part of its type:
  `void on(void (*done)(int code))` declares `void on(void (*)(int)) {}`.

### Limits

- The rules do not compute the type of an expression, and they do not apply an
  implicit conversion between argument types.
- `<Type as Trait>::name()` finds each method `name` of the type. When the type and
  the trait both define the name, the call is ambiguous.
- A Python `global` or `nonlocal` statement, a PHP parameter `&$name`, and a PHP
  `$first = &$second` can change a different variable. The rules do not follow
  such a change. They do follow `use (&$name)` of a PHP function value.
- A PHP `insteadof` clause selects no method: the call stays ambiguous.
- The cases `tests/fixtures/truth/*/name_binding` have these rules for each
  language that has the syntax.
