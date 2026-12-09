-- A real update time on invoices, so `/api/v1/invoices` can filter "updated
-- since" (spec 028). Existing rows take their creation time. Like the
-- catalogue's (0003, 0006), it is stamped when a row is written, and only
-- when the invoice changes, so a sync sees status changes and edits, not
-- no-op saves.
--
-- A BEFORE trigger's WHEN cannot read the generated columns (terms_days,
-- subtotal_cents), so it compares the stored ones by name; a new column of
-- invoices belongs in this list. edit_revision is left out: its own trigger
-- advances it on every update, changed or not. advance_invoice_edit_revision
-- compares OLD with NEW, but in a BEFORE trigger NEW's generated columns are
-- still unset, so the two rows always differ.

ALTER TABLE invoices ADD COLUMN updated_at timestamptz NOT NULL DEFAULT clock_timestamp();
UPDATE invoices SET updated_at = created_at;

CREATE TRIGGER invoices_set_updated_at BEFORE UPDATE ON invoices
    FOR EACH ROW WHEN (
        (OLD.client_id, OLD.number, OLD.status, OLD.issued_on, OLD.due_on, OLD.currency,
         OLD.total_cents, OLD.notes, OLD.po_number, OLD.discount_bps, OLD.tax1_bps,
         OLD.tax2_name, OLD.tax2_bps, OLD.discount_cents, OLD.tax1_cents, OLD.tax2_cents,
         OLD.subject, OLD.source, OLD.rounding)
        IS DISTINCT FROM
        (NEW.client_id, NEW.number, NEW.status, NEW.issued_on, NEW.due_on, NEW.currency,
         NEW.total_cents, NEW.notes, NEW.po_number, NEW.discount_bps, NEW.tax1_bps,
         NEW.tax2_name, NEW.tax2_bps, NEW.discount_cents, NEW.tax1_cents, NEW.tax2_cents,
         NEW.subject, NEW.source, NEW.rounding)
    ) EXECUTE FUNCTION set_updated_at();

CREATE INDEX invoices_org_id_updated_at_idx ON invoices (org_id, updated_at);

-- An invoice also shows its lines and, imported from Harvest, what Harvest
-- says is due and paid. A change there is a change of the invoice, so a
-- trigger on those tables stamps the invoice too, whichever code path writes
-- them: the draft editor rewrites a line's description without changing the
-- invoice's own columns, and a Harvest re-import may change only a line or
-- the amount due. The stamp writes updated_at alone, which
-- invoices_set_updated_at does not watch, so nothing loops. A write that
-- changes nothing stamps nothing.
--
-- It replaces invalidate_invoice_editor on invoice_line_items: any update of
-- the invoice advances edit_revision (invoices_edit_revision), so stamping it
-- still tells an open editor that its lines changed.
--
-- The lines are stamped once per statement, not once per line. The editor and
-- the importer write an invoice's lines in one statement, and every stamp
-- leaves a new version of the invoice in each of its indexes (updated_at is
-- indexed, so the update is not HOT): stamped per line, saving a draft of
-- 2,000 lines took more than twice as long as under invalidate_invoice_editor.
--
-- Transition tables allow one event per trigger, hence three per table. The
-- rows of an UPDATE count as changed when either side has one the other lacks.
CREATE FUNCTION touch_invoices_of_lines() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF TG_OP = 'INSERT' THEN
    UPDATE invoices SET updated_at = clock_timestamp()
     WHERE id IN (SELECT invoice_id FROM new_lines);
  ELSIF TG_OP = 'DELETE' THEN
    UPDATE invoices SET updated_at = clock_timestamp()
     WHERE id IN (SELECT invoice_id FROM old_lines);
  ELSE
    UPDATE invoices SET updated_at = clock_timestamp()
     WHERE id IN (
       SELECT invoice_id FROM (
         (TABLE old_lines EXCEPT ALL TABLE new_lines)
         UNION ALL
         (TABLE new_lines EXCEPT ALL TABLE old_lines)
       ) AS changed);
  END IF;
  RETURN NULL;
END
$$;

REVOKE ALL ON FUNCTION touch_invoices_of_lines() FROM PUBLIC;

-- The row-level form, for harvest_invoices: one row per invoice.
CREATE FUNCTION touch_invoice() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND OLD IS NOT DISTINCT FROM NEW THEN
    RETURN NULL;
  END IF;
  IF TG_OP <> 'INSERT' THEN
    UPDATE invoices SET updated_at = clock_timestamp() WHERE id = OLD.invoice_id;
  END IF;
  IF TG_OP = 'INSERT' OR (TG_OP = 'UPDATE' AND NEW.invoice_id IS DISTINCT FROM OLD.invoice_id) THEN
    UPDATE invoices SET updated_at = clock_timestamp() WHERE id = NEW.invoice_id;
  END IF;
  RETURN NULL;
END
$$;

REVOKE ALL ON FUNCTION touch_invoice() FROM PUBLIC;

DROP TRIGGER invoice_editor_changed ON invoice_line_items;
DROP FUNCTION invalidate_invoice_editor();

CREATE TRIGGER invoice_line_items_inserted_touch_invoice
    AFTER INSERT ON invoice_line_items REFERENCING NEW TABLE AS new_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();
CREATE TRIGGER invoice_line_items_updated_touch_invoice
    AFTER UPDATE ON invoice_line_items REFERENCING OLD TABLE AS old_lines NEW TABLE AS new_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();
CREATE TRIGGER invoice_line_items_deleted_touch_invoice
    AFTER DELETE ON invoice_line_items REFERENCING OLD TABLE AS old_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();

CREATE TRIGGER harvest_invoice_lines_inserted_touch_invoice
    AFTER INSERT ON harvest_invoice_lines REFERENCING NEW TABLE AS new_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();
CREATE TRIGGER harvest_invoice_lines_updated_touch_invoice
    AFTER UPDATE ON harvest_invoice_lines REFERENCING OLD TABLE AS old_lines NEW TABLE AS new_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();
CREATE TRIGGER harvest_invoice_lines_deleted_touch_invoice
    AFTER DELETE ON harvest_invoice_lines REFERENCING OLD TABLE AS old_lines
    FOR EACH STATEMENT EXECUTE FUNCTION touch_invoices_of_lines();

-- What the invoice shows of harvest_invoices. harvest_updated_at is Harvest's
-- version, which the importer writes on every change it applies, and unlisted
-- only takes the invoice out of a fee's balance; neither changes the invoice.
-- The rates compare as written, since they are shown as written.
CREATE TRIGGER harvest_invoices_touch_invoice
    AFTER UPDATE ON harvest_invoices
    FOR EACH ROW WHEN (
        (OLD.due_cents, OLD.paid_on, OLD.discount_rate::text, OLD.tax1_rate::text,
         OLD.tax2_rate::text, OLD.period_start, OLD.period_end)
        IS DISTINCT FROM
        (NEW.due_cents, NEW.paid_on, NEW.discount_rate::text, NEW.tax1_rate::text,
         NEW.tax2_rate::text, NEW.period_start, NEW.period_end)
    ) EXECUTE FUNCTION touch_invoice();
