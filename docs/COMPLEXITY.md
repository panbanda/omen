# Complexity

`omen complexity` gives the cyclomatic complexity, the cognitive complexity,
and the nesting of each function. The other analyzers read the same values:
`hotspot`, `defect`, `cohesion` (WMC), `tdg`, `score`, `symbol`, `context`,
and the complexity gate.

## What has a row

A row is one function:

- A function, a method, and a constructor, also in a function or in a class
  that is in a function.
- A C# local function, a destructor, an operator, a conversion, and each
  accessor of a property, an indexer, or an event. The names are `~Shop`,
  `operator +`, `operator int`, `Size.get`, and `this[].get`. A property with
  an expression body is `Size.get`.
- A Java compact constructor, with the name of the record.
- A PHP property hook, for example `size.get`.
- In JavaScript, TypeScript, JSX, and TSX, each function value. A function
  value without a name is `<anonymous>:<line>`.

A closure or a lambda of the other languages is a part of the function that
contains it. It has no row, and its decision points are in the row of that
function. A closure that is in no function, such as the value of a Go package
variable, has the row `<anonymous>:<line>`.

A row has the parameters and the initializers of the function, and not only
the body. An annotation, an attribute, and a C++ expression that only the
compiler evaluates are not in it. The code outside each function has no row.

Thus each decision point of a function is in exactly one row.

The WMC of a class in `omen cohesion` is the sum of the cyclomatic complexity of
its methods and of these other functions of the class: the C# accessors,
expression bodies of properties and indexers, operators, and conversions, and
the PHP property hooks. They are not methods for the other metrics: `nom`,
`rfc`, and `lcom` do not count them.

## Cyclomatic complexity

The value is 1, and 1 more for each decision point:

- `if`, `else if`, a ternary, and a conditional expression. The Ruby modifiers
  `if`, `unless`, `while`, `until`, and `rescue` are the same as the blocks.
- Each loop, also the C++ range `for` and the Bash `for ((...))`. In Python,
  each `for` and each `if` of a comprehension.
- Each `case` of a `switch` or a `match`, but not the default case, which is also
  the Java `case null, default`. The guard of a case adds nothing.
- Each `catch`, `except`, and `rescue`.
- Each `&&` and `||`, and each `and` and `or` where the language has them, also
  in a C# pattern such as `a is > 2 and < 4`. In Rust, this includes the `&&` of `if let ... && ...`. In Bash, it includes the
  `&&` and the `||` between two commands.

## Cognitive complexity

The rules are those of the SonarSource paper "Cognitive Complexity: a new way
of measuring understandability":

| Construct | Adds |
|---|---|
| `if`, ternary, `switch`, loop, `catch` | 1, and 1 for each nesting level around it |
| `else if`, `else` | 1 |
| A run of the same logical operator | 1. `a && b && c` adds 1, and `a && b \|\| c` adds 2. |
| A Bash `&&` or `\|\|` between two commands | 0 |
| `goto`, and a `break` or `continue` with a label | 1 |
| A function that calls itself | 1 for the function. A different function with the same name, as C++ `::close()` in the method `close` or an import in the function gives, adds nothing. |
| `try`, `finally`, a `case`, and a jump without a label | 0 |

These constructs raise the nesting level of the code in them: `if`, the
ternary, `switch`, a loop, `catch`, a function in a function, and a closure. The
condition of an `if` has the level of the `if`.

### A function in a function

The code of a nested function starts one level deeper than the place of the
function. Thus the `if` in this example adds 2:

```js
function outer(a) {
  function inner() {
    if (a) { return 1; }
    return 0;
  }
  return inner();
}
```

The paper gives this value to `outer`, because a nested function is a part of
the function around it. Omen has a row for `inner`, and it counts each increment
one time, in the nearest function that has a row. `outer` has 0 and `inner` has
2. The total of the file is 2, as in the paper.

The two exceptions of the paper apply. The nested function does not get the
additional level in these conditions:

- The outer JavaScript or TypeScript function has only declarations and
  assignments at its top level, and none of them has a nesting construct. The
  function is then a namespace or a class.
- The outer Python function has only a function and a `return`. It is then a
  decorator.

A block of Ruby, as `each do ... end` has, does not raise the level. A
`lambda`, a `proc`, and a `->` do.

### Recursion

A function that calls itself adds 1, also if it has more than one such call.
The call can be in a closure or in a nested function. Omen counts the call only
when the call resolution of the file selects the function: a call by its name,
or a call through `self`, `this`, the Go receiver, or the name of the class.

These calls are not a recursion:

- A call of an overload, or of the method of the superclass.
- A call on a value of an unknown type.
- A call of a parameter or of a local variable with the same name.

Omen does not count a recursion through a second function.

## Nesting

`max_nesting` is the largest nesting level in the function. It starts at 0 for
the function: the functions around it do not add to it.

## Coverage

`omen complexity --coverage FILE` reads the coverage report of a test run. The
MCP tool `complexity` has the parameter `coverage`. Omen does not run the tests.
The formats are LCOV, LLVM-cov JSON, Istanbul JSON, coverage.py JSON, and a Go
cover profile.

Each function then has two more keys:

| Key | Value |
|---|---|
| `executable_lines` | The lines from `start_line` to `end_line` that the report has as executable. |
| `covered_lines` | The number of these lines that a test ran. |

- The tool that wrote the report decides which lines are executable. Istanbul
  and coverage.py count the first line of a statement only.
- The lines of a function in a function count for the two functions.
- A function without an executable line has the value 0 for the two keys.

`coverage` in the report has the files without a correct number:

| Key | Files | The numbers |
|---|---|---|
| `not_in_report` | The report does not have the file. | Absent. |
| `out_of_date` | The report has an executable line after the end of the file, or, for coverage.py and Istanbul, on an empty line. The report is for a different content. | Absent. |
| `newer_than_report` | The file changed after the report. | Present. They can be wrong. |

Omen gives no value of 0% or 100% for a file that the report does not have, and
no score that has the complexity and the coverage together. It cannot find each
old report: an edit that keeps the number of lines and that has an older time
than the report gives no sign. With `--ref`, omen does not compare the times.

The paths of the report can be absolute, relative to the repository, relative to
the directory of `-p`, or, for Go, start with the name of the module. A report
that has no file of the repository is an error. The SARIF format does not have
the coverage.
