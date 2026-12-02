-- Every way an entry is priced, for tests that compare the spend and
-- uninvoiced reads with per-entry references: each rate source, billable and
-- non-billable work, a running timer, frozen rounded minutes, organization
-- rounding, entries invoiced with and without stored lines, a Harvest-imported
-- invoice without lines in another currency, and zero- and three-decimal
-- currencies. Entries repeat, so several share every pricing input.
INSERT INTO organizations (id, name, default_currency, round_minutes, round_dir)
VALUES ('0195aaaa-0000-7000-8000-000000000001', 'Pricing Org', 'EUR', 15, 'nearest');

INSERT INTO users (id, org_id, email, name, billable_rate_cents) VALUES
  ('0195aaaa-0000-7000-8000-000000000011', '0195aaaa-0000-7000-8000-000000000001', 'admin@pricing.test', 'Admin', 9000),
  ('0195aaaa-0000-7000-8000-000000000012', '0195aaaa-0000-7000-8000-000000000001', 'manager@pricing.test', 'Manager', 7000),
  ('0195aaaa-0000-7000-8000-000000000013', '0195aaaa-0000-7000-8000-000000000001', 'member@pricing.test', 'Member', NULL);

INSERT INTO clients (id, org_id, name, currency, default_rate_cents) VALUES
  ('0195aaaa-0000-7000-8000-000000000021', '0195aaaa-0000-7000-8000-000000000001', 'Euro Client', 'EUR', 8000),
  ('0195aaaa-0000-7000-8000-000000000022', '0195aaaa-0000-7000-8000-000000000001', 'Yen Client', 'JPY', 1234500),
  ('0195aaaa-0000-7000-8000-000000000023', '0195aaaa-0000-7000-8000-000000000001', 'Dinar Client', 'KWD', 45678),
  ('0195aaaa-0000-7000-8000-000000000024', '0195aaaa-0000-7000-8000-000000000001', 'Dollar Client', 'USD', NULL);

INSERT INTO projects (id, org_id, client_id, name, project_type, currency, rate_cents) VALUES
  -- No settings: the legacy rate order.
  ('0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'Legacy', 'time_and_materials', 'EUR', 10000),
  -- Person rates in a currency that is neither the organization's nor the client's.
  ('0195aaaa-0000-7000-8000-000000000032', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'Person', 'time_and_materials', 'USD', NULL),
  ('0195aaaa-0000-7000-8000-000000000033', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000022', 'Task', 'time_and_materials', 'JPY', 777700),
  ('0195aaaa-0000-7000-8000-000000000034', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000023', 'Project', 'time_and_materials', 'KWD', 12345),
  ('0195aaaa-0000-7000-8000-000000000035', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'Internal', 'non_billable', 'EUR', 10000),
  ('0195aaaa-0000-7000-8000-000000000036', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000024', 'Fixed', 'fixed_fee', 'USD', 5000),
  -- Reports for managers only, so its member does not see it.
  ('0195aaaa-0000-7000-8000-000000000037', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'Private', 'time_and_materials', 'EUR', 9500);

INSERT INTO project_settings (id, org_id, project_id, creator_id, rate_mode, report_visibility)
SELECT gen_random_uuid(), '0195aaaa-0000-7000-8000-000000000001', p.id, '0195aaaa-0000-7000-8000-000000000011', s.mode, s.visibility
FROM (VALUES ('0195aaaa-0000-7000-8000-000000000032'::uuid, 'person', 'project_members'),
             ('0195aaaa-0000-7000-8000-000000000033'::uuid, 'task', 'project_members'),
             ('0195aaaa-0000-7000-8000-000000000034'::uuid, 'project', 'project_members'),
             ('0195aaaa-0000-7000-8000-000000000036'::uuid, 'project', 'project_members'),
             ('0195aaaa-0000-7000-8000-000000000037'::uuid, 'person', 'managers')) s(project, mode, visibility)
JOIN projects p ON p.id = s.project;

INSERT INTO tasks (id, org_id, name, billable_default) VALUES
  ('0195aaaa-0000-7000-8000-000000000041', '0195aaaa-0000-7000-8000-000000000001', 'Build', true),
  ('0195aaaa-0000-7000-8000-000000000042', '0195aaaa-0000-7000-8000-000000000001', 'Admin', false),
  ('0195aaaa-0000-7000-8000-000000000043', '0195aaaa-0000-7000-8000-000000000001', 'Review', true);

-- Every task on every project with its default billable flag, except the
-- legacy project's overrides, and a few task rates.
INSERT INTO project_tasks (project_id, task_id, billable, rate_cents)
SELECT p.id, t.id,
       CASE WHEN p.name = 'Legacy' AND t.name = 'Admin' THEN true
            WHEN p.name = 'Legacy' AND t.name = 'Review' THEN false
            ELSE t.billable_default END,
       CASE WHEN p.name = 'Legacy' AND t.name = 'Build' THEN 12000
            WHEN p.name = 'Task' AND t.name = 'Build' THEN 333300
            WHEN p.name = 'Project' AND t.name = 'Build' THEN 2500 END
FROM projects p CROSS JOIN tasks t
WHERE p.org_id = '0195aaaa-0000-7000-8000-000000000001' AND t.org_id = p.org_id;

-- The administrator works on everything; the manager and member on a few
-- projects, with assignment rates on some.
INSERT INTO assignments (id, project_id, user_id, rate_cents)
SELECT gen_random_uuid(), p.id, '0195aaaa-0000-7000-8000-000000000011', NULL
FROM projects p WHERE p.org_id = '0195aaaa-0000-7000-8000-000000000001'
UNION ALL
SELECT gen_random_uuid(), a.project::uuid, a.person::uuid, a.rate FROM (VALUES
  ('0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000012', NULL::bigint),
  ('0195aaaa-0000-7000-8000-000000000032', '0195aaaa-0000-7000-8000-000000000012', 6500),
  ('0195aaaa-0000-7000-8000-000000000033', '0195aaaa-0000-7000-8000-000000000012', NULL),
  ('0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000013', 5000),
  ('0195aaaa-0000-7000-8000-000000000033', '0195aaaa-0000-7000-8000-000000000013', NULL),
  ('0195aaaa-0000-7000-8000-000000000037', '0195aaaa-0000-7000-8000-000000000013', 4000)) a(project, person, rate);

INSERT INTO project_management_assignments (id, org_id, manager_id, project_id)
SELECT gen_random_uuid(), '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000012', p.id
FROM projects p WHERE p.id IN ('0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000033');

-- Each person's entries on their projects, every task, five durations and
-- four copies: two identical, one with frozen rounded minutes, one not
-- billable. The state follows the duration; the last ones fall after today.
INSERT INTO time_entries (id, org_id, user_id, project_id, task_id, spent_date, minutes, rounded_minutes, billable, state)
SELECT gen_random_uuid(), '0195aaaa-0000-7000-8000-000000000001', a.user_id, a.project_id, t.id,
       CASE WHEN d.minutes = 89 THEN current_date + 30 ELSE DATE '2026-09-01' + copy END,
       d.minutes, CASE WHEN copy = 3 THEN 90 END, copy <> 4, d.state::entry_state
FROM assignments a
JOIN projects p ON p.id = a.project_id AND p.org_id = '0195aaaa-0000-7000-8000-000000000001'
CROSS JOIN tasks t
CROSS JOIN (VALUES (7, 'open'), (15, 'submitted'), (22, 'approved'), (61, 'approved'), (89, 'open')) d(minutes, state)
CROSS JOIN generate_series(1, 4) copy
WHERE t.org_id = p.org_id;

-- A running timer.
INSERT INTO time_entries (id, org_id, user_id, project_id, task_id, spent_date, minutes, billable, is_running, started_at)
VALUES (gen_random_uuid(), '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000011',
        '0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000041', current_date, 33, true, true, now());

INSERT INTO invoices (id, org_id, client_id, number, status, issued_on, due_on, currency, source) VALUES
  -- Lines for one of each pair of identical entries only.
  ('0195aaaa-0000-7000-8000-000000000051', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'P-1', 'sent', '2026-10-01', '2026-10-31', 'EUR', 'horae'),
  -- Imported from Harvest, without lines, in yen though its project bills dollars.
  ('0195aaaa-0000-7000-8000-000000000052', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000021', 'H-1', 'paid', '2026-10-01', '2026-10-31', 'JPY', 'harvest'),
  ('0195aaaa-0000-7000-8000-000000000053', '0195aaaa-0000-7000-8000-000000000001', '0195aaaa-0000-7000-8000-000000000023', 'P-2', 'draft', '2026-10-01', '2026-10-31', 'KWD', 'horae');

UPDATE time_entries SET state = 'invoiced', invoice_id = CASE project_id
    WHEN '0195aaaa-0000-7000-8000-000000000031' THEN '0195aaaa-0000-7000-8000-000000000051'::uuid
    WHEN '0195aaaa-0000-7000-8000-000000000032' THEN '0195aaaa-0000-7000-8000-000000000052'::uuid
    ELSE '0195aaaa-0000-7000-8000-000000000053'::uuid END
WHERE minutes = 61 AND project_id IN ('0195aaaa-0000-7000-8000-000000000031', '0195aaaa-0000-7000-8000-000000000032',
                                      '0195aaaa-0000-7000-8000-000000000034');

INSERT INTO invoice_line_items (id, invoice_id, time_entry_id, description, minutes, rate_cents, amount_cents)
SELECT gen_random_uuid(), te.invoice_id, te.id, 'Work', te.minutes, 11111, te.minutes * 11111 / 60 + 3
FROM time_entries te
WHERE te.invoice_id IN ('0195aaaa-0000-7000-8000-000000000051', '0195aaaa-0000-7000-8000-000000000053')
  AND (te.invoice_id = '0195aaaa-0000-7000-8000-000000000053' OR te.spent_date <> DATE '2026-09-02');
