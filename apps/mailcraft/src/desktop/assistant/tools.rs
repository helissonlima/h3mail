//! The assistant's tools: each call asked of the open window over its control channel, as
//! `mailcraft-cli mcp` asks it. Gemini's are called here; Claude Code calls them through
//! MailCraft's MCP server, this program started as one ([`TOOLS_ARG`]), as it takes tools from
//! nowhere else.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use craft_control::Effect;
use craft_control::agents::find_window;
use craft_control::client::{CallError, Connection, Request, Waits};
use craft_mcp_server::{Info, Server, Tools, text_result};
use mailcraft_engine::agents::assistant;
use serde_json::Value;

/// What MailCraft is started with, before its data folder, to serve the assistant's tools on stdin
/// and stdout.
pub(crate) const TOOLS_ARG: &str = "--assistant-tools";

/// How long a command waits for the user's answer: a minute past the ten the window waits.
const ANSWER_WAIT: Duration = Duration::from_secs(660);

/// The open window, asked as an agent asks it.
pub(super) struct Window {
    root: PathBuf,
    /// The connection kept while it's the same window: its port, token and process.
    link: Option<((u16, String, u32), Connection)>,
}

impl Window {
    pub(super) fn new(root: PathBuf) -> Window {
        Window { root, link: None }
    }

    fn connection(&mut self) -> Result<&mut Connection, String> {
        let w = find_window(&self.root, "MailCraft")?.ok_or(mailcraft_ui_egui::AGENTS_OFF)?;
        let key = (w.port, w.token.clone(), w.pid);
        if self.link.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut c = Connection::new(super::super::agents::app(), &w.addr(), Some(&w.token)).with_document("mailbox");
            c.set_waits(Waits { pending: ANSWER_WAIT, ..Waits::default() });
            self.link = Some((key, c));
        }
        self.link.as_mut().map(|(_, c)| c).ok_or_else(|| mailcraft_ui_egui::AGENTS_OFF.to_string())
    }

    /// Use the tool `name` with `args`.
    pub(super) fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        let (method, params) = assistant::asks_window(name, args);
        let changes = name == assistant::EXECUTE;
        let effect = if changes { Effect::Changes } else { Effect::ReadsOnly };
        // A change is never sent twice: the window may have run it.
        let request = Request { method: method.into(), params, what: format!("`{name}`"), effect, once: changes };
        self.connection()?.call(request).map_err(|e| match e {
            CallError::NotRunning(_) => "MailCraft closed, or stopped letting AI agents in: nothing ran".into(),
            CallError::Lost(_) => "MailCraft stopped answering during this call, after running it or not: look before trying a change again".into(),
            other => other.message().to_string(),
        })
    }
}

struct Served(Window);

impl Tools for Served {
    fn instructions(&self) -> String {
        "MailCraft's open window: the user's mail, calendar, tasks and people.".into()
    }
    fn list(&mut self) -> Vec<Value> {
        assistant::tools()
    }
    fn call(&mut self, name: &str, args: &Value) -> Value {
        match self.0.call(name, args) {
            Ok(v) => text_result(v.to_string(), false),
            Err(e) => text_result(e, true),
        }
    }
}

/// Serve the tools of the MailCraft open on `root` until stdin closes.
pub(crate) fn serve(root: PathBuf) -> Result<(), String> {
    let info = Info { name: "mailcraft", title: "MailCraft", version: env!("CARGO_PKG_VERSION"), max_line: 4 << 20 };
    let served = Server::new(info, Served(Window::new(root))).serve(std::io::stdin().lock(), std::io::stdout().lock());
    let _ = std::io::stdout().flush();
    served.map_err(|e| e.to_string())
}
