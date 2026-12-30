//! The stdio transport of the MCP server.
//!
//! One thread reads stdin. A tool call runs on its own thread, one call at a
//! time. Thus the server reads a cancellation and the end of stdin during a call.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::error::ToolError;
use super::{JsonRpcError, JsonRpcRequest, JsonRpcResponse, McpServer};
use crate::core::Result;

pub(super) const MAX_LINE_SIZE: usize = 10 * 1024 * 1024;

/// The stack of a thread that runs a tool call. It is equal to the usual stack
/// of a main thread.
const CALL_STACK_SIZE: usize = 8 * 1024 * 1024;

/// The time between two checks for a client that went away.
const CLIENT_CHECK_INTERVAL: Duration = Duration::from_millis(100);

enum Event {
    Line(Vec<u8>),
    /// A line that is longer than `MAX_LINE_SIZE`.
    LongLine,
    /// The end of stdin, or a read error. The reader gives no more events.
    End(std::io::Result<()>),
    /// The answer of the tool call with this number.
    Answer(u64, JsonRpcResponse),
    Progress(u64, Value),
}

/// What the server does with a line, in the order of the lines.
enum Work {
    Request(JsonRpcRequest),
    ParseError(String),
}

/// The tool call that runs now.
struct Call {
    number: u64,
    id: Option<Value>,
    cancelled: Arc<AtomicBool>,
}

thread_local! {
    static PROGRESS: RefCell<Option<Progress>> = const { RefCell::new(None) };
    static CANCELLED: RefCell<Arc<AtomicBool>> = RefCell::default();
}

/// The cancellation flag of the tool call that runs on this thread.
pub(super) fn cancellation() -> Arc<AtomicBool> {
    CANCELLED.with(|flag| Arc::clone(&flag.borrow()))
}

struct Progress {
    events: Sender<Event>,
    number: u64,
    token: Value,
    step: u64,
}

/// Report completed steps on the call thread. Only the transport writes stdout.
pub(super) fn progress(message: &str) {
    PROGRESS.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.step += 1;
            let notification = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {
                    "progressToken": state.token,
                    "progress": state.step,
                    "message": message,
                }
            });
            let _ = state
                .events
                .send(Event::Progress(state.number, notification));
        }
    });
}

/// Answers the lines of `reader` until its end.
///
/// The server answers each request that it read before the end. But when
/// `client_is_gone` tells that nobody reads the answers, the server stops and
/// does not wait for the call that runs.
pub(super) fn serve<R, W>(
    server: &Arc<McpServer>,
    reader: R,
    mut writer: W,
    client_is_gone: impl Fn() -> bool,
) -> Result<()>
where
    R: BufRead + Send + 'static,
    W: Write,
{
    let (sender, events) = channel();
    let lines = sender.clone();
    std::thread::Builder::new()
        .name("mcp-stdin".to_string())
        .spawn(move || read_lines(reader, &lines))?;

    let mut waiting: VecDeque<Work> = VecDeque::new();
    let mut call: Option<Call> = None;
    let mut calls = 0;
    let mut end = None;
    loop {
        while call.is_none() {
            match waiting.pop_front() {
                None => break,
                Some(Work::ParseError(detail)) => write_parse_error(&mut writer, &detail)?,
                Some(Work::Request(request)) if request.method == "tools/call" => {
                    calls += 1;
                    call = Some(start_call(server, calls, request, sender.clone())?);
                }
                Some(Work::Request(request)) => {
                    write_response(&mut writer, &server.handle_request(request))?;
                }
            }
        }
        if call.is_none() {
            if let Some(end) = end {
                return Ok(end?);
            }
        }

        let event = if end.is_none() {
            events.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            events.recv_timeout(CLIENT_CHECK_INTERVAL)
        };
        match event {
            Ok(Event::Line(line)) => match parse_line(&line) {
                Some(Work::Request(request)) if request.id.is_none() => {
                    notify(&request, &mut call, &mut waiting);
                }
                // A `ping` asks if the server lives, thus it does not wait for a call.
                Some(Work::Request(request)) if request.method == "ping" => {
                    write_response(&mut writer, &server.handle_request(request))?;
                }
                Some(work) => waiting.push_back(work),
                None => {}
            },
            Ok(Event::LongLine) => waiting.push_back(Work::ParseError(
                "request line exceeds size limit".to_string(),
            )),
            Ok(Event::End(result)) => end = Some(result),
            Ok(Event::Progress(number, notification)) => {
                if call.as_ref().is_some_and(|call| call.number == number) {
                    write_response(&mut writer, &notification)?;
                }
            }
            Ok(Event::Answer(number, response)) => {
                // The answer of a cancelled call has a different number.
                if call.as_ref().is_some_and(|call| call.number == number) {
                    call = None;
                    write_response(&mut writer, &response)?;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if client_is_gone() {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Handles a message without an `id`. It gets no answer.
///
/// A `notifications/cancelled` stops the request that it names. The client does
/// not get an answer for that request. The thread of a call that runs ends at its next
/// read of a file, or at the end of the call.
fn notify(notification: &JsonRpcRequest, call: &mut Option<Call>, waiting: &mut VecDeque<Work>) {
    if notification.method != "notifications/cancelled" {
        return;
    }
    let Some(id) = notification
        .params
        .as_ref()
        .and_then(|params| params.get("requestId"))
    else {
        return;
    };
    if let Some(stopped) = call.take_if(|call| call.id.as_ref() == Some(id)) {
        stopped.cancelled.store(true, Ordering::Relaxed);
    }
    waiting
        .retain(|work| !matches!(work, Work::Request(request) if request.id.as_ref() == Some(id)));
}

fn start_call(
    server: &Arc<McpServer>,
    number: u64,
    request: JsonRpcRequest,
    events: Sender<Event>,
) -> Result<Call> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let call = Call {
        number,
        id: request.id.clone(),
        cancelled: Arc::clone(&cancelled),
    };
    let server = Arc::clone(server);
    std::thread::Builder::new()
        .name("mcp-call".to_string())
        .stack_size(CALL_STACK_SIZE)
        .spawn(move || {
            CANCELLED.set(cancelled);
            if let Some(token) = request.params.as_ref()
                .and_then(|params| params.pointer("/_meta/progressToken"))
                .filter(|token| token.is_string() || token.is_number())
            {
                PROGRESS.set(Some(Progress {
                    events: events.clone(),
                    number,
                    token: token.clone(),
                    step: 0,
                }));
            }
            let id = request.id.clone();
            let response = catch_unwind(AssertUnwindSafe(|| server.handle_request(request)))
                .unwrap_or_else(|_| JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id,
                    result: Some(
                        ToolError::internal(
                            "The tool stopped because of a defect in omen. The log of the server has the details.",
                        )
                        .to_result(),
                    ),
                    error: None,
                });
            // The server can be at its end, and then nobody reads the answer.
            let _ = events.send(Event::Answer(number, response));
        })?;
    Ok(call)
}

/// Sends each line of the reader, and then its end.
fn read_lines(mut reader: impl BufRead, events: &Sender<Event>) {
    let end = loop {
        let event = match read_line(&mut reader) {
            Ok(Some(event)) => event,
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        };
        if events.send(event).is_err() {
            return;
        }
    };
    let _ = events.send(Event::End(end));
}

fn read_line(reader: &mut impl BufRead) -> std::io::Result<Option<Event>> {
    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take((MAX_LINE_SIZE + 2) as u64)
        .read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    let has_newline = bytes.last() == Some(&b'\n');
    let content_len = bytes.len().saturating_sub(usize::from(has_newline));
    if content_len > MAX_LINE_SIZE {
        if !has_newline {
            discard_until_newline(reader)?;
        }
        return Ok(Some(Event::LongLine));
    }
    if has_newline {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    Ok(Some(Event::Line(bytes)))
}

fn discard_until_newline(reader: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return Ok(());
        }
        if let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            reader.consume(position + 1);
            return Ok(());
        }
        let length = buffer.len();
        reader.consume(length);
    }
}

fn parse_line(bytes: &[u8]) -> Option<Work> {
    if bytes.is_empty() {
        return None;
    }
    Some(match std::str::from_utf8(bytes) {
        Ok(line) => match serde_json::from_str(line) {
            Ok(request) => Work::Request(request),
            Err(error) => Work::ParseError(error.to_string()),
        },
        Err(error) => Work::ParseError(format!("invalid UTF-8: {error}")),
    })
}

fn write_parse_error(writer: &mut impl Write, detail: &str) -> Result<()> {
    write_response(
        writer,
        &JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: Some(JsonRpcError {
                code: -32700,
                message: format!("Parse error: {detail}"),
                data: None,
            }),
        },
    )
}

fn write_response(writer: &mut impl Write, response: &impl serde::Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(response)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()?;
    Ok(())
}

/// True if no process has the other end of stdout open.
#[cfg(unix)]
pub(super) fn stdout_is_closed() -> bool {
    let mut stdout = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: 0,
        revents: 0,
    };
    // SAFETY: the pointer is to one valid `pollfd`, and the count is 1. The
    // timeout 0 makes the call return at once.
    let ready = unsafe { libc::poll(&mut stdout, 1, 0) };
    ready > 0 && stdout.revents & (libc::POLLERR | libc::POLLHUP) != 0
}

/// The server has no such check on this system, thus it completes the call.
#[cfg(not(unix))]
pub(super) fn stdout_is_closed() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn cold_search_reports_progress_only_to_clients_that_request_it() {
        for token in [json!("search-1"), json!(42), Value::Null] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::write(
                directory.path().join("a.py"),
                "def available():\n    pass\n",
            )
            .unwrap();
            let server = Arc::new(McpServer::new(
                directory.path().to_path_buf(),
                crate::config::Config::default(),
            ));
            let mut request = json!({"jsonrpc":"2.0", "id":1,"method":"tools/call",
                "params":{"name":"search","arguments":{"query":"available"}}});
            if !token.is_null() {
                request["params"]["_meta"] = json!({"progressToken":token});
            }
            let mut output = Vec::new();
            serve(
                &server,
                std::io::Cursor::new(format!("{request}\n")),
                &mut output,
                || false,
            )
            .unwrap();
            let mut messages: Vec<Value> = String::from_utf8(output)
                .unwrap()
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let answer = messages.pop().unwrap();
            assert_eq!(answer["id"], 1);
            assert!(answer.get("result").is_some(), "{answer}");
            if token.is_null() {
                assert!(messages.is_empty());
            } else {
                assert!(messages.len() >= 2, "{messages:?}");
                for (i, m) in messages.iter().enumerate() {
                    assert_eq!(m["method"], "notifications/progress");
                    assert_eq!(m["params"]["progressToken"], token);
                    assert_eq!(m["params"]["progress"], i + 1);
                    assert!(m["params"]["message"].is_string());
                }
            }
        }
    }
    use super::*;
    use std::sync::mpsc::Receiver;

    use serde_json::json;

    /// A reader that gives the bytes that a test sends, and then the end.
    struct Lines(Receiver<Vec<u8>>, std::io::Cursor<Vec<u8>>);

    impl Read for Lines {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            loop {
                let read = self.1.read(buffer)?;
                if read > 0 {
                    return Ok(read);
                }
                match self.0.recv() {
                    Ok(bytes) => self.1 = std::io::Cursor::new(bytes),
                    Err(_) => return Ok(0),
                }
            }
        }
    }

    fn cancel_of(id: Value) -> JsonRpcRequest {
        serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "timeout"},
        }))
        .unwrap()
    }

    fn request(id: Value) -> Work {
        Work::Request(
            serde_json::from_value(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call"}))
                .unwrap(),
        )
    }

    #[test]
    fn a_cancellation_stops_the_call_and_removes_a_waiting_request() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut call = Some(Call {
            number: 1,
            id: Some(json!("a")),
            cancelled: Arc::clone(&flag),
        });
        let mut waiting: VecDeque<Work> = [request(json!(2)), request(json!(3))].into();

        notify(&cancel_of(json!(2)), &mut call, &mut waiting);
        assert!(call.is_some());
        assert_eq!(waiting.len(), 1);

        notify(&cancel_of(json!("a")), &mut call, &mut waiting);
        assert!(call.is_none());
        assert!(flag.load(Ordering::Relaxed));
        assert_eq!(waiting.len(), 1);

        notify(&cancel_of(json!("unknown")), &mut call, &mut waiting);
        assert_eq!(waiting.len(), 1);
    }

    #[test]
    fn the_server_stops_during_a_call_when_the_client_is_gone() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("a.py"), "x = 1\n").unwrap();
        let server = Arc::new(McpServer::new(
            directory.path().to_path_buf(),
            crate::config::Config::default(),
        ));
        // The call waits for this lock, thus it cannot end.
        let _lock = server.search_engines.lock();
        let (sender, receiver) = channel();
        let line = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "x"}},
        });
        sender.send(format!("{line}\n").into_bytes()).unwrap();
        drop(sender);
        let reader = std::io::BufReader::new(Lines(receiver, std::io::Cursor::default()));
        let mut output = Vec::new();
        serve(&server, reader, &mut output, || true).unwrap();
        assert!(output.is_empty());
    }

    #[test]
    fn a_ping_and_the_next_call_do_not_wait_for_a_cancelled_call() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("a.py"), "x = 1\n").unwrap();
        let server = Arc::new(McpServer::new(
            directory.path().to_path_buf(),
            crate::config::Config::default(),
        ));
        let lock = server.search_engines.lock();
        let mut input = String::new();
        for message in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "search", "arguments": {"query": "x"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                   "params": {"requestId": 1}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                   "params": {"name": "satd", "arguments": {}}}),
        ] {
            input.push_str(&format!("{message}\n"));
        }
        let mut output = Vec::new();
        serve(&server, std::io::Cursor::new(input), &mut output, || false).unwrap();
        drop(lock);
        let ids: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].clone())
            .collect();
        assert_eq!(ids, [json!(2), json!(3)]);
    }

    #[test]
    fn a_panic_in_a_tool_is_a_tool_error_and_the_server_continues() {
        let (sender, events) = channel();
        let server = Arc::new(McpServer::new(
            std::path::PathBuf::from("/"),
            crate::config::Config::default(),
        ));
        let Work::Request(mut request) = request(json!(9)) else {
            unreachable!();
        };
        request.method = super::super::PANIC_METHOD.to_string();
        start_call(&server, 1, request, sender).unwrap();
        let Ok(Event::Answer(1, response)) = events.recv() else {
            panic!("no answer");
        };
        assert_eq!(response.id, Some(json!(9)));
        let result = response.result.unwrap();
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"]["error"]["code"], "internal");
    }
}
