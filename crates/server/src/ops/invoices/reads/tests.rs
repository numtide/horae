//! The invoice reads of `/api/v1`: who may read, the page's order and filters,
//! and the update time that "updated since" filters on.

use chrono::{DateTime, Utc};
use horae_core::permissions::catalog::BuiltInProfile;
use horae_core::types::InvoiceStatus;
use sqlx::PgPool;
use uuid::Uuid;

use super::{InvoiceQuery, Source, get, page};
use crate::db::OrganizationLock;
use crate::models::invoice::{InvoiceDraftEdit, InvoiceDraftSave};
use crate::ops::invoices::editing;
use crate::ops::testing::Recorder;
use crate::ops::{Caller, OpError, WriteIsolation, begin_gated, begin_read};
use crate::testing::{SeedIds, add_person, seed};

async fn invoice(pool: &PgPool, ids: &SeedIds, number: &str, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO invoices (id, org_id, client_id, number, status, issued_on, due_on, currency,
                               total_cents)
         VALUES ($1, $2, $3, $4, $5::text::invoice_status, '2026-09-01', '2026-10-01', 'EUR', 12000)",
        id,
        ids.org_id,
        ids.client_id,
        number,
        status,
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

fn query() -> InvoiceQuery {
    InvoiceQuery {
        status: None,
        client_id: None,
        updated_since: None,
        after: None,
        limit: 100,
    }
}

async fn numbers(pool: &PgPool, ids: &SeedIds, query: &InvoiceQuery) -> Vec<String> {
    let mut read = begin_read(pool, Caller::session(ids.org_id, ids.user_id))
        .await
        .unwrap();
    let result = page(&mut read.tx, &read.actor, query).await;
    read.finish(result)
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.item.invoice.number)
        .collect()
}

async fn updated_at(pool: &PgPool, id: Uuid) -> DateTime<Utc> {
    sqlx::query_scalar!(
        r#"SELECT updated_at as "updated_at: DateTime<Utc>" FROM invoices WHERE id = $1"#,
        id
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_page_is_in_id_order_with_one_row_more_than_its_limit(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    for number in ["A-1", "A-2", "A-3"] {
        invoice(&pool, &admin, number, "sent").await;
    }
    let all = numbers(&pool, &admin, &query()).await;
    assert_eq!(all, ["A-1", "A-2", "A-3"]);

    let first = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            limit: 1,
            ..query()
        },
    )
    .await;
    assert_eq!(first, ["A-1", "A-2"], "the limit and one more");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_page_continues_after_the_last_id(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let first = invoice(&pool, &admin, "B-1", "sent").await;
    invoice(&pool, &admin, "B-2", "sent").await;
    let rest = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            after: Some(first),
            ..query()
        },
    )
    .await;
    assert_eq!(rest, ["B-2"]);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn status_and_client_narrow_the_page(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    invoice(&pool, &admin, "C-draft", "draft").await;
    invoice(&pool, &admin, "C-sent", "sent").await;
    invoice(&pool, &admin, "C-paid", "paid").await;
    let sent = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            status: Some(InvoiceStatus::Sent),
            ..query()
        },
    )
    .await;
    assert_eq!(sent, ["C-sent"]);
    let elsewhere = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            client_id: Some(Uuid::now_v7()),
            ..query()
        },
    )
    .await;
    assert!(elsewhere.is_empty());
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_change_advances_updated_at_and_a_no_op_does_not(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let id = invoice(&pool, &admin, "D-1", "sent").await;
    let created = updated_at(&pool, id).await;

    sqlx::query!("UPDATE invoices SET status = status WHERE id = $1", id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(updated_at(&pool, id).await, created, "a no-op save");

    sqlx::query!("UPDATE invoices SET status = 'paid' WHERE id = $1", id)
        .execute(&pool)
        .await
        .unwrap();
    let paid = updated_at(&pool, id).await;
    assert!(paid > created, "{paid} after {created}");

    let since_paid = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            updated_since: Some(paid),
            ..query()
        },
    )
    .await;
    assert_eq!(since_paid, ["D-1"]);
    let later = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            updated_since: Some(paid + chrono::TimeDelta::microseconds(1)),
            ..query()
        },
    )
    .await;
    assert!(later.is_empty());
}

/// A draft of [`invoice`]'s EUR 120.00 as one fee line.
async fn fee_draft(pool: &PgPool, ids: &SeedIds, number: &str) -> Uuid {
    let id = invoice(pool, ids, number, "draft").await;
    let fee = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO project_fee_occurrences
           (id, org_id, project_id, period_key, due_on, description, amount_cents, currency)
         VALUES ($1, $2, $3, 'single', '2026-09-01', 'Fixed fee', 12000, 'EUR')",
        fee,
        ids.org_id,
        ids.project_id,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO invoice_line_items (id, invoice_id, fee_occurrence_id, description, amount_cents)
         VALUES ($1, $2, $3, 'Fixed fee', 12000)",
        Uuid::now_v7(),
        id,
        fee,
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

/// Saves the draft through the editor, as loaded and then changed by `change`.
async fn edit_draft(
    pool: &PgPool,
    ids: &SeedIds,
    id: Uuid,
    change: impl FnOnce(&mut InvoiceDraftEdit),
) {
    let caller = Caller::session(ids.org_id, ids.user_id);
    let mut read = begin_read(pool, caller).await.unwrap();
    let editor = editing::load(&mut read.tx, &read.actor, id).await;
    let mut edit = read.finish(editor).await.unwrap().edit;
    change(&mut edit);
    let mut read = begin_read(pool, caller).await.unwrap();
    let review = editing::review(&mut read.tx, &read.actor, id, &edit).await;
    let review = read.finish(review).await.unwrap();
    let mut write = begin_gated(
        pool,
        caller,
        OrganizationLock::Shared,
        WriteIsolation::ReadCommitted,
    )
    .await
    .unwrap();
    let request = InvoiceDraftSave {
        request_id: Uuid::now_v7(),
        edit,
        review,
        confirmed_excess: Vec::new(),
    };
    let saved = editing::save(&mut write.tx, &write.actor, id, &request).await;
    write.commit(saved, &Recorder::default()).await.unwrap();
}

/// A line's description is the line's, not the invoice's, and the editor
/// writes the invoice's own values back unchanged; the invoice still changed.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn editing_one_line_description_brings_the_invoice_back(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let id = fee_draft(&pool, &admin, "H-1").await;
    invoice(&pool, &admin, "H-2", "sent").await;
    let created = updated_at(&pool, id).await;

    edit_draft(&pool, &admin, id, |_| {}).await;
    assert_eq!(
        updated_at(&pool, id).await,
        created,
        "a save changing nothing"
    );

    let before = sqlx::query_scalar!(r#"SELECT clock_timestamp() AS "now!: DateTime<Utc>""#)
        .fetch_one(&pool)
        .await
        .unwrap();
    edit_draft(&pool, &admin, id, |edit| {
        edit.fees[0].description = "Fixed fee, September".into();
    })
    .await;
    let total = sqlx::query_scalar!("SELECT total_cents FROM invoices WHERE id = $1", id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total, 12000, "only the description changed");
    let since = numbers(
        &pool,
        &admin,
        &InvoiceQuery {
            updated_since: Some(before),
            ..query()
        },
    )
    .await;
    assert_eq!(since, ["H-1"]);
}

/// The editor and the importer write an invoice's lines in one statement. It
/// stamps the invoice once, however many lines it writes: a stamp per line
/// made a save slower with every line.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_statement_over_several_lines_stamps_the_invoice_once(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let id = fee_draft(&pool, &admin, "L-1").await;
    let other = invoice(&pool, &admin, "L-2", "draft").await;
    let fees: Vec<Uuid> = (0..3).map(|_| Uuid::now_v7()).collect();
    sqlx::query!(
        "INSERT INTO project_fee_occurrences
           (id, org_id, project_id, period_key, due_on, description, amount_cents, currency)
         SELECT fee, $2, $3, 'extra-' || position, '2026-09-01', 'Extra fee', 100, 'EUR'
           FROM unnest($1::uuid[]) WITH ORDINALITY AS f(fee, position)",
        &fees,
        admin.org_id,
        admin.project_id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let stamp = async || {
        let row = sqlx::query!(
            r#"SELECT edit_revision, updated_at AS "updated_at: DateTime<Utc>"
                 FROM invoices WHERE id = $1"#,
            id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        (row.edit_revision, row.updated_at)
    };
    let untouched = updated_at(&pool, other).await;
    let (created_revision, created) = stamp().await;

    sqlx::query!(
        "INSERT INTO invoice_line_items (id, invoice_id, fee_occurrence_id, description, amount_cents)
         SELECT gen_random_uuid(), $2, fee, 'Extra fee', 100 FROM unnest($1::uuid[]) AS f(fee)",
        &fees,
        id,
    )
    .execute(&pool)
    .await
    .unwrap();
    let (inserted_revision, inserted) = stamp().await;
    assert_eq!(inserted_revision, created_revision + 1, "three lines added");
    assert!(inserted > created);

    sqlx::query!(
        "UPDATE invoice_line_items SET description = description WHERE invoice_id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        stamp().await,
        (inserted_revision, inserted),
        "four lines rewritten as they were"
    );

    sqlx::query!(
        "UPDATE invoice_line_items SET description = 'Fee, September' WHERE invoice_id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let (edited_revision, edited) = stamp().await;
    assert_eq!(edited_revision, inserted_revision + 1, "four lines edited");
    assert!(edited > inserted);

    sqlx::query!(
        "DELETE FROM invoice_line_items WHERE fee_occurrence_id = ANY($1)",
        &fees
    )
    .execute(&pool)
    .await
    .unwrap();
    let (deleted_revision, deleted) = stamp().await;
    assert_eq!(deleted_revision, edited_revision + 1, "three lines removed");
    assert!(deleted > edited);
    assert_eq!(
        updated_at(&pool, other).await,
        untouched,
        "an invoice whose lines were not written"
    );
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn get_reads_the_detail_with_its_update_time(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let id = invoice(&pool, &admin, "E-1", "sent").await;
    let mut read = begin_read(&pool, Caller::session(admin.org_id, admin.user_id))
        .await
        .unwrap();
    let result = get(&mut read.tx, &read.actor, id).await;
    let record = read.finish(result).await.unwrap();
    assert_eq!(record.detail.invoice.number, "E-1");
    assert_eq!(record.updated_at, updated_at(&pool, id).await);
}

/// The source is the invoice's own column, not whether Harvest's details are
/// there.
#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn the_source_is_the_invoices_own(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    invoice(&pool, &admin, "S-1", "sent").await;
    let imported = invoice(&pool, &admin, "S-2", "sent").await;
    sqlx::query!(
        "UPDATE invoices SET source = 'harvest' WHERE id = $1",
        imported
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut read = begin_read(&pool, Caller::session(admin.org_id, admin.user_id))
        .await
        .unwrap();
    let listed = page(&mut read.tx, &read.actor, &query()).await.unwrap();
    let one = get(&mut read.tx, &read.actor, imported).await;
    let one = read.finish(one).await.unwrap();
    let sources: Vec<_> = listed.iter().map(|record| record.source).collect();
    assert_eq!(sources, [Source::Horae, Source::Harvest]);
    assert_eq!(one.source, Source::Harvest);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn a_member_without_the_invoice_grant_is_refused(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let member = add_person(&pool, &admin, BuiltInProfile::Member).await;
    let id = invoice(&pool, &admin, "F-1", "sent").await;
    let mut read = begin_read(&pool, Caller::session(member.org_id, member.user_id))
        .await
        .unwrap();
    let listed = page(&mut read.tx, &read.actor, &query()).await.unwrap_err();
    assert!(matches!(listed.kind(), OpError::Forbidden(_)), "{listed:?}");
    let one = get(&mut read.tx, &read.actor, id).await.unwrap_err();
    assert!(matches!(one.kind(), OpError::Forbidden(_)), "{one:?}");
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn another_organizations_invoice_is_not_found(pool: PgPool) {
    let admin = seed(&pool, BuiltInProfile::Administrator).await;
    let other = seed(&pool, BuiltInProfile::Administrator).await;
    let theirs = invoice(&pool, &other, "G-1", "sent").await;
    let mut read = begin_read(&pool, Caller::session(admin.org_id, admin.user_id))
        .await
        .unwrap();
    let one = get(&mut read.tx, &read.actor, theirs).await.unwrap_err();
    assert!(matches!(one.kind(), OpError::NotFound(_)), "{one:?}");
    assert!(numbers(&pool, &admin, &query()).await.is_empty());
}
