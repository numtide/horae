-- A job stopped because the connected Harvest user cannot read one collection
-- names that collection.
ALTER TABLE horae_jobs DROP CONSTRAINT horae_jobs_error_kind_check,
    ADD CONSTRAINT horae_jobs_error_kind_check CHECK (error_kind = ANY (ARRAY[
        'reconnect_required', 'forbidden', 'invoices_forbidden', 'unavailable',
        'clients_forbidden', 'projects_forbidden', 'tasks_forbidden',
        'task_assignments_forbidden', 'users_forbidden', 'user_assignments_forbidden',
        'time_entries_forbidden']));
