//! Language detection and enumeration.

use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// Supported programming languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Go,
    Rust,
    Python,
    TypeScript,
    JavaScript,
    Tsx,
    Jsx,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Php,
    Bash,
}

/// The language of the files with the extension `.h`, as the key `h` of the
/// `[languages]` table gives it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeaderLanguage {
    /// The content of each file selects C or C++. See `crate::parser::header`.
    #[default]
    Auto,
    C,
    Cpp,
}

/// The value of `HeaderLanguage` for the process. A process reads one
/// configuration, and each parser of the process must give the same answer.
static HEADER_LANGUAGE: AtomicU8 = AtomicU8::new(HeaderLanguage::Auto as u8);

impl HeaderLanguage {
    /// Sets the language of the `.h` files for the process. Call it after the
    /// configuration is read and before the first parse.
    pub fn set_for_process(self) {
        HEADER_LANGUAGE.store(self as u8, Ordering::Relaxed);
    }

    /// The language of the `.h` files for the process.
    pub fn of_process() -> Self {
        match HEADER_LANGUAGE.load(Ordering::Relaxed) {
            value if value == Self::C as u8 => Self::C,
            value if value == Self::Cpp as u8 => Self::Cpp,
            _ => Self::Auto,
        }
    }
}

/// The file has the extension `.h`, which C and C++ share.
pub fn is_dot_h(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("h"))
}

/// The programming languages that omen knows by name and does not support: the
/// extension of a file, and the name of its language.
///
/// The table has no markup, style, query, data, or build language, because an
/// analysis of the source code does not concern them. When two languages use
/// one extension, the name has the two languages. An extension that is also
/// common for a file that is not source code is not in the table.
const UNSUPPORTED: &[(&str, &str)] = &[
    ("adb", "Ada"),
    ("ads", "Ada"),
    ("asm", "Assembly"),
    ("s", "Assembly"),
    ("astro", "Astro"),
    ("clj", "Clojure"),
    ("cljc", "Clojure"),
    ("cljs", "Clojure"),
    ("cob", "COBOL"),
    ("cbl", "COBOL"),
    ("coffee", "CoffeeScript"),
    ("lisp", "Common Lisp"),
    ("cr", "Crystal"),
    ("cu", "CUDA"),
    ("cuh", "CUDA"),
    ("dart", "Dart"),
    ("el", "Emacs Lisp"),
    ("ex", "Elixir"),
    ("exs", "Elixir"),
    ("elm", "Elm"),
    ("erl", "Erlang"),
    ("hrl", "Erlang"),
    ("fs", "F# or GLSL"),
    ("fsi", "F#"),
    ("fsx", "F#"),
    ("fish", "Fish"),
    ("f", "Fortran"),
    ("f03", "Fortran"),
    ("f08", "Fortran"),
    ("f90", "Fortran"),
    ("f95", "Fortran"),
    ("for", "Fortran"),
    ("gleam", "Gleam"),
    ("glsl", "GLSL"),
    ("groovy", "Groovy"),
    ("hack", "Hack"),
    ("hs", "Haskell"),
    ("lhs", "Haskell"),
    ("hx", "Haxe"),
    ("hlsl", "HLSL"),
    ("jl", "Julia"),
    ("kt", "Kotlin"),
    ("kts", "Kotlin"),
    ("lua", "Lua"),
    ("metal", "Metal"),
    ("mojo", "Mojo"),
    ("nim", "Nim"),
    ("m", "Objective-C or MATLAB"),
    ("mm", "Objective-C++"),
    ("ml", "OCaml"),
    ("mli", "OCaml"),
    ("odin", "Odin"),
    ("pas", "Pascal"),
    ("pl", "Perl or Prolog"),
    ("pm", "Perl"),
    ("ps1", "PowerShell"),
    ("psm1", "PowerShell"),
    ("purs", "PureScript"),
    ("pyx", "Cython"),
    ("pxd", "Cython"),
    ("r", "R"),
    ("rkt", "Racket"),
    ("res", "ReScript"),
    ("sc", "Scala"),
    ("scala", "Scala"),
    ("scm", "Scheme"),
    ("sol", "Solidity"),
    ("sml", "Standard ML"),
    ("svelte", "Svelte"),
    ("swift", "Swift"),
    ("sv", "SystemVerilog"),
    ("tcl", "Tcl"),
    ("vala", "Vala"),
    ("vb", "Visual Basic"),
    ("vhd", "VHDL"),
    ("vhdl", "VHDL"),
    ("wgsl", "WGSL"),
    ("zig", "Zig"),
    ("zsh", "Zsh"),
];

/// The file describes the build or the package, and its extension is that of a
/// programming language: a Gradle script in Kotlin, a Swift manifest, and a Mix
/// file of Elixir. A Swift manifest can have a tools version in its name, as in
/// `Package@swift-5.9.swift`. The tools find these files by their names.
fn is_build_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.ends_with(".gradle.kts")
                || matches!(name, "Package.swift" | "mix.exs")
                || name.starts_with("Package@swift-") && name.ends_with(".swift")
        })
}

/// The name of the programming language of a file, when omen does not support
/// it. `None` for each other file, and for a build file.
pub fn unsupported_language(path: &Path) -> Option<&'static str> {
    if is_build_file(path) {
        return None;
    }
    let extension = path.extension()?.to_str()?;
    UNSUPPORTED
        .iter()
        .find(|(known, _)| extension.eq_ignore_ascii_case(known))
        .map(|(_, language)| *language)
}

impl Language {
    /// Detect language from file path based on extension.
    ///
    /// The extension `.h` gives C, or the language of the configuration. The
    /// content of the file can make it C++: `ParseResult::language` is the
    /// language of the file after the parse.
    pub fn detect(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        let language = Self::from_extension(extension);
        if is_dot_h(path) && HeaderLanguage::of_process() == HeaderLanguage::Cpp {
            return Some(Self::Cpp);
        }
        language
    }

    /// The language of a file from its path, or from its content for a Vue
    /// component, whose script blocks give the language.
    pub fn detect_with_content(path: &Path, content: &[u8]) -> Option<Self> {
        if crate::parser::vue::is_component(path) {
            return crate::parser::vue::script_language(content);
        }
        Self::detect(path)
    }

    /// The file can have a language: its path has the extension of a
    /// language, or it is a Vue component.
    pub fn is_source_path(path: &Path) -> bool {
        Self::detect(path).is_some() || crate::parser::vue::is_component(path)
    }

    /// Get language from file extension.
    pub fn from_extension(ext: &str) -> Option<Self> {
        let matches = |candidate| ext.eq_ignore_ascii_case(candidate);
        if matches("go") {
            Some(Self::Go)
        } else if matches("rs") {
            Some(Self::Rust)
        } else if matches("py") || matches("pyi") {
            Some(Self::Python)
        } else if matches("ts") || matches("mts") || matches("cts") {
            Some(Self::TypeScript)
        } else if matches("js") || matches("mjs") || matches("cjs") {
            Some(Self::JavaScript)
        } else if matches("tsx") {
            Some(Self::Tsx)
        } else if matches("jsx") {
            Some(Self::Jsx)
        } else if matches("java") {
            Some(Self::Java)
        } else if matches("c") || matches("h") {
            Some(Self::C)
        } else if ["cpp", "cc", "cxx", "hpp", "hxx", "hh"]
            .iter()
            .any(|candidate| matches(candidate))
        {
            Some(Self::Cpp)
        } else if matches("cs") {
            Some(Self::CSharp)
        } else if matches("rb") || matches("rake") || matches("gemspec") {
            Some(Self::Ruby)
        } else if matches("php") {
            Some(Self::Php)
        } else if matches("sh") || matches("bash") {
            Some(Self::Bash)
        } else {
            None
        }
    }

    /// Get the display name for the language.
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Go => "Go",
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Tsx => "TSX",
            Self::Jsx => "JSX",
            Self::Java => "Java",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::CSharp => "C#",
            Self::Ruby => "Ruby",
            Self::Php => "PHP",
            Self::Bash => "Bash",
        }
    }

    /// Check if the language supports classes/OOP constructs.
    pub fn supports_classes(&self) -> bool {
        matches!(
            self,
            Self::Java
                | Self::CSharp
                | Self::TypeScript
                | Self::JavaScript
                | Self::Tsx
                | Self::Jsx
                | Self::Python
                | Self::Ruby
                | Self::Php
                | Self::Cpp
        )
    }

    /// Check if the language uses explicit imports.
    pub fn has_imports(&self) -> bool {
        !matches!(self, Self::C | Self::Cpp | Self::Bash)
    }

    /// Get common file patterns for this language.
    pub fn glob_patterns(&self) -> &'static [&'static str] {
        match self {
            Self::Go => &["**/*.go"],
            Self::Rust => &["**/*.rs"],
            Self::Python => &["**/*.py", "**/*.pyi"],
            Self::TypeScript => &["**/*.ts", "**/*.mts", "**/*.cts"],
            Self::JavaScript => &["**/*.js", "**/*.mjs", "**/*.cjs"],
            Self::Tsx => &["**/*.tsx"],
            Self::Jsx => &["**/*.jsx"],
            Self::Java => &["**/*.java"],
            Self::C => &["**/*.c", "**/*.h"],
            Self::Cpp => &[
                "**/*.cpp", "**/*.cc", "**/*.cxx", "**/*.hpp", "**/*.hxx", "**/*.hh",
            ],
            Self::CSharp => &["**/*.cs"],
            Self::Ruby => &["**/*.rb", "**/*.rake", "**/*.gemspec"],
            Self::Php => &["**/*.php"],
            Self::Bash => &["**/*.sh", "**/*.bash"],
        }
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_without_support_has_no_support() {
        let mut seen = std::collections::HashSet::new();
        for (extension, _) in UNSUPPORTED {
            assert!(seen.insert(extension), "{extension}");
            let path = format!("a.{extension}");
            assert!(!Language::is_source_path(Path::new(&path)), "{extension}");
        }
        assert_eq!(unsupported_language(Path::new("a.KT")), Some("Kotlin"));
        for other in ["a.go", "a.vue", "a.md", "a.sql", "Makefile", ".kt"] {
            assert_eq!(unsupported_language(Path::new(other)), None, "{other}");
        }
        for build in [
            "build.gradle.kts",
            "app/settings.gradle.kts",
            "conventions.gradle.kts",
            "Package.swift",
            "lib/Package@swift-5.9.swift",
            "mix.exs",
        ] {
            assert_eq!(unsupported_language(Path::new(build)), None, "{build}");
        }
        for (source, language) in [
            ("gradle.kts", "Kotlin"),
            ("script.main.kts", "Kotlin"),
            ("PackageList.swift", "Swift"),
            ("test/mix_test.exs", "Elixir"),
        ] {
            let found = unsupported_language(Path::new(source));
            assert_eq!(found, Some(language), "{source}");
        }
    }

    #[test]
    fn test_detect_language() {
        assert_eq!(Language::detect(Path::new("main.go")), Some(Language::Go));
        assert_eq!(Language::detect(Path::new("lib.rs")), Some(Language::Rust));
        assert_eq!(
            Language::detect(Path::new("script.py")),
            Some(Language::Python)
        );
        assert_eq!(
            Language::detect(Path::new("app.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::detect(Path::new("component.tsx")),
            Some(Language::Tsx)
        );
        assert_eq!(
            Language::detect(Path::new("Main.java")),
            Some(Language::Java)
        );
        assert_eq!(Language::detect(Path::new("file.c")), Some(Language::C));
        assert_eq!(Language::detect(Path::new("file.cpp")), Some(Language::Cpp));
        assert_eq!(
            Language::detect(Path::new("Program.cs")),
            Some(Language::CSharp)
        );
        assert_eq!(Language::detect(Path::new("app.rb")), Some(Language::Ruby));
        assert_eq!(
            Language::detect(Path::new("index.php")),
            Some(Language::Php)
        );
        assert_eq!(
            Language::detect(Path::new("script.sh")),
            Some(Language::Bash)
        );
        assert_eq!(Language::detect(Path::new("README.md")), None);
    }

    #[test]
    fn test_from_extension() {
        assert_eq!(Language::from_extension("go"), Some(Language::Go));
        assert_eq!(Language::from_extension("GO"), Some(Language::Go));
        assert_eq!(Language::from_extension("unknown"), None);
    }

    #[test]
    fn test_display_name() {
        assert_eq!(Language::Go.display_name(), "Go");
        assert_eq!(Language::Cpp.display_name(), "C++");
        assert_eq!(Language::CSharp.display_name(), "C#");
    }

    #[test]
    fn test_cpp_glob_patterns_include_hh() {
        let patterns = Language::Cpp.glob_patterns();
        assert!(
            patterns.contains(&"**/*.hh"),
            "C++ glob patterns must include .hh header extension"
        );
    }

    #[test]
    fn test_supports_classes() {
        assert!(Language::Java.supports_classes());
        assert!(Language::Python.supports_classes());
        assert!(!Language::Go.supports_classes());
        assert!(!Language::C.supports_classes());
    }
}
