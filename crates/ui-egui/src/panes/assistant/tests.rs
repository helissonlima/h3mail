//! The Assistant pane: set up before anything is asked, a conversation, and its commands asked
//! about like any other agent's.

use std::sync::{Arc, Mutex};

use super::*;
use crate::AgentAnswer;
use crate::tests::{NOW, app, click_named, drawn_strings, frame, has};

/// What the app side was asked and told, and what it says next.
#[derive(Default)]
struct Script {
    asked: Vec<Question>,
    says: Vec<Heard>,
    stopped: usize,
    forgot: usize,
    key: Option<String>,
}

struct Host(Arc<Mutex<Script>>);

impl Assistant for Host {
    fn ask(&mut self, q: Question) {
        lock(&self.0).asked.push(q);
    }
    fn heard(&mut self) -> Vec<Heard> {
        std::mem::take(&mut lock(&self.0).says)
    }
    fn stop(&mut self) {
        lock(&self.0).stopped += 1;
    }
    fn forget(&mut self) {
        lock(&self.0).forgot += 1;
    }
    fn finds_claude(&mut self) -> bool {
        false
    }
    fn has_key(&mut self) -> bool {
        lock(&self.0).key.is_some()
    }
    fn keep_key(&mut self, key: &str) -> Result<(), String> {
        lock(&self.0).key = Some(key.into());
        Ok(())
    }
}

struct WithHost(NullServices, Host);

impl Services for WithHost {
    fn clock(&self) -> (i64, i32) {
        self.0.clock()
    }
    fn pick_files(&mut self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn save_path(&mut self, _: &str) -> Option<PathBuf> {
        None
    }
    fn open_path(&mut self, _: &std::path::Path) -> Result<(), String> {
        Err("not available".into())
    }
    fn assistant(&mut self) -> Option<&mut dyn Assistant> {
        Some(&mut self.1)
    }
}

const SIZE: egui::Vec2 = egui::vec2(1280.0, 900.0);

fn with_host(name: &str) -> (MailApp, Arc<Mutex<Script>>, egui::Context) {
    let (mut a, _) = app(name);
    let script: Arc<Mutex<Script>> = Arc::default();
    a.services = Box::new(WithHost(NullServices(NOW), Host(Arc::clone(&script))));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    for _ in 0..2 {
        frame(&ctx, &mut a, vec![]);
    }
    (a, script, ctx)
}

fn frames(ctx: &egui::Context, a: &mut MailApp, n: usize) {
    for _ in 0..n {
        frame(ctx, a, vec![]);
    }
}

/// With nobody to answer (the browser) there's no button and no pane.
#[test]
fn it_is_offered_only_where_it_runs() {
    let (mut a, _) = app("assistant-none");
    let ctx = egui::Context::default();
    a.ui.assistant.open = true;
    frames(&ctx, &mut a, 2);
    assert!(!has(&drawn_strings(&ctx, &mut a, SIZE), "Assistant"));
}

/// Opened, it says what it does and where the mail goes, and nothing is on until it's turned on:
/// then agents may read and ask, and its key went to the app, not into the settings.
#[test]
fn it_is_set_up_before_anything_is_asked() {
    let (mut a, script, ctx) = with_host("assistant-setup");
    assert!(!a.session.prefs.agents);
    click_named(&ctx, &mut a, "Assistant");
    frames(&ctx, &mut a, 2);
    let texts = drawn_strings(&ctx, &mut a, SIZE);
    // No Claude Code here: it starts on Gemini.
    assert!(texts.iter().any(|t| t.contains("goes to Google")), "{texts:?}");
    a.ask_assistant("hello");
    assert!(lock(&script).asked.is_empty() && !a.session.prefs.agents, "nothing before it's turned on");
    if let Some(f) = &mut a.ui.assistant.setup {
        (f.key, f.model) = (" secret-key ".into(), "gemini-x".into());
    }
    frames(&ctx, &mut a, 1);
    click_named(&ctx, &mut a, "Turn on");
    frames(&ctx, &mut a, 2);
    let p = &a.session.prefs;
    assert_eq!((p.assistant, p.assistant_model.as_str()), (AssistantWith::Gemini, "gemini-x"));
    assert!(p.agents && p.agents_run && p.agents_always_all);
    assert_eq!(lock(&script).key.as_deref(), Some("secret-key"));
    assert!(!a.saved_state().to_string().contains("secret-key"));
    assert!(has(&drawn_strings(&ctx, &mut a, SIZE), "Summarize today's mail"));
    // Turned off, nobody answers; agents stay as the user has them in Options.
    click_named(&ctx, &mut a, "Assistant settings");
    frames(&ctx, &mut a, 2);
    click_named(&ctx, &mut a, "Turn off");
    frames(&ctx, &mut a, 1);
    assert_eq!(a.session.prefs.assistant, AssistantWith::Off);
    a.ask_assistant("hello");
    assert!(lock(&script).asked.is_empty());
}

/// The narrowest window has room for it: its button never opens nothing.
#[test]
fn it_shows_in_the_narrowest_window() {
    let (mut a, _, ctx) = turned_on("assistant-narrow");
    let texts = drawn_strings(&ctx, &mut a, crate::MIN_WINDOW_SIZE);
    assert!(has(&texts, "What needs an answer from me?"), "{texts:?}");
    a.run("view.calendar", json!({}));
    let texts = drawn_strings(&ctx, &mut a, crate::MIN_WINDOW_SIZE);
    assert!(has(&texts, "What needs an answer from me?"), "{texts:?}");
}

/// A model's name goes into an address and a command line: one that isn't a name is refused.
#[test]
fn a_model_is_a_name() {
    let (mut a, _, _) = with_host("assistant-model");
    for bad in ["../x", "a b", "--dangerously", "x\"y"] {
        assert!(a.session.run("options.assistant", &json!({"with": "gemini", "model": bad})).is_err(), "{bad}");
    }
    assert_eq!(a.session.prefs.assistant, AssistantWith::Off);
    // Another's model isn't kept for the other.
    a.run("options.assistant", json!({"with": "gemini", "model": "gemini-x"}));
    a.run("options.assistant", json!({"with": "claudeCode"}));
    assert_eq!(a.session.prefs.assistant_model, "");
}

fn turned_on(name: &str) -> (MailApp, Arc<Mutex<Script>>, egui::Context) {
    let (mut a, script, ctx) = with_host(name);
    a.run("options.agents", json!({"on": true}));
    a.run("options.agentsRun", json!({"on": true}));
    a.run("options.assistant", json!({"with": "claudeCode"}));
    a.toggle_assistant();
    frames(&ctx, &mut a, 2);
    (a, script, ctx)
}

/// A question and its answer in pieces, with what it did between; one failed says why.
#[test]
fn a_conversation() {
    let (mut a, script, ctx) = turned_on("assistant-talk");
    click_named(&ctx, &mut a, "Summarize today's mail");
    frames(&ctx, &mut a, 1);
    assert_eq!(lock(&script).asked.last().map(|q| (q.with, q.text.clone())), Some((AssistantWith::ClaudeCode, "Summarize today's mail".into())));
    assert!(has(&drawn_strings(&ctx, &mut a, SIZE), "Working…"));
    let reads = Heard::Uses { tool: "list_messages".into(), command: None };
    let archives = Heard::Uses { tool: EXECUTE.into(), command: Some("mail.archive".into()) };
    lock(&script).says =
        vec![reads.clone(), reads, Heard::Reply("Three **new** ones.".into()), Heard::Reply("Two are bills.".into()), archives, Heard::Done];
    frames(&ctx, &mut a, 1);
    assert_eq!(
        a.ui.assistant.said,
        [
            Said::You("Summarize today's mail".into()),
            Said::Did(None),
            Said::Reply("Three new ones.\n\nTwo are bills.".into()),
            Said::Did(Some("Archive")),
        ]
    );
    assert!(!a.ui.assistant.running);
    a.ask_assistant("and now?");
    lock(&script).says = vec![Heard::Failed(Trouble::NotSignedIn)];
    frames(&ctx, &mut a, 1);
    assert!(drawn_strings(&ctx, &mut a, SIZE).iter().any(|t| t.contains("isn't signed in")));
    click_named(&ctx, &mut a, "New conversation");
    assert!(a.ui.assistant.said.is_empty() && lock(&script).forgot == 1);
}

/// Its commands wait for the user as any agent's do; stopped, those waiting are taken back, one
/// on its way is refused, and another agent's stays.
#[test]
fn stopping_takes_its_commands_back() {
    let (mut a, script, ctx) = turned_on("assistant-stop");
    let key = a.session.list.first().unwrap().key.to_id();
    let archive = |own: bool| json!({"command": "mail.archive", "params": {"keys": [key]}, "assistant": own});
    let listed = a.session.list.len();
    a.ask_assistant("archive it");
    let AgentAnswer::Asking(own) = a.agent_request("engine.execute", &archive(true)) else { panic!("asked") };
    let AgentAnswer::Asking(_) = a.agent_request("engine.execute", &archive(false)) else { panic!("asked") };
    frames(&ctx, &mut a, 2);
    assert!(has(&drawn_strings(&ctx, &mut a, SIZE), "Waiting for your answer"));
    click_named(&ctx, &mut a, "Stop");
    frames(&ctx, &mut a, 1);
    assert!(lock(&script).stopped > 0 && !a.ui.assistant.running);
    let decided = a.agent_decisions();
    assert!(matches!(decided.as_slice(), [(t, Err(e))] if *t == own && e.contains("stopped")), "{decided:?}");
    assert!(a.agents_asking(), "the other agent's is still asked about");
    assert!(matches!(a.agent_request("engine.execute", &archive(true)), AgentAnswer::Now(Err(_))));
    assert_eq!(a.session.list.len(), listed, "nothing ran");
    // Agents turned off stop it too.
    a.ask_assistant("again");
    a.run("options.agents", json!({"on": false}));
    frames(&ctx, &mut a, 1);
    assert!(!a.ui.assistant.running);
}
