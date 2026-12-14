# Check access to a record

Let a project lead rename their own project while keeping other projects
read-only. Start with a [verified caller](authenticate-requests.md) and a
[mutation](add-mutation.md) that accepts a project ID and a new title.

The [portfolio example](../../examples/portfolio/README.md) uses an
in-memory catalog. You can follow the same steps with your own service.

## 1. Decide what the field guard can check

If callers need a permission such as `projects:write` to attempt any
rename, check it in [`authorize_field`](authorize-fields.md#check-scopes-and-authentication-strength).
The guard can read the request and field metadata. It can't see which
project the caller chose.

The portfolio example requires only that the caller leads the chosen
project, so it goes straight to the record check.

## 2. Pass the caller and project ID to the service

In the [rename resolver](../../examples/portfolio/src/projects/mod.rs),
take the caller's ID from the trusted request. Take the project ID and
title from the mutation arguments.

```rust
self.projects.rename(&cx.request.viewer, cx.args.id, cx.args.title)
```

Keep the caller's ID out of the mutation arguments. Otherwise, a caller
could supply the project lead's ID.

For a nested read, you may already have the record in `cx.parent`.
For example, if only the lead can see a project's notes, compare
`cx.request.viewer` with `cx.parent.lead_id` before loading the notes.
Return a field error if the check fails.

## 3. Check ownership when you write

In the [project catalog](../../examples/portfolio/projects/src/lib.rs),
`Catalog::rename` holds one lock while it finds the project, checks
`viewer` against `project.lead_id`, and updates the title. This prevents
a change of lead between the check and the write.

With a database, you can put both conditions in the update itself.

```sql
UPDATE projects
SET title = $1
WHERE id = $2 AND lead_id = $3
RETURNING id, title, lead_id;
```

Bind the validated title, project ID, and verified caller ID in that
order. If the update returns no row, the project may be missing or
belong to someone else. If callers shouldn't learn which, return the
same [public error](handle-errors.md) for both outcomes.

The portfolio lists all projects, so its resolver distinguishes
`NOT_FOUND` from `FORBIDDEN`.

## 4. Check that a denied edit leaves the record unchanged

From the repository root, run the [rename test](../../examples/portfolio/src/tests.rs).

```sh
cargo test -p gqlift-example-portfolio only_the_lead_can_rename_a_project
```

Grace's attempt to rename Compiler returns `FORBIDDEN` at
`["renameProject"]`. The title stays the same. Ada leads the project,
so her edit succeeds and the next query returns the new title.
