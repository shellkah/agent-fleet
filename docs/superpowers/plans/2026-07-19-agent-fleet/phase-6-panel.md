# agent-fleet Phase 6 — The egui panel

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans`. Steps use `- [ ]`. Canonical types in [README.md](README.md). **Depends on Phases 1-5.**

**Goal:** The running overlay — a transparent, undecorated, always-on-top, edge-docked card that renders `Roster::rows()` exactly as the design specifies, focuses the terminal and acknowledges on click, idles at zero animation frames, and survives a pixel diff against `docs/design/screens/`.

**Architecture:** A background *fleet thread* owns everything impure (Phase 3's `App`, Phase 4's `FocusChain`, Phase 5's notifier), publishes an immutable `Snapshot { rows, attention }` behind a `Mutex`, and calls `ctx.request_repaint()` **only when the rendered projection actually changes**. The UI thread is a pure function of that snapshot: `theme` (tokens) → `text` (measurement/elision) → `row` (one session) → `panel` (chrome) → `FleetApp` (viewport + wiring). Clicks travel back over an `mpsc` channel so no DBus call ever runs on the render thread.

**Tech Stack:** Rust 2024, `eframe`/`egui` **pinned** (see Task 1), `x11rb 0.13` (already a Phase 4 dep — reused for the X11 window hints), `anyhow`, `log`. IBM Plex Sans + Mono vendored under `agent-fleet/assets/fonts/`. No new `fleet-core` dependencies; `fleet-core` stays painting-free.

---

## Visual design source (authoritative)

The panel's appearance is **not** a matter of judgement in this phase. It is fixed by the imported Claude Design project, vendored at:

| Source | Role |
|---|---|
| **[`docs/design/DESIGN.md`](../../../design/DESIGN.md)** | The contract. §2 token table (verified sRGB), §3 `theme.rs` contract, §4 per-screen anatomy, §5 HTML→egui translation notes, §6 scope reconciliation, §7 fidelity checklist. |
| **[`docs/design/screens/*.png`](../../../design/screens/)** | Pixel ground truth, 2× DPR. Any agent can `Read` these directly. |
| `docs/design/Agent-Fleet-Overlay.dc.html` | The verbatim design source, when an exact number is in doubt. |

**Every colour and metric in this phase comes from DESIGN.md §2. These tokens override any placeholder colour sketched in any plan file, including this one.** Do not invent a colour. Do not convert `oklch` by eye — §2's sRGB column was generated and verified against the pixels Chrome painted (worst channel delta: 0).

**Source-of-truth order when values disagree** (DESIGN.md states this): `screens/*.png` → `.dc.html` → `DESIGN.md` prose. This ordering is load-bearing exactly once in this plan; see the `SPINNER_D` note in Task 1.

### Measurements already taken from the ground truth

These were read out of `screens/1-panel-default.png` and `screens/3-ack-compare.png` with a pixel probe and are quoted throughout as expected values. They are facts about the target, not guesses:

| Quantity | Measured (CSS px, from the 2× PNGs) |
|---|---|
| Panel outer width | 322 = 320 content + 2×1px border |
| Header height (inside border, above the rule) | 48 |
| Row height / pitch | 76 content + 1px rule = 77 |
| Panel height, 4 rows | ≈ 357 |
| Status dot diameter | 9.0 |
| Unacked ring outer diameter / stroke | 16.0 / 1.0 |
| Busy spinner outer diameter / stroke | **14.0** / 2.0 |
| Marker centre, from panel content left | 22.0 |
| Content column left, from panel content left | 39.0 |
| Alert bar width | 3.0 |
| Line 1 / 2 / 3 heights | 17.5 / 14.5 / 14.0 |
| Alert tint over panel bg, `Blocked` | `#25191A` |
| Pill bg over alert tint, `Blocked` | `#432222` |
| Header badge bg over panel bg | `#3D2021` |
| Unacked ring blend (50% `Blocked` over tint) | `#8A3737` |
| Glow: vertical extent beyond a row edge | ≈ 16, peaking at alpha ≈ 22/255 at the edge |
| Busy arc | 90° wide, centred 135° clockwise from 12 o'clock |

---

## Deviations and additions, recorded up front

DESIGN.md §6 requires that anything deliberately different from the mockup is written down so the fidelity check does not flag it as a regression. This is the complete list; Task 10 verifies each one is still true.

| # | Item | Decision |
|---|---|---|
| D1 | **Outer glow** (`0 0 22px -8px COLOR`) | **Implemented**, as a two-stop vertical alpha gradient mesh above and below the row, matching the measured profile (alpha 22 at the row edge → 9 at 6px → 0 at 16px). Tint alpha stays at the specified 23. This is the §5-sanctioned approximation, taken at the "approximate" end rather than the "omit" end. |
| D2 | **Click toggles acknowledgment off** | **Not built.** Per DESIGN.md §6 and spec §5, a click focuses + acknowledges. There is no un-acknowledge. |
| D3 | `SessionState::color()` as an inherent method | **Impossible** — `SessionState` lives in `fleet-core` and the orphan rule forbids an inherent `impl` from `agent-fleet`. Shipped as a local extension trait `StateVisuals`. Same call site (`row.state.color()`), same values. |
| D4 | Spinner diameter | **14.0, not §2.7's 12.0.** The rendered ground truth measures 14.0 outer with a 2.0 stroke (CSS content-box + border). The PNG outranks the prose per DESIGN.md's own source-of-truth order. |
| D5 | Elapsed `12m` in `2-states.png` | That is a hardcoded mockup string. DESIGN.md §6 rules the format is `M:SS` under an hour then `Nh`, so 12 minutes renders `12:00`. The ruling wins. |
| D6 | `PanelCfg.scale: f32` | **Additive field** on the canonical Phase 1 type, `#[serde(default)]`, default `1.0`. Required because `pixels_per_point` must come from config rather than X11 DPI, and the canonical `PanelCfg` has nowhere to put it. Existing configs and `Config::load()` defaults are unaffected. |
| D7 | Empty-roster row | The design has no empty state. Renders one 76pt row reading `no sessions` in `TEXT_DIM` mono. |
| D8 | `~` home abbreviation for `cwd` | The design shows `~/work/api-gateway`; `Row.cwd` is absolute. Display-only substitution in `ui::text`. |
| D9 | Spinner animation | The mockup arc is static at 135°. The panel animates it at 0.75 rev/s, capped at 10 fps. |
| D10 | "Zero frames when idle" | Satisfied for *animation*. The elapsed clock still forces ≤1 repaint/second while any row shows `M:SS`, and exactly 0 while every row shows `Nh`. See Task 9 — the checklist item cannot be met literally without freezing a visible clock. |

---

### Task 1: Pin egui, vendor IBM Plex, and transcribe `theme.rs`

Build this first. Nothing else in the phase may hardcode a colour or a metric.

**Files:** `agent-fleet/Cargo.toml`, `agent-fleet/assets/fonts/*`, `agent-fleet/src/ui/mod.rs`, `agent-fleet/src/ui/theme.rs`, `agent-fleet/src/lib.rs`

**Interfaces:**

```
Consumes:  fleet_core::SessionState                              (Phase 1)
           docs/design/DESIGN.md §2 (tokens), §3 (theme contract)

Produces:  agent_fleet::ui::theme::Theme                          (all constants)
           Theme::tint(c: Color32, a: u8) -> Color32
           agent_fleet::ui::theme::StateVisuals                   (trait)
           impl StateVisuals for SessionState { fn color(self) -> Color32 }
           agent_fleet::ui::theme::{sans, mono, mono_b}           (fn(f32) -> FontId)
           agent_fleet::ui::theme::install_fonts(&egui::Context)
           agent_fleet::ui::theme::{S_TITLE, S_BADGE, S_SEG, S_NAME, S_PILL, S_STEP, S_META}
```

- [ ] **Step 1: Pin the egui version and confirm its API surface before writing any code**

  DESIGN.md §5 warns that `Rounding` was renamed to `CornerRadius` mid-0.x and tells you to match the pinned version rather than trust the doc. This plan is written against **egui/eframe 0.32**. Pin it:

  ```bash
  cd /home/fxxx/projects/agent-fleet
  cargo add --package agent-fleet eframe@=0.32.0 --no-default-features --features glow,x11,default_fonts
  cargo add --package agent-fleet egui@=0.32.0
  cargo add --package agent-fleet log@0.4
  ```

  If `=0.32.0` is unavailable or yanked, pin the newest `0.32.x` instead and record the exact version in the PR description. Do **not** silently float to `0.33+`.

  Then confirm — do not assume — the five API points this phase depends on, against the *pinned* docs:

  ```bash
  cargo doc --package egui --no-deps --open   # or: cargo tree -p egui | head -1 && rustdoc via docs.rs for the pinned version
  ```

  Record a yes/no for each in the PR description:

  | # | API | Expected on 0.32 | If it differs |
  |---|---|---|---|
  | 1 | `egui::CornerRadius::same(u8)` | corner radii are `u8` | on ≤0.30 this is `Rounding::same(f32)`; rename and drop the `as u8` casts |
  | 2 | `epaint::Shadow { offset: [i8;2], blur: u8, spread: u8, color }` | `spread` is **unsigned** | if `spread` is signed, pass `-20` directly instead of the `shrink(20.0)` trick in Task 6 |
  | 3 | `Painter::rect_stroke(rect, cr, stroke, StrokeKind)` | takes a 4th `StrokeKind` arg | on ≤0.30 drop the `StrokeKind` argument |
  | 4 | `FontDefinitions::font_data: BTreeMap<String, Arc<FontData>>` | values are `Arc` | if not `Arc`, drop the `Arc::new(...)` wrapper in Step 4 |
  | 5 | `Ui::new_child(UiBuilder)` and `UiBuilder::new().max_rect(..).layout(..)` | present | on ≤0.28 use `ui.child_ui(rect, layout, None)` |

  **The `spread` one is the trap.** DESIGN.md §5 literally suggests `Shadow { spread: -20 }`, which does not compile on 0.31+. Task 6 works around it; confirming the type here is what tells you whether the workaround is needed.

- [ ] **Step 2: Vendor the three IBM Plex faces plus their licence**

  §2.6 lists Sans 600, Mono 400 and Mono 600 as the only weights the design uses — Sans 400 appears nowhere. Vendor exactly three files.

  ```bash
  mkdir -p /home/fxxx/projects/agent-fleet/agent-fleet/assets/fonts
  cd /home/fxxx/projects/agent-fleet/agent-fleet/assets/fonts
  # Preferred: the system package, if present
  fc-list | grep -i "IBM Plex" | head
  # e.g. cp /usr/share/fonts/truetype/ibm-plex/IBMPlexSans-SemiBold.ttf .
  #      cp /usr/share/fonts/truetype/ibm-plex/IBMPlexMono-Regular.ttf .
  #      cp /usr/share/fonts/truetype/ibm-plex/IBMPlexMono-SemiBold.ttf .
  # Otherwise download the TrueType bundle from https://github.com/IBM/plex/releases
  # and extract only those three files.
  ls -l
  ```

  Required result — exactly these four files:

  ```
  IBMPlexSans-SemiBold.ttf
  IBMPlexMono-Regular.ttf
  IBMPlexMono-SemiBold.ttf
  LICENSE-IBMPlex.txt        # SIL Open Font License 1.1, copied verbatim from the release
  ```

  IBM Plex is OFL and redistributable; the licence file is what makes vendoring it legitimate. Verify each `.ttf` is non-empty and is really TrueType:

  ```bash
  file *.ttf && du -b *.ttf
  ```

  Expected: three lines of `TrueType Font data`, each well over 100 kB.

- [ ] **Step 3: Create the `ui` module and hang it off the library**

  Create `agent-fleet/src/ui/mod.rs`:

  ```rust
  //! The egui panel. Everything visual lives under here.
  //!
  //! Layering: `theme` (tokens) -> `text` (measurement) -> `row` (one session)
  //! -> `panel` (chrome) -> `app` (viewport + wiring). Nothing below `app`
  //! touches the filesystem, the clock, or the roster.

  pub mod theme;
  ```

  Add to `agent-fleet/src/lib.rs`:

  ```rust
  pub mod ui;
  ```

- [ ] **Step 4: Transcribe DESIGN.md §3 into `theme.rs`, then complete it from §2**

  Create `agent-fleet/src/ui/theme.rs`. The first block is DESIGN.md §3 **verbatim** — same names, same values, same order. The second block adds the §2.7 metrics the §3 sketch does not spell out. The third is font registration.

  ```rust
  //! Design tokens, transcribed from `docs/design/DESIGN.md`.
  //!
  //! §3 of that document is the contract this file implements: **every colour and
  //! metric lives here, and no widget may hardcode a value that exists in
  //! `Theme`.** The sRGB values in §2 were generated by `render.py --tokens` and
  //! verified against the pixels Chrome painted — worst channel delta 0. They are
  //! not approximations. Do not "improve" them.

  use egui::{Color32, FontFamily, FontId};
  use fleet_core::SessionState;

  pub struct Theme;

  impl Theme {
      // ---- surfaces (§2.2) ----
      pub const PANEL_BG: Color32 = Color32::from_rgb(0x11, 0x13, 0x15);
      pub const PANEL_BORDER: Color32 = Color32::from_rgb(0x2D, 0x31, 0x37);
      pub const HEADER_RULE: Color32 = Color32::from_rgb(0x24, 0x27, 0x2B);
      pub const ROW_RULE: Color32 = Color32::from_rgb(0x1B, 0x1D, 0x21);
      pub const ROW_HOVER: Color32 = Color32::from_rgb(0x16, 0x18, 0x1C);
      pub const SPINNER_TRACK: Color32 = Color32::from_rgb(0x37, 0x3B, 0x40);

      // ---- text ramp (§2.3) ----
      pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEB);
      pub const TEXT_STEP: Color32 = Color32::from_rgb(0x9F, 0xA5, 0xAE);
      pub const TEXT_DIM: Color32 = Color32::from_rgb(0x60, 0x63, 0x69);

      // ---- header controls (§2.4) ----
      pub const SEG_BORDER: Color32 = Color32::from_rgb(0x30, 0x33, 0x38);
      pub const SEG_ON_BG: Color32 = Color32::from_rgb(0x34, 0x38, 0x3E);
      pub const SEG_ON_FG: Color32 = Color32::from_rgb(0xF0, 0xF2, 0xF4);
      pub const BADGE_FG: Color32 = Color32::from_rgb(0xFF, 0xA8, 0x9F);
      pub const BADGE_SRC: Color32 = Color32::from_rgb(0xF0, 0x56, 0x53);

      // ---- geometry (§2.7) ----
      pub const PANEL_W: f32 = 320.0;
      pub const RADIUS: f32 = 13.0;
      pub const PAD_X: f32 = 16.0;
      pub const ROW_PAD_Y: f32 = 12.0;
      pub const HEADER_PAD_Y: f32 = 14.0;
      pub const GUTTER: f32 = 12.0;
      pub const GUTTER_GAP: f32 = 11.0;
      pub const LINE_GAP: f32 = 3.0;

      // ---- derived alphas (§2.5) ----
      pub const A_ALERT: u8 = 23; // color-mix 9%
      pub const A_PILL: u8 = 38; // color-mix 15%
      pub const A_BADGE: u8 = 51; // color-mix 20%

      pub fn tint(c: Color32, a: u8) -> Color32 {
          Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
      }

      // ================================================================
      // Below: §2.7 metrics the §3 sketch does not enumerate, plus the
      // numbers behind the CSS the §5 translation table hands over.
      // ================================================================

      pub const BORDER_W: f32 = 1.0;
      pub const RULE_W: f32 = 1.0;
      /// `.dc.html`: the header's left flex group is `gap:9px`.
      pub const TITLE_GAP: f32 = 9.0;
      /// name<->pill and cwd<->elapsed, both `gap:8px`.
      pub const ROW_GAP_X: f32 = 8.0;

      // marker
      pub const DOT_D: f32 = 9.0;
      /// The 12px marker box with `inset:-2px` on every side.
      pub const RING_D: f32 = 16.0;
      pub const RING_W: f32 = 1.0;
      /// CSS `opacity:.5`. Measured blend over the Blocked tint: #8A3737.
      pub const RING_A: u8 = 128;
      /// §2.7 says 12; the rendered ground truth measures 14.0 outer with a 2.0
      /// stroke, and `screens/*.png` outranks the prose. See deviation D4.
      pub const SPINNER_D: f32 = 14.0;
      pub const SPINNER_W: f32 = 2.0;
      /// `border-top-color` paints a 90° arc; `transform:rotate(135deg)` puts its
      /// centre 135° clockwise from 12 o'clock, i.e. it spans 90°..180°.
      pub const SPINNER_START_DEG: f32 = 90.0;
      pub const SPINNER_SWEEP_DEG: f32 = 90.0;

      // alert overlay
      pub const BAR_W: f32 = 3.0;
      /// Glow (deviation D1). Measured off `1-panel-default.png`: alpha 22/255 at
      /// the row edge, ~9/255 six points out, zero by sixteen.
      pub const GLOW_H: f32 = 16.0;
      pub const GLOW_MID_H: f32 = 6.0;
      pub const GLOW_A_NEAR: u8 = 22;
      pub const GLOW_A_MID: u8 = 9;

      // pill / badge / segments
      pub const PILL_PAD_X: f32 = 8.0;
      pub const PILL_PAD_Y: f32 = 2.0;
      pub const SEG_PAD_X: f32 = 8.0;
      pub const SEG_PAD_Y: f32 = 3.0;
      pub const SEG_RADIUS: u8 = 7;

      // shadow: `box-shadow: 0 22px 50px -20px rgba(0,0,0,.6)`
      pub const SHADOW_OFFSET_Y: i8 = 22;
      pub const SHADOW_BLUR: u8 = 50;
      pub const SHADOW_SPREAD: f32 = -20.0;
      pub const SHADOW_COLOR: Color32 = Color32::from_black_alpha(153); // .6
      /// Transparent margin reserved around the panel so the shadow is not
      /// clipped by the window edge. The shadow's furthest extent is
      /// `-20 (spread) + 22 (offset) + 25 (half the blur) = 27` below the panel
      /// and 23 above, so 40 clears it with slack while keeping the click-dead
      /// transparent border as small as honestly possible.
      pub const SHADOW_MARGIN: f32 = 40.0;
  }

  // ---- typography (§2.6) ----

  pub const F_SANS: &str = "plex-sans";
  pub const F_MONO: &str = "plex-mono";
  pub const F_MONO_B: &str = "plex-mono-bold";

  pub const S_TITLE: f32 = 13.0; // header title, Sans 600
  pub const S_BADGE: f32 = 10.5; // "N need you", Mono 600
  pub const S_SEG: f32 = 10.0; // L / R, Mono 400
  pub const S_NAME: f32 = 13.0; // session name, Sans 600
  pub const S_PILL: f32 = 10.0; // state pill, Sans 600
  pub const S_STEP: f32 = 11.0; // step line, Mono 400
  pub const S_META: f32 = 10.5; // cwd + elapsed, Mono 400

  pub fn sans(size: f32) -> FontId {
      FontId::new(size, FontFamily::Name(F_SANS.into()))
  }
  pub fn mono(size: f32) -> FontId {
      FontId::new(size, FontFamily::Name(F_MONO.into()))
  }
  pub fn mono_b(size: f32) -> FontId {
      FontId::new(size, FontFamily::Name(F_MONO_B.into()))
  }

  /// Register the vendored faces. §2.6: bundled, never fetched, never fontconfig.
  ///
  /// egui's own built-ins stay installed as a *fallback* so a stray CJK or emoji
  /// glyph in a transcript step renders as a glyph rather than tofu. Plex is
  /// inserted at the front of every family, so it always wins for text the design
  /// covers. Nothing here reaches the system font stack.
  pub fn install_fonts(ctx: &egui::Context) {
      use std::sync::Arc;

      let mut fonts = egui::FontDefinitions::default();

      for (key, bytes) in [
          (
              F_SANS,
              &include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf")[..],
          ),
          (
              F_MONO,
              &include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf")[..],
          ),
          (
              F_MONO_B,
              &include_bytes!("../../assets/fonts/IBMPlexMono-SemiBold.ttf")[..],
          ),
      ] {
          fonts
              .font_data
              .insert(key.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
          fonts
              .families
              .insert(FontFamily::Name(key.into()), vec![key.to_owned()]);
      }

      // Make the built-in families resolve to Plex too, so any egui-internal
      // widget we do not paint ourselves still matches the design.
      fonts
          .families
          .entry(FontFamily::Proportional)
          .or_default()
          .insert(0, F_SANS.to_owned());
      fonts
          .families
          .entry(FontFamily::Monospace)
          .or_default()
          .insert(0, F_MONO.to_owned());

      ctx.set_fonts(fonts);
  }

  /// The single place `SessionState` maps to a colour.
  ///
  /// DESIGN.md §3 sketches this as an inherent `impl SessionState`. That is not
  /// possible: `SessionState` belongs to `fleet-core`, which §5 requires stay
  /// painting-free, and the orphan rule forbids an inherent impl from here. A
  /// local trait gives the identical call site. `label()` and `needs_attention()`
  /// already exist on the core type; only `color()` is added. (Deviation D3.)
  pub trait StateVisuals {
      fn color(self) -> Color32;
  }

  impl StateVisuals for SessionState {
      fn color(self) -> Color32 {
          match self {
              SessionState::Busy => Color32::from_rgb(0x66, 0xC7, 0xA0),
              SessionState::Idle => Color32::from_rgb(0x7D, 0x80, 0x86),
              SessionState::Done => Color32::from_rgb(0xE7, 0xB5, 0x51),
              SessionState::Blocked => Color32::from_rgb(0xF0, 0x56, 0x53),
              SessionState::Stalled => Color32::from_rgb(0xE7, 0xB5, 0x51),
              SessionState::Failed => Color32::from_rgb(0xE6, 0x43, 0x43),
          }
      }
  }
  ```

- [ ] **Step 5: Lock the tokens down with tests**

  These are not ceremony. A one-digit typo in a hex constant is invisible in review and obvious only in a screenshot diff three tasks later. Append to `theme.rs`:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;

      fn hex(c: Color32) -> String {
          format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
      }

      #[test]
      fn state_colours_are_exactly_the_design_tokens() {
          // DESIGN.md §2.1, and fidelity checklist item 2.
          assert_eq!(hex(SessionState::Busy.color()), "#66C7A0");
          assert_eq!(hex(SessionState::Idle.color()), "#7D8086");
          assert_eq!(hex(SessionState::Done.color()), "#E7B551");
          assert_eq!(hex(SessionState::Blocked.color()), "#F05653");
          assert_eq!(hex(SessionState::Stalled.color()), "#E7B551");
          assert_eq!(hex(SessionState::Failed.color()), "#E64343");
      }

      #[test]
      fn done_and_stalled_share_a_colour_but_blocked_and_failed_do_not() {
          // §2.1 is explicit about both halves of this.
          assert_eq!(SessionState::Done.color(), SessionState::Stalled.color());
          assert_ne!(SessionState::Blocked.color(), SessionState::Failed.color());
      }

      #[test]
      fn every_attention_state_is_saturated_and_every_calm_one_is_not() {
          // A cheap structural guard: the four attention states must be visibly
          // coloured, Idle must be the neutral grey.
          for s in [
              SessionState::Done,
              SessionState::Blocked,
              SessionState::Stalled,
              SessionState::Failed,
          ] {
              assert!(s.needs_attention(), "{s:?}");
              let c = s.color();
              let spread = c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b());
              assert!(spread > 60, "{s:?} is not saturated: {}", hex(c));
          }
          let idle = SessionState::Idle.color();
          let spread = idle.r().max(idle.g()).max(idle.b()) - idle.r().min(idle.g()).min(idle.b());
          assert!(spread < 16, "Idle should read as neutral, got {}", hex(idle));
      }

      #[test]
      fn tint_composites_to_the_values_measured_off_the_screenshots() {
          // Alert tint of a Blocked row over PANEL_BG is #25191A in
          // screens/1-panel-default.png. Reproduce that blend here.
          let over = |fg: Color32, a: u8, bg: Color32| -> String {
              let f = a as f32 / 255.0;
              let mix = |x: u8, y: u8| (x as f32 * f + y as f32 * (1.0 - f)).round() as u8;
              format!(
                  "#{:02X}{:02X}{:02X}",
                  mix(fg.r(), bg.r()),
                  mix(fg.g(), bg.g()),
                  mix(fg.b(), bg.b())
              )
          };
          let blocked = SessionState::Blocked.color();
          assert_eq!(over(blocked, Theme::A_ALERT, Theme::PANEL_BG), "#25191A");
          // Pill background sits on top of that tint: #432222.
          let tinted = Color32::from_rgb(0x25, 0x19, 0x1A);
          assert_eq!(over(blocked, Theme::A_PILL, tinted), "#432222");
          // Header badge over the plain panel background: #3D2021.
          assert_eq!(over(Theme::BADGE_SRC, Theme::A_BADGE, Theme::PANEL_BG), "#3D2021");
          // Unacked ring, 50% over the tint: #8A3737.
          assert_eq!(over(blocked, Theme::RING_A, tinted), "#8A3737");
      }

      #[test]
      fn tint_preserves_rgb_and_sets_only_alpha() {
          let c = Color32::from_rgb(0x12, 0x34, 0x56);
          let t = Theme::tint(c, 23);
          assert_eq!((t.r(), t.g(), t.b()), (0x12, 0x34, 0x56));
          assert_eq!(t.a(), 23);
      }

      #[test]
      fn the_shadow_margin_actually_clears_the_shadow() {
          // 0 22px 50px -20px: furthest reach is spread + offset + blur/2.
          let blur_half = Theme::SHADOW_BLUR as f32 / 2.0;
          let below = Theme::SHADOW_SPREAD.abs() * -1.0 + Theme::SHADOW_OFFSET_Y as f32 + blur_half;
          let above = Theme::SHADOW_SPREAD.abs() * -1.0 - Theme::SHADOW_OFFSET_Y as f32 + blur_half;
          assert!(Theme::SHADOW_MARGIN > below, "margin clips the bottom of the shadow");
          assert!(Theme::SHADOW_MARGIN > above.abs(), "margin clips the top of the shadow");
      }

      #[test]
      fn the_default_panel_width_matches_the_design_token() {
          // config.panel.width is what the code actually uses; PANEL_W is the
          // design default. If these ever drift, the screenshots stop matching.
          assert_eq!(crate::config::Config::default().panel.width, Theme::PANEL_W);
      }

      #[test]
      fn the_vendored_faces_cover_every_glyph_the_design_uses() {
          let ctx = egui::Context::default();
          install_fonts(&ctx);
          let _ = ctx.run(egui::RawInput::default(), |_| {});
          // The ellipsis, the middot in "Finished · 12 files changed", and the
          // em-dash Idle rows show for their step.
          for (family, sample) in [(mono(11.0), "…·—"), (sans(13.0), "…·—")] {
              let w = ctx.fonts(|f| {
                  f.layout_no_wrap(sample.to_owned(), family.clone(), Color32::WHITE)
                      .size()
                      .x
              });
              assert!(w > 0.0, "no glyphs for {sample:?} in {family:?}");
          }
      }
  }
  ```

- [ ] **Step 6: Green the task**

  ```bash
  cargo test -p agent-fleet ui::theme
  cargo clippy --workspace -- -D warnings
  ```

  Expected: 8 passed. If `the_default_panel_width_matches_the_design_token` fails, Phase 1's default is wrong, not this file — fix it there.

---

### Task 2: `text.rs` — elision, elapsed, and the two display substitutions

egui has no `text-overflow: ellipsis` and no `M:SS` formatter. All four helpers here are pure given a `Fonts`, so all four are unit-tested with real assertions. Strict TDD: tests first, watch them fail, then implement.

**Files:** `agent-fleet/src/ui/text.rs`, `agent-fleet/src/ui/mod.rs`

**Interfaces:**

```
Consumes:  egui::epaint::text::Fonts, egui::FontId
           fleet_core::Millis                                     (Phase 1)
           agent_fleet::ui::theme::{install_fonts, mono, sans}    (Task 1)

Produces:  agent_fleet::ui::text::text_width(&Fonts, &str, &FontId) -> f32
           agent_fleet::ui::text::elide(&Fonts, &str, &FontId, f32) -> String
           agent_fleet::ui::text::fmt_elapsed(Millis) -> String
           agent_fleet::ui::text::step_or_dash(&str) -> &str
           agent_fleet::ui::text::tilde(&str, &str) -> String
           agent_fleet::ui::text::{ELLIPSIS, EM_DASH}
```

- [ ] **Step 1: Write the failing tests**

  Create `agent-fleet/src/ui/text.rs` containing only this test module:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use crate::ui::theme::{self, install_fonts};

      /// A headless `Context` with the real vendored faces installed. One no-op
      /// pass guarantees the font atlas exists regardless of egui version.
      fn ctx() -> egui::Context {
          let ctx = egui::Context::default();
          install_fonts(&ctx);
          let _ = ctx.run(egui::RawInput::default(), |_| {});
          ctx
      }

      #[test]
      fn text_that_fits_is_returned_untouched() {
          let ctx = ctx();
          let f = theme::mono(theme::S_META);
          ctx.fonts(|fonts| {
              assert_eq!(elide(fonts, "~/work/etl", &f, 500.0), "~/work/etl");
          });
      }

      #[test]
      fn text_that_does_not_fit_is_cut_and_gains_an_ellipsis() {
          let ctx = ctx();
          let f = theme::mono(theme::S_META);
          let long = "/home/fxxx/projects/agent-fleet/crates/agent-fleet/src/ui";
          ctx.fonts(|fonts| {
              let got = elide(fonts, long, &f, 120.0);
              assert!(got.ends_with(ELLIPSIS), "no ellipsis: {got:?}");
              assert!(got.len() < long.len(), "nothing was cut: {got:?}");
              assert!(
                  long.starts_with(got.trim_end_matches(ELLIPSIS)),
                  "cut text is not a prefix of the input: {got:?}"
              );
              assert!(
                  text_width(fonts, &got, &f) <= 120.0,
                  "result overruns: {} > 120",
                  text_width(fonts, &got, &f)
              );
          });
      }

      #[test]
      fn the_cut_is_maximal_one_more_character_would_overrun() {
          let ctx = ctx();
          let f = theme::mono(theme::S_META);
          let long = "~/projects/claude-overlay/src/ui/panel.rs";
          ctx.fonts(|fonts| {
              let got = elide(fonts, long, &f, 100.0);
              let kept = got.trim_end_matches(ELLIPSIS);
              let n = kept.chars().count();
              let one_more: String = long.chars().take(n + 1).collect();
              let candidate = format!("{one_more}{ELLIPSIS}");
              assert!(
                  text_width(fonts, &candidate, &f) > 100.0,
                  "binary search stopped early: {candidate:?} would still have fit"
              );
          });
      }

      #[test]
      fn multibyte_text_never_panics_and_always_cuts_on_a_char_boundary() {
          let ctx = ctx();
          let f = theme::mono(theme::S_STEP);
          let s = "Réfactoring ünïcödé — 日本語のパス/very/long/tail";
          ctx.fonts(|fonts| {
              for w in [0.0, 1.0, 7.0, 23.5, 60.0, 140.0, 1000.0] {
                  let got = elide(fonts, s, &f, w);
                  // The only contract that matters: it is valid UTF-8 that we
                  // built from a prefix, and it never exceeds the budget.
                  let kept = got.trim_end_matches(ELLIPSIS);
                  assert!(
                      s.starts_with(kept),
                      "w={w}: {kept:?} is not a prefix of the input"
                  );
                  if !got.is_empty() {
                      assert!(text_width(fonts, &got, &f) <= w.max(0.0) + 0.01, "w={w}");
                  }
              }
          });
      }

      #[test]
      fn a_budget_too_small_for_the_ellipsis_itself_yields_nothing() {
          let ctx = ctx();
          let f = theme::mono(theme::S_META);
          ctx.fonts(|fonts| {
              assert_eq!(elide(fonts, "anything at all", &f, 0.0), "");
          });
      }

      #[test]
      fn an_empty_input_stays_empty() {
          let ctx = ctx();
          let f = theme::mono(theme::S_META);
          ctx.fonts(|fonts| {
              assert_eq!(elide(fonts, "", &f, 50.0), "");
              assert_eq!(elide(fonts, "", &f, 0.0), "");
          });
      }

      #[test]
      fn elapsed_is_m_ss_under_an_hour_then_n_h() {
          // DESIGN.md §6: "M:SS under an hour, then Nh". The mockup strings
          // 0:08 / 0:34 / 4:02 / 2:14 / 1h / 3h all have to come out of this.
          assert_eq!(fmt_elapsed(0), "0:00");
          assert_eq!(fmt_elapsed(8_000), "0:08");
          assert_eq!(fmt_elapsed(34_000), "0:34");
          assert_eq!(fmt_elapsed(134_000), "2:14");
          assert_eq!(fmt_elapsed(242_000), "4:02");
          assert_eq!(fmt_elapsed(3_599_999), "59:59");
          assert_eq!(fmt_elapsed(3_600_000), "1h");
          assert_eq!(fmt_elapsed(10_800_000), "3h");
          assert_eq!(fmt_elapsed(43_200_000), "12h");
          assert_eq!(fmt_elapsed(86_400_000), "24h");
      }

      #[test]
      fn elapsed_never_produces_a_single_digit_seconds_field() {
          for ms in (0u64..3_600_000).step_by(9_973) {
              let s = fmt_elapsed(ms);
              if let Some((_, secs)) = s.split_once(':') {
                  assert_eq!(secs.len(), 2, "{ms} -> {s}");
              }
          }
      }

      #[test]
      fn an_empty_step_renders_as_an_em_dash() {
          // screens/2-states.png and 4-quiet.png: Idle rows show "—".
          assert_eq!(step_or_dash(""), EM_DASH);
          assert_eq!(step_or_dash("   "), EM_DASH);
          assert_eq!(step_or_dash("Running test suite…"), "Running test suite…");
      }

      #[test]
      fn home_is_abbreviated_to_a_tilde_and_nothing_else_is() {
          assert_eq!(tilde("/home/fxxx/work/etl", "/home/fxxx"), "~/work/etl");
          assert_eq!(tilde("/home/fxxx", "/home/fxxx"), "~");
          // A prefix match that is not a path boundary must not be rewritten.
          assert_eq!(tilde("/home/fxxxyz/work", "/home/fxxx"), "/home/fxxxyz/work");
          assert_eq!(tilde("/opt/thing", "/home/fxxx"), "/opt/thing");
          // An empty home never rewrites anything.
          assert_eq!(tilde("/home/fxxx/work", ""), "/home/fxxx/work");
          // A trailing slash on home is tolerated.
          assert_eq!(tilde("/home/fxxx/work", "/home/fxxx/"), "~/work");
      }
  }
  ```

- [ ] **Step 2: Run and see them fail**

  ```bash
  cargo test -p agent-fleet ui::text
  ```

  Expected: `cannot find function 'elide' in this scope` and the same for `text_width`, `fmt_elapsed`, `step_or_dash`, `tilde`, `ELLIPSIS`, `EM_DASH`.

- [ ] **Step 3: Implement the helpers**

  Prepend to `agent-fleet/src/ui/text.rs`:

  ```rust
  //! Text measurement and the display-only string transforms.
  //!
  //! egui has no `text-overflow: ellipsis` (DESIGN.md §5) and the panel is 320
  //! points wide with paths that are routinely longer than that, so `elide` is
  //! load-bearing: without it names, steps and cwds run out of the card.
  //!
  //! Everything here is pure given a `Fonts`, which is why it is the one part of
  //! the UI with real unit tests rather than a screenshot diff.

  use egui::epaint::text::Fonts;
  use egui::{Color32, FontId};
  use fleet_core::Millis;

  pub const ELLIPSIS: &str = "…";
  pub const EM_DASH: &str = "—";

  /// Laid-out width of `s` in points. The colour is irrelevant to metrics.
  pub fn text_width(fonts: &Fonts, s: &str, font: &FontId) -> f32 {
      fonts
          .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
          .size()
          .x
  }

  /// The longest prefix of `s` that, with `…` appended, still fits `max_w`.
  ///
  /// Returns `s` unchanged when it already fits, and `""` when even the ellipsis
  /// alone does not. Binary search over character starts — never byte offsets —
  /// so multibyte input cannot produce an invalid slice.
  pub fn elide(fonts: &Fonts, s: &str, font: &FontId, max_w: f32) -> String {
      if s.is_empty() {
          return String::new();
      }
      if text_width(fonts, s, font) <= max_w {
          return s.to_owned();
      }

      let starts: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
      let cand = |k: usize| format!("{}{}", &s[..starts[k]], ELLIPSIS);

      // k = 0 is the ellipsis on its own. If that does not fit, nothing does.
      if text_width(fonts, &cand(0), font) > max_w {
          return String::new();
      }

      // Largest k in 0..=len-1 with `fits(k)`. `fits` is monotone decreasing
      // because glyph advances are non-negative. k = len is not a candidate:
      // the whole string was already ruled out above.
      let (mut lo, mut hi) = (0usize, starts.len() - 1);
      while lo < hi {
          let mid = (lo + hi + 1) / 2; // >= 1 whenever lo < hi, so `mid - 1` is safe
          if text_width(fonts, &cand(mid), font) <= max_w {
              lo = mid;
          } else {
              hi = mid - 1;
          }
      }
      cand(lo)
  }

  /// `M:SS` under an hour, `Nh` at or beyond it. DESIGN.md §6.
  ///
  /// The mockup shows `12m` for a twelve-minute row; that is a hardcoded demo
  /// string and the §6 ruling supersedes it — twelve minutes renders `12:00`.
  pub fn fmt_elapsed(ms: Millis) -> String {
      let secs = ms / 1000;
      if secs < 3600 {
          format!("{}:{:02}", secs / 60, secs % 60)
      } else {
          format!("{}h", secs / 3600)
      }
  }

  /// Idle sessions have no current step; the design shows an em-dash.
  pub fn step_or_dash(step: &str) -> &str {
      if step.trim().is_empty() {
          EM_DASH
      } else {
          step
      }
  }

  /// Display-only `$HOME` -> `~`. The design shows `~/work/api-gateway`;
  /// `Row.cwd` is absolute. Only rewrites on a path boundary, so `/home/fxxxyz`
  /// is left alone. (Deviation D8.)
  pub fn tilde(cwd: &str, home: &str) -> String {
      let home = home.trim_end_matches('/');
      if home.is_empty() {
          return cwd.to_owned();
      }
      if cwd == home {
          return "~".to_owned();
      }
      match cwd.strip_prefix(home) {
          Some(rest) if rest.starts_with('/') => format!("~{rest}"),
          _ => cwd.to_owned(),
      }
  }
  ```

  Add to `agent-fleet/src/ui/mod.rs`:

  ```rust
  pub mod text;
  ```

- [ ] **Step 4: Run and see them pass**

  ```bash
  cargo test -p agent-fleet ui::text
  cargo clippy --workspace -- -D warnings
  ```

  Expected: 10 passed. If `the_cut_is_maximal…` fails, the binary search bound is wrong — the classic error is using `(lo + hi) / 2` instead of `(lo + hi + 1) / 2`, which stalls one character short.

---

### Task 3: `RowLayout` — the row's geometry, as a pure function

Where every element sits inside a row is arithmetic, not painting. Isolating it means the layout can be asserted against the measured screenshot values without a window, and the painting code in Task 4 becomes a straight transcription with no arithmetic in it.

**Files:** `agent-fleet/src/ui/row.rs`, `agent-fleet/src/ui/mod.rs`

**Interfaces:**

```
Consumes:  agent_fleet::ui::theme::Theme                          (Task 1)

Produces:  agent_fleet::ui::row::RowLayout { height, marker_cx, content_x,
                                             content_w, content_top,
                                             line1_h, line2_h, line3_h }
           RowLayout::compute(row_w: f32, l1: f32, l2: f32, l3: f32) -> RowLayout
           RowLayout::content_h(&self) -> f32
           RowLayout::marker_cy(&self) -> f32
           RowLayout::line2_top(&self) -> f32
           RowLayout::line3_top(&self) -> f32
```

- [ ] **Step 1: Write the failing tests**

  Create `agent-fleet/src/ui/row.rs` containing only this test module. **The expected numbers are the ones measured off `screens/1-panel-default.png`** — they are not derived from the implementation.

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;

      /// The three line heights Chrome produced for the design's font sizes,
      /// measured off screens/1-panel-default.png at 2x DPR:
      /// line 1 (name / pill) 17.5, line 2 (step, mono 11) 14.5,
      /// line 3 (cwd / elapsed, mono 10.5) 14.0.
      const L1: f32 = 17.5;
      const L2: f32 = 14.5;
      const L3: f32 = 14.0;

      fn design() -> RowLayout {
          RowLayout::compute(320.0, L1, L2, L3)
      }

      #[test]
      fn the_row_is_exactly_as_tall_as_the_mockup() {
          // 12 + 17.5 + 3 + 14.5 + 3 + 14 + 12 = 76, and the screenshots
          // measure a 76px row with a 1px rule below it (77 pitch).
          assert_eq!(design().height, 76.0);
      }

      #[test]
      fn the_marker_gutter_and_content_column_sit_where_the_design_puts_them() {
          let l = design();
          // Marker centre 22 from the panel's content edge: 16 padding + half
          // of the 12-wide gutter. Measured dot centre: 21.75 (half-pixel AA).
          assert_eq!(l.marker_cx, 22.0);
          // Content starts after the gutter and its 11px gap: 16 + 12 + 11.
          assert_eq!(l.content_x, 39.0);
          // ...and runs to the far padding: 320 - 39 - 16.
          assert_eq!(l.content_w, 265.0);
      }

      #[test]
      fn the_marker_is_centred_on_the_three_line_block_not_the_row() {
          // CSS `align-items:center` on the row's flex container. The block is
          // 52 tall inside 12px padding, so its centre is 38 from the row top —
          // which is also 38 from the bottom only because the padding is equal.
          let l = design();
          assert_eq!(l.content_h(), 52.0);
          assert_eq!(l.marker_cy(), 38.0);
      }

      #[test]
      fn the_three_baselines_are_separated_by_the_three_point_line_gap() {
          let l = design();
          assert_eq!(l.content_top, 12.0);
          assert_eq!(l.line2_top(), 32.5); // 12 + 17.5 + 3
          assert_eq!(l.line3_top(), 50.0); // 32.5 + 14.5 + 3
          // The last line ends exactly on the bottom padding.
          assert_eq!(l.line3_top() + l.line3_h + 12.0, l.height);
      }

      #[test]
      fn a_narrower_panel_only_shrinks_the_content_column() {
          let narrow = RowLayout::compute(240.0, L1, L2, L3);
          assert_eq!(narrow.height, design().height);
          assert_eq!(narrow.marker_cx, design().marker_cx);
          assert_eq!(narrow.content_x, design().content_x);
          assert_eq!(narrow.content_w, 185.0); // 240 - 39 - 16
      }

      #[test]
      fn an_absurdly_narrow_panel_clamps_to_zero_rather_than_going_negative() {
          // A negative width would produce a backwards Rect and an elide budget
          // that makes `elide` return "" forever. Clamp instead.
          let tiny = RowLayout::compute(20.0, L1, L2, L3);
          assert_eq!(tiny.content_w, 0.0);
      }

      #[test]
      fn taller_fonts_grow_the_row_and_move_the_marker_down_with_it() {
          let big = RowLayout::compute(320.0, 24.0, 20.0, 19.0);
          assert_eq!(big.height, 24.0 + 24.0 + 3.0 + 20.0 + 3.0 + 19.0);
          assert_eq!(big.content_h(), 69.0);
          assert_eq!(big.marker_cy(), 12.0 + 34.5);
      }
  }
  ```

- [ ] **Step 2: Run and see them fail**

  ```bash
  cargo test -p agent-fleet ui::row
  ```

  Expected: `cannot find type 'RowLayout' in this scope`, seven times.

- [ ] **Step 3: Implement `RowLayout`**

  Prepend to `agent-fleet/src/ui/row.rs`:

  ```rust
  //! One session row: marker gutter, then three tight lines.
  //!
  //! Anatomy (DESIGN.md §4, `1-panel-default.png`):
  //!
  //! ```text
  //!  |<-16->|<-12->|<-11->|<---------------- content ---------------->|<-16->|
  //!  |      |  ()  |      | api-gateway                     [Blocked] |      |  line 1
  //!  |      |      |      | Allow  rm -rf build/  ?                   |      |  line 2
  //!  |      |      |      | ~/work/api-gateway                   0:08 |      |  line 3
  //! ```
  //!
  //! All of that is arithmetic, so it lives here as a pure function and is
  //! asserted against the pixels rather than eyeballed.

  use crate::ui::theme::Theme;

  #[derive(Clone, Copy, PartialEq, Debug)]
  pub struct RowLayout {
      /// Row height *excluding* the 1px rule beneath it.
      pub height: f32,
      /// Marker centre, x, relative to the row's left edge.
      pub marker_cx: f32,
      /// Content column left edge, relative to the row's left edge.
      pub content_x: f32,
      /// Content column width. Never negative.
      pub content_w: f32,
      /// Top of line 1, relative to the row's top edge.
      pub content_top: f32,
      pub line1_h: f32,
      pub line2_h: f32,
      pub line3_h: f32,
  }

  impl RowLayout {
      pub fn compute(row_w: f32, line1_h: f32, line2_h: f32, line3_h: f32) -> Self {
          let content_x = Theme::PAD_X + Theme::GUTTER + Theme::GUTTER_GAP;
          let content_h = line1_h + Theme::LINE_GAP + line2_h + Theme::LINE_GAP + line3_h;
          Self {
              height: Theme::ROW_PAD_Y * 2.0 + content_h,
              marker_cx: Theme::PAD_X + Theme::GUTTER / 2.0,
              content_x,
              content_w: (row_w - content_x - Theme::PAD_X).max(0.0),
              content_top: Theme::ROW_PAD_Y,
              line1_h,
              line2_h,
              line3_h,
          }
      }

      pub fn content_h(&self) -> f32 {
          self.line1_h + Theme::LINE_GAP + self.line2_h + Theme::LINE_GAP + self.line3_h
      }

      /// CSS `align-items:center`: the marker centres on the text block.
      pub fn marker_cy(&self) -> f32 {
          self.content_top + self.content_h() / 2.0
      }

      pub fn line2_top(&self) -> f32 {
          self.content_top + self.line1_h + Theme::LINE_GAP
      }

      pub fn line3_top(&self) -> f32 {
          self.line2_top() + self.line2_h + Theme::LINE_GAP
      }
  }
  ```

  Add to `agent-fleet/src/ui/mod.rs`:

  ```rust
  pub mod row;
  ```

- [ ] **Step 4: Run and see them pass**

  ```bash
  cargo test -p agent-fleet ui::row
  ```

  Expected: 7 passed.

---

### Task 4: Paint the row — marker, alert overlay, three lines

This is the first pixel task, so it ends in a screenshot diff rather than an assertion. `3-ack-compare.png` is the one that matters: DESIGN.md §4 calls it "the most important screen for the implementer", because getting the acknowledged/unacknowledged transition wrong makes the panel useless.

**Files:** `agent-fleet/src/ui/row.rs`

**Interfaces:**

```
Consumes:  fleet_core::{Row, SessionState}                        (Phase 1/3)
           agent_fleet::ui::theme::{Theme, StateVisuals, sans, mono, S_*}   (Task 1)
           agent_fleet::ui::text::{elide, fmt_elapsed, step_or_dash, text_width, tilde}  (Task 2)
           agent_fleet::ui::row::RowLayout                        (Task 3)

Produces:  agent_fleet::ui::row::row_ui(&mut egui::Ui, &Row, &str, f32) -> egui::Response
           agent_fleet::ui::row::row_height(&Fonts) -> f32
           agent_fleet::ui::row::empty_ui(&mut egui::Ui)
```

- [ ] **Step 1: Add the line-height probe and the row height**

  Append to `agent-fleet/src/ui/row.rs`:

  ```rust
  use crate::ui::text;
  use crate::ui::theme::{self, StateVisuals};
  use egui::epaint::text::Fonts;
  use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2, vec2};
  use fleet_core::{Row, SessionState};

  /// The three line heights, from the font metrics rather than hardcoded.
  ///
  /// Line 1 is the taller of the name and the pill, because the pill's 2pt
  /// vertical padding usually wins — exactly as the CSS flex line box does.
  fn line_heights(fonts: &Fonts) -> (f32, f32, f32) {
      let name = fonts.row_height(&theme::sans(theme::S_NAME));
      let pill = fonts.row_height(&theme::sans(theme::S_PILL)) + Theme::PILL_PAD_Y * 2.0;
      (
          name.max(pill),
          fonts.row_height(&theme::mono(theme::S_STEP)),
          fonts.row_height(&theme::mono(theme::S_META)),
      )
  }

  /// Row height excluding the rule. Needed by the panel to size the window
  /// before it lays anything out.
  pub fn row_height(fonts: &Fonts) -> f32 {
      let (a, b, c) = line_heights(fonts);
      RowLayout::compute(Theme::PANEL_W, a, b, c).height
  }
  ```

- [ ] **Step 2: Paint the alert overlay — tint, bar, glow**

  DESIGN.md §5: *"`position: absolute; inset: 0` overlay → paint order, not positioning: allocate the row rect, paint tint → bar → glow, then draw content on top."*

  The glow is deviation **D1**. CSS `0 0 22px -8px COLOR` is an outer shadow clipped to outside the border box; measured off `1-panel-default.png` it reaches ~16 points beyond the row edge and peaks at alpha ≈ 22/255 right at the edge. A vertical alpha-gradient mesh reproduces that far more cheaply and more accurately than concentric strokes, and `Color32` is premultiplied so interpolating to alpha 0 is exactly correct. Horizontal spill is irrelevant — the panel clips it, as `overflow:hidden` does in the mockup.

  Append:

  ```rust
  /// A vertical alpha ramp. egui has no gradient fill; a two-triangle mesh with
  /// per-vertex colours is the whole of it.
  fn vgrad(p: &egui::Painter, r: Rect, top: Color32, bottom: Color32) {
      if r.height() <= 0.0 || r.width() <= 0.0 {
          return;
      }
      let mut mesh = egui::epaint::Mesh::default();
      mesh.colored_vertex(r.left_top(), top);
      mesh.colored_vertex(r.right_top(), top);
      mesh.colored_vertex(r.left_bottom(), bottom);
      mesh.colored_vertex(r.right_bottom(), bottom);
      mesh.add_triangle(0, 1, 2);
      mesh.add_triangle(1, 3, 2);
      p.add(Shape::mesh(mesh));
  }

  /// The outer glow (deviation D1), above and below the row.
  ///
  /// Two stops per side, matching the profile measured off the ground truth:
  /// alpha 22 at the row edge, 9 six points out, 0 by sixteen. Rows are painted
  /// in order, so a row's glow washes over its predecessor's content — which is
  /// exactly what the CSS does, later siblings painting above earlier ones.
  fn paint_glow(p: &egui::Painter, row: Rect, c: Color32) {
      let near = Theme::tint(c, Theme::GLOW_A_NEAR);
      let mid = Theme::tint(c, Theme::GLOW_A_MID);
      let gone = Theme::tint(c, 0);
      let (x0, x1) = (row.left(), row.right());
      let band = |y0: f32, y1: f32| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));

      let t = row.top();
      vgrad(p, band(t - Theme::GLOW_H, t - Theme::GLOW_MID_H), gone, mid);
      vgrad(p, band(t - Theme::GLOW_MID_H, t), mid, near);

      let b = row.bottom();
      vgrad(p, band(b, b + Theme::GLOW_MID_H), near, mid);
      vgrad(p, band(b + Theme::GLOW_MID_H, b + Theme::GLOW_H), mid, gone);
  }

  fn paint_alert(p: &egui::Painter, row: Rect, c: Color32) {
      // 9% tint across the whole row, full bleed to the panel edges.
      p.rect_filled(row, CornerRadius::ZERO, Theme::tint(c, Theme::A_ALERT));
      // `box-shadow: inset 3px 0 0 COLOR` is not a shadow — it is a bar.
      p.rect_filled(
          Rect::from_min_size(row.left_top(), vec2(Theme::BAR_W, row.height())),
          CornerRadius::ZERO,
          c,
      );
      paint_glow(p, row, c);
  }
  ```

- [ ] **Step 3: Paint the marker — dot, unacked ring, busy spinner arc**

  Append:

  ```rust
  /// A point on a circle, `deg` measured clockwise from 12 o'clock. egui's y
  /// grows downward, hence the negated cosine.
  fn on_circle(centre: Pos2, r: f32, deg: f32) -> Pos2 {
      let t = deg.to_radians();
      pos2(centre.x + r * t.sin(), centre.y - r * t.cos())
  }

  /// `Busy` gets the spinner arc; everything else gets a 9pt dot, ringed while
  /// it is unacknowledged. A `Stalled` row is *not* `Busy` and so shows a dot —
  /// confirmed against `1-panel-default.png`, where only `claude-overlay-4f`
  /// spins.
  fn paint_marker(p: &egui::Painter, centre: Pos2, row: &Row, spin_deg: f32) {
      let c = row.state.color();
      if row.state == SessionState::Busy {
          let r = (Theme::SPINNER_D - Theme::SPINNER_W) / 2.0;
          p.circle_stroke(centre, r, Stroke::new(Theme::SPINNER_W, Theme::SPINNER_TRACK));
          const SEGMENTS: usize = 16;
          let pts: Vec<Pos2> = (0..=SEGMENTS)
              .map(|i| {
                  let f = i as f32 / SEGMENTS as f32;
                  on_circle(
                      centre,
                      r,
                      Theme::SPINNER_START_DEG + spin_deg + Theme::SPINNER_SWEEP_DEG * f,
                  )
              })
              .collect();
          p.add(Shape::line(pts, Stroke::new(Theme::SPINNER_W, c)));
      } else {
          if row.show_alert {
              p.circle_stroke(
                  centre,
                  (Theme::RING_D - Theme::RING_W) / 2.0,
                  Stroke::new(Theme::RING_W, Theme::tint(c, Theme::RING_A)),
              );
          }
          p.circle_filled(centre, Theme::DOT_D / 2.0, c);
      }
  }
  ```

- [ ] **Step 4: Paint the whole row**

  Append:

  ```rust
  /// One session row. `home` is `$HOME` for the `~` substitution; `spin_deg` is
  /// the spinner's current rotation in degrees (0 when nothing is animating).
  ///
  /// Returns the row's `Response` — `clicked()` on it means *focus the terminal
  /// and acknowledge*. There is deliberately no un-acknowledge (deviation D2).
  pub fn row_ui(ui: &mut egui::Ui, row: &Row, home: &str, spin_deg: f32) -> egui::Response {
      let w = ui.available_width();
      let (l1, l2, l3) = ui.ctx().fonts(line_heights);
      let lay = RowLayout::compute(w, l1, l2, l3);

      let (outer, resp) = ui.allocate_exact_size(vec2(w, lay.height + Theme::RULE_W), Sense::click());
      let rect = Rect::from_min_size(outer.min, vec2(w, lay.height));
      let p = ui.painter().clone();
      let c = row.state.color();

      // --- background layers, beneath the content ---
      if resp.hovered() {
          p.rect_filled(rect, CornerRadius::ZERO, Theme::ROW_HOVER);
      }
      if row.show_alert {
          paint_alert(&p, rect, c);
      }

      paint_marker(
          &p,
          pos2(rect.left() + lay.marker_cx, rect.top() + lay.marker_cy()),
          row,
          spin_deg,
      );

      let x0 = rect.left() + lay.content_x;
      let cw = lay.content_w;

      // --- line 1: name, then the state pill hard against the right edge ---
      let pill_font = theme::sans(theme::S_PILL);
      let label = row.state.label();
      let pill_w =
          ui.ctx().fonts(|f| text::text_width(f, label, &pill_font)) + Theme::PILL_PAD_X * 2.0;
      let pill_rect = Rect::from_min_size(
          pos2(x0 + cw - pill_w, rect.top() + lay.content_top),
          vec2(pill_w, lay.line1_h),
      );
      p.rect_filled(
          pill_rect,
          CornerRadius::same((lay.line1_h / 2.0).round().clamp(0.0, 255.0) as u8),
          Theme::tint(c, Theme::A_PILL),
      );
      let pill_galley = ui
          .ctx()
          .fonts(|f| f.layout_no_wrap(label.to_owned(), pill_font.clone(), c));
      p.galley(pill_rect.center() - pill_galley.size() / 2.0, pill_galley, c);

      let name_font = theme::sans(theme::S_NAME);
      let name_budget = (cw - pill_w - Theme::ROW_GAP_X).max(0.0);
      let name_galley = ui.ctx().fonts(|f| {
          let s = text::elide(f, &row.name, &name_font, name_budget);
          f.layout_no_wrap(s, name_font.clone(), Theme::TEXT)
      });
      p.galley(
          pos2(
              x0,
              rect.top() + lay.content_top + (lay.line1_h - name_galley.size().y) / 2.0,
          ),
          name_galley,
          Theme::TEXT,
      );

      // --- line 2: the current step ---
      let step_font = theme::mono(theme::S_STEP);
      let step_galley = ui.ctx().fonts(|f| {
          let s = text::elide(f, text::step_or_dash(&row.step), &step_font, cw);
          f.layout_no_wrap(s, step_font.clone(), Theme::TEXT_STEP)
      });
      p.galley(
          pos2(x0, rect.top() + lay.line2_top()),
          step_galley,
          Theme::TEXT_STEP,
      );

      // --- line 3: cwd, and elapsed hard against the right edge ---
      let meta_font = theme::mono(theme::S_META);
      let y3 = rect.top() + lay.line3_top();
      let elapsed = text::fmt_elapsed(row.elapsed_ms);
      let el_w = ui.ctx().fonts(|f| text::text_width(f, &elapsed, &meta_font));
      let cwd_galley = ui.ctx().fonts(|f| {
          let s = text::elide(
              f,
              &text::tilde(&row.cwd, home),
              &meta_font,
              (cw - el_w - Theme::ROW_GAP_X).max(0.0),
          );
          f.layout_no_wrap(s, meta_font.clone(), Theme::TEXT_DIM)
      });
      p.galley(pos2(x0, y3), cwd_galley, Theme::TEXT_DIM);
      let el_galley = ui
          .ctx()
          .fonts(|f| f.layout_no_wrap(elapsed, meta_font.clone(), Theme::TEXT_DIM));
      p.galley(
          pos2(x0 + cw - el_galley.size().x, y3),
          el_galley,
          Theme::TEXT_DIM,
      );

      // --- the 1px rule, including under the last row (DESIGN.md §4) ---
      p.rect_filled(
          Rect::from_min_size(pos2(rect.left(), rect.bottom()), vec2(w, Theme::RULE_W)),
          CornerRadius::ZERO,
          Theme::ROW_RULE,
      );

      resp
  }

  /// The design has no empty state (deviation D7). One dim row, same height, so
  /// the card does not collapse to a bare header.
  pub fn empty_ui(ui: &mut egui::Ui) {
      let w = ui.available_width();
      let h = ui.ctx().fonts(row_height);
      let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
      let p = ui.painter().clone();
      let font = theme::mono(theme::S_STEP);
      let g = ui
          .ctx()
          .fonts(|f| f.layout_no_wrap("no sessions".to_owned(), font, Theme::TEXT_DIM));
      p.galley(rect.center() - g.size() / 2.0, g, Theme::TEXT_DIM);
  }
  ```

- [ ] **Step 5: Compile-check before there is anything to look at**

  ```bash
  cargo clippy -p agent-fleet -- -D warnings
  ```

  Expected: clean. Two failures are likely and both are Task 1 Step 1 answers coming home: `rect_filled` rejecting `CornerRadius::ZERO` (pre-0.31 wants `Rounding`), or `Shape::mesh` not existing (older epaint takes the `Mesh` directly). Fix against the pinned version, not against this document.

- [ ] **Step 6: MANUAL VERIFICATION — the alert overlay, against `3-ack-compare.png`**

  This cannot run until Task 7 puts a window on screen. Come back here then, and diff **`docs/design/screens/3-ack-compare.png`** specifically — left panel unacknowledged, right panel acknowledged, identical rows.

  With at least one `Blocked` or `Done` session unacknowledged, confirm all four cues are present *simultaneously* on that row:

  - [ ] A background tint across the full row width, flush to both panel edges (`#25191A` for `Blocked`).
  - [ ] A 3pt bar in the full state colour flush against the row's left edge, running the row's full height.
  - [ ] A soft glow bleeding roughly 16pt above and below the row, brightest at the edge — visible as a warm band straddling the rule between two alert rows, and washing up into the header above the first row.
  - [ ] A ring around the status dot, 16pt outer, at half opacity.

  Then click the row and confirm **all four vanish at once**, leaving only the pill and the dot colour — matching the right-hand panel of `3-ack-compare.png` exactly. If any one of them lingers, the row is reading `show_alert` from the wrong place: it must come from `Row::show_alert`, which `fleet-core` already computes.

  Confirm too that the row does **not** un-acknowledge on a second click (deviation D2).


---

### Task 5: The header — title, `N need you` badge, `L`/`R` edge segment

**Files:** `agent-fleet/src/ui/panel.rs`, `agent-fleet/src/ui/mod.rs`

**Interfaces:**

```
Consumes:  agent_fleet::config::Edge                              (Phase 1)
           agent_fleet::ui::theme::{Theme, sans, mono, mono_b, S_*}   (Task 1)
           agent_fleet::ui::text::text_width                      (Task 2)

Produces:  agent_fleet::ui::panel::HeaderAction { None, SetEdge(Edge) }
           agent_fleet::ui::panel::header_h(&Fonts) -> f32
           agent_fleet::ui::panel::header_ui(&mut egui::Ui, usize, Edge) -> HeaderAction
```

- [ ] **Step 1: Write the header**

  Create `agent-fleet/src/ui/panel.rs`:

  ```rust
  //! The panel's chrome: the card, the header, and the row list.
  //!
  //! Header anatomy (DESIGN.md §4, `1-panel-default.png`):
  //!
  //! ```text
  //!  |<-16->| agent-fleet  (3 need you)              [ L | R ] |<-16->|
  //!  ------------------------------------------------------------------ 1px header_rule
  //! ```
  //!
  //! Left group is `gap:9px`; the segmented control is right-aligned; the whole
  //! band is 14pt padded top and bottom (48 tall, measured).

  use crate::config::Edge;
  use crate::ui::row::{empty_ui, row_height, row_ui};
  use crate::ui::text;
  use crate::ui::theme::{self, Theme};
  use egui::epaint::text::Fonts;
  use egui::{CornerRadius, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
  use fleet_core::{Row, SessionId};

  #[derive(Clone, Copy, PartialEq, Eq, Debug)]
  pub enum HeaderAction {
      None,
      SetEdge(Edge),
  }

  /// Header height excluding its 1px rule. Measured target: 48.
  ///
  /// The segmented control is the tallest thing in the band — 10pt text plus 3pt
  /// padding plus a 1px border on each side — so it, not the title, sets it.
  pub fn header_h(fonts: &Fonts) -> f32 {
      let title = fonts.row_height(&theme::sans(theme::S_TITLE));
      let badge = fonts.row_height(&theme::mono_b(theme::S_BADGE)) + Theme::PILL_PAD_Y * 2.0;
      let seg = fonts.row_height(&theme::mono(theme::S_SEG))
          + Theme::SEG_PAD_Y * 2.0
          + Theme::BORDER_W * 2.0;
      Theme::HEADER_PAD_Y * 2.0 + title.max(badge).max(seg)
  }

  pub fn header_ui(ui: &mut egui::Ui, attention: usize, edge: Edge) -> HeaderAction {
      let w = ui.available_width();
      let h = ui.ctx().fonts(header_h);
      let (outer, _) = ui.allocate_exact_size(vec2(w, h + Theme::RULE_W), Sense::hover());
      let band = Rect::from_min_size(outer.min, vec2(w, h));
      let p = ui.painter().clone();
      let mid = band.center().y;

      // --- title, Sans 13/600 ---
      let title_font = theme::sans(theme::S_TITLE);
      let title = ui.ctx().fonts(|f| {
          f.layout_no_wrap("agent-fleet".to_owned(), title_font.clone(), Theme::TEXT)
      });
      let title_w = title.size().x;
      let title_h = title.size().y;
      p.galley(
          pos2(band.left() + Theme::PAD_X, mid - title_h / 2.0),
          title,
          Theme::TEXT,
      );

      // --- badge, iff something unacknowledged wants you (§7 item 10) ---
      if attention > 0 {
          let badge_font = theme::mono_b(theme::S_BADGE);
          let g = ui.ctx().fonts(|f| {
              f.layout_no_wrap(
                  format!("{attention} need you"),
                  badge_font.clone(),
                  Theme::BADGE_FG,
              )
          });
          let bw = g.size().x + Theme::PILL_PAD_X * 2.0;
          let bh = g.size().y + Theme::PILL_PAD_Y * 2.0;
          let br = Rect::from_min_size(
              pos2(
                  band.left() + Theme::PAD_X + title_w + Theme::TITLE_GAP,
                  mid - bh / 2.0,
              ),
              vec2(bw, bh),
          );
          p.rect_filled(
              br,
              CornerRadius::same((bh / 2.0).round().clamp(0.0, 255.0) as u8),
              Theme::tint(Theme::BADGE_SRC, Theme::A_BADGE),
          );
          p.galley(br.center() - g.size() / 2.0, g, Theme::BADGE_FG);
      }

      // --- the L/R segmented control, right-aligned ---
      let seg_font = theme::mono(theme::S_SEG);
      let (seg_w, seg_h) = ui.ctx().fonts(|f| {
          let ch = text::text_width(f, "L", &seg_font).max(text::text_width(f, "R", &seg_font));
          (
              ch + Theme::SEG_PAD_X * 2.0,
              f.row_height(&seg_font) + Theme::SEG_PAD_Y * 2.0,
          )
      });
      let group = Rect::from_min_size(
          pos2(
              band.right() - Theme::PAD_X - (seg_w * 2.0 + Theme::BORDER_W * 2.0),
              mid - (seg_h + Theme::BORDER_W * 2.0) / 2.0,
          ),
          vec2(seg_w * 2.0 + Theme::BORDER_W * 2.0, seg_h + Theme::BORDER_W * 2.0),
      );
      let inner = group.shrink(Theme::BORDER_W);
      let cr = CornerRadius::same(Theme::SEG_RADIUS);
      let cells = [
          (
              Rect::from_min_size(inner.min, vec2(seg_w, seg_h)),
              Edge::Left,
              "L",
          ),
          (
              Rect::from_min_size(pos2(inner.left() + seg_w, inner.top()), vec2(seg_w, seg_h)),
              Edge::Right,
              "R",
          ),
      ];

      let mut action = HeaderAction::None;
      for (cell, which, label) in cells {
          let on = edge == which;
          if on {
              // CSS `overflow:hidden` on the group: the active segment's fill is
              // rounded only where it touches the group's corner. Clipping the
              // group-sized rounded rect to the cell reproduces that exactly.
              p.with_clip_rect(cell)
                  .rect_filled(group, cr, Theme::SEG_ON_BG);
          }
          let fg = if on { Theme::SEG_ON_FG } else { Theme::TEXT_DIM };
          let g = ui
              .ctx()
              .fonts(|f| f.layout_no_wrap(label.to_owned(), seg_font.clone(), fg));
          p.galley(cell.center() - g.size() / 2.0, g, fg);

          let resp = ui.interact(cell, ui.id().with(("edge-seg", label)), Sense::click());
          if resp.clicked() && !on {
              action = HeaderAction::SetEdge(which);
          }
      }
      p.rect_stroke(
          group,
          cr,
          Stroke::new(Theme::BORDER_W, Theme::SEG_BORDER),
          StrokeKind::Inside,
      );

      // --- the 1px rule below the header ---
      p.rect_filled(
          Rect::from_min_size(pos2(band.left(), band.bottom()), vec2(w, Theme::RULE_W)),
          CornerRadius::ZERO,
          Theme::HEADER_RULE,
      );

      action
  }
  ```

  Add to `agent-fleet/src/ui/mod.rs`:

  ```rust
  pub mod panel;
  ```

- [ ] **Step 2: Assert the one part of the header that is arithmetic**

  Append to `panel.rs`:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;
      use crate::ui::theme::install_fonts;

      fn ctx() -> egui::Context {
          let ctx = egui::Context::default();
          install_fonts(&ctx);
          let _ = ctx.run(egui::RawInput::default(), |_| {});
          ctx
      }

      #[test]
      fn the_header_is_about_forty_eight_points_tall() {
          // Measured off screens/1-panel-default.png: 48. egui's font metrics
          // differ slightly from Chrome's line boxes, so allow 2 points either
          // way — anything outside that is a padding or token error, not
          // rounding.
          let h = ctx().fonts(header_h);
          assert!((h - 48.0).abs() <= 2.0, "header height {h}, expected ~48");
      }

      #[test]
      fn a_row_is_about_seventy_six_points_tall() {
          let h = ctx().fonts(row_height);
          assert!((h - 76.0).abs() <= 2.0, "row height {h}, expected ~76");
      }

      #[test]
      fn the_panel_is_about_as_tall_as_the_four_row_mockup() {
          // 1 border + 48 header + 1 rule + 4 * (76 + 1) + 1 border = ~359 outer.
          let h = ctx().fonts(|f| panel_h(f, 4));
          assert!((h - 357.0).abs() <= 10.0, "panel height {h}, expected ~357");
      }
  }
  ```

  `panel_h` arrives in Task 6; expect this third test not to compile until then.

---

### Task 6: The card — shadow, background, border, clipping, height

**Files:** `agent-fleet/src/ui/panel.rs`

**Interfaces:**

```
Consumes:  agent_fleet::ui::row::{row_ui, row_height, empty_ui}   (Task 4)
           agent_fleet::ui::panel::{header_ui, header_h}          (Task 5)
           fleet_core::{Row, SessionId}                           (Phase 1/3)

Produces:  agent_fleet::ui::panel::PanelOut { clicked: Option<SessionId>, edge: Option<Edge> }
           agent_fleet::ui::panel::panel_h(&Fonts, usize) -> f32
           agent_fleet::ui::panel::panel_ui(&mut egui::Ui, Rect, &[Row], usize, Edge, &str, f32) -> PanelOut
```

- [ ] **Step 1: Write the card**

  Two translation points deserve attention before you read the code.

  **The shadow.** DESIGN.md §5 suggests `Shadow { offset: [0,22], blur: 50, spread: -20 }`. On the pinned egui, `Shadow::spread` is `u8` — **a negative spread cannot be expressed**. `as_shape` computes `rect.translate(offset).expand(spread)`, and expanding by −20 is the same as shrinking the rect by 20, so shrink the rect yourself and pass `spread: 0`. Identical geometry, compiles.

  **Widths.** The mockup's card is `width:320px` plus a 1px border, so its outer box is 322 and its rows are 320. `cfg.panel.width` is the *content* width (Phase 1's default is 320, asserted in Task 1). The panel rect passed in here is therefore `width + 2` wide, and rows lay out at exactly `width`.

  Append to `panel.rs`, above the test module:

  ```rust
  #[derive(Clone, Debug, Default)]
  pub struct PanelOut {
      /// The row the user clicked. Means: focus that terminal, and acknowledge.
      pub clicked: Option<SessionId>,
      /// A new edge chosen from the header control; write it back to config.
      pub edge: Option<Edge>,
  }

  /// Outer height of the card, borders included, for `n` rows.
  pub fn panel_h(fonts: &Fonts, n: usize) -> f32 {
      let rows = n.max(1) as f32 * (row_height(fonts) + Theme::RULE_W);
      Theme::BORDER_W * 2.0 + header_h(fonts) + Theme::RULE_W + rows
  }

  /// Paint the whole card into `panel_rect` (the *outer* rect, border included).
  ///
  /// Paint order is the CSS stacking order: shadow, background, then everything
  /// inside clipped to the card, then the border last so it sits above the rows
  /// exactly as `overflow:hidden` puts it.
  pub fn panel_ui(
      ui: &mut egui::Ui,
      panel_rect: Rect,
      rows: &[Row],
      attention: usize,
      edge: Edge,
      home: &str,
      spin_deg: f32,
  ) -> PanelOut {
      let cr = CornerRadius::same(Theme::RADIUS.round().clamp(0.0, 255.0) as u8);
      let p = ui.painter().clone();

      // `box-shadow: 0 22px 50px -20px rgba(0,0,0,.6)`. The negative spread is
      // folded into the rect because egui's `spread` is unsigned.
      let shadow = egui::epaint::Shadow {
          offset: [0, Theme::SHADOW_OFFSET_Y],
          blur: Theme::SHADOW_BLUR,
          spread: 0,
          color: Theme::SHADOW_COLOR,
      };
      p.add(shadow.as_shape(panel_rect.shrink(-Theme::SHADOW_SPREAD), cr));

      p.rect_filled(panel_rect, cr, Theme::PANEL_BG);

      let content = panel_rect.shrink(Theme::BORDER_W);
      let mut out = PanelOut::default();
      let mut child = ui.new_child(
          UiBuilder::new()
              .max_rect(content)
              .layout(egui::Layout::top_down(egui::Align::Min)),
      );
      // Rows stack with no gaps; the 1px rules are painted, not spaced.
      child.spacing_mut().item_spacing = egui::Vec2::ZERO;
      // Stand in for `overflow:hidden`: glow and any overrun stop at the card.
      child.set_clip_rect(content);

      if let HeaderAction::SetEdge(e) = header_ui(&mut child, attention, edge) {
          out.edge = Some(e);
      }
      if rows.is_empty() {
          empty_ui(&mut child);
      } else {
          for row in rows {
              if row_ui(&mut child, row, home, spin_deg).clicked() {
                  out.clicked = Some(row.session_id.clone());
              }
          }
      }

      // Border last, unclipped, so the rounded corners cut cleanly over the
      // last row's rule.
      p.rect_stroke(
          panel_rect,
          cr,
          Stroke::new(Theme::BORDER_W, Theme::PANEL_BORDER),
          StrokeKind::Inside,
      );

      out
  }
  ```

- [ ] **Step 2: Green the arithmetic tests from Task 5**

  ```bash
  cargo test -p agent-fleet ui::panel
  cargo clippy --workspace -- -D warnings
  ```

  Expected: 3 passed. If `the_panel_is_about_as_tall_as_the_four_row_mockup` fails high by ~4, the header rule or the border is being counted twice.

- [ ] **Step 3: MANUAL VERIFICATION — the card, against `1-panel-default.png`**

  Deferred until Task 7 renders a window. When you return:

  - [ ] The card's outer width is 322 physical px (320 content + 1px border each side), corner radius 13, border `#2D3137`.
  - [ ] The drop shadow is visible below and around the card and is **not** clipped by the window edge — this is the failure DESIGN.md §5 warns about. If it is cut off square, `SHADOW_MARGIN` is too small or the panel is not inset within the window.
  - [ ] The header rule (`#24272B`) and the row rules (`#1B1D21`) are each exactly 1 physical px.
  - [ ] The last row has a rule too, sitting flush against the card's bottom edge (DESIGN.md §4).
  - [ ] Glow from the first alert row bleeds up into the header, and nothing bleeds outside the card's rounded rect.


---

### Task 7: The eframe app — transparent, undecorated, always-on-top, edge-docked

The window is the part with no test harness, so this task ships a `--demo` mode first: the four sessions from `1-panel-default.png`, hardcoded. That turns every remaining pixel check from "wait until a real session happens to be `Blocked`" into a deterministic diff against a screenshot. The real data arrives in Task 8.

**Files:** `agent-fleet/src/ui/app.rs`, `agent-fleet/src/ui/mod.rs`, `agent-fleet/src/ui/demo.rs`, `agent-fleet/src/config.rs`, `agent-fleet/src/main.rs`

**Interfaces:**

```
Consumes:  agent_fleet::config::{Config, PanelCfg, Edge}          (Phase 1)
           agent_fleet::ui::panel::{panel_ui, panel_h, PanelOut}  (Task 6)
           agent_fleet::ui::theme::{Theme, install_fonts}         (Task 1)
           fleet_core::Row                                        (Phase 1)

Produces:  agent_fleet::config::PanelCfg::scale: f32              (additive, default 1.0)
           agent_fleet::ui::app::Snapshot { rows: Vec<Row>, attention: usize }
           agent_fleet::ui::app::UiCmd { Click { id, pid, cwd } }
           agent_fleet::ui::app::FleetApp
           agent_fleet::ui::app::run(cfg: Config, demo: bool) -> anyhow::Result<()>
           agent_fleet::ui::demo::rows(home: &str) -> Vec<Row>
           main.rs: Command::Panel { demo: bool }, the default subcommand
```

- [ ] **Step 1: Add `scale` to `PanelCfg` (deviation D6)**

  DESIGN.md §5: *"Set `pixels_per_point` explicitly from config rather than inheriting the X11 DPI, or the panel will not be 320 physical px on a HiDPI screen."* The canonical `PanelCfg` has nowhere to put it, so add one `#[serde(default)]` field — existing config files and `Config::load()`'s defaults keep working untouched.

  In `agent-fleet/src/config.rs`, add to `PanelCfg`:

  ```rust
      /// Points per physical pixel for the panel. **Not** the X11 DPI.
      ///
      /// egui inherits the window-system scale factor by default, which would
      /// make a `width = 320` panel 640 physical pixels on a HiDPI screen. This
      /// pins it: at 1.0 one point is one physical pixel, so `width` is literally
      /// pixels. Raise it to 1.5 or 2.0 to make the whole panel physically
      /// bigger on a dense display.
      #[serde(default = "default_scale")]
      pub scale: f32,
  ```

  and next to the other defaults:

  ```rust
  fn default_scale() -> f32 {
      1.0
  }
  ```

  Add `scale: default_scale(),` to `PanelCfg`'s `Default` impl. Extend Phase 1's config round-trip test with:

  ```rust
      #[test]
      fn a_config_file_written_before_scale_existed_still_loads() {
          let toml = r#"
  [panel]
  edge = "right"
  offset_x = 12.0
  offset_y = 120.0
  width = 320.0
  always_on_top = true

  [alert]
  escalate_after = "30s"
  renotify_after = "5m"
  stall_after = "3m"
  sound = false

  [focus]
  prefer = ["konsole", "x11"]
  "#;
          let cfg: Config = toml::from_str(toml).expect("old config must still parse");
          assert_eq!(cfg.panel.scale, 1.0);
      }
  ```

- [ ] **Step 2: The demo roster — the mockup's four sessions, verbatim**

  Create `agent-fleet/src/ui/demo.rs`:

  ```rust
  //! The four sessions from `docs/design/screens/1-panel-default.png`, so the
  //! panel can be diffed against the ground truth without waiting for a real
  //! session to enter a particular state. Values are transcribed from
  //! `docs/design/render.py`'s `SESSIONS`.

  use fleet_core::{Row, SessionId, SessionState};

  pub fn rows(home: &str) -> Vec<Row> {
      let mk = |id: &str,
                pid: u32,
                name: &str,
                tail: &str,
                state: SessionState,
                step: &str,
                elapsed_ms: u64,
                show_alert: bool| Row {
          session_id: SessionId(id.to_owned()),
          pid,
          name: name.to_owned(),
          cwd: format!("{home}{tail}"),
          state,
          step: step.to_owned(),
          elapsed_ms,
          show_alert,
      };
      vec![
          mk(
              "demo-api", 1001, "api-gateway", "/work/api-gateway",
              SessionState::Blocked, "Allow  rm -rf build/  ?", 8_000, true,
          ),
          mk(
              "demo-docs", 1002, "docs-site", "/projects/docs-site",
              SessionState::Done, "Finished · 12 files changed", 34_000, true,
          ),
          mk(
              "demo-etl", 1003, "data-pipeline", "/work/etl",
              SessionState::Stalled, "Running test suite…", 242_000, true,
          ),
          mk(
              "demo-ovl", 1004, "claude-overlay-4f", "/projects/claude-overlay",
              SessionState::Busy, "Refactoring focus subsystem", 134_000, false,
          ),
      ]
  }

  /// Every state once, matching `screens/2-states.png` — the colour reference.
  pub fn all_states(home: &str) -> Vec<Row> {
      use SessionState::*;
      [Busy, Idle, Done, Blocked, Stalled, Failed]
          .into_iter()
          .enumerate()
          .map(|(i, state)| Row {
              session_id: SessionId(format!("demo-state-{i}")),
              pid: 2000 + i as u32,
              name: format!("{}-session", state.label().to_lowercase()),
              cwd: format!("{home}/work/{}", state.label().to_lowercase()),
              state,
              step: if state == Idle {
                  String::new()
              } else {
                  "Running test suite…".to_owned()
              },
              elapsed_ms: 134_000,
              show_alert: state.needs_attention(),
          })
          .collect()
  }
  ```

- [ ] **Step 3: The app — viewport geometry, `pixels_per_point`, and the X11 hints**

  Create `agent-fleet/src/ui/app.rs`:

  ```rust
  //! The eframe shell: window setup, geometry, and the render loop.
  //!
  //! The window is deliberately **larger than the card**. `box-shadow: 0 22px
  //! 50px -20px` reaches ~27 points below the panel and ~23 above; a window
  //! sized to the card would clip it into a hard rectangle. `SHADOW_MARGIN`
  //! reserves transparent space on every side and the card is inset within it.

  use crate::config::{Config, Edge};
  use crate::ui::panel::{PanelOut, panel_h, panel_ui};
  use crate::ui::theme::{self, Theme};
  use egui::{Rect, ViewportCommand, vec2};
  use fleet_core::{Row, SessionId, SessionState};
  use std::sync::atomic::{AtomicU64, Ordering};
  use std::sync::mpsc::Sender;
  use std::sync::{Arc, Mutex};

  /// What the fleet thread publishes and the UI thread renders. Nothing else
  /// crosses the boundary.
  #[derive(Clone, Debug, Default)]
  pub struct Snapshot {
      pub rows: Vec<Row>,
      pub attention: usize,
  }

  /// What the UI thread sends back. A click means *focus and acknowledge*; DBus
  /// can block for a hundred milliseconds, so it never runs on the render thread.
  #[derive(Clone, Debug)]
  pub enum UiCmd {
      Click { id: SessionId, pid: u32, cwd: String },
  }

  /// Spinner speed (deviation D9) and the repaint cap DESIGN.md §5 demands.
  const SPIN_REV_PER_SEC: f32 = 0.75;
  const SPIN_FRAME_MS: u64 = 100; // ~10 fps

  pub struct FleetApp {
      cfg: Config,
      home: String,
      shared: Arc<Mutex<Snapshot>>,
      cmd: Sender<UiCmd>,
      frames: Arc<AtomicU64>,
      started: std::time::Instant,
      last_window: egui::Vec2,
      geometry_dirty: bool,
      x11_hinted: bool,
  }

  impl FleetApp {
      pub fn new(
          cfg: Config,
          shared: Arc<Mutex<Snapshot>>,
          cmd: Sender<UiCmd>,
          frames: Arc<AtomicU64>,
      ) -> Self {
          Self {
              home: std::env::var("HOME").unwrap_or_default(),
              cfg,
              shared,
              cmd,
              frames,
              started: std::time::Instant::now(),
              last_window: egui::Vec2::ZERO,
              geometry_dirty: true,
              x11_hinted: false,
          }
      }

      /// Size and position the window in *physical pixels*, converting to the
      /// window system's logical units at the last moment.
      ///
      /// `with_inner_size` and `OuterPosition` are in winit-logical units, which
      /// track the X11 scale factor. Our content is pinned to `cfg.panel.scale`
      /// points-per-pixel. `k` is the one conversion between the two, and it is
      /// why the panel is 320 physical pixels wide on any display.
      fn apply_geometry(&self, ctx: &egui::Context, window_pts: egui::Vec2) {
          let native = ctx
              .input(|i| i.viewport().native_pixels_per_point)
              .unwrap_or(1.0)
              .max(0.01);
          let k = self.cfg.panel.scale / native;

          let logical = window_pts * k;
          ctx.send_viewport_cmd(ViewportCommand::InnerSize(logical));

          let monitor = ctx
              .input(|i| i.viewport().monitor_size)
              .unwrap_or(vec2(1920.0, 1080.0));
          let margin = Theme::SHADOW_MARGIN * k;
          let off_x = self.cfg.panel.offset_x * k;
          let off_y = self.cfg.panel.offset_y * k;

          // `offset_*` position the *card*, not the window; the transparent
          // shadow margin is subtracted back out.
          let x = match self.cfg.panel.edge {
              Edge::Right => monitor.x - off_x - logical.x + margin,
              Edge::Left => off_x - margin,
          };
          ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x, off_y - margin)));
      }
  }

  impl eframe::App for FleetApp {
      /// A transparent window needs a transparent clear colour, or the card
      /// floats on an opaque black square.
      fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
          [0.0, 0.0, 0.0, 0.0]
      }

      fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
          self.frames.fetch_add(1, Ordering::Relaxed);

          // Pin points-per-pixel to config, never to the X11 DPI (§5).
          let target = self.cfg.panel.scale.max(0.1);
          if (ctx.pixels_per_point() - target).abs() > 1e-3 {
              ctx.set_pixels_per_point(target);
          }

          let snap = self
              .shared
              .lock()
              .map(|g| g.clone())
              .unwrap_or_else(|e| e.into_inner().clone());

          let busy = snap.rows.iter().any(|r| r.state == SessionState::Busy);
          let spin_deg = if busy {
              (self.started.elapsed().as_secs_f32() * SPIN_REV_PER_SEC * 360.0) % 360.0
          } else {
              0.0
          };

          let margin = Theme::SHADOW_MARGIN;
          let card = vec2(
              self.cfg.panel.width + Theme::BORDER_W * 2.0,
              ctx.fonts(|f| panel_h(f, snap.rows.len())),
          );
          let window = card + vec2(margin * 2.0, margin * 2.0);

          egui::CentralPanel::default()
              .frame(egui::Frame::NONE)
              .show(ctx, |ui| {
                  let rect = Rect::from_min_size(ui.max_rect().min + vec2(margin, margin), card);
                  let out: PanelOut = panel_ui(
                      ui,
                      rect,
                      &snap.rows,
                      snap.attention,
                      self.cfg.panel.edge,
                      &self.home,
                      spin_deg,
                  );

                  if let Some(id) = out.clicked
                      && let Some(row) = snap.rows.iter().find(|r| r.session_id == id)
                  {
                      let _ = self.cmd.send(UiCmd::Click {
                          id: id.clone(),
                          pid: row.pid,
                          cwd: row.cwd.clone(),
                      });
                  }

                  if let Some(edge) = out.edge {
                      // DESIGN.md §6: the design promotes `edge` from a config
                      // key to a live control, so it writes back.
                      self.cfg.panel.edge = edge;
                      if let Err(e) = self.cfg.save() {
                          log::warn!("could not persist panel.edge: {e:#}");
                      }
                      self.geometry_dirty = true;
                  }
              });

          if self.geometry_dirty || (window - self.last_window).length() > 0.5 {
              self.apply_geometry(ctx, window);
              self.last_window = window;
              self.geometry_dirty = false;
          }

          if !self.x11_hinted {
              self.x11_hinted = crate::ui::app::hint_window_manager();
          }

          // Task 9 owns this line. The spinner is the *only* thing in the panel
          // allowed to schedule its own repaint.
          if busy {
              ctx.request_repaint_after(std::time::Duration::from_millis(SPIN_FRAME_MS));
          }
      }
  }
  ```

- [ ] **Step 4: Tell the window manager this is not a normal window**

  `ViewportBuilder` covers transparent, undecorated and always-on-top, but **not** skip-taskbar or skip-pager on X11 — winit exposes `with_taskbar` on Windows only. Two ways in; take the second.

  The **raw-window-handle escape hatch**: `eframe::Frame` implements `HasWindowHandle`, so `frame.window_handle()?.as_raw()` yields `RawWindowHandle::Xlib { window, .. }` and that XID can be fed to any X client library. It works, but it pins you to whichever `raw-window-handle` major version the pinned eframe re-exports, and that is exactly the kind of version coupling this phase has already spent one task avoiding.

  Instead, find our own window by `_NET_WM_PID` with the `x11rb` connection Phase 4 already established. No new dependency, no eframe API surface, and the code path is one Phase 4's `X11Focuser` already proved.

  Append to `app.rs`:

  ```rust
  /// Ask the WM to keep the panel out of the taskbar, the pager, and the
  /// alt-tab order. Returns `true` once it should not be retried.
  ///
  /// Called from `update` rather than at startup because the window must be
  /// mapped and `_NET_WM_PID` set before it can be found.
  fn hint_window_manager() -> bool {
      match set_wm_state() {
          Ok(true) => true,
          Ok(false) => false, // window not mapped yet — try again next frame
          Err(e) => {
              // Cosmetic only. Degrade, never crash (spec §10).
              log::warn!("could not set window-manager hints: {e:#}");
              true
          }
      }
  }

  #[cfg(target_os = "linux")]
  fn set_wm_state() -> anyhow::Result<bool> {
      use x11rb::connection::Connection;
      use x11rb::protocol::xproto::{
          AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window,
      };

      const NET_WM_STATE_ADD: u32 = 1;
      const SOURCE_APPLICATION: u32 = 1;

      let (conn, screen) = x11rb::connect(None)?;
      let root = conn.setup().roots[screen].root;
      let atom = |name: &str| -> anyhow::Result<u32> {
          Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
      };

      let net_wm_pid = atom("_NET_WM_PID")?;
      let me = std::process::id();

      // Depth-first walk of the window tree looking for our own PID.
      fn find(
          conn: &impl Connection,
          win: Window,
          net_wm_pid: u32,
          me: u32,
      ) -> Result<Option<Window>, x11rb::errors::ReplyError> {
          let prop = conn
              .get_property(false, win, net_wm_pid, AtomEnum::CARDINAL, 0, 1)?
              .reply()?;
          if let Some(mut v) = prop.value32()
              && v.next() == Some(me)
          {
              return Ok(Some(win));
          }
          for child in conn.query_tree(win)?.reply()?.children {
              if let Some(found) = find(conn, child, net_wm_pid, me)? {
                  return Ok(Some(found));
              }
          }
          Ok(None)
      }

      let Some(win) = find(&conn, root, net_wm_pid, me)? else {
          return Ok(false);
      };

      let net_wm_state = atom("_NET_WM_STATE")?;
      for name in [
          "_NET_WM_STATE_SKIP_TASKBAR",
          "_NET_WM_STATE_SKIP_PAGER",
          "_NET_WM_STATE_ABOVE",
      ] {
          let target = atom(name)?;
          let ev = ClientMessageEvent::new(
              32,
              win,
              net_wm_state,
              [NET_WM_STATE_ADD, target, 0, SOURCE_APPLICATION, 0],
          );
          conn.send_event(
              false,
              root,
              EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
              ev,
          )?;
      }
      conn.flush()?;
      Ok(true)
  }

  #[cfg(not(target_os = "linux"))]
  fn set_wm_state() -> anyhow::Result<bool> {
      Ok(true)
  }
  ```

- [ ] **Step 5: `run()` — the viewport builder and `eframe::run_native`**

  Append to `app.rs`:

  ```rust
  /// Launch the panel. Blocks until the window closes.
  pub fn run(cfg: Config, demo: bool) -> anyhow::Result<()> {
      let shared = Arc::new(Mutex::new(Snapshot::default()));
      let frames = Arc::new(AtomicU64::new(0));
      let (tx, rx) = std::sync::mpsc::channel::<UiCmd>();

      if demo {
          let home = std::env::var("HOME").unwrap_or_default();
          let rows = crate::ui::demo::rows(&home);
          let attention = rows.iter().filter(|r| r.show_alert).count();
          *shared.lock().unwrap_or_else(|e| e.into_inner()) = Snapshot { rows, attention };
      }

      let mut viewport = egui::ViewportBuilder::default()
          .with_title("agent-fleet")
          .with_app_id("agent-fleet")
          // Provisional: `apply_geometry` corrects both on the first frame,
          // once the real scale factor and monitor size are known.
          .with_inner_size([
              cfg.panel.width + Theme::SHADOW_MARGIN * 2.0,
              400.0 + Theme::SHADOW_MARGIN * 2.0,
          ])
          .with_decorations(false)
          .with_transparent(true)
          .with_resizable(false);
      if cfg.panel.always_on_top {
          viewport = viewport.with_always_on_top();
      }

      let options = eframe::NativeOptions {
          viewport,
          // The card paints its own background; the framebuffer stays clear.
          ..Default::default()
      };

      let cfg_ui = cfg.clone();
      let shared_ui = shared.clone();
      let frames_ui = frames.clone();

      eframe::run_native(
          "agent-fleet",
          options,
          Box::new(move |cc| {
              theme::install_fonts(&cc.egui_ctx);
              cc.egui_ctx.set_pixels_per_point(cfg_ui.panel.scale.max(0.1));

              if !demo {
                  crate::ui::fleet::spawn(cc.egui_ctx.clone(), cfg_ui.clone(), shared.clone(), rx)?;
              }
              crate::ui::app::spawn_frame_stats(frames.clone());

              Ok(Box::new(FleetApp::new(cfg_ui, shared_ui, tx, frames_ui)))
          }),
      )
      .map_err(|e| anyhow::anyhow!("eframe failed to start: {e}"))
  }
  ```

  `crate::ui::fleet::spawn` arrives in Task 8 and `spawn_frame_stats` in Task 9; until then, comment those two lines out so the demo mode compiles and runs on its own.

  Add to `agent-fleet/src/ui/mod.rs`:

  ```rust
  pub mod app;
  pub mod demo;
  ```

- [ ] **Step 6: Make the bare command launch the panel**

  In `agent-fleet/src/main.rs`, extend Phase 5's `Command` and `parse_args`:

  ```rust
      Panel { demo: bool },
  ```

  ```rust
          "panel" => {
              let mut demo = false;
              for a in it {
                  match a.as_str() {
                      "--demo" => demo = true,
                      other => return Err(format!("unknown option for panel: {other}")),
                  }
              }
              Ok(Command::Panel { demo })
          }
  ```

  Change the bare-invocation arm — running `agent-fleet` with no arguments should open the overlay, not print usage:

  ```rust
          "" => Ok(Command::Panel { demo: false }),
          "-h" | "--help" | "help" => Ok(Command::Help),
  ```

  Add the dispatch arm:

  ```rust
          Command::Panel { demo } => {
              agent_fleet::ui::app::run(crate::config::Config::load(), demo)
          }
  ```

  and the usage lines:

  ```rust
      agent-fleet                         open the overlay panel
      agent-fleet panel [--demo]          the same, --demo renders the design mockup
  ```

  Extend Phase 5's CLI parser test:

  ```rust
      #[test]
      fn a_bare_invocation_opens_the_panel() {
          assert_eq!(parse(&[]), Ok(Command::Panel { demo: false }));
          assert_eq!(parse(&["panel"]), Ok(Command::Panel { demo: false }));
          assert_eq!(parse(&["panel", "--demo"]), Ok(Command::Panel { demo: true }));
          assert!(parse(&["panel", "--nope"]).is_err());
          // `--help` must still be help, not a panel.
          assert_eq!(parse(&["--help"]), Ok(Command::Help));
      }
  ```

- [ ] **Step 7: MANUAL VERIFICATION — the window itself**

  ```bash
  cargo run -p agent-fleet -- panel --demo
  ```

  - [ ] A floating card appears on the right-hand edge, 120 points down, with no title bar and no window border of its own.
  - [ ] The desktop is visible **through** the transparent margin around the card — no black or grey rectangle.
  - [ ] It stays above other windows when you focus a terminal (with `always_on_top = true`).
  - [ ] It does not appear in the taskbar, the pager, or alt-tab. Confirm with:

    ```bash
    xprop -id "$(xdotool search --name '^agent-fleet$' | head -1)" _NET_WM_STATE
    ```

    Expected to include `_NET_WM_STATE_SKIP_TASKBAR`, `_NET_WM_STATE_SKIP_PAGER`, `_NET_WM_STATE_ABOVE`.

  - [ ] The card is **320 physical pixels** of content wide, 322 including its border — regardless of the display's DPI:

    ```bash
    xwininfo -id "$(xdotool search --name '^agent-fleet$' | head -1)" | grep -E 'Width|Height|Absolute'
    ```

    Expected width = `320 + 2*BORDER_W + 2*SHADOW_MARGIN` = 402 physical px at `scale = 1.0`. If it reads 804 you are on a 2× display and `pixels_per_point` is still inheriting the X11 DPI — `apply_geometry`'s `k` conversion is wrong or `set_pixels_per_point` is not being called.

  - [ ] Set `edge = "left"` in `~/.config/agent-fleet/config.toml`, restart, and confirm it docks to the left with the same offsets. Then click `L`/`R` in the header and confirm the panel moves **and** the config file is rewritten.

---

### Task 8: Real sessions — the tracker thread, and click → focus + acknowledge

`--demo` proved the pixels. This task replaces the hardcoded rows with the real roster and closes the loop: clicking a row focuses that terminal tab and acknowledges the alert.

The tracker runs on its **own thread**, not in the egui loop. The UI must never block on inotify, DBus, or a `/proc` walk — a focus call that takes 200ms would otherwise drop frames. The two sides exchange exactly two message types over `std::sync::mpsc`.

> **Note on Phase 5:** the `Notifier` is optional here. If Phase 5 has not been built, construct `NullNotifier` and the tracker still works — notifications are the only thing lost. Do not block Phase 6 on Phase 5.

**Files:** `agent-fleet/src/ui/tracker.rs`, `agent-fleet/src/ui/app.rs`, `agent-fleet/src/ui/mod.rs`

**Interfaces:**

```
Consumes:  agent_fleet::app::{App, tick}                       (Phase 3)
           agent_fleet::focus::{FocusChain, FocusTarget, focused_pid}  (Phase 4)
           agent_fleet::proc::ProcFs                           (Phase 2)
           agent_fleet::notify_out::{Notifier, NullNotifier}   (Phase 5, optional)
           agent_fleet::ui::app::{Snapshot, UiCmd, FleetApp}   (Task 7)
           fleet_core::{Roster, Effect, Thresholds}            (Phase 1, 3)

Produces:  agent_fleet::ui::tracker::Handle { rx: Receiver<Snapshot>, tx: Sender<UiCmd> }
           agent_fleet::ui::tracker::spawn(cfg: Config, notifier: Box<dyn Notifier>) -> Handle
```

- [ ] **Step 1: Write the failing test for command handling**

The thread body itself needs a live filesystem, but the *decision* — what a `UiCmd` does to the roster — is pure. Extract it and test it. Create `agent-fleet/src/ui/tracker.rs` with only the test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use fleet_core::{DiskStatus, Facts, Roster, SessionId, Thresholds};

    fn facts(id: &str, pid: u32, st: DiskStatus, at: u64) -> Facts {
        Facts {
            pid,
            session_id: SessionId(id.into()),
            cwd: "/tmp/x".into(),
            name: id.into(),
            disk_status: st,
            waiting_for: None,
            status_updated_at: at,
            session_file_present: true,
            process_live: true,
            last_activity_at: at,
            step: String::new(),
            hook_events: vec![],
            tab_focused: false,
        }
    }

    /// A click acknowledges the row it names, and only that row.
    #[test]
    fn click_acknowledges_only_the_clicked_session() {
        let th = Thresholds::default();
        let mut r = Roster::default();
        // First tick seeds acked (cold start), so tick twice with a change
        // between to get two genuinely unacknowledged Done rows.
        r.tick(&[facts("a", 1, DiskStatus::Busy, 0),
                 facts("b", 2, DiskStatus::Busy, 0)], &th, 0);
        r.tick(&[facts("a", 1, DiskStatus::Idle, 1_000),
                 facts("b", 2, DiskStatus::Idle, 1_000)], &th, 1_000);
        assert_eq!(r.attention_count(), 2, "both finished, neither acknowledged");

        apply_cmd(&mut r, UiCmd::Click {
            id: SessionId("a".into()), pid: 1, cwd: "/tmp/x".into(),
        }, &mut |_t| Ok("fake"));

        assert_eq!(r.attention_count(), 1, "only 'a' was acknowledged");
    }

    /// A focus failure must NOT swallow the acknowledgment -- the user clicked,
    /// so they have seen it, whether or not the window came forward.
    #[test]
    fn acknowledges_even_when_focus_fails() {
        let th = Thresholds::default();
        let mut r = Roster::default();
        r.tick(&[facts("a", 1, DiskStatus::Busy, 0)], &th, 0);
        r.tick(&[facts("a", 1, DiskStatus::Idle, 1_000)], &th, 1_000);
        assert_eq!(r.attention_count(), 1);

        apply_cmd(&mut r, UiCmd::Click {
            id: SessionId("a".into()), pid: 1, cwd: "/tmp/x".into(),
        }, &mut |_t| Err(crate::focus::FocusError::NoTerminal));

        assert_eq!(r.attention_count(), 0, "ack survives a focus failure");
    }
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test -p agent-fleet ui::tracker`
Expected: FAIL — `cannot find function 'apply_cmd' in this scope`.

- [ ] **Step 3: Implement `apply_cmd`**

Add above the test module in `agent-fleet/src/ui/tracker.rs`:

```rust
use crate::focus::{FocusError, FocusTarget};
use crate::ui::app::UiCmd;
use fleet_core::Roster;

/// Handle one UI command. `focus` is injected so tests can exercise both the
/// success and failure paths without a window manager.
///
/// Acknowledgment happens unconditionally: the click itself is the evidence the
/// user saw the row. Whether the window actually came forward is a separate
/// concern, and a WM failure must not leave the row stuck amber forever.
pub(crate) fn apply_cmd(
    roster: &mut Roster,
    cmd: UiCmd,
    focus: &mut dyn FnMut(&FocusTarget) -> Result<&'static str, FocusError>,
) {
    match cmd {
        UiCmd::Click { id, pid, cwd } => {
            roster.acknowledge(&id);
            match focus(&FocusTarget { pid, cwd: cwd.into() }) {
                Ok(via) => log::debug!("focused {} via {}", id.as_str(), via),
                Err(e) => log::warn!("focus failed for {}: {:?}", id.as_str(), e),
            }
        }
    }
}
```

- [ ] **Step 4: Run it and watch it pass**

Run: `cargo test -p agent-fleet ui::tracker`
Expected: PASS, 2 tests.

- [ ] **Step 5: Write the tracker thread**

Append to `agent-fleet/src/ui/tracker.rs`:

```rust
use crate::focus::{focused_pid, FocusChain};
use crate::notify_out::Notifier;
use crate::proc::ProcFs;
use crate::ui::app::Snapshot;
use crate::config::Config;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct Handle {
    pub rx: Receiver<Snapshot>,
    pub tx: Sender<UiCmd>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Spawn the tracker. It owns every piece of I/O in the app; the UI thread
/// only ever sees `Snapshot` in and `UiCmd` out.
pub fn spawn(cfg: Config, notifier: Box<dyn Notifier>) -> Handle {
    let (snap_tx, snap_rx) = channel::<Snapshot>();
    let (cmd_tx, cmd_rx) = channel::<UiCmd>();

    std::thread::Builder::new()
        .name("agent-fleet-tracker".into())
        .spawn(move || {
            let tree = ProcFs;
            let chain = FocusChain::from_config(&cfg.focus.prefer);
            let th = cfg.thresholds();
            let mut app = match crate::app::App::new(&cfg) {
                Ok(a) => a,
                Err(e) => { log::error!("tracker failed to start: {e:#}"); return; }
            };

            loop {
                // Drain UI commands first so a click is never queued behind a tick.
                loop {
                    match cmd_rx.try_recv() {
                        Ok(cmd) => apply_cmd(&mut app.roster, cmd, &mut |t| {
                            chain.focus(t, &tree)
                        }),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return, // UI closed
                    }
                }

                let now = now_ms();
                let effects = app.tick(&tree, focused_pid(), now);
                for e in effects {
                    match e {
                        fleet_core::Effect::Notify { name, state, step, .. } =>
                            notifier.notify(
                                &format!("{name} — {}", state.label()),
                                &step,
                                matches!(state, fleet_core::SessionState::Blocked
                                              | fleet_core::SessionState::Failed),
                            ),
                        fleet_core::Effect::Play if cfg.alert.sound => notifier.play(),
                        fleet_core::Effect::Play => {}
                    }
                }

                let snap = Snapshot {
                    rows: app.roster.rows(now),
                    attention: app.roster.attention_count(),
                };
                if snap_tx.send(snap).is_err() { return; } // UI closed

                // Wake on fs change, but never sleep past a second: STALLED and
                // both escalation rungs are time-based, not event-based.
                app.watcher.wait(Duration::from_millis(1_000));
            }
        })
        .expect("spawn tracker thread");

    Handle { rx: snap_rx, tx: cmd_tx }
}
```

- [ ] **Step 6: Wire it into `FleetApp`**

In `agent-fleet/src/ui/app.rs`, replace the `--demo` row source with the tracker handle. `FleetApp` keeps the last `Snapshot` so a tick with no change still renders:

```rust
impl eframe::App for FleetApp {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] { [0.0, 0.0, 0.0, 0.0] }

    fn update(&mut self, ctx: &egui::Context, _f: &mut eframe::Frame) {
        // Take the newest snapshot available, discarding any backlog.
        while let Ok(s) = self.handle.rx.try_recv() { self.snapshot = s; }

        let out = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| panel_ui(ui, &self.snapshot, &mut self.cfg))
            .inner;

        if let Some(row) = out.clicked {
            let _ = self.handle.tx.send(UiCmd::Click {
                id: row.session_id.clone(), pid: row.pid, cwd: row.cwd.clone(),
            });
        }
        if out.edge_toggled {
            self.cfg.panel.edge = match self.cfg.panel.edge {
                Edge::Left => Edge::Right, Edge::Right => Edge::Left,
            };
            let _ = self.cfg.save();
            apply_geometry(ctx, &self.cfg.panel);
        }

        ctx.request_repaint_after(repaint_after(&self.snapshot.rows)); // Task 9
    }
}
```

- [ ] **Step 7: Run the real panel**

Run: `cargo run -p agent-fleet --release -- panel`
Expected: the panel shows **your actual sessions** — the same names `~/.claude/sessions/*.json` reports. Compare against `ls ~/.claude/sessions/` and confirm every live session appears and no dead one does.

- [ ] **Step 8: Manual verification — the click closes the loop**

This is the whole product in one gesture. With at least two sessions visible:

  - [ ] Click a row. Its Konsole window raises **and** switches to that session's tab.
  - [ ] The row's alert styling clears immediately (tint, left bar, and dot ring all gone).
  - [ ] The header badge count drops by one.
  - [ ] Clicking the same row again re-focuses but does **not** toggle the alert back on — there is no un-acknowledge (DESIGN.md §6).
  - [ ] Focus a session's tab **by alt-tab instead of by clicking**. Its alert clears too, via `focused_pid()`.
  - [ ] Let a busy session finish. Within ~1s its row turns amber and the badge increments.

- [ ] **Step 9: Commit**

```bash
git add agent-fleet/src/ui/tracker.rs agent-fleet/src/ui/app.rs agent-fleet/src/ui/mod.rs
git commit -m "feat(ui): real sessions via tracker thread; click focuses and acknowledges"
```

---

### Task 9: Repaint discipline — zero frames when nothing is busy

egui redraws on input by default, but a spinner is an animation: naively it calls `request_repaint()` forever and the panel burns CPU around the clock. On a widget that is *always* on screen this is the difference between something you leave running and something you quietly kill.

The rule: repaint continuously **only while at least one session is `Busy`**, and cap it at 10fps — the spinner is a slow rotation and nobody can tell. Otherwise sleep until the next input or the next tracker snapshot.

**Files:** `agent-fleet/src/ui/app.rs`

**Interfaces:**

```
Consumes:  fleet_core::{Row, SessionState}      (Phase 1)
Produces:  agent_fleet::ui::app::repaint_after(rows: &[Row]) -> std::time::Duration
           agent_fleet::ui::app::SPIN_PERIOD: Duration  (100ms)
```

- [ ] **Step 1: Write the failing test**

Add to the test module in `agent-fleet/src/ui/app.rs`:

```rust
#[test]
fn idle_panel_asks_for_no_animation() {
    let rows = vec![row_with(SessionState::Idle), row_with(SessionState::Done)];
    // A long delay means "wake me on input, not on a timer".
    assert!(repaint_after(&rows) >= Duration::from_secs(60));
}

#[test]
fn one_busy_session_drives_the_spinner_at_10fps() {
    let rows = vec![row_with(SessionState::Idle), row_with(SessionState::Busy)];
    assert_eq!(repaint_after(&rows), Duration::from_millis(100));
}

#[test]
fn an_empty_panel_asks_for_no_animation() {
    assert!(repaint_after(&[]) >= Duration::from_secs(60));
}
```

Add the helper alongside them:

```rust
#[cfg(test)]
fn row_with(state: SessionState) -> Row {
    Row {
        session_id: fleet_core::SessionId("x".into()),
        pid: 1, name: "x".into(), cwd: "/tmp".into(),
        state, step: String::new(), elapsed_ms: 0, show_alert: false,
    }
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test -p agent-fleet ui::app::tests::`
Expected: FAIL — `cannot find function 'repaint_after' in this scope`.

- [ ] **Step 3: Implement it**

```rust
use std::time::Duration;

/// 10fps while spinning. The spinner is a slow rotation; faster is invisible
/// and costs battery on a widget that is on screen all day.
pub const SPIN_PERIOD: Duration = Duration::from_millis(100);

/// How long egui may sleep before the next repaint.
///
/// Only a `Busy` row animates. With none, we return a long delay, which means
/// the panel draws **zero frames** until the user moves the mouse over it or
/// the tracker sends a new snapshot. That is the intended steady state.
pub fn repaint_after(rows: &[Row]) -> Duration {
    if rows.iter().any(|r| r.state == SessionState::Busy) {
        SPIN_PERIOD
    } else {
        Duration::from_secs(3_600)
    }
}
```

- [ ] **Step 4: Run it and watch it pass**

Run: `cargo test -p agent-fleet ui::app::tests::`
Expected: PASS, 3 tests.

- [ ] **Step 5: Manual verification — confirm it actually idles**

The test proves the decision; only `top` proves the consequence.

  - [ ] With **at least one session busy**, run `top -p "$(pgrep -f 'agent-fleet.*panel')"`. CPU should sit low but non-zero (a few percent) — that is the spinner.
  - [ ] Wait until **every** session is idle. CPU should fall to **0.0%** and stay there. If it does not, something else is calling `request_repaint()` unconditionally — check that no widget uses `ui.ctx().request_repaint()` directly.
  - [ ] Move the mouse over the panel. CPU blips, then returns to 0.0% on rest. Hover still works because that is input-driven, not timer-driven.

- [ ] **Step 6: Commit**

```bash
git add agent-fleet/src/ui/app.rs
git commit -m "perf(ui): animate only while a session is busy; idle at zero frames"
```

---

### Task 10: Fidelity check against the design

The final gate. Build, run, and walk `docs/design/DESIGN.md` §7 item by item against the running app, with the screenshots open beside it. Anything deliberately omitted gets recorded so the next reader does not file it as a regression.

**Files:** none — this is verification. Any fix goes back into the task that owns it.

- [ ] **Step 1: Build and run release**

```bash
cargo build --workspace --release
cargo run -p agent-fleet --release -- panel --demo
```

`--demo` gives the exact four rows from `docs/design/screens/1-panel-default.png`, so this is a true side-by-side.

- [ ] **Step 2: Walk the checklist**

Open `docs/design/screens/1-panel-default.png` and `3-ack-compare.png` next to the running panel.

  - [ ] `theme.rs` exists; no widget hardcodes a colour or metric that lives in `Theme`. Verify: `rg 'Color32::from_rgb' agent-fleet/src/ui/ --glob '!theme.rs'` returns nothing.
  - [ ] State colours exactly `#66C7A0 / #7D8086 / #E7B551 / #F05653 / #E64343`, used consistently across dot, pill, alert bar, and tint.
  - [ ] `Blocked` and `Failed` are visibly different reds side by side (check against `2-states.png`).
  - [ ] IBM Plex Sans + Mono bundled and registered — not a system fallback. Verify by temporarily renaming `assets/fonts/`; the build should fail rather than silently fall back.
  - [ ] Mono for step, cwd, elapsed, badge, segments. Sans for name and title only.
  - [ ] Panel is 320 points wide with radius 13 and a 1px `#2D3137` border.
  - [ ] Drop shadow visible and not clipped by the window edge.
  - [ ] An unacknowledged row shows tint **and** left bar **and** dot ring together.
  - [ ] Acknowledging clears all three, leaving only pill and dot colour — diff against `3-ack-compare.png`, which exists for exactly this check.
  - [ ] Header badge appears iff the unacknowledged attention count is > 0 (compare `1-panel-default.png` against `4-quiet.png`).
  - [ ] Long session names, steps, and cwds ellipsize rather than overrun 320px. Test with a real deep path: run a session in a directory nested 6+ levels down.
  - [ ] Panel draws **zero frames** when no session is `Busy` (Task 9 Step 5).

- [ ] **Step 3: Record deviations**

Write any deliberate departure into `docs/design/DESIGN.md` under a new `## 8. Implemented deviations` section — most likely the alert glow (§5 permits approximating it with concentric strokes, or omitting it and raising the tint alpha 23→30). State which was chosen and why.

- [ ] **Step 4: Full green gate**

```bash
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo fmt --all -- --check
```

Expected: all three clean.

- [ ] **Step 5: Commit**

```bash
git add -A
git commit -m "docs(design): record implemented deviations after fidelity check"
```

