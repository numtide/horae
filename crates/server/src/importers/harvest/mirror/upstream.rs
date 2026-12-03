//! Harvest's answer to the operations' upstream question (research R-13):
//! while the mirror is on or paused, what came from Harvest and new records
//! of the mirrored kinds are read only ([`super::guard`]).

use uuid::Uuid;

use super::guard::{MESSAGE, READ_ONLY, refuses};
use crate::models::harvest_mirror::MirrorEntity;
use crate::ops::upstream::{Entity, Gate, GateFuture, Refusal, Upstream};
use crate::ops::{Actor, Tx};

/// The Harvest mirror as the owner of the records it brought in.
pub struct HarvestMirror;

impl Upstream for HarvestMirror {
    fn gate<'a>(
        &'a self,
        tx: &'a mut Tx,
        actor: &'a Actor,
        entity: Entity,
        record: Option<Uuid>,
    ) -> GateFuture<'a> {
        Box::pin(async move {
            Ok(
                if refuses(tx, actor.org_id(), mirror_entity(entity), record).await? {
                    Gate::ReadOnly(Refusal {
                        code: READ_ONLY,
                        message: MESSAGE,
                    })
                } else {
                    Gate::Allow
                },
            )
        })
    }
}

fn mirror_entity(entity: Entity) -> MirrorEntity {
    match entity {
        Entity::Client => MirrorEntity::Client,
        Entity::Project => MirrorEntity::Project,
        Entity::Task => MirrorEntity::Task,
        Entity::Person => MirrorEntity::Person,
        Entity::TimeEntry => MirrorEntity::TimeEntry,
        Entity::Invoice => MirrorEntity::Invoice,
    }
}
