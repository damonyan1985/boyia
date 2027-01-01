//! OS builtin: process execution, working directory and platform introspection.

#![allow(dead_code)]

use boyia_plugin_sdk::boyia_class;
use boyia_plugin_sdk::AsyncBuiltinResult;
use serde_json::{json, Value, Value as JsonValue};
use std::env;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// Options following the script path on the command line (`--key=value`).
static SCRIPT_ARGS: OnceLock<Vec<String>> = OnceLock::new();

/// Record the command line options forwarded to the running script.
pub fn set_script_args(args: Vec<String>) {
    let _ = SCRIPT_ARGS.set(args);
}

/// Look up a `--name=value` option forwarded to the running script.
pub fn script_arg(name: &str) -> String {
    for item in SCRIPT_ARGS.get().map(Vec::as_slice).unwrap_or(&[]) {
        let body = item.trim_start_matches('-');
        match body.split_once('=') {
            Some((key, value)) if key == name => return value.to_string(),
            None if body == name => return String::new(),
            _ => {}
        }
    }
    String::new()
}

fn system_failure(message: impl Into<String>) -> Value {
    json!({
        "status": "fail",
        "code": -1,
        "stdout": "",
        "stderr": "",
        "message": message.into(),
        "timedOut": false,
    })
}

fn system_argument_string(value: &Value) -> Result<String, String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "OS.system args must contain only strings".to_string())
}

fn run_system(program: String, args: JsonValue, options: JsonValue) -> Value {
    if program.is_empty() {
        return system_failure("OS.system program must not be empty");
    }

    let arg_values = match args.as_array() {
        Some(values) => values,
        None => return system_failure("OS.system args must be an array"),
    };

    let mut process_args = Vec::with_capacity(arg_values.len());
    for value in arg_values {
        match system_argument_string(value) {
            Ok(value) => process_args.push(value),
            Err(message) => return system_failure(message),
        }
    }

    let options = match options.as_object() {
        Some(options) => options,
        None => return system_failure("OS.system options must be an object"),
    };

    let cwd = options.get("cwd").and_then(Value::as_str).unwrap_or("");
    let timeout_ms = options
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut command = Command::new(&program);
    command
        .args(&process_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if !cwd.is_empty() {
        command.current_dir(cwd);
    }

    // Inherit the parent environment and apply per-child overrides only.
    if let Some(env_values) = options.get("env") {
        let env_values = match env_values.as_object() {
            Some(values) => values,
            None => return system_failure("OS.system options.env must be an object"),
        };

        for (key, value) in env_values {
            let value = match value.as_str() {
                Some(value) => value,
                None => {
                    return system_failure(format!(
                        "OS.system environment value for `{key}` must be a string"
                    ));
                }
            };
            command.env(key, value);
        }
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return system_failure(format!("failed to spawn `{program}`: {error}"));
        }
    };

    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");

    // Drain both pipes concurrently to avoid a full pipe blocking the child.
    let stdout_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let stderr_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });

    let deadline = if timeout_ms == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_millis(timeout_ms))
    };

    let mut code = -1;
    let mut timed_out = false;
    let mut wait_error = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                wait_error = Some(format!("failed waiting for `{program}`: {error}"));
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }

        if deadline
            .as_ref()
            .map(|deadline| Instant::now() >= *deadline)
            .unwrap_or(false)
        {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }

        thread::sleep(Duration::from_millis(10));
    }

    let stdout = stdout_reader
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = stderr_reader
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();

    let message = if timed_out {
        format!("process `{program}` timed out after {timeout_ms}ms")
    } else if let Some(error) = wait_error {
        error
    } else if code != 0 {
        format!("process `{program}` exited with code {code}")
    } else {
        String::new()
    };

    let succeeded = code == 0 && !timed_out && message.is_empty();

    json!({
        "status": if succeeded { "ok" } else { "fail" },
        "code": code,
        "stdout": stdout,
        "stderr": stderr,
        "message": message,
        "timedOut": timed_out,
    })
}

struct OsBuiltins;

#[boyia_class(name = "OS", registrar = builtin_os_class)]
impl OsBuiltins {
    #[boyia_builtin_method(method = "cwd")]
    fn os_cwd() -> String {
        env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// User home directory (`$HOME` on Unix, `%USERPROFILE%` on Windows).
    #[boyia_builtin_method(method = "home")]
    fn os_home() -> String {
        env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Value of a script option, e.g. `OS.arg("crt")` for `--crt=static`.
    #[boyia_builtin_method(method = "arg")]
    fn os_arg(name: String) -> String {
        script_arg(&name)
    }

    #[boyia_builtin_method(method = "chdir")]
    fn os_chdir(path: String) -> bool {
        env::set_current_dir(path).is_ok()
    }

    #[boyia_builtin_method(method = "name")]
    fn os_name() -> String {
        env::consts::OS.to_string()
    }

    #[boyia_builtin_method(method = "cpuCount")]
    fn os_cpu_count() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    }

    /// Sleep current thread for `ms` milliseconds.
    #[boyia_builtin_method(method = "sleep")]
    fn os_sleep(ms: u64) -> bool {
        std::thread::sleep(Duration::from_millis(ms));
        true
    }

    /// Execute an external program without implicitly invoking a shell.
    /// Script signature: `OS.system(program, args, options, callback)`.
    #[boyia_builtin_method(method = "system")]
    async fn os_system(program: String, args: JsonValue, options: JsonValue) -> AsyncBuiltinResult {
        AsyncBuiltinResult::OkJson(run_system(program, args, options))
    }
}
