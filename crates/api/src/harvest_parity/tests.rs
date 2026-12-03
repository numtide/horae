use axum::http::StatusCode;
use horae_core::parity::FieldDiff;
use horae_core::permissions::catalog::BuiltInProfile;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::testing;

fn finding(fields: Vec<FieldDiff>) -> ParityFinding {
    ParityFinding {
        id: Uuid::nil(),
        layer: "records".into(),
        entity: "time_entry".into(),
        harvest_id: Some(11),
        horae_id: None,
        aggregate_key: None,
        class: "different".into(),
        rule: None,
        fields,
        bound: None,
        confirmed: true,
        first_seen_run_id: Uuid::nil(),
    }
}

#[test]
fn a_finding_is_one_row_per_field_quoted_as_rfc_4180() {
    let csv = csv(&[
        finding(vec![
            FieldDiff::new("minutes", "90", "75"),
            FieldDiff::new("notes", "said \"hi\", twice", "line\nbreak"),
        ]),
        ParityFinding {
            class: "missing_in_horae".into(),
            ..finding(Vec::new())
        },
    ])
    .unwrap();
    let text = String::from_utf8(csv).unwrap();
    let nil = Uuid::nil();
    assert_eq!(
        text,
        format!(
            "layer,entity,harvest_id,horae_id,aggregate_key,bound,class,rule,confirmed,field,harvest_value,horae_value,first_seen_run_id\n\
             records,time_entry,11,,,,different,,true,minutes,90,75,{nil}\n\
             records,time_entry,11,,,,different,,true,notes,\"said \"\"hi\"\", twice\",\"line\nbreak\",{nil}\n\
             records,time_entry,11,,,,missing_in_horae,,true,,,,{nil}\n"
        )
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn only_administrators_download_findings(pool: PgPool) {
    let admin = testing::seed(&pool, BuiltInProfile::Administrator).await;
    let member = testing::add_person(&pool, &admin, BuiltInProfile::Member).await;
    let (run, job) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query!(
        "INSERT INTO harvest_parity_runs (id, org_id, job_id, status) VALUES ($1, $2, $3, 'succeeded')",
        run,
        admin.org_id,
        job,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        r#"INSERT INTO harvest_parity_findings
             (id, org_id, run_id, layer, entity, harvest_id, class, fields, fingerprint, first_seen_run_id)
           VALUES ($1, $2, $3, 'records', 'time_entry', 11, 'different',
                   '[{"field":"minutes","harvest":"90","horae":"75"}]', $4, $3)"#,
        Uuid::now_v7(),
        admin.org_id,
        run,
        &[0_u8; 32][..],
    )
    .execute(&pool)
    .await
    .unwrap();
    for id in [run, job] {
        let response = super::response(&pool, admin.org_id, admin.user_id, id)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/csv; charset=utf-8"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("records,time_entry,11,,,,different,,false,minutes,90,75,"));
    }
    assert_eq!(
        super::response(&pool, member.org_id, member.user_id, run)
            .await
            .unwrap_err(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        super::response(&pool, admin.org_id, admin.user_id, Uuid::now_v7())
            .await
            .unwrap_err(),
        StatusCode::NOT_FOUND
    );
}
