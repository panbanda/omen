//! The command `omen weak-tests` and the MCP tool `weak_tests`.

#[path = "support/fixture.rs"]
mod fixture;

use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

fn omen(directory: &Path, arguments: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(directory)
        .args(arguments)
        .current_dir(directory)
        .output()
        .expect("omen starts")
}

/// A file of each language with one test of each kind of row: a test without
/// an assertion, a tautology, a test that the source disables, and a test
/// that returns without a fixture.
const FILES: [(&str, &str); 13] = [
    ("rust/src/lib.rs", "#[test]\nfn nothing() {}\n#[test]\nfn holds() { assert!(true); }\n#[test]\n#[ignore]\nfn off() { assert!(run()); }\n#[test]\nfn fixture() {\n    if !Path::new(\"a\").exists() { return; }\n    assert!(run());\n}\n"),
    ("go/a_test.go", "package a\nfunc TestNothing(t *testing.T) {}\nfunc TestHolds(t *testing.T) { assert.True(t, true) }\nfunc TestOff(t *testing.T) { t.Skip(\"later\") }\nfunc TestFixture(t *testing.T) {\n\tif _, err := os.Stat(\"a\"); err != nil { return }\n\tassert.True(t, run())\n}\n"),
    ("python/test_a.py", "import os\nimport pytest\ndef test_nothing(): pass\ndef test_holds(): assert True\n@pytest.mark.skip\ndef test_off(): assert run()\ndef test_fixture():\n    if not os.path.exists('a'):\n        return\n    assert run()\n"),
    ("ts/a.test.ts", ECMA),
    ("js/a.test.js", ECMA),
    ("tsx/a.test.tsx", ECMA),
    ("java/ATest.java", "class ATest {\n@Test void nothing() {}\n@Test void holds() { assertTrue(true); }\n@Disabled @Test void off() { assertTrue(run()); }\n@Test void fixture() {\n  if (System.getenv(\"DATABASE_URL\") == null) { return; }\n  assertTrue(run());\n}\n}\n"),
    ("c/tests/test_a.c", "void test_nothing(void) {}\nvoid test_holds(void) { TEST_ASSERT_TRUE(true); }\nvoid test_off(void) { TEST_IGNORE(); }\nvoid test_fixture(void) {\n  if (getenv(\"DATABASE_URL\") == NULL) { return; }\n  TEST_ASSERT_TRUE(run());\n}\n"),
    ("cpp/tests/a_test.cpp", "TEST(A, Nothing) {}\nTEST(A, Holds) { EXPECT_TRUE(true); }\nTEST(A, DISABLED_Off) { EXPECT_TRUE(run()); }\nTEST(A, Fixture) {\n  if (!std::filesystem::exists(\"a\")) { return; }\n  EXPECT_TRUE(run());\n}\n"),
    ("cs/ATests.cs", "class ATests {\n[Fact] public void Nothing() {}\n[Fact] public void Holds() { Assert.True(true); }\n[Fact(Skip = \"x\")] public void Off() { Assert.True(Run()); }\n[Fact] public void Fixture() {\n  if (!File.Exists(\"a\")) { return; }\n  Assert.True(Run());\n}\n}\n"),
    ("ruby/spec/a_spec.rb", "describe 'a' do\n  it('nothing') { }\n  it('holds') { expect(true).to be(true) }\n  xit('off') { expect(run).to be(true) }\n  it 'fixture' do\n    return unless File.exist?('a')\n    expect(run).to be(true)\n  end\nend\n"),
    ("php/tests/ATest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass ATest extends TestCase {\npublic function testNothing() {}\npublic function testHolds() { $this->assertTrue(true); }\npublic function testOff() { $this->markTestSkipped('x'); }\npublic function testFixture() {\n  if (!file_exists('a')) { return; }\n  $this->assertTrue($this->run());\n}\n}\n"),
    ("bash/tests/test_a.sh", "testNothing() { :; }\ntestHolds() { assertEquals 1 1; }\ntestOff() { startSkipping; }\n"),
];

const ECMA: &str = "it('nothing', () => {});\nit('holds', () => { expect(true).toBe(true); });\nit.skip('off', () => { expect(run()).toBe(1); });\nit('fixture', () => {\n  if (!fs.existsSync('a')) return;\n  expect(run()).toBe(1);\n});\n";

fn repository() -> TempDir {
    let directory = TempDir::new().expect("directory");
    for (file, source) in FILES {
        let path = directory.path().join(file);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, source).expect("write");
    }
    directory
}

fn kinds_of(report: &Value, file: &str) -> Vec<String> {
    report["weak_tests"]
        .as_array()
        .expect("rows")
        .iter()
        .filter(|row| row["file"] == file)
        .map(|row| row["kind"].as_str().expect("kind").to_string())
        .collect()
}

#[test]
fn test_cli_and_mcp_give_each_kind_for_each_language() {
    let directory = repository();
    let cli = fixture::cli_json(directory.path(), &["weak-tests"]);
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "weak_tests", "arguments": {"limit": 1000}}
    });
    let response = fixture::mcp_responses(directory.path(), &[request]).remove(0);
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    let mcp: Value = serde_json::from_str(text).expect("JSON");
    assert_eq!(mcp["result"], cli);
    for (file, _) in FILES {
        let mut expected = vec!["no_assertion", "tautology", "conditional_skip", "disabled"];
        // The status of the last command of a Bash test is its result, thus
        // an early return has no kind.
        if file.starts_with("bash") {
            expected.remove(2);
        }
        assert_eq!(kinds_of(&cli, file), expected, "{file}: {cli:#}");
    }
    let summary = &cli["summary"];
    assert_eq!(summary["findings"], 51);
    assert_eq!(summary["total_tests"], 51);
    assert_eq!(summary["disabled"], 13);
    assert_eq!(summary["can_fail"], 12);
}

#[test]
fn test_top_and_offset_page_the_rows_in_rank_order() {
    let directory = repository();
    let all = fixture::cli_json(directory.path(), &["weak-tests"]);
    let page = fixture::cli_json(
        directory.path(),
        &["weak-tests", "--top", "2", "--offset", "3"],
    );
    let rows = all["weak_tests"].as_array().expect("rows");
    assert_eq!(page["weak_tests"].as_array().expect("rows")[..], rows[3..5]);
    assert_eq!(page["summary"], all["summary"]);
    assert_eq!(rows.last().expect("a row")["kind"], "disabled");
}

#[test]
fn test_changed_since_reports_the_tests_of_the_changed_files_only() {
    let directory = TempDir::new().expect("directory");
    let path = directory.path();
    let date = "2024-02-01T12:00:00Z";
    fixture::git(path, "ada", date, &["init", "--initial-branch", "main"]);
    let write = |file: &str, source: &str| std::fs::write(path.join(file), source).expect("write");
    write("helpers.py", "def check(value):\n    assert value == 1\n");
    write("test_old.py", "def test_old(): pass\n");
    fixture::commit(path, "ada", date, "test: add a test");
    write(
        "test_new.py",
        "from helpers import check\ndef test_new(): pass\ndef test_check(): check(1)\n",
    );
    fixture::commit(path, "ada", date, "test: add more tests");
    let report = fixture::cli_json(path, &["weak-tests", "--changed-since", "HEAD~1"]);
    assert_eq!(report["summary"]["total_tests"], 2);
    // The helper is in a file that did not change, and omen reads it.
    assert_eq!(report["summary"]["can_fail"], 1);
    assert_eq!(report["weak_tests"][0]["name"], "test_new");
    let at_base = fixture::cli_json(path, &["--ref", "HEAD~1", "weak-tests"]);
    assert_eq!(at_base["summary"]["total_tests"], 1);
}

#[test]
fn test_gate_reads_the_flags_and_the_configuration() {
    let directory = TempDir::new().expect("directory");
    let path = directory.path();
    let write = |file: &str, text: &str| std::fs::write(path.join(file), text).expect("write");
    write(
        "test_a.py",
        "import pytest\n@pytest.mark.skip\ndef test_off(): assert run()\n",
    );
    let status = |arguments: &[&str]| omen(path, arguments).status.code();
    assert_eq!(status(&["weak-tests"]), Some(0));
    assert_eq!(status(&["weak-tests", "--gate", "error"]), Some(2));
    assert_eq!(
        status(&[
            "weak-tests",
            "--gate",
            "error",
            "--gate-kind",
            "no_assertion"
        ]),
        Some(0)
    );
    write("omen.toml", "[weak_tests]\ngate = \"error\"\n");
    assert_eq!(status(&["weak-tests"]), Some(2));
    write(
        "omen.toml",
        "[weak_tests]\ngate = \"error\"\ngate_kinds = [\"no_assertion\", \"tautology\"]\n",
    );
    assert_eq!(status(&["weak-tests"]), Some(0));
    write(
        "omen.toml",
        "[weak_tests]\ngate_kinds = [\"no_asertion\"]\n",
    );
    assert_eq!(status(&["weak-tests"]), Some(1));
}

#[test]
fn test_configured_assertion_applies_to_the_command_and_the_tool() {
    let directory = TempDir::new().expect("directory");
    let path = directory.path();
    std::fs::write(
        path.join("test_a.py"),
        "def same(a): pass\ndef test_a(): same(1)\n",
    )
    .expect("write");
    let findings = || fixture::cli_json(path, &["weak-tests"])["summary"]["findings"].clone();
    assert_eq!(findings(), 1);
    std::fs::write(
        path.join("omen.toml"),
        "[weak_tests]\nassertions = [\"same\"]\n",
    )
    .expect("write");
    assert_eq!(findings(), 0);
}

#[test]
fn test_sarif_has_one_result_for_each_row() {
    let directory = repository();
    let output = omen(directory.path(), &["-f", "sarif", "weak-tests"]);
    let sarif: Value = serde_json::from_slice(&output.stdout).expect("SARIF");
    let results = sarif["runs"][0]["results"].as_array().expect("results");
    assert_eq!(results.len(), 51);
    let message = results[0]["message"]["text"].as_str().expect("text");
    assert!(message.contains("no assertion found"), "{message}");
    assert!(results[0]["locations"][0]["physicalLocation"]["region"]["startLine"].is_u64());
}
