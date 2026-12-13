# Expose model fields

Expose model members and computed values with the generated `fields!` macro.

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
       type ModelPerson = Arc<Person>;
       type ModelTeam = Arc<Team>;
       type ModelBadge = Badge;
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

3. Implement the object traits. Use shorthand for `id` and `status`, rename `name`,
   compute the uppercase name, clone the existing team handle, and copy the badge:

   ```rust
   # include!(concat!(env!("OUT_DIR"), "/fields-models.rs"));
   impl schema::objects::Person for Api {
       schema::objects::person::fields!(
           id,
           status,
           display_name = name,
           uppercase_name = |person| person.name.to_uppercase().into(),
           team = |person| person.team.clone(),
           badge = |person| person.badge,
       );
   }
   impl schema::objects::Team for Api {
       schema::objects::team::fields!(name);
   }
   impl schema::objects::Badge for Api {
       schema::objects::badge::fields!(rank);
   }
   # impl schema::objects::Query for Api {
   #     async fn resolve_person(
   #         &self,
   #         _cx: schema::objects::query::Person<'_, Self>,
   #     ) -> gqlift::Result<Arc<Person>> {
   #         Ok(Arc::clone(&self.person))
   #     }
   # }
   # fn main() {
   # let team = Arc::new(Team { name: "Research".into() });
   # let api = Api { person: Arc::new(Person {
   #     id: "1".into(), name: "Ada".into(), status: AccountStatus::Retired, team, badge: Badge { rank: 3 },
   # }) };
   # let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
   # let variables = serde_json::json!({});
   # let response = futures::executor::block_on(
   #     schema::operations::fields::run(&api, &context, &variables)
   # ).unwrap();
   # let value: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
   # assert_eq!(value, serde_json::json!({"data": {"person": {
   #     "id": "1", "displayName": "Ada", "status": "ARCHIVED", "uppercaseName": "ADA",
   #     "team": {"name": "Research"}, "badge": {"rank": 3}
   # }}}));
   # }
   ```

   The `status` entry converts a borrowed `AccountStatus` to the generated
   `schema::enums::Status`. The domain enum needs neither `Copy` nor `Clone`.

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
       id displayName status uppercaseName
       team { name }
       badge { rank }
     }
   }
   ```

   For Ada with `AccountStatus::Retired`, verify that the response uses `ARCHIVED`.

   ```json
   {"data":{"person":{"id":"1","displayName":"Ada","status":"ARCHIVED","uppercaseName":"ADA","team":{"name":"Research"},"badge":{"rank":3}}}}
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

   mod schema {
       gqlift::include_schema!("fields-projection-example.rs");
   }

   struct Person { address: Option<Address> }
   struct Address { city: String }
   struct Api;

   impl schema::Schema for Api {
       type Request = ();
       type Loaders = ();
       type ModelPerson = Loaded<Person>;
       type ModelAddress = Projected<Person, Address>;
   }
   impl schema::objects::Person for Api {
       schema::objects::person::fields!(
           address = |person| person.project_opt(|person| person.address.as_ref()),
       );
   }
   impl schema::objects::Address for Api {
       schema::objects::address::fields!(city);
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
