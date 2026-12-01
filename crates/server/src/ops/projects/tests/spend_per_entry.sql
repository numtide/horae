-- The spend read as it was before grouping: every entry joined to its rates
-- and priced on its own. `spend_rows` must return what this returns.
WITH visible AS (
             SELECT p.*,
               ($8 AND ($5 OR ($6 AND management.id IS NOT NULL))) AS can_view_money
             FROM projects p
             JOIN clients parent ON parent.id=p.client_id AND parent.org_id=p.org_id
             LEFT JOIN project_management_assignments management ON management.org_id=p.org_id
               AND management.project_id=p.id AND management.manager_id=$2
             LEFT JOIN assignments member ON member.project_id=p.id AND member.user_id=$2
             LEFT JOIN project_settings settings ON settings.org_id=p.org_id AND settings.project_id=p.id
             WHERE p.org_id=$1 AND ($7::uuid IS NULL OR p.id=$7)
               AND ($3 OR ($4 AND management.id IS NOT NULL)
                 OR (member.id IS NOT NULL AND COALESCE(settings.report_visibility, 'project_members')='project_members'))
           ), spent AS MATERIALIZED (
             SELECT p.id AS project_id, SUM(te.minutes) AS minutes,
               SUM(CASE WHEN p.can_view_money AND te.billable
                 AND (te.state = 'invoiced' OR (p.project_type <> 'non_billable'
                   AND COALESCE(pt.billable, t.billable_default)))
               THEN COALESCE(line.amount_cents, line_amount_cents(
                 COALESCE(CASE WHEN ps.project_id IS NULL OR p.project_type = 'time_and_materials'
                   THEN resolve_project_rate(ps.rate_mode, pt.rate_cents, a.rate_cents, p.rate_cents,
                   CASE WHEN ps.project_id IS NULL OR p.currency = o.default_currency THEN u.billable_rate_cents END,
                   CASE WHEN p.currency = c.currency THEN c.default_rate_cents END
                 ) END, 0),
                 effective_minutes(te.minutes, te.rounded_minutes, o.round_minutes, o.round_dir),
                 COALESCE(invoice.currency, CASE WHEN ps.project_id IS NULL THEN c.currency ELSE p.currency END)
               )) END) AS amount_cents
           FROM visible p
           JOIN time_entries te ON te.project_id=p.id AND te.org_id=p.org_id
           JOIN clients c ON c.id = p.client_id AND c.org_id=te.org_id
           LEFT JOIN project_settings ps ON ps.project_id = p.id AND ps.org_id=te.org_id
           JOIN tasks t ON t.id = te.task_id AND t.org_id=te.org_id
           LEFT JOIN project_tasks pt ON pt.project_id = te.project_id AND pt.task_id = te.task_id
           LEFT JOIN assignments a ON a.project_id = te.project_id AND a.user_id = te.user_id
           LEFT JOIN invoices invoice ON invoice.id=te.invoice_id AND invoice.org_id=te.org_id
           LEFT JOIN invoice_line_items line ON line.invoice_id = invoice.id AND line.time_entry_id = te.id
           JOIN users u ON u.id = te.user_id AND u.org_id=te.org_id
           JOIN organizations o ON o.id = te.org_id
           WHERE te.invoice_id IS NULL OR invoice.id IS NOT NULL
           GROUP BY p.id
           )
           SELECT p.id AS "project_id!",
             COALESCE(s.minutes,0)::bigint AS "spent_minutes!",
             CASE WHEN p.can_view_money THEN COALESCE(s.amount_cents,0)::bigint END AS "spent_cents?"
           FROM visible p LEFT JOIN spent s ON s.project_id=p.id
           ORDER BY p.id
