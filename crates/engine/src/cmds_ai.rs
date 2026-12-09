//! Image generation: `ai.generate` asks the provider for one picture (or a set
//! of layers) and writes what comes back. The command spends money, so it
//! refuses unless the operator has switched live calls on, set a key, and
//! passed `confirm`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::params::{opt_bool, opt_f32, opt_str, opt_u32, opt_u64, str_req};
use crate::{CommandSpec, EngineError, Result, Session};

const MAX_PROMPT: usize = 64 * 1024;
/// One imported drawing: a stage-sized SVG or a 1K PNG is far below this.
const MAX_FILE_BYTES: u64 = 64 << 20;

const PARAMS: &str = "{prompt, out (where the reply is written: one file, or out_0.png … out_N.png beside it when the reply holds several images), size? (\"1K\": the only priced size), aspect? (\"1:1\", \"16:9\", \"3:4\", …), thinking? (low, medium, high), layers? (true: ask for separate full-canvas layers, background first), task? (\"upscale\" or \"svg_layering\"; omit for plain generation), image? (a local picture to edit, upscale or split into layers), mask? (a local binary PNG mask, white where the edit may go), confirm? (true: a call spends money)}";

const ADD_PARAMS: &str = "{name? (what the new layers are called; default \"Generated\"), png? (a local PNG placed as one bitmap layer), pngs? (several PNGs placed as layers in z-order, first at the back; one undo step), svg? (a local SVG placed as layers, masks kept), x?, y? (top-left corner; default: centred on the stage), frame? (the first frame; default: the playhead)}";

/// Asking for the artwork as separate layers takes words in the prompt: the
/// reply's blocks are the layers, background first.
const LAYERS_HINT: &str = "Return the artwork as separate full-canvas layers, one image per layer, the opaque background first and the front-most layer last.";

/// Most commands one plan may hold: a runaway answer cannot edit for minutes.
pub const MAX_PLAN_STEPS: usize = 200;
/// A plan's conservative price for the budget check: a few thousand tokens in and out. The
/// ledger records the reply's real usage instead.
pub const PLAN_ESTIMATE_USD: f64 = 0.02;

/// What a plan may do: animate what is there. No files, no other app state, no money.
const MOTION_COMMANDS: &[(&str, &str)] = &[
    ("timeline.goto", "{frame}"),
    ("timeline.insert_keyframe", "{layer?, frame?}"),
    ("timeline.clear_keyframe", "{layer?, frame?}"),
    ("timeline.create_motion_tween", "{layer?, frame?, kind?: graphic|movie_clip|button}"),
    ("timeline.create_tween", "{layer?, frame?}"),
    ("timeline.set_easing", "{easing: Linear|QuadIn|CubicOut|SineInOut|BackOut|ElasticInOut|BounceOut, or {classic: -100..100}, or {bezier: [x1, y1, x2, y2]}; group?: all|position|rotation|scale|color|filters; layer?, frame?}"),
    ("motion.set_key", "{property: x|y|scale_x|scale_y|rotation|skew|alpha|brightness|tint, value: a number (px, %, degrees, or 0..1 for alpha), frame?, layer?}"),
    ("motion.set_ease", "{easing (as timeline.set_easing), property?, frame?, layer?}"),
    ("element.set_transform", "{x?, y? (stage px), sx?, sy? (%), rotation? (degrees)}"),
    ("element.set_alpha", "{alpha: 0..1}"),
    ("element.select", "{ids: [element ids], add?: bool}"),
    ("layer.select", "{layer? (id) | index?}"),
];

const PLAN_PARAMS: &str = "{prompt, frames? (how many frames the plan covers; default 24), frame? (where it starts; default the playhead), layer? (the layer it animates; default the active one), thinking? (low, medium, high), confirm? (true: a call spends money)} → {steps, commands, usage, usd, spent_usd, budget_usd, over_budget}: commands, not a script";

const ANIMATE_PARAMS: &str = "{steps: [{command, params}, …] (as ai.plan returns; only the motion commands), frame? (where the playhead is left; default where it was)} one undo step; a failing step undoes the whole plan";

fn plan_specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "ai.motion",
        label: "Animate with a Prompt…",
        menu: "File",
        shortcut: None,
        params: "{} reads what planning may do now: whether live calls are on, whether a key is set, the budget, what is spent and a plan's worst-case price",
        mutates: false,
        run: motion_status,
    }, CommandSpec {
        id: "ai.plan",
        label: "Plan Motion",
        menu: "",
        shortcut: None,
        params: PLAN_PARAMS,
        mutates: false,
        run: plan,
    }, CommandSpec {
        id: "ai.animate",
        label: "Apply Motion Plan",
        menu: "",
        shortcut: None,
        params: ANIMATE_PARAMS,
        mutates: true,
        run: animate,
    }]
}

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "ai.panel",
        label: "Generate Layers…",
        menu: "File",
        shortcut: None,
        params: "{} reads what Generate Layers can do now: whether live calls are on, whether a key is set, the budget and what is spent",
        mutates: false,
        run: status,
    }, CommandSpec {
        id: "ai.generate",
        label: "Generate Image…",
        menu: "",
        shortcut: None,
        params: PARAMS,
        mutates: false,
        run: generate,
    }, CommandSpec {
        id: "ai.add_layers",
        label: "Place Generated Layers…",
        menu: "",
        shortcut: None,
        params: ADD_PARAMS,
        mutates: true,
        run: add_layers,
    }]
    .into_iter()
    .chain(plan_specs())
    .collect()
}

/// Live calls need an explicit switch as well as `confirm`: the hostile-params
/// sweep runs every command, and a test must never spend money.
fn live() -> bool {
    std::env::var("KOSMOS_AI_LIVE").is_ok_and(|v| v.trim() == "1")
}

/// What the Generate Layers window asks once, when it opens: no call, no key.
fn status(_s: &mut Session, _p: &Value) -> Result<Value> {
    Ok(json!({
        "live": live(),
        "key": anicraft_ai::Client::from_env().is_some(),
        "web": crate::vfs::in_memory(),
        "budget_usd": anicraft_ai::Ledger::budget(),
        "spent_usd": anicraft_ai::Ledger::from_env().total_usd(),
        "usd_per_image": anicraft_ai::USD_PER_IMAGE,
        "max_images": anicraft_ai::MAX_BLOCKS,
    }))
}

fn generate(_s: &mut Session, p: &Value) -> Result<Value> {
    if crate::vfs::in_memory() {
        return Err(EngineError::State("generating an image needs the desktop app; a browser can't reach the provider".into()));
    }
    let prompt = str_req(p, "prompt")?;
    if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT {
        return Err(EngineError::Param(format!("param 'prompt' must be 1 to {MAX_PROMPT} bytes")));
    }
    if !live() {
        return Err(EngineError::State("live generation is off: set KOSMOS_AI_LIVE=1 to allow a call that spends money".into()));
    }
    let client = anicraft_ai::Client::from_env()
        .ok_or_else(|| EngineError::State("no key: set KOSMOS_AI_KEY".into()))?;

    let estimate = anicraft_ai::USD_PER_IMAGE;
    let ledger = anicraft_ai::Ledger::from_env();
    let cap = anicraft_ai::Ledger::budget();
    let spent = ledger.total_usd();
    // The reply may hold several images (a decomposition), so the cap is
    // checked again after the call and the overspend is reported, not hidden.
    if spent + estimate > cap {
        return Err(EngineError::State(format!(
            "the {cap:.2} USD budget is used up: {spent:.2} USD in the last 30 days"
        )));
    }
    if !crate::confirm::confirmed(p) {
        return Err(EngineError::NeedsConfirmation(format!(
            "an image costs about {estimate:.2} USD; {spent:.2} of the {cap:.2} USD budget is spent. Pass \"confirm\": true to go ahead."
        )));
    }

    let mut req = anicraft_ai::Request::new(prompt);
    if let Some(size) = opt_str(p, "size")? {
        req.size = anicraft_ai::Size::parse(size).ok_or_else(|| EngineError::Param("param 'size' must be \"1K\"".into()))?;
    }
    if let Some(task) = opt_str(p, "task")? {
        req.task = Some(
            anicraft_ai::Task::parse(task)
                .ok_or_else(|| EngineError::Param("param 'task' must be \"upscale\" or \"svg_layering\"".into()))?,
        );
    }
    if let Some(thinking) = opt_str(p, "thinking")? {
        req.thinking = Some(
            anicraft_ai::Thinking::parse(thinking)
                .ok_or_else(|| EngineError::Param("param 'thinking' must be low, medium or high".into()))?,
        );
    }
    if let Some(aspect) = opt_str(p, "aspect")? {
        req.aspect = Some(aspect.to_string());
    }
    if opt_bool(p, "layers")?.unwrap_or(false) {
        // The prompt is the artist's; the request for layers is ours, in one sentence the
        // provider documents as an instruction rather than a field.
        req.prompt = format!("{}\n\n{LAYERS_HINT}", req.prompt);
    }
    for (key, mask) in [("image", false), ("mask", true)] {
        if let Some(file) = opt_str(p, key)? {
            let data = crate::vfs::read_bounded(Path::new(file), anicraft_ai::MAX_IMAGE_BYTES as u64)?;
            req.images.push(anicraft_ai::Input { mime: sniff(&data).to_string(), data, mask });
        }
    }

    let reply = client.send(&req).map_err(|e| EngineError::State(e.to_string()))?;
    let out = PathBuf::from(str_req(p, "out")?);
    let written = write(&out, &reply.blocks)?;
    let usd = reply.blocks.len() as f64 * anicraft_ai::USD_PER_IMAGE;
    let total = ledger.record(usd);
    let (spent_usd, ledger_written) = match &total {
        Ok(total) => (*total, true),
        Err(_) => (spent + usd, false),
    };
    Ok(json!({
        "written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "images": reply.blocks.len(),
        "usd": usd,
        "spent_usd": spent_usd,
        "budget_usd": cap,
        "ledger_written": ledger_written,
        "over_budget": spent_usd > cap,
    }))
}

/// One block fills `out`; several become `out_0.png` … beside it, so a
/// decomposition writes its layers in one call and in z-order.
fn write(out: &Path, blocks: &[anicraft_ai::Block]) -> Result<Vec<PathBuf>> {
    let mut written = Vec::with_capacity(blocks.len());
    for (i, block) in blocks.iter().enumerate() {
        let path = if blocks.len() == 1 { out.to_path_buf() } else { numbered(out, i, &block.mime) };
        crate::vfs::write(&path, &block.data)?;
        written.push(path);
    }
    Ok(written)
}

fn numbered(out: &Path, i: usize, mime: &str) -> PathBuf {
    let ext = match mime {
        "image/svg+xml" => "svg",
        "image/jpeg" => "jpg",
        _ => "png",
    };
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "layer".into());
    out.parent().unwrap_or_else(|| Path::new("")).join(format!("{stem}_{i}.{ext}"))
}

fn sniff(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<svg") {
        "image/svg+xml"
    } else {
        "image/png"
    }
}
/// Plain generation returns a file; this puts one back into the document, so the
/// two steps compose headless (`ai.generate` then `ai.add_layers`) and a single
/// undo step covers only the insert.
fn add_layers(s: &mut Session, p: &Value) -> Result<Value> {
    let name = opt_str(p, "name")?.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Generated").to_string();
    let frame = opt_u32(p, "frame")?.unwrap_or(s.frame);
    let png = opt_str(p, "png")?;
    let pngs = opt_paths(p, "pngs")?;
    let svg = opt_str(p, "svg")?;
    let (width, height, layers) = match (png, svg, pngs) {
        (Some(file), None, None) => {
            let file = Path::new(file);
            let bytes = crate::vfs::read_bounded(file, MAX_FILE_BYTES)?;
            let drawing = crate::cmds_file::import_image(s, file, bytes)?;
            let layers = drawing.layers.into_iter().map(|l| crate::cmds_file::StageLayer { name: None, visible: true, mask: l.mask, elements: l.elements }).collect();
            (drawing.width, drawing.height, layers)
        }
        (None, Some(file), None) => {
            let bytes = crate::vfs::read_bounded(Path::new(file), MAX_FILE_BYTES)?;
            let drawing = anicraft_svg::import(&bytes).map_err(|e| EngineError::Format(format!("{file}: {e}")))?;
            let layers = drawing.layers.into_iter().map(|l| crate::cmds_file::StageLayer { name: None, visible: true, mask: l.mask, elements: l.elements }).collect();
            (drawing.width, drawing.height, layers)
        }
        (None, None, Some(files)) if !files.is_empty() => {
            // A decomposition: one bitmap per block, in the reply's order (background first),
            // all placed together as one undo step.
            let mut layers = Vec::with_capacity(files.len());
            let mut size = None;
            let mut read = 0u64;
            for (i, file) in files.iter().enumerate() {
                let path = Path::new(file);
                let bytes = crate::vfs::read_bounded(path, MAX_FILE_BYTES)?;
                read = read.saturating_add(bytes.len() as u64);
                if read > MAX_FILE_BYTES {
                    return Err(EngineError::State(format!("the images add up to more than {MAX_FILE_BYTES} bytes")));
                }
                let one = crate::cmds_file::import_image(s, path, bytes)?;
                size.get_or_insert((one.width, one.height));
                if let Some(l) = one.layers.into_iter().next() {
                    let name = if i == 0 { "Background".to_string() } else { format!("Layer {}", i + 1) };
                    layers.push(crate::cmds_file::StageLayer { name: Some(name), visible: true, mask: None, elements: l.elements });
                }
            }
            let (width, height) = size.unwrap_or((0.0, 0.0));
            (width, height, layers)
        }
        _ => return Err(EngineError::Param("pass exactly one of 'png', 'pngs' or 'svg'".into())),
    };
    if layers.iter().all(|l| l.elements.is_empty()) {
        return Err(EngineError::State("the drawing has no shapes to place".into()));
    }
    let stage = s.doc.stage;
    let x = opt_f32(p, "x")?.unwrap_or((stage.width as f32 - width) * 0.5);
    let y = opt_f32(p, "y")?.unwrap_or((stage.height as f32 - height) * 0.5);
    if !(x.is_finite() && y.is_finite()) {
        return Err(EngineError::Param("'x' and 'y' must be numbers".into()));
    }
    let (at, parent) = insertion_point(s);
    let (layer, ids, made, folder) = crate::cmds_file::insert_svg_layers(
        s,
        layers,
        anicraft_geom::Affine::translate(x, y),
        frame,
        &name,
        at,
        parent,
    )?;
    s.select_only(ids.iter().copied());
    Ok(json!({
        "layer": layer.0,
        "folder": folder,
        "layers": made,
        "elements": ids.len(),
        "width": width,
        "height": height,
    }))
}

/// File names in a list. Bounded by the reply cap: no call writes more than that.
fn opt_paths(p: &Value, key: &str) -> Result<Option<Vec<String>>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) if a.len() <= anicraft_ai::MAX_BLOCKS => a
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(|| EngineError::Param(format!("param '{key}' must be a list of file names"))))
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(Value::Array(_)) => Err(EngineError::Param(format!("param '{key}' must hold at most {} files", anicraft_ai::MAX_BLOCKS))),
        Some(_) => Err(EngineError::Param(format!("param '{key}' must be a list of file names"))),
    }
}

/// Above the active layer and beside it; above its whole mask group when it is
/// masked, so new artwork never lands under a mask that would hide it.
fn insertion_point(s: &Session) -> (usize, Option<anicraft_doc::LayerId>) {
    let at = s.active_layer_index().unwrap_or(0);
    let tl = s.timeline();
    let parent = tl.layers.get(at).and_then(|l| l.parent);
    match parent.and_then(|pid| tl.layer(pid)).filter(|m| m.kind == anicraft_doc::LayerKind::Mask) {
        Some(mask) => (tl.layers.iter().position(|l| l.id == mask.id).unwrap_or(at), mask.parent),
        None => (at, parent),
    }
}

/// What Animate with a Prompt asks once, when it opens: no call, no key.
fn motion_status(s: &mut Session, p: &Value) -> Result<Value> {
    let mut v = status(s, p)?;
    v["plan_estimate_usd"] = json!(PLAN_ESTIMATE_USD);
    v["max_plan_steps"] = json!(MAX_PLAN_STEPS);
    Ok(v)
}

/// Ask for a motion plan: a list of registry commands, never free-form script.
fn plan(s: &mut Session, p: &Value) -> Result<Value> {
    if crate::vfs::in_memory() {
        return Err(EngineError::State("planning motion needs the desktop app; a browser can't reach the provider".into()));
    }
    let prompt = str_req(p, "prompt")?;
    if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT {
        return Err(EngineError::Param(format!("param 'prompt' must be 1 to {MAX_PROMPT} bytes")));
    }
    if !live() {
        return Err(EngineError::State("live generation is off: set KOSMOS_AI_LIVE=1 to allow a call that spends money".into()));
    }
    let client = anicraft_ai::Client::from_env().ok_or_else(|| EngineError::State("no key: set KOSMOS_AI_KEY".into()))?;
    let ledger = anicraft_ai::Ledger::from_env();
    let cap = anicraft_ai::Ledger::budget();
    let spent = ledger.total_usd();
    if spent + PLAN_ESTIMATE_USD > cap {
        return Err(EngineError::State(format!("the {cap:.2} USD budget is used up: {spent:.2} USD in the last 30 days")));
    }
    if !crate::confirm::confirmed(p) {
        return Err(EngineError::NeedsConfirmation(format!(
            "a plan costs about {PLAN_ESTIMATE_USD:.2} USD at most; {spent:.2} of the {cap:.2} USD budget is spent. Pass \"confirm\": true to go ahead."
        )));
    }

    let frames = opt_u32(p, "frames")?.unwrap_or(24).clamp(1, 10_000);
    let frame = opt_u32(p, "frame")?.unwrap_or(s.frame);
    let layer = opt_u64(p, "layer")?.unwrap_or(s.layer.0);
    if s.timeline().layer(anicraft_doc::LayerId(layer)).is_none() {
        return Err(EngineError::Param(format!("no layer with id {layer}")));
    }
    let prompt = motion_prompt(s, prompt, frames, frame, layer);
    let schema = plan_schema();
    let mut req = anicraft_ai::plan::Request { prompt: &prompt, schema: &schema, thinking: None };
    if let Some(thinking) = opt_str(p, "thinking")? {
        req.thinking = Some(anicraft_ai::Thinking::parse(thinking).ok_or_else(|| EngineError::Param("param 'thinking' must be low, medium or high".into()))?);
    }
    let reply = client.send_plan(&req).map_err(|e| EngineError::State(e.to_string()))?;
    let steps = match serde_json::from_str::<Value>(reply.text.trim()) {
        Ok(v) => v,
        Err(e) => return Err(EngineError::Format(format!("the plan is not JSON: {e}"))),
    };
    let list = steps.get("steps").and_then(Value::as_array).ok_or_else(|| EngineError::Format("the plan has no 'steps' list".into()))?;
    let steps = validate_steps(list)?;
    let commands: Vec<&str> = steps.iter().filter_map(|s| s["command"].as_str()).collect();
    let usd = reply.usage.usd();
    let total = ledger.record(usd);
    let (spent_usd, ledger_written) = match &total {
        Ok(total) => (*total, true),
        Err(_) => (spent + usd, false),
    };
    Ok(json!({
        "steps": steps,
        "commands": commands,
        "frames": frames,
        "frame": frame,
        "layer": layer,
        "usage": {"input_tokens": reply.usage.input_tokens, "output_tokens": reply.usage.output_tokens},
        "usd": usd,
        "spent_usd": spent_usd,
        "budget_usd": cap,
        "ledger_written": ledger_written,
        "over_budget": spent_usd > cap,
    }))
}

/// The instruction and the scene the plan is for. Everything the model needs is here; the
/// command list is the same allowlist `ai.animate` enforces.
fn motion_prompt(s: &Session, request: &str, frames: u32, frame: u32, layer: u64) -> String {
    use std::fmt::Write as _;
    let stage = &s.doc.stage;
    let mut out = String::with_capacity(8 * 1024);
    let _ = writeln!(
        out,
        "You plan motion for a 2D animation. Answer with JSON only, no prose and no code fence: \
         {{\"steps\":[{{\"command\":\"...\",\"params\":{{...}}}}, ...]}}. At most {MAX_PLAN_STEPS} steps. \
         Frames are 0-based. Animate the layer named below unless a step names another. \
         Create the tween before its property keys. Use only these commands and exactly these params:"
    );
    for (id, params) in MOTION_COMMANDS {
        let _ = writeln!(out, "- {id} {params}");
    }
    let selected: Vec<u64> = s.selection.id_list().into_iter().take(24).collect();
    let _ = write!(
        out,
        "\nThe stage is {}x{} at {} fps with {} frames. The playhead is frame {frame}. The layer to animate is id {layer} \"{}\". \
         The plan covers the next {frames} frames, from {frame} to {}. Selected element ids: {selected:?}.\nLayers (id, name, kind): ",
        stage.width,
        stage.height,
        stage.fps,
        s.frame_count(),
        s.timeline().layer(anicraft_doc::LayerId(layer)).map_or("", |l| l.name.as_str()),
        frame.saturating_add(frames).saturating_sub(1),
    );
    for l in s.timeline().layers.iter().take(80) {
        let _ = write!(out, "{} \"{}\" {}; ", l.id.0, l.name, format!("{:?}", l.kind).to_lowercase());
    }
    let _ = write!(out, "\nThe artist asks: {request}");
    out
}

/// The JSON Schema the answer must follow. `ai.animate` checks the same list again.
fn plan_schema() -> Value {
    let ids: Vec<&str> = MOTION_COMMANDS.iter().map(|(id, _)| *id).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["steps"],
        "properties": {
            "steps": {
                "type": "array",
                "maxItems": MAX_PLAN_STEPS,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["command"],
                    "properties": {
                        "command": {"type": "string", "enum": ids},
                        "params": {"type": "object"},
                    },
                },
            },
        },
    })
}

/// The plan's steps as `{command, params}`, refusing anything the motion vocabulary doesn't
/// hold. Used on a reply and again on steps handed to `ai.animate`, so neither path drifts.
fn validate_steps(steps: &[Value]) -> Result<Vec<Value>> {
    if steps.is_empty() {
        return Err(EngineError::State("the plan holds no steps".into()));
    }
    if steps.len() > MAX_PLAN_STEPS {
        return Err(EngineError::State(format!("the plan holds more than {MAX_PLAN_STEPS} steps")));
    }
    let mut out = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let command = step.get("command").and_then(Value::as_str).ok_or_else(|| EngineError::State(format!("step {} has no command name", i + 1)))?;
        if !MOTION_COMMANDS.iter().any(|(id, _)| *id == command) {
            return Err(EngineError::State(format!("step {} uses '{command}', which a motion plan can't run", i + 1)));
        }
        let params = match step.get("params") {
            None | Some(Value::Null) => json!({}),
            Some(v) if v.is_object() => v.clone(),
            Some(_) => return Err(EngineError::State(format!("step {} '{command}': params must be an object", i + 1))),
        };
        out.push(json!({"command": command, "params": params}));
    }
    Ok(out)
}

/// Apply a plan as one undo step. The outer command snapshots the document, so a step that
/// fails after others succeeded leaves nothing behind.
fn animate(s: &mut Session, p: &Value) -> Result<Value> {
    let steps = p.get("steps").and_then(Value::as_array).ok_or_else(|| EngineError::Param("param 'steps' must be a list of commands".into()))?;
    let steps = validate_steps(steps)?;
    let start = opt_u32(p, "frame")?.unwrap_or(s.frame);
    let mut commands = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let command = step["command"].as_str().unwrap_or_default();
        let params = step.get("params").cloned().unwrap_or_else(|| json!({}));
        s.execute_nested(command, &params).map_err(|e| EngineError::State(format!("step {} '{command}': {e}", i + 1)))?;
        commands.push(command.to_string());
    }
    // A plan may steer with timeline.goto; the artist's playhead is where they left it.
    s.set_frame(start);
    Ok(json!({"commands": commands, "applied": commands.len(), "frame": start}))
}
