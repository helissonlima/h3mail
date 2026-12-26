//! Gemini answering: asked, its tools used in the window, and asked again with what they gave,
//! until it's done; on a thread of its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mailcraft_engine::agents::assistant::{self, EXECUTE};
use mailcraft_net::gemini::{Gemini, Refused};
use mailcraft_ui_egui::assistant::{Heard, Trouble};
use serde_json::{Value, json};

use super::Line;
use super::tools::Window;

/// The most rounds one question takes.
const ROUNDS_MAX: usize = 80;
/// The most of a conversation sent, in bytes: past it, what tools gave longest ago is left out.
const TALK_MAX: usize = 1_500_000;

/// The conversation, as Gemini keeps one (`contents`).
#[derive(Default)]
pub(super) struct Talk {
    contents: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
}

fn lock(m: &Mutex<Vec<Value>>) -> MutexGuard<'_, Vec<Value>> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Talk {
    /// Ask it `text`, what's heard said on `line` for `turn`.
    pub(super) fn ask(&mut self, gemini: Gemini, mut window: Window, text: &str, turn: u64, line: Line) -> Result<(), String> {
        // One stopped may still be on its way out: it keeps its own, as it was then.
        let mut contents = lock(&self.contents).clone();
        said_by_user(&mut contents, json!({"text": text}));
        self.contents = Arc::new(Mutex::new(contents));
        self.stop = Arc::default();
        let (contents, stop) = (Arc::clone(&self.contents), Arc::clone(&self.stop));
        std::thread::Builder::new()
            .name("assistant".into())
            .spawn(move || {
                let stopped = || stop.load(Ordering::Acquire);
                let ask = |c: &[Value]| gemini.ask(assistant::PROMPT, &assistant::tools(), c, &stopped);
                let end = answer(&contents, ask, |name, args| window.call(name, args), &stopped, |h| line.say(turn, h));
                line.say(turn, end);
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Stop after what it's at now.
    pub(super) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// `part` from the user: in their turn when it's still theirs (a question that got no answer, what
/// the tools gave as it was stopped), as turns alternate.
fn said_by_user(contents: &mut Vec<Value>, part: Value) {
    let theirs = contents.last_mut().filter(|c| c["role"] == "user").and_then(|c| c["parts"].as_array_mut());
    match theirs {
        Some(parts) => parts.push(part),
        None => contents.push(json!({"role": "user", "parts": [part]})),
    }
}

/// The question at the end of `contents` answered, round by round; what's heard on the way goes
/// to `say`, and how it ended is given back. `contents` holds whole rounds only (each call of a
/// tool with what it gave): one cut short by a stop is what the next question goes on from.
fn answer(
    contents: &Mutex<Vec<Value>>,
    ask: impl Fn(&[Value]) -> Result<mailcraft_net::gemini::Answer, Refused>,
    mut tool: impl FnMut(&str, &Value) -> Result<Value, String>,
    stopped: &dyn Fn() -> bool,
    say: impl Fn(Heard),
) -> Heard {
    for _ in 0..ROUNDS_MAX {
        if stopped() {
            return Heard::Done;
        }
        let asked = {
            let mut c = lock(contents);
            shorten(&mut c, TALK_MAX);
            c.clone()
        };
        let a = match ask(&asked) {
            Ok(a) => a,
            Err(Refused::Key) => return Heard::Failed(Trouble::Key),
            Err(Refused::Limit) => return Heard::Failed(Trouble::Limit),
            Err(Refused::Other(e)) => return Heard::Failed(Trouble::Other(e)),
        };
        if stopped() {
            return Heard::Done;
        }
        if !a.text.trim().is_empty() {
            say(Heard::Reply(a.text.clone()));
        }
        if a.calls.is_empty() {
            // A turn with nothing in it would be refused as it goes back.
            if a.content["parts"].as_array().is_some_and(|p| !p.is_empty()) {
                lock(contents).push(a.content);
            }
            return match a.cut {
                Some(why) => Heard::Failed(Trouble::Other(why)),
                None => Heard::Done,
            };
        }
        let mut given = Vec::with_capacity(a.calls.len());
        for call in &a.calls {
            if stopped() {
                given.push(call.answered(&Err("the user stopped the assistant: this didn't run".into())));
                continue;
            }
            let command = call.args["command"].as_str().filter(|_| call.name == EXECUTE).map(str::to_string);
            say(Heard::Uses { tool: call.name.clone(), command });
            given.push(call.answered(&tool(&call.name, &call.args)));
        }
        let mut c = lock(contents);
        c.push(a.content);
        c.push(json!({"role": "user", "parts": given}));
    }
    Heard::Failed(Trouble::Other("it took too many steps".into()))
}

/// What tools gave longest ago left out until `contents` has at most `most` bytes: each call keeps
/// an answer, as Gemini wants, that says to read it again. The last round's stays.
fn shorten(contents: &mut [Value], most: usize) {
    let mut size: usize = contents.iter().map(|c| c.to_string().len()).sum();
    let last = contents.len().saturating_sub(1);
    for c in contents.iter_mut().take(last) {
        if size <= most {
            return;
        }
        let before = c.to_string().len();
        for p in c["parts"].as_array_mut().into_iter().flatten() {
            if let Some(f) = p.get_mut("functionResponse") {
                f["response"] = json!({"result": "left out to save room: read it again if you need it"});
            }
        }
        size = size.saturating_sub(before.saturating_sub(c.to_string().len()));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use mailcraft_net::gemini::{Answer, Call};

    use super::*;

    fn calls(name: &str, args: Value) -> Answer {
        let content = json!({"role": "model", "parts": [{"functionCall": {"name": name, "args": args}}]});
        Answer { content, text: String::new(), calls: vec![Call { id: None, name: name.into(), args }], cut: None }
    }
    fn says(text: &str) -> Answer {
        Answer { content: json!({"role": "model", "parts": [{"text": text}]}), text: text.into(), ..Default::default() }
    }

    /// A tool used, its answer given back in the user's turn, and then the answer; what's kept
    /// goes on as the next question's start.
    #[test]
    fn a_question_with_a_tool() {
        let contents = Mutex::new(Vec::new());
        said_by_user(&mut lock(&contents), json!({"text": "clean up"}));
        let answers = RefCell::new(vec![says("Done."), calls(EXECUTE, json!({"command": "mail.archive"}))]);
        let heard = RefCell::new(Vec::new());
        let ask = |_: &[Value]| Ok(answers.borrow_mut().pop().unwrap());
        let end = answer(&contents, ask, |_, _| Err("the user didn't allow it".into()), &|| false, |h| heard.borrow_mut().push(h));
        assert_eq!(end, Heard::Done);
        assert_eq!(heard.into_inner(), [Heard::Uses { tool: EXECUTE.into(), command: Some("mail.archive".into()) }, Heard::Reply("Done.".into())]);
        let c = contents.into_inner().unwrap();
        assert_eq!(c.iter().map(|c| c["role"].as_str().unwrap()).collect::<Vec<_>>(), ["user", "model", "user", "model"]);
        assert_eq!(c[2]["parts"][0]["functionResponse"]["response"]["error"], "the user didn't allow it");
    }

    /// Stopped between two tools, the second doesn't run and says so; every call has its answer,
    /// and the next question joins that turn.
    #[test]
    fn stopped_between_two_tools() {
        let contents = Mutex::new(vec![json!({"role": "user", "parts": [{"text": "x"}]})]);
        let mut two = calls("list_accounts", json!({}));
        two.calls.push(two.calls[0].clone());
        let stop = AtomicBool::new(false);
        let ran = RefCell::new(0);
        let tool = |_: &str, _: &Value| {
            *ran.borrow_mut() += 1;
            stop.store(true, Ordering::Release);
            Ok(json!(1))
        };
        let end = answer(&contents, |_| Ok(two.clone()), tool, &|| stop.load(Ordering::Acquire), |_| {});
        assert_eq!((end, *ran.borrow()), (Heard::Done, 1));
        let mut c = contents.into_inner().unwrap();
        assert_eq!(c[2]["parts"].as_array().unwrap().len(), 2);
        said_by_user(&mut c, json!({"text": "go on"}));
        assert_eq!((c.len(), c[2]["parts"].as_array().unwrap().len()), (3, 3));
    }

    /// A long conversation loses what tools gave longest ago first, never the last round's.
    #[test]
    fn a_long_conversation_is_shortened() {
        let gave = |s: &str| json!({"role": "user", "parts": [{"functionResponse": {"name": "x", "response": {"result": s.repeat(5000)}}}]});
        let mut c = vec![gave("a"), gave("b"), gave("c")];
        shorten(&mut c, 11_000);
        assert!(c[0].to_string().len() < 300 && c[0]["parts"][0]["functionResponse"]["name"] == "x");
        assert!(c[1].to_string().len() > 5000 && c[2].to_string().len() > 5000);
        shorten(&mut c, 0);
        assert!(c[1].to_string().len() < 300 && c[2].to_string().len() > 5000);
    }
}
