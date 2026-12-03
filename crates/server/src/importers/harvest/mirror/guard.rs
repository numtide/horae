//! Read only while mirrored (FR-020, research R-7): the shared operations
//! ask `ops::upstream::gate` before they change a record of a mirrored kind,
//! so no surface can skip it, and Harvest's answer ([`super::upstream`]) is
//! this guard. The pass writes through the importer, which never asks.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::harvest_mirror::MirrorEntity;
use crate::ops::OpError;

/// The refusal's stable reason, which the adapters map (contracts/mirror.md).
pub const READ_ONLY: &str = "harvest_mirror_read_only";

pub(super) const MESSAGE: &str =
    "Synced from Harvest: edit this in Harvest while the mirror is on.";

/// Refuses while the organization's mirror is on or paused (only turning it
/// off hands the records back, FR-023): `record` names an existing record,
/// refused when it came from Harvest; `None` is a new record of `entity`'s
/// kind, always refused. A transaction marked by [`begin_replay_in`] is let
/// through: the setting must hold this transaction's own id, so a value left
/// on the pooled connection's session matches no later transaction.
pub async fn guard(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    record: Option<Uuid>,
) -> Result<(), OpError> {
    if refuses(conn, org_id, entity, record).await? {
        Err(refusal())
    } else {
        Ok(())
    }
}

/// Whether [`guard`] refuses `record`: the question without the error.
pub(super) async fn refuses(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    record: Option<Uuid>,
) -> Result<bool, OpError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM harvest_mirrors WHERE org_id = $1 AND state <> 'off')
              AND NOT COALESCE(current_setting('horae.replay', true) = txid_current()::text, false)
              AND ($3::uuid IS NULL OR EXISTS(
                    SELECT 1 FROM harvest_import_map
                     WHERE org_id = $1 AND harvest_entity_type = $2::text::harvest_entity_type
                       AND horae_id = $3)) AS "refused!""#,
        org_id,
        entity.as_str(),
        record,
    )
    .fetch_one(conn)
    .await?)
}

/// Marks the open transaction as a replay of the shadow operations, which
/// [`guard`] lets through. The value is the transaction's own id, set
/// transaction-local, so even a copy that leaked to the session matches no
/// later transaction.
pub async fn begin_replay_in(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query!("SELECT set_config('horae.replay', txid_current()::text, true)")
        .fetch_one(conn)
        .await?;
    Ok(())
}

/// What [`guard`] returns, for adapters' tests and for refusals decided
/// elsewhere.
pub fn refusal() -> OpError {
    OpError::conflict(MESSAGE).with_reason(READ_ONLY)
}

/// Which of `records` came from Harvest while the mirror is on or paused:
/// the read side of [`guard`], for the "Synced from Harvest" marking.
pub async fn mirrored_ids(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    records: &[Uuid],
) -> Result<std::collections::HashSet<Uuid>, OpError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT m.horae_id FROM harvest_import_map m
            WHERE m.org_id = $1 AND m.harvest_entity_type = $2::text::harvest_entity_type
              AND m.horae_id = ANY($3)
              AND EXISTS(SELECT 1 FROM harvest_mirrors WHERE org_id = $1 AND state <> 'off')"#,
        org_id,
        entity.as_str(),
        records,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect())
}
