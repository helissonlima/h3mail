//! Google's Gemini, for the window's own assistant: one round of a conversation over its REST API
//! (`streamGenerateContent`), with the user's own API key. Only what the user turned on asks it
//! (File › Options › AI agents); the answer is hostile input as any server's is.
//!
//! The conversation is Gemini's own `contents`, kept by the caller: what the model said goes back
//! as it came (its parts carry signatures it wants back), and what its tools gave follows it.

use serde_json::{Value, json};

use crate::http;

/// The model asked for when the user names none: Google's current Flash, whichever that is.
pub const DEFAULT_MODEL: &str = "gemini-flash-latest";
const SERVER: &str = "https://generativelanguage.googleapis.com";
/// The largest answer read.
const ANSWER_MAX: usize = 8 << 20;
/// The most parts of an answer kept, and the most calls of tools in it taken.
const PARTS_MAX: usize = 4096;
/// How often a busy server is asked again, and how long it's left first.
const TRIES: u32 = 3;
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Who is asked: the key, and the model (empty: [`DEFAULT_MODEL`]).
#[derive(Clone)]
pub struct Gemini {
    key: String,
    model: String,
    server: String,
}

/// A tool the model asks to use.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: Option<String>,
    pub name: String,
    pub args: Value,
}

impl Call {
    /// What the tool gave, as the model is told it.
    pub fn answered(&self, result: &Result<Value, String>) -> Value {
        let response = match result {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        };
        let mut f = json!({"name": self.name, "response": response});
        if let Some(id) = &self.id {
            f["id"] = json!(id);
        }
        json!({"functionResponse": f})
    }
}

/// One round's answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The model's turn, to go back as it is.
    pub content: Value,
    /// What it says to the user.
    pub text: String,
    /// The tools it asks to use: each answered before it goes on. None: it's done.
    pub calls: Vec<Call>,
    /// Why it stopped short, when it did (`SAFETY`, `MAX_TOKENS`…).
    pub cut: Option<String>,
}

/// Why there's no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The key isn't one it takes.
    Key,
    /// Too many questions, or the free ones are used up.
    Limit,
    Other(String),
}

impl Gemini {
    pub fn new(key: &str, model: &str) -> Gemini {
        let model = if model.trim().is_empty() { DEFAULT_MODEL } else { model.trim() };
        Gemini { key: key.trim().to_string(), model: model.to_string(), server: SERVER.to_string() }
    }

    /// The same, asked on this computer (the tests' server).
    #[cfg(test)]
    fn at(mut self, server: &str) -> Gemini {
        self.server = server.to_string();
        self
    }

    /// Ask for the next turn of `contents`: `system` is what the model is told first, `tools` those
    /// it may use, as MCP lists them. A busy server is asked again, unless `stopped`.
    pub fn ask(&self, system: &str, tools: &[Value], contents: &[Value], stopped: &dyn Fn() -> bool) -> Result<Answer, Refused> {
        // A name goes into the address: only what names have.
        if !self.model.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) {
            return Err(Refused::Other(format!("`{}` isn't a model's name", self.model)));
        }
        let url = format!("{}/v1beta/models/{}:streamGenerateContent?alt=sse", self.server, self.model);
        let body = serde_json::to_vec(&question(system, tools, contents)).map_err(|e| Refused::Other(e.to_string()))?;
        let req = http::Request::post(&url, "application/json", body, ANSWER_MAX).header("x-goog-api-key", &self.key);
        let mut tried = 1;
        loop {
            let resp = http::send(&req).map_err(|e| Refused::Other(e.to_string()))?;
            if resp.ok() {
                return read_answer(&resp.body);
            }
            if !matches!(resp.status, 500 | 503) || tried >= TRIES || stopped() {
                return Err(refusal(resp.status, &resp.body));
            }
            std::thread::sleep(BUSY_WAIT * tried);
            tried += 1;
        }
    }
}

/// The request: `store` off, so the project's own logs don't keep the mail read.
fn question(system: &str, tools: &[Value], contents: &[Value]) -> Value {
    let functions: Vec<Value> =
        tools.iter().map(|t| json!({"name": t["name"], "description": t["description"], "parametersJsonSchema": t["inputSchema"]})).collect();
    json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents,
        "tools": [{"functionDeclarations": functions}],
        "store": false,
    })
}

/// What a refusal says, in the service's own words where they're all there is.
fn refusal(status: u16, body: &[u8]) -> Refused {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = &v["error"];
    let says = |reason: &str| error["details"].as_array().into_iter().flatten().any(|d| d["reason"] == reason);
    match status {
        401 | 403 => Refused::Key,
        _ if says("API_KEY_INVALID") || says("API_KEY_EXPIRED") => Refused::Key,
        429 => Refused::Limit,
        _ => {
            let message: String = error["message"].as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(300).collect();
            Refused::Other(if message.is_empty() { format!("HTTP {status}") } else { message })
        }
    }
}

/// The answer in a stream of events, each a piece of it, put together. Public for the fuzz
/// target `http`.
pub fn read_answer(body: &[u8]) -> Result<Answer, Refused> {
    let text = String::from_utf8_lossy(body);
    let (mut parts, mut a) = (Vec::new(), Answer::default());
    let mut heard = false;
    for data in text.lines().filter_map(|l| l.strip_prefix("data:")) {
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else { continue };
        if v.get("error").is_some() {
            let code = v["error"]["code"].as_u64().and_then(|c| u16::try_from(c).ok()).unwrap_or(500);
            return Err(refusal(code, data.trim().as_bytes()));
        }
        if let Some(why) = v["promptFeedback"]["blockReason"].as_str() {
            return Err(Refused::Other(format!("the question was refused ({why})")));
        }
        let Some(c) = v["candidates"].get(0) else { continue };
        heard = true;
        for p in c["content"]["parts"].as_array().into_iter().flatten() {
            if parts.len() >= PARTS_MAX {
                break;
            }
            // What it thinks on the way isn't said to the user.
            if let Some(t) = p["text"].as_str().filter(|_| p["thought"] != json!(true)) {
                a.text.push_str(t);
            }
            if let Some(name) = p["functionCall"]["name"].as_str() {
                let f = &p["functionCall"];
                let args = if f["args"].is_object() { f["args"].clone() } else { json!({}) };
                a.calls.push(Call { id: f["id"].as_str().map(str::to_string), name: name.to_string(), args });
            }
            parts.push(p.clone());
        }
        if let Some(why) = c["finishReason"].as_str().filter(|w| *w != "STOP") {
            a.cut = Some(why.to_string());
        }
    }
    if !heard {
        return Err(Refused::Other("the service sent no answer".into()));
    }
    a.content = json!({"role": "model", "parts": parts});
    Ok(a)
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    /// A server on this computer that answers each connection with the next of `answers`, and
    /// gives back what it was asked.
    fn server(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let run = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for a in answers {
                let (mut s, _) = l.accept().unwrap();
                let mut got = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let len: usize = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).unwrap().parse().unwrap();
                    if body.len() >= len || n == 0 {
                        break;
                    }
                }
                s.write_all(a.as_bytes()).unwrap();
                asked.push(String::from_utf8_lossy(&got).to_string());
            }
            asked
        });
        (at, run)
    }

    fn http(status: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    /// A round: the key goes in its header and never in the address, the tools as JSON schemas;
    /// the answer comes in pieces, its thoughts left out of what's said and its parts kept whole,
    /// signatures and all.
    #[test]
    fn a_round_with_a_tool() {
        let events = concat!(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hm\",\"thought\":true}]}}]}\r\n\r\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Let me \"}]}}]}\r\n\r\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"look.\"},{\"functionCall\":{\"id\":\"c1\",\"name\":\"list_accounts\"},\"thoughtSignature\":\"AB\"}]},\"finishReason\":\"STOP\"}]}\r\n\r\n",
        );
        let (at, run) = server(vec![http("200 OK", events)]);
        let tools = [json!({"name": "list_accounts", "description": "The accounts", "inputSchema": {"type": "object", "properties": {}}})];
        let asked = [json!({"role": "user", "parts": [{"text": "hi"}]})];
        let a = Gemini::new(" k-1 ", "").at(&at).ask("Be brief", &tools, &asked, &|| false).unwrap();
        assert_eq!((a.text.as_str(), a.cut.as_deref()), ("Let me look.", None));
        assert_eq!(a.calls, [Call { id: Some("c1".into()), name: "list_accounts".into(), args: json!({}) }]);
        assert_eq!(a.content["parts"].as_array().unwrap().len(), 4);
        assert_eq!(a.content["parts"][3]["thoughtSignature"], "AB");
        assert_eq!(
            a.calls[0].answered(&Err("no".into())),
            json!({"functionResponse": {"id": "c1", "name": "list_accounts", "response": {"error": "no"}}})
        );
        let got = run.join().unwrap().remove(0);
        let (head, body) = got.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1beta/models/gemini-flash-latest:streamGenerateContent?alt=sse "), "{head}");
        assert!(head.contains("x-goog-api-key: k-1\r\n"), "{head}");
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"], "object");
        assert_eq!((&body["store"], &body["systemInstruction"]["parts"][0]["text"]), (&json!(false), &json!("Be brief")));
    }

    /// A refused key, the limit, and anything else each say which; a busy server is asked again.
    #[test]
    fn refusals_say_why() {
        let invalid = r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT","details":[{"reason":"API_KEY_INVALID"}]}}"#;
        assert_eq!(refusal(400, invalid.as_bytes()), Refused::Key);
        assert_eq!(refusal(403, b"{}"), Refused::Key);
        assert_eq!(refusal(429, b"{}"), Refused::Limit);
        assert_eq!(refusal(404, br#"{"error":{"message":"no such\nmodel"}}"#), Refused::Other("no suchmodel".into()));
        assert_eq!(refusal(502, b"<html>"), Refused::Other("HTTP 502".into()));
        let fine = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n";
        let (at, run) = server(vec![http("503 Unavailable", "{}"), http("200 OK", fine)]);
        let a = Gemini::new("k", "gemini-x").at(&at).ask("", &[], &[], &|| false).unwrap();
        assert_eq!((a.text.as_str(), a.cut.as_deref()), ("ok", Some("MAX_TOKENS")));
        assert_eq!(run.join().unwrap().len(), 2);
    }

    /// Junk in the stream is never a panic, and a blocked question or an empty answer says so.
    #[test]
    fn junk_is_refused() {
        for junk in ["", "data: {", "data: []\ndata: 7\ndata: {\"candidates\":7}", "\u{0}\u{1}"] {
            assert!(matches!(read_answer(junk.as_bytes()), Err(Refused::Other(_))), "{junk:?}");
        }
        let odd = "data: {\"candidates\":[{\"content\":{\"parts\":[7,{\"functionCall\":{\"name\":\"x\",\"args\":[1]}},{\"text\":9}]}}]}";
        assert_eq!(read_answer(odd.as_bytes()).unwrap().calls, [Call { id: None, name: "x".into(), args: json!({}) }]);
        let blocked = "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}";
        assert!(matches!(read_answer(blocked.as_bytes()), Err(Refused::Other(e)) if e.contains("SAFETY")));
        assert!(matches!(Gemini::new("k", "../x?y").ask("", &[], &[], &|| false), Err(Refused::Other(_))));
    }
}
