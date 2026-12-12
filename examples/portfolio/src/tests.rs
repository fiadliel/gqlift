//! Exercise the generated operations with fresh request state.

use std::sync::Mutex;

use futures::executor::block_on;
use serde_json::{Value, json};

use crate::{
    Api,
    schema::operations::{portfolio, rename_project, staff, team_by_id},
};

#[derive(Default)]
pub(super) struct Batches {
    pub people: Mutex<Vec<Vec<String>>>,
    pub teams: Mutex<Vec<Vec<String>>>,
}

fn assert_batch(batches: &Mutex<Vec<Vec<String>>>, expected: [&str; 2]) {
    let batches = batches.lock().unwrap();
    assert_eq!(batches.len(), 1);
    let mut keys = batches[0].clone();
    keys.sort();
    assert_eq!(keys, expected);
}

#[test]
fn portfolio_batches_each_relationship_once_per_request() {
    block_on(async {
        let api = Api::demo();
        for viewer in ["ada", "grace"] {
            let context = api.context(viewer);
            let response = portfolio::run(&api, &context, &json!({})).await.unwrap();
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            let projects = &body["data"]["projects"];
            assert_eq!(projects[0]["lead"]["team"]["name"], "Research");
            assert_eq!(projects[1]["lead"]["team"]["name"], "Systems");
            assert_eq!(projects[2]["lead"]["id"], "ada");
            assert_batch(&context.request.batches.people, ["ada", "grace"]);
            assert_batch(&context.request.batches.teams, ["research", "systems"]);
        }
    });
}

#[test]
fn only_the_lead_can_rename_a_project() {
    block_on(async {
        let api = Api::demo();
        for (viewer, id, title, code) in [
            ("grace", "compiler", "Other", "FORBIDDEN"),
            ("ada", "compiler", "  ", "BAD_USER_INPUT"),
            ("ada", "missing", "Other", "NOT_FOUND"),
        ] {
            let variables = json!({"id": id, "title": title});
            let response = rename_project::run(&api, &api.context(viewer), &variables)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["errors"][0]["extensions"]["code"], code);
            assert_eq!(body["errors"][0]["path"], json!(["renameProject"]));
            assert_eq!(api.projects.list()[0].title, "Compiler");
        }

        let variables = json!({"id": "compiler", "title": "  Incremental compiler "});
        let response = rename_project::run(&api, &api.context("ada"), &variables)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            body["data"]["renameProject"]["title"],
            "Incremental compiler"
        );
        let response = portfolio::run(&api, &api.context("grace"), &json!({}))
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["data"]["projects"][0]["title"], "Incremental compiler");
    });
}

#[test]
fn directory_preserves_requested_order_and_duplicates() {
    block_on(async {
        let api = Api::demo();
        let variables = json!({"ids": ["lin", "ada", "lin"]});
        let response = staff::run(&api, &api.context("lin"), &variables)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        let people = &body["data"]["people"];
        assert_eq!(people[0]["id"], "lin");
        assert_eq!(people[1]["id"], "ada");
        assert_eq!(people[2], people[0]);

        let response = team_by_id::run(&api, &api.context("lin"), &json!({"id":"research"}))
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["data"]["team"]["name"], "Research");
    });
}
