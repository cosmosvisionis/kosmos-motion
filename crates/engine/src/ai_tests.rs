//! Generate Layers' insert step: a decomposition's images become layers in the reply's order,
//! as one undo step, through the same construction path the SVG importer uses.

use crate::{Session, vfs};
use anicraft_doc::{Bitmap, BitmapId, Document, ElementKind, Paint};
use serde_json::{Value, json};
use std::path::Path;

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    match s.execute(id, &p) {
        Ok(v) => v,
        Err(e) => panic!("{id} {p}: {e}"),
    }
}

fn png(w: u32, h: u32, pixel: [u8; 4]) -> Vec<u8> {
    let rgba = pixel.repeat((w * h) as usize);
    Bitmap::from_rgba(BitmapId(0), "test", w, h, rgba).expect("a PNG").png.as_ref().clone()
}

/// Runs `f` on a thread of its own with the in-memory file store.
fn in_memory(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        vfs::use_memory();
        f();
    })
    .join()
    .unwrap();
}

/// The bitmap a layer's one keyframe shows.
fn bitmap_of(s: &Session, layer: usize) -> BitmapId {
    let layer = &s.doc.timeline(0).layers[layer];
    let key = layer.keyframes.first().expect("a keyframe");
    match &key.elements.first().expect("one element").kind {
        ElementKind::Shape(shape) => match shape.fill {
            Some(Paint::Bitmap { bitmap, .. }) => bitmap,
            _ => panic!("the layer is not a bitmap"),
        },
        other => panic!("unexpected element {other:?}"),
    }
}

#[test]
fn a_decomposition_becomes_layers_background_first_in_one_undo_step() {
    in_memory(|| {
        let mut s = Session::new(Document::default());
        let before = s.doc.timeline(0).layers.len();
        let (background, detail) = (png(4, 4, [10, 20, 30, 255]), png(4, 4, [40, 50, 60, 255]));
        vfs::put(Path::new("/gen/background.png"), background).expect("write");
        vfs::put(Path::new("/gen/detail.png"), detail).expect("write");

        let v = run(&mut s, "ai.add_layers", json!({"pngs": ["/gen/background.png", "/gen/detail.png"], "name": "Rocket"}));

        assert_eq!(v["layers"].as_u64(), Some(3), "a folder and two artworks");
        assert_eq!(s.doc.timeline(0).layers.len(), before + 3);
        assert_eq!(s.doc.timeline(0).layers[1].keyframes[0].elements.len() + s.doc.timeline(0).layers[2].keyframes[0].elements.len(), 2);
        // The reply is bottom first; the timeline is top first: details above the background.
        let top = bitmap_of(&s, 1);
        let bottom = bitmap_of(&s, 2);
        assert_eq!(top, s.doc.bitmaps[s.doc.bitmaps.len() - 1].id);
        assert_eq!(bottom, s.doc.bitmaps[s.doc.bitmaps.len() - 2].id);
        assert_ne!(top, bottom);

        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.timeline(0).layers.len(), before, "one undo step");
    });
}

/// A plan is commands, applied as one undo step; a step that fails leaves nothing behind.
#[test]
fn a_motion_plan_applies_atomically_and_one_undo_removes_it() {
    let mut s = Session::new(Document::default());
    run(&mut s, "draw.rect", json!({"x": 100, "y": 100, "w": 40, "h": 40, "fill": "#3366cc", "object": true}));
    s.frame = 5;
    let before = s.doc.clone();
    let steps = [
        json!({"command": "timeline.create_motion_tween", "params": {"frame": 0}}),
        json!({"command": "motion.set_key", "params": {"property": "x", "value": 100, "frame": 0}}),
        json!({"command": "motion.set_key", "params": {"property": "x", "value": 300, "frame": 12}}),
        json!({"command": "motion.set_ease", "params": {"easing": "SineInOut", "frame": 0}}),
        json!({"command": "timeline.goto", "params": {"frame": 0}}),
    ];
    let v = run(&mut s, "ai.animate", json!({"steps": steps}));
    assert_eq!(v["applied"], 5);
    assert_ne!(s.doc, before, "the plan changed the document");
    assert_eq!(s.frame, 5, "the playhead is where the artist left it");

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, before, "one undo removes the whole plan");
}

#[test]
fn a_plan_cannot_run_other_commands_and_a_failing_step_undoes_the_rest() {
    let mut s = Session::new(Document::default());
    run(&mut s, "draw.rect", json!({"x": 100, "y": 100, "w": 40, "h": 40, "fill": "#3366cc", "object": true}));
    let before = s.doc.clone();
    let refused = s.execute("ai.animate", &json!({"steps": [{"command": "file.save", "params": {}}]})).unwrap_err();
    assert!(refused.to_string().contains("can't run"), "{refused}");
    assert_eq!(s.doc, before);

    let failed = s.execute("ai.animate", &json!({"steps": [
        {"command": "timeline.create_motion_tween", "params": {"frame": 0}},
        {"command": "motion.set_key", "params": {"property": "not-a-property", "value": 1, "frame": 0}},
    ]})).unwrap_err();
    assert!(failed.to_string().contains("step 2"), "{failed}");
    assert_eq!(s.doc, before, "the step that worked was rolled back");
}
