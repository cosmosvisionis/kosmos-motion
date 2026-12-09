//! File › Animate with a Prompt: ask the text model for a motion plan (registry commands, no
//! free-form script), show it, and apply it as one undo step.
//!
//! Planning runs on a worker thread with a copy of the document, so the editor keeps working.
//! Nothing enters the document until Apply, and then `ai.animate` runs the whole plan nested:
//! a step that fails rolls the earlier ones back.

use crate::a11y::Named;
use crate::ai_panel::Status;
use crate::app::App;
use crate::theme::{FORM_LABEL_DIALOG, T, TARGET, Type, form_note, form_row, text};
use serde_json::{Value, json};
use std::sync::mpsc;

/// What the text model returned: commands and what they cost.
#[derive(Clone, Debug)]
pub struct Plan {
    pub steps: Vec<Value>,
    pub commands: Vec<String>,
    pub usd: f64,
}

pub struct MotionState {
    pub open: bool,
    pub prompt: String,
    pub frames: u32,
    pub plan: Option<Plan>,
    pub error: Option<String>,
    pub status: Option<Status>,
    job: Option<mpsc::Receiver<std::result::Result<Value, String>>>,
}

impl Default for MotionState {
    fn default() -> Self {
        MotionState { open: false, prompt: String::new(), frames: 24, plan: None, error: None, status: None, job: None }
    }
}

impl MotionState {
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
}

/// File › Animate with a Prompt: opens the window and reads what it may do now.
pub fn open(app: &mut App) {
    app.ai_motion.open = true;
    refresh(app);
}

fn refresh(app: &mut App) {
    if let Ok(v) = app.s.execute("ai.motion", &json!({})) {
        app.ai_motion.status = Some(Status::from(&v));
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    tick(app, ctx);
    if !app.ai_motion.open {
        return;
    }
    let mut open = true;
    let mut plan_now = false;
    let mut apply = false;
    let at = ctx.content_rect().center() - egui::vec2(300.0, 240.0);
    let shown = crate::windows::new(ctx, tr!("Animate with a Prompt")).id(egui::Id::unique("animate_with_a_prompt")).open(&mut open).default_pos(at).default_width(600.0).resizable(true).collapsible(false).show(ctx, |ui| {
        let (p, a) = body(app, ui);
        plan_now |= p;
        apply |= a;
    });
    crate::a11y::name_title_bar(&shown, tr!("Animate with a Prompt"));
    if !open {
        app.ai_motion.open = false;
    }
    if plan_now {
        start(app);
    }
    if apply {
        apply_plan(app);
    }
}

fn tick(app: &mut App, ctx: &egui::Context) {
    let Some(job) = app.ai_motion.job.as_ref() else { return };
    match job.try_recv() {
        Ok(Ok(v)) => {
            app.ai_motion.job = None;
            let steps: Vec<Value> = v["steps"].as_array().cloned().unwrap_or_default();
            let commands: Vec<String> = v["commands"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            if steps.is_empty() || commands.is_empty() {
                app.ai_motion.error = Some(tr!("The call returned no steps").to_string());
                return;
            }
            let usd = v["usd"].as_f64().unwrap_or(0.0);
            app.ai_motion.error = None;
            app.ai_motion.plan = Some(Plan { steps, commands, usd });
            refresh(app);
        }
        Ok(Err(e)) => {
            app.ai_motion.job = None;
            app.ai_motion.error = Some(e);
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            app.ai_motion.job = None;
            app.ai_motion.error = Some(tr!("The background call ended without an answer").to_string());
        }
    }
}

fn body(app: &mut App, ui: &mut egui::Ui) -> (bool, bool) {
    let (mut plan_now, mut apply) = (false, false);
    let running = app.ai_motion.running();
    ui.label(text(Type::Caption, tr!("Describe the move. The plan is a list of commands you can read before it changes anything.")));
    ui.add_space(6.0);

    form_row(ui, FORM_LABEL_DIALOG, tr!("Prompt"), |ui| {
        ui.add(
            egui::TextEdit::multiline(&mut app.ai_motion.prompt)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .char_limit(4_096)
                .hint_text(tr!("The ball drops in and bounces twice, then settles")),
        )
        .named(tr!("Prompt"))
    });
    form_row(ui, FORM_LABEL_DIALOG, tr!("Frames"), |ui| {
        ui.add(egui::DragValue::new(&mut app.ai_motion.frames).range(1..=2_000).speed(1.0)).named(tr!("Frames to animate"));
        ui.label(text(Type::Caption, tr!("from the playhead")));
    });

    if let Some(st) = app.ai_motion.status {
        form_row(ui, FORM_LABEL_DIALOG, tr!("Cost"), |ui| {
            ui.label(text(Type::Data, tr!("at most ${usd}", usd = cost(st.plan_estimate_usd.max(0.01)))));
            ui.label(text(Type::Caption, tr!("${spent} of ${budget} used", spent = money(st.spent_usd), budget = money(st.budget_usd))));
        });
        if let Some(why) = blocked(st, app) {
            form_note(ui, FORM_LABEL_DIALOG, text(Type::Caption, why).color(T.error));
        }
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let can = app.ai_motion.status.is_some_and(|st| blocked(st, app).is_none()) && !running;
        if ui.add_enabled(can, egui::Button::new(tr!("Plan")).min_size(egui::vec2(110.0, TARGET + 4.0))).on_hover_text(tr!("Asks the text model; this spends money")).clicked() {
            plan_now = true;
        }
        if running {
            ui.spinner();
            ui.label(text(Type::Label, tr!("Planning…")));
        }
        if let Some(p) = &app.ai_motion.plan
            && !running
        {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(tr!("Apply")).min_size(egui::vec2(110.0, TARGET + 4.0))).on_hover_text(tr!("Runs the plan as one undo step")).clicked() {
                    apply = true;
                }
                ui.label(text(Type::Caption, trn!("{n} command · ${usd}", "{n} commands · ${usd}", p.commands.len(), usd = cost(p.usd))));
            });
        }
    });

    if let Some(e) = &app.ai_motion.error {
        ui.add_space(6.0);
        ui.label(text(Type::Label, e.clone()).color(T.error));
    }

    if let Some(p) = &app.ai_motion.plan {
        ui.add_space(8.0);
        ui.label(text(Type::Heading, tr!("The plan")));
        egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
            for (i, command) in p.commands.iter().enumerate() {
                let params = p.steps.get(i).and_then(|s| s.get("params")).map_or_else(String::new, Value::to_string);
                ui.label(text(Type::Path, format!("{}. {command} {params}", i + 1)));
            }
        });
        form_note(ui, 0.0, text(Type::Caption, tr!("Apply runs these as one undo step. A step that fails undoes the whole plan.")));
    }
    (plan_now, apply)
}

fn blocked(st: Status, app: &App) -> Option<String> {
    if st.web {
        return Some(tr!("Planning needs the desktop app: a browser can't reach the text model.").to_string());
    }
    if !st.live {
        return Some(tr!("Live calls are off. Set KOSMOS_AI_LIVE=1 and restart to allow them.").to_string());
    }
    if !st.key {
        return Some(tr!("No key. Set KOSMOS_AI_KEY and restart.").to_string());
    }
    if app.ai_motion.prompt.trim().is_empty() {
        return Some(tr!("Write a prompt first.").to_string());
    }
    if st.spent_usd + st.plan_estimate_usd > st.budget_usd {
        return Some(tr!("This would go past the ${budget} budget: ${spent} is used.", budget = money(st.budget_usd), spent = money(st.spent_usd)).to_string());
    }
    None
}

fn money(v: f64) -> String {
    format!("${v:.2}")
}

/// A plan costs a fraction of a cent: show it rather than rounding it to "$0.00".
fn cost(v: f64) -> String {
    if v > 0.0 && v < 0.01 { format!("${v:.4}") } else { money(v) }
}

fn start(app: &mut App) {
    let Some(st) = app.ai_motion.status else { return };
    if let Some(why) = blocked(st, app) {
        app.ai_motion.error = Some(why);
        return;
    }
    let params = json!({
        "prompt": app.ai_motion.prompt.trim(),
        "frames": app.ai_motion.frames,
        "frame": app.s.frame,
        "layer": app.s.layer.0,
        "confirm": true,
    });
    let doc = app.s.doc.clone();
    let (scene, frame, layer) = (app.s.scene, app.s.frame, app.s.layer);
    let selection = app.s.selection.clone();
    match spawn(doc, scene, frame, layer, selection, params) {
        Some(rx) => {
            app.ai_motion.error = None;
            app.ai_motion.plan = None;
            app.ai_motion.job = Some(rx);
        }
        None => app.ai_motion.error = Some(tr!("The background call could not start").to_string()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(doc: anicraft_engine::doc::Document, scene: usize, frame: u32, layer: anicraft_engine::doc::LayerId, selection: anicraft_engine::Selection, params: Value) -> Option<mpsc::Receiver<std::result::Result<Value, String>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("anicraft-plan".into())
        .spawn(move || {
            let mut s = anicraft_engine::Session::new(doc);
            s.scene = scene;
            s.frame = frame;
            s.layer = layer;
            s.selection = selection;
            let result = s.execute("ai.plan", &params).map_err(|e| e.to_string());
            let _ = tx.send(result);
        })
        .ok()?;
    Some(rx)
}

#[cfg(target_arch = "wasm32")]
fn spawn(_doc: anicraft_engine::doc::Document, _scene: usize, _frame: u32, _layer: anicraft_engine::doc::LayerId, _selection: anicraft_engine::Selection, _params: Value) -> Option<mpsc::Receiver<std::result::Result<Value, String>>> {
    None
}

fn apply_plan(app: &mut App) {
    let Some(plan) = app.ai_motion.plan.clone() else { return };
    let n = plan.steps.len();
    let params = json!({"steps": plan.steps, "frame": app.s.frame});
    if app.run("ai.animate", params).is_some() {
        app.ai_motion.plan = None;
        app.status_ok(trn!("Applied {n} motion command. {undo} to undo.", "Applied {n} motion commands. {undo} to undo.", n, undo = app.undo_key()));
    }
}
