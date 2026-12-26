//! The Assistant pane: a conversation with an AI model about the user's mail, at the window's end
//! beside whatever is shown. Who answers is the app's to run ([`Assistant`], the desktop's: Claude
//! Code installed on this computer, or Gemini with the user's own key); the pane shows what's said
//! and what it's doing. It reaches the mail as every other AI agent does (`app/agents.rs`): it
//! reads, and each command that isn't safe is asked about in the window first.

use mailcraft_engine::AssistantWith;
use mailcraft_engine::agents::assistant::{EXECUTE, QUESTION_MAX};

use crate::services::Sendable;
use crate::*;

/// The most lines of the conversation the pane keeps.
const SAID_MAX: usize = 400;
/// The most characters of one answer it shows.
const REPLY_MAX: usize = 60_000;
/// The pane's width: as it starts, and how narrow and wide it's dragged.
const WIDTH: (f32, f32, f32) = (360.0, 280.0, 560.0);
/// The room it leaves the rest beside the folders, in the narrowest window there is too: its
/// button never opens nothing.
const LEAST_BESIDE: f32 = 240.0;

/// A question for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub with: AssistantWith,
    /// The model asked for; empty: the provider's own choice.
    pub model: String,
    pub text: String,
}

/// Why it couldn't answer, for the pane to say in the user's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Claude Code isn't on this computer, or isn't where it's looked for.
    NotFound,
    /// Claude Code isn't signed in.
    NotSignedIn,
    /// No API key is kept, or the service refused it.
    Key,
    /// The service takes no more for now.
    Limit,
    /// Anything else, in the words it came with.
    Other(String),
}

/// What came from the model since last asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    /// Some of its answer: a paragraph or more.
    Reply(String),
    /// It uses a tool: its name and, running a command, which.
    Uses { tool: String, command: Option<String> },
    /// It's done with the question.
    Done,
    /// It couldn't answer.
    Failed(Trouble),
}

/// Who answers, run by the app.
pub trait Assistant: Sendable {
    /// Ask it, going on from what was said before.
    fn ask(&mut self, question: Question);
    /// What came since the last call.
    fn heard(&mut self) -> Vec<Heard>;
    /// Stop answering; what was said is still known when it's asked again.
    fn stop(&mut self);
    /// Forget what was said: a new conversation.
    fn forget(&mut self);
    /// Whether Claude Code is on this computer.
    fn finds_claude(&mut self) -> bool;
    /// Whether an API key for Gemini is kept.
    fn has_key(&mut self) -> bool;
    /// Keep Gemini's API key (`""`: forget it).
    fn keep_key(&mut self, key: &str) -> Result<(), String>;
}

/// A line of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Said {
    You(String),
    Reply(String),
    /// What it did meanwhile: a command's label, or none for reading.
    Did(Option<&'static str>),
    Failed(Trouble),
    Stopped,
}

/// The settings page as it's filled in.
#[derive(Clone, Debug)]
pub(crate) struct Setup {
    with: AssistantWith,
    model: String,
    key: String,
    /// Whether what it needs is there: Claude Code, a key.
    claude: bool,
    has_key: bool,
    error: Option<String>,
}

/// The pane's state.
#[derive(Default)]
pub struct AssistantUi {
    pub open: bool,
    question: String,
    pub(crate) said: Vec<Said>,
    pub(crate) running: bool,
    setup: Option<Setup>,
    /// The question's box takes the keyboard as the pane opens.
    focus: bool,
}

impl AssistantUi {
    fn say(&mut self, line: Said) {
        self.said.push(line);
        let over = self.said.len().saturating_sub(SAID_MAX);
        self.said.drain(..over);
    }

    /// `heard` put in the conversation: an answer in pieces is one, and tools used one after
    /// another are said once. `label`: a command's name by its id.
    fn take(&mut self, heard: Heard, label: impl Fn(&str) -> Option<&'static str>) {
        match heard {
            Heard::Reply(text) => {
                // Asked for plain text, a model still marks a word bold now and then.
                let text = text.replace("**", "");
                let text = text.trim();
                if text.is_empty() {
                    return;
                }
                match self.said.last_mut() {
                    Some(Said::Reply(so_far)) => {
                        so_far.push_str("\n\n");
                        so_far.push_str(text);
                    }
                    _ => self.say(Said::Reply(text.to_string())),
                }
                if let Some(Said::Reply(all)) = self.said.last_mut()
                    && let Some((end, _)) = all.char_indices().nth(REPLY_MAX)
                {
                    all.truncate(end);
                    all.push('…');
                }
            }
            Heard::Uses { tool, command } => {
                let did = Said::Did(command.filter(|_| tool == EXECUTE).and_then(|c| label(&c)));
                if self.said.last() != Some(&did) {
                    self.say(did);
                }
            }
            Heard::Done => self.running = false,
            Heard::Failed(why) => {
                self.running = false;
                self.say(Said::Failed(why));
            }
        }
    }
}

/// A provider's name (the same in every language).
fn name(with: AssistantWith) -> &'static str {
    match with {
        AssistantWith::Off => "",
        AssistantWith::ClaudeCode => "Claude Code",
        AssistantWith::Gemini => "Gemini",
    }
}

fn trouble_text(why: &Trouble) -> String {
    match why {
        Trouble::NotFound => tl!("Claude Code wasn't found on this computer. Install it, sign in, and try again.").to_string(),
        Trouble::NotSignedIn => tl!("Claude Code isn't signed in. Run claude in a terminal, sign in, and ask again.").to_string(),
        Trouble::Key => tl!("Gemini didn't accept the API key. Check it in the assistant's settings.").to_string(),
        Trouble::Limit => tl!("The service takes no more questions for now. Try again later.").to_string(),
        Trouble::Other(e) => tf!("It couldn't answer: {error}", error = e),
    }
}

impl MailApp {
    /// Whether this app can run an assistant at all.
    pub(crate) fn has_assistant(&mut self) -> bool {
        self.services.assistant().is_some()
    }

    /// Whether the assistant is set up: someone answers, and agents may read.
    fn assistant_on(&self) -> bool {
        let p = &self.session.prefs;
        p.assistant != AssistantWith::Off && p.agents
    }

    /// Open the pane, or close it: what it's doing goes on.
    pub fn toggle_assistant(&mut self) {
        let a = &mut self.ui.assistant;
        a.open = !a.open;
        a.focus = a.open;
        if !a.open {
            a.setup = None;
        }
    }

    /// Every frame: what the model said since the last. Agents turned off, or nobody left to
    /// answer, stops it.
    pub(crate) fn follow_assistant(&mut self) {
        let on = self.assistant_on();
        let Some(host) = self.services.assistant() else { return };
        let heard = host.heard();
        if self.ui.assistant.running {
            let registry = self.session.registry();
            for h in heard {
                self.ui.assistant.take(h, |id| registry.get(id).map(|c| c.label));
            }
            if !on {
                self.stop_assistant();
            }
        }
    }

    /// Ask the assistant `text`.
    pub fn ask_assistant(&mut self, text: &str) {
        let text: String = text.trim().chars().take(QUESTION_MAX).collect();
        if text.is_empty() || self.ui.assistant.running || !self.assistant_on() {
            return;
        }
        let question = Question { with: self.session.prefs.assistant, model: self.session.prefs.assistant_model.clone(), text: text.clone() };
        let Some(host) = self.services.assistant() else { return };
        host.ask(question);
        self.ui.assistant.say(Said::You(text));
        self.ui.assistant.running = true;
    }

    /// Stop it, and take back the commands it asked to run that wait for the user.
    pub(crate) fn stop_assistant(&mut self) {
        if let Some(host) = self.services.assistant() {
            host.stop();
        }
        self.agents_refuse_assistant();
        if std::mem::take(&mut self.ui.assistant.running) {
            self.ui.assistant.say(Said::Stopped);
        }
    }

    /// A conversation from the start.
    fn new_conversation(&mut self) {
        self.stop_assistant();
        if let Some(host) = self.services.assistant() {
            host.forget();
        }
        self.ui.assistant.said.clear();
        self.ui.assistant.focus = true;
    }

    fn open_setup(&mut self) {
        let (with, model) = (self.session.prefs.assistant, self.session.prefs.assistant_model.clone());
        let Some(host) = self.services.assistant() else { return };
        let claude = host.finds_claude();
        // Started on what's here already.
        let with = match with {
            AssistantWith::Off if claude => AssistantWith::ClaudeCode,
            AssistantWith::Off => AssistantWith::Gemini,
            w => w,
        };
        // The keychain is asked only where its key matters: a Mac may ask the user first.
        let has_key = with == AssistantWith::Gemini && host.has_key();
        self.ui.assistant.setup = Some(Setup { with, model, key: String::new(), claude, has_key, error: None });
    }

    /// The pane at the window's end (its left in a right-to-left interface).
    pub(crate) fn assistant_pane(&mut self, ui: &mut Ui) {
        if !self.ui.assistant.open || !self.has_assistant() || ui.available_width() < WIDTH.1 + LEAST_BESIDE {
            return;
        }
        if self.ui.assistant.setup.is_none() && !self.assistant_on() {
            self.open_setup();
        }
        let t = self.ui.tokens;
        let side = if i18n::current().rtl() { egui::Panel::left("assistant") } else { egui::Panel::right("assistant") };
        let most = (ui.available_width() - LEAST_BESIDE).clamp(WIDTH.1, WIDTH.2);
        let shown = side
            .resizable(true)
            .default_size(WIDTH.0.min(most))
            .size_range(WIDTH.1..=most)
            .frame(egui::Frame::new().fill(t.chrome).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| {
                bidi::vertical(ui, |ui| {
                    self.assistant_head(ui, &t);
                    ui.add_space(crate::sizes::GAP_S);
                    match self.ui.assistant.setup.take() {
                        Some(setup) => self.assistant_setup(ui, &t, setup),
                        None => self.assistant_talk(ui, &t),
                    }
                });
            });
        self.ui.panes.push((Pane::Assistant, shown.response.rect));
    }

    /// The pane's name, who answers, and its buttons.
    fn assistant_head(&mut self, ui: &mut Ui, t: &Tokens) {
        let on = self.assistant_on();
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Assistant")).font(theme::semibold(crate::sizes::BODY)).color(t.text));
            if on {
                ui.label(RichText::new(name(self.session.prefs.assistant)).font(theme::regular(crate::sizes::CAPTION)).color(t.dim));
            }
            ui.with_layout(bidi::row_from_end(Align::Center), |ui| {
                if widgets::tiny_icon_button(ui, Icon::Close, "Close", t).clicked() {
                    self.toggle_assistant();
                }
                if on && widgets::tiny_icon_button(ui, Icon::Gear, "Assistant settings", t).clicked() {
                    match self.ui.assistant.setup {
                        Some(_) => self.ui.assistant.setup = None,
                        None => self.open_setup(),
                    }
                }
                if on && !self.ui.assistant.said.is_empty() && widgets::tiny_icon_button(ui, Icon::Plus, "New conversation", t).clicked() {
                    self.new_conversation();
                }
            });
        });
    }

    /// Who answers, what goes to them, and what they need: shown until it's turned on, and from
    /// the pane's settings button.
    fn assistant_setup(&mut self, ui: &mut Ui, t: &Tokens, mut f: Setup) {
        let on = self.assistant_on();
        let dim = |ui: &mut Ui, text: &str| {
            ui.add(egui::Label::new(RichText::new(text).color(t.dim)).wrap());
        };
        let mut done = false;
        egui::ScrollArea::vertical().id_salt("assistant-setup").auto_shrink(false).show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tl!(
                        "An AI that finds, cleans up and organizes the mail of all your accounts, and writes drafts with you. It reads on its own, and asks you here before it changes, sends or deletes anything."
                    ))
                    .color(t.text),
                )
                .wrap(),
            );
            ui.add_space(crate::sizes::GAP_M);
            let picks = [AssistantWith::ClaudeCode, AssistantWith::Gemini];
            let at = picks.iter().position(|p| *p == f.with).unwrap_or(0);
            if let Some(with) = widgets::segmented(ui, t, "assistant-with", &picks.map(name), at).and_then(|i| picks.get(i)) {
                f.with = *with;
                f.error = None;
                f.model = if *with == self.session.prefs.assistant { self.session.prefs.assistant_model.clone() } else { String::new() };
                if *with == AssistantWith::Gemini {
                    f.has_key = self.services.assistant().is_some_and(|h| h.has_key());
                }
            }
            ui.add_space(crate::sizes::GAP_S);
            if f.with == AssistantWith::ClaudeCode {
                dim(ui, tl!("Uses the Claude Code installed and signed in on this computer. What it reads of your mail goes to Anthropic."));
                if !f.claude {
                    ui.add_space(crate::sizes::GAP_S);
                    ui.add(egui::Label::new(RichText::new(trouble_text(&Trouble::NotFound)).color(t.warn)).wrap());
                }
            } else {
                dim(
                    ui,
                    tl!(
                        "Uses your own Gemini API key, from Google AI Studio. What it reads of your mail goes to Google, which with a free key may use it to improve its products and have people review it."
                    ),
                );
                ui.add_space(crate::sizes::GAP_M);
                ui.label(tl!("API key"));
                let hint = if f.has_key { tl!("Kept in the system's keychain") } else { "" };
                widgets::password_field(ui, &mut f.key, hint);
            }
            ui.add_space(crate::sizes::GAP_M);
            ui.label(tl!("Model"));
            ui.add(widgets::line_edit(&mut f.model).hint_text(tl!("Its default")).desired_width(f32::INFINITY));
            ui.add_space(crate::sizes::GAP_M);
            dim(ui, tl!("Accounts you keep from AI agents, in File › Options, stay out of it."));
            if let Some(e) = &f.error {
                ui.add_space(crate::sizes::GAP_S);
                ui.add(egui::Label::new(RichText::new(e.as_str()).color(t.danger)).wrap());
            }
            ui.add_space(crate::sizes::GAP_M);
            ui.horizontal_wrapped(|ui| {
                let ready = if f.with == AssistantWith::Gemini { f.has_key || !f.key.trim().is_empty() } else { f.claude };
                let label = if on { tl!("Save") } else { tl!("Turn on") };
                if widgets::primary_button(ui, label, t, ready).clicked() {
                    match self.turn_assistant_on(&f) {
                        Ok(()) => done = true,
                        Err(e) => f.error = Some(e),
                    }
                }
                if on && widgets::secondary_button(ui, "Turn off", t, true).clicked() {
                    self.stop_assistant();
                    self.act(Action::Run("options.assistant", json!({"with": "off"})));
                    f.with = AssistantWith::ClaudeCode;
                    self.ui.assistant.open = false;
                    done = true;
                }
            });
        });
        // The key typed goes with the form.
        if !done && self.ui.assistant.open {
            self.ui.assistant.setup = Some(f);
        }
    }

    /// The assistant set as `f` says. Turned on, agents are let read, ask to run commands, and
    /// run the safe ones unasked, as the pane says it does; one an organisation locks stays as it
    /// is, and says so.
    fn turn_assistant_on(&mut self, f: &Setup) -> Result<(), String> {
        let key = f.key.trim();
        if f.with == AssistantWith::Gemini && !key.is_empty() {
            self.services.assistant().ok_or("not here")?.keep_key(key)?;
        }
        let with = if f.with == AssistantWith::Gemini { "gemini" } else { "claudeCode" };
        let was = self.assistant_on();
        self.session.run("options.assistant", &json!({"with": with, "model": f.model.trim()})).map_err(|e| e.to_string())?;
        if !was {
            for (id, on) in [
                ("options.agents", self.session.prefs.agents),
                ("options.agentsRun", self.session.prefs.agents_run),
                ("options.agentsAlwaysAll", self.session.prefs.agents_always_all),
            ] {
                if !on {
                    self.session.run(id, &json!({"on": true})).map_err(|e| e.to_string())?;
                }
            }
        }
        self.ui.assistant.focus = true;
        Ok(())
    }

    /// The conversation, and the box to ask in under it.
    fn assistant_talk(&mut self, ui: &mut Ui, t: &Tokens) {
        let mut ask: Option<String> = None;
        let mut stop = false;
        let waiting = self.agents_asking();
        let running = self.ui.assistant.running;
        egui::Panel::bottom("assistant-ask")
            .frame(egui::Frame::new().inner_margin(Margin { top: 8, ..Margin::ZERO }))
            .show_separator_line(false)
            .show(ui, |ui| {
                let a = &mut self.ui.assistant;
                let id = egui::Id::unique("assistant-question");
                // Enter asks, Shift+Enter goes to a new line; not the Enter that picks a word in an
                // input method.
                let composing = crate::look::fields::input_method_composing(ui, id);
                let enter = !composing && ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                let box_ = widgets::text_area(&mut a.question)
                    .id(id)
                    .hint_text(tl!("Ask about your mail"))
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .char_limit(QUESTION_MAX);
                let r = egui::ScrollArea::vertical().id_salt("assistant-question-box").max_height(140.0).show(ui, |ui| ui.add(box_)).inner;
                if std::mem::take(&mut a.focus) {
                    r.request_focus();
                }
                ui.add_space(crate::sizes::GAP_S);
                ui.with_layout(bidi::row_from_end(Align::Center), |ui| {
                    if running {
                        stop = widgets::secondary_button(ui, "Stop", t, true).clicked();
                    } else {
                        let can = !a.question.trim().is_empty();
                        if (widgets::primary_button(ui, "Ask", t, can).clicked() || enter) && can {
                            ask = Some(std::mem::take(&mut a.question));
                        }
                    }
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            if self.ui.assistant.said.is_empty() {
                ui.label(RichText::new(tl!("What can I do with your mail?")).color(t.dim));
                ui.add_space(crate::sizes::GAP_S);
                for text in [
                    tl!("Find what I can clean up in all my inboxes"),
                    tl!("What needs an answer from me?"),
                    tl!("Summarize today's mail"),
                    tl!("Suggest folders and rules for my mail"),
                ] {
                    if ui.add(egui::Button::new(text).wrap()).clicked() {
                        ask = Some(text.to_string());
                    }
                }
                return;
            }
            egui::ScrollArea::vertical().id_salt("assistant-said").auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                for line in &self.ui.assistant.said {
                    said(ui, t, line);
                    ui.add_space(crate::sizes::GAP_S);
                }
                if running {
                    let doing = if waiting { tl!("Waiting for your answer") } else { tl!("Working…") };
                    ui.label(RichText::new(doing).color(t.dim));
                }
            });
        });
        if stop {
            self.stop_assistant();
        } else if let Some(text) = ask {
            self.ask_assistant(&text);
        }
    }
}

/// A line of the conversation: the user's in a box of its own, what's answered as it is, what was
/// done meanwhile small.
fn said(ui: &mut Ui, t: &Tokens, line: &Said) {
    let words = |ui: &mut Ui, text: RichText| {
        ui.add(egui::Label::new(text).wrap().selectable(true));
    };
    let small = |text: String| RichText::new(text).font(theme::regular(crate::sizes::CAPTION)).color(t.dim);
    match line {
        Said::You(text) => {
            egui::Frame::new().fill(t.accent_soft).corner_radius(crate::sizes::SURFACE_RADIUS).inner_margin(Margin::symmetric(8, 8)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                words(ui, RichText::new(text.as_str()).color(t.text));
            });
        }
        Said::Reply(text) => words(ui, RichText::new(text.as_str()).color(t.text)),
        Said::Did(None) => words(ui, small(tl!("Looked through your mail").to_string())),
        Said::Did(Some(command)) => words(ui, small(tf!("Command: {command}", command = tl!(command)))),
        Said::Failed(why) => words(ui, RichText::new(trouble_text(why)).color(t.danger)),
        Said::Stopped => words(ui, small(tl!("Stopped").to_string())),
    }
}

#[cfg(test)]
#[path = "assistant/tests.rs"]
mod tests;
