//! One function with branches in each language that omen reads.

#![allow(dead_code)]

use std::path::Path;

/// The parts of a source file of one language.
pub struct Program {
    pub name: &'static str,
    extension: &'static str,
    /// The text before the functions. `CLASS` is the name of the class.
    open: &'static str,
    close: &'static str,
    /// The start of a function. `NAME` is its name.
    head: &'static str,
    /// One branch with an own line for its body. `N` is a number.
    branch: &'static str,
    tail: &'static str,
}

impl Program {
    pub fn path(&self, stem: &str) -> String {
        format!("src/{stem}.{}", self.extension)
    }

    /// A function with a cyclomatic complexity of `branches` + 1.
    pub fn function(&self, name: &str, branches: usize) -> String {
        let mut text = self.head.replace("NAME", name);
        for number in 0..branches {
            text.push_str(&self.branch.replace('N', &number.to_string()));
        }
        text + self.tail
    }

    pub fn file(&self, class: &str, functions: &[String]) -> String {
        format!(
            "{}{}{}",
            self.open.replace("CLASS", class),
            functions.concat(),
            self.close
        )
    }

    /// Three files with a function for each case of the gate.
    pub fn base_files(&self) -> Vec<(String, String)> {
        let f = |name: &str, branches: usize| self.function(name, branches);
        let main = [
            f("legacy", 25),
            f("grows", 22),
            f("shrinks", 25),
            f("travels", 25),
            f("early", 25),
        ];
        vec![
            (self.path("main"), self.file("Main", &main)),
            (self.path("other"), self.file("Other", &[f("stays", 1)])),
            (
                self.path("old_place"),
                self.file("Place", &[f("resident", 25)]),
            ),
        ]
    }

    /// A change of `base_files`. The gate counts only `grows` and `fresh`.
    pub fn change_files(&self, root: &Path) {
        let f = |name: &str, branches: usize| self.function(name, branches);
        let main = [
            f("small", 2),
            f("legacy", 25),
            f("grows", 23),
            f("shrinks", 24),
            f("fresh", 21),
            // The name is new and one branch is absent.
            f("late", 24),
        ];
        let write = |stem: &str, text: String| {
            std::fs::write(root.join(self.path(stem)), text).expect("write file");
        };
        write("main", self.file("Main", &main));
        write(
            "other",
            self.file("Other", &[f("stays", 1), f("travels", 25)]),
        );
        std::fs::rename(
            root.join(self.path("old_place")),
            root.join(self.path("new_place")),
        )
        .expect("rename");
    }
}

/// The languages whose branch has the syntax of C.
macro_rules! braces {
    ($name:literal, $extension:literal, $open:literal, $close:literal, $head:literal) => {
        Program {
            name: $name,
            extension: $extension,
            open: $open,
            close: $close,
            head: $head,
            branch: "  if (n > N) {\n    n += N;\n  }\n",
            tail: "  return n;\n}\n",
        }
    };
}

pub const PROGRAMS: &[Program] = &[
    Program {
        name: "go",
        extension: "go",
        open: "package src\n\n",
        close: "",
        head: "func NAME(n int) int {\n",
        branch: "\tif n > N {\n\t\tn += N\n\t}\n",
        tail: "\treturn n\n}\n\n",
    },
    Program {
        name: "rust",
        extension: "rs",
        open: "",
        close: "",
        head: "pub fn NAME(mut n: u32) -> u32 {\n",
        branch: "    if n > N {\n        n += N;\n    }\n",
        tail: "    n\n}\n\n",
    },
    Program {
        name: "python",
        extension: "py",
        open: "",
        close: "",
        head: "def NAME(n):\n",
        branch: "    if n > N:\n        n += N\n",
        tail: "    return n\n\n\n",
    },
    Program {
        name: "ruby",
        extension: "rb",
        open: "",
        close: "",
        head: "def NAME(n)\n",
        branch: "  if n > N\n    n += N\n  end\n",
        tail: "  n\nend\n\n",
    },
    Program {
        name: "bash",
        extension: "sh",
        open: "#!/bin/bash\n",
        close: "",
        head: "NAME() {\n  local n=$1\n",
        branch: "  if [ \"$n\" -gt N ]; then\n    n=$((n + N))\n  fi\n",
        tail: "  echo \"$n\"\n}\n\n",
    },
    braces!(
        "typescript",
        "ts",
        "",
        "",
        "export function NAME(n: number): number {\n"
    ),
    braces!(
        "tsx",
        "tsx",
        "",
        "",
        "export function NAME(n: number): number {\n"
    ),
    braces!("javascript", "js", "", "", "export function NAME(n) {\n"),
    braces!("jsx", "jsx", "", "", "export function NAME(n) {\n"),
    braces!(
        "java",
        "java",
        "class CLASS {\n",
        "}\n",
        "int NAME(int n) {\n"
    ),
    braces!(
        "csharp",
        "cs",
        "class CLASS {\n",
        "}\n",
        "int NAME(int n) {\n"
    ),
    braces!("c", "c", "", "", "int NAME(int n) {\n"),
    braces!("cpp", "cpp", "", "", "int NAME(int n) {\n"),
    Program {
        name: "php",
        extension: "php",
        open: "<?php\n",
        close: "",
        head: "function NAME($n) {\n",
        branch: "  if ($n > N) {\n    $n += N;\n  }\n",
        tail: "  return $n;\n}\n",
    },
];
