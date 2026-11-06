# WB-022 — Environment tags (dev/test/staging/prod) and prod guardrails

| Milestone | Crate(s) | Size | Depends on | Blocks |
| --- | --- | --- | --- | --- |
| M1 | wb-core, wb-app | S | WB-006 | WB-013, WB-015, WB-019, WB-020, WB-037, WB-049, WB-051 |

## Summary

Lets a person tag any target `dev`, `test`, `staging`, `prod` or a custom label, stores the tags in
`~/.clickhouse/workbench/env-tags.toml`, shows them as fixed-hue badges everywhere a target appears, suggests a
tag from the target's name or Cloud resource tags without ever setting one, and provides the safety-policy hooks
(confirmation level per action, read-only default) and the typed-name confirmation dialog that lifecycle features
and WB-049 use.

## Why

Principle 4 (safe around prod) and D-12. Lifecycle issues WB-013, WB-019 and WB-020 land before WB-049 and need
one place that decides "does this action need the name typed?".

## User stories

- As an Operator, I tag `prod-eu` prod and from then on stopping it asks me to type its name.
- As a Builder, I see a dashed "prod?" suggestion on `orders-prod` and accept it with one click.
- As an Operator, I am asked to confirm before removing the prod tag from a target.

## Behaviour

- **Tag values**: `EnvTag::{Dev, Test, Staging, Prod, Custom(String)}`; untagged is the absence of a tag
  (`Option<EnvTag>`). Custom labels are 1–24 chars of `[a-z0-9-]`, lowercased.
- **Badges** (`env_badge(Option<&EnvTag>, &Theme) -> Option<El>`): a thin wrapper over WB-002's
  `theme::tag_badge(th, TagHue, label)` — `dev` neutral, `test` blue, `staging` purple, `prod` red, custom
  `TagHue::Custom`; untagged draws nothing. Not `rune_kit::Badge`, which has no custom colours. Used by every row
  builder (WB-012, WB-015, WB-017, WB-020, WB-021), the inspector, the Fleet (WB-023) and the toolbar target picker.
- **Picker**: "Set environment…" in every target's context menu (registered once for all target kinds through
  WB-009's registry) opens a submenu with radio items None, dev, test, staging, prod, and "Custom…" (a small
  `TextInput`); also `env_picker(..)` as a `Select` for the inspector and WB-021's dialog. Setting prod needs no
  confirmation. Changing a prod tag to anything else asks "Remove prod protections from <name>?" (simple confirm).
- **Suggestions** (`suggest(&Target) -> Option<Suggestion>`), never applied without a click:
  1. a Cloud service's resource tag with key `env`, `environment` or `stage` (case-insensitive) whose value maps
     below → that tag (reason "Cloud tag env=prod");
  2. else tokens of the display name, and for remotes also the group and the host's first label, split on any
     non-alphanumeric character and lowercased, matched **whole-token**: `prod`, `production`, `prd`, `live` → prod;
     `staging`, `stage`, `stg`, `preprod`, `uat` → staging; `test`, `testing`, `qa`, `ci` → test; `dev`,
     `develop`, `development`, `local`, `sandbox` → dev. Highest of prod > staging > test > dev wins;
  3. else a local target (ClickHouse or Postgres) → dev (reason "local server");
  4. else none.
  A suggestion renders as a dashed badge with a trailing `?` ("prod?"). Clicking it offers "Tag as prod" and
  "Dismiss". Dismissals are stored, so the suggestion does not return for that target and value.
  `product-analytics` does not match prod (tokens `product`, `analytics`).
- **Storage** (`env-tags.toml`), read at start and on focus when its mtime changed, written atomically:

```toml
version = 1

[tags]
"local-clickhouse:%2FUsers%2Fme%2Facme:default"      = "dev"
"local-postgres:%2FUsers%2Fme%2Facme:default-pg17"   = "dev"
"cloud-service:6d2c…:0b7e…"                          = "prod"
"cloud-postgres:6d2c…:91aa…"                         = "prod"
"remote:8d6c3a52-1f0e-4a8e-9b51-0c2d6e5f7a10"        = "custom:perf"

[dismissed]
"cloud-service:6d2c…:44f1…" = ["prod"]
```

  Keys are WB-006's `TargetId::key()` (percent-encoded, parsed back with `TargetId::from_key`). Values:
  `dev`, `test`, `staging`, `prod`, `custom:<label>`. Unknown keys and values are preserved; an unknown value
  reads as untagged and is shown in the inspector as "unrecognised tag <value>". A tag for a target that is not
  currently in the inventory is kept (it may come back).
- **Inventory**: `InventoryStore` (WB-006) applies tags when targets are inserted or refreshed, and re-applies on
  change, so `Target.env` is always current; tag changes do not trigger chctl calls.
- **Safety policy** (`wb-core/src/safety/mod.rs`), consumed by WB-013, WB-015, WB-019, WB-020 and extended by WB-049:

| Action | untagged / dev / test / custom | staging | prod |
| --- | --- | --- | --- |
| Start, Wake | None | None | None |
| Stop, Stop all — local | None | Simple | TypedName |
| Stop — Cloud | Simple | Simple | TypedName |
| Scale, Update | Simple | Simple | TypedName |
| Reset password | Simple | Simple | TypedName |
| Remove — local (deletes data) | Simple | TypedName | TypedName |
| Delete — Cloud service or Postgres | TypedName | TypedName | TypedName |

  `query_readonly_default(&Target) -> bool` is `true` for prod (WB-025/WB-049 read it). `Stop all` on a section
  uses the strictest level among the targets it would stop.
- **Typed-name confirmation** (`confirm::request(ConfirmRequest)` in the env_tags feature): a `Dialog` with title,
  body lines (what will be lost), the exact command(s) it will run, a destructive confirm button, and when the
  level is TypedName a field "Type <name> to confirm" — Confirm is enabled only when the trimmed input equals the
  target's display name exactly (case-sensitive). Escape or Cancel resolves `false`. `Simple` shows the same dialog
  without the field; `None` resolves `true` without UI.

## Data and commands

- No clickhousectl commands. Reads Cloud resource `tags[]` from WB-017's `Service` facts.
- Types:

```rust
pub enum EnvTag { Dev, Test, Staging, Prod, Custom(String) }
pub struct EnvTags { /* load, save, get, set, clear, dismiss, is_dismissed */ }
pub struct Suggestion { pub tag: EnvTag, pub reason: String }
pub fn suggest(t: &Target) -> Option<Suggestion>;
pub enum ActionKind { Start, Wake, Stop, StopAll, Scale, Update, ResetPassword, Remove, Delete }
pub enum Confirmation { None, Simple, TypedName }
pub struct SafetyPolicy<'a> { tags: &'a EnvTags }
impl SafetyPolicy<'_> {
    pub fn env(&self, id: &TargetId) -> Option<&EnvTag>;
    pub fn is_prod(&self, id: &TargetId) -> bool;
    pub fn confirmation_for(&self, action: ActionKind, target: &Target) -> Confirmation;
    pub fn query_readonly_default(&self, target: &Target) -> bool;
}
```

## UI

- WB-002's `theme::tag_badge` (four hues + custom), `Menu` submenu with radio items, `Select`, `TextInput`, `Dialog`.
- Keys: a badge is keyed `<row key>/env`; a suggestion `<row key>/env-suggest`; `env_tags/menu`,
  `env_tags/menu/<none|dev|test|staging|prod|custom>`, `env_tags/custom-input`, `env_tags/picker`,
  `env_tags/suggest-menu`, `env_tags/confirm`, `env_tags/confirm/typed`, `env_tags/confirm/ok`,
  `env_tags/confirm/cancel`. (`env_tags/confirm` keys the dialog's body; rune-kit keys the panel itself
  `env_tags/confirm-dialog`. The menu is built from rune-kit's popover blocks, since `rune_kit::Menu` items can't
  take these keys.)
- Actions: `env.set` (with a target), `env.clear`.
- Scenes: `env-tags-badges` (all four hues, a custom tag and a suggestion), `env-tags-menu`,
  `env-tags-confirm-typed`, `env-tags-remove-prod`.

## Acceptance criteria

- [ ] `env-tags.toml` round-trips, preserves unknown keys and values, and reads unknown values as untagged — unit tests.
- [ ] Tags are keyed by `TargetId::key()` and survive a restart for every `TargetId` variant — unit test.
- [ ] `suggest` returns prod for `orders-prod`, `PROD_eu`, a Cloud tag `Environment=production`; nothing prod for
      `product-analytics`; dev for an untagged-name local server; respects dismissals — unit tests.
- [ ] `confirmation_for` implements every cell of the table, including Stop all using the strictest level — unit tests.
- [ ] Typed confirm: Confirm stays disabled for `prod-EU` and ` prod-eu x`, enables for `prod-eu` (and
      ` prod-eu ` trimmed) — `rune::Runtime` test typing into `env_tags/confirm/typed`.
- [ ] Choosing prod from the menu tags the target, the row shows the red badge, and the file is written — scripted
      walkthrough over scenario `env-tags-basic` with a `--tree` assertion on `<row key>/env`.
- [ ] Changing prod → dev shows the "Remove prod protections" confirmation; Cancel leaves it prod — `rune::Runtime` test.
- [ ] Nothing is ever tagged without a click: loading targets with prod-looking names writes no tags — unit test.
- [ ] Scenes reviewed — `--snap`.

## Out of scope

- Read-only queries, write detection, the editor's red frame and unlock toggle (WB-049, WB-025). Syncing tags with
  Cloud resource tags (the app never writes Cloud tags for this).

## Files

- `workbench/crates/wb-core/src/env_tags.rs`, `workbench/crates/wb-core/src/safety/mod.rs` (new; WB-049 adds
  `safety/query.rs` beside it) and tests.
- `workbench/crates/wb-app/src/features/env_tags/` (new): `mod.rs`, `badge.rs`, `menu.rs`, `picker.rs`,
  `suggest_ui.rs`, `confirm.rs`, `scenes.rs`, `page.rs` (an "Environments" tab listing every target with its
  badge and menu, until the sidebar rows of WB-012/017/021 carry them) and `tests.rs`.
- Hooks in WB-006's files: `TargetFacts.cloud_tags` (mapped from the service's `tags[]`, read from `extra` until
  WB-017 declares the field) and `InventoryStore::set_env_tags`, which `apply` uses so refreshes keep `Target.env`.
- `workbench/fixtures/env-tags/env-tags.toml` (new).
- Scenario (new): `env-tags-basic`.
- Registration lines: `features/mod.rs`, `actions.rs`, `scenes.rs`. Badge hues are WB-002's `TagHue` tokens.

## Notes

- `Target.env` is `Option<EnvTag>` (WB-006), which this issue relies on. `env_tags.toml` contains project paths (inside `TargetId::key()`); it is a local
  config file, not a fixture or snapshot, so that is acceptable. Fixtures use `/fixture/...` paths.
- The confirmation table is stricter than D-12 for Cloud deletes of non-prod services (always typed). That follows
  D-12's "Cloud deletes also show what will be lost" and costs one field.
- WB-049 adds rules (query write detection, unlock per tab) through `SafetyPolicy`; keep its API additive.

## Log


- 2026-11-06 — merged. Landed: wb-core `env_tags` (tags, custom labels, `env-tags.toml` round-trip keeping unknown
  keys, suggestions from Cloud tags / name tokens / local=dev, dismissals) and `safety::SafetyPolicy` (every cell of the
  confirmation table, prod read-only default); wb-app `features/env_tags/` (badges on WB-002's `tag_badge`, dashed
  "prod?" suggestion, tag menu with Custom…, typed-name confirm dialog, "Remove prod protections", Environments tab),
  seven scenes, Runtime tests and an `env-tags-basic` scenario walkthrough. Hooks into WB-006: `TargetFacts.cloud_tags`
  (from `Service.extra["tags"]`; WB-017 must switch to the typed field) and `InventoryStore::set_env_tags`. Left: the
  file goes through a local helper, and `env.set`/`env.clear` aren't in the palette yet (both FU-02); the sidebar row
  hooks are for WB-012/017/021.
