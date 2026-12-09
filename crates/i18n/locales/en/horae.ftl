### Horae's interface text in English, the source catalog. Every other language
### translates this file, and the build checks each translation against it.
###
### Ids: `<area>-<what>`, lower case, words joined by `-`. The area is the screen
### or the component (`settings`, `api-tokens`, `tasks`, `clients`, `invoices`,
### `harvest`, `people`, `permissions`, `audit`, `reports`, `new-project`,
### `approvals`, `projects`, `timesheet`, `nav`, `date-picker`, `timer`, …). The
### suffix says what the text is: `-title` (a heading), `-hint`, `-label` (an
### accessible name), `-placeholder`, `-empty`, `-loading`, `-failed`, `-confirm`.
###
### Shared ids: `action-*` for a button or menu item, `common-*` for a word or a
### status, only when two or more areas use the same English text with the same
### meaning. The same English with two meanings ("Open" the verb and "Open" the
### status) gets two ids, because other languages may need two words.
###
### Terms: the brand (`-brand`) and each glossary word of DESIGN.md are terms,
### added the first time a screen uses them, with a `case` variant where English
### needs both "People" and "people". Messages refer to the term instead of
### repeating the word, so a rename happens in one place.
###
### Counts: one message per text with a count, the count as a variable and the
### plural forms in the message. No screen picks between two messages by `n == 1`
### or builds "item(s)".
###
### Markup: a sentence with a link or emphasis inside is one message with
### <tag>…</tag> around that part; the screen splits it with `split_tag`. No
### sentence is assembled from fragments.
###
### Whitespace, braces and numbers: Fluent trims leading and trailing spaces, so
### a space between a message and the markup around it stays in the `rsx!`.
### A literal brace is written {"{"} or {"}"}. Counts that select a plural pass as
### integers; money, durations and dates pass already formatted, as strings.
###
### A message arrives with the code that uses it: a test fails on any message no
### code calls. Each area adds its messages under its own section below.

## Glossary

-brand = Horae
-people = { $case ->
    [lower] people
   *[upper] People
}

## Shared actions

action-menu = Actions
action-menu-for = Actions for { $name }
action-edit = Edit
action-archive = Archive
action-restore = Restore
action-restoring = Restoring…
action-copy = Copy
action-copied = Copied
action-load-more = Load more
action-clear-filters = Clear filters

## Common words

common-session-ended = Your session has ended. Sign in again to continue.
common-settings-saved = Settings saved

## Navigation and shell

nav-my-settings = My settings
session-refresh-failed = Could not update your session
session-refresh-failed-hint = The page keeps what it showed before.
session-try-again = Try again

## Leaving an editor

leave-discard-title = { $kind ->
    [client] Discard unsaved client changes?
    [permissions] Discard unsaved permission changes?
    [invoice] Discard unsaved invoice changes?
    [timesheet] Discard unsaved timesheet changes?
   *[project] Discard unsaved project changes?
}
leave-discard-body = Your changes on this page are not saved. Leaving the page discards them.
leave-discard = Discard changes
leave-keep-editing = Keep editing
leave-pending-title = Wait before leaving
leave-pending-body = { $kind ->
    [client] A client save is pending. Wait for it to finish before leaving.
    [permissions] A permission request is unresolved. Wait for it to finish, or retry the same request before leaving.
    [invoice] An invoice request is unresolved. Wait for it to finish, or recover the request before leaving.
    [timesheet] A timesheet change is still saving. Wait for it to finish before leaving.
   *[project] A project save is unresolved. Wait for it to finish, or retry the request before leaving.
}
leave-pending-stay = Stay on this page

## Components

period-nav-previous-week = Previous week
period-nav-previous-day = Previous day
period-nav-next-week = Next week
period-nav-next-day = Next day
period-nav-today = Today
period-nav-this-week = This week
period-nav-week = Week

no-access-title = Access unavailable
no-access-body = Your account cannot open this. Ask an administrator of this workspace if you need it.
page-failed = Could not load this page
page-failed-hint = Reload the page. If it keeps failing, sign in again.
page-session-ended = Session ended
page-sign-in-again = Sign in again
confirm-dialog-type-word = Type <word>{ $word }</word> to confirm
bulk-bar-label = Actions for the selected rows
bulk-bar-selected = { $count } selected
bulk-bar-clear = Clear
export-format = Format
export-csv = CSV
export-excel = Excel
export-download = Export
select-field-choose = Choose…
# The picker's accessible names; the label is the field's name in lower or title case.
select-field-choose-label = Choose { $label }
select-field-search-label = Search { $label }
select-field-search-placeholder = Search…
select-field-loading = Loading choices…
toast-region-label = Notifications
toast-close = Close
toast-undo = Undo
# A failed Undo; `reason` is the server's message.
toast-undo-failed = Could not undo: { $reason }

## Settings

settings-group-settings = Settings
settings-group-account = Account
settings-profile-title = Profile
settings-profile-name-label = Name
settings-profile-email-label = Work email
settings-profile-email-hint = Managed by your sign-in provider.
settings-profile-sign-in-label = Signed in with
settings-profile-dev-sign-in = Development sign-in
settings-profile-sign-in-unavailable = Unavailable
settings-profile-sign-in-loading = Loading…
settings-profile-zone-label = Time zone
settings-profile-zone-hint = Decides which day is today on your timesheet and when you start a timer.
# Completes "Choose …" and "Search …" in the picker's accessible names.
settings-profile-zone-choice = time zone
settings-profile-zone-default = Workspace default ({ $zone })
settings-profile-saved = Profile saved
settings-profile-save-failed = Could not save your profile. Try again.
settings-profile-cancel = Cancel
settings-profile-save = Save
settings-profile-saving = Saving…
settings-preferences-title = Preferences
settings-theme-label = Theme
settings-theme-hint = Choose how { -brand } looks on this device.
settings-theme-dark = Dark
settings-theme-light = Light

settings-access-title = Your access
settings-access-intro = What you can see and do in this workspace.
settings-access-history = See changes to your access
settings-access-failed = Could not load your access
settings-access-repair = Ask an administrator of this workspace to check your access.
settings-access-administrator = You can see and change everything here, including other people's access in <link>{ -people }</link>.
settings-access-change = To change your access, ask an administrator of this workspace.
settings-access-table-label = Your access by area
settings-access-column-area = Area
settings-access-column-view = View
settings-access-column-edit = Edit
settings-access-column-approve = Approve
settings-access-area-time = Time
settings-access-area-expenses = Expenses
settings-access-area-projects = Projects
settings-access-area-clients = Clients
settings-access-area-tasks = Tasks
settings-access-area-people = { -people }
settings-access-area-billable-rates = Billable rates
settings-access-area-cost-rates = Cost rates
settings-access-area-invoices = Invoices
settings-access-area-estimates = Estimates
settings-access-area-workspace-settings = Workspace settings
settings-access-area-account-billing = Account billing
settings-access-scope-all = All
settings-access-scope-managed = Managed
settings-access-scope-own = Own
settings-access-scope-none = No
settings-access-not-applicable-label = Does not apply
settings-access-legend = All: everyone's. Managed: the people and projects you manage. Own: only yours.
settings-access-other-title = You can also
settings-access-people-managed = People you manage
settings-access-projects-managed = Projects you manage
settings-access-administrator-badge = Administrator
settings-access-individual-badge = Individual configuration

## Workspace settings

workspace-settings-title = Settings
workspace-settings-intro = Defaults for everyone in this workspace.
workspace-settings-form-label = Workspace settings
workspace-zone-label = Time zone
workspace-zone-hint = Used for today, timers and monthly budgets when a person has not chosen their own time zone.
# Completes "Choose …" and "Search …" in the picker's accessible names.
workspace-zone-choice = workspace time zone
workspace-save = Save changes
workspace-saving = Saving…
workspace-discard = Discard
workspace-save-failed = Could not save the settings. Try again.
workspace-plugins-title = Plugins
workspace-plugins-intro = What the plugins installed on this server add to { -brand }.
workspace-plugins-table-label = Installed plugins
workspace-plugins-loading = Loading plugins…
workspace-plugins-what = plugins
workspace-plugins-column-name = Name
workspace-plugins-column-version = Version
workspace-plugins-column-status = Status
workspace-plugins-column-hooks = Hooks
workspace-plugins-status-loaded = Loaded
workspace-plugins-empty = No plugins installed
workspace-plugins-empty-hint = Plugins add features to { -brand }. The person who runs your { -brand } server installs them.
workspace-plugin-version = v{ $version }
workspace-access-failed = Could not verify workspace access
workspace-access-failed-hint = Try again, or sign in again if it keeps failing.

## Apps

apps-title = Apps
apps-intro = Apps that people can allow to use their { -brand } account. Each person approves an app once; they can revoke it from My settings, and you can revoke it here.
apps-register = Register app
apps-not-ready-title = Apps can’t connect yet
apps-not-ready-body = This { -brand } doesn’t know its public address, so it can’t send people back to their apps. Whoever runs this server needs to set it; you can register apps meanwhile.
apps-table-label = Apps
apps-loading = Loading apps…
apps-what = the apps
apps-column-app = App
apps-column-access = Access
apps-column-status = Status
# The count of people with an active authorization of the app.
apps-column-people = People
apps-kind-public = Installed on devices
apps-kind-confidential = Runs on a server
# The access an app may ask for, in short words. `time` is `write`, `read` or
# `none`; `catalog` is `yes` or `no`.
apps-access = { $time ->
    [write] { $catalog ->
        [yes] Time, projects
       *[no] Time
    }
    [read] { $catalog ->
        [yes] Time (read), projects
       *[no] Time (read)
    }
   *[none] Projects
}
apps-status-enabled = Enabled
apps-status-disabled = Disabled
apps-open = Open
apps-edit = Edit…
apps-replace-secret = Replace secret…
apps-enable = Enable
apps-disable = Disable
apps-delete = Delete…
apps-change-failed = Could not change the app. Try again.
apps-register-title = Register app
apps-edit-title = Edit app
apps-name = Name
apps-name-hint = People see it when they approve the app.
apps-type = Type
apps-type-fixed-hint = The type cannot change once the app is registered.
apps-kind-public-option = Installed on people’s devices
apps-kind-public-hint = Phones and desktop apps. No secret; protected by PKCE.
apps-kind-confidential-option = Runs on a server
apps-kind-confidential-hint = Gets a secret you store on that server.
apps-redirects = Redirect addresses
apps-redirects-hint = One per line. { -brand } only sends people back to these.
apps-scopes = Access it can ask for
apps-scope-write-hint = Includes seeing them.
apps-save = Save
apps-saving = Saving…
apps-registering = Registering…
apps-save-failed = Could not save the app. Try again.
apps-secret-registered-title = { $name } is registered
apps-secret-replaced-title = New secret for { $name }
apps-secret-body = Store this secret on the server that runs the app. { -brand } shows it only now; if it is lost, replace it from the app’s page.
apps-client-id = Client id
apps-secret = Secret
apps-secret-done = I’ve stored it
apps-copy-client-id = Copy client id
apps-copy-secret = Copy secret
apps-replace-title = Replace the secret of { $name }?
apps-replace-body = The current secret stops working at once. The app cannot connect until its server has the new one.
apps-replace-confirm = Replace secret
apps-delete-title = Delete { $name }?
apps-delete-body = Everyone who allowed it loses access at once, and their authorizations are deleted. This cannot be undone.
apps-delete-confirm = Delete app
apps-back = Back to Apps
apps-loading-app = Loading app…
apps-what-app = this app
apps-details-label = App details
apps-kind-confidential-detail = Runs on a server (has a secret)
apps-registered = Registered
apps-registered-by = { $date } by { $name }
apps-authorizations-title = Authorizations
apps-authorizations-count = { $count } active
apps-authorizations-loading = Loading authorizations…
apps-authorizations-what = the authorizations
apps-column-person = Person
apps-column-allowed = Allowed on
apps-column-last-used = Last used
apps-never = Never
apps-authorizations-empty = Nobody has allowed this app yet
apps-authorizations-empty-hint = People who allow it appear here, and you can revoke their access.
apps-revoke = Revoke…
apps-revoke-title = Revoke { $name }’s access?
apps-revoke-body = The app loses access to { $name }’s account at once. They can allow it again later.
apps-revoke-confirm = Revoke
apps-revoke-failed = Could not revoke the authorization. Try again.
apps-revoked-toast = { $name }’s access revoked
apps-saved-toast = App saved
apps-registered-toast = { $name } registered
apps-deleted-toast = { $name } deleted
apps-enabled-toast = App enabled
apps-disabled-toast = App disabled

## API tokens

api-tokens-title = API tokens
api-tokens-intro = A token lets a script or another app use { -brand } as you, with your access. Treat it like a password. The API is described in <link>its OpenAPI document</link>.
api-tokens-list-label = Your tokens
api-tokens-form-label = New token
api-tokens-name-hint = Name it after what will use it, such as “Calendar sync”.
api-tokens-empty = No tokens yet
api-tokens-empty-hint = Create a token to let a script or another app use { -brand } on your behalf.
api-tokens-revoke-title = Revoke “{ $name }”?
api-tokens-revoke-body = Anything that uses this token loses access at once. A revoked token cannot be restored.
api-tokens-revoke = Revoke
api-tokens-revoke-action = Revoke…
api-tokens-revoke-failed = Could not revoke the token. Try again.
api-tokens-revoked-toast = Token revoked
api-tokens-loading = Loading your tokens…
api-tokens-what = your tokens
api-tokens-created = Token “{ $name }” created
api-tokens-created-hint = Copy it now. { -brand } keeps no copy and will not show it again.
api-tokens-done = Done
api-tokens-name = Name
api-tokens-expires = Expires
api-tokens-create = Create token
api-tokens-creating = Creating…
api-tokens-create-failed = Could not create the token. Try again.
api-tokens-expiry-days = { $days ->
    [one] { $days } day
   *[other] { $days } days
}
api-tokens-expiry-year = 1 year
api-tokens-expiry-never = No expiry
api-tokens-harvest-account = Clients of the Harvest API v2 work with these tokens at /harvest/v2. When they ask for an account ID, use <id>{ $id }</id>.
api-tokens-secret-label = New token
api-tokens-copy-label = Copy token
api-tokens-column-name = Name
api-tokens-column-owner = Owner
api-tokens-column-created = Created
api-tokens-column-expires = Expires
api-tokens-column-last-used = Last used
api-tokens-column-status = Status
api-tokens-never = Never
api-tokens-status-active = Active
api-tokens-status-expired = Expired
api-tokens-status-revoked = Revoked
api-tokens-admin-list-label = Workspace tokens
api-tokens-admin-intro = Every token people in this workspace have created. Revoking one stops it working at once; its owner can create another.
api-tokens-admin-loading = Loading tokens…
api-tokens-admin-what = the tokens
api-tokens-admin-empty-hint = Tokens people create in My settings appear here, where you can revoke them.

## OAuth approval

oauth-error-title = This app can’t connect to { -brand }
oauth-error-missing-client = The request doesn’t name an app.
oauth-error-unknown-client = This app isn’t registered with this { -brand } workspace.
oauth-error-disabled-client = An administrator has turned this app off.
oauth-error-missing-redirect = The request doesn’t say where to send you back.
oauth-error-unregistered-redirect = The app asked to send you back to an address it didn’t register.
oauth-error-hint = Go back to the app and try again. If this keeps happening, ask your administrator.
oauth-consent-brand = { -brand }
oauth-consent-title = { $app } wants to use your { -brand } account
oauth-consent-built-in = { -brand }’s own app
oauth-consent-registered = Registered by your workspace
oauth-consent-can = It will be able to:
oauth-scope-time-read = See your time entries and timers
oauth-scope-time-write = Add, change and delete your time entries and timers
oauth-scope-catalog-read = See the clients, projects and tasks you work on
oauth-consent-return = After you allow it, { -brand } sends you back to <target>{ $target }</target>.
oauth-consent-allow = Allow
oauth-consent-deny = Deny
oauth-consent-signed-in = Signed in as { $name } · { $organization }
oauth-consent-sign-out = Not you? Sign out
oauth-consent-loading = Loading the request…
oauth-consent-expired-title = This request has expired
oauth-consent-expired-body = Go back to the app and start again. Nothing was shared.
oauth-consent-failed = Could not load this request
oauth-consent-failed-body = Check your connection and try again.
oauth-consent-send-failed = Could not finish. Try again.

## Tasks

tasks-title = Tasks
tasks-new = New task
tasks-export = Export
tasks-loading = Loading tasks…
tasks-load-subject = tasks
tasks-read-only = You have read-only access to tasks.
tasks-group-common = Common tasks
tasks-group-common-hint = Active common tasks are added to every new project.
tasks-group-other = Other tasks
tasks-group-other-hint = Added to a project from its task list.
tasks-column-task = Task
tasks-column-billable = Billable by default
tasks-yes = Yes
tasks-no = No
tasks-select-group = Select every task in { $group }
tasks-filter-active = Active tasks ({ $count })
tasks-filter-archived = Archived tasks ({ $count })
tasks-search-label = Search tasks
tasks-none-match-search = No tasks match “{ $query }”
tasks-none-match-search-hint = Search looks at task names in this list.
tasks-clear-search = Clear search
tasks-none-active = No active tasks
tasks-none-active-hint = Create a task to track time against it.
tasks-none-archived = No archived tasks
tasks-none-archived-hint = Archived tasks are listed here, where you can restore them.
tasks-restore-named = Restore { $name }
tasks-archive-title = Archive this task?
tasks-archive-body = It is archived in every project. Existing time is kept. Stop running timers using this task first.
tasks-archive-confirm = Confirm archive
tasks-activity-keep = Keep current status
tasks-archived-notice = Task archived.
tasks-restored-notice = Task restored to the catalog. Its project links stay archived.
tasks-restored-add-all-notice = Task restored to the catalog. Its project links stay archived: use Add to all projects to put it back on every active project.
tasks-action-failed = Could not confirm the change. The list was loaded again: check it before retrying.
tasks-access-changed = Your session or task permissions changed. Check your access before retrying.
tasks-add-all = Add to all projects…
tasks-add-all-title = Add this task to all projects?
tasks-add-all-body = “{ $name }” is added to every active project that does not have it, billable as its default says and at its default rate where the project bills by task rate. Projects that already have it keep their settings; where its link was archived, it is turned back on. Archived projects are left alone.
tasks-add-all-confirm = Add to all projects
tasks-added-all-notice = { $reactivated ->
    [0] { $added ->
        [0] The task was already on every active project.
        [one] Task added to 1 project.
       *[other] Task added to { $added } projects.
    }
   *[other] { $added ->
        [0] { $reactivated ->
            [one] Task turned back on in 1 project where it was archived.
           *[other] Task turned back on in { $reactivated } projects where it was archived.
        }
        [one] { $reactivated ->
            [one] Task added to 1 project and turned back on in 1 where it was archived.
           *[other] Task added to 1 project and turned back on in { $reactivated } where it was archived.
        }
       *[other] { $reactivated ->
            [one] Task added to { $added } projects and turned back on in 1 where it was archived.
           *[other] Task added to { $added } projects and turned back on in { $reactivated } where it was archived.
        }
    }
}
tasks-delete = Delete…
tasks-delete-has-time = It has tracked time: archive it instead.
tasks-delete-title = Delete this task?
tasks-delete-body = “{ $name }” has no tracked time. It is removed from the catalog and from every project. This cannot be undone.
tasks-delete-confirm = Delete task
tasks-deleted-notice = Task deleted.
tasks-keep = Keep task
tasks-bulk-remove = Archive or delete…
tasks-bulk-title = { $count ->
    [one] Archive or delete 1 task?
   *[other] Archive or delete { $count } tasks?
}
tasks-bulk-rule = Tasks with tracked time are archived, so their time stays attributed. Tasks without time are deleted.
tasks-bulk-archived = { $count ->
    [one] 1 task has time and will be archived.
   *[other] { $count } tasks have time and will be archived.
}
tasks-bulk-deleted = { $count ->
    [one] 1 task has no time and will be deleted.
   *[other] { $count } tasks have no time and will be deleted.
}
tasks-bulk-confirm = Archive or delete
tasks-bulk-notice = { $archived } archived, { $deleted } deleted.
tasks-editor-new = New task
tasks-editor-edit = Edit task
tasks-name-label = Task name
tasks-name-required = Enter a task name.
tasks-common-label = Common task
tasks-common-hint = While active, it is added to every new project.
tasks-defaults-hint = Changes to defaults apply when adding the task to projects; existing project settings stay unchanged.
tasks-add-all-label = Add to all existing projects
tasks-add-all-hint = It joins every active project now, as Add to all projects does.
tasks-save = Save task
tasks-saving = Saving…
tasks-created = Task created.
tasks-created-added = { $count ->
    [0] Task created. There is no active project to add it to.
    [one] Task created and added to 1 project.
   *[other] Task created and added to { $count } projects.
}
tasks-created-not-added = Task created, but it could not be added to all projects. Use Add to all projects in its menu.
tasks-updated = Task updated.
tasks-save-unconfirmed = Could not confirm the save. Your inputs are kept. Check the list before retrying.
tasks-export-title = Export tasks
tasks-export-scope = Which tasks?
tasks-export-hint = The file holds every task in the chosen list; the search does not apply.
tasks-status-active = Active
tasks-status-archived = Archived
tasks-rate-label = Default hourly rate
tasks-rate-keep = Keep current rate
tasks-rate-set = Set a new rate
tasks-rate-clear = Clear default rate
tasks-rate-none = No rate
tasks-rate-per-hour = { $amount } / h
tasks-rate-current = Current default: { $rate }
tasks-rate-amount-label = New hourly rate
# A task's default rate is a template with no currency.
tasks-rate-template-hint = Default rates have no currency: each project uses them in its own currency.
tasks-rate-optional-hint = Optional. Leave blank or enter 0 for no default rate.
tasks-rate-invalid = Enter a positive rate with at most two decimal places, or 0 for no rate.

## Clients

clients-new = New client
clients-edit = Edit client
clients-archive = Archive client
clients-restore = Restore client
clients-restoring = Restoring client…
clients-archived-toast = { $name } archived
clients-restored-toast = { $name } restored
# `reason` is the server's message.
clients-status-failed = Could not change client status: { $reason }
clients-view-projects = View this client's projects
clients-created-toast = Client created
clients-saved-toast = Client saved
clients-form-currency = Currency
clients-status-active = Active clients ({ $count })
clients-status-archived = Archived clients ({ $count })
clients-status-all = All clients ({ $count })
clients-currency-any = All currencies
clients-search-label = Search clients by name
clients-none-match = No clients match your filters
clients-none-match-hint = Try another name, status or currency.

## Invoices

invoices-title = Invoices
invoices-invoice = Invoice
invoices-new = New invoice
invoices-new-for = New invoice for { $client }
invoices-new-title = New invoice
invoices-back = Back to Invoices
invoices-back-to-invoice = Back to invoice
invoices-more = More
invoices-settings = Invoice settings
invoices-permissions-failed = Could not check your invoice access
invoices-void-ellipsis = Void…
invoices-void-title = Void invoice { $number }?
invoices-void-body = The invoice stays on record but can no longer be sent or paid, and its time becomes editable again. This cannot be undone.
invoices-void-confirm = Void invoice
invoices-voided = Invoice voided
invoices-status-draft = Draft
invoices-status-sent = Sent
invoices-status-overdue = Overdue
invoices-status-paid = Paid
invoices-status-void = Void
invoices-status-closed = Written off
invoices-status-any = Any status
invoices-client-any = Any client
invoices-period-any = Any time
invoices-period-this-month = This month
invoices-period-last-month = Last month
invoices-period-this-year = This year
invoices-period-last-year = Last year
invoices-period-up-to-today = Everything up to today
invoices-period-custom = Custom dates
invoices-period-up-to = Everything up to { $date }
invoices-period-range = { $from } – { $to }
invoices-period = Period
invoices-period-from = From
invoices-period-to = To
invoices-period-invalid = Choose a period that ends on or after its start.
invoices-pick-date = Pick a date
invoices-search-label = Search by number or client
invoices-clear-filters = Clear filters
invoices-none-match = No invoices match these filters
invoices-empty-title = No invoices yet
invoices-empty-body = An invoice is made from a client's unbilled time and project fees.
invoices-loading = Loading invoices…
invoices-what = invoices
invoices-view-invoices = Invoices
invoices-view-uninvoiced = Uninvoiced
invoices-summary-label = Summary
invoices-summary-outstanding = Outstanding
invoices-summary-overdue = Overdue
invoices-summary-ready = Ready to invoice
invoices-summary-count = { $count ->
    [one] 1 invoice
   *[other] { $count } invoices
}
invoices-summary-ready-clients = { $count ->
    [one] 1 client with unbilled work
   *[other] { $count } clients with unbilled work
}
invoices-column-number = Number
invoices-column-client = Client
invoices-column-issued = Issued
invoices-column-due = Due
invoices-column-amount = Amount
invoices-column-status = Status
invoices-column-project = Project
invoices-column-description = Description
invoices-column-hours = Hours
invoices-column-rate = Rate
invoices-column-unbilled-time = Unbilled time
invoices-column-unbilled-amount = Unbilled amount
invoices-column-fees-due = Fees due
invoices-uninvoiced-loading = Loading unbilled work…
invoices-uninvoiced-what = unbilled work
invoices-uninvoiced-empty-title = Nothing left to invoice
invoices-uninvoiced-empty-body = Every client's billable time and due fees are on an invoice.
invoices-detail-title = Invoice { $number }
invoices-detail-loading = Loading the invoice…
invoices-detail-what = this invoice
invoices-download-pdf = Download PDF
invoices-mark-sent = Mark as sent
invoices-mark-paid = Mark as paid
invoices-marked-sent = Invoice marked as sent
invoices-marked-paid = Invoice marked as paid
invoices-write-off = Write off
invoices-written-off = Invoice written off
invoices-imported = From Harvest
invoices-imported-note = This invoice was imported from Harvest. It can be marked as paid, written off or voided here, but not edited.
invoices-imported-draft-note = This draft was imported from Harvest, where it is edited and sent. Its time stays out of new invoices. It can be voided here.
invoices-paid = Paid
invoices-amount-due = Amount due
invoices-paid-on = Paid on
invoices-column-quantity = Quantity
invoices-column-unit-price = Unit price
invoices-edit-draft = Edit draft
invoices-duplicate = Duplicate
invoices-terms = Payment terms
invoices-terms-days = { $days ->
    [0] Due on receipt
    [one] 1 day
   *[other] { $days } days
}
invoices-terms-on-receipt = Due on receipt
invoices-terms-net = Net { $days }
invoices-terms-custom = Custom days
invoices-terms-days-label = Days until payment is due
invoices-terms-days-hint = From 0 to 365 days after the invoice date.
invoices-po-number = PO number
invoices-optional = Optional
invoices-tax = Tax (%)
invoices-tax-hint = Optional, up to two decimal places
invoices-second-tax-name = Second tax name
invoices-second-tax = Second tax (%)
invoices-second-tax-add = Add a second tax
invoices-second-tax-remove = Remove second tax
invoices-discount = Discount (%)
invoices-discount-hint = Applied before tax. Both taxes use the discounted subtotal, without compounding.
invoices-subtotal = Subtotal
invoices-total = Total
invoices-subject = Subject
invoices-subject-hint = Optional. One line saying what the invoice is for, shown on the invoice.
invoices-subject-too-long = The subject can have at most 200 characters.
invoices-notes = Notes
invoices-step = Step { $step } of { $steps }
invoices-step-client-title = Who is it for?
invoices-step-client-hint = Next you choose the period and the projects. Lines come from the client's unbilled time and project fees.
invoices-continue = Continue
invoices-clients-loading = Loading clients…
invoices-clients-what = clients for invoicing
invoices-client-unavailable = Client unavailable
invoices-client-unavailable-body = This client cannot be invoiced. It may be archived, or the link may be wrong.
invoices-choose-client = Choose a client
invoices-change-client = Change client
invoices-preparing = Loading the client's projects…
invoices-duplicating = Starting from invoice { $number }: its values, subject and notes are copied, and its projects are selected. Time already on an invoice is never copied.
invoices-projects = Projects
invoices-all-projects = All projects
invoices-project-archived = { $name } (archived)
invoices-projects-none = Select at least one project.
invoices-awaiting-approval = { $duration } of billable time in this period is waiting for approval. It stays out of this invoice until it is approved. <link>Open Approvals</link>
invoices-defaults-conflict = These projects have different invoice values. Use one project's values, or enter the values below.
invoices-use-defaults-from = Use the values of { $project }
invoices-values = Invoice values
invoices-preview = Preview
invoices-lines-label = Invoice lines
invoices-preview-loading = Loading the preview…
invoices-preview-updating = Updating the preview…
invoices-preview-dates = { $count ->
    [one] Issued { $issued } · due { $due } · 1 line
   *[other] Issued { $issued } · due { $due } · { $count } lines
}
invoices-fee-agreed = Agreed: { $amount }
invoices-fee-invoiced = Invoiced (including drafts): { $amount }
invoices-fee-available = Available: { $amount }
invoices-fee-over = Over-invoiced: { $amount }
invoices-fee-net = Proposed net before tax: { $amount }
invoices-refresh-fees = Reload fee sources
invoices-preview-retry = Try again
invoices-create-draft = Create draft
invoices-retry-create = Retry creating the draft
invoices-request-not-sent = { $reason } No invoice request was sent.
invoices-recovery-not-cleared = The invoice is saved, but its recovery record could not be cleared: { $reason }
invoices-generation-uncertain = The draft may have been created. Retry the same request to recover it without creating another.
invoices-excess-title = Confirm over-invoicing
invoices-excess-cancel = Cancel over-invoicing
invoices-excess-create = Confirm excess and create
invoices-excess-create-body = Creating this draft exceeds the agreed fees by the amounts below, before tax. Cancelling creates nothing.
invoices-excess-save = Confirm excess and save
invoices-excess-save-body = Saving exceeds the agreed fees by the amounts below. Cancelling changes nothing.
invoices-excess-line = { $source } · excess { $amount }
invoices-edit-title = Edit invoice { $number }
invoices-editor-loading = Loading the draft…
invoices-editor-what = this draft
invoices-details = Details
invoices-fee-lines = Fee lines
invoices-fee-lines-hint = Changes apply to this draft only. Agreed fees, time entries and other invoices stay as they are.
invoices-fee-description = Fee description
invoices-fee-amount = Fee amount ({ $currency })
invoices-fee-description-invalid = Fee descriptions need 1 to 1,000 characters.
invoices-fee-amount-invalid = Enter an exact fee amount with at most two decimal places.
invoices-fee-amount-negative = Fee amounts cannot be negative.
invoices-fee-edit-balance = Agreed { $agreed } · on other invoices { $other } · left after this one { $remaining }
invoices-over-invoiced = Over-invoiced
invoices-totals = Totals
invoices-save-draft = Save draft
invoices-retry-save = Retry saving
invoices-discard-changes = Discard changes
invoices-draft-saved = Draft saved
invoices-save-uncertain = The draft may have been saved. Retry the same changes to recover the result safely.
invoices-column-last-invoice = Last invoice
invoices-last-invoice-date = on { $date }
invoices-never-invoiced = Never invoiced
invoices-client-archived = Archived
invoices-period-since-last = Since the last invoice
invoices-period-since = Since { $number }, from { $date }
invoices-preview-empty = No billable time or fees in this period
invoices-preview-empty-body = Choose another period or other projects. Time waiting for approval joins an invoice once it is approved.
invoices-terms-invalid = Payment terms must be between 0 and 365 days.
invoices-po-number-invalid = Purchase order must contain at most 200 characters.
invoices-percentage-invalid = Percentages must be between 0 and 100, with at most two decimal places.
invoices-second-tax-name-invalid = The second tax needs a name of 1 to 100 characters.
invoices-fees-to-invoice = Fees to invoice
invoices-fees-to-invoice-hint = Amounts and descriptions change this invoice only. Balances include drafts and are before tax. Settled fees are not selected for you, and reloading keeps your edits and leaves new fees unselected.
invoices-fee-group = Fee: { $label } ({ $currency })
invoices-fee-unavailable = This fee is no longer available in this currency. Your edits are kept below; remove this row before the invoice can be created.
invoices-fee-remove-unavailable = Remove unavailable fee edits
invoices-fee-unavailable-edits = Remove unavailable fee edits before creating the invoice.
invoices-fee-include = Include fee: { $label }
invoices-fee-amount-selected = Selected fee amounts must be positive; unselected amounts cannot be negative.
invoices-fee-last-review = Last review · Agreed: { $agreed } · Invoiced (including drafts): { $invoiced } · Remaining: { $remaining }
invoices-recovery-encode = Cannot encode the invoice recovery record.
invoices-recovery-too-large = The invoice recovery record exceeds 512 KiB.
invoices-recovery-unavailable = Browser session storage is unavailable.
invoices-recovery-invalid = The invoice recovery record is invalid. Keep this tab and check the saved invoices before clearing browser data.
invoices-access-required = Invoices require access to all invoices.
invoices-recover-title = Recover invoice request
invoices-recover-body = A previous invoice request may have completed. Recover the exact request that was sent before starting another. Retrying an acknowledged request creates no new invoice.
invoices-recover = Recover invoice request
invoices-recover-rejected = The server rejected this request. Check the saved invoices before discarding this tab's recovery record; discarding it never deletes an invoice.
invoices-recover-discard = Discard rejected recovery request
invoices-open-failed = Could not open invoices
invoices-settings-loading = Loading invoice settings…
invoices-settings-what = invoice settings
invoices-settings-company = Company information
invoices-settings-company-hint = Your details as the issuer. Every invoice PDF shows the current values, including invoices already sent.
invoices-settings-payment = Payment details
invoices-settings-payment-hint = How clients pay you. Every invoice PDF shows the current values, including invoices already sent.
invoices-settings-defaults = Default values
invoices-settings-defaults-hint = Terms print on every invoice PDF. Notes are copied into each new invoice; existing invoices keep theirs.
invoices-settings-save-company = Save company information
invoices-settings-save-payment = Save payment details
invoices-settings-save-defaults = Save default values
invoices-settings-saving = Saving…
invoices-settings-name = Company name
invoices-settings-address = Address
invoices-settings-tax-id = Tax ID
invoices-settings-email = Email
invoices-settings-phone = Phone
invoices-settings-bank = Bank name
invoices-settings-iban = IBAN
invoices-settings-bic = BIC / SWIFT
invoices-settings-routing = Routing number
invoices-settings-account = Account number
invoices-settings-notes = Invoice notes
invoices-settings-too-long = Too long to print on an invoice: use at most 32,767 bytes.
invoices-settings-nul = Remove the NUL character.
invoices-settings-preview-hint = How these details read on an invoice, including unsaved edits.
invoices-settings-preview-no-name = No company name
invoices-settings-preview-tax-id = Tax ID: { $id }
invoices-settings-preview-bank = Bank
invoices-settings-preview-bic = BIC
invoices-settings-preview-routing = Routing
invoices-settings-preview-account = Account
invoices-settings-preview-line = { $label }: { $value }
invoices-settings-preview-terms = Terms
invoices-settings-rounding = Rounding
invoices-settings-rounding-hint = How new invoices round their discount and taxes: to whole units in currencies without decimals, such as yen, and to hundredths otherwise. Existing invoices keep the rounding they were created with.
invoices-settings-rounding-loading = Loading the rounding setting…
invoices-settings-rounding-what = the rounding setting
invoices-settings-rounding-half-up = Nearest, halves up
invoices-settings-rounding-half-up-hint = 12.345 becomes 12.35, and 12.344 becomes 12.34.
invoices-settings-rounding-down = Down
invoices-settings-rounding-down-hint = Never above the exact amount: 12.349 becomes 12.34.
invoices-settings-rounding-up = Up
invoices-settings-rounding-up-hint = Never below the exact amount: 12.341 becomes 12.35.
invoices-settings-save-rounding = Save rounding

## Importers: connection

harvest-client-remove-title = Remove the OAuth app?
harvest-client-remove-confirm = Remove and disconnect
harvest-client-change-title = Change the client ID?
harvest-client-change-confirm = Save and disconnect
harvest-client-saved-toast = OAuth app saved
harvest-client-removed-toast = OAuth app removed
harvest-disconnected-toast = Harvest disconnected

## Importers: the Harvest page

harvest-account-label = Account
harvest-user-label = User
harvest-role-label = Role
harvest-role = { $role ->
    [administrator] Administrator
    [manager] Manager
   *[member] Member
}
harvest-limited = A full import needs a Harvest administrator.
harvest-checked-toast = Harvest accepts the connection
harvest-connection-failed = Could not check Harvest connection
harvest-connection-failed-hint = The connection status did not load.
harvest-connect = Connect Harvest
harvest-connecting = Connecting…
harvest-reconnect = Reconnect Harvest
harvest-reconnect-administrator = Reconnect as administrator
harvest-set-up = Set up OAuth app
harvest-preview = Start preview
harvest-preview-again = Preview again
harvest-preview-anyway = Preview anyway
# The main button of a finished preview; $records is $count as shown.
harvest-import-records-action = { $count ->
    [one] Import { $records } record
   *[other] Import { $records } records
}
harvest-sync = Sync changes
harvest-continue = { $run ->
    [import] Continue import
    [sync] Continue sync
   *[preview] Continue preview
}
# In place of the main button while a run is under way.
harvest-running = { $run ->
    [import] Importing…
    [sync] Syncing…
   *[preview] Previewing…
}
harvest-action-failed = { $action ->
    [connect] Could not start Harvest connection.
    [preview] Could not start the preview.
    [sync] Could not start the sync.
    [import] Could not import this preview.
    [continue] Could not continue the run.
    [check] Could not check the connection.
   *[cancel] Could not cancel the run.
}
# What failed, a whole sentence, then the server's reason.
harvest-action-failed-because = { $what } { $reason }
harvest-menu-csv = Import a CSV…
harvest-menu-check = Check connection
harvest-menu-oauth = OAuth app credentials
harvest-menu-change-account = Change account…
harvest-menu-disconnect = Disconnect…
harvest-menu-unavailable = Unavailable: { $reason }
# What a card has to wait for, and the value beside it.
harvest-needs = Needs
harvest-needs-import = A finished import
harvest-needs-import-end = The import to finish
harvest-needs-connection = A connection to Harvest
harvest-needs-administrator = A Harvest administrator's connection
harvest-needs-check = A parity check of all months
harvest-needs-unexplained = { $count ->
    [one] { $count } unexplained difference to settle
   *[other] { $count } unexplained differences to settle
}
harvest-needs-new = { $count ->
    [one] { $count } new difference to check again
   *[other] { $count } new differences to check again
}
harvest-import-title = Import
harvest-import-loading = Loading the import…
harvest-import-empty = No import yet
harvest-import-empty-set-up = Set up the Harvest OAuth app to connect.
harvest-import-empty-connect = Connect as a Harvest administrator.
harvest-import-empty-recent = No recent run
harvest-import-empty-preview = No preview yet
harvest-import-empty-preview-hint = A preview writes nothing to { -brand }.
harvest-import-cancel = Cancel
harvest-import-cancelling = Cancelling…
harvest-import-open-run = Open run
harvest-import-table-label = Records by type
harvest-import-records = Records
harvest-import-progress = Progress
harvest-import-new = New
harvest-import-updated = Updated
harvest-import-unchanged = Unchanged
harvest-import-errors = Errors
harvest-import-total = Total
harvest-import-progress-count = { $done } / { $total }
harvest-import-stage = { $stage ->
    [waiting] Waiting
    [reading] Reading
    [read] Read
    [checking] Checking
    [writing] Writing
    [done] Done
    [cancelled] Cancelled
   *[stopped] Stopped
}
harvest-import-refused = Harvest no longer accepts { -brand }'s access.
harvest-import-forbidden = The Harvest user who connected { -brand } can't read everything the import needs.
harvest-import-unavailable = Harvest isn't responding.
harvest-import-stopped = The run stopped.
harvest-import-kept = What was imported is kept.
harvest-import-refusal-over = Harvest refused access during this run, and the connection has been renewed or checked since. Continue from where it stopped.
harvest-import-retrying = The last attempt failed. { -brand } will try again in a moment and continue from where it stopped.
# Read out when the latest run changes: what it is and its status.
harvest-run-announcement = { $run }: { $status }
harvest-errors-title = Errors
harvest-errors-what = the errors
harvest-errors-loading = Loading errors…
harvest-errors-download = Download
harvest-errors-error = Error
harvest-errors-type = Type
harvest-errors-other = Other errors
harvest-history-title = History
harvest-history-all = All runs
harvest-history-loading = Loading runs…
harvest-history-what = runs
harvest-history-empty = No runs yet
harvest-history-run = Run

## Importers: runs

harvest-run-invoices-forbidden = The Harvest user who connected Horae can't read invoices, which the import needs.
harvest-run-invoices-forbidden-hint = Reconnect as a Harvest administrator, or ask one to let this user create and edit invoices.
# The Harvest collection the connected user cannot read, by its API name.
harvest-run-collection-forbidden = { $collection ->
    [clients] The Harvest user who connected Horae can't read clients, which the import needs.
    [projects] The Harvest user who connected Horae can't read projects, which the import needs.
    [tasks] The Harvest user who connected Horae can't read tasks, which the import needs.
    [task_assignments] The Harvest user who connected Horae can't read the tasks of each project, which the import needs.
    [users] The Harvest user who connected Horae can't read people, which the import needs.
    [user_assignments] The Harvest user who connected Horae can't read people's project assignments, which the import needs.
   *[time_entries] The Harvest user who connected Horae can't read time entries, which the import needs.
}
harvest-run-collection-forbidden-hint = Ask a Harvest administrator to connect Horae.
harvest-run-limited-access = The Harvest user who connected Horae is not a Harvest administrator, so Harvest listed only the project assignments that user manages. Memberships and rates may be incomplete; connect as a Harvest administrator and import again to bring all of them.
# On an import run and a mirror pass alike.
harvest-invoices-off = Invoices are off in this Harvest account; skipped.
# On an import run and a mirror pass alike.
harvest-drafts-removed = { $count ->
    [one] Removed draft invoice { $numbers }: Harvest deleted it, and its time is open again.
   *[other] Removed draft invoices { $numbers }: Harvest deleted them, and their time is open again.
}
harvest-drafts-unchecked = Drafts deleted in Harvest were not looked for: the Harvest user who connected Horae is not a Harvest administrator, so Harvest listed only some invoices. Connect as a Harvest administrator to remove them.
harvest-run-new-people = New { -people(case: "lower") } are members, active or deactivated as in Harvest; a CSV file adds them deactivated. Only active members can sign in: activate the others in { -people } if they should.
harvest-errors-new-people-title = { -people } new to Horae, added as members
harvest-errors-new-people-hint = Their time comes across under their name. They are active or deactivated as in Harvest, or deactivated from a CSV file, and only active members can sign in. Not an error; listed so you can check the emails.
# Where an import would be offered, while the mirror is on or paused.
harvest-import-mirrored = The Harvest mirror is on or paused, so nothing can be imported.
harvest-history-ready = Ready to import
harvest-history-imported = Imported
harvest-history-replaced = Replaced
# The link that opens a run: its date as shown, what the run was and its status.
harvest-history-open = { $date }: { $run }, { $status }
harvest-runs-more-failed = Could not load more runs. Try again.
harvest-billing-title = Billed time
harvest-billing-preview-title = Billed time it will mark
harvest-billing-linked = Linked to an imported invoice
harvest-billing-unlinked = No longer billed, open again
harvest-billing-without-invoice = Billed with no invoice in Horae
harvest-billing-without-invoice-hint = Harvest billed this time on an invoice that was not imported. It stays out of new invoices.
harvest-billing-conflicts = Already billed or submitted in Horae
harvest-billing-no-longer-listed = Imported invoices Harvest no longer lists: { $count }
harvest-billing-removed = { $count ->
    [one] Removed imported invoice { $numbers }: Harvest deleted it, and a new invoice uses its number.
   *[other] Removed imported invoices { $numbers }: Harvest deleted them, and new invoices use their numbers.
}
harvest-billing-full-scan = Every time entry was read again, to match it with Harvest's invoices.
harvest-billing-watermarks-held = Some records could not be imported, so the next run reads again everything since the last run without errors. Fix the errors below to let runs read only what changed.
harvest-billing-conflict-billed = { $entry } is on Horae invoice { $number }
harvest-billing-conflict-submitted = { $entry } is submitted for approval in Horae
harvest-billing-conflicts-more = { $count ->
    [one] and one more
   *[other] and { $count } more
}

## Harvest mirror

harvest-mirror-synced = Synced from Harvest
# Why a mirrored record, or a new one of its kind, can't be changed in Horae.
harvest-mirror-read-only = Synced from Harvest: keep tracking and editing in Harvest while the mirror runs.
harvest-mirror-title = Mirror
harvest-mirror-what = the mirror
harvest-mirror-loading = Loading the mirror…
harvest-mirror-actions-label = Mirror actions
harvest-mirror-change-failed = Could not change the mirror. Try again.
harvest-mirror-state-on = On
harvest-mirror-state-on-not-running = On, not running
harvest-mirror-state-paused = Paused
harvest-mirror-state-off = Off
harvest-mirror-turn-on = Turn on…
harvest-mirror-turn-on-title = Turn on the mirror?
harvest-mirror-turn-on-confirm = Turn on
harvest-mirror-turn-on-hint = Records from Harvest become read only in { -brand }, and new ones can only be added in Harvest.
# Goes once the mirror can be turned off (spec 027, T075).
harvest-mirror-turn-on-no-way-back = You can pause it, but not turn it off yet.
harvest-mirror-paused-administrator = An administrator paused it.
harvest-mirror-paused-connection = Harvest refused the connection. Reconnect Harvest, then resume the mirror.
harvest-mirror-paused-authority = The administrator it ran as lost that role. Resume it to run it as you.
harvest-mirror-interval = { $minutes ->
    [one] Every minute
   *[other] Every { $minutes } minutes
}
harvest-mirror-interval-label = Interval
harvest-mirror-authority-label = Runs as
harvest-mirror-lag-label = Behind Harvest by
harvest-mirror-next-pass-label = Next pass
harvest-mirror-next-pass-none = None scheduled
harvest-mirror-last-pass-title = Last pass
harvest-mirror-last-pass-none = No pass has finished yet.
harvest-mirror-changes = Changes
# The last pass's records, already formatted but for the errors.
harvest-mirror-changes-value = { $errors ->
    [one] { $created } new · { $updated } updated · { $errors } error
   *[other] { $created } new · { $updated } updated · { $errors } errors
}
harvest-mirror-drafts = Deleted drafts
harvest-mirror-last-error = Last error
harvest-mirror-to-settle = To settle
harvest-mirror-passes-title = Passes
harvest-mirror-passes-what = the passes
harvest-mirror-passes-loading = Loading passes…
harvest-mirror-all-passes = All passes
harvest-mirror-scope = Reads
harvest-mirror-scope-full = Everything
harvest-mirror-scope-changes = Changes
harvest-mirror-skipped = Skipped
harvest-mirror-unsupported = Unsupported
harvest-mirror-entity-person = People
harvest-mirror-entity-client = Clients
harvest-mirror-entity-project = Projects
harvest-mirror-entity-task = Tasks
harvest-mirror-entity-task-assignment = Project tasks
harvest-mirror-entity-user-assignment = Project members
harvest-mirror-entity-invoice = Invoices
harvest-mirror-entity-time-entry = Time entries
harvest-mirror-entity-expense = Expenses
harvest-mirror-entity-estimate = Estimates
harvest-mirror-rate-limit = Waiting for Harvest's rate limit until { $time }.
harvest-mirror-clock-skew = Harvest's clock and this server's differ by { $seconds } seconds. Passes allow five minutes; check the server's time.
harvest-mirror-differences-title = To settle in { -brand }
harvest-mirror-difference-member = Project member
harvest-mirror-difference-manager = Project manager
harvest-mirror-difference-email = Email
harvest-mirror-difference-active = Active
harvest-mirror-difference-billing = Project billing
harvest-mirror-switch-off = Passes don't run on this server, so nothing is read from Harvest. What came from Harvest stays read only until you turn the mirror off. To start passes, ask whoever runs this server to turn the Harvest mirror on for it.
harvest-mirror-difference-on = { $kind } · { $project }
harvest-mirror-pause = Pause
harvest-mirror-pause-title = Pause the mirror?
harvest-mirror-pause-hint = No pass runs until you resume it. Records stay read only while it is paused.
harvest-mirror-resume = Resume
harvest-mirror-resume-title = Resume the mirror?
harvest-mirror-resume-hint = Passes run as you from now on, and the next one reads everything that changed while it was paused.
harvest-mirror-run = Start a pass
harvest-mirror-run-full = Start a full pass
harvest-mirror-run-full-title = Start a full pass?
harvest-mirror-run-full-hint = A full pass reads every record from Harvest again, which takes longer and uses more of Harvest's rate limit.
harvest-mirror-pass-queued = Pass queued.
harvest-mirror-change-interval = Change interval…
harvest-mirror-interval-title = Change the interval
harvest-mirror-interval-minutes-label = Minutes between passes
harvest-mirror-interval-invalid = Enter a whole number of minutes from 1 to 60.
harvest-mirror-save-interval = Save interval

## Importers: parity

harvest-parity-title = Parity
harvest-parity-back = Back to Harvest
harvest-parity-open = Open parity
harvest-parity-loading = Loading parity…
harvest-parity-what = parity
harvest-parity-verdict = { $verdict ->
    [ready] Ready for the mirror
    [not_ready] Not ready for the mirror
    [checking] Checking
    [failed] Check failed
    [no_check] No check yet
   *[unavailable] Not available
}
harvest-parity-all-months-unchecked = All months to check
harvest-parity-run = Run check
harvest-parity-run-all = Check all months
harvest-parity-starting = Starting…
harvest-parity-start-failed = Could not start the check. Try again.
harvest-parity-error = Error
harvest-parity-last-finished = Last finished check
harvest-parity-checking = Checking…
harvest-parity-try-again = Try again
harvest-parity-stale = Could not refresh. Trying again…
harvest-parity-started-toast = Check started
harvest-parity-nightly = Nightly check
harvest-parity-nightly-on = On · { $time }
harvest-parity-nightly-off = Off
harvest-parity-nightly-on-toast = Nightly check on
harvest-parity-nightly-off-toast = Nightly check off
harvest-parity-download = Download CSV
harvest-parity-csv = CSV
harvest-parity-csv-label = Download the differences of the check of { $date } as CSV
harvest-parity-stage = { $stage ->
    [records] Reading Harvest records
    [reports] Reading Harvest reports
    [comparing] Comparing
   *[waiting] Waiting to start
}
harvest-parity-progress = { $read } / { $total }
harvest-parity-empty = No check yet
harvest-parity-import-first = Import from Harvest first
harvest-parity-go-to-import = Go to import
harvest-parity-facts-label = About this check
harvest-parity-checked = Checked
harvest-parity-started = Started
harvest-parity-failed-at = Failed
harvest-parity-previous = Previous check · { $date }
harvest-parity-snapshot = Harvest data
harvest-parity-rounding = Rounding
harvest-parity-rounding-value = Harvest { $harvest } · { -brand } { $horae }
harvest-parity-last-check = Last check
harvest-parity-summary-label = Summary
harvest-parity-unexplained = Unexplained
harvest-parity-new = New
harvest-parity-hours-off = Hours off
harvest-parity-amount-off = Amount off
harvest-parity-amount-off-in = Amount off · { $currency }
harvest-parity-clean-checks = Clean checks
harvest-parity-compared = Compared
harvest-parity-since-check = { $change } since { $date }
harvest-parity-differences-title = Differences
harvest-parity-differences-empty = No differences
harvest-parity-differences-gone = Details no longer kept
harvest-parity-differences-label = Differences by cause
harvest-parity-differences-loading = Loading differences…
harvest-parity-difference = Difference
harvest-parity-hours = Hours
harvest-parity-amount = Amount
harvest-parity-status = Status
harvest-parity-confirmed = Confirmed
harvest-parity-layer = { $layer ->
    [records] Records
    [invoices] Invoices
    [totals] Report totals
   *[operations] Replayed changes
}
harvest-parity-group-size = { $entity ->
    [time_entry] { $count ->
        [one] 1 entry
       *[other] { $count } entries
    }
    [person] { $count ->
        [one] 1 person
       *[other] { $count } people
    }
    [client] { $count ->
        [one] 1 client
       *[other] { $count } clients
    }
    [project] { $count ->
        [one] 1 project
       *[other] { $count } projects
    }
    [task] { $count ->
        [one] 1 task
       *[other] { $count } tasks
    }
    [invoice] { $count ->
        [one] 1 invoice
       *[other] { $count } invoices
    }
    [change] { $count ->
        [one] 1 change
       *[other] { $count } changes
    }
    [total] { $count ->
        [one] 1 total
       *[other] { $count } totals
    }
   *[record] { $count ->
        [one] 1 record
       *[other] { $count } records
    }
}
harvest-parity-group-since = { $size } · since { $date }
harvest-parity-cause-missing = { $entity ->
    [time_entry] Entry missing in { -brand }
    [person] Person missing in { -brand }
    [client] Client missing in { -brand }
    [project] Project missing in { -brand }
    [task] Task missing in { -brand }
    [task_assignment] Project task missing in { -brand }
    [user_assignment] Project member missing in { -brand }
    [invoice] Invoice missing in { -brand }
    [report_client] Client total missing in { -brand }
    [report_project] Project total missing in { -brand }
    [report_task] Task total missing in { -brand }
    [report_person] Person total missing in { -brand }
    [person_week] Person week missing in { -brand }
    [uninvoiced_minutes] Uninvoiced hours missing in { -brand }
    [uninvoiced_amount] Uninvoiced amount missing in { -brand }
    [uninvoiced_fee] Uninvoiced fee missing in { -brand }
   *[record] Record missing in { -brand }
}
harvest-parity-cause-extra = { $entity ->
    [time_entry] Entry deleted in Harvest
    [person] Person deleted in Harvest
    [client] Client deleted in Harvest
    [project] Project deleted in Harvest
    [task] Task deleted in Harvest
    [task_assignment] Project task only in { -brand }
    [user_assignment] Project member only in { -brand }
    [invoice] Invoice deleted in Harvest
    [report_client] Client total only in { -brand }
    [report_project] Project total only in { -brand }
    [report_task] Task total only in { -brand }
    [report_person] Person total only in { -brand }
    [person_week] Person week only in { -brand }
    [uninvoiced_minutes] Uninvoiced hours only in { -brand }
    [uninvoiced_amount] Uninvoiced amount only in { -brand }
    [uninvoiced_fee] Uninvoiced fee only in { -brand }
   *[record] Record only in { -brand }
}
# The key is the kind of record, and the field that differs when one names it.
harvest-parity-cause-different = { $key ->
    [time_entry-minutes] Entry hours differ
    [time_entry-rate] Entry rate differs
    [time_entry-billable] Entry billable differs
    [time_entry-project] Entry on another project
    [time_entry-task] Entry on another task
    [time_entry-person] Entry of another person
    [time_entry-date] Entry on another date
    [time_entry-notes] Entry notes differ
    [time_entry-invoiced] Entry invoiced on one side
    [time_entry-invoice] Entry on another invoice
    [project-fixed_fee] Fixed fee on one side
    [project-fee] Fixed fee differs
    [project-rate] Project rate differs
    [project-rate_mode] Project billing differs
    [project-billable] Project billable differs
    [project-client] Project of another client
    [project-currency] Project currency differs
    [user_assignment-member] Project member on one side
    [user_assignment-rate] Member rate differs
    [user_assignment-project_manager] Project manager differs
    [task_assignment-rate] Project task rate differs
    [invoice-total] Invoice total differs
    [invoice-due_amount] Invoice amount due differs
    [invoice-linked_entries] Invoiced entries differ
    [report_client] Client totals differ
    [report_project] Project totals differ
    [report_task] Task totals differ
    [report_person] Person totals differ
    [person_week] Person weeks differ
    [uninvoiced-uninvoiced_amount] Uninvoiced amount differs
    [uninvoiced-uninvoiced_minutes] Uninvoiced hours differ
    [uninvoiced_fee] Uninvoiced fee differs
    [rounding_setting] Time rounding differs
   *[other] { $entity } differs: { $field }
}
harvest-parity-cause-replay = { $key ->
    [create-refused] New entry refused by { -brand }
    [update-refused] Edit refused by { -brand }
    [delete-refused] Deletion refused by { -brand }
    [create-different] New entry differs in { -brand }
    [update-different] Edit differs in { -brand }
   *[other] Change differs in { -brand }
}
harvest-parity-entity = { $entity ->
    [time_entry] Time entry
    [person] Person
    [client] Client
    [project] Project
    [task] Task
    [task_assignment] Project task
    [user_assignment] Project member
    [invoice] Invoice
    [person_week] Person week
   *[other] Total
}
harvest-parity-field = { $field ->
    [minutes] Hours
    [hours] Hours
    [billable_hours] Billable hours
    [uninvoiced_minutes] Uninvoiced hours
    [billable_amount] Billable amount
    [uninvoiced_amount] Uninvoiced amount
    [fee_balance] Fee left to invoice
    [rate] Rate
    [default_rate] Default rate
    [default_hourly_rate] Billable rate
    [cost_rate] Cost rate
    [rate_mode] Billing
    [fixed_fee] Fixed fee
    [fee] Fee
    [member] Member
    [project_manager] Project manager
    [negative_hours] Negative hours
    [is_locked] Lock
    [approval] Approval
    [budget_by] Budget type
    [budget] Budget
    [budget_amount] Budget amount
    [budget_is_monthly] Monthly budget
    [assignment] Unused task
    [timezone] Time zone
    [starts_on] Start date
    [ends_on] End date
    [issue_date] Issue date
    [due_date] Due date
    [due_amount] Amount due
    [linked_entries] Entries
    [outcome] Result
   *[other] { $name }
}
harvest-parity-side-harvest = Harvest
harvest-parity-side-horae = { -brand }
harvest-parity-off = Off
harvest-parity-from-entries = From entries
harvest-parity-harvest-id = Harvest { $id }
harvest-parity-week-of = Week of { $date }
harvest-parity-records-loading = Loading records…
harvest-parity-records-what = these records
harvest-parity-value = { $value ->
    [true] Yes
    [false] No
   *[other] –
}
harvest-parity-explained-title = Explained
harvest-parity-explained-count = { $count } explained
harvest-parity-not-compared = Not compared
harvest-parity-not-compared-count = { $count } not compared
harvest-parity-cause = Cause
harvest-parity-records = Records
harvest-parity-rule = { $rule ->
    [rounding] Rounding
    [unsupported] Not in { -brand }
    [not_imported] Field not copied
    [created_in_horae] Created in { -brand }
    [approval_lock] Locked by an approval
    [sign_in_email] { -brand } keeps its own sign-in email
    [in_flight] Changed in Harvest since the import
    [stale] Totals with a changed entry
    [deletion_pending] Deletion not checked yet
    [skipped] Change not replayed
   *[other] Other
}
harvest-parity-checks-title = Checks
harvest-parity-open-check = Open
harvest-parity-check-name = check of { $date }
harvest-parity-when = When
harvest-parity-result = Result
harvest-parity-months = Months
harvest-parity-months-all = All
harvest-parity-run-status = { $status ->
    [running] Checking
    [succeeded] Finished
    [partial] Partial
   *[failed] Failed
}
harvest-parity-not-copied-title = Not copied from Harvest
harvest-parity-field-label = Field
harvest-parity-not-copied-field = { $entity } · { $field }
harvest-parity-changes-amount = Changes amounts
harvest-parity-expenses = Expenses

## People and permissions

people-title = { -people }
people-loading = Loading { -people(case: "lower") }…
# What LoadError names in "Could not load …".
people-load-subject = { -people(case: "lower") }
people-session-changed = Your session changed. Reload this page before selecting a person.
people-access-check-failed = Could not verify your access
people-access-check-failed-hint = Try again, or sign in again if it keeps failing.
people-add = Add person
people-go-this-week = This week
people-summary-label = Week summary
people-total-hours = Total hours
people-billable = Billable
people-non-billable = Non-billable
people-billable-share = Billable { $percent }%
people-non-billable-share = Non-billable { $percent }%
people-share = { $percent }%
people-any-profile = Any profile
people-status-active = Active ({ $count })
people-status-archived = Archived ({ $count })
people-status-all = All ({ $count })
people-search-label = Search by name or email
people-none-archived = No archived { -people(case: "lower") }
people-none-match-filters = No { -people(case: "lower") } match these filters
people-none-match-filters-hint = Change the filters to see more { -people(case: "lower") }.
people-clear-filters = Clear filters
people-none-match-search = No one matches “{ $query }”
people-search-hint-active = Search looks at names and emails among active { -people(case: "lower") }.
people-search-hint-archived = Search looks at names and emails among archived { -people(case: "lower") }.
people-search-hint-all = Search looks at names and emails among everyone.
people-clear-search = Clear search
people-column-person = Person
people-column-hours = Hours
people-column-billable-share = Billable %
people-actions = Actions
people-archived = Archived
people-hours-unavailable-label = Hours not available
people-billable-unavailable-label = Billable hours not available
people-share-unavailable-label = Billable share not available
people-view-timesheet = View timesheet
people-permissions = Permissions…
people-rates = Rates…
people-permission-history = Permission history
people-archive = Archive
people-restore = Restore
people-added = Person added
people-archived-toast = Person archived
people-restored = Person restored
people-permissions-saved = Permissions saved
people-permissions-unchanged = Permissions are unchanged
people-add-title = Add person
people-adding = Adding person…
people-add-name = Name
people-add-email = Email
people-add-email-hint = They sign in with this address.
people-add-profile = Profile
people-profile-member = Member
people-profile-member-hint = Tracks their own time.
people-profile-project-manager = Project Manager
people-profile-project-manager-hint = Also manages the projects you assign.
people-profile-accounting = Accounting
people-profile-accounting-hint = Also sees everyone's time, rates and invoices.
people-profile-people-admin = People Admin
people-profile-people-admin-hint = Also manages { -people(case: "lower") } and everyone's time.
people-profile-executive-manager = Executive Manager
people-profile-executive-manager-hint = Also manages projects, { -people(case: "lower") } and invoicing.
people-profile-administrator = Administrator
# A person whose grants were chosen one by one rather than from a profile.
people-profile-individual = Custom

permissions-discard-title = Discard unsaved permission changes?
permissions-discard-body = The changes in this form are lost. Saved permissions stay as they are.
permissions-profile-label = Profile
permissions-profile-current = Current configuration
permissions-profile-custom = { $name } (custom profile)
permissions-profile-delete-title = Delete this custom profile?
permissions-profile-delete-pending = Deleting a custom profile. Confirm or go back in the dialog.
permissions-profile-delete-hint = This does not save the person's draft. Reloading discards unsaved person changes.

## Audit log

audit-title = Audit log
audit-intro = Every change to who can do what, newest first.
audit-time-zone = Times in your time zone ({ $zone }).
audit-loading = Loading permission changes…
audit-list-label = Permission changes
audit-failed = Could not load permission changes
audit-kind-all = All changes
audit-kind-person = Person
audit-kind-profile = Profile
audit-kind-managers = Managers
audit-filter-kind-person = Changes to a person
audit-filter-kind-profile = Changes to a profile
audit-filter-kind-managers = Changes to project managers
audit-filter-anyone = Anyone
audit-filter-someone = One person
audit-period-all = All time
audit-period-days = { $days ->
    [one] Last day
   *[other] Last { $days } days
}
audit-today = Today
audit-yesterday = Yesterday
audit-unknown-person = A removed person
audit-unknown-project = A deleted project
audit-unknown-profile = a deleted profile
audit-operator = An operator ({ $command })
audit-summary-label = { $added } added, { $removed } removed
audit-added = +{ $count }
audit-removed = −{ $count }
audit-scope-change = { $before } → { $after }
audit-event-person-changed = <actor>{ $actor }</actor> changed the permissions of <person>{ $person }</person>
audit-event-person-moved = <actor>{ $actor }</actor> moved <person>{ $person }</person> to the { $profile } profile
audit-event-person-individual = <actor>{ $actor }</actor> gave <person>{ $person }</person> their own permissions
audit-event-person-admin-granted = <actor>{ $actor }</actor> made <person>{ $person }</person> an administrator
audit-event-person-admin-revoked = <actor>{ $actor }</actor> removed <person>{ $person }</person> as an administrator
audit-event-person-unchanged = <actor>{ $actor }</actor> saved the permissions of <person>{ $person }</person> without changes
audit-event-profile-created = <actor>{ $actor }</actor> created the profile { $profile } with { $count ->
    [one] one permission
   *[other] { $count } permissions
}
audit-event-profile-deleted = <actor>{ $actor }</actor> deleted the profile { $profile }
audit-event-managers-added = <actor>{ $actor }</actor> made <person>{ $person }</person> a manager of <project>{ $project }</project>
audit-event-managers-removed = <actor>{ $actor }</actor> removed <person>{ $person }</person> as a manager of <project>{ $project }</project>
audit-event-managers-changed = <actor>{ $actor }</actor> changed the managers of <project>{ $project }</project>
audit-event-managers-unchanged = <actor>{ $actor }</actor> saved the managers of <project>{ $project }</project> without changes
audit-details-label = Details
audit-detail-label = What changed
audit-detail-areas = Only the areas that changed.
audit-detail-added = Now: { $permission }
audit-detail-removed = No longer: { $permission }
audit-detail-profile = Profile: { $before } → { $after }
audit-detail-no-longer-manages = No longer manages { $name }
audit-detail-detached = { $name } keeps these permissions as their own
audit-detail-manager-added = { $name } became a manager
audit-detail-manager-removed = { $name } is no longer a manager
audit-receipt = Receipt { $id }
audit-copy = Copy
audit-copied = Copied
audit-empty-title = No permission changes yet
audit-empty-body = When someone changes a person's permissions, a profile or a project's managers, it appears here with who did it and when.
audit-empty-action = Go to { -people }
audit-filtered-empty-title = No changes match these filters
audit-filtered-empty-body = Try a longer period or another person.
audit-clear-filters = Clear filters

## Reports

reports-time-label = Time report
reports-detailed-label = Detailed time report
reports-from = From
reports-to = To
reports-client = Client
reports-client-any = All clients
reports-project = Project
reports-project-any = All projects
reports-teammate = Teammate
reports-teammate-any = All teammates
reports-tag-any = All tags
reports-tag-named = Tag: { $name }
reports-tag-unavailable = Selected tag unavailable
reports-group-by = Group by
reports-group-project = Project
reports-group-client = Client
reports-group-task = Task
reports-group-person = Person
reports-hours-all = All hours
reports-hours-billable = Billable hours
reports-hours-non-billable = Non-billable hours
reports-active-projects-only = Active projects only

## New project

new-project-client-currency = Currency
new-project-task-rate-hint = A blank rate uses the task's default rate in this project's currency, then the client's default.

## Approvals

approvals-approve-all = Approve all
approvals-view-pending = Pending
approvals-view-approved = Approved
approvals-view-all = All
approvals-awaiting = { $count ->
    [one] { $count } timesheet awaiting your approval
   *[other] { $count } timesheets awaiting your approval
}
approvals-approved-notice = { $requested ->
    [one] Approved { $approved } of { $requested } timesheet
   *[other] Approved { $approved } of { $requested } timesheets
}
approvals-approved-toast = Timesheet approved
approvals-reopened-toast = Timesheet reopened
approvals-approve-for = Approve { $name }'s week
approvals-reopen-for = Reopen { $name }'s week

## Projects

projects-title = Projects
projects-new = New project
projects-load-failed = Could not load projects
projects-archive-failed = Could not archive the project. Try again, or refresh the page.
projects-bulk-archived = { $count ->
    [one] Archived { $count } project
   *[other] Archived { $count } projects
}
projects-bulk-reactivated = { $count ->
    [one] Reactivated { $count } project
   *[other] Reactivated { $count } projects
}
projects-created-toast = Project created
projects-saved-toast = Project saved
projects-archived-toast = Project archived
projects-reactivated-toast = Project reactivated
projects-undo-failed = Could not confirm restore. Retry Undo.
projects-status-active = Active projects ({ $count })
projects-status-budgeted = Budgeted projects ({ $count })
projects-status-archived = Archived projects ({ $count })
projects-client-any = All clients
projects-tag-any = All tags
projects-tag-named = Tag: { $name }
projects-tag-unavailable = Selected tag unavailable
projects-search-label = Search by project or client
projects-none-match = No projects match your filters
projects-none-match-hint = Try another search, client, tag or project status.

## Timer

timer-project = Project
timer-task = Task
timer-no-enabled-tasks = No enabled tasks
timer-contexts-failed = Could not load projects and tasks: { $error }

## Timesheet

timesheet-submit-week = Submit week
timesheet-submitted = Submitted
timesheet-add-entry = Add entry
timesheet-edit-entry = Edit { $project }, { $task }

timesheet-delete-entry-title = Delete this time entry?
timesheet-delete-entry-confirm = Delete entry
timesheet-delete-entry-body = The entry is removed from this timesheet and from reports. This cannot be undone.
