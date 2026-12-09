# BUILD_PLAN — Kosmos Motion

Fork of `storytold/anicraft` (Rust 2D animation studio). Product name: **Kosmos Motion**.
Machine names stay `anicraft-*` until the release rebrand. The upstream repository's
`AGENTS.md` rules apply in full and are not repeated here.

## Ground truth (verified in Phase 0, not assumed)

Already shipped upstream — **do not rebuild**:

| Capability | Where |
|---|---|
| Document model, timeline evaluation, tweens, easing, onion skin | `crates/doc` |
| Command registry, undo, `.anicraft` format, vfs | `crates/engine` |
| Timeline UI, layers, keyframes, Properties, Library, Publish | `src/` |
| Export: MP4/WebM via ffmpeg, GIF, APNG, WebP, PNG-sequence, SVG, HTML, Lottie, sprite-sheet | `src/publish_panel.rs`, `crates/engine/src/cmds_file.rs:856`, `anicraft-cli export` |
| SVG import (`import(bytes) -> SvgImport`, masks → mask layers) | `crates/svg` |
| Headless: `anicraft-cli exec/run/serve/mcp`, desktop control port | `crates/cli` |
| WASM plug-in sandbox, MCP server | `crates/plugins`, `crates/cli/src/mcp.rs` |

What does **not** exist: any AI/image-generation code, a command that accepts image *bytes*,
a public `SvgImport → Timeline` helper, an SVG sub-region/group import, and a command that
creates a populated symbol. These are the real work.

## Phase 0 results (2026-12-08)

- `rustup default stable` → 1.100.1 (repo needs ≥ 1.95). ffmpeg 8.0.1 present.
- `cargo build` from cold: **33 m 49 s**, success, zero compiler warnings from the workspace.
  Warning: `UI fonts: no craft-fonts found (set CRAFT_FONTS_DIR …); using the built-in fallback
  fonts` — screenshots use fallback fonts until `CRAFT_FONTS_DIR` is set.
- `cargo run -- --screenshot shots/phase0.png` → 1600×940 PNG, Metal (Apple M1), 3 frames drawn.
  Sample scene renders: 4 layers, purple tween spans, properties, library, history panel.
- `anicraft-cli commands | length` → **435** commands.
- `anicraft-cli render --sample --frame 12` → PNG 42 KB (1-based frames).
- `anicraft-cli export --sample --format video` → MP4, h264, 1280×720, 48 frames, 2.0 s.

## Phase 1 results (2026-12-09)

Built: `crates/ai` (request body, reply parser, 30-day spend ledger with the
`KOSMOS_AI_BUDGET_USD` cap), `ai.generate` in `crates/engine/src/cmds_ai.rs`,
plugin policy refusal, `LAYERS` and workspace-map rows, regenerated guide reference.

Gates on a live call, in order: `vfs::in_memory()` (web), `KOSMOS_AI_LIVE=1`,
a key in `KOSMOS_AI_KEY`/`GEMINI_API_KEY`, the budget check, then `"confirm": true`.
`cargo test` never sets the switch, so the hostile-params sweep can't spend money.

Checks run: `cargo test -p anicraft-ai` 9/9 · `cargo test -p anicraft-engine`
1070 passed / 0 failed / 11 ignored (+ 9 integration targets) · `cargo test -p
anicraft architecture` 3/3 · `guide_reference` blessed · `cargo clippy -p
anicraft-ai -p anicraft-engine --all-targets -- -D warnings` clean.

Two defects found by the live run and fixed: ureq panicked without an explicit
root store (`RootCerts::PlatformVerifier` now set, as the updater does), and a
refusal was reported as a bare `HTTP 429` (`http_status_as_error(false)` plus the
provider's own message).

**Blocked:** the key authenticates, but the project it belongs to is on the Free
Tier, and the image model has a hard limit there:

```
429: Rate limit exceeded for model gemini-nano-banana-3
     (limit: 0 requests per day on Free Tier). Please upgrade your tier.
```

Nothing was spent (no ledger file was written). The 6-image live test resumes as
soon as the key's project has billing enabled.

## Hard constraints

1. Rust only. No TypeScript/JS, no webview, no Tauri (`AGENTS.md` rule 11).
2. New behaviour = a `CommandSpec` in `crates/engine/src/cmds_*.rs`; UI never mutates documents.
3. Files go through `engine::vfs`; path params get an `access::PATH_PARAMS` row.
4. UI text goes through `tr!`/`trn!`/`tr_noop!`; English is the key.
5. `doc::evaluate` stays pure. Uncommitted AI output lives in `Session`/shell state, never in
   `Document`; committed output enters through a command (one undo step).
6. **No user-visible trademark of another product.** "Nano Banana" and "Gemini" never appear in
   labels, menus, docs shipped in the app, or command ids. Feature name: **Generate Layers**.
   Command namespace: `ai.*`.
7. **Spending money requires operator consent** (upstream rule 4). Every real API call carries
   `"confirm": true`; the caller is told the estimated cost in the response.

## Cost policy

- 1K resolution only (`image_size: "1K"`); ~$0.03 per image.
- Monthly ceiling: **$10** ≈ 330 images. A local ledger (`~/.kosmos-motion/ai-spend.json`)
  records every billable call; the client refuses when the month's total would exceed the cap.
- Phase 1 verification uses **6 real images** (~$0.18). All other tests use recorded fixtures
  and must not touch the network.
- API key: `KOSMOS_AI_KEY` (fallback `GEMINI_API_KEY`) from the environment, or a 0600 file
  written by `platform::write_private_file`. Never in `prefs.json`, never logged, never in a
  command parameter, never in a URL that gets echoed.

## Phases

### Phase 0 — Reconnaissance (no code changes)

- `cargo build` on macOS/arm64 with Rust ≥ 1.95; record the exact command and result.
- `cargo run -- --screenshot shots/phase0.png`, inspect the PNG and the accessibility tree.
- Inventory the touch points each later phase needs; list risks with evidence.
- Deliverable: this file's "Ground truth" table corrected, plus the risk list.
- Stop and report (Turkish).

### Phase 1 — Generation client and `ai.*` commands

- New crate `crates/ai` (L0/L1): request building, response parsing, PNG/SVG extraction, size
  and dimension limits, spend ledger. Add its row to `AGENTS.md`'s workspace map and to
  `src/architecture_tests.rs`'s `LAYERS` table.
- HTTP: prefer the already-vendored client (`craft_update::Http`, same craft-libs `rev`).
  Adding `ureq` as a direct dependency is a fallback only — it needs a licence row in
  `standards/licences.md` first (rule 26). No `rev` bump of craft-libs here (rule 10).
- Model id, endpoint and payload shape are verified (2026-12-08) against
  `https://ai.google.dev/gemini-api/docs/image-generation`; do not invent fields beyond these:

  ```text
  POST https://generativelanguage.googleapis.com/v1beta/interactions
  x-goog-api-key: <key>
  Content-Type: application/json
  Api-Revision: 2026-05-20

  {"model": "gemini-nano-banana-3",
   "input": [{"type":"text","text":"…"},
             {"type":"image","mime_type":"image/png","data":"<base64>","reference_type":"mask"}],
   "generation_config": {"thinking_level": "high|medium|low"},
   "response_format": {"type":"image","aspect_ratio":"…","mime_type":"image/png","image_size":"1K"}}
  ```

  Response: `{"steps":[{"type":"model_output","content":[{"type":"image","mime_type":…,"data":"<base64>"}]}]}`.
  Layer decomposition returns 3–6 image blocks in `model_output` content: block 0 is the inpainted
  opaque background, the rest are full-canvas transparent RGBA layers in z-order. Omit
  `response_format.background` (or use `"auto"`) for decomposition, force `mime_type:
  "image/png"`, and allow a client timeout ≥ 300 s. Upscaling is
  `generation_config.image_config.task = "upscale"`; layered SVG is the same field with
  `"svg_layering"` and returns `image/svg+xml` plus a PNG preview; masks are a second input image
  tagged `reference_type: "mask"`.
- Commands (engine, so CLI/MCP/control port get them for free):
  - `ai.generate` — prompt + options → writes a PNG/SVG through `vfs`, returns `{bytes, cost,
    path}`. `mutates: false`, `confirm` required, refuses in the web build.
  - `ai.generate_layers` — same, plus commits the result to the document as one undo step
    (see Phase 2). `mutates: true`.
- Tests: hostile params must not spawn or spend (`panic_hunt_every_command` fuzzes this);
  fixtures for parsing; no live network in `cargo test`.
- Live check: 6 real 1K images through `anicraft-cli exec`, cost written to the ledger.

### Phase 2 — Layer assembly into the document

Done differently from the first draft, and cheaper: generation and insertion are
two commands, not one.

- `insert_svg_layers` (crates/engine/src/cmds_file.rs) is the branch `Import to
  Stage` already used, extracted, so the importer and the generator share one
  construction path: folder, runs top-first, mask runs locked and parenting their
  artwork, keyframes from the playhead, one `repair_masks()`.
- `ai.add_layers` takes either `png` (one bitmap layer, placed at its size) or
  `svg` (every run, masks kept), at the playhead or `frame`, centred on the stage
  unless `x`/`y` say otherwise. `mutates: true`, so it is one undo step.
- Headless composition is `ai.generate` → `ai.add_layers`: the UI runs the same
  two commands, so CLI, MCP and the panel cannot drift apart.
- Not done yet: a populated `Symbol` for character sets. It needs a new command
  (upstream only has an empty `library.new_symbol`), so it waits for Phase 3,
  where the panel decides when a result is a character rather than a layer stack.

Verified (2026-12-09): SVG with a `clipPath` → 4 shapes in 2 layers, rendered at
frame 2 and inspected; PNG → 1 bitmap in 2 layers; `edit.undo` after the insert
restores the sample's 5 layers exactly; `cargo clippy -p anicraft-engine
--all-targets -D warnings` and `cargo test -p anicraft-engine` green.

### Phase 3 — Generate Layers panel and timeline wiring

- `src/ai_panel.rs`, docked like `src/publish_panel.rs`: worker thread + `mpsc` + `tick()` +
  cancel flag; the UI copies prompts and options into a local struct and runs a command.
- Panel shows: prompt, mode (image / layered / photo-to-layers / upscale / mask), size locked
  to 1K, estimated cost, spend so far this month, result preview, "Place at playhead".
- Generated keyframes land on the selected layer's span, so scrub and onion skin show them.
- Keyboard: every control reachable, focus moved with `request_focus`, labels through `tr!`.
- Verification: `cargo run -- --screenshot shots/phase3.png`; accessibility tree read back;
  headless path (`serve` + `ai.generate_layers`) produces the same document.

### Phase 3 results (2026-12-09)

- `src/ai_panel.rs` is the window: prompt, mode, shape, optional picture and mask, layer name,
  the locked 1K price, the 30-day spend, the running call, the preview of the first reply and
  Place at playhead. Generate, Cancel and Place are its only engine actions; the form itself
  changes no document state.
- The call runs on `anicraft-generate`, a worker thread with a session of its own, so the
  editor keeps working. Cancel stops waiting (a request already sent may still be billed), and
  the result is discarded. The reply is written to `$TMPDIR/anicraft-generate/`; the document
  embeds its own copy on Place.
- `ai.panel` is the window's read-only command (live switch, key present, budget, spend) and
  its File menu item. `ai.generate` gained `layers`, which appends the one-sentence request for
  separate full-canvas layers; `ai.add_layers` gained `pngs`, which places a decomposition as
  one folder in one undo step (first file at the back).
- Picture and mask are chosen with a native open dialog (a sheet on macOS), through a new
  `platform::start_open_dialog`; the quit guard waits for it like the plug-in export's.
- The guide has a `Generate Layers` section in `images-and-sound.md`, and `ai.` maps to it in
  `context_help`. The command reference was regenerated.

Checks run: `cargo test -p anicraft` 635 passed / 0 failed / 16 ignored ·
`cargo test -p anicraft-engine ai_tests` 1/1 (two PNGs → background + detail, one undo) ·
`cargo clippy -p anicraft -p anicraft-engine --all-targets -- -D warnings` clean ·
guide reference blessed · `cargo run -- --screenshot shots/phase3.png --open generate` inspected
(window, prompt, mode, price, spend, preview, Place) · the AccessKit sweep, now opening this
window, passes (`a11y::tests::every_interactive_node_has_a_name_and_a_role`).

**Still blocked:** the live 6-image check needs the key's project on a paid tier. Phase 4 can
start; Phase 5 still needs the operator's written go.

### Phase 4 — Export and delivery verification

- MP4/WebM export already exists (`file.export_video`): verify range, scale, audio, progress
  and cancel. Fix only what is actually broken; no rewrite.
- Add the generated scenes to the export smoke test (`render-seq` → ffmpeg → duration check).
- Report the ffmpeg version used; refuse with a clear message when it is missing.

### Phase 4 results (2026-12-09)

- `file.export_video` now reports the encoder it used: `"ffmpeg": "ffmpeg version 8.0.1 …"`
  (the first line of `-version`, bounded). The existing refusal when the program is missing —
  naming ffmpeg.org and `ANICRAFT_FFMPEG` — is unchanged and still tested.
- A single export now sets the progress total before the first batch (`Control::begin`), so a
  progress bar reads "{done} of {frames}" instead of "{done} of 0". Publish already did this.
- New smoke test `generated_layers_export_with_range_audio_duration_and_cancel` (engine):
  two `ai.add_layers` pictures → half a second imported sound → `from: 2, to: 5` at 10 % →
  MP4. It asserts 4 frames, `audio: true`, the version string, progress (4, 4), and — through
  ffprobe — a 4/24 s duration with an AAC stream. A pre-cancelled export returns `cancelled`
  and leaves no file.
- No CLI `render-seq` step was added: the command already renders and streams the range to
  ffmpeg; the test drives that same path, and the CLI's `render-seq` has its own tests. No
  workflow changed (rule 17).
- ffmpeg used here: **8.0.1** (Homebrew, macOS arm64), ffprobe 8.0.1.

Checks run: `cargo test -p anicraft-engine` 1072 passed / 0 failed / 11 ignored, plus 9
integration targets · `cargo test -p anicraft` 635 / 0 / 16 · `cargo clippy -p anicraft-engine
-p anicraft --all-targets -- -D warnings` clean.

**Open:** the live 6-image check still needs the key's project on a paid tier. Phase 5 needs
the operator's written go and a fresh cost estimate.

### Phase 5 — AI-authored animation (approved 2026-12-09, built without a live call)

- Scope: prompt → **motion plan** → registry commands, never free-form script. The plan is
  reviewed in the window and applied as one undo step. No new rendering path, no second
  document model.
- API verified against the provider's Interactions documentation (2026-05): text output is
  `response_format: {type: "text", mime_type: "application/json", schema}`; the answer is a
  `model_output` step's `text`; usage is `usage.total_input_tokens`/`total_output_tokens`.
  Text model `gemini-3.8-flash` (internal id only).
- Cost, fresh: $0.75 per 1M input tokens and $3.75 per 1M output tokens through 2026-12-31;
  a typical plan (2k in, 600 out) is about **$0.0038**; the budget check reserves **$0.02** as
  the worst case. The provider's free tier charges nothing for this model. Live calls still
  need `KOSMOS_AI_LIVE=1`, a key and `"confirm": true`.

### Phase 5 results (2026-12-09)

- `crates/ai/src/plan.rs`: the text request body, reply parser and per-token cost. Pure; a
  recorded answer replays in tests. The client's HTTP post is shared by images and plans.
- `ai.plan`: sends the prompt, the stage/layer/selection context and a 12-command vocabulary
  with a JSON Schema; validates the returned steps against the same allowlist; records the
  reply's token cost in the shared 30-day ledger. `ai.animate`: applies a plan, running each
  step nested so the whole plan is **one undo step**; a failing step restores everything and
  names itself. The playhead returns where the artist left it.
- Vocabulary: keyframes, motion/classic tween creation, easing, property keys and their eases,
  transforms, alpha, element and layer selection. No `file`, `prefs`, `plugin`, `edit`, `ai`,
  `view`, `control` or `macro` command can run from a plan (tested).
- `src/ai_motion.rs`: File › Animate with a Prompt… — prompt, frame count, worst-case price,
  spend, Plan on a worker thread, the command list with params for review, Apply. `ai.motion`
  is the window's read-only status command. Guide section `#animate-with-a-prompt`; `ai.plan`
  and `ai.animate` map to it in context help; command reference regenerated.
- Screenshot: `shots/phase5.png` (`--open animate`) inspected.

Checks run: `cargo test -p anicraft-ai` 12 passed · `cargo test -p anicraft-engine` 1074
passed / 0 failed / 11 ignored, plus 9 integration targets (including the hostile-params sweep
over `ai.plan`, `ai.animate` and `ai.motion`; the 3 AI tests cover one-undo apply, an unknown
command refused, and a failing step rolling back) · `cargo test -p anicraft-cli` 71 passed ·
`cargo test -p anicraft` 635 passed / 0 failed / 16 ignored · `cargo clippy -p anicraft
-p anicraft-engine -p anicraft-ai --all-targets -- -D warnings` clean · AccessKit sweep with
the window open passes.

**Not run live:** this shell has no `KOSMOS_AI_KEY` and no `KOSMOS_AI_LIVE=1`, so the model
call was exercised only against fixtures. The image key's free-tier block (Phase 1) does not
apply to this text model, whose free tier is $0; one real plan is the next step when the
operator exports the key and allows a call.

## Verification contract (every phase)

| Change | Command |
|---|---|
| A crate | `cargo clippy -p <crate> --all-targets -- -D warnings` and `cargo test -p <crate>` |
| The shell | `cargo test` and `cargo clippy --all-targets` |
| Dependencies | `cargo deny check licenses bans sources` |
| UI | `cargo run -- --screenshot shots/<phase>.png`, then read the PNG and the a11y tree |
| Headless | `anicraft-cli exec …`, `anicraft-cli render …` |

Each phase ends with: what ran, what it printed, what is still unverified, and a step-by-step
click list for the operator to check by hand because the agent cannot press real keys.