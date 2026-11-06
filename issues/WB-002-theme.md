# WB-002 — ClickHouse dark brand theme on `rune_kit::Kit`

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M0 | wb-app | S | WB-001 | WB-003 |

## Summary

Give the app ClickHouse's look: the dark brand palette from clickhouse.com (near-black neutrals, ClickHouse yellow
`#FAFF69`, Inter and Inconsolata), as a `rune_kit::Kit` built with `Kit::from_palette_focus` and then pinned to the
brand values. Dark only, whatever the system appearance (D-16). Add the app's own tokens for status dots,
environment-tag badges and the prod editor frame, and bundle the fonts so headless snapshots are identical on every
machine.

## Why

The app should feel like a ClickHouse product next to clickhouse.com and the Cloud console, not a generic IDE. Every
screen reads colours and type from one place ([02-ux.md](../design/02-ux.md#window)), and the status and env-tag
vocabulary must look the same in the sidebar, fleet, map and tabs. Deterministic fonts keep `--snap` review
meaningful for the swarm ([D-01](../design/04-decisions.md)).

## User stories

- As a ClickHouse user, the app reads as ClickHouse: the same black, greys and yellow as clickhouse.com.
- As an operator, a `prod` badge and a failed status dot never look alike.

## Behaviour

### Source palette

Taken from clickhouse.com's stylesheets on 2026-11-06 (Tailwind custom properties and the `body` rule). These are
the only base colours the theme uses; everything else derives from them.

| Brand token | Hex | Role on the site |
| --- | --- | --- |
| page | `#131312` | `body` background (the site lays a `#292924 → #0f0f0f` gradient over it) |
| `neutral-950` | `#0A0A0A` | deepest background |
| `neutral-900` | `#151515` | panels |
| `neutral-800` | `#1D1D1D` | raised panels |
| `neutral-750` | `#1F1F1C` | warm raised surface |
| `neutral-725` | `#282828` | cards, inputs |
| `neutral-700` | `#414141` | borders, hover fills |
| `neutral-600` | `#606060` | faint text, strong borders |
| `neutral-400` | `#A0A0A0` | muted text (`--lead-color`) |
| `neutral-200` | `#DFDFDF` | body text (`body { color }`) |
| white | `#FFFFFF` | headings (`--heading-color`) |
| `primary-300` | `#FAFF69` | ClickHouse yellow: primary buttons, accents, glows |
| `primary-400` | `#EEF400` | yellow hover |
| `primary-500` | `#9FA300` | yellow pressed / dimmed |
| `primary-800` | `#1F2014` | yellow-tinted dark surface (selection, active row) |
| ink on yellow | `#161517` | text on yellow buttons |
| `green-500` | `#00C758` | success |
| `amber-500` | `#F99C00` | warning |
| `red-500` / `red-400` | `#FB2C36` / `#FF6568` | danger / danger text |
| `blue-400` | `#54A2FF` | info, links |
| Fonts | Inter (body), Inconsolata (mono) | basier / Söhne headings are licensed brand faces: not bundled |

### Kit

- `Kit::from_palette_focus(PaletteSeed { bg: #131312, fg: #DFDFDF, accent: #FAFF69 }, PaletteFocus::Accent)`, then
  pin the fields where derivation would drift from the brand:

  | Kit field | Value | Why |
  | --- | --- | --- |
  | `c.page`, `c.bg_base` | `#131312` | the site's page colour |
  | `c.bg_deep` | `#0A0A0A` | sidebar and dock behind the main pane |
  | `c.layer_*` (step 1 → 4) | `#151515`, `#1D1D1D`, `#1F1F1C`, `#282828` | the site's panel scale (check field names in `kit.rs`) |
  | `c.text_base` / `c.text_muted` / `c.text_faint` | `#DFDFDF` / `#A0A0A0` / `#606060`* | body, lead, faint |
  | `c.text_strong` | `#FFFFFF` | headings, field text, selected rows (rune-kit reads `text_strong` for titles) |
  | `c.text_contrast`, `c.icon_contrast` | `#161517` | ink on `bg_contrast` and on accent badges, so it stays dark |
  | `c.border_muted` / `c.border_base` / `c.border_strong` | `#282828` / `#414141` / `#606060` | |
  | `c.bg_accent`, `c.bg_icon_button_contrast`, `c.submit_highlight` | `#FAFF69` | accent fill; `Submit` buttons fill with `bg_icon_button_contrast`, `submit_highlight` is their sheen |
  | `c.submit_hover` | `#EEF400` | |
  | `c.submit_fg`, `c.submit_icon` | `#161517` | ink on yellow (16.9:1) |
  | `c.text_accent`, `c.icon_accent` | `#FAFF69` | 17:1 on `#131312` |
  | `c.border_focus` | `#FAFF69` | yellow focus ring, as the site's ring glow |
  | `c.success` / `c.warning` / `c.danger` / `c.info` | `#00C758` / `#F99C00` / `#FF6568` / `#54A2FF` | |
  | selection (`k.selection()` source) | `text_accent` (`#FAFF69`) | rune-kit fixes the alpha: 30 % for text selection, 24 % for table and tree rows (site uses `#faff6933`); the active sidebar row uses `primary-800` |

  \* `#606060` is 2.9:1 on `#131312`, below the 3:1 floor for text; `text_faint` is used only for decoration and
  disabled text, never for information. If an acceptance check needs 3:1, use `#6E6E6E`.
- Use `from_palette_focus` with `PaletteFocus::Accent` (the yellow ring reads on every dark surface). Keep hover and
  press as `from_palette` derives them (`fg` at low alpha), checked in the gallery.
- No light kit, no `ThemePref`, no system-appearance switch (D-16). Headless runs pass `--theme dark`; the view
  ignores `cx.system_dark()`.
- Kits are built once and cached (`OnceLock`, or `thread_local!` if `Kit` is not `Sync`).

### App tokens (`WbTokens`)

| Token | Value | Used for |
| --- | --- | --- |
| `status.running` | `#00C758` | ● running |
| `status.transition` | `#F99C00` | ◐ idle / starting / stopping / awaking / provisioning (pulses) |
| `status.stopped` | `#A0A0A0` ring | ○ stopped (hollow) |
| `status.failed` | `#FB2C36` | ✕ failed / unreachable / degraded |
| `status.unknown` | `#606060` | ? unknown |
| `env.dev` | `#A0A0A0` on `#282828` | `dev` badge |
| `env.test` | `#54A2FF` on its 16 % tint | `test` badge |
| `env.staging` | `#C27AFF` on its 16 % tint | `staging` badge (not a site colour; Tailwind purple-400, proposed) |
| `env.prod` | `#FF6568` on its 18 % tint, 1 pt `#FB2C36` border | `prod` badge |
| `env.custom` | `#DFDFDF` on `#282828` | user tags |
| `editor.prod_frame` | `#FB2C36` | 2 pt top edge of a prod query editor |
| `accent.glow` | `#FAFF69` at 20 % | focused graph node, active tab underline |

Tints are the badge foreground mixed over `#131312` in OKLab. Status is told apart from env by shape as well as hue:
status is an 8 pt dot, ring or glyph; env is a text badge with a rounded rect. The yellow is reserved for primary
actions, focus and the active selection, never for a status, so "yellow = what I'm doing now" stays unambiguous.

### Helpers and fonts

- `theme::status_dot(t, StatusHue, pulsing)` draws the 8 pt glyph; transitional states pulse with
  `.looping(LoopSpec::opacity(..))`, which Rune holds still under Reduce Motion.
- `theme::tag_badge(th, TagHue, label)` draws env badges (rune-kit's `Badge` has no custom colours).
- **Fonts**: `AppSpec::fonts` replaces Rune's built-in Inter, and native Rune bundles no mono face. Bundle Inter
  Regular, Medium, SemiBold (OFL, from Rune at the pinned rev, `crates/rune/assets/`) and Inconsolata 3.001 Regular, Medium (the Google Fonts build, WOFF2 decoded to TTF with its tables unchanged)
  (OFL, from Google Fonts' release, licence alongside), and set `families: ("Inter", "Inconsolata")`. SQL, chctl
  commands, the terminal and the results grid's numbers use `Family::Mono`. Check Inconsolata's metrics in the
  terminal grid (WB-041) early; IBM Plex Mono is the fallback if its line height or box-drawing glyphs fall short.

## Data and commands

```rust
// wb-app/src/theme/mod.rs
pub mod brand;   // the source palette above as `pub const NAME: rune::Color`, one per row
pub enum StatusHue { Running, Transition, Stopped, Failed, Unknown }
pub enum TagHue { Dev, Test, Staging, Prod, Custom }
pub struct BadgeColors { pub fg: rune::Color, pub bg: rune::Color, pub border: Option<rune::Color> }
pub struct WbTokens { pub status: [rune::Color; 5], pub env: [BadgeColors; 5], pub prod_frame: rune::Color,
                      pub accent_glow: rune::Color }
pub struct Theme { pub kit: &'static rune_kit::Kit, pub t: &'static WbTokens }
pub fn theme() -> Theme;
pub fn kit() -> &'static rune_kit::Kit;
pub fn tokens() -> &'static WbTokens;
pub fn status_dot(t: &WbTokens, hue: StatusHue, pulsing: bool) -> rune::El;
pub fn tag_badge(th: &Theme, hue: TagHue, label: &str) -> rune::El;
pub const FONTS: &[&[u8]];
pub const FAMILIES: (&str, &str);
```

No `AppState` field: the theme has no state.

## UI

A `theme-gallery` scene showing the brand palette as swatches, every status dot, every env badge, buttons in each
`ButtonVariant`, a `TextInput` (focused, to show the yellow ring), mono text, a selected row and the prod frame, in
rows keyed `theme/brand`, `theme/status/<hue>`, `theme/env/<hue>`, `theme/buttons`, `theme/mono`,
`theme/selection`, `theme/prod-frame`.

## Acceptance criteria

- [ ] Unit test: `brand` constants equal the hex values in the source table (guards accidental edits).
- [ ] Unit test: `c.text_base` ≥ 7:1, `c.text_muted` ≥ 4.5:1 and every `WbTokens` status colour except `unknown`
      ≥ 3:1 against `c.bg_base`; every badge `fg` ≥ 4.5:1 against its `bg`; `c.submit_fg` ≥ 7:1 against
      `c.bg_accent`.
- [ ] `rune::Runtime` test: with `Env { system_dark: false, .. }` the root background is still `#131312`.
- [ ] `--tree` assertion on `theme-gallery`: the `theme/brand`, five `theme/status/*` and five `theme/env/*` keys
      exist.
- [ ] `--snap` reviewed: `theme-gallery.png` side by side with a clickhouse.com screenshot; the blacks, greys and
      yellow match by eye, and it renders identically on two machines (fonts bundled).
- [ ] The `empty` scene from WB-001 now uses the themed kit.

## Out of scope

A light theme (D-16), the site's background gradient (flat `#131312` reads better behind dense tables), the licensed
heading faces, syntax colours (rune-kit's `SyntaxTheme::from_kit` is used as is by WB-025, then tuned there if the
yellow keyword colour is too loud), chart palettes (WB-032).

## Files

- `wb-app/src/theme/mod.rs`, `wb-app/src/theme/brand.rs`, `wb-app/src/theme/tokens.rs`,
  `wb-app/src/theme/fonts.rs`, `wb-app/assets/fonts/*` (+ licences), `wb-app/src/scenes/theme_gallery.rs`.
- Registration point: `scenes.rs` (+1 scene line, +1 `pub mod theme_gallery;`).
- Wiring: `main.rs` (`mod theme;`, `fonts`, `families`) and `view.rs` (the themed kit, and the gallery when its
  scene is on: the theme has no state, so the scene sets a process-wide flag).

## Notes

- `Kit::from_palette` steps layer lightness from `bg` and derives borders and hover from `fg`; pin the fields in the
  Kit table after it runs, then check the gallery before tuning anything else. Confirm the exact `layer_*` field
  names in `rune-kit/src/kit.rs` at the pinned rev.
- Values were read from clickhouse.com's CSS on 2026-11-06; if brand guidelines from design differ, they win, and
  this table and `brand.rs` change together.

## Log


- 2026-11-06 — merged. Landed: `wb-app/src/theme/` (brand constants, `Kit` pinned to the ClickHouse dark palette via
  `from_palette_focus(.., Accent)`, `WbTokens` for status/env/prod-frame, `status_dot` and `tag_badge`), bundled Inter
  (Regular/Medium/SemiBold, from Rune's assets) and Inconsolata 3.001 (decoded from Google Fonts WOFF2 to TTF, OFL
  licences included), the `theme-gallery` scene, the themed `empty` scene, contrast and Runtime tests. Doc fixes in this
  issue: `text_contrast` stays dark ink (#161517) and headings use `text_strong`; Submit fills from
  `bg_icon_button_contrast`; selection alpha is fixed by rune-kit (30 %/24 %). Left: side-by-side check against a
  clickhouse.com screenshot; WB-041-B should check Inconsolata box-drawing joins at the grid's line height (U+23BF is
  missing from the font).
