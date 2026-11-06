# WB-002 — ClickHouse theme (light/dark) on `rune_kit::Kit`

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-app | S | WB-001 | WB-003 and every screen |

## Summary

Give the app its look: a `rune_kit::Kit` built with `Kit::from_palette` from a ClickHouse-yellow seed, in light
and dark, following the system appearance unless the user overrides it. Add the app's own named tokens for
status dots, environment-tag badges and the prod editor frame, and bundle the fonts so headless snapshots are
identical on every machine.

## Why

Every screen reads colours and type from one place ([02-ux.md](../design/02-ux.md#window)), and the status and
env-tag vocabulary must look the same in the sidebar, fleet, map and tabs. Deterministic fonts keep `--snap`
review meaningful for the swarm ([D-01](../design/04-decisions.md)).

## User stories

- As a builder on a dark-mode Mac, the app opens dark; switching macOS to light switches the app.
- As an operator, a `prod` badge and a failed status dot never look alike.

## Behaviour

- **Seeds (proposal, to confirm with design):**

  | Appearance | `bg` | `fg` | `accent` | Text/icon on accent | Accent as text/icon |
  | --- | --- | --- | --- | --- | --- |
  | Dark | `#141414` | `#EDEDED` | `#FAFF69` | `#161517` (16.9:1) | `#FAFF69` (17.2:1 on bg) |
  | Light | `#FFFFFF` | `#161517` | `#FAFF69` | `#161517` | `#5C5F00` (6.8:1 on white) |

  `#FAFF69` on white is 1.07:1, so in light mode `c.text_accent` and `c.icon_accent` are overridden to
  `#5C5F00` after `from_palette`, and accent is only ever used as a fill there. Focus rings stay
  `PaletteFocus::Blue` (a yellow ring is invisible on white).
- `ThemePref { System, Light, Dark }` decides `dark`: `System` reads `cx.system_dark()` (headless: `--theme`).
  Until WB-007 lands the preference lives in memory, default `System`; WB-007 persists it in `settings.toml`.
  Switching animates colours on Rune's calm spring (`tx.color_motion(..)`), snapped under Reduce Motion.
- **App tokens** (`WbTokens`), one set per appearance, colours with at least 3:1 against `bg`:

  | Token | Dark | Light | Used for |
  | --- | --- | --- | --- |
  | `status.running` | `#3FB950` | `#2E9E4F` | ● running |
  | `status.transition` | `#D29922` | `#B7791F` | ◐ idle / starting / stopping / awaking / provisioning |
  | `status.stopped` | `#7D7D7D` | `#8A8A8A` | ○ stopped (hollow ring) |
  | `status.failed` | `#E5484D` | `#D1242F` | ✕ failed / unreachable / degraded |
  | `status.unknown` | `c.text_faint` | `c.text_faint` | ? unknown |
  | `env.dev` | `c.text_muted` on `c.surface_weak` | same | `dev` badge |
  | `env.test` | `#4493F8` / tint 14 % | `#0969DA` / tint 10 % | `test` badge |
  | `env.staging` | `#AB7DF8` / tint 14 % | `#8250DF` / tint 10 % | `staging` badge |
  | `env.prod` | `#F85149` / tint 18 % | `#CF222E` / tint 12 % | `prod` badge, prod editor frame |
  | `env.custom` | `c.text_base` on `c.surface_weak` | same | user tags |
  | `editor.prod_frame` | `env.prod.fg` | `env.prod.fg` | 2 pt top edge of a prod query editor |

  Tints are the badge foreground mixed over `bg` in OKLab. Status is told apart from env by shape as well as
  hue: status is a 8 pt dot/ring/glyph, env is a text badge.
- **Status glyphs** are drawn by `theme::status_dot(t, StatusHue, pulsing)` (an 8 pt element: filled circle,
  ring, or ✕ glyph); transitional states pulse with `.looping(LoopSpec::opacity(..))`, which Rune holds still
  under Reduce Motion.
- **Fonts**: `AppSpec::fonts` replaces Rune's built-in Inter, and native Rune bundles no mono face
  (`Family::SystemMono` is SF Mono on one Mac and a fallback headless elsewhere). Bundle Inter Regular, Medium,
  SemiBold and IBM Plex Mono Regular, Medium (OFL, copied from Rune at the pinned rev:
  `crates/rune/assets/` and `themes/opencode/assets/fonts/`, licence files alongside) and set
  `families: ("Inter", "IBM Plex Mono")`. SQL, chctl commands and the terminal use `Family::Mono`.
- Kits are built once per appearance and cached (`OnceLock`, or `thread_local!` if `Kit` is not `Sync`).

## Data and commands

```rust
// wb-app/src/theme/mod.rs
pub enum ThemePref { System, Light, Dark }
pub enum StatusHue { Running, Transition, Stopped, Failed, Unknown }
pub enum TagHue { Dev, Test, Staging, Prod, Custom }
pub struct BadgeColors { pub fg: rune::Color, pub bg: rune::Color }
pub struct WbTokens { pub status: [rune::Color; 5], pub env: [BadgeColors; 5], pub prod_frame: rune::Color }
pub struct Theme { pub kit: &'static rune_kit::Kit, pub t: &'static WbTokens, pub dark: bool }
pub fn theme(pref: ThemePref, cx: &rune::Cx<crate::state::AppState>) -> Theme;
pub fn kit(dark: bool) -> &'static rune_kit::Kit;
pub fn tokens(dark: bool) -> &'static WbTokens;
pub fn status_dot(t: &WbTokens, hue: StatusHue, pulsing: bool) -> rune::El;
pub fn tag_badge(th: &Theme, hue: TagHue, label: &str) -> rune::El;
pub const FONTS: &[&[u8]];
pub const FAMILIES: (&str, &str);
```

`AppState` gains `pub theme: ThemePref` (registration point `state.rs`).

## UI

A `theme-gallery` scene that shows every status dot, every env badge, buttons in each `ButtonVariant`, a
`TextInput`, mono text, and the prod frame, in rows keyed `theme/status/<hue>`, `theme/env/<hue>`,
`theme/buttons`, `theme/mono`, `theme/prod-frame`. Scenes: `theme-gallery` (light and dark via `--snap-all`).

## Acceptance criteria

- [ ] Unit test: every `WbTokens` colour except `unknown` has contrast ≥ 3:1 against `kit.c.bg_base`, and
      every badge `fg` ≥ 4.5:1 against its `bg`, in both appearances.
- [ ] Unit test: light kit `c.text_accent` has ≥ 4.5:1 against `c.bg_base`.
- [ ] `rune::Runtime` test: with `Env { system_dark: true, .. }` and `ThemePref::System` the root background is
      the dark `bg`; with `ThemePref::Light` it is white regardless of the env.
- [ ] `--tree` assertion on `theme-gallery`: the five `theme/status/*` and five `theme/env/*` keys exist.
- [ ] `--snap` reviewed: `theme-gallery-light.png` and `-dark.png` render identically on two machines
      (fonts bundled; compare hashes or by eye).
- [ ] `empty` scene from WB-001 now uses the themed kit.

## Out of scope

Persisting `ThemePref` (WB-007), the toolbar toggle (WB-003), syntax colours (rune-kit's `SyntaxTheme::from_kit`
is used as is by WB-025), chart palettes (WB-032).

## Files

- `wb-app/src/theme/mod.rs`, `wb-app/src/theme/tokens.rs`, `wb-app/src/theme/fonts.rs`,
  `wb-app/assets/fonts/*` (+ licences), `wb-app/src/scenes/theme_gallery.rs`.
- Registration points: `scenes.rs` (+1 line), `state.rs` (+1 field).

## Notes

- The hex values are a proposal; the ClickHouse brand yellow is the anchor. Record the final values in
  [04-decisions.md](../design/04-decisions.md) if a person changes them.
- `rune_kit::Badge` has only `Neutral`, `Accent`, `Subtle` variants and no custom colours, so env badges are
  app-drawn (`el().fill(bg).radius(..)` + `text`) in the kit's `small_medium` type.
- `Kit::from_palette` steps layer lightness from `bg` and derives borders and hover from `fg`; check the
  result in the gallery before tuning individual `k.c.*` fields.
