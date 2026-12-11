// SPDX-License-Identifier: GPL-3.0-only
//! Command execution abstraction supporting live streaming output, safe stdin
//! piping for secrets (LUKS2/chpasswd), and deterministic dry-run planning.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::thread;

use crate::{AchrustError, Result};

/// Specification for an external system command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Optional sensitive data piped to stdin (never printed in logs/argv).
    pub stdin_data: Option<String>,
}

impl CommandSpec {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            stdin_data: None,
        }
    }

    /// Attaches sensitive stdin payload (e.g. LUKS2 passphrase or `chpasswd` line).
    pub fn with_stdin(mut self, data: impl Into<String>) -> Self {
        self.stdin_data = Some(data.into());
        self
    }

    /// Formats the command as a readable shell line for logging and dry-run plans.
    pub fn display_line(&self) -> String {
        let base = if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        };
        if self.stdin_data.is_some() {
            format!("{base} < [redacted-stdin]")
        } else {
            base
        }
    }
}

/// A single stdout/stderr line streamed from a running command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamLine {
    pub is_stderr: bool,
    pub line: String,
}

/// Output returned by running a [`CommandSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Trait abstracting OS command invocation for testability, live streaming, and dry-run previews.
pub trait CommandRunner: Send + Sync {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput>;

    fn run_streaming(
        &self,
        spec: &CommandSpec,
        on_line: &mut dyn FnMut(StreamLine),
    ) -> Result<CommandOutput> {
        let out = self.run(spec)?;
        for line in out.stdout.lines() {
            on_line(StreamLine {
                is_stderr: false,
                line: line.to_string(),
            });
        }
        for line in out.stderr.lines() {
            on_line(StreamLine {
                is_stderr: true,
                line: line.to_string(),
            });
        }
        Ok(out)
    }
}

/// Real command runner that invokes binaries on the host OS with real-time piped streaming.
#[derive(Debug, Default)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        let mut noop = |_line: StreamLine| {};
        self.run_streaming(spec, &mut noop)
    }

    fn run_streaming(
        &self,
        spec: &CommandSpec,
        on_line: &mut dyn FnMut(StreamLine),
    ) -> Result<CommandOutput> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if spec.stdin_data.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn()?;

        if let Some(payload) = &spec.stdin_data
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin.write_all(payload.as_bytes())?;
            stdin.flush()?;
        }

        let (tx, rx) = mpsc::channel::<StreamLine>();

        let stdout_handle = child.stdout.take().map(|stdout| {
            let tx_out = tx.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    let _ = tx_out.send(StreamLine {
                        is_stderr: false,
                        line,
                    });
                }
            })
        });

        let stderr_handle = child.stderr.take().map(|stderr| {
            let tx_err = tx.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(std::result::Result::ok) {
                    let _ = tx_err.send(StreamLine {
                        is_stderr: true,
                        line,
                    });
                }
            })
        });

        drop(tx);

        let mut stdout_lines = Vec::new();
        let mut stderr_lines = Vec::new();
        for ev in rx {
            if ev.is_stderr {
                stderr_lines.push(ev.line.clone());
            } else {
                stdout_lines.push(ev.line.clone());
            }
            on_line(ev);
        }

        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }

        let status = child.wait()?;
        let stdout = stdout_lines.join("\n");
        let stderr = stderr_lines.join("\n");

        if !status.success() {
            return Err(AchrustError::CommandFailed {
                cmd: spec.display_line(),
                code: status.code(),
                stderr,
            });
        }

        Ok(CommandOutput {
            status_code: status.code().unwrap_or(0),
            stdout,
            stderr,
        })
    }
}

/// Dry-run command runner that records commands without mutating the system.
#[derive(Debug, Default)]
pub struct DryRunRunner {
    recorded: Mutex<Vec<CommandSpec>>,
}

impl DryRunRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn commands(&self) -> Vec<String> {
        self.recorded
            .lock()
            .expect("dry-run mutex poisoned")
            .iter()
            .map(CommandSpec::display_line)
            .collect()
    }
}

impl CommandRunner for DryRunRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        self.recorded
            .lock()
            .expect("dry-run mutex poisoned")
            .push(spec.clone());
        Ok(CommandOutput {
            status_code: 0,
            stdout: format!("[dry-run] {}", spec.display_line()),
            stderr: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_records_and_redacts_stdin() {
        let runner = DryRunRunner::new();
        let spec = CommandSpec::new("cryptsetup", ["luksFormat", "/dev/vda2"])
            .with_stdin("super-secret-passphrase\n");
        let mut seen = Vec::new();
        let out = runner
            .run_streaming(&spec, &mut |ev| seen.push(ev.line))
            .unwrap();
        assert_eq!(out.status_code, 0);
        assert_eq!(
            runner.commands(),
            vec!["cryptsetup luksFormat /dev/vda2 < [redacted-stdin]"]
        );
        assert!(!seen[0].contains("super-secret-passphrase"));
    }

    #[test]
    fn system_runner_streams_stdout_and_pipes_stdin() {
        let runner = SystemRunner;
        let spec = CommandSpec::new("cat", Vec::<String>::new()).with_stdin("hello\nachrust\n");
        let mut streamed = Vec::new();
        let out = runner
            .run_streaming(&spec, &mut |ev| streamed.push(ev.line))
            .unwrap();
        assert_eq!(out.status_code, 0);
        assert_eq!(streamed, vec!["hello", "achrust"]);
        assert_eq!(out.stdout, "hello\nachrust");
    }
}
