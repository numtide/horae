-- An imported invoice that a complete Harvest listing no longer names: Harvest
-- deleted it. It stays as imported (spec 025 FR-014), but no longer counts
-- toward a fee's balance, since Harvest no longer counts it either.
ALTER TABLE harvest_invoices ADD COLUMN unlisted boolean NOT NULL DEFAULT false;

-- What invoices imported from Harvest billed for a project, in the project's
-- currency: the lines that name it on issued invoices (not drafts, not void)
-- that Harvest still lists. A single fee's balance subtracts it as Harvest
-- does ("the fee minus what was invoiced for the project"), so a fee Harvest
-- already billed is not due again in Horae (spec 025 FR-008 exception,
-- harvest-parity D-025). Monthly fees and milestones are Horae's own
-- schedules and leave it out.
CREATE FUNCTION public.harvest_invoiced_cents(project uuid) RETURNS bigint
    LANGUAGE sql STABLE
    AS $$
  SELECT COALESCE(sum(l.amount_cents), 0)::bigint
  FROM public.harvest_invoice_lines l
  JOIN public.invoices i ON i.id = l.invoice_id AND i.org_id = l.org_id
  JOIN public.harvest_invoices h ON h.invoice_id = l.invoice_id AND h.org_id = l.org_id
  JOIN public.projects p ON p.id = l.project_id AND p.org_id = l.org_id
  WHERE l.project_id = project
    AND i.status::text NOT IN ('draft', 'void')
    AND NOT h.unlisted
    AND i.currency = p.currency
$$;

-- The plugin reader role may execute only approved functions.
REVOKE ALL ON FUNCTION public.harvest_invoiced_cents(uuid) FROM PUBLIC;
