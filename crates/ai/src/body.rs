//! The request shape and the reply parser. Both are pure: `json` builds the
//! body and `parse` reads one, so a recorded reply replays in a test with no
//! network.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};

use crate::{Error, MAX_BLOCKS, MAX_IMAGE_BYTES, MODEL};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    K1,
    K2,
    K4,
    K8,
}

impl Size {
    pub fn as_str(self) -> &'static str {
        match self {
            Size::K1 => "1K",
            Size::K2 => "2K",
            Size::K4 => "4K",
            Size::K8 => "8K",
        }
    }

    pub fn parse(s: &str) -> Option<Size> {
        match s.to_ascii_uppercase().as_str() {
            "1K" => Some(Size::K1),
            "2K" => Some(Size::K2),
            "4K" => Some(Size::K4),
            "8K" => Some(Size::K8),
            _ => None,
        }
    }
}

/// The two tasks that are not plain generation. Layer decomposition needs no
/// task: it is an instruction in the prompt and the provider answers with
/// several blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Upscale,
    SvgLayering,
}

impl Task {
    pub fn as_str(self) -> &'static str {
        match self {
            Task::Upscale => "upscale",
            Task::SvgLayering => "svg_layering",
        }
    }

    pub fn parse(s: &str) -> Option<Task> {
        match s {
            "upscale" => Some(Task::Upscale),
            "svg_layering" | "svg" => Some(Task::SvgLayering),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thinking {
    Low,
    Medium,
    High,
}

impl Thinking {
    pub fn as_str(self) -> &'static str {
        match self {
            Thinking::Low => "low",
            Thinking::Medium => "medium",
            Thinking::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Thinking> {
        match s {
            "low" => Some(Thinking::Low),
            "medium" => Some(Thinking::Medium),
            "high" => Some(Thinking::High),
            _ => None,
        }
    }
}

/// One image the request sends: the picture to edit, upscale or decompose, or
/// a binary mask (white = editable).
#[derive(Clone, Debug)]
pub struct Input {
    pub mime: String,
    pub data: Vec<u8>,
    pub mask: bool,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub prompt: String,
    pub images: Vec<Input>,
    pub size: Size,
    pub aspect: Option<String>,
    pub task: Option<Task>,
    pub thinking: Option<Thinking>,
}

impl Request {
    pub fn new(prompt: impl Into<String>) -> Request {
        Request { prompt: prompt.into(), images: Vec::new(), size: Size::K1, aspect: None, task: None, thinking: None }
    }

    /// What the provider would reject anyway, rejected here: an empty prompt,
    /// an unpriced size, an oversized upload, a mask with nothing to mask.
    pub fn check(&self) -> Result<(), Error> {
        if self.prompt.trim().is_empty() {
            return Err(Error::Refused("the prompt is empty".into()));
        }
        if self.size != Size::K1 {
            return Err(Error::Refused(format!("\"{}\" is not a priced size; only \"1K\" keeps to the budget", self.size.as_str())));
        }
        for i in &self.images {
            if i.data.is_empty() {
                return Err(Error::Refused("an input image is empty".into()));
            }
            if i.data.len() > MAX_IMAGE_BYTES {
                return Err(Error::TooLarge(format!("an input image is larger than {MAX_IMAGE_BYTES} bytes")));
            }
        }
        if self.images.iter().any(|i| i.mask) && !self.images.iter().any(|i| !i.mask) {
            return Err(Error::Refused("a mask needs the image it masks".into()));
        }
        if self.task == Some(Task::Upscale) && self.images.is_empty() {
            return Err(Error::Refused("upscaling needs an image".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub blocks: Vec<Block>,
}

/// The body the API takes. Field names are the provider's, verified against
/// the published documentation: `input` blocks, `generation_config`, and
/// `response_format` for the output shape.
pub fn json(req: &Request) -> Value {
    let mut input = Vec::with_capacity(1 + req.images.len());
    input.push(json!({"type": "text", "text": req.prompt}));
    for image in &req.images {
        let mut block = json!({
            "type": "image",
            "mime_type": image.mime,
            "data": B64.encode(&image.data),
        });
        if image.mask {
            block["reference_type"] = json!("mask");
        }
        input.push(block);
    }

    let mut body = json!({"model": MODEL, "input": input});
    match req.task {
        Some(task) => body["generation_config"] = json!({"image_config": {"task": task.as_str()}}),
        None => {
            if let Some(thinking) = req.thinking {
                body["generation_config"] = json!({"thinking_level": thinking.as_str()});
            }
        }
    }

    let mut format = json!({"type": "image", "mime_type": "image/png", "image_size": req.size.as_str()});
    if let Some(aspect) = &req.aspect {
        format["aspect_ratio"] = json!(aspect);
    }
    body["response_format"] = format;
    body
}

/// Reads every image block in `model_output` steps, in order. A decomposition
/// reply holds 3 to 6 of them; a refusal holds none.
pub fn parse(text: &str) -> Result<Vec<Block>, Error> {
    let value: Value = serde_json::from_str(text).map_err(|e| Error::BadResponse(format!("the reply is not JSON: {e}")))?;
    if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
        return Err(Error::Refused(message.to_string()));
    }
    let mut blocks = Vec::new();
    for step in value.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if step.get("type").and_then(Value::as_str) != Some("model_output") {
            continue;
        }
        for block in step.get("content").and_then(Value::as_array).into_iter().flatten() {
            if block.get("type").and_then(Value::as_str) != Some("image") {
                continue;
            }
            let Some(data) = block.get("data").and_then(Value::as_str) else { continue };
            if blocks.len() == MAX_BLOCKS {
                return Err(Error::TooLarge(format!("the reply holds more than {MAX_BLOCKS} images")));
            }
            let data = B64.decode(data).map_err(|e| Error::BadResponse(format!("an image is not base64: {e}")))?;
            let mime = block.get("mime_type").and_then(Value::as_str).unwrap_or("image/png").to_string();
            blocks.push(Block { mime, data });
        }
    }
    if blocks.is_empty() {
        return Err(Error::BadResponse("the reply holds no image".into()));
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = r#"{"steps":[
        {"type":"model_output","content":[
            {"type":"text","text":"here"},
            {"type":"image","mime_type":"image/png","data":"aGVsbG8="}]},
        {"type":"model_output","content":[
            {"type":"image","mime_type":"image/svg+xml","data":"PHN2Zy8+"}]}]}"#;

    #[test]
    fn every_image_block_is_kept_in_order_with_its_mime() {
        let blocks = parse(REPLY).expect("the reply parses");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].mime, "image/png");
        assert_eq!(blocks[0].data, b"hello");
        assert_eq!(blocks[1].mime, "image/svg+xml");
        assert_eq!(blocks[1].data, b"<svg/>");
    }

    #[test]
    fn a_reply_without_images_is_an_error_not_an_empty_success() {
        let text = r#"{"steps":[{"type":"model_output","content":[{"type":"text","text":"no"}]}]}"#;
        assert!(matches!(parse(text), Err(Error::BadResponse(_))));
        assert!(matches!(parse("not json"), Err(Error::BadResponse(_))));
    }

    #[test]
    fn a_provider_refusal_keeps_its_message() {
        let text = r#"{"error":{"code":400,"message":"API key not valid"}}"#;
        match parse(text) {
            Err(Error::Refused(m)) => assert!(m.contains("API key not valid")),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_body_carries_the_model_size_and_prompt() {
        let mut req = Request::new("a red fox");
        req.size = Size::K1;
        req.images.push(Input { mime: "image/png".into(), data: b"hello".to_vec(), mask: true });
        req.images.push(Input { mime: "image/png".into(), data: b"photo".to_vec(), mask: false });
        let body = json(&req);
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["response_format"]["image_size"], "1K");
        assert_eq!(body["input"].as_array().map(Vec::len), Some(3));
        assert_eq!(body["input"][1]["reference_type"], "mask");
        assert_eq!(body["input"][1]["data"], "aGVsbG8=");
        assert!(body.get("generation_config").is_none());
    }

    #[test]
    fn tasks_replace_thinking_and_carry_no_prompt() {
        let mut req = Request::new("upscale");
        req.task = Some(Task::Upscale);
        req.thinking = Some(Thinking::High);
        req.images.push(Input { mime: "image/png".into(), data: b"x".to_vec(), mask: false });
        let body = json(&req);
        assert_eq!(body["generation_config"]["image_config"]["task"], "upscale");
        assert!(body["generation_config"].get("thinking_level").is_none());
    }

    #[test]
    fn unpriced_sizes_and_oversized_uploads_never_leave_the_app() {
        let mut req = Request::new("x");
        req.size = Size::K4;
        assert!(matches!(req.check(), Err(Error::Refused(_))));
        req.size = Size::K1;
        assert!(req.check().is_ok());
        req.images.push(Input { mime: "image/png".into(), data: vec![0; MAX_IMAGE_BYTES + 1], mask: false });
        assert!(matches!(req.check(), Err(Error::TooLarge(_))));
    }
}