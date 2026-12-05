-- The uninvoiced read as it was before grouping: every entry joined to its
-- rates and priced on its own. `uninvoiced::list` must return what this does.
WITH unbilled_time AS (
             SELECT p.client_id,
                    CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END AS currency,
                    sum(m.minutes)::bigint AS minutes,
                    sum(line_amount_cents(COALESCE(resolve_project_rate(ps.rate_mode, pt.rate_cents, a.rate_cents, p.rate_cents,
                          CASE WHEN ps.project_id IS NULL OR p.currency = o.default_currency THEN u.billable_rate_cents END,
                          CASE WHEN p.currency = c.currency THEN c.default_rate_cents END), 0), m.minutes,
                          CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END))::bigint AS cents
             FROM time_entries te
             JOIN projects p ON p.id = te.project_id
             JOIN clients c ON c.id = p.client_id
             LEFT JOIN project_settings ps ON ps.project_id = p.id
             JOIN tasks t ON t.id = te.task_id
             LEFT JOIN project_tasks pt ON pt.project_id = te.project_id AND pt.task_id = te.task_id
             LEFT JOIN assignments a ON a.project_id = te.project_id AND a.user_id = te.user_id
             JOIN users u ON u.id = te.user_id
             JOIN organizations o ON o.id = te.org_id
             CROSS JOIN LATERAL (SELECT effective_minutes(te.minutes, te.rounded_minutes, o.round_minutes, o.round_dir) AS minutes) m
             WHERE te.org_id = $1
               AND te.billable = true
               AND p.project_type <> 'non_billable'
               AND (ps.project_id IS NULL OR p.project_type = 'time_and_materials')
               AND COALESCE(pt.billable, t.billable_default)
               AND NOT te.is_running
               AND te.invoice_id IS NULL
               AND te.state IN ('open', 'approved')
               AND te.spent_date <= $2
             GROUP BY 1, 2
           ),
           fee_projects AS (
             SELECT p.id, p.client_id, p.currency, s.fee_mode, s.fee_amount_cents, s.monthly_day,
                    COALESCE(p.starts_on, (p.created_at AT TIME ZONE 'UTC')::date) AS starts_on,
                    LEAST(p.ends_on, $2, (p.archived_at AT TIME ZONE o.timezone)::date,
                          (c.archived_at AT TIME ZONE o.timezone)::date) AS ends_on
             FROM projects p JOIN project_settings s ON s.project_id = p.id
             JOIN clients c ON c.id = p.client_id
             JOIN organizations o ON o.id = p.org_id
             WHERE p.org_id = $1 AND p.project_type = 'fixed_fee' AND s.fee_mode IS NOT NULL
           ),
           scheduled AS (
             SELECT f.id AS project_id, f.client_id, f.currency, 'single' AS period_key,
                    f.fee_amount_cents - harvest_invoiced_cents(f.id) AS amount
             FROM fee_projects f WHERE f.fee_mode = 'single' AND f.starts_on <= $2
             UNION ALL
             SELECT f.id, f.client_id, f.currency, 'milestone:' || m.id, m.amount_cents
             FROM fee_projects f JOIN project_fee_milestones m ON m.project_id = f.id AND m.org_id = $1
             WHERE f.fee_mode = 'milestones' AND m.due_on <= $2
             UNION ALL
             SELECT f.id, f.client_id, f.currency, 'month:' || to_char(month, 'YYYY-MM'), f.fee_amount_cents
             FROM fee_projects f
             CROSS JOIN LATERAL generate_series(date_trunc('month', f.starts_on), date_trunc('month', f.ends_on), interval '1 month') AS month
             CROSS JOIN LATERAL (SELECT CASE f.monthly_day
                 WHEN 'first' THEN month::date
                 WHEN 'fifteenth' THEN month::date + 14
                 WHEN 'last' THEN (month + interval '1 month' - interval '1 day')::date END AS due_on) d
             WHERE f.fee_mode = 'monthly' AND d.due_on BETWEEN f.starts_on AND f.ends_on
           ),
           fees_due AS (
             SELECT s.client_id, s.currency, s.amount::numeric AS cents
             FROM scheduled s
             WHERE s.amount > 0 AND NOT EXISTS (
               SELECT 1 FROM project_fee_occurrences o
               WHERE o.org_id = $1 AND o.project_id = s.project_id AND o.period_key = s.period_key)
             UNION ALL
             SELECT p.client_id, f.currency, f.amount_cents::numeric - billed.amount
             FROM project_fee_occurrences f JOIN projects p ON p.id = f.project_id
             CROSS JOIN LATERAL (
               SELECT COALESCE(sum(l.net_before_tax_cents::numeric), 0)
                        + CASE WHEN f.period_key = 'single' THEN harvest_invoiced_cents(f.project_id) ELSE 0 END
                        AS amount
               FROM invoice_line_items l JOIN invoices i ON i.id = l.invoice_id
               WHERE l.fee_occurrence_id = f.id AND i.org_id = f.org_id AND i.status <> 'void'
             ) billed
             WHERE f.org_id = $1 AND p.project_type = 'fixed_fee' AND f.due_on <= $2
               AND f.amount_cents > billed.amount
           ),
           sums AS (
             SELECT client_id, 'time' AS kind, currency, minutes, cents FROM unbilled_time
             UNION ALL
             SELECT client_id, 'fee', currency, 0::bigint, sum(cents)::bigint FROM fees_due GROUP BY 1, 2, 3
           )
           SELECT c.id AS "client_id!", c.name AS "client_name!", c.active AS "client_active!", s.kind AS "kind!",
                  btrim(s.currency) AS "currency!", s.minutes AS "minutes!", s.cents AS "cents!",
                  last.id AS "last_id?", last.number AS "last_number?",
                  last.issued_on AS "last_issued_on?: NaiveDate", last.covered_to AS "last_covered_to?: NaiveDate"
           FROM sums s JOIN clients c ON c.id = s.client_id AND c.org_id = $1
           LEFT JOIN LATERAL (
             SELECT i.id, i.number, i.issued_on,
                    COALESCE(GREATEST(max(te.spent_date), max(f.due_on),
                      (SELECT max(linked.spent_date) FROM time_entries linked WHERE linked.invoice_id = i.id)),
                      i.issued_on) AS covered_to
             FROM invoices i
             LEFT JOIN invoice_line_items l ON l.invoice_id = i.id
             LEFT JOIN time_entries te ON te.id = l.time_entry_id
             LEFT JOIN project_fee_occurrences f ON f.id = l.fee_occurrence_id
             WHERE i.org_id = $1 AND i.client_id = c.id AND i.status <> 'void'
             GROUP BY i.id
             ORDER BY i.issued_on DESC, i.created_at DESC, i.id DESC
             LIMIT 1
           ) last ON true
           ORDER BY c.name, c.id, s.kind DESC, s.currency
