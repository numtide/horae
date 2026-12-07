//! What Harvest says that the mirror leaves to an administrator, in
//! `harvest_mirror_differences`.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::harvest_mirror::DifferenceKind;

fn kind_text(kind: DifferenceKind) -> &'static str {
    match kind {
        DifferenceKind::Member => "member",
        DifferenceKind::Manager => "manager",
        DifferenceKind::Email => "email",
        DifferenceKind::Active => "active",
        DifferenceKind::Billing => "billing",
    }
}

pub(crate) fn kind_of(text: &str) -> DifferenceKind {
    match text {
        "member" => DifferenceKind::Member,
        "manager" => DifferenceKind::Manager,
        "email" => DifferenceKind::Email,
        "billing" => DifferenceKind::Billing,
        _ => DifferenceKind::Active,
    }
}

/// Records `(harvest, horae)` values that differ, or forgets the difference
/// when Harvest and Horae agree again. Rewrites a row only when its values
/// change, so a pass that reads an unchanged record writes nothing.
pub(super) async fn note(
    conn: &mut PgConnection,
    org_id: Uuid,
    (kind, harvest_id): (DifferenceKind, i64),
    (user_id, project_id): (Option<Uuid>, Option<Uuid>),
    values: Option<(String, String)>,
) -> sqlx::Result<()> {
    let kind = kind_text(kind);
    match values {
        Some((harvest, horae)) => {
            sqlx::query!(
                "INSERT INTO harvest_mirror_differences
                   (org_id, kind, harvest_id, user_id, project_id, harvest_value, horae_value)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (org_id, kind, harvest_id) DO UPDATE
                    SET user_id = EXCLUDED.user_id, project_id = EXCLUDED.project_id,
                        harvest_value = EXCLUDED.harvest_value, horae_value = EXCLUDED.horae_value,
                        seen_at = now()
                  WHERE (harvest_mirror_differences.user_id, harvest_mirror_differences.project_id,
                         harvest_mirror_differences.harvest_value, harvest_mirror_differences.horae_value)
                        IS DISTINCT FROM (EXCLUDED.user_id, EXCLUDED.project_id,
                                          EXCLUDED.harvest_value, EXCLUDED.horae_value)",
                org_id,
                kind,
                harvest_id,
                user_id,
                project_id,
                harvest,
                horae,
            )
            .execute(conn)
            .await?;
        }
        None => {
            sqlx::query!(
                "DELETE FROM harvest_mirror_differences WHERE org_id = $1 AND kind = $2 AND harvest_id = $3",
                org_id,
                kind,
                harvest_id,
            )
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}
