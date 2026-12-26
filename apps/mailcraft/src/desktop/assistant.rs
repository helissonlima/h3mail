//! Who answers in the Assistant pane ([`mailcraft_ui_egui::assistant`]): Claude Code, installed and
//! signed in on this computer (`claude.rs`), or Gemini with the user's own API key (`gemini.rs`).
//! Either reaches the mail as every AI agent does, over the window's control channel
//! (`desktop/agents.rs`): it reads what the user lets agents read, and each command that isn't safe
//! waits for the user's Allow. MailCraft never sees Claude's sign-in; Gemini's key is in the
//! system's keychain, and no file or log has it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use mailcraft_engine::AssistantWith;
use mailcraft_ui_egui::assistant::{Assistant, Heard, Question, Trouble};

use crate::platform::secrets;

mod claude;
mod gemini;
mod tools;
pub(crate) use tools::{TOOLS_ARG, serve as serve_tools};

/// The keychain entry Gemini's API key is kept under.
const KEY_ENTRY: &str = "assistant|gemini";
/// How much of what was said before goes to one who wasn't there: the last lines, each so long.
const MISSED_LINES: usize = 40;
const MISSED_CHARS: usize = 4000;

/// Wakes the window: something was heard.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// Where what's heard goes, marked with the question it answers: what a question stopped since
/// still sends is let go.
#[derive(Clone)]
struct Line {
    tx: Sender<(u64, Heard)>,
    wake: Wake,
}

impl Line {
    fn say(&self, turn: u64, heard: Heard) {
        let _ = self.tx.send((turn, heard));
        (self.wake)();
    }
}

/// Something said: by the user, or in answer.
struct Said {
    user: bool,
    text: String,
}

/// The assistant's desktop side.
pub(crate) struct Host {
    root: PathBuf,
    /// The keychain's service, a portable copy's its own.
    service: &'static str,
    line: Line,
    rx: Receiver<(u64, Heard)>,
    /// The question being answered, counted.
    turn: u64,
    running: bool,
    said: Vec<Said>,
    claude: Option<claude::Claude>,
    gemini: gemini::Talk,
    /// How much of `said` each knows of.
    claude_knows: usize,
    gemini_knows: usize,
    /// Who answers now.
    with: AssistantWith,
    /// Gemini's key, once the keychain gave it.
    key: Option<String>,
}

impl Host {
    pub(crate) fn new(root: PathBuf, service: &'static str, wake: Wake) -> Host {
        let (tx, rx) = channel();
        Host {
            root,
            service,
            line: Line { tx, wake },
            rx,
            turn: 0,
            running: false,
            said: Vec::new(),
            claude: None,
            gemini: gemini::Talk::default(),
            claude_knows: 0,
            gemini_knows: 0,
            with: AssistantWith::Off,
            key: None,
        }
    }

    fn key(&mut self) -> Option<String> {
        if self.key.is_none() {
            self.key = secrets::load(self.service, KEY_ENTRY).filter(|k| !k.trim().is_empty());
        }
        self.key.clone()
    }

    fn ask_claude(&mut self, model: &str, text: &str) -> Result<(), Trouble> {
        if !self.claude.as_mut().is_some_and(|c| c.goes_on(model)) {
            self.claude = None;
            self.claude_knows = 0;
            self.claude = Some(claude::Claude::start(&self.root, model, self.turn, self.line.clone())?);
        }
        let text = with_missed(&self.said, self.claude_knows, text);
        match &mut self.claude {
            Some(c) => c.ask(self.turn, &text),
            None => Err(Trouble::NotFound),
        }
    }

    fn ask_gemini(&mut self, model: &str, text: &str) -> Result<(), Trouble> {
        let key = self.key().ok_or(Trouble::Key)?;
        let text = with_missed(&self.said, self.gemini_knows, text);
        let gemini = mailcraft_net::gemini::Gemini::new(&key, model);
        self.gemini.ask(gemini, tools::Window::new(self.root.clone()), &text, self.turn, self.line.clone()).map_err(Trouble::Other)
    }

    /// What's heard goes into what was said.
    fn note(&mut self, heard: &Heard) {
        match heard {
            Heard::Reply(text) => match self.said.last_mut().filter(|s| !s.user) {
                Some(s) => {
                    s.text.push('\n');
                    s.text.push_str(text);
                }
                None => self.said.push(Said { user: false, text: text.clone() }),
            },
            Heard::Uses { .. } => {}
            Heard::Done | Heard::Failed(_) => {
                self.running = false;
                match self.with {
                    AssistantWith::ClaudeCode => self.claude_knows = self.said.len(),
                    AssistantWith::Gemini => self.gemini_knows = self.said.len(),
                    AssistantWith::Off => {}
                }
            }
        }
    }
}

/// `text` with what was said since the first `knows` lines before it, for one who wasn't there: a
/// Claude Code started again after a stop, or the other of the two.
fn with_missed(said: &[Said], knows: usize, text: &str) -> String {
    let missed = said.get(knows..).unwrap_or_default();
    if missed.is_empty() {
        return text.to_string();
    }
    let mut out = String::from("What was said in this conversation before, for you to go on from:\n");
    for s in missed.iter().skip(missed.len().saturating_sub(MISSED_LINES)) {
        out.push_str(if s.user { "\nThe user: " } else { "\nYou: " });
        out.extend(s.text.chars().take(MISSED_CHARS));
    }
    out.push_str("\n\nThe user now says:\n");
    out.push_str(text);
    out
}

impl Assistant for Host {
    fn ask(&mut self, q: Question) {
        self.stop();
        self.turn = self.turn.wrapping_add(1);
        self.running = true;
        self.with = q.with;
        let asked = match q.with {
            AssistantWith::ClaudeCode => self.ask_claude(&q.model, &q.text),
            AssistantWith::Gemini => self.ask_gemini(&q.model, &q.text),
            AssistantWith::Off => Err(Trouble::Other("no assistant is chosen".into())),
        };
        self.said.push(Said { user: true, text: q.text });
        if let Err(why) = asked {
            self.line.say(self.turn, Heard::Failed(why));
        }
    }

    fn heard(&mut self) -> Vec<Heard> {
        let now: Vec<Heard> = self.rx.try_iter().filter(|(turn, _)| *turn == self.turn).map(|(_, h)| h).collect();
        for h in &now {
            self.note(h);
        }
        // Left alone for a while, Claude Code isn't kept waiting: started again when asked.
        if !self.running && self.claude.as_ref().is_some_and(claude::Claude::idle) {
            self.claude = None;
            self.claude_knows = 0;
        }
        now
    }

    fn stop(&mut self) {
        if !std::mem::take(&mut self.running) {
            return;
        }
        self.turn = self.turn.wrapping_add(1);
        self.gemini.stop();
        // Ended, whatever it was at: the next question starts another, told what was said.
        self.claude = None;
        self.claude_knows = 0;
        self.gemini_knows = if self.with == AssistantWith::Gemini { self.said.len() } else { self.gemini_knows };
    }

    fn forget(&mut self) {
        self.stop();
        self.claude = None;
        self.gemini = gemini::Talk::default();
        self.said.clear();
        (self.claude_knows, self.gemini_knows) = (0, 0);
    }

    fn finds_claude(&mut self) -> bool {
        claude::find().is_some()
    }

    fn has_key(&mut self) -> bool {
        self.key().is_some()
    }

    fn keep_key(&mut self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if key.is_empty() {
            secrets::remove(self.service, KEY_ENTRY);
            self.key = None;
            return Ok(());
        }
        // It goes in a header: nothing that would end one.
        if key.len() > 1000 || !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err("that isn't an API key".into());
        }
        secrets::store(self.service, KEY_ENTRY, key)?;
        self.key = Some(key.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
