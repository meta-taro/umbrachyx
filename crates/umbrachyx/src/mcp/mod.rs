//! The Model Context Protocol, for one agent over standard input and
//! output: the agent's host starts `umbrachyx mcp` and exchanges JSON-RPC
//! messages with it, one per line.
//!
//! The session holds one capability token, given when it starts, and checks
//! it on every tool call before anything is read or written. Who the agent
//! is and the branch its writes go to come from the token, never from the
//! agent's requests. Every read a tool answers is recorded in the log
//! under the token's holder (see `reads`). Only `initialize`, `ping`,
//! `tools/list` and
//! `tools/call` are served.

mod about;
mod only_if;
mod paging;
mod reads;
mod tools;

use std::io::{self, BufRead, Read, Write};

use biscuit_auth::PublicKey;
use serde_json::{Value, json};

use crate::capability::{Denied, Holder, Operation, Reads, Verified};
use crate::log::Storage;
use crate::reads_report::ReadOf;
use crate::store::{Clock, Store};

/// The newest protocol version spoken, and the older ones still accepted.
const PROTOCOL_VERSION: &str = "2025-06-18";
const OLDER_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];

/// The longest message read, as for a command to the Redis server.
pub const MAX_LINE: usize = 1 << 20;

// JSON-RPC error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub struct Session<S: Storage, C: Clock> {
    store: Store<S, C>,
    /// The token, its signatures checked once, when the session started.
    token: Verified,
    holder: Holder,
}

impl<S: Storage, C: Clock> Session<S, C> {
    /// Refuses a token not signed by `root`, so a session never starts with
    /// one that could not allow anything.
    pub fn new(store: Store<S, C>, token: &[u8], root: PublicKey) -> Result<Self, Denied> {
        let token = Verified::new(token, root)?;
        let holder = token.holder()?;
        Ok(Self {
            store,
            token,
            holder,
        })
    }

    /// Answers requests from `input`, one per line, until it ends. A line
    /// longer than [`MAX_LINE`] is answered with an error and skipped
    /// without being held whole.
    pub fn serve(&mut self, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let limit = u64::try_from(MAX_LINE + 1).unwrap_or(u64::MAX);
            if (&mut input).take(limit).read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            let reply = if line.len() > MAX_LINE && !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
                Some(error(
                    &Value::Null,
                    INVALID_REQUEST,
                    "a message is limited to 1 MiB",
                ))
            } else {
                match std::str::from_utf8(&line) {
                    Ok(text) if text.trim().is_empty() => None,
                    Ok(text) => self.handle(text),
                    Err(_) => Some(error(&Value::Null, PARSE_ERROR, "not UTF-8")),
                }
            };
            if let Some(reply) = reply {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
            self.sync_reads();
        }
    }

    /// Writes the records of the reads answered, once the reply is out:
    /// the agent does not wait for them, and the next request waits only
    /// if it comes while they are being synced. A log that refuses them
    /// takes no more records, and every read is refused from then on.
    fn sync_reads(&mut self) {
        if let Err(error) = self.store.sync_reads() {
            eprintln!("umbrachyx: reads could not be recorded: {error}");
        }
    }

    /// Answers one JSON-RPC message. A notification gets no reply.
    pub fn handle(&mut self, line: &str) -> Option<String> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Some(error(&Value::Null, PARSE_ERROR, "not JSON"));
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            let id = message.get("id").cloned().unwrap_or(Value::Null);
            return Some(error(&id, INVALID_REQUEST, "not a JSON-RPC request"));
        };
        // Without an id it is a notification, such as
        // `notifications/initialized`, and nothing is sent back.
        let id = message.get("id")?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let reply = match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_list() })),
            "tools/call" => self.call(&params),
            _ => Err((METHOD_NOT_FOUND, format!("no method {method:?}"))),
        };
        Some(match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
            Err((code, message)) => error(id, code, &message),
        })
    }

    fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
        let outcome = match about::call(self, name, &arguments) {
            Some(outcome) => self.recorded_about(name, outcome),
            None => match reads::call(self, name, &arguments) {
                Some(outcome) => outcome,
                None => tools::call(self, name, &arguments)
                    .ok_or_else(|| (INVALID_PARAMS, format!("no tool {name:?}")))?,
            },
        };
        // A refusal or a bad argument is the tool's result, which the agent
        // reads, not a protocol error.
        let (text, is_error) = match outcome {
            Ok(value) => (value.to_string(), false),
            Err(message) => (message, true),
        };
        Ok(json!({
            "content": [{"type": "text", "text": text}],
            "isError": is_error,
        }))
    }

    /// `outcome` of `status` or `permissions`, once it is noted as a read
    /// of the session's own branch and how many rows it returned, or as
    /// refused: both read what the store holds of the token's branch.
    fn recorded_about(
        &mut self,
        name: &str,
        outcome: Result<Value, String>,
    ) -> Result<Value, String> {
        let branch = self.holder.branch.clone();
        match outcome {
            Ok(value) => {
                let rows = ["decisions", "tables"]
                    .iter()
                    .find_map(|field| value[*field].as_array())
                    .map_or(0, Vec::len);
                self.note(ReadOf::listing(name, &branch, b"", rows))?;
                Ok(value)
            }
            Err(refusal) if refusal.starts_with("refused") => {
                Err(self.denied(ReadOf::listing(name, &branch, b"", 0), refusal))
            }
            Err(other) => Err(other),
        }
    }

    /// Asks the token whether this one key may be read or written on
    /// `branch`. The column is the last part of the key, as in
    /// `player/42/gems`. The purpose is the token's own.
    fn check(&self, operation: Operation, branch: &str, key: &str) -> Result<(), Denied> {
        self.reads().check(operation, branch, key)
    }

    /// The token, for the questions a connection to the server asks of
    /// one too.
    fn reads(&self) -> Reads<'_> {
        Reads::new(&self.token, &self.holder)
    }
}

/// The tools that read and write the data, then the ones an agent asks
/// about itself with.
fn tool_list() -> Value {
    let mut tools = tools::list();
    if let Value::Array(listed) = &mut tools {
        listed.extend(about::list());
        listed.extend(reads::list());
    }
    tools
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|asked| *asked == PROTOCOL_VERSION || OLDER_VERSIONS.contains(asked))
        .unwrap_or(PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "umbrachyx", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}
