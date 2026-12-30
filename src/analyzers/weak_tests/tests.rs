use std::path::PathBuf;

use super::*;

/// The answer for each test of the files, by its name. A finding has the
/// name of its kind.
fn answers_with(files: &[(&str, &str)], assertions: &[&str]) -> Vec<(String, String)> {
    let paths: Vec<PathBuf> = files.iter().map(|(file, _)| PathBuf::from(file)).collect();
    let content = |path: &Path| {
        files
            .iter()
            .find(|(file, _)| Path::new(file) == path)
            .map(|(_, source)| source.as_bytes().to_vec())
            .ok_or_else(|| crate::core::Error::InvalidArgument("no file".to_string()))
    };
    let list = |_: &Path| Vec::new();
    let index = CodeIndex::build(Path::new(""), &paths, &content, &list);
    let assertions: HashSet<String> = assertions.iter().map(|name| name.to_string()).collect();
    let read = |file: &str| content(Path::new(file));
    let repository = Repository::of(&index, &assertions, &read);
    let mut answers = Vec::new();
    for (position, file) in index.files.iter().enumerate() {
        for (case, test) in file.test_cases.iter().enumerate() {
            let analysis = repository.report(&[(position, case)]).unwrap();
            let summary = &analysis.summary;
            let answer = match analysis.weak_tests.first() {
                Some(finding) => finding.kind.as_str().to_string(),
                None if summary.can_fail == 1 => "can_fail".to_string(),
                None => {
                    assert_eq!(summary.not_known, 1);
                    "not_known".to_string()
                }
            };
            answers.push((test.name.clone(), answer));
        }
    }
    answers
}

/// Each test of `source` has the expected answer at the end of its name.
fn assert_answers(language: Language, file: &str, source: &str) {
    let answers = answers_with(&[(file, source)], &[]);
    assert!(!answers.is_empty(), "{language:?}: no test");
    let normal = |text: &str| text.replace('_', "").to_ascii_lowercase();
    let mut wrong = Vec::new();
    for (name, answer) in &answers {
        if !normal(name).ends_with(&normal(answer)) {
            wrong.push(format!("{name}: {answer}"));
        }
    }
    assert!(wrong.is_empty(), "{language:?}: {wrong:#?}");
    let tests = source.matches("_T_").count();
    assert_eq!(answers.len(), tests, "{language:?}: {answers:#?}");
}

#[test]
fn test_rust_answers() {
    assert_answers(
        Language::Rust,
        "src/lib.rs",
        r#"
pub fn add(a: u32, b: u32) -> u32 { a + b }
pub fn check(a: u32) { if a > 3 { panic!("large") } }
pub fn outside(a: &str) { std::fs::remove_file(a).ok(); }
struct Guard;
const LIMIT: u32 = 3;
impl std::fmt::Display for Shape { fn fmt(&self, f: &mut Formatter) -> fmt::Result { f.write_str("a") } }
#[rustversion::any(stable, nightly)]
pub fn selected() {}
fn is_eq_type(_: u32) {}
fn assert_is_copy<T: Copy>(_: T) {}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn a_T_no_assertion() {}
    #[test] fn b_T_no_assertion() { let sum = add(1, 2); println!("done"); }
    #[test] fn c_T_no_assertion() { /* Text. */ }
    #[test] fn a_T_tautology() { add(1, 2); assert!(true); }
    #[test] fn b_T_tautology() { assert_eq!(1, 1, "text"); }
    #[test] fn c_T_tautology() { let ready = true; assert!(ready); }
    #[test] fn a_T_can_fail() { assert_eq!(add(1, 2), 3); }
    #[test] fn b_T_can_fail() { check(1); }
    #[test] fn c_T_can_fail() { "1".parse::<u32>().unwrap(); }
    #[test] fn d_T_can_fail() -> Result<(), Error> { "1".parse::<u32>()?; Ok(()) }
    #[test] #[should_panic] fn e_T_can_fail() {}
    #[test] fn f_T_can_fail() { helper(1) }
    #[test] fn g_T_can_fail() { insta::assert_snapshot!("a"); }
    #[test] fn h_T_can_fail() { let mut n = 1; n = add(n, 1); assert_eq!(n, 2); assert!(true); }
    #[test] fn i_T_can_fail() { assert!(false); }
    #[test] fn a_T_not_known() { outside("a"); }
    #[test] fn b_T_not_known() { let values = [1, 2]; let one = values[add(1, 2) as usize]; }
    #[test] fn c_T_not_known() { assert_is_copy(1); }
    #[test] fn d_T_not_known() { let _: u64 = add(1, 2); }
    #[test] fn e_T_not_known() { trybuild::TestCases::new().pass("a.rs"); }
    #[test] fn f_T_not_known() { custom!(1); assert!(true); }
    #[test] fn g_T_not_known() { struct Local; }
    #[test] fn h_T_not_known() -> Result<(), Error> { run() }
    #[test] fn i_T_not_known() { is_type(1); }
    #[test] fn j_compiles_T_not_known() {}
    #[test] fn k_T_not_known() { let _ = LIMIT; }
    #[test] fn l_T_not_known() { /* This must compile. */ }
    #[test] const fn m_T_not_known() { let sum = add(1, 2); }
    #[test] fn n_T_not_known() { selected(); }
    #[test] fn p_T_not_known() { let pair = Pair { left: 1 }; }
    #[test] fn q_T_not_known() { println!("{SHAPE}"); std::println!("{SHAPE:?}"); }
    #[test] fn d_T_no_assertion() { println!("{{text}}"); }
    #[test] #[ignore] fn a_T_disabled() { assert_eq!(add(1, 2), 3); }
    #[test] fn a_T_conditional_skip() {
        let path = Path::new("fixture");
        if !path.exists() {
            eprintln!("no fixture");
            return;
        }
        assert_eq!(add(1, 2), 3);
    }
    #[test] fn b_T_conditional_skip() {
        let Ok(url) = std::env::var("DATABASE_URL") else { return };
        assert_eq!(connect(url), 3);
    }
    #[test] fn j_T_can_fail() { if cfg!(windows) { return; } assert_eq!(add(1, 2), 3); }
    fn helper(value: u32) { assert!(add(value, 1) == 2); }
    fn is_type(_: u32) {}
}
"#,
    );
}

/// The runner calls a test. An edge from a test to a test is a wrong answer
/// of the resolver, as for a type that a macro makes: `use crate::Policy;` and
/// `Policy::create()` in a test with the name `create`.
#[test]
fn test_call_of_a_test_is_not_known() {
    let source = "#[test] fn first() { second(); }\n#[test] fn second() { }\n";
    let answers = answers_with(&[("tests/a.rs", source)], &[]);
    let expected = [("first", "not_known"), ("second", "no_assertion")];
    assert_eq!(
        answers,
        expected.map(|(name, answer)| (name.to_string(), answer.to_string()))
    );
}

#[test]
fn test_python_answers() {
    assert_answers(
        Language::Python,
        "test_app.py",
        r#"
import os
import pytest

class Counter:
    def __init__(self, start):
        self.value = start
    def add(self, step):
        self.value += step

def add(a, b):
    return a + b

def check(a):
    if a > 3:
        raise ValueError("large")

def touch():
    pass

def test_a_T_no_assertion():
    """Text."""
def test_b_T_no_assertion():
    add(1, 2)
    print("done")
def test_c_T_no_assertion():
    counter = Counter(1)
def test_a_T_tautology():
    add(1, 2)
    assert True
def test_b_T_tautology():
    assert (add(1, 2) == 4, "message")
def test_a_T_can_fail():
    assert add(1, 2) == 3
def test_b_T_can_fail():
    check(1)
def test_c_T_can_fail():
    with pytest.raises(ValueError):
        check(5)
def test_d_T_can_fail():
    helper(1)
def test_e_T_can_fail(mock):
    mock.assert_called_once()
def test_a_T_not_known():
    os.remove("a")
def test_b_T_not_known(database):
    add(1, 2)
def test_c_T_not_known():
    import app
def test_d_T_not_known():
    with open("a") as file:
        touch()
def test_e_T_not_known():
    first, second = add(1, 2)
def test_f_T_not_known():
    unknown()
    assert True
@decorated
def test_g_T_not_known():
    pass
@pytest.mark.skip
def test_a_T_disabled():
    assert add(1, 2) == 3
def test_a_T_conditional_skip():
    if not os.path.exists("fixture"):
        return
    assert add(1, 2) == 3
def test_f_T_can_fail():
    if not os.path.exists("fixture"):
        pytest.skip("no fixture")
    assert add(1, 2) == 3

def helper(value):
    assert add(value, 1) == 2
"#,
    );
}

const ECMA: &str = r#"
function add(a, b) { return a + b; }
function check(a) { if (a > 3) { throw new Error("large"); } }
function helper(value) { expect(add(value, 1)).toBe(2); }
describe("suite", () => {
  it("a_T_no_assertion", () => {});
  it("b_T_no_assertion", async () => { const sum = add(1, 2); console.log("done"); });
  it("c_T_no_assertion", () => { [1, 2]; if (add(1, 2) > 2) { add(3, 4); } });
  it("a_T_tautology", () => { add(1, 2); expect(true).toBe(true); });
  it("b_T_tautology", () => { assert.equal(1, 1); });
  it("c_T_tautology", () => { expect(true).to.be.true; });
  it("d_T_tautology", () => { const done = true; expect(done).toBeTruthy(); });
  it("a_T_can_fail", () => { expect(add(1, 2)).toBe(3); });
  it("b_T_can_fail", () => { check(1); });
  it("c_T_can_fail", () => { helper(1); });
  it("d_T_can_fail", () => { add(1, 2).should.equal(3); });
  it("e_T_can_fail", () => { expect(add(1, 2)).to.be.true; });
  it("f_T_can_fail", async () => { await expect(add(1, 2)).rejects.toThrow(); });
  it("g_T_can_fail", () => { expect(render()).toMatchSnapshot(); });
  it("h_T_can_fail", () => { expect(1).not.toBe(2); });
  it.failing("i_T_can_fail", () => {});
  it("a_T_not_known", () => { render("a"); });
  it("b_T_not_known", (done) => { setTimeout(done, 1); });
  it("c_T_not_known", () => { const { a } = add(1, 2); });
  it("d_T_not_known", () => { window.value.run; });
  it("e_T_not_known", async () => { await import("./a.js"); });
  it("f_T_not_known", () => { unknown(); expect(true).toBe(true); });
  it.skip("a_T_disabled", () => { expect(add(1, 2)).toBe(3); });
  it("a_T_conditional_skip", () => {
    if (!fs.existsSync("fixture")) return;
    expect(add(1, 2)).toBe(3);
  });
  it("b_T_conditional_skip", () => {
    if (!process.env.DATABASE_URL) { console.log("no database"); return; }
    expect(add(1, 2)).toBe(3);
  });
});
"#;

#[test]
fn test_ecmascript_answers() {
    for (language, file) in [
        (Language::JavaScript, "a.test.js"),
        (Language::Jsx, "a.test.jsx"),
        (Language::TypeScript, "a.test.ts"),
        (Language::Tsx, "a.test.tsx"),
    ] {
        assert_answers(language, file, ECMA);
    }
}

#[test]
fn test_typescript_type_tests_are_not_known() {
    assert_answers(
        Language::TypeScript,
        "a.test.ts",
        r#"
function add(a: number, b: number): number { return a + b; }
test("a_T_no_assertion", () => { const sum = add(1, 2); });
test("a_T_not_known", () => { const sum: string = add(1, 2); });
test("b_T_not_known", () => { add<number>(1, 2); });
test("c_T_not_known", () => {
  // @ts-expect-error
  add("a", 2);
});
test("d_T_not_known", () => { add(1, 2) as string; });
test("a_T_can_fail", () => { expectTypeOf(add(1, 2)).toEqualTypeOf<number>(); });
"#,
    );
}

#[test]
fn test_hook_of_a_callback_suite_can_have_the_check() {
    for (hook, expected) in [
        ("afterEach(() => { expect(calls).toBe(1); });", "can_fail"),
        ("afterEach(() => { server.close(); });", "not_known"),
        ("beforeEach(() => {});", "no_assertion"),
    ] {
        let source = format!("describe('a', () => {{ {hook} it('b', () => {{}}); }});");
        let answers = answers_with(&[("a.test.js", &source)], &[]);
        assert_eq!(answers, [("a > b".to_string(), expected.to_string())]);
    }
}

#[test]
fn test_go_answers() {
    assert_answers(
        Language::Go,
        "a_test.go",
        r#"package a
type Point struct { x int }
func add(a int, b int) int { return a + b }
func check(a int) { if a > 3 { panic("large") } }
func helper(t *testing.T, value int) { if add(value, 1) != 2 { t.Fatal("wrong") } }
func TestA_T_NoAssertion(t *testing.T) {}
func TestB_T_NoAssertion(t *testing.T) { t.Parallel(); sum := add(1, 2); t.Log("done"); _ = sum }
func TestC_T_NoAssertion(t *testing.T) { t.Run("a", func(t *testing.T) { add(1, 2) }) }
func TestG_T_NotKnown(t *testing.T) { point := Point{x: 1}; _ = point }
func TestA_T_Tautology(t *testing.T) { assert.True(t, true) }
func TestB_T_Tautology(t *testing.T) { add(1, 2); require.Equal(t, 1, 1) }
func TestA_T_CanFail(t *testing.T) { if add(1, 2) != 3 { t.Errorf("wrong") } }
func TestB_T_CanFail(t *testing.T) { check(1) }
func TestC_T_CanFail(t *testing.T) { helper(t, 1) }
func TestD_T_CanFail(t *testing.T) { require.NoError(t, run()) }
func TestA_T_NotKnown(t *testing.T) { os.Remove("a") }
func TestB_T_NotKnown(t *testing.T) { var _ Reader = add }
func TestC_T_NotKnown(t *testing.T) { go add(1, 2) }
func TestD_T_NotKnown(t *testing.T) { values := []int{1}; _ = values[add(1, 2)] }
func TestE_T_NotKnown(t *testing.T) { _ = add(4, 2) / add(1, 2) }
func TestF_T_NotKnown(t *testing.T) { rapid.Check(t, func(t *rapid.T) {}) }
func TestA_T_Disabled(t *testing.T) { t.Skip("later") }
func TestA_T_ConditionalSkip(t *testing.T) {
	dir := os.Getenv("FIXTURE_DIR")
	if dir == "" {
		return
	}
	if add(1, 2) != 3 { t.Error("wrong") }
}
func TestE_T_CanFail(t *testing.T) {
	if os.Getenv("OTHER") == "" { t.Skip("no fixture") }
	if add(1, 2) != 3 { t.Error("wrong") }
}
func TestF_T_CanFail(t *testing.T) {
	if os.Getenv("GO_WANT_HELPER_PROCESS") != "1" { return }
	defer os.Exit(0)
	if add(1, 2) != 3 { t.Error("wrong") }
}
"#
        .replace("rapid.Check", "rapid.Run")
        .as_str(),
    );
}

#[test]
fn test_java_answers() {
    assert_answers(
        Language::Java,
        "src/test/java/ATest.java",
        r#"
class ATest {
  static int add(int a, int b) { return a + b; }
  static void check(int a) { if (a > 3) { throw new IllegalStateException("large"); } }
  static void helper(int value) { assertEquals(2, add(value, 1)); }
  @Test void a_T_noAssertion() {}
  @Test void b_T_noAssertion() { int sum = add(1, 2); System.out.println("done"); }
  @Test void a_T_tautology() { add(1, 2); assertTrue(true); }
  @Test void b_T_tautology() { Assertions.assertEquals(1, 1); }
  @Test void c_T_tautology() { assertThat(true).isTrue(); }
  @Test void a_T_canFail() { assertEquals(3, add(1, 2)); }
  @Test void b_T_canFail() { check(1); }
  @Test void c_T_canFail() { helper(1); }
  @Test void d_T_canFail() { verify(mock).run(); }
  @Test(expected = X.class) void e_T_canFail() {}
  @Test void a_T_notKnown() { service.run(); }
  @Test void b_T_notKnown() { new Service().run(); }
  @Test void c_T_notKnown() { Object value = (String) load; }
  @Test void d_T_notKnown() { int part = add(4, 2) / add(1, 2); }
  @Disabled @Test void a_T_disabled() { assertEquals(3, add(1, 2)); }
  @Test void a_T_conditionalSkip() {
    if (System.getenv("FIXTURE") == null) { return; }
    assertEquals(3, add(1, 2));
  }
}
"#,
    );
}

#[test]
fn test_csharp_answers() {
    assert_answers(
        Language::CSharp,
        "ATests.cs",
        r#"
class ATests {
  static int Add(int a, int b) { return a + b; }
  static void Check(int a) { if (a > 3) { throw new Exception("large"); } }
  static void Helper(int value) { Assert.Equal(2, Add(value, 1)); }
  [Fact] public void A_T_NoAssertion() {}
  [Fact] public void B_T_NoAssertion() { var sum = Add(1, 2); Console.WriteLine("done"); }
  [Fact] public void A_T_Tautology() { Add(1, 2); Assert.True(true); }
  [Test] public void B_T_Tautology() { Assert.AreEqual(1, 1); }
  [Fact] public void A_T_CanFail() { Assert.Equal(3, Add(1, 2)); }
  [Fact] public void B_T_CanFail() { Check(1); }
  [Fact] public void C_T_CanFail() { Helper(1); }
  [Fact] public void A_T_NotKnown() { service.Run(); }
  [Fact] public void B_T_NotKnown() { using (var file = Open()) { } }
  [Fact] public void C_T_NotKnown() { var value = (string)load; }
  [Fact(Skip = "later")] public void A_T_Disabled() { Assert.Equal(3, Add(1, 2)); }
  [Fact] public void A_T_ConditionalSkip() {
    if (!File.Exists("fixture")) { return; }
    Assert.Equal(3, Add(1, 2));
  }
}
"#,
    );
}

#[test]
fn test_ruby_answers() {
    assert_answers(
        Language::Ruby,
        "spec/a_spec.rb",
        r#"
def add(a, b)
  a + b
end

def check(a)
  raise "large" if a > 3
end

def helper(value)
  expect(add(value, 1)).to eq(2)
end

describe "suite" do
  it "a_T_no_assertion" do
  end
  it "b_T_no_assertion" do
    sum = add(1, 2)
    puts "done"
  end
  it "a_T_tautology" do
    add(1, 2)
    expect(true).to be true
  end
  it "b_T_tautology" do
    expect(1).to eq(1)
  end
  it("a_T_can_fail") { expect(add(1, 2)).to eq(3) }
  it("b_T_can_fail") { check(1) }
  it("c_T_can_fail") { helper(1) }
  it("d_T_can_fail") { is_expected.to be_empty }
  it("e_T_can_fail") { expect { check(5) }.to raise_error }
  it("a_T_not_known") { subject.run }
  it("b_T_not_known") { get "/" }
  it("c_T_not_known") { visit root_path }
  xit("a_T_disabled") { expect(add(1, 2)).to eq(3) }
  it "a_T_conditional_skip" do
    return unless File.exist?("fixture")
    expect(add(1, 2)).to eq(3)
  end
end
"#,
    );
    assert_answers(
        Language::Ruby,
        "test/a_test.rb",
        r#"
class ATest < Minitest::Test
  def add(a, b)
    a + b
  end
  def test_a_T_no_assertion; end
  def test_b_T_no_assertion
    add(1, 2)
  end
  def test_a_T_tautology
    assert true
  end
  def test_b_T_tautology
    assert_equal 1, 1
  end
  def test_a_T_can_fail
    assert_equal 3, add(1, 2)
  end
  def test_a_T_not_known
    unknown
  end
  def test_a_T_disabled
    skip
  end
end
"#,
    );
}

#[test]
fn test_php_answers() {
    assert_answers(
        Language::Php,
        "tests/ATest.php",
        r#"<?php
use PHPUnit\Framework\TestCase;
class ATest extends TestCase {
  private function add($a, $b) { return $a + $b; }
  private function check($a) { if ($a > 3) { throw new Exception('large'); } }
  private function helper($value) { $this->assertSame(2, $this->add($value, 1)); }
  public function test_a_T_no_assertion() {}
  public function test_b_T_no_assertion() { $sum = $this->add(1, 2); echo 'done'; }
  public function test_a_T_tautology() { $this->add(1, 2); $this->assertTrue(true); }
  public function test_b_T_tautology() { self::assertSame(1, 1); }
  public function test_a_T_can_fail() { $this->assertSame(3, $this->add(1, 2)); }
  public function test_b_T_can_fail() { $this->check(1); }
  public function test_c_T_can_fail() { $this->helper(1); }
  public function test_d_T_can_fail() { $this->expectException(X::class); }
  public function test_a_T_not_known() { $service->run(); }
  public function test_b_T_not_known() { $this->expectsNothing(); }
  public function test_c_T_not_known() { $this->get('/'); }
  public function test_a_T_disabled() { $this->markTestSkipped('later'); }
  public function test_a_T_conditional_skip() {
    if (!file_exists('fixture')) { return; }
    $this->assertSame(3, $this->add(1, 2));
  }
}
"#
        .replace("expectsNothing", "doesNothing")
        .as_str(),
    );
}

#[test]
fn test_c_answers() {
    assert_answers(
        Language::C,
        "tests/test_a.c",
        r#"
static int add(int a, int b) { return a + b; }
static void check_it(int a) { if (a > 3) { abort(); } }
static void helper(int value) { TEST_ASSERT_EQUAL_INT(2, add(value, 1)); }
void test_a_T_no_assertion(void) {}
void test_b_T_no_assertion(void) { int sum = add(1, 2); puts("done"); (void)sum; }
void test_a_T_tautology(void) { add(1, 2); TEST_ASSERT_TRUE(1); }
void test_b_T_tautology(void) { TEST_ASSERT_EQUAL_INT(1, 1); }
void test_a_T_can_fail(void) { TEST_ASSERT_EQUAL_INT(3, add(1, 2)); }
void test_b_T_can_fail(void) { check_it(1); }
void test_c_T_can_fail(void) { helper(1); }
void test_a_T_not_known(void) { remove("a"); }
void test_b_T_not_known(void) { RUN_ALL; }
void test_c_T_not_known(void) { int values[2]; int one = values[add(1, 2)]; }
void test_a_T_disabled(void) { TEST_IGNORE(); }
void test_a_T_conditional_skip(void) {
  if (getenv("FIXTURE") == NULL) { return; }
  TEST_ASSERT_EQUAL_INT(3, add(1, 2));
}
"#,
    );
}

#[test]
fn test_cpp_answers() {
    assert_answers(
        Language::Cpp,
        "tests/a_test.cpp",
        r#"
static int add(int a, int b) { return a + b; }
static void check_it(int a) { if (a > 3) { throw 1; } }
static void helper(int value) { EXPECT_EQ(2, add(value, 1)); }
TEST(Suite, A_T_NoAssertion) {}
TEST(Suite, B_T_NoAssertion) { int sum = add(1, 2); (void)sum; }
TEST_CASE("c_T_no_assertion") { add(1, 2); }
TEST(Suite, A_T_Tautology) { add(1, 2); EXPECT_TRUE(true); }
TEST_CASE("b_T_tautology") { REQUIRE(true); }
TEST(Suite, A_T_CanFail) { EXPECT_EQ(3, add(1, 2)); }
TEST(Suite, B_T_CanFail) { check_it(1); }
TEST(Suite, C_T_CanFail) { helper(1); }
TEST_CASE("d_T_can_fail") { REQUIRE(add(1, 2) == 3); }
TEST(Suite, A_T_NotKnown) { service.run(); }
TEST(Suite, B_T_NotKnown) { static_assert(add(1, 2) == 3); }
TEST(Suite, C_T_NotKnown) { Widget widget; }
TEST_F(Suite, D_T_NotKnown) {}
TEST(Suite, Compiles_T_NotKnown) {}
TEST(Suite, DISABLED_A_T_Disabled) { EXPECT_EQ(3, add(1, 2)); }
TEST(Suite, A_T_ConditionalSkip) {
  if (!std::filesystem::exists("fixture")) { return; }
  EXPECT_EQ(3, add(1, 2));
}
"#,
    );
}

#[test]
fn test_bash_answers() {
    assert_answers(
        Language::Bash,
        "tests/test_a.sh",
        r#"
nothing() { :; }
helper() { assertEquals 2 "$(add 1 1)"; }
testA_T_NoAssertion() { :; }
testB_T_NoAssertion() { nothing; }
testA_T_Tautology() { assertEquals 1 1; }
testB_T_Tautology() { assertTrue true; }
testA_T_CanFail() { assertEquals 3 "$(add 1 2)"; }
testB_T_CanFail() { helper; }
testA_T_NotKnown() { rm a; }
testB_T_NotKnown() { nothing; [ -f a ]; }
testA_T_Disabled() { startSkipping; }
"#,
    );
}

#[test]
fn test_helper_in_a_different_file_is_read() {
    let files = [
        (
            "test_a.py",
            "from helpers import check_it, touch\n\ndef test_a():\n    touch()\n\ndef test_b():\n    check_it(1)\n",
        ),
        (
            "helpers.py",
            "def touch():\n    pass\n\ndef check_it(value):\n    second(value)\n\ndef second(value):\n    assert value == 1\n",
        ),
    ];
    let expected = [("test_a", "no_assertion"), ("test_b", "can_fail")]
        .map(|(name, answer)| (name.to_string(), answer.to_string()));
    assert_eq!(answers_with(&files, &[]), expected);
}

#[test]
fn test_method_that_a_subtype_defines_again_is_not_known() {
    let base = "class Base:\n    def run(self):\n        pass\n\n    def go(self):\n        self.run()\n\ndef test_a():\n    base = Base()\n    base.go()\n";
    let answer = |source: &str| answers_with(&[("test_a.py", source)], &[]).remove(0).1;
    assert_eq!(answer(base), "no_assertion");
    let with_subtype =
        format!("{base}\nclass Other(Base):\n    def run(self):\n        raise ValueError()\n");
    assert_eq!(answer(&with_subtype), "not_known");
}

#[test]
fn test_configured_name_is_an_assertion() {
    let files = [(
        "test_a.py",
        "def same(a):\n    pass\n\ndef test_a():\n    same(1)\n",
    )];
    assert_eq!(answers_with(&files, &[])[0].1, "no_assertion");
    assert_eq!(answers_with(&files, &["same"])[0].1, "can_fail");
}

#[test]
fn test_hooks_and_fixtures_that_a_test_does_not_name() {
    let answer = |files: &[(&str, &str)]| {
        let answers = answers_with(files, &[]);
        answers.last().expect("a test").1.clone()
    };
    let python = |hook: &str| {
        format!("class TestA:\n    def teardown_method(self):\n        {hook}\n    def test_a(self):\n        pass\n")
    };
    assert_eq!(answer(&[("test_a.py", &python("pass"))]), "no_assertion");
    assert_eq!(
        answer(&[("test_a.py", &python("assert run()"))]),
        "can_fail"
    );
    let test = ("a/test_a.py", "def test_a(): pass\n");
    let fixture = "@pytest.fixture(autouse=True)\ndef clean(): yield\n";
    assert_eq!(answer(&[("conftest.py", fixture), test]), "not_known");
    assert_eq!(answer(&[("a/conftest.py", fixture), test]), "not_known");
    assert_eq!(answer(&[("b/conftest.py", fixture), test]), "no_assertion");
    let go = ("a_test.go", "package a\nfunc TestA(t *testing.T) {}\n");
    assert_eq!(answer(&[go]), "no_assertion");
    let main = (
        "main_test.go",
        "package a\nfunc TestMain(m *testing.M) {}\n",
    );
    assert_eq!(answer(&[main, go]), "not_known");
    let java = |hook: &str| {
        format!("class ATest {{ @AfterEach void after() {{ {hook} }} @Test void run() {{}} }}")
    };
    assert_eq!(answer(&[("ATest.java", &java(""))]), "no_assertion");
    assert_eq!(
        answer(&[("ATest.java", &java("assertTrue(done());"))]),
        "can_fail"
    );
    let c = "void tearDown(void) { TEST_ASSERT_TRUE(done()); }\nvoid test_a(void) {}\n";
    assert_eq!(answer(&[("tests/test_a.c", c)]), "can_fail");
}

#[test]
fn test_row_has_the_title_the_range_and_the_evidence() {
    let source = "describe('cart', () => {\n  it('adds', () => {\n    expect(true).toBe(true);\n  });\n});\n";
    let paths = [PathBuf::from("a.test.js")];
    let content = |_: &Path| Ok(source.as_bytes().to_vec());
    let index = CodeIndex::build(Path::new(""), &paths, &content, &|_: &Path| Vec::new());
    let none = HashSet::new();
    let read = |_: &str| Ok(source.as_bytes().to_vec());
    let analysis = Repository::of(&index, &none, &read)
        .report(&[(0, 0)])
        .unwrap();
    let row = &analysis.weak_tests[0];
    assert_eq!(row.name, "cart > adds");
    assert_eq!((row.line, row.end_line), (2, 4));
    assert_eq!(row.symbol, None);
    assert_eq!(row.evidence.as_deref(), Some("expect(true).toBe(true)"));
    assert_eq!(row.evidence_line, Some(3));
    assert_eq!(analysis.summary.findings, 1);
}

#[test]
fn test_loop_of_calls_ends() {
    let source = "def a():\n    b()\n\ndef b():\n    a()\n\ndef test_a():\n    a()\n";
    assert_eq!(
        answers_with(&[("test_a.py", source)], &[])[0].1,
        "no_assertion"
    );
}

/// A test that starts itself in a new process has the name of the variable
/// two times. A longer name that contains the name is a different variable.
#[test]
fn test_variable_of_the_environment_is_a_whole_word() {
    let test = |name: &str, variable: &str| {
        format!(
            "#[test] fn {name}() {{ if std::env::var(\"{variable}\").is_err() {{ return; }} \
             assert!(run()); }}\n"
        )
    };
    let answers = |second: &str| {
        let source = test("first", "DATABASE_URL") + &test("second", second);
        answers_with(&[("tests/a.rs", &source)], &[])
            .into_iter()
            .map(|(_, answer)| answer)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        answers("DATABASE_URL_TEST"),
        ["conditional_skip", "conditional_skip"]
    );
    assert_eq!(answers("DATABASE_URL"), ["can_fail", "can_fail"]);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_the_probes_of_many_tests_are_read_in_linear_time() {
    crate::index::timing::assert_scales_linearly("weak tests", 4_000, |count| {
        let source: String = (0..count)
            .map(|number| {
                format!(
                    "#[test] fn a{number}() {{ if std::env::var(\"V{number}\").is_err() \
                     {{ return; }} helper(); }}\nfn b{number}() {{ b{}(); }}\n",
                    number + 1
                )
            })
            .collect();
        let read = |_: &Path| Ok(source.as_bytes().to_vec());
        let paths = [PathBuf::from("src/lib.rs")];
        let index = CodeIndex::build(Path::new(""), &paths, &read, &|_: &Path| Vec::new());
        let assertions = HashSet::new();
        let read = |file: &str| read(Path::new(file));
        let tests: Vec<(usize, usize)> = (0..count).map(|case| (0, case)).collect();
        let started = crate::index::timing::Stopwatch::start();
        let repository = Repository::of(&index, &assertions, &read);
        let analysis = repository.report(&tests).unwrap();
        assert_eq!(analysis.summary.conditional_skip, count);
        started.elapsed()
    });
}
