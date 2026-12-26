use super::*;

fn host() -> Host {
    Host::new(std::env::temp_dir().join("mailcraft-no-such-window"), "MailCraft tests", Arc::new(|| {}))
}

/// What a question stopped since still sends is let go, and one who wasn't there is told what was
/// said before.
#[test]
fn a_stopped_question_is_heard_no_more() {
    let mut h = host();
    h.ask(Question { with: AssistantWith::Off, model: String::new(), text: "one".into() });
    assert!(matches!(h.heard().as_slice(), [Heard::Failed(Trouble::Other(_))]));
    (h.turn, h.running, h.with) = (7, true, AssistantWith::Gemini);
    h.line.say(7, Heard::Reply("so far".into()));
    assert_eq!(h.heard(), [Heard::Reply("so far".into())]);
    h.stop();
    h.line.say(7, Heard::Reply("late".into()));
    assert_eq!(h.heard(), []);
    assert_eq!(h.gemini_knows, 2, "Gemini has what it said itself");
    let told = with_missed(&h.said, h.claude_knows, "two");
    assert!(told.contains("The user: one") && told.contains("You: so far") && told.ends_with("two"), "{told}");
    assert!(!told.contains("late"));
    assert_eq!(with_missed(&h.said, h.gemini_knows, "two"), "two");
    h.forget();
    assert_eq!(with_missed(&h.said, h.claude_knows, "two"), "two");
}

/// Nothing that would end its header is kept as a key.
#[test]
fn a_key_is_one_word() {
    let mut h = host();
    for bad in ["a b", "a\r\nX: y", "ключ"] {
        assert!(h.keep_key(bad).is_err(), "{bad:?}");
    }
}
