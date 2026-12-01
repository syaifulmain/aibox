//! Deterministic `CommandRunner` test double.
//!
//! Health and service tests never touch systemd, Incus, UFW, or the host: every
//! external command is answered from a table or a closure, and the call log lets
//! a test prove which checks actually ran.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;

use aibox_core::process::{CommandOutput, CommandRunner};

/// Answers a `(program, args)` pair; boxed so [`StubRunner`] stays concrete.
type Handler = Box<dyn Fn(&str, &[&str]) -> CommandOutput>;

/// Records every command and answers through a pluggable handler.
pub struct StubRunner {
    calls: RefCell<Vec<String>>,
    sockets: RefCell<Vec<String>>,
    is_socket_writable: bool,
    handler: Handler,
}

impl StubRunner {
    /// Builds a runner from a handler closure, for stateful command sequences.
    pub fn new<F>(handler: F) -> Self
    where
        F: Fn(&str, &[&str]) -> CommandOutput + 'static,
    {
        Self {
            calls: RefCell::new(Vec::new()),
            sockets: RefCell::new(Vec::new()),
            is_socket_writable: false,
            handler: Box::new(handler),
        }
    }

    /// Builds a runner from `(program, args, output)` rows matched exactly.
    ///
    /// A command missing from the table returns exit code 127 and an
    /// `unexpected command` message, so an unplanned host call fails loudly
    /// instead of silently returning empty output.
    pub fn table(rows: Vec<(&str, &str, CommandOutput)>) -> Self {
        let mut outputs: BTreeMap<String, CommandOutput> = BTreeMap::new();
        for (program, args, output) in rows {
            outputs.insert(format!("{program} {args}").trim().to_string(), output);
        }
        Self::new(move |program, args| {
            let key = format!("{program} {}", args.join(" "));
            outputs
                .get(key.trim())
                .cloned()
                .unwrap_or_else(|| unexpected(program, args))
        })
    }

    /// Answers every command with an `unexpected command` failure and a closed socket.
    pub fn failing() -> Self {
        Self::new(unexpected)
    }

    pub fn with_socket_writable(mut self, writable: bool) -> Self {
        self.is_socket_writable = writable;
        self
    }

    /// Every command that reached the runner, formatted as `program args...`.
    pub fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    pub fn clear_calls(&self) {
        self.calls.borrow_mut().clear();
        self.sockets.borrow_mut().clear();
    }

    /// Number of logged commands whose `program args` starts with `prefix`.
    pub fn count_calls(&self, prefix: &str) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|call| call.starts_with(prefix))
            .count()
    }

    /// Socket paths passed to [`CommandRunner::socket_writable`].
    pub fn socket_calls(&self) -> Vec<String> {
        self.sockets.borrow().clone()
    }
}

impl CommandRunner for StubRunner {
    fn run(&self, program: &str, args: &[&str]) -> CommandOutput {
        self.calls
            .borrow_mut()
            .push(format!("{program} {}", args.join(" ")).trim().to_string());
        (self.handler)(program, args)
    }

    fn socket_writable(&self, path: &str) -> bool {
        self.sockets.borrow_mut().push(path.to_string());
        self.is_socket_writable
    }
}

/// Successful command output.
pub fn ok(stdout: impl Into<String>) -> CommandOutput {
    CommandOutput {
        exit_code: 0,
        std_out: stdout.into(),
        std_err: String::new(),
    }
}

/// Failed command output with the given stderr.
pub fn fail(exit_code: i32, stderr: impl Into<String>) -> CommandOutput {
    CommandOutput {
        exit_code,
        std_out: String::new(),
        std_err: stderr.into(),
    }
}

/// Output for a command the test did not plan for.
pub fn unexpected(program: &str, args: &[&str]) -> CommandOutput {
    CommandOutput {
        exit_code: 127,
        std_out: String::new(),
        std_err: format!("stub: unexpected command '{program} {}'", args.join(" ")),
    }
}
