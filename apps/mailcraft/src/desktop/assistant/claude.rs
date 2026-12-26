//! Claude Code answering: the user's own `claude`, installed and signed in on this computer,
//! started without its tools and settings (nothing of this computer's files, no hooks, no
//! `CLAUDE.md`), with MailCraft's tools alone ([`super::tools`]). It's kept for the conversation,
//! which it holds; nothing of it is saved. MailCraft never reads its sign-in.

use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use mailcraft_engine::agents::assistant::{self, EXECUTE};
use mailcraft_ui_egui::assistant::{Heard, Trouble};
use serde_json::{Value, json};

use super::Line;
use super::tools::TOOLS_ARG;

/// The name its tools are under: `mcp__mailcraft__list_accounts`.
const SERVER: &str = "mailcraft";
const PREFIX: &str = "mcp__mailcraft__";
/// How long it's kept with nothing asked.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// The longest line read from it (a tool's answer comes back on one).
const LINE_MAX: u64 = 32 << 20;
/// How long a tool may take, in milliseconds: past the window's own wait for the user.
const TOOL_WAIT_MS: &str = "720000";
/// The longest answer of a tool it takes, in tokens (its own 25,000 are less than a full list).
const TOOL_TOKENS: &str = "100000";
/// The folder of its settings files, in the data folder; it works in it too.
const FOLDER: &str = "assistant";

/// A Claude Code started.
pub(super) struct Claude {
    child: Child,
    /// What's written to it, on a thread of its own: a pipe that's full holds no frame.
    tx: Sender<String>,
    /// The question it answers.
    turn: Arc<AtomicU64>,
    model: String,
    asked: Instant,
}

impl Claude {
    /// Start it for the MailCraft open on `root`, to answer question `turn` first.
    pub(super) fn start(root: &Path, model: &str, turn: u64, line: Line) -> Result<Claude, Trouble> {
        let program = find().ok_or(Trouble::NotFound)?;
        Claude::start_as(&program, root, model, turn, line).map_err(Trouble::Other)
    }

    fn start_as(program: &Path, root: &Path, model: &str, turn: u64, line: Line) -> Result<Claude, String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = command(program, &me, root, model)?.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let turn = Arc::new(AtomicU64::new(turn));
        let (tx, rx) = channel::<String>();
        // Made before the threads, so whatever fails below ends the program too.
        let claude = Claude { child, tx, turn: Arc::clone(&turn), model: model.to_string(), asked: Instant::now() };
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else { return Err("it has no pipes".into()) };
        let last_words: Arc<Mutex<String>> = Arc::default();
        thread("assistant-ask", move || write_all(stdin, &rx))?;
        let words = Arc::clone(&last_words);
        thread("assistant-errors", move || keep_last(stderr, &words))?;
        thread("assistant", move || {
            let mut out = BufReader::new(stdout);
            let mut answered = 0;
            loop {
                let mut l = Vec::new();
                match out.by_ref().take(LINE_MAX).read_until(b'\n', &mut l) {
                    Ok(n) if n > 0 => {}
                    _ => break,
                }
                let turn = turn.load(Ordering::Acquire);
                for h in heard(&l) {
                    if matches!(h, Heard::Done | Heard::Failed(_)) {
                        answered = turn;
                    }
                    line.say(turn, h);
                }
            }
            // It ended with a question unanswered: what it said last says why.
            let turn = turn.load(Ordering::Acquire);
            if answered != turn {
                let said = last_words.lock().unwrap_or_else(PoisonError::into_inner).trim().to_string();
                let why = if said.is_empty() { "Claude Code ended without an answer".to_string() } else { said };
                line.say(turn, Heard::Failed(Trouble::Other(why)));
            }
        })?;
        Ok(claude)
    }

    /// Ask it `text`, as question `turn`.
    pub(super) fn ask(&mut self, turn: u64, text: &str) -> Result<(), Trouble> {
        self.asked = Instant::now();
        self.turn.store(turn, Ordering::Release);
        let said = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}});
        self.tx.send(said.to_string()).map_err(|_| Trouble::Other("Claude Code ended".into()))
    }

    /// Whether it still runs, on this model.
    pub(super) fn goes_on(&mut self, model: &str) -> bool {
        self.model == model && matches!(self.child.try_wait(), Ok(None))
    }

    /// Whether nothing was asked of it for [`IDLE`].
    pub(super) fn idle(&self) -> bool {
        self.asked.elapsed() >= IDLE
    }
}

/// Ended with the conversation, or as it's stopped.
impl Drop for Claude {
    fn drop(&mut self) {
        // Installed with npm, it's a script on Windows: ended with the program it started.
        #[cfg(windows)]
        if let Err(e) = quiet(Command::new("taskkill").args(["/T", "/F", "/PID", &self.child.id().to_string()])).status() {
            log::warn!("assistant: Claude Code may still run: {e}");
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new().name(name.into()).spawn(run).map(|_| ()).map_err(|e| e.to_string())
}

fn write_all(mut stdin: ChildStdin, rx: &std::sync::mpsc::Receiver<String>) {
    for line in rx {
        if stdin.write_all(line.as_bytes()).and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush()).is_err() {
            return;
        }
    }
}

/// The last of what it writes to its error output, kept in `words`.
fn keep_last(mut from: impl Read, words: &Mutex<String>) {
    let mut buf = [0u8; 1024];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 {
            return;
        }
        let mut w = words.lock().unwrap_or_else(PoisonError::into_inner);
        w.push_str(&String::from_utf8_lossy(buf.get(..n).unwrap_or_default()));
        let over = w.chars().count().saturating_sub(300);
        *w = w.chars().skip(over).collect();
    }
}

/// No console window comes up for it on Windows.
#[cfg_attr(not(windows), allow(clippy::missing_const_for_fn))]
fn quiet(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// `program` started to answer for the MailCraft (`me`) open on `root`. What it's told and where
/// its tools are go in files: a script (npm's, on Windows) takes no line breaks or quotes.
fn command(program: &Path, me: &Path, root: &Path, model: &str) -> Result<Command, String> {
    let folder = root.join(FOLDER);
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).map_err(|e| format!("{}: {e}", folder.join(name).display()));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    write("instructions.txt", assistant::PROMPT)?;
    let servers = json!({"mcpServers": {SERVER: {"command": me.to_string_lossy(), "args": [TOOLS_ARG, root.to_string_lossy()]}}});
    write("tools.json", &servers.to_string())?;
    let mut c = Command::new(program);
    c.current_dir(&folder)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .args(["--system-prompt-file", "instructions.txt"])
        // MailCraft's tools alone: none of its own (files, commands, the web), none set up here.
        .args(["--mcp-config", "tools.json", "--strict-mcp-config", "--tools", "", "--allowedTools", "mcp__mailcraft"])
        .args(["--permission-mode", "dontAsk"])
        // Nothing of the user's settings: a hook of theirs would be given their mail.
        .args(["--setting-sources", "", "--disable-slash-commands", "--no-session-persistence"]);
    if !model.is_empty() {
        c.args(["--model", model]);
    }
    // MailCraft started from a Claude Code session has its settings: they'd make this one a part
    // of that. Where its sign-in is kept stays.
    for (name, _) in std::env::vars_os() {
        let n = name.to_string_lossy();
        if n.starts_with("CLAUDE") && n != "CLAUDE_CONFIG_DIR" {
            c.env_remove(&name);
        }
    }
    c.env("MCP_TOOL_TIMEOUT", TOOL_WAIT_MS)
        .env("MAX_MCP_OUTPUT_TOKENS", TOOL_TOKENS)
        .env("ENABLE_TOOL_SEARCH", "false")
        .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
    // A window opened from the Dock has a short PATH: an npm `claude` finds its `node` beside it.
    if let Some(beside) = program.parent() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(all) = std::env::join_paths(std::iter::once(beside.to_path_buf()).chain(std::env::split_paths(&path))) {
            c.env("PATH", all);
        }
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    quiet(&mut c);
    Ok(c)
}

/// Where `claude` is: on the PATH, else where its installers put it.
pub(super) fn find() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let mut dirs = on_path;
    if let Some(h) = &home {
        dirs.extend([h.join(".local").join("bin"), h.join(".claude").join("local"), h.join(".npm-global").join("bin")]);
    }
    if cfg!(windows) {
        dirs.extend(std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("npm")));
    } else {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    }
    find_in(&dirs)
}

fn find_in(dirs: &[PathBuf]) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    // Only a whole path: a folder named `.` on the PATH would be wherever MailCraft was started.
    dirs.iter().filter(|d| d.is_absolute()).flat_map(|d| names.iter().map(|n| d.join(n))).find(|p| p.is_file())
}

/// What a line of its output says.
fn heard(line: &[u8]) -> Vec<Heard> {
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return Vec::new() };
    match v["type"].as_str() {
        // An error comes as a message too; its result says it again.
        Some("assistant") if v["error"].is_null() => {
            let content = v["message"]["content"].as_array().into_iter().flatten();
            content
                .filter_map(|c| match c["type"].as_str() {
                    Some("text") => c["text"].as_str().filter(|t| !t.trim().is_empty()).map(|t| Heard::Reply(t.to_string())),
                    Some("tool_use") => {
                        let name = c["name"].as_str().unwrap_or_default();
                        let tool = name.strip_prefix(PREFIX).unwrap_or(name).to_string();
                        let command = c["input"]["command"].as_str().filter(|_| tool == EXECUTE).map(str::to_string);
                        Some(Heard::Uses { tool, command })
                    }
                    _ => None,
                })
                .collect()
        }
        Some("assistant") if v["error"] == "authentication_failed" => vec![Heard::Failed(Trouble::NotSignedIn)],
        Some("assistant") if v["error"] == "rate_limit" => vec![Heard::Failed(Trouble::Limit)],
        Some("result") if v["is_error"] == json!(true) || v["subtype"].as_str().is_some_and(|s| s != "success") => {
            let said = v["result"].as_str().or(v["errors"][0].as_str()).or(v["subtype"].as_str()).unwrap_or_default();
            let why = if said.contains("/login") || said.contains("authenticate") {
                Trouble::NotSignedIn
            } else {
                Trouble::Other(said.chars().filter(|c| !c.is_control()).take(300).collect())
            };
            vec![Heard::Failed(why)]
        }
        Some("result") => vec![Heard::Done],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(v: Value) -> Vec<Heard> {
        heard(v.to_string().as_bytes())
    }

    /// Its answer, the tools it uses (its command by name), and how it ended, as 2.1.316 writes
    /// them; anything else, junk too, says nothing.
    #[test]
    fn what_its_lines_say() {
        let said = json!({"type": "assistant", "message": {"content": [
            {"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "Hello"},
            {"type": "tool_use", "name": "mcp__mailcraft__execute_command", "input": {"command": "mail.archive"}},
            {"type": "tool_use", "name": "mcp__mailcraft__list_accounts", "input": {}}]}});
        assert_eq!(
            one(said),
            [
                Heard::Reply("Hello".into()),
                Heard::Uses { tool: EXECUTE.into(), command: Some("mail.archive".into()) },
                Heard::Uses { tool: "list_accounts".into(), command: None },
            ]
        );
        assert_eq!(one(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Hello"})), [Heard::Done]);
        let expired = "Failed to authenticate: OAuth session expired and could not be refreshed";
        let failed = json!({"type": "assistant", "error": "authentication_failed", "message": {"content": [{"type": "text", "text": expired}]}});
        assert_eq!(one(failed), [Heard::Failed(Trouble::NotSignedIn)]);
        assert_eq!(one(json!({"type": "result", "subtype": "success", "is_error": true, "result": expired})), [Heard::Failed(Trouble::NotSignedIn)]);
        assert_eq!(one(json!({"type": "result", "subtype": "error_max_turns"})), [Heard::Failed(Trouble::Other("error_max_turns".into()))]);
        for junk in [&b"{"[..], b"7", b"\xff", b"{\"type\":7}", b"{\"type\":\"assistant\",\"message\":{\"content\":[4]}}"] {
            assert_eq!(heard(junk), []);
        }
    }

    /// It's started with MailCraft's tools alone, nothing of the user's settings, and none of the
    /// settings of a Claude Code MailCraft was started from.
    #[test]
    fn it_has_mailcrafts_tools_alone() {
        let root = std::env::temp_dir().join(format!("mailcraft-assistant-{}", std::process::id()));
        let c = command(Path::new("/opt/bin/claude"), Path::new("/Apps/mailcraft"), &root, "opus").unwrap();
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let after = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str);
        assert_eq!((after("--tools"), after("--setting-sources"), after("--model")), (Some(""), Some(""), Some("opus")));
        assert_eq!((after("--allowedTools"), after("--permission-mode")), (Some("mcp__mailcraft"), Some("dontAsk")));
        assert!(args.iter().any(|a| a == "--strict-mcp-config") && args.iter().any(|a| a == "--no-session-persistence"));
        assert!(!args.iter().any(|a| a.contains('\n') || a.contains('"')), "a script takes none: {args:?}");
        let tools: Value = serde_json::from_slice(&std::fs::read(root.join(FOLDER).join("tools.json")).unwrap()).unwrap();
        assert_eq!(tools["mcpServers"]["mailcraft"]["args"], json!([TOOLS_ARG, root.to_string_lossy()]));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(find_in(&[PathBuf::from("."), root]), None);
    }
}
