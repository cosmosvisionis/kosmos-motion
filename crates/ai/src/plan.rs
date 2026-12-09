//! The text half of the client: one prompt, one JSON answer constrained by a schema. Used for
//! motion plans, where the reply is a list of commands rather than a picture. The body and the
//! parser are pure, so a recorded answer replays in a test with no network.

use serde_json::{Value, json};

use crate::{Error, Thinking};

/// The text model. Like the image model, its id is its contract: no alias, no "latest".
pub const MODEL: &str = "gemini-3.8-flash";
/// List price per token, in US dollars (through 2026-12-31). The free tier charges nothing;
/// the ledger records what this computes either way, so a paid project's cap is honest.
pub const USD_PER_INPUT_TOKEN: f64 = 0.75 / 1_000_000.0;
pub const USD_PER_OUTPUT_TOKEN: f64 = 3.75 / 1_000_000.0;
/// One plan: a hostile or runaway reply cannot fill memory.
pub const MAX_PLAN_BYTES: usize = 128 * 1024;

pub struct Request<'a> {
    pub prompt: &'a str,
    /// The JSON Schema the answer must follow (`response_format.schema`).
    pub schema: &'a Value,
    pub thinking: Option<Thinking>,
}

/// The body the Interactions API takes for one structured text answer.
pub fn json(req: &Request) -> Value {
    let mut body = json!({
        "model": MODEL,
        "input": [{"type": "text", "text": req.prompt}],
        "response_format": {
            "type": "text",
            "mime_type": "application/json",
            "schema": req.schema,
        },
    });
    if let Some(thinking) = req.thinking {
        body["generation_config"] = json!({"thinking_level": thinking.as_str()});
    }
    body
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    pub fn usd(self) -> f64 {
        self.input_tokens as f64 * USD_PER_INPUT_TOKEN + self.output_tokens as f64 * USD_PER_OUTPUT_TOKEN
    }
}

pub struct Reply {
    pub text: String,
    pub usage: Usage,
}

/// The answer text and what it cost. Thoughts and other steps are not the answer.
pub fn parse(body: &str) -> Result<Reply, Error> {
    let value: Value = serde_json::from_str(body).map_err(|e| Error::BadResponse(format!("the reply is not JSON: {e}")))?;
    if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
        return Err(Error::Refused(message.to_string()));
    }
    let mut text = String::new();
    for step in value.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if step.get("type").and_then(Value::as_str) != Some("model_output") {
            continue;
        }
        for block in step.get("content").and_then(Value::as_array).into_iter().flatten() {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(chunk) = block.get("text").and_then(Value::as_str)
            {
                text.push_str(chunk);
            }
        }
    }
    if text.trim().is_empty() {
        return Err(Error::BadResponse("the reply holds no text".into()));
    }
    if text.len() > MAX_PLAN_BYTES {
        return Err(Error::TooLarge(format!("the answer is larger than {MAX_PLAN_BYTES} bytes")));
    }
    let tokens = |key: &str| value.pointer(&format!("/usage/{key}")).and_then(Value::as_u64).unwrap_or(0);
    Ok(Reply { text, usage: Usage { input_tokens: tokens("total_input_tokens"), output_tokens: tokens("total_output_tokens") } })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"usage":{"total_input_tokens":1200,"total_output_tokens":300},"steps":[
        {"type":"thought","summary":[{"type":"text","text":"not the answer"}]},
        {"type":"model_output","content":[{"type":"text","text":"{\"steps\":[{\"command\":\"timeline.goto\"}]}"}]}]}"#;

    #[test]
    fn the_answer_is_the_model_output_text_and_the_usage_is_read() {
        let r = parse(ANSWER).expect("the reply parses");
        assert_eq!(r.text, r#"{"steps":[{"command":"timeline.goto"}]}"#);
        assert_eq!(r.usage, Usage { input_tokens: 1200, output_tokens: 300 });
        assert!((r.usage.usd() - (1200.0 * USD_PER_INPUT_TOKEN + 300.0 * USD_PER_OUTPUT_TOKEN)).abs() < 1e-12);
    }

    #[test]
    fn a_reply_without_text_or_with_a_refusal_is_an_error() {
        assert!(matches!(parse(r#"{"steps":[]}"#), Err(Error::BadResponse(_))));
        assert!(matches!(parse(r#"{"error":{"message":"bad key"}}"#), Err(Error::Refused(_))));
        assert!(matches!(parse("not json"), Err(Error::BadResponse(_))));
    }

    #[test]
    fn the_body_asks_for_json_text_with_the_schema() {
        let schema = json!({"type": "object"});
        let body = json(&Request { prompt: "wave", schema: &schema, thinking: Some(Thinking::Low) });
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["response_format"]["type"], "text");
        assert_eq!(body["response_format"]["mime_type"], "application/json");
        assert_eq!(body["response_format"]["schema"], schema);
        assert_eq!(body["generation_config"]["thinking_level"], "low");
        assert!(body["response_format"].get("image_size").is_none());
    }
}
