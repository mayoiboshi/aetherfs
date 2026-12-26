use std::io::Write;

use clap::Parser;
use clap::error::ErrorKind;
use serde_json::{Value, json};

use crate::cli::Cli;
use crate::commands;
use aetherfs_sandbox::SandboxError;
use aetherfs_workspace::WorkspaceError;

/// Standard output payload from a successful (or non-policy-failing) command invocation.
pub struct CommandOutput {
    /// Structured JSON payload emitted when `--json` is enabled.
    pub payload: Value,
    /// Human-readable text emitted when `--json` is disabled.
    pub human: String,
    /// Process exit code (`0` normally; child exit code for `afs run`).
    pub exit_code: i32,
    pub silent: bool,
    /// Optional structured error receipt emitted on stdout (for `--json-errors` / `--json`) or stderr.
    pub error_receipt: Option<Value>,
}

impl CommandOutput {
    pub fn ok(payload: Value, human: String) -> Self {
        Self {
            payload,
            human,
            exit_code: 0,
            silent: false,
            error_receipt: None,
        }
    }

    pub fn with_exit(payload: Value, human: String, exit_code: i32) -> Self {
        Self {
            payload,
            human,
            exit_code,
            silent: false,
            error_receipt: None,
        }
    }

    pub fn already_printed(exit_code: i32) -> Self {
        Self {
            payload: Value::Null,
            human: String::new(),
            exit_code,
            silent: true,
            error_receipt: None,
        }
    }

    pub fn host_failure(exit_code: i32, error: &aetherfs_host::HostErrorPayload) -> Self {
        let receipt = json!({
            "ok": false,
            "exit_code": exit_code,
            "error": {
                "code": error.code,
                "category": error.category,
                "message": error.message,
                "recovery": error.recovery,
                "next_command": error.next_command,
            }
        });
        let mut human = format!(
            "error [{}] (exit {}): {}\n",
            error.code, exit_code, error.message
        );
        if let Some(rec) = &error.recovery {
            human.push_str(&format!("recovery: {rec}\n"));
        }
        if let Some(next) = &error.next_command {
            human.push_str(&format!("next command: {next}\n"));
        }
        Self {
            payload: receipt.clone(),
            human,
            exit_code,
            silent: false,
            error_receipt: Some(receipt),
        }
    }
}

/// Normalized error view mapped onto the AetherFS exit-code contract.
pub struct NormalizedError {
    pub exit_code: i32,
    pub code: String,
    pub category: &'static str,
    pub message: String,
    pub recovery: String,
    pub next_command: Option<String>,
}

impl NormalizedError {
    pub fn from_workspace(err: WorkspaceError) -> Self {
        match &err {
            WorkspaceError::PolicyRefusal {
                code,
                message,
                recovery,
                next_command,
            } => Self {
                exit_code: 3,
                code: (*code).to_string(),
                category: "policy",
                message: message.clone(),
                recovery: recovery.clone(),
                next_command: next_command.clone(),
            },
            WorkspaceError::UsageError(message) => Self {
                exit_code: 2,
                code: "USAGE_ERROR".to_string(),
                category: "usage",
                message: message.clone(),
                recovery: "Check command flags and arguments with `afs --help`".to_string(),
                next_command: Some("afs --help".to_string()),
            },
            WorkspaceError::Sandbox(SandboxError::PolicyViolation(message)) => Self {
                exit_code: 3,
                code: "SANDBOX_POLICY_VIOLATION".to_string(),
                category: "policy",
                message: message.clone(),
                recovery: "Remove overlapping `--allow-write` paths or use a sandboxed path inside work/ or outputs/".to_string(),
                next_command: None,
            },
            _ => {
                let code = err.error_code().to_string();
                let recovery = match code.as_str() {
                    "NOT_FOUND" => "Verify the workspace, snapshot, or file ID/path exists via `afs status`",
                    "GIT_FAILED" => "Inspect the repository state and git error message before retrying",
                    "IO_ERROR" | "APFS_ERROR" | "CAS_ERROR" => "Check APFS volume space/permissions and run `afs repair` if interrupted",
                    "SANDBOX_ERROR" => "Check sandbox profile flags or run on macOS with sandbox-exec available",
                    _ => "Inspect the error message and retry after resolving the underlying cause",
                };
                Self {
                    exit_code: err.exit_code().clamp(1, 3),
                    code,
                    category: "operational",
                    message: err.to_string(),
                    recovery: recovery.to_string(),
                    next_command: err.next_command().map(str::to_string),
                }
            }
        }
    }

    pub fn to_receipt_json(&self) -> Value {
        json!({
            "ok": false,
            "exit_code": self.exit_code,
            "error": {
                "code": self.code,
                "category": self.category,
                "message": self.message,
                "recovery": self.recovery,
                "next_command": self.next_command,
            }
        })
    }

    pub fn human_text(&self) -> String {
        let mut out = format!(
            "error [{}] (exit {}): {}\nrecovery: {}",
            self.code, self.exit_code, self.message, self.recovery
        );
        if let Some(next) = &self.next_command {
            out.push_str(&format!("\nnext command: {next}"));
        }
        out.push('\n');
        out
    }
}

/// Entry point invoked by `src/main.rs`; returns the process exit code.
pub fn run_cli_entry() -> i32 {
    run_cli_with_args(std::env::args().collect())
}

/// Testable entry point accepting an explicit argv vector.
pub fn run_cli_with_args(raw_args: Vec<String>) -> i32 {
    // Flags after `--` belong to the child command (e.g. `afs run -- ...`), not `afs`.
    let afs_flags: Vec<&str> = raw_args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .map(String::as_str)
        .collect();
    let wants_json_errors = afs_flags.iter().any(|a| *a == "--json-errors");

    let cli = match Cli::try_parse_from(&raw_args) {
        Ok(cli) => cli,
        Err(err) => {
            return match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    let _ = err.print();
                    let _ = std::io::stdout().flush();
                    0
                }
                _ => {
                    if wants_json_errors {
                        let clean_msg = clean_ansi(&err.to_string());
                        let receipt = json!({
                            "ok": false,
                            "exit_code": 2,
                            "error": {
                                "code": "USAGE_ERROR",
                                "category": "usage",
                                "message": clean_msg,
                                "recovery": "Run `afs --help` or `afs <subcommand> --help` to check flags and arguments",
                                "next_command": "afs --help",
                            }
                        });
                        println!("{}", serde_json::to_string(&receipt).unwrap_or_else(|_| "{}".into()));
                        let _ = std::io::stdout().flush();
                    } else {
                        let _ = err.print();
                        let _ = std::io::stderr().flush();
                    }
                    2
                }
            };
        }
    };

    let json_mode = cli.json;
    let json_errors = cli.json_errors || wants_json_errors;
    match commands::execute(cli) {
        Ok(out) => {
            if out.silent {
                let _ = std::io::stdout().flush();
            } else if let Some(receipt) = &out.error_receipt {
                if json_mode || json_errors || wants_json_errors {
                    println!("{}", serde_json::to_string(receipt).unwrap_or_else(|_| "{}".into()));
                    let _ = std::io::stdout().flush();
                } else {
                    eprint!("{}", out.human);
                    if !out.human.ends_with('\n') {
                        eprintln!();
                    }
                    let _ = std::io::stderr().flush();
                }
            } else if json_mode {
                println!("{}", serde_json::to_string_pretty(&out.payload).unwrap_or_else(|_| "{}".into()));
            } else if !out.human.is_empty() {
                print!("{}", out.human);
                if !out.human.ends_with('\n') {
                    println!();
                }
            }
            let _ = std::io::stdout().flush();
            out.exit_code
        }
        Err(err) => {
            let norm = NormalizedError::from_workspace(err);
            if json_errors {
                println!("{}", serde_json::to_string(&norm.to_receipt_json()).unwrap_or_else(|_| "{}".into()));
                let _ = std::io::stdout().flush();
            } else {
                eprint!("{}", norm.human_text());
                let _ = std::io::stderr().flush();
            }
            norm.exit_code
        }
    }
}

fn clean_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    let mut trimmed = out.trim().to_string();
    if trimmed.len() > 2000 {
        trimmed.truncate(2000);
        trimmed.push_str("...");
    }
    trimmed
}
