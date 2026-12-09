//! File › Generate Layers (Ctrl+Alt+G): a prompt, a picture, or a masked edit turned into
//! artwork and placed on the timeline as one undo step.
//!
//! The call runs on a worker thread, because a layered reply can take minutes. The window does
//! no engine work of its own: `ai.generate` writes the reply, `ai.add_layers` puts it in the
//! document, so the CLI, MCP and this window take the same two steps. Nothing is committed
//! until Place at playhead, and then one undo step covers the whole insert.

use crate::a11y::Named;
use crate::app::App;
use crate::theme::{FORM_LABEL_DIALOG, T, TARGET, Type, form_note, form_row, text};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

/// What the panel may do now: read once when it opens, and again after a call.
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub live: bool,
    pub key: bool,
    pub web: bool,
    pub budget_usd: f64,
    pub spent_usd: f64,
    pub usd_per_image: f64,
    pub max_images: u64,
    /// A motion plan's worst-case price; 0 where the status doesn't report one.
    pub plan_estimate_usd: f64,
}

impl Status {
    pub(crate) fn from(v: &Value) -> Status {
        Status {
            live: v["live"].as_bool().unwrap_or(false),
            key: v["key"].as_bool().unwrap_or(false),
            web: v["web"].as_bool().unwrap_or(false),
            budget_usd: v["budget_usd"].as_f64().unwrap_or(0.0),
            spent_usd: v["spent_usd"].as_f64().unwrap_or(0.0),
            usd_per_image: v["usd_per_image"].as_f64().unwrap_or(0.0),
            max_images: v["max_images"].as_u64().unwrap_or(1),
            plan_estimate_usd: v["plan_estimate_usd"].as_f64().unwrap_or(0.0),
        }
    }
}

/// How a prompt is turned into artwork.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// One picture, as a bitmap layer.
    Picture,
    /// The artwork as separate full-canvas layers.
    Layers,
    /// A picture split into layers.
    PhotoLayers,
    /// A picture made larger.
    Upscale,
    /// An edit that may only touch the mask's white area.
    Mask,
}

impl Mode {
    pub const ALL: [Mode; 5] = [Mode::Picture, Mode::Layers, Mode::PhotoLayers, Mode::Upscale, Mode::Mask];

    /// English (a key): translate where it is shown.
    fn label(self) -> &'static str {
        match self {
            Mode::Picture => tr_noop!("One picture"),
            Mode::Layers => tr_noop!("Separate layers"),
            Mode::PhotoLayers => tr_noop!("Layers from a photo"),
            Mode::Upscale => tr_noop!("Upscale a photo"),
            Mode::Mask => tr_noop!("Edit inside a mask"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Mode::Picture => tr_noop!("One image, placed as a bitmap layer."),
            Mode::Layers => tr_noop!("The artwork comes back as 3 to 6 layers, background first."),
            Mode::PhotoLayers => tr_noop!("A photo is split into layers the provider tells apart: subject, background, details."),
            Mode::Upscale => tr_noop!("The chosen picture is made larger, keeping its detail."),
            Mode::Mask => tr_noop!("The edit only changes what the mask's white area covers."),
        }
    }

    fn needs_picture(self) -> bool {
        matches!(self, Mode::PhotoLayers | Mode::Upscale | Mode::Mask)
    }

    fn needs_mask(self) -> bool {
        self == Mode::Mask
    }

    fn layers(self) -> bool {
        matches!(self, Mode::Layers | Mode::PhotoLayers)
    }

    fn task(self) -> Option<&'static str> {
        (self == Mode::Upscale).then_some("upscale")
    }
}

/// The shape of the reply: a square reads best for a single prop, the others for a scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Aspect {
    Square,
    Wide,
    Portrait,
    Tall,
}

impl Aspect {
    const ALL: [Aspect; 4] = [Aspect::Square, Aspect::Wide, Aspect::Portrait, Aspect::Tall];

    fn value(self) -> &'static str {
        match self {
            Aspect::Square => "1:1",
            Aspect::Wide => "16:9",
            Aspect::Portrait => "3:4",
            Aspect::Tall => "9:16",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Aspect::Square => tr_noop!("Square 1:1"),
            Aspect::Wide => tr_noop!("Wide 16:9"),
            Aspect::Portrait => tr_noop!("Portrait 3:4"),
            Aspect::Tall => tr_noop!("Tall 9:16"),
        }
    }
}

/// What a finished call returned: the files it wrote and what it cost.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub files: Vec<String>,
    pub images: usize,
    pub usd: f64,
}

/// The panel's view state. Uncommitted output lives here, never in the document.
pub struct AiState {
    pub open: bool,
    pub prompt: String,
    pub mode: Mode,
    aspect: Aspect,
    pub name: String,
    pub picture: String,
    pub mask: String,
    pub result: Option<Outcome>,
    pub error: Option<String>,
    pub status: Option<Status>,
    job: Option<Job>,
    preview: Option<(String, egui::TextureHandle)>,
    /// Choose… was clicked; the dialog is shown at the end of the frame.
    browse: Option<Browse>,
    answer: Option<mpsc::Receiver<Option<PathBuf>>>,
    answer_for: Option<Browse>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Browse {
    Picture,
    Mask,
}

impl Default for AiState {
    fn default() -> Self {
        AiState {
            open: false,
            prompt: String::new(),
            mode: Mode::Picture,
            aspect: Aspect::Square,
            name: tr!("Generated").to_string(),
            picture: String::new(),
            mask: String::new(),
            result: None,
            error: None,
            status: None,
            job: None,
            preview: None,
            browse: None,
            answer: None,
            answer_for: None,
        }
    }
}

struct Job {
    rx: mpsc::Receiver<std::result::Result<Value, String>>,
    cancel: Arc<AtomicBool>,
}

/// File › Generate Layers: opens the window and reads what it may do now.
pub fn open(app: &mut App) {
    app.ai.open = true;
    refresh(app);
}

fn refresh(app: &mut App) {
    if let Ok(v) = app.s.execute("ai.panel", &json!({})) {
        app.ai.status = Some(Status::from(&v));
    }
}

/// A file dialog is asked for or still waiting for its answer: a quit waits for it.
pub fn sheet_pending(app: &App) -> bool {
    app.ai.browse.is_some() || app.ai.answer.is_some()
}

/// The picture's or mask's dialog, from the end of the frame, where it has the window (a sheet
/// on macOS: one run inside the frame aborts the app, see `platform::start_file_dialog`).
#[cfg(not(target_arch = "wasm32"))]
pub fn start_browse(app: &mut App, frame: &eframe::Frame, ctx: &egui::Context) {
    let Some(which) = app.ai.browse.take() else { return };
    if app.ai.answer.is_some() {
        return;
    }
    let (title, label) = (tr!("Choose a picture"), tr!("Images"));
    let exts = ["png", "jpg", "jpeg", "bmp", "webp", "gif"];
    app.ai.answer = crate::platform::start_open_dialog(title, label, &exts, frame, ctx.clone());
    app.ai.answer_for = Some(which);
    if app.ai.answer.is_none() {
        app.ai.error = Some(tr!("The file dialog could not be shown").to_string());
        app.ai.answer_for = None;
    }
}

/// One frame of the window: the worker's news, then the form.
pub fn show(app: &mut App, ctx: &egui::Context) {
    tick(app, ctx);
    if !app.ai.open {
        return;
    }
    take_answer(app);
    preview(app, ctx);

    let mut open = true;
    let mut go = false;
    let mut place = false;
    let mut cancel = false;
    let at = ctx.content_rect().center() - egui::vec2(300.0, 280.0);
    let shown = crate::windows::new(ctx, tr!("Generate Layers")).id(egui::Id::unique("generate_layers")).open(&mut open).default_pos(at).default_width(600.0).resizable(true).collapsible(false).show(ctx, |ui| {
        let (g, p, c) = body(app, ui);
        go |= g;
        place |= p;
        cancel |= c;
    });
    crate::a11y::name_title_bar(&shown, tr!("Generate Layers"));
    if !open {
        app.ai.open = false;
    }
    if cancel && let Some(job) = &app.ai.job {
        job.cancel.store(true, Ordering::Relaxed);
    }
    if go {
        start(app);
    }
    if place {
        place_at_playhead(app);
    }
}

fn take_answer(app: &mut App) {
    let Some(rx) = app.ai.answer.take() else { return };
    match rx.try_recv() {
        Ok(Some(path)) => {
            let path = path.display().to_string();
            match app.ai.answer_for.take() {
                Some(Browse::Picture) => app.ai.picture = path,
                Some(Browse::Mask) => app.ai.mask = path,
                None => {}
            }
        }
        Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => app.ai.answer_for = None,
        Err(std::sync::mpsc::TryRecvError::Empty) => app.ai.answer = Some(rx),
    }
}

fn tick(app: &mut App, ctx: &egui::Context) {
    let Some(job) = app.ai.job.as_ref() else { return };
    match job.rx.try_recv() {
        Ok(result) => {
            let cancelled = job.cancel.load(Ordering::Relaxed);
            app.ai.job = None;
            if cancelled {
                app.ai.error = Some(tr!("Stopped waiting. The request may already have finished, and been billed.").to_string());
                refresh(app);
                return;
            }
            match result {
                Ok(v) => finished(app, &v),
                Err(e) => app.ai.error = Some(e),
            }
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            app.ai.job = None;
            app.ai.error = Some(tr!("The background call ended without an answer").to_string());
        }
    }
}

fn finished(app: &mut App, v: &Value) {
    let files: Vec<String> = v["written"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    if files.is_empty() {
        app.ai.error = Some(tr!("The call returned no picture").to_string());
        return;
    }
    let images = v["images"].as_u64().unwrap_or(files.len() as u64) as usize;
    let outcome = Outcome { files, images, usd: v["usd"].as_f64().unwrap_or(0.0) };
    app.ai.preview = None;
    app.ai.error = None;
    app.status_ok(trn!("Generated {n} image. Place it at the playhead, or close the window to discard it.", "Generated {n} images. Place them at the playhead, or close the window to discard them.", images));
    app.ai.result = Some(outcome);
    refresh(app);
}

/// Loads the first reply picture once, so the window shows what it got.
fn preview(app: &mut App, ctx: &egui::Context) {
    let first = app.ai.result.as_ref().and_then(|r| r.files.first()).cloned();
    let Some(first) = first else {
        app.ai.preview = None;
        return;
    };
    if app.ai.preview.as_ref().is_some_and(|(k, _)| k == &first) {
        return;
    }
    let texture = anicraft_engine::vfs::read(Path::new(&first))
        .ok()
        .and_then(|bytes| anicraft_engine::doc::decode_png(&bytes))
        .filter(|px| px.width > 0 && px.height > 0 && px.rgba.len() == px.width as usize * px.height as usize * 4)
        .map(|px| {
            let image = egui::ColorImage::from_rgba_unmultiplied([px.width as usize, px.height as usize], &px.rgba);
            ctx.load_texture("generate-layers-preview", image, egui::TextureOptions::LINEAR)
        });
    app.ai.preview = texture.map(|t| (first, t));
}

/// The form; returns Generate, Place and Cancel clicks.
fn body(app: &mut App, ui: &mut egui::Ui) -> (bool, bool, bool) {
    let (mut go, mut place, mut cancel) = (false, false, false);
    let running = app.ai.job.is_some();
    ui.label(text(Type::Caption, tr!("Describe the picture. Nothing enters the document until Place at playhead, and that is one undo step.")));
    ui.add_space(6.0);

    form_row(ui, FORM_LABEL_DIALOG, tr!("Prompt"), |ui| {
        let response = ui.add(
            egui::TextEdit::multiline(&mut app.ai.prompt)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .char_limit(4_096)
                .hint_text(tr!("A red fox curled up in the snow, flat colours")),
        );
        response.named(tr!("Prompt"))
    });

    form_row(ui, FORM_LABEL_DIALOG, tr!("Mode"), |ui| {
        egui::ComboBox::from_id_salt("ai_mode").width(crate::theme::fit(ui, 240.0)).selected_text(crate::i18n::t(app.ai.mode.label())).show_ui(ui, |ui| {
            for mode in Mode::ALL {
                if ui.selectable_label(app.ai.mode == mode, crate::i18n::t(mode.label())).clicked() {
                    app.ai.mode = mode;
                    app.ai.result = None;
                }
            }
        })
        .response
        .set_name(tr!("Mode"));
    });
    form_note(ui, FORM_LABEL_DIALOG, text(Type::Caption, crate::i18n::t(app.ai.mode.hint())));

    form_row(ui, FORM_LABEL_DIALOG, tr!("Shape"), |ui| {
        egui::ComboBox::from_id_salt("ai_aspect").width(crate::theme::fit(ui, 180.0)).selected_text(crate::i18n::t(app.ai.aspect.label())).show_ui(ui, |ui| {
            for aspect in Aspect::ALL {
                if ui.selectable_label(app.ai.aspect == aspect, crate::i18n::t(aspect.label())).clicked() {
                    app.ai.aspect = aspect;
                    app.ai.result = None;
                }
            }
        })
        .response
        .set_name(tr!("Shape"));
    });

    if app.ai.mode.needs_picture() {
        path_row(ui, tr!("Picture"), &mut app.ai.picture, Browse::Picture, &mut app.ai.browse, running);
    }
    if app.ai.mode.needs_mask() {
        path_row(ui, tr!("Mask"), &mut app.ai.mask, Browse::Mask, &mut app.ai.browse, running);
        form_note(ui, FORM_LABEL_DIALOG, text(Type::Caption, tr!("A PNG the picture's size: white where the edit may change, black where it must not.")));
    }

    form_row(ui, FORM_LABEL_DIALOG, tr!("Layer name"), |ui| {
        ui.add(egui::TextEdit::singleline(&mut app.ai.name).desired_width(crate::theme::fit(ui, 220.0)).char_limit(128)).named(tr!("Layer name"))
    });

    ui.add_space(4.0);
    let (lo, hi) = estimate(app);
    let status = app.ai.status;
    form_row(ui, FORM_LABEL_DIALOG, tr!("Size"), |ui| {
        ui.label(text(Type::Data, tr!("1K (locked)")));
        ui.label(text(Type::Caption, tr!("about ${usd}", usd = money(lo))));
    });
    if app.ai.mode.layers() && hi > lo {
        form_note(ui, FORM_LABEL_DIALOG, text(Type::Caption, tr!("3 to {n} images: about ${low}–${high}", n = status.map_or(8, |s| s.max_images), low = money(lo), high = money(hi))));
    }
    if let Some(st) = status {
        ui.label(text(Type::Caption, tr!("${spent} of ${budget} used in the last 30 days", spent = money(st.spent_usd), budget = money(st.budget_usd))));
        if let Some(why) = blocked(st, app) {
            ui.label(text(Type::Caption, why).color(T.error));
        }
    } else {
        ui.label(text(Type::Caption, tr!("Reading what generation may do…")));
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let can = can_generate(app) && !running;
        if ui.add_enabled(can, egui::Button::new(tr!("Generate")).min_size(egui::vec2(110.0, TARGET + 4.0))).on_hover_text(tr!("Calls the image service; this spends money")).clicked() {
            go = true;
        }
        if running {
            if ui.add(egui::Button::new(tr!("Cancel")).min_size(egui::vec2(96.0, TARGET + 4.0))).on_hover_text(tr!("Stop waiting for the reply; a request already sent may still be billed")).clicked() {
                cancel = true;
            }
            ui.spinner();
            ui.label(text(Type::Label, tr!("Generating… a layered reply can take minutes")));
        }
        if let Some(r) = &app.ai.result
            && !running
        {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(tr!("Place at playhead")).min_size(egui::vec2(150.0, TARGET + 4.0))).clicked() {
                    place = true;
                }
                ui.label(text(Type::Caption, trn!("{n} image · ${usd}", "{n} images · ${usd}", r.images, usd = money(r.usd))));
            });
        }
    });

    if let Some(e) = &app.ai.error {
        ui.add_space(6.0);
        ui.label(text(Type::Label, e.clone()).color(T.error));
    }

    if let Some((_, texture)) = &app.ai.preview {
        ui.add_space(8.0);
        let available = egui::vec2(ui.available_width().min(320.0), 220.0);
        let size = texture.size_vec2();
        let scale = (available.x / size.x).min(available.y / size.y).min(1.0);
        let shown = ui.add(egui::Image::new((texture.id(), size * scale)));
        shown.on_hover_text(tr!("The first image the call returned"));
    } else if app.ai.result.is_some() {
        form_note(ui, 0.0, text(Type::Caption, tr!("The reply is an SVG or another format the window can't preview; Place at playhead still works.")));
    }
    (go, place, cancel)
}

fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String, which: Browse, browse: &mut Option<Browse>, running: bool) {
    form_row(ui, FORM_LABEL_DIALOG, label, |ui| {
        ui.add_enabled_ui(!running, |ui| {
            ui.add(egui::TextEdit::singleline(value).font(crate::theme::font(Type::Path)).desired_width(crate::theme::fit(ui, 280.0))).named(label);
            if !crate::platform::WEB && ui.button(tr!("Choose…")).clicked() {
                *browse = Some(which);
            }
        });
    });
}

/// The least and most a call can cost: one image, or the reply's 3–6-layer range up to its cap.
fn estimate(app: &App) -> (f64, f64) {
    let Some(st) = app.ai.status else { return (0.0, 0.0) };
    if app.ai.mode.layers() {
        (3.0 * st.usd_per_image, st.max_images as f64 * st.usd_per_image)
    } else {
        (st.usd_per_image, st.usd_per_image)
    }
}

/// Why Generate can't run, in the operator's terms; `None` when it can.
fn blocked(st: Status, app: &App) -> Option<String> {
    if st.web {
        return Some(tr!("Generation needs the desktop app: a browser can't reach the image service.").to_string());
    }
    if !st.live {
        return Some(tr!("Live calls are off. Set KOSMOS_AI_LIVE=1 and restart to allow them.").to_string());
    }
    if !st.key {
        return Some(tr!("No key. Set KOSMOS_AI_KEY and restart.").to_string());
    }
    if app.ai.prompt.trim().is_empty() {
        return Some(tr!("Write a prompt first.").to_string());
    }
    if app.ai.mode.needs_picture() && app.ai.picture.trim().is_empty() {
        return Some(tr!("Choose the picture this works from.").to_string());
    }
    if app.ai.mode.needs_mask() && app.ai.mask.trim().is_empty() {
        return Some(tr!("Choose the mask.").to_string());
    }
    let (_, hi) = estimate(app);
    if st.spent_usd + hi > st.budget_usd {
        return Some(tr!("This would go past the ${budget} budget: ${spent} is used in the last 30 days.", budget = money(st.budget_usd), spent = money(st.spent_usd)));
    }
    None
}

fn can_generate(app: &App) -> bool {
    app.ai.status.is_some_and(|st| blocked(st, app).is_none())
}

fn money(v: f64) -> String {
    format!("${v:.2}")
}

/// Starts the call on a worker thread and reads the reply as it comes.
fn start(app: &mut App) {
    let Some(st) = app.ai.status else { return };
    if let Some(why) = blocked(st, app) {
        app.ai.error = Some(why);
        return;
    }
    let mode = app.ai.mode;
    let out = out_path();
    if let Some(dir) = out.parent()
        && let Err(e) = anicraft_engine::vfs::create_dir_all(dir)
    {
        app.ai.error = Some(tr!("Could not make {path}: {error}", path = dir.display().to_string(), error = e.to_string()));
        return;
    }
    let mut params = json!({
        "prompt": app.ai.prompt.trim(),
        "out": out.display().to_string(),
        "size": "1K",
        "aspect": app.ai.aspect.value(),
        "layers": mode.layers(),
        "confirm": true,
    });
    if let Some(task) = mode.task() {
        params["task"] = json!(task);
    }
    if mode.needs_picture() {
        params["image"] = json!(app.ai.picture.trim());
    }
    if mode.needs_mask() {
        params["mask"] = json!(app.ai.mask.trim());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    match spawn(params) {
        Some(rx) => {
            app.ai.error = None;
            app.ai.result = None;
            app.ai.preview = None;
            app.ai.job = Some(Job { rx, cancel });
        }
        None => app.ai.error = Some(tr!("The background call could not start").to_string()),
    }
}

/// Where the reply is written: a fresh folder, so a second call never overwrites the first.
fn out_path() -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    std::env::temp_dir().join("anicraft-generate").join(format!("generated-{stamp}.png"))
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(params: Value) -> Option<mpsc::Receiver<std::result::Result<Value, String>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("anicraft-generate".into())
        .spawn(move || {
            // Generation doesn't read the document, but the command's consent and budget
            // checks run through a session, as every other command's do.
            let mut s = anicraft_engine::Session::new(anicraft_engine::doc::Document::default());
            let result = s.execute("ai.generate", &params).map_err(|e| e.to_string());
            let _ = tx.send(result);
        })
        .ok()?;
    Some(rx)
}

#[cfg(target_arch = "wasm32")]
fn spawn(_params: Value) -> Option<mpsc::Receiver<std::result::Result<Value, String>>> {
    None
}

/// Puts the reply in the document, at the playhead, as one undo step.
fn place_at_playhead(app: &mut App) {
    let Some(result) = app.ai.result.clone() else { return };
    let name = match app.ai.name.trim() {
        "" => tr!("Generated").to_string(),
        n => n.to_string(),
    };
    let n = result.files.len();
    let params = if let [one] = result.files.as_slice() { json!({"png": one, "name": name}) } else { json!({"pngs": &result.files, "name": name}) };
    if app.run("ai.add_layers", params).is_some() {
        let frame = app.s.frame + 1;
        app.status_ok(trn!("Placed {n} generated layer at frame {frame}. {undo} to undo.", "Placed {n} generated layers at frame {frame}. {undo} to undo.", n, frame = frame, undo = app.undo_key()));
    }
}
