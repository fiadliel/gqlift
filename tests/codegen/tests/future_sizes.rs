//! Keeps generated operation futures within the registered-operation size budget.

mod support;

use std::mem::size_of_val;

use support::{Api, schema};

#[test]
fn generated_futures_do_not_retain_redundant_field_trees() {
    measure(Mode::Query);
}

#[test]
fn mutation_futures_retain_results_without_retaining_all_root_futures() {
    measure(Mode::Mutation);
}

#[test]
fn one_condition_does_not_cause_unbounded_future_growth() {
    measure(Mode::Conditional);
}

#[derive(Clone, Copy)]
enum Mode {
    Query,
    Mutation,
    Conditional,
}

fn measure(mode: Mode) {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let mut measurements = Vec::new();
    macro_rules! check {
        ($count:literal, $operation:ident $(, $inputs:expr)?) => {
            for yield_once in [false, true] {
                let api = Api { yield_once };
                let mut storage = schema::operations::$operation::Storage::default();
                let future = schema::operations::$operation::execute(
                    &api,
                    &execution_context,
                    $($inputs,)?
                    &mut storage,
                );
                let future_bytes = size_of_val(&future);
                let response = futures::executor::block_on(future);
                let completed_bytes = size_of_val(&response);
                println!(
                    "{}: future={future_bytes}, completed={completed_bytes}",
                    stringify!($operation)
                );
                measurements.push(($count, yield_once, future_bytes, completed_bytes));
                assert!(response.errors().is_empty());
                let mut output = Vec::new();
                response.encode_into(&mut output).unwrap();
                let expected = (0..$count)
                    .map(|index| format!("\"field{index}\":\"value\""))
                    .collect::<Vec<_>>()
                    .join(",");
                assert_eq!(output, format!("{{\"data\":{{{expected}}}}}").as_bytes());
            }
        };
    }
    macro_rules! conditional {
        ($count:literal, $operation:ident) => {{
            use schema::operations::$operation;
            let json = serde_json::json!({"flag": true});
            for inputs in [
                $operation::bind($operation::Variables::builder().flag(true).build()).unwrap(),
                $operation::decode(&json).unwrap(),
            ] {
                check!($count, $operation, &inputs);
            }
        }};
    }
    match mode {
        Mode::Mutation => {
            check!(1, mutation_fields1);
            check!(50, mutation_fields50);
            check!(100, mutation_fields100);
        }
        Mode::Query => {
            check!(1, fields1);
            check!(50, fields50);
            check!(100, fields100);
        }
        Mode::Conditional => {
            conditional!(1, conditional_fields1);
            conditional!(50, conditional_fields50);
            conditional!(100, conditional_fields100);
        }
    }
    for &(count, yield_once, future_bytes, completed_bytes) in &measurements {
        let &(_, _, baseline_future, baseline_completed) = measurements
            .iter()
            .find(|&&(fields, pending, _, _)| fields == 1 && pending == yield_once)
            .unwrap();
        // Compare growth above the one-field baseline to isolate per-field
        // state amplification from fixed driver state. Keep the absolute cap.
        let completed_growth = completed_bytes - baseline_completed;
        // Serial roots retain their results and drop bookkeeping, with only one
        // active resolver. Allow 25% growth above result storage for that state.
        let growth_budget = match mode {
            Mode::Mutation => 5 * completed_growth / 4,
            Mode::Query => 2 * completed_growth,
            // Conditional columns retain an additional async wrapper per field.
            // Their measured growth is four times result storage, plus alignment;
            // reserve 128 bytes for fixed layout differences above the baseline.
            Mode::Conditional => 4 * completed_growth + 128,
        };
        assert!(
            future_bytes - baseline_future <= growth_budget,
            "{count} fields: future={future_bytes}, completed={completed_bytes}, baseline={baseline_future}/{baseline_completed}",
        );
        // Operation directives are disabled in this fixture. Preserve the
        // original budgets so default builds cannot acquire per-field overhead.
        let budget = match mode {
            Mode::Conditional => 14_336,
            Mode::Query => 7_168,
            Mode::Mutation if cfg!(debug_assertions) => 6_144,
            Mode::Mutation => 5_120,
        };
        assert!(
            future_bytes < budget,
            "{count} fields: future={future_bytes}, budget={budget}",
        );
    }
}
