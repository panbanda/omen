# Test code

Omen has one rule that tells if a definition is test code. The rule is in
`src/index/test_code.rs`. The symbol extraction applies it in the same walk
that finds the symbols. Each analyzer reads the result from the shared index.

## The two questions

The rule answers two questions about a definition:

- Is it test code? Test code is code that only a test build or a test run uses.
- Is it a test entry? A test entry is a definition that a test tool calls: a
  test, a benchmark, a fixture, or a hook.

A symbol has one of three roles:

| Role | Meaning |
|---|---|
| `entry` | A test tool calls the definition. |
| `support` | The definition is in test code, and no test tool calls it by its syntax. |
| none | The definition is not test code. |

In the output, `is_test` is `true` for the roles `entry` and `support`.

## The rule for each language

The path of the file is the first source. A file is test code when its path
follows a test convention: a directory `test`, `tests`, `spec`, `specs`,
`__tests__`, `__mocks__`, `test_helpers`, `testdata`, or `fixtures`, or a file
name such as `test_a.py`, `a_test.go`, `a_spec.rb`, `a.test.ts`, or `a.spec.ts`.
For Rust, the directory `benches` is in the list. For Python, the file
`conftest.py` is in the list. A Rust file name such as `tests.rs` is not in
the list: a file with that name can be production code.

The syntax is the second source. It applies to each file, also to a file whose
path follows no test convention.

| Language | Test code by syntax | Test entry |
|---|---|---|
| Rust | An item with `#[cfg(test)]` or `#[cfg(all(test, ...))]`. A file or a module with `#![cfg(test)]`. A module file that `#[cfg(test)] mod name;` declares, and each module file below it. | A function with an attribute whose last path segment is `test`, such as `#[test]`, `#[tokio::test]`, and `#[gpui::test]`. A function with `#[bench]`, `#[rstest]`, `#[test_case]`, `#[test_matrix]`, `#[quickcheck]`, `#[proptest]`, `#[wasm_bindgen_test]`, or `#[parameterized]`. A function with an attribute whose arguments name a path that ends in `::test`, such as `#[testlog(tokio::test)]`. In test code, a function with an attribute macro that omen does not know. |
| Python | The body of a class whose superclass name ends in `TestCase`. | A function with `@pytest.fixture`, `@pytest_asyncio.fixture`, `@fixture`, or `@pytest.mark.*`. A class whose superclass name ends in `TestCase`, and its `test*` methods and hook methods such as `setUp`. In a test file: a `test*` function, a `Test*` class, a hook such as `setup_method`, and a `pytest_*` function. |
| JavaScript, JSX, TypeScript, TSX | A call of `describe`, `it`, `test`, `fdescribe`, `fit`, `xdescribe`, `xit`, or `xtest` that has a title and a callback. The forms `.only`, `.skip`, and `.each` are included. A call of `beforeEach`, `afterEach`, `beforeAll`, or `afterAll` that has a callback. | A callback of these calls, when it has a name. |
| Go | No syntax. | In a file whose name ends in `_test.go`: a function `Test`, `Benchmark`, `Fuzz`, or `Example`, with no lowercase letter after the prefix. |
| Java | The class of a method that is a test entry. | A method with an annotation of JUnit 4, JUnit 5, or TestNG, such as `@Test`, `@ParameterizedTest`, `@BeforeEach`, and `@DataProvider`. `@Before` and `@After` are hooks only without an argument: AspectJ advice has a pointcut argument. In a test file: a method whose name starts with `test` (JUnit 3). |
| C# | The class of a method that is a test entry. | A method with an attribute of NUnit, xUnit, or MSTest, such as `[Test]`, `[Fact]`, `[Theory]`, and `[TestMethod]`. A class with `[TestFixture]` or `[TestClass]`. |
| Ruby | The body of a class whose superclass is `Minitest::Test`, `Minitest::Spec`, or a name that ends in `TestCase` or `IntegrationTest`. A block of `describe`, `it`, `specify`, `shared_examples`, `shared_examples_for`, or `shared_context`, also with the receiver `RSpec`. | Such a class, and its `test_*`, `setup`, and `teardown` methods. In a test file: a `test_*` method. |
| PHP | The body of a class that extends a class whose name ends in `TestCase`. The class of a method that is a test entry. | Such a class, and its `test*` methods and hook methods such as `setUp`. A method with `#[Test]` or a related PHPUnit attribute. A method whose documentation comment has `@test`, `@before`, `@after`, or `@dataProvider`. |
| C, C++ | The body of a use of a test macro: `TEST`, `TEST_F`, `TEST_P`, `TYPED_TEST`, `TYPED_TEST_P`, `TEST_CASE`, `TEST_CASE_METHOD`, `SCENARIO`, `BOOST_AUTO_TEST_CASE`, `BOOST_FIXTURE_TEST_CASE`, `Test`, `ParameterizedTest`, and `IGNORE_TEST`. The macro can be in a namespace or in a `#if` block. | The function that the macro defines, when the grammar gives a function. In a C test file: a function whose name starts with `test` (Unity). |
| Bash | No syntax. A Bats file has the extension `.bats`, and omen does not read it. | In a test file: a function whose name starts with `test` (shUnit2). |

These conditions are not test code:

- A name that starts with `test` or `Test` in a file that is not a test file.
- A Rust item with `#[cfg(not(test))]` or `#[cfg(any(test, feature = "x"))]`.
  The second condition is true in a build that is not a test build.
- A Ruby `context` block that is not in a `describe` block. Other libraries
  use the name `context`.
- An ECMAScript call such as `it.next()` or `hooks.beforeEach(run)`.

## The tests

`src/index/test_cases.rs` reads the test code and gives the tests of a file:
the units that a test runner reports. A hook, a fixture, a benchmark, a fuzz
target, and an example are test entries, but they are not tests. In
JavaScript, TypeScript, and RSpec a test is a call with a title and a
callback, and it has no symbol. Its name has the titles of its suites. A call
that gives the name of a function in place of a callback is not a test here.

Each test has the form that disables it, when the source disables it without a
condition. The form can be on the test, on its class, on its suite, or on its
module:

| Language | Forms |
|---|---|
| Rust | `#[ignore]` |
| Python | `@pytest.mark.skip`, `@pytest.mark.skipif(True)`, `@unittest.skip`, `pytestmark`, and a call of `pytest.skip` or `self.skipTest` as the first statement |
| JavaScript, JSX, TypeScript, TSX | `it.skip`, `test.fixme`, `describe.skip`, `xit`, `xtest`, `xdescribe`, the option `skip: true`, and a call of `this.skip` or `t.skip` as the first statement |
| Go | A call of `t.Skip`, `t.Skipf`, or `t.SkipNow` as the first statement |
| Java | `@Disabled`, `@Ignore`, `@Test(enabled = false)`, and a call of `Assumptions.abort` or `assumeTrue(false)` as the first statement |
| C# | `Skip = "..."` in `[Fact]` and `[Theory]`, `[Ignore]`, `[Explicit]`, and a call of `Assert.Ignore`, `Assert.Inconclusive`, or `Assert.Skip` as the first statement |
| Ruby | `xit`, `xdescribe`, `xcontext`, `:skip`, `skip: true`, and a call of `skip` or `omit` as the first statement |
| PHP | A call of `markTestSkipped` or `markTestIncomplete` as the first statement |
| C, C++ | The prefix `DISABLED_`, `GTEST_SKIP`, `TEST_IGNORE`, `IGNORE_TEST`, `.disabled = true`, the tag `[.]`, `doctest::skip()`, `boost::unit_test::disabled()`, and `#if 0` |
| Bash | A call of `startSkipping` as the first statement |

A skip with a condition, such as `@pytest.mark.skipif(sys.platform == "win32")`
or `if testing.Short() { t.Skip() }`, does not disable the test.

## The consumers

| Consumer | Use |
|---|---|
| `deadcode` | A test entry is not dead code, and each definition that it reaches is used. Each item has `is_test`. |
| `security` | A sink in test code, and an entry point in test code, has `in_test: true`. |
| `diff` | A caller that is test code has `is_test: true`, and the column `Tests` counts these callers. The disabled tests are apart. |
| `weak-tests` | The report has the tests of the test code. See "The tests". |
| `impact`, `symbol` | Each caller and each callee has `is_test`. |
| `task_context` | A symbol that is test code has the role hint `test_candidate`, with the basis `test_syntax_or_path`. |
| `tdg` | The critical defects of test code are not in the result. |
| `temporal` | A coupling with a test file is not a hidden coupling. |
| `clones` | The clones of Rust test code are not in the result. |
| `search` | Each result has `is_test`. The cache keeps the module declarations of each Rust file, thus a change of `#[cfg(test)] mod name;` also changes the rows of the module file. |
| Each list of files or of symbols | Each row has `is_test`, and `--exclude-tests` removes the test rows. See `docs/LISTS_AND_WINDOWS.md`. |

## Dead code

`deadcode` does not report these definitions, because code that omen cannot
read calls them:

- A test entry.
- A Python method with a special name such as `__eq__`, and a method with a
  name such as `_missing_`, which the `enum` module calls.
- A definition in a Python stub file (`.pyi`). A stub has no code to remove.
- A Rust function with `#[ctor]`, `#[dtor]`, `#[no_mangle]`,
  `#[unsafe(no_mangle)]`, `#[export_name]`, a `proc_macro` attribute,
  `#[panic_handler]`, `#[wasm_bindgen]`, `#[pyfunction]`, `#[napi]`, or an
  attribute whose last path segment is `main`.
- A Rust function with a foreign ABI, such as `extern "C" fn`.
- A Rust function for which the author permits the lint: `#[allow(dead_code)]`,
  `#[expect(dead_code)]`, or the lint group `unused`. The attribute can be on
  the function, on its module, on its `impl` block, or an inner attribute of
  the file. The compiler does not report such a function, and omen agrees.
- A method that the source marks as an override: `@Override` in Java,
  `#[Override]` in PHP, `override` in C#, C++, and TypeScript, and an explicit
  interface implementation in C#.
- A method that can override a member of a type outside the repository. See
  "Overrides".
- A C++ destructor, operator, and conversion operator, and a C# finalizer.
- A method that the runtime calls by a fixed name: `begin` and `end` in C++;
  `GetEnumerator`, `GetAsyncEnumerator`, `GetAwaiter`, and `Deconstruct` in C#;
  the methods of `Object` and the private serialization methods, such as
  `readObject`, in Java;
  `toString`, `toLocaleString`, `toJSON`, `valueOf`, `then`, a method with a
  name such as `[Symbol.iterator]`, and the callbacks of a custom element in
  the JavaScript family; a name that starts with `__` in PHP; and the hooks
  such as `method_missing`, `respond_to_missing?`, and `inherited` in Ruby.
- An event handler that a template or a designer file can name. In the
  JavaScript family, this is a function with a name such as `onSave`,
  `saveHandler`, or `handler`. In Java, it is a method such as `onSave`. In C#,
  it is a method such as `OnSave`, `SaveHandler`, or `Handle`. In C++, it is a
  method such as `OnPaint` or `on_save_clicked`. In the other languages, the
  source that installs a handler names it, and that is a use.

Each of these definitions is a root of the reachability. Thus a function that
only a `#[ctor]` function calls is used.

### Overrides

A type outside the repository, such as `Runnable`, `IDisposable`, or
`HTMLElement`, can call the methods of its subtypes. Omen cannot read that
type, thus it does not report a method that can override one of its members:

| Language | Methods |
| --- | --- |
| Java, C# | `public` and `protected` methods that are not `static`. |
| C++ | `virtual` methods, and `public` and `protected` methods that are not `static`. |
| JavaScript, TypeScript, PHP | Methods that are not private and not static. |
| Python | Methods with a name that does not start with `__`. |

- The type can also be a base of a base.
- A type of the repository with the same name is not the type outside, when the
  imports, the package, or the namespace give a different type.
  `class Component extends React.Component` has a base outside the repository.
- A C++ method that hides a method of the repository that is not `virtual` is
  not an override.
- `Object` is not a reason. In Python, a builtin class and a class of `abc`,
  `typing`, `typing_extensions`, or `enum` are not a reason too. In PHP, an
  interface is not a reason, because its methods are public.
- In the JavaScript family, a class with a call as its base, such as
  `class Card extends Mixin(LitElement)`, has a base outside the repository.
- The body of a Java `new Thread() { ... }`, and a class without a name in the
  JavaScript family, are subtypes of the type that they name.

A base type of the repository can call its own method, and a subtype can
override that method. When a call names the method of the base type, each method
that overrides it is used, at each level below the base. This includes a method
of the base without a body. If nothing reaches the method of the base, the
methods that override it are dead too.

- A call through `super` runs only the method of the base.
- In C++, only a virtual method can be overridden. In Java, C#, and C++, a
  method overrides a method with the same number of parameters.
- When the base can be more than one class, each of them counts.

Two supertypes of one type can have a method with the same name. A call of one
of these methods can run the other one:

- In Python, the method of the earlier base runs. `class C(Mixin, Base)` uses
  the method of `Mixin` when `Base` calls it.
- A PHP trait and the base class of a class give methods to each other. Two
  traits of one class do this too.
- In Java, C#, TypeScript, and PHP, a method of the base class implements the
  method of an interface.
- When each such type defines the method itself, there is no such use.

Limits:

- Omen reports a `private` C++ method that overrides a virtual method of a type
  outside the repository without the keyword `override` or `virtual`.
- A Python class that has the methods of a `Protocol` and that does not name the
  `Protocol` as its base is not a subtype of it. Omen reports a method with a
  name that starts with `_` when only a call through the `Protocol` runs it.

### Rules for one language

Other rules for Rust:

- A private function is visible in its module and in each module below it. A
  call in a child module file can thus name it.
- A call without a receiver and without a path cannot call a method. When the
  index gives only a method for such a call, a function with the same name can
  be the callee.
- A call of an import alias, as `use a::run as go` gives, names the function
  by its real name.
- A name in the tokens of a macro call can be each definition with that name,
  because the tokens do not show a receiver.
- The string of `#[serde(default = "path")]` and of
  `#[schemars(schema_with = "path")]` names a function.

An identifier in the body of a C or C++ macro is a use of each function with
that name. A name in a string or a comment of the body is not a use, and the
names after a comment are uses.

A Ruby symbol such as `:authenticate` names the method `authenticate`. Thus
`before_action :authenticate` and `send(:authenticate)` use the method.

### Order of the items

The items are in the order of `confidence`, the highest first. The file and
the line break a tie. A definition in test code that nothing reaches has a
lower confidence than a definition in production code.

## The truth fixtures

Each language has a case `tests/fixtures/truth/<language>/test_code/`. Its
`labels.json` has a `tests` list. Each label gives the role of one definition
or of one line. `cargo test --test truth` compares the labels with the index.
`tests/fixtures/truth/README.md` describes the label format.

## Limits

- Omen does not run a test tool. A project that configures a different test
  directory or a different name pattern has tests that omen does not find by
  the path.
- A PHPUnit data provider that a string names, as `#[DataProvider('rows')]`
  does, is not a test entry.
- A Rust attribute macro that makes a test, and that omen does not know, is a
  test entry only in test code.
- The path rules of Rust give the file of `#[cfg(test)] mod name;`. Omen does
  not read the attribute `#[path]`.
