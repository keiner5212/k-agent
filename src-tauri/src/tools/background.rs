use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::tool_utils::workspace::confirm_action;
use super::{
    bash, toon_doc, Tool, ToolContext, ToolDisplay, ToolOutcome, ToolSpec, ToonValue,
    TOOL_KIND_ACTION,
};

pub const NAME: &str = "background";

const DESCRIPTION: &str = "Start one command in the workspace and keep it running until this turn ends, then kill it. `description` is required on every call: one short sentence, what this command does and why. Use this for a dev server or preview. Do not use bash for that. Do not append &, nohup, or disown. The command is the process itself, for example `npm run dev`. Always write the output to a log file, for example `npm run dev > dev.log 2>&1`, so there is a log to read on a later turn. Returns the pid and the first output. The process is killed when the turn ends. Do not kill that pid. Do not use bash to stop it.";

const STARTUP_WAIT: Duration = Duration::from_millis(1200);
const LOG_CAP: usize = 256 * 1024;
const TOOL_OUTPUT_CAP: usize = 8_000;

pub struct BackgroundTool;

pub struct TurnSlot {
    pids: Mutex<Vec<u32>>,
    reads: Mutex<HashSet<String>>,
    noted: Mutex<Vec<crate::checkpoints::NotedFile>>,
}

struct RunningProc {
    pid: u32,
    child: Child,
    output: Arc<Mutex<String>>,
    readers: Vec<JoinHandle<()>>,
}

enum Launch {
    Finished { code: i32, output: String },
    Running(RunningProc),
}

impl TurnSlot {
    pub fn start() -> Arc<Self> {
        Arc::new(Self {
            pids: Mutex::new(Vec::new()),
            reads: Mutex::new(HashSet::new()),
            noted: Mutex::new(Vec::new()),
        })
    }

    pub fn note_file(&self, absolute: &Path, rel: &str) {
        crate::checkpoints::remember(&self.noted, absolute, rel);
    }

    pub fn take_noted(&self) -> Vec<crate::checkpoints::NotedFile> {
        match self.noted.lock() {
            Ok(mut files) => std::mem::take(&mut *files),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }

    pub fn note_read(&self, path: &str) {
        let key = crate::tools::norm_tool_path(path);
        if key.is_empty() {
            return;
        }
        match self.reads.lock() {
            Ok(mut reads) => {
                reads.insert(key);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(key);
            }
        }
    }

    pub fn has_read(&self, path: &str) -> bool {
        let key = crate::tools::norm_tool_path(path);
        match self.reads.lock() {
            Ok(reads) => reads.contains(&key),
            Err(poisoned) => poisoned.into_inner().contains(&key),
        }
    }

    pub fn note_pid(&self, pid: u32) {
        if pid == 0 {
            return;
        }
        match self.pids.lock() {
            Ok(mut pids) => pids.push(pid),
            Err(poisoned) => poisoned.into_inner().push(pid),
        }
    }

    pub fn owns_pid(&self, pid: u32) -> bool {
        registry_owns(pid)
    }
}

impl Drop for TurnSlot {
    fn drop(&mut self) {
        let pids = match self.pids.lock() {
            Ok(mut pids) => std::mem::take(&mut *pids),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for pid in pids {
            let _ = stop_pid(pid);
        }
    }
}

impl Drop for RunningProc {
    fn drop(&mut self) {
        kill_group(&mut self.child);
        let _ = self.child.wait();
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}

impl Tool for BackgroundTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME,
            description: DESCRIPTION,
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "minLength": 1,
                        "description": "One command to keep running until the turn ends. No &, nohup, or disown."
                    },
                    "description": {
                        "type": "string",
                        "minLength": 1,
                        "description": "One short sentence: what this command does and why. Required on every call, including safe, allowed, and blocked commands."
                    }
                },
                "required": ["command", "description"]
            }),
        }
    }

    fn execute(&self, args: &Value, _ctx: &ToolContext<'_>) -> ToolOutcome {
        if args
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            return error_outcome("background requires a string `command`.");
        }
        error_outcome("background must run on the async dispatch path.")
    }
}

pub async fn execute_async(arguments: &str, ctx: &ToolContext<'_>) -> ToolOutcome {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let description = args
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if description.is_empty() {
        return error_outcome("background: `description` is required.");
    }
    let Some(command) = args.get("command").and_then(Value::as_str) else {
        return error_outcome("background requires a string `command`.");
    };
    let command = command.trim();
    if let Err(outcome) = authorize(command, ctx).await {
        return *outcome;
    }
    let Some(workspace) = ctx.workspace_path() else {
        return error_outcome("background needs a workspace.");
    };
    let (shell, flag) = shell_invocation(ctx);
    let prep = bash::prepare_auto_run(command);
    let launch = match launch(&shell, flag, &prep, &workspace, STARTUP_WAIT) {
        Ok(launch) => launch,
        Err(message) => return error_outcome(&message),
    };
    match launch {
        Launch::Finished { code, output } => finished_outcome(code, &output),
        Launch::Running(proc) => {
            let Some(turn) = ctx.turn.clone() else {
                let pid = proc.child.id();
                drop(proc);
                return error_outcome(&format!(
                    "background requires an active chat turn. Stopped pid {pid}."
                ));
            };
            let pid = proc.child.id();
            let output = snapshot(&proc.output);
            let session_id = ctx.session_id.clone().unwrap_or_default();
            register(&session_id, command, proc);
            turn.note_pid(pid);
            running_outcome(pid, &output)
        }
    }
}

async fn authorize(command: &str, ctx: &ToolContext<'_>) -> Result<(), Box<ToolOutcome>> {
    match bash::classify(command, &ctx.allowed_commands, &ctx.blocked_commands) {
        bash::Decision::Empty => Err(Box::new(error_outcome("background `command` is empty."))),
        bash::Decision::Blocked => Err(Box::new(error_outcome(
            "background refused: command is on the block list.",
        ))),
        bash::Decision::Background => Err(Box::new(error_outcome(
            "background keeps the process until the turn ends. Do not use &, nohup, or disown.",
        ))),
        bash::Decision::FileEdit(tool) => {
            Err(Box::new(error_outcome(&bash::file_edit_message(tool))))
        }
        bash::Decision::Run | bash::Decision::Allowed => Ok(()),
        bash::Decision::Confirm => {
            if bash::shell_session_granted(ctx) {
                return Ok(());
            }
            match confirm_action(
                ctx,
                "background_confirm",
                "Background",
                &format!("Keep this process until the turn ends?\n{command}"),
            )
            .await
            {
                Ok(super::tool_utils::workspace::ConfirmChoice::Deny) => {
                    Err(Box::new(error_outcome("User denied the command.")))
                }
                Ok(super::tool_utils::workspace::ConfirmChoice::Once) => Ok(()),
                Ok(super::tool_utils::workspace::ConfirmChoice::Session) => {
                    grant_shell_session_from(ctx);
                    Ok(())
                }
                Err(message) => Err(Box::new(error_outcome(&message))),
            }
        }
    }
}

fn shell_invocation(ctx: &ToolContext<'_>) -> (String, &'static str) {
    let shell = if ctx.shell_program.trim().is_empty() {
        crate::compat::shell::default_shell().program
    } else {
        ctx.shell_program.trim().to_string()
    };
    let flag = crate::compat::shell::shell_flag(&shell);
    (shell, flag)
}

fn launch(
    shell: &str,
    flag: &str,
    prep: &bash::RunPrep,
    workspace: &std::path::Path,
    startup: Duration,
) -> Result<Launch, String> {
    let mut cmd = Command::new(shell);
    cmd.arg(flag)
        .arg(&prep.command)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    bash::install_command_env(&mut cmd, shell, prep.clear_proxy);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = crate::compat::process::spawn_protected(&mut cmd)
        .map_err(|error| format!("background could not start `{shell}`: {error}"))?;
    let output = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        readers.push(drain(pipe, output.clone()));
    }
    if let Some(pipe) = child.stderr.take() {
        readers.push(drain(pipe, output.clone()));
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                for reader in readers {
                    let _ = reader.join();
                }
                return Ok(Launch::Finished {
                    code: status.code().unwrap_or(-1),
                    output: snapshot(&output),
                });
            }
            Ok(None) => {}
            Err(error) => return Err(format!("background: {error}")),
        }
        if started.elapsed() >= startup {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Ok(Launch::Running(RunningProc {
        pid: child.id(),
        child,
        output,
        readers,
    }))
}

fn drain(mut pipe: impl Read + Send + 'static, output: Arc<Mutex<String>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]);
                    append_capped(&output, &text);
                }
            }
        }
    })
}

fn append_capped(output: &Mutex<String>, text: &str) {
    let mut guard = match output.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.push_str(text);
    if guard.len() <= LOG_CAP {
        return;
    }
    let mut drop_to = guard.len() - LOG_CAP;
    while drop_to < guard.len() && !guard.is_char_boundary(drop_to) {
        drop_to += 1;
    }
    guard.drain(..drop_to);
}

fn snapshot(output: &Mutex<String>) -> String {
    match output.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn tool_output(output: &str) -> String {
    if output.len() <= TOOL_OUTPUT_CAP {
        return output.to_string();
    }
    let mut start = output.len() - TOOL_OUTPUT_CAP;
    while start < output.len() && !output.is_char_boundary(start) {
        start += 1;
    }
    output[start..].to_string()
}

fn running_outcome(pid: u32, output: &str) -> ToolOutcome {
    let output = tool_output(output);
    let text = toon_doc(&[
        ("status", ToonValue::Str("running")),
        ("pid", ToonValue::Int(pid as i64)),
        (
            "lifetime",
            ToonValue::Str(
                "killed when this turn ends. Do not kill this pid. Do not use bash to stop it.",
            ),
        ),
        ("output", ToonValue::Block(&output)),
    ]);
    ToolOutcome {
        text,
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            status: Some("ok".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

fn finished_outcome(code: i32, output: &str) -> ToolOutcome {
    let label = if code == 0 { "ok" } else { "error" };
    let text = toon_doc(&[
        ("status", ToonValue::Str(label)),
        ("exitCode", ToonValue::Int(code as i64)),
        ("output", ToonValue::Block(output)),
    ]);
    ToolOutcome {
        text,
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            status: Some(label.into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

fn error_outcome(message: &str) -> ToolOutcome {
    let text = toon_doc(&[
        ("status", ToonValue::Str("error")),
        ("error", ToonValue::Block(message)),
    ]);
    ToolOutcome {
        text,
        display: ToolDisplay {
            kind: TOOL_KIND_ACTION.to_string(),
            status: Some("error".into()),
            ..ToolDisplay::default()
        },
        snapshot: None,
        image_png: None,
        file: None,
    }
}

struct LiveProc {
    session_id: String,
    command: String,
    proc: RunningProc,
}

fn registry() -> &'static Mutex<Vec<LiveProc>> {
    static REGISTRY: std::sync::OnceLock<Mutex<Vec<LiveProc>>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

fn register(session_id: &str, command: &str, proc: RunningProc) {
    let live = LiveProc {
        session_id: session_id.to_string(),
        command: command.to_string(),
        proc,
    };
    match registry().lock() {
        Ok(mut procs) => procs.push(live),
        Err(poisoned) => poisoned.into_inner().push(live),
    }
}

fn registry_owns(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    match registry().lock() {
        Ok(procs) => procs.iter().any(|live| live.proc.pid == pid),
        Err(poisoned) => poisoned
            .into_inner()
            .iter()
            .any(|live| live.proc.pid == pid),
    }
}

pub fn stop_all() {
    let procs = match registry().lock() {
        Ok(mut procs) => std::mem::take(&mut *procs),
        Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
    };
    drop(procs);
}

/// Stop the processes of one session only.
pub fn stop_session(session_id: &str) {
    let kept = match registry().lock() {
        Ok(mut procs) => {
            let mut kept = Vec::new();
            let mut stopped = Vec::new();
            for live in procs.drain(..) {
                if live.session_id == session_id {
                    stopped.push(live);
                } else {
                    kept.push(live);
                }
            }
            *procs = kept;
            stopped
        }
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            let mut kept = Vec::new();
            let mut stopped = Vec::new();
            for live in guard.drain(..) {
                if live.session_id == session_id {
                    stopped.push(live);
                } else {
                    kept.push(live);
                }
            }
            *guard = kept;
            stopped
        }
    };
    drop(kept);
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundProcess {
    pub pid: u32,
    pub command: String,
    pub running: bool,
}

#[tauri::command]
pub fn list_background_processes(session_id: String) -> Vec<BackgroundProcess> {
    let mut guard = match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard
        .iter_mut()
        .filter(|live| live.session_id == session_id)
        .map(|live| {
            let running = matches!(live.proc.child.try_wait(), Ok(None));
            BackgroundProcess {
                pid: live.proc.pid,
                command: live.command.clone(),
                running,
            }
        })
        .collect()
}

#[tauri::command]
pub fn read_background_log(session_id: String, pid: u32) -> Result<String, String> {
    let guard = match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard
        .iter()
        .find(|live| live.session_id == session_id && live.proc.pid == pid)
        .map(|live| snapshot(&live.proc.output))
        .ok_or_else(|| "background process is not running.".to_string())
}

#[tauri::command]
pub fn stop_background_process(session_id: String, pid: u32) -> Result<(), String> {
    let mut guard = match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let index = guard
        .iter()
        .position(|live| live.session_id == session_id && live.proc.pid == pid)
        .ok_or_else(|| "background process is not running.".to_string())?;
    let live = guard.remove(index);
    drop(guard);
    drop(live);
    Ok(())
}

fn stop_pid(pid: u32) -> Result<(), String> {
    let mut guard = match registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let index = guard
        .iter()
        .position(|live| live.proc.pid == pid)
        .ok_or_else(|| "background process is not running.".to_string())?;
    let live = guard.remove(index);
    drop(guard);
    drop(live);
    Ok(())
}

fn grant_shell_session_from(ctx: &ToolContext<'_>) {
    super::bash::grant_shell_session(ctx.session_id.as_deref());
}

fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    crate::compat::process::kill_tree(child.id());
    let _ = child.kill();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn drop_kills_the_process_group() {
        let dir = std::env::temp_dir();
        let prep = bash::RunPrep {
            command: "exec sleep 30".to_string(),
            clear_proxy: false,
        };
        let launch =
            launch("/bin/sh", "-c", &prep, &dir, Duration::from_millis(200)).expect("spawn");
        let Launch::Running(proc) = launch else {
            panic!("sleep should still be running");
        };
        let pid = proc.child.id();
        register("session", "exec sleep 30", proc);
        let turn = TurnSlot::start();
        turn.note_pid(pid);
        assert!(process_alive(pid));
        drop(turn);
        assert!(!process_alive(pid));
    }

    fn process_alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
}
