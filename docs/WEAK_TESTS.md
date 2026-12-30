# Weak tests

`omen weak-tests` and the MCP tool `weak_tests` find the tests that cannot
fail on a wrong result. Omen reads the source. It does not run a test.

## The kinds

| Kind | Meaning |
|---|---|
| `no_assertion` | No part of the test, and no part of the functions that it calls, can fail. The body can be empty. |
| `tautology` | Each assertion of the test holds for each result, as `assert!(true)` and `expect(1).toBe(1)` do. |
| `conditional_skip` | The test returns before its checks, without a message to the runner, when a file, a program, or a variable of the environment is not there. The runner then shows a passed test. |
| `disabled` | The source disables the test without a condition, as `#[ignore]`, `it.skip`, and `@Disabled` do. |

A test has one row at most. A disabled test does not run, thus omen gives the
row `disabled` only.

## The three answers

For each active test, omen has one of three answers:

1. The test can fail on a wrong result.
2. The test checks nothing. Only this answer is a finding.
3. Not known.

Omen gives the second answer only when it can evaluate each part of the test
and of each function that the test reaches. The answer is "not known" when one
part has one of these properties:

- `call`: a call leaves the repository, or the index does not resolve it. A
  call of a method that a subtype defines again is in this group. The function
  can fail in a way that omen does not see.
- `syntax`: a construct can fail, or it can be a test of the compiler. Examples
  are an index, a division, a member of an unknown object, an import, a
  `with` block, a type argument, a `static_assert`, an item in the body of a
  Rust test, and a value whose conversion to text is code of the repository.
  In a language with a compiler, a body that has names and values but no call,
  a `const fn`, and a comment such as "this must compile" are tests of the
  compiler too.
- `declaration`: a fixture, an attribute, a base class, or a hook can have a
  check. Examples are a pytest fixture that omen does not know, a pytest
  fixture with `autouse`, `@SpringBootTest`, `TEST_F`, `TestMain`, and an
  attribute macro on a Rust function that the test calls.

`summary.not_known` is the number of these tests, and
`summary.not_known_reasons` has the number for each reason. A high number is
normal: a test of a library calls much code that omen cannot evaluate.

These parts are a check, thus the test can fail: an assertion, `panic`,
`throw`, `raise`, `unwrap`, `expect`, `?`, an expected exception
(`#[should_panic]`, `@Test(expected = ...)`, `pytest.raises`), a verification
of a mock, a snapshot, and a function whose name starts with a word such as
`assert`, `expect`, `check`, `verify`, or `require` and that is outside the
repository. Omen also reads the hooks that run with each test, such as
`tearDown` and `afterEach`.

A benchmark, a fuzz target, a documentation example, and a hook are not tests.
A property test and a parameter test are "not known" when omen does not know
the source of the values.

## The report

```bash
omen weak-tests
omen -f json weak-tests --top 20
omen weak-tests --changed-since main
omen -f sarif weak-tests
```

Each row of `weak_tests` has `file`, `line`, `end_line`, `name`, `language`,
`kind`, `reason`, and `is_test`. `symbol` is the key of the definition. A test
of JavaScript, TypeScript, or RSpec is a callback without a symbol: its name
has the titles of its suites and its own title, as `cart > adds a line`.
`evidence` and `evidence_line` give the assertion, the condition, or the form
that disables the test.

`no_assertion` and `tautology` come first, then `conditional_skip`, then
`disabled`. The file and the line give the order in each group.

`summary` has the number of tests, the number of findings, the number for each
kind, `can_fail`, and `not_known`. `total_tests` is the sum of `disabled`,
`no_assertion`, `tautology`, `can_fail`, and `not_known`. A test with the kind
`conditional_skip` is also in `can_fail` or in `not_known`.

`--glob`, `--exclude`, and `--changed-since` select the tests of the report.
Omen still reads the other files, because a test can call a helper in them.

## The gate and the configuration

```toml
[weak_tests]
gate = "error"
gate_kinds = ["no_assertion", "tautology"]
assertions = ["same_shape"]
```

- `gate` is `off`, `warn`, or `error`. The `--gate` flag overrides it.
- `gate_kinds` has the kinds that the gate counts. An empty list means each
  kind. The flag `--gate-kind` overrides it. You can repeat the flag.
- `assertions` has more names of functions and macros that check something. A
  test that calls one of them can fail. Give the name without its path.

## The languages

| Language | The libraries whose tests and disabling forms omen knows |
|---|---|
| Rust | The built-in tests, and the attributes of `docs/TEST_CODE.md`. |
| Python | pytest and unittest. |
| JavaScript, JSX, TypeScript, TSX | Jest, Vitest, Mocha, Jasmine, Playwright, and `node:test`. |
| Go | `testing`. |
| Java | JUnit 3, 4, and 5, and TestNG. |
| C# | xUnit, NUnit, and MSTest. |
| Ruby | RSpec, Minitest, Test::Unit, and the tests of Rails. |
| PHP | PHPUnit. |
| C | Unity, cmocka, and Criterion. |
| C++ | GoogleTest, Catch2, doctest, and Boost.Test. |
| Bash | shUnit2. |

## Limits

- An operator of numbers is not a check. A test whose only possible failure
  is the overflow of an addition is a finding.
- A test that only shows that the code does not stop with an error is a
  finding when omen reads all the code and finds no part that can fail.
- The result of the last command of a Bash test is the result of the test.
  Omen thus gives an answer only for a few commands, and Bash has no
  `conditional_skip`.
- `conditional_skip` is for a condition of the environment only. A return that
  depends on the platform is not a finding. A variable whose name is more than
  one time in the file is not a finding too: the test can start itself in a new
  process with that variable.
- `it.todo("title")`, and an RSpec example without a block, are not tests.
- Omen does not read the closures of Pest.
