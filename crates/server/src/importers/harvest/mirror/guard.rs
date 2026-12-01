//! Read only while mirrored (FR-020, research R-7): the shared operations
//! call [`guard`] before they change a record of a mirrored kind, so no
//! surface can skip it. The pass writes through the importer, which never
//! calls it.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::harvest_mirror::MirrorEntity;
use crate::ops::OpError;

/// The refusal's stable reason, which the adapters map (contracts/mirror.md).
pub const READ_ONLY: &str = "harvest_mirror_read_only";

const MESSAGE: &str = "Synced from Harvest: edit this in Harvest while the mirror is on.";

/// Refuses while the organization's mirror is on or paused (only turning it
/// off hands the records back, FR-023): `record` names an existing record,
/// refused when it came from Harvest; `None` is a new record of `entity`'s
/// kind, always refused. A replay (`ops::begin_replay`) is let through: its
/// transaction-local `horae.replay` setting cannot outlive its transaction,
/// which never commits.
pub async fn guard(
    conn: &mut PgConnection,
    org_id: Uuid,
    entity: MirrorEntity,
    record: Option<Uuid>,
) -> Result<(), OpError> {
    let refused = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM harvest_mirrors WHERE org_id = $1 AND state <> 'off')
              AND NOT COALESCE(current_setting('horae.replay', true) = 'on', false)
              AND ($3::uuid IS NULL OR EXISTS(
                    SELECT 1 FROM harvest_import_map
                     WHERE org_id = $1 AND harvest_entity_type = $2::text::harvest_entity_type
                       AND horae_id = $3)) AS "refused!""#,
        org_id,
        entity.as_str(),
        record,
    )
    .fetch_one(conn)
    .await?;
    if refused { Err(refusal()) } else { Ok(()) }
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
