//! The behaviour of the `omen` process on its standard streams: stdout holds
//! only the report or the protocol, and the MCP server obeys its client.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;

/// The time in which a correct server gives an answer on a slow machine.
const TIME_LIMIT: Duration = Duration::from_secs(120);

fn omen(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_omen"));
    command
        .arg("-p")
        .arg(directory)
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn git(directory: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(arguments)
        .current_dir(directory)
        .stdout(Stdio::null())
        .status()
        .expect("git starts");
    assert!(status.success(), "git {arguments:?}");
}

/// A git repository in which the file walk writes log lines from its threads.
fn repository_with_ignored_files() -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let root = directory.path();
    std::fs::write(root.join(".gitignore"), "*.log\nbuild/\n").expect("write .gitignore");
    std::fs::create_dir(root.join("build")).expect("create build");
    for index in 0..30 {
        std::fs::write(
            root.join(format!("m{index}.py")),
            format!("# TODO: item {index}\ndef f{index}(x):\n    return x\n"),
        )
        .expect("write a source file");
        std::fs::write(root.join(format!("m{index}.log")), "text\n").expect("write a log file");
        std::fs::write(root.join(format!("build/b{index}.py")), "x = 1\n").expect("write a file");
    }
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "first"]);
    directory
}

/// An MCP server process with a time limit for each answer.
struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Server {
    fn start(mut command: Command) -> Self {
        let mut child = command
            .arg("mcp")
            .stderr(Stdio::null())
            .spawn()
            .expect("omen mcp starts");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if line.map_or(true, |line| sender.send(line).is_err()) {
                    break;
                }
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{message}").expect("write a message");
        stdin.flush().expect("flush a message");
    }

    fn next(&mut self) -> Value {
        match self.lines.recv_timeout(TIME_LIMIT) {
            Ok(line) => serde_json::from_str(&line)
                .unwrap_or_else(|error| panic!("a line is not JSON: {error}: {line}")),
            Err(error) => panic!("the server gave no answer: {error}"),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn call(id: u64, tool: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    })
}

fn output(command: &mut Command) -> Output {
    command.stdin(Stdio::null()).output().expect("omen starts")
}

#[test]
fn verbose_logs_do_not_go_into_the_json_report() {
    let directory = repository_with_ignored_files();
    let result = output(omen(directory.path()).args(["-v", "-f", "json", "satd"]));
    assert!(result.status.success());
    let report: Value = serde_json::from_slice(&result.stdout).expect("stdout is one JSON value");
    assert_eq!(report["items"].as_array().expect("items").len(), 30);
    let logs = String::from_utf8_lossy(&result.stderr);
    assert!(logs.contains("DEBUG"), "the logs go to stderr: {logs}");
    assert!(!logs.contains('\u{1b}'), "no color codes in a pipe: {logs}");
}

#[test]
fn a_verbose_mcp_server_answers_a_tool_call() {
    let directory = repository_with_ignored_files();
    for (argument, environment) in [(Some("-v"), None), (None, Some("info"))] {
        let mut command = omen(directory.path());
        command.args(argument);
        if let Some(filter) = environment {
            command.env("RUST_LOG", filter);
        }
        let mut server = Server::start(command);
        for id in 1..=3 {
            server.send(&call(id, "satd", json!({})));
            let answer = server.next();
            assert_eq!(answer["id"], id);
            assert_eq!(answer["result"].get("isError"), None, "{answer}");
        }
    }
}
