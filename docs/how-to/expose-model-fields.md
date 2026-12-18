# Expose model fields

Use `fields!` for direct model members and computed values. If a field takes
arguments, write a resolver and use `.to_output()` to convert its result.

You need generated bindings and a root resolver that returns a model handle:

- The first example uses `Arc<Person>` and maps a domain enum to GraphQL.
- The second uses `Loaded<Person>` and needs `gqlift-loader`.

Run commands from your application directory. For model setup, follow
[Return domain models](../tutorials/domain-models.md).

## Expose members and expressions

1. Define the fields in `schema.graphql`:

   <!-- snippet: fields-schema -->
   ```graphql
   type Query { person: Person! }
   enum Status { ACTIVE ARCHIVED }
   type Person {
     id: ID!
     displayName: String!
     status: Status!
     recentStatuses(limit: Int!): [Status!]!
     uppercaseName: String!
     team: Team!
     badge: Badge!
   }
   type Team { name: String! }
   type Badge { rank: Int! }
   ```

2. Bind the objects to your Rust models. Here, the root resolver supplies an
   `Arc<Person>`, each team is already shared, and `Badge` is a small copied
   value. Put these bindings and models in your crate root:

   <!-- snippet: fields-models -->
   ```rust
   use std::sync::Arc;

   mod schema {
       gqlift::include_schema!("fields-example.rs");
   }

   enum AccountStatus { Active, Retired }

   struct Person {
       id: String,
       name: String,
       status: AccountStatus,
       history: Vec<AccountStatus>,
       team: Arc<Team>,
       badge: Badge,
   }
   struct Team { name: String }
   #[derive(Clone, Copy)]
   struct Badge { rank: u16 }
   struct Api { person: Arc<Person> }

   impl schema::Schema for Api {
       type Request = ();
       type Loaders = ();
   }

   impl schema::Models for Api {
       type Person = Arc<Person>;
       type Team = Arc<Team>;
       type Badge = Badge;
   }
   # fn main() {}
   ```

   In `build.rs`, map GraphQL `Status` to `AccountStatus`. The compiler matches
   `ACTIVE` to `Active` automatically. Give the exact GraphQL spelling for the
   value whose Rust name differs.

   ```rust,no_run
   use gqlift_build::{Compiler, EnumMapping};

   Compiler::builder()
       .schema("schema.graphql")
       .operations("operations.graphql")
       .output("fields-example.rs")
       .enum_mapping(
           "Status",
           EnumMapping::new("crate::AccountStatus").variant("ARCHIVED", "Retired"),
       )
       .build()
       .compile_or_exit();
   ```

   If all variant names match, use `.enum_mapping("Status", "crate::AccountStatus")`.
   Both enums must cover the same cases. See [Domain enum mappings](../reference/compiler.md#domain-enum-mappings)
   for input conversions and compile-time checks.

3. Implement the object traits. Use `fields!` for the fields without arguments.
   For `recentStatuses`, store the newest status first in `history`. Take up
   to `limit` entries and return an empty list for a negative limit.

   ```rust
   # include!(concat!(env!("OUT_DIR"), "/fields-models.rs"));
   use gqlift::prelude::*;
   use schema::objects::{badge, person, team};
   # use schema::objects::query;

   impl person::Resolvers for Api {
       person::fields!(
           id,
           status,
           display_name = name,
           uppercase_name = |person| person.name.to_uppercase().into(),
           team = |person| person.team.clone(),
           badge = |person| person.badge,
       );

       async fn resolve_recent_statuses(
           &self,
           cx: person::context::RecentStatuses<'_, Self>,
       ) -> gqlift::Result<Vec<schema::enums::Status>> {
           let history = &cx.parent.history;
           let limit = usize::try_from(cx.args.limit).unwrap_or(0);
           let recent = &history[..limit.min(history.len())];
           Ok(recent.to_output())
       }
   }
   impl team::Resolvers for Api {
       team::fields!(name);
   }
   impl badge::Resolvers for Api {
       badge::fields!(rank);
   }
   # impl query::Resolvers for Api {
   #     async fn resolve_person(
   #         &self,
   #         _cx: query::context::Person<'_, Self>,
   #     ) -> gqlift::Result<Arc<Person>> {
   #         Ok(Arc::clone(&self.person))
   #     }
   # }
   # fn main() {
   # let team = Arc::new(Team { name: "Research".into() });
   # let api = Api { person: Arc::new(Person {
   #     id: "1".into(), name: "Ada".into(), status: AccountStatus::Retired, team, badge: Badge { rank: 3 },
   #     history: vec![AccountStatus::Retired, AccountStatus::Active, AccountStatus::Retired],
   # }) };
   # let context = gqlift::ResolverContext::empty();
   # let variables = serde_json::json!({});
   # let response = futures::executor::block_on(
   #     schema::operations::fields::run(&api, &context, &variables)
   # ).unwrap();
   # let value: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
   # assert_eq!(value, serde_json::json!({"data": {"person": {
   #     "id": "1", "displayName": "Ada", "status": "ARCHIVED", "uppercaseName": "ADA",
   #     "recentStatuses": ["ARCHIVED", "ACTIVE"], "team": {"name": "Research"}, "badge": {"rank": 3}
   # }}}));
   # }
   ```

   The `status` entry and `recent.to_output()` use the same enum mapping.
   The resolver's return type tells Gqlift to build a `Vec<schema::enums::Status>`
   from the borrowed slice. You don't need to implement `Copy` or `Clone` for
   `AccountStatus`. See [Convert resolver results](../reference/type-mappings.md#convert-resolver-results)
   for optional values, nested lists, and borrowing rules.

   The `rank` entry widens `u16` to GraphQL `Int` automatically. The same
   lossless conversion works for `u8`, `i8`, and `i16`, including in lists.

   Return expression values directly, without `Ok(...)` or a future. Here,
   `.into()` converts the computed name into the required `Cow<'a, str>`.
   Look up other [output value types](../reference/compiler.md#output-values)
   when adapting the expressions to your schema.

   Member shorthand also accepts a non-optional member for a nullable field:
   a `name: String` model member can back GraphQL `name: String`. Existing
   `Option` members preserve their nulls. An `ID` member must contain text;
   for a numeric ID, use `id = |parent| parent.id.to_string().into()` for `ID!`.

4. Rebuild your application and query the fields through your existing GraphQL
   endpoint. For the registered execution path, add this operation to your
   configured operations file before rebuilding:

   <!-- snippet: fields-operation -->
   ```graphql
   query Fields {
     person {
       id displayName status recentStatuses(limit: 2) uppercaseName
       team { name }
       badge { rank }
     }
   }
   ```

   Give Ada the history `Retired`, `Active`, `Retired`, newest first. Check
   that the response includes only the first two entries and uses the
   GraphQL spelling `ARCHIVED` for `Retired`.

   ```json
   {"data":{"person":{"id":"1","displayName":"Ada","status":"ARCHIVED","recentStatuses":["ARCHIVED","ACTIVE"],"uppercaseName":"ADA","team":{"name":"Research"},"badge":{"rank":3}}}}
   ```

## Project an embedded object from a loaded row

If your root resolver already returns `gqlift_loader::Loaded<Person>`, use its
projection support to expose an embedded address without requiring `Address`
to implement `Clone`.

1. Define the object field in your schema. This is a separate schema from the
   preceding example:

   <!-- snippet: fields-projection-schema -->
   ```graphql
   type Query { person: Person! }
   type Person { address: Address }
   type Address { city: String! }
   ```

2. Bind the child to `Projected<Person, Address>` and expose the members:

   ```rust
   use gqlift_loader::{Loaded, Projected};
   use schema::objects::{address, person};

   mod schema {
       gqlift::include_schema!("fields-projection-example.rs");
   }

   struct Person { address: Option<Address> }
   struct Address { city: String }
   struct Api;

   impl schema::Schema for Api {
       type Request = ();
       type Loaders = ();
   }

   impl schema::Models for Api {
       type Person = Loaded<Person>;
       type Address = Projected<Person, Address>;
   }
   impl person::Resolvers for Api {
       person::fields!(
           address = |person| person.project_opt(|person| person.address.as_ref()),
       );
   }
   impl address::Resolvers for Api {
       address::fields!(city);
   }
   ```

   Configure the compiler output as `fields-projection-example.rs`. Keep your
   existing loader and root resolver that produce `Loaded<Person>`.

3. Rebuild and query `person { address { city } }`. Verify that a missing
   address produces `"address": null` and a present address exposes its city.

Keep the address's presence stable while projected handles are alive. See the
[loader handle API](../../crates/gqlift-loader/src/handles.rs) for selector
constraints and panic behavior.

## Related guides

- [Macro syntax and limits](../reference/compiler.md#fields-macro).
- [Projection and cloning tradeoffs](../explanation/state-and-borrowing.md#projections-and-independent-child-ownership).
- [Batch backend reads](batch-reads.md) for fields that load data asynchronously.
- [Return structured errors](handle-errors.md) for fallible fields.
