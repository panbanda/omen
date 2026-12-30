//! A name that a function binds again must not make a live method dead.

use std::process::Command;

fn dead_code(file: &str, source: &str) -> String {
    let folder = tempfile::tempdir().expect("a folder");
    std::fs::write(folder.path().join(file), source).expect("a source file");
    let output = Command::new(env!("CARGO_BIN_EXE_omen"))
        .args(["-f", "json", "-p"])
        .arg(folder.path())
        .arg("deadcode")
        .output()
        .expect("a run of omen");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("a JSON report")
}

#[test]
fn test_python_second_with_of_one_name_keeps_its_method_alive() {
    let class = |name: &str| {
        format!(
            "class {name}:\n    def __enter__(self) -> \"{name}\":\n        return self\n\n    def __exit__(self, *args):\n        pass\n\n    def _flush(self):\n        pass\n\n\n"
        )
    };
    let source = format!(
        "{}{}class _Unused:\n    def _never(self):\n        pass\n\n\ndef copy():\n    with _Reader() as f:\n        f._flush()\n    with _Writer() as f:\n        f._flush()\n\n\ncopy()\n",
        class("_Reader"),
        class("_Writer")
    );
    let report = dead_code("a.py", &source);
    assert!(report.contains("_never"), "{report}");
    assert!(!report.contains("_flush"), "{report}");
}
