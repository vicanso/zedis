// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! External `master.key` provider resolution (`--master-key-file`,
//! `--master-key-command`, and `ZEDIS_BRIDGE_MASTER_KEY*`).
//!
//! When any explicit external source is configured, resolution fails closed:
//! unreadable files, non-zero command exits, timeouts, malformed keys, or
//! conflicting sources abort startup immediately without falling back to the
//! local `master.key` file or the embedded legacy key.

use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use zedis_connection::{parse_master_key, set_master_key};

pub const MASTER_KEY_ENV: &str = "ZEDIS_BRIDGE_MASTER_KEY";
pub const MASTER_KEY_FILE_ENV: &str = "ZEDIS_BRIDGE_MASTER_KEY_FILE";
pub const MASTER_KEY_COMMAND_ENV: &str = "ZEDIS_BRIDGE_MASTER_KEY_COMMAND";
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_STDERR_IN_ERROR_BYTES: usize = 512;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExternalKeyFlags {
    pub file: Option<String>,
    pub command: Option<String>,
}

impl ExternalKeyFlags {
    /// Inspect `arg` (and consume its following value when `--flag value` is used).
    /// Returns `Ok(true)` when `arg` is a master-key CLI flag.
    pub(crate) fn try_take<I>(&mut self, arg: &str, iter: &mut I) -> Result<bool, String>
    where
        I: Iterator<Item = String>,
    {
        if arg == "--master-key-file" {
            let val = take_non_empty(arg, iter)?;
            set_once(&mut self.file, val, "--master-key-file")?;
            return Ok(true);
        }
        if let Some(val) = arg.strip_prefix("--master-key-file=") {
            let trimmed = require_non_empty("--master-key-file", val)?;
            set_once(&mut self.file, trimmed, "--master-key-file")?;
            return Ok(true);
        }
        if arg == "--master-key-command" {
            let val = take_non_empty(arg, iter)?;
            set_once(&mut self.command, val, "--master-key-command")?;
            return Ok(true);
        }
        if let Some(val) = arg.strip_prefix("--master-key-command=") {
            let trimmed = require_non_empty("--master-key-command", val)?;
            set_once(&mut self.command, trimmed, "--master-key-command")?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Scan `args` for `--master-key-file` and `--master-key-command` flags.
    pub(crate) fn from_args<I>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = String>,
    {
        let mut flags = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            let _ = flags.try_take(&arg, &mut iter)?;
        }
        Ok(flags)
    }
}

fn take_non_empty<I>(flag: &str, iter: &mut I) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    let val = iter.next().ok_or_else(|| format!("{flag} requires a value"))?;
    require_non_empty(flag, &val)
}

fn require_non_empty(flag: &str, val: &str) -> Result<String, String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Err(format!("{flag} requires a non-empty value"));
    }
    Ok(trimmed.to_string())
}

fn set_once(slot: &mut Option<String>, val: String, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{flag} specified more than once"));
    }
    *slot = Some(val);
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExternalKeyInputs {
    pub flag_file: Option<String>,
    pub flag_command: Option<String>,
    pub env_key: Option<String>,
    pub env_file: Option<String>,
    pub env_command: Option<String>,
}

impl ExternalKeyInputs {
    pub(crate) fn from_flags_and_env(flags: ExternalKeyFlags) -> Self {
        Self {
            flag_file: flags.file,
            flag_command: flags.command,
            env_key: env_non_empty(MASTER_KEY_ENV),
            env_file: env_non_empty(MASTER_KEY_FILE_ENV),
            env_command: env_non_empty(MASTER_KEY_COMMAND_ENV),
        }
    }

    pub(crate) fn env_only() -> Self {
        Self::from_flags_and_env(ExternalKeyFlags::default())
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| non_empty(&v))
}

fn non_empty(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalKeySource {
    File,
    Command,
    Env,
}

impl ExternalKeySource {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::File => "external file",
            Self::Command => "external command",
            Self::Env => MASTER_KEY_ENV,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedExternalKey {
    pub key: [u8; 32],
    pub source: ExternalKeySource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedProvider {
    File(String),
    Command(String),
    Env(String),
}

fn select_provider(inputs: &ExternalKeyInputs) -> io::Result<Option<SelectedProvider>> {
    let file = inputs
        .flag_file
        .as_deref()
        .and_then(non_empty)
        .or_else(|| inputs.env_file.as_deref().and_then(non_empty));
    let command = inputs
        .flag_command
        .as_deref()
        .and_then(non_empty)
        .or_else(|| inputs.env_command.as_deref().and_then(non_empty));
    let env_key = inputs.env_key.as_deref().and_then(non_empty);

    let mut active = Vec::new();
    let mut chosen = None;
    if let Some(path) = file {
        active.push(format!("--master-key-file / {MASTER_KEY_FILE_ENV}"));
        chosen = Some(SelectedProvider::File(path));
    }
    if let Some(cmd) = command {
        active.push(format!("--master-key-command / {MASTER_KEY_COMMAND_ENV}"));
        chosen = Some(SelectedProvider::Command(cmd));
    }
    if let Some(raw) = env_key {
        active.push(MASTER_KEY_ENV.to_string());
        chosen = Some(SelectedProvider::Env(raw));
    }

    if active.len() > 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "conflicting master key sources configured: {} (specify only one)",
                active.join(", ")
            ),
        ));
    }
    Ok(chosen)
}

/// Resolve an explicit external master key from `inputs`. Returns `Ok(None)`
/// when no external source is configured; fails closed without fallback on any
/// error or conflict. Never includes raw key bytes in errors.
pub(crate) fn resolve_external_key(
    inputs: &ExternalKeyInputs,
    command_timeout: Duration,
) -> io::Result<Option<ResolvedExternalKey>> {
    let Some(provider) = select_provider(inputs)? else {
        return Ok(None);
    };
    let resolved = match provider {
        SelectedProvider::File(path) => ResolvedExternalKey {
            key: read_key_from_file(Path::new(&path))?,
            source: ExternalKeySource::File,
        },
        SelectedProvider::Command(cmd) => ResolvedExternalKey {
            key: read_key_from_command(&cmd, command_timeout)?,
            source: ExternalKeySource::Command,
        },
        SelectedProvider::Env(raw) => ResolvedExternalKey {
            key: parse_master_key(&raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid {MASTER_KEY_ENV}: {e}")))?,
            source: ExternalKeySource::Env,
        },
    };
    Ok(Some(resolved))
}

/// Resolve external key inputs asynchronously (offloading blocking command execution).
pub(crate) async fn resolve_external_key_async(flags: ExternalKeyFlags) -> io::Result<Option<ResolvedExternalKey>> {
    let inputs = ExternalKeyInputs::from_flags_and_env(flags);
    tokio::task::spawn_blocking(move || resolve_external_key(&inputs, DEFAULT_COMMAND_TIMEOUT))
        .await
        .map_err(|e| io::Error::other(format!("master key resolver task failed: {e}")))?
}

/// Resolve and install an explicit external key into `zedis_connection`'s
/// process-wide `RESOLVED_KEY` when configured. Call after `disable_keychain()`.
pub(crate) async fn install_from_flags(flags: ExternalKeyFlags) -> io::Result<Option<ExternalKeySource>> {
    let Some(resolved) = resolve_external_key_async(flags).await? else {
        return Ok(None);
    };
    set_master_key(resolved.key).map_err(io::Error::other)?;
    tracing::info!(
        source = resolved.source.label(),
        "master key loaded from external provider"
    );
    Ok(Some(resolved.source))
}

/// Parse `--master-key-file` / `--master-key-command` from `args` together with
/// `ZEDIS_BRIDGE_MASTER_KEY*` environment variables and install the external key
/// when configured.
pub(crate) async fn install_from_args<I>(args: I) -> io::Result<Option<ExternalKeySource>>
where
    I: IntoIterator<Item = String>,
{
    let flags = ExternalKeyFlags::from_args(args).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    install_from_flags(flags).await
}

/// Read and validate a master key from `path`.
pub(crate) fn read_key_from_file(path: &Path) -> io::Result<[u8; 32]> {
    let raw = fs::read_to_string(path).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("failed to read master key file {}: {e}", path.display()),
        )
    })?;
    parse_master_key(&raw).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid master key in {}: {e}", path.display()),
        )
    })
}

fn needs_shell(cmd: &str) -> bool {
    let shell_meta = ['|', '&', ';', '<', '>', '$', '`', '(', ')', '\n', '\r'];
    if cmd.chars().any(|c| shell_meta.contains(&c)) {
        return true;
    }
    cmd.split_whitespace().next().is_some_and(|first| first.contains('='))
}

fn split_command_tokens(cmd: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = cmd.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => match ch {
                '"' => quote = None,
                '\\' if chars.peek().is_some() => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                    }
                }
                _ => current.push(ch),
            },
            Some(_) => unreachable!(),
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        current.push(escaped);
                        in_token = true;
                    } else {
                        return Err("trailing backslash in master key command".to_string());
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    current.push(ch);
                    in_token = true;
                }
            },
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in master key command".to_string());
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

fn build_command(cmd: &str) -> io::Result<Command> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "master key command is empty",
        ));
    }
    if !needs_shell(trimmed) {
        let tokens = split_command_tokens(trimmed).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let Some((program, args)) = tokens.split_first() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "master key command is empty",
            ));
        };
        let mut command = Command::new(program);
        command.args(args);
        return Ok(command);
    }
    #[cfg(unix)]
    {
        let mut command = Command::new("sh");
        command.arg("-c").arg(trimmed);
        Ok(command)
    }
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd");
        command.args(["/C", trimmed]);
        Ok(command)
    }
}

fn spawn_limited_reader<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let Some(reader) = pipe else {
            return Ok(Vec::new());
        };
        let mut buf = Vec::new();
        reader.take(MAX_COMMAND_OUTPUT_BYTES as u64 + 1).read_to_end(&mut buf)?;
        Ok(buf)
    })
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("master key command timed out after {:.1}s", timeout.as_secs_f64()),
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn format_stderr_note(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let clipped: String = trimmed.chars().take(MAX_STDERR_IN_ERROR_BYTES).collect();
    format!(": {clipped}")
}

/// Execute `cmd` with a bounded timeout and parse its stdout as a 256-bit key.
pub(crate) fn read_key_from_command(cmd: &str, timeout: Duration) -> io::Result<[u8; 32]> {
    let mut command = build_command(cmd)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command
        .spawn()
        .map_err(|e| io::Error::other(format!("failed to start master key command: {e}")))?;

    let stdout_handle = spawn_limited_reader(child.stdout.take());
    let stderr_handle = spawn_limited_reader(child.stderr.take());

    let wait_res = wait_with_timeout(&mut child, timeout);
    let stdout_bytes = stdout_handle
        .join()
        .map_err(|_| io::Error::other("master key command stdout reader panicked"))??;
    let stderr_bytes = stderr_handle
        .join()
        .map_err(|_| io::Error::other("master key command stderr reader panicked"))??;

    let status = wait_res?;
    if !status.success() {
        let stderr_note = format_stderr_note(&stderr_bytes);
        return Err(io::Error::other(format!(
            "master key command exited with status {status}{stderr_note}"
        )));
    }
    if stdout_bytes.len() > MAX_COMMAND_OUTPUT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "master key command stdout exceeded maximum size limit",
        ));
    }

    let stdout_str = String::from_utf8(stdout_bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "master key command output is not valid UTF-8",
        )
    })?;
    parse_master_key(&stdout_str).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid output from master key command: {e}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zedis_connection::encode_master_key;

    #[test]
    fn rejects_conflicting_or_duplicate_master_key_sources() {
        let args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

        assert!(ExternalKeyFlags::from_args(args(&["--master-key-file", "/a", "--master-key-file=/b"])).is_err());
        assert!(ExternalKeyFlags::from_args(args(&["--master-key-file", "   "])).is_err());
        assert!(ExternalKeyFlags::from_args(args(&["--master-key-command"])).is_err());

        let parsed = ExternalKeyFlags::from_args(args(&["--store", "postgres://db", "--master-key-command=vault kv"]))
            .expect("valid flags");
        assert_eq!(parsed.command.as_deref(), Some("vault kv"));

        let flag_conflict = ExternalKeyInputs {
            flag_file: Some("/tmp/a".to_string()),
            flag_command: Some("echo key".to_string()),
            ..Default::default()
        };
        let err = resolve_external_key(&flag_conflict, DEFAULT_COMMAND_TIMEOUT).expect_err("file+cmd conflicts");
        assert!(err.to_string().contains("conflicting master key sources"), "{err}");

        let env_conflict = ExternalKeyInputs {
            env_key: Some("ab".repeat(32)),
            env_command: Some("echo key".to_string()),
            ..Default::default()
        };
        assert!(resolve_external_key(&env_conflict, DEFAULT_COMMAND_TIMEOUT).is_err());

        let file_env_conflict = ExternalKeyInputs {
            flag_file: Some("/tmp/a".to_string()),
            env_key: Some("ab".repeat(32)),
            ..Default::default()
        };
        assert!(resolve_external_key(&file_env_conflict, DEFAULT_COMMAND_TIMEOUT).is_err());

        let none = ExternalKeyInputs::default();
        assert_eq!(
            resolve_external_key(&none, DEFAULT_COMMAND_TIMEOUT).expect("none"),
            None
        );
    }

    #[test]
    fn resolves_external_file_and_rejects_unreadable_or_malformed_file() {
        let dir = std::env::temp_dir().join(format!("zedis-ext-key-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("mkdir");
        let valid_path = dir.join("valid.key");
        let key = [0x5au8; 32];
        fs::write(&valid_path, format!("  {}\n", encode_master_key(&key))).expect("write valid key");

        let inputs = ExternalKeyInputs {
            flag_file: Some(valid_path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let resolved = resolve_external_key(&inputs, DEFAULT_COMMAND_TIMEOUT)
            .expect("resolve valid file")
            .expect("some");
        assert_eq!(resolved.key, key);
        assert_eq!(resolved.source, ExternalKeySource::File);

        let missing_inputs = ExternalKeyInputs {
            env_file: Some(dir.join("missing.key").to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(resolve_external_key(&missing_inputs, DEFAULT_COMMAND_TIMEOUT).is_err());

        let bad_path = dir.join("bad.key");
        fs::write(&bad_path, "not-a-valid-key").expect("write bad key");
        let bad_inputs = ExternalKeyInputs {
            flag_file: Some(bad_path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let err = resolve_external_key(&bad_inputs, DEFAULT_COMMAND_TIMEOUT).expect_err("malformed file");
        assert!(!err.to_string().contains("not-a-valid-key"), "{err}");

        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn external_command_handles_success_failure_invalid_output_and_timeout() {
        let key = [0x7cu8; 32];
        let hex_key = "7c".repeat(32);

        // Success with shell command outputting 64-char hex + trailing newline.
        let ok_inputs = ExternalKeyInputs {
            flag_command: Some(format!("printf '%s\\n' '{hex_key}'")),
            ..Default::default()
        };
        let resolved = resolve_external_key(&ok_inputs, Duration::from_secs(5))
            .expect("command succeeds")
            .expect("some key");
        assert_eq!(resolved.key, key);
        assert_eq!(resolved.source, ExternalKeySource::Command);

        // Non-zero exit fails without fallback and captures stderr context.
        let fail_inputs = ExternalKeyInputs {
            env_command: Some("sh -c 'echo denied >&2; exit 7'".to_string()),
            ..Default::default()
        };
        let fail_err = resolve_external_key(&fail_inputs, Duration::from_secs(5)).expect_err("non-zero exit");
        assert!(fail_err.to_string().contains("denied"), "{fail_err}");

        // Invalid output fails without echoing the secret/output string.
        let bad_out = ExternalKeyInputs {
            flag_command: Some("sh -c 'printf secret-garbage'".to_string()),
            ..Default::default()
        };
        let bad_err = resolve_external_key(&bad_out, Duration::from_secs(5)).expect_err("invalid output");
        assert!(!bad_err.to_string().contains("secret-garbage"), "{bad_err}");

        // Timeout terminates slow process cleanly.
        let slow_inputs = ExternalKeyInputs {
            flag_command: Some("sh -c 'sleep 2'".to_string()),
            ..Default::default()
        };
        let timeout_err = resolve_external_key(&slow_inputs, Duration::from_millis(80)).expect_err("timeout");
        assert_eq!(timeout_err.kind(), io::ErrorKind::TimedOut);
    }
}
