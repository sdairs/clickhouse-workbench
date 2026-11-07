//! The safety policy (WB-022, D-12): how much confirmation an action on a target needs, from its
//! environment tag, and whether its queries default to read-only. Lifecycle features (WB-013,
//! WB-015, WB-019, WB-020) ask here; WB-049 adds query rules beside it (`safety/query.rs`).
//!
//! | Action | untagged / dev / test / custom | staging | prod |
//! | --- | --- | --- | --- |
//! | Start, Wake | None | None | None |
//! | Stop, Stop all — local | None | Simple | TypedName |
//! | Stop — Cloud (and remote) | Simple | Simple | TypedName |
//! | Scale, Update | Simple | Simple | TypedName |
//! | Reset password | Simple | Simple | TypedName |
//! | Remove — local (deletes data) | Simple | TypedName | TypedName |
//! | Delete — Cloud service or Postgres | TypedName | TypedName | TypedName |

pub mod query;

use crate::env_tags::EnvTags;
use crate::model::{EnvTag, Location, Target};
use crate::target_id::TargetId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind {
    Start,
    Wake,
    Stop,
    /// Stop every server in a section: see [`SafetyPolicy::confirmation_for_all`].
    StopAll,
    Scale,
    Update,
    ResetPassword,
    /// Remove a local server and its data.
    Remove,
    /// Delete a Cloud service or Cloud Postgres.
    Delete,
}

impl ActionKind {
    pub const ALL: [ActionKind; 9] = [
        ActionKind::Start,
        ActionKind::Wake,
        ActionKind::Stop,
        ActionKind::StopAll,
        ActionKind::Scale,
        ActionKind::Update,
        ActionKind::ResetPassword,
        ActionKind::Remove,
        ActionKind::Delete,
    ];
}

/// How much an action asks before it runs, least to most (`Ord` gives the strictest).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Confirmation {
    /// Runs at once.
    None,
    /// A confirm dialog.
    Simple,
    /// The confirm dialog with the target's display name typed.
    TypedName,
}

/// The table's columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    /// Untagged, dev, test or a custom label.
    Other,
    Staging,
    Prod,
}

fn column(tag: Option<&EnvTag>) -> Column {
    match tag {
        Some(EnvTag::Prod) => Column::Prod,
        Some(EnvTag::Staging) => Column::Staging,
        _ => Column::Other,
    }
}

/// One cell of the table.
fn level(action: ActionKind, local: bool, col: Column) -> Confirmation {
    use Column::*;
    use Confirmation::{None as Free, Simple, TypedName as Typed};
    match (action, col) {
        (ActionKind::Start | ActionKind::Wake, _) => Free,
        (ActionKind::Delete, _) | (_, Prod) => Typed,
        (ActionKind::Stop | ActionKind::StopAll, Other) if local => Free,
        (ActionKind::Stop | ActionKind::StopAll, _) => Simple,
        (ActionKind::Scale | ActionKind::Update | ActionKind::ResetPassword, _) => Simple,
        (ActionKind::Remove, Other) => Simple,
        (ActionKind::Remove, Staging) => Typed,
    }
}

/// The policy over a set of tags. Additive: WB-049 adds query rules.
#[derive(Clone, Copy, Debug)]
pub struct SafetyPolicy<'a> {
    tags: &'a EnvTags,
}

impl<'a> SafetyPolicy<'a> {
    pub fn new(tags: &'a EnvTags) -> Self {
        Self { tags }
    }

    pub fn env(&self, id: &TargetId) -> Option<&'a EnvTag> {
        self.tags.get(id)
    }

    pub fn is_prod(&self, id: &TargetId) -> bool {
        self.env(id).is_some_and(EnvTag::is_prod)
    }

    /// The tag the policy goes by: the stored one, else what the target carries.
    fn tag_of<'t>(&self, t: &'t Target) -> Option<&'t EnvTag>
    where
        'a: 't,
    {
        self.env(&t.id).or(t.env.as_ref())
    }

    pub fn confirmation_for(&self, action: ActionKind, target: &Target) -> Confirmation {
        let local = matches!(target.location, Location::Local { .. });
        level(action, local, column(self.tag_of(target)))
    }

    /// The strictest level among `targets` (`Stop all` on a section); `None` for no targets.
    pub fn confirmation_for_all<'t>(
        &self,
        action: ActionKind,
        targets: impl IntoIterator<Item = &'t Target>,
    ) -> Confirmation {
        targets
            .into_iter()
            .map(|t| self.confirmation_for(action, t))
            .max()
            .unwrap_or(Confirmation::None)
    }

    /// Whether queries against `target` start read-only (WB-025, WB-049): true for prod.
    pub fn query_readonly_default(&self, target: &Target) -> bool {
        self.tag_of(target).is_some_and(EnvTag::is_prod)
    }
}

#[cfg(test)]
mod tests;
