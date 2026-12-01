-- Project spend and uninvoiced time first group the entries by what their
-- price depends on, then price each group once. Planned from per-column
-- statistics, the number of groups is the product of each column's distinct
-- values, far above the real count (at 1.3M entries, about 260k estimated for
-- 12k real), so the planner sorts the entries instead of hashing them and the
-- read takes three times as long. Statistics on the combination give it the
-- real count. `billable` and `state` are left out: they have a handful of
-- values and would make every ANALYZE of the table slower for little gain.
CREATE STATISTICS time_entries_pricing (ndistinct)
    ON project_id, task_id, user_id, invoice_id, minutes, rounded_minutes
    FROM time_entries;

ANALYZE time_entries;
