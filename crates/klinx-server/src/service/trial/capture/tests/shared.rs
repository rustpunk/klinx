//! What happens inside shared steps, which run from files of their own.
use super::*;

const PEOPLE: &str = "first_name,last_name\n Ann ,Lee\nBob, Ray \nCy,Ott\n";
const HEAD: &str = "pipeline: { name: t }\nnodes:\n  - type: source\n    name: people\n    config: { name: people, type: csv, path: ./people.csv, schema: [{ name: first_name, type: string }, { name: last_name, type: string }] }\n";
const FIELDS: &str =
    "{ schema: [{ name: first_name, type: string }, { name: last_name, type: string }] }";
const CLEAN: &str =
    include_str!("../../../../../../../examples/pipelines/compositions/clean_names.comp.yaml");

fn call(name: &str, file: &str, port: &str, from: &str) -> String {
    format!(
        "  - type: composition\n    name: {name}\n    input: {from}\n    use: ./{file}.comp.yaml\n    inputs: {{ {port}: {from} }}\n"
    )
}

fn sink(from: &str) -> String {
    let name = format!("out_{}", from.replace('.', "_"));
    format!(
        "  - type: sink\n    name: {name}\n    input: {from}\n    config: {{ name: {name}, type: csv, path: ./{name}.csv }}\n"
    )
}

fn transform(name: &str, from: &str, cxl: &str) -> String {
    format!(
        "  - type: transform\n    name: {name}\n    input: {from}\n    config: {{ cxl: '{cxl}' }}\n"
    )
}

/// Shared steps that take `rows` and give what `end` does.
fn steps(name: &str, end: &str, nodes: &str) -> String {
    format!(
        "_compose:\n  name: {name}\n  inputs: {{ rows: {FIELDS} }}\n  outputs: {{ done: {end} }}\n  config_schema: {{}}\nnodes:\n{nodes}"
    )
}

fn attempt(text: &str, files: &[(&str, &str)], data: &str) -> Result<Capture, Refusal> {
    let request = Request {
        text: text.into(),
        inputs: [("people".into(), vec![upload("people.csv", data)])].into(),
        schemas: (files.iter())
            .map(|(name, text)| (format!("{name}.comp.yaml"), (*text).into()))
            .collect(),
        channel: None,
    };
    let (report, records) = conduct(|pass| apart(MAX_RECORDS, pass, &request)).unwrap()?;
    Ok(Capture::new(report, &records).unwrap())
}

fn at<'a>(capture: &'a Capture, calls: &[&str]) -> &'a Capture {
    let calls: Vec<_> = calls.iter().map(|c| (*c).to_owned()).collect();
    capture.inside(&calls).unwrap()
}

/// Each step with its state, whether it could be counted, and what left it.
fn told(capture: &Capture) -> Vec<(String, String, bool, u64)> {
    let summary = capture.summary(&[]).unwrap();
    let stages = summary["stages"].as_array().unwrap();
    (stages.iter())
        .map(|s| {
            let text = |key: &str| s[key].as_str().unwrap().to_owned();
            let seen = s["seen"].as_bool().unwrap();
            (
                text("name"),
                text("state"),
                seen,
                s["out"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn line(name: &str, state: &str, seen: bool, out: u64) -> (String, String, bool, u64) {
    (name.into(), state.into(), seen, out)
}

#[test]
fn calls_of_the_same_steps_are_counted_apart_and_nested_ones_too() {
    let outer = steps(
        "outer",
        "nested",
        &(transform("keep", "rows", "filter first_name != \"Cy\"")
            + &call("nested", "clean", "names", "keep")),
    );
    let text = HEAD.to_owned()
        + &call("one", "outer", "rows", "people")
        + &call("two", "clean", "names", "people")
        + &sink("one")
        + &sink("two");
    let run = attempt(&text, &[("outer", &outer), ("clean", CLEAN)], PEOPLE).unwrap();
    assert_eq!(run.failure, None);
    let done = |name, out| line(name, "finished", true, out);
    assert_eq!(
        told(&run),
        [
            done("people", 3),
            done("one", 2),
            done("two", 3),
            done("out_one", 2),
            done("out_two", 3)
        ]
    );
    let one = at(&run, &["one"]);
    assert_eq!(
        told(one),
        [done("rows", 3), done("keep", 2), done("nested", 2)]
    );
    let nested = at(&run, &["one", "nested"]);
    assert_eq!(told(nested), [done("names", 2), done("normalize_names", 2)]);
    let two = at(&run, &["two"]);
    assert_eq!(told(two), [done("names", 3), done("normalize_names", 3)]);
    // The records are there with their values, and can be followed.
    let rows = nested.rows("normalize_names", &[], None, 0, 9).unwrap();
    assert_eq!(
        rows["rows"][1]["from"],
        json!({"of": "names", "kind": "source", "number": 2})
    );
    let name = rows["fields"]
        .as_array()
        .unwrap()
        .iter()
        .position(|f| f == "full_name");
    assert_eq!(rows["rows"][1]["cells"][name.unwrap()], json!("Bob Ray"));
    // The one left out is counted where that happened and for the call.
    let left = |run: &Capture, stage: &str| {
        let summary = run.summary(&[]).unwrap();
        let stage = (summary["stages"].as_array().unwrap().iter())
            .find(|s| s["name"] == stage)
            .unwrap()
            .clone();
        (stage["outcomes"].as_array().unwrap().iter())
            .find(|o| o["kind"] == "left_out")
            .map(|o| (o["reason"].clone(), o["total"].clone()))
    };
    assert_eq!(left(one, "keep"), Some((json!("filter"), json!(1))));
    assert_eq!(left(&run, "one"), Some((json!("unstated"), json!(1))));
    assert!(run.inside(&["one".into(), "keep".into()]).is_none());
}

#[test]
fn a_step_that_never_ran_is_not_one_that_ran_on_nothing() {
    let body = steps(
        "body",
        "last",
        &(transform("none", "rows", "filter false")
            + &transform("idle", "none", "emit x = 1")
            + &transform("last", "idle", "emit y = 1")),
    );
    let text = HEAD.to_owned() + &call("quiet", "body", "rows", "people") + &sink("quiet");
    let run = attempt(&text, &[("body", &body)], PEOPLE).unwrap();
    let quiet = at(&run, &["quiet"]);
    assert_eq!(told(quiet)[2], line("idle", "finished", true, 0));
    let text = HEAD.to_owned()
        + &call("bad", "worse", "rows", "people")
        + &transform("after", "bad", "emit z = 1")
        + &sink("after");
    let worse = steps(
        "worse",
        "last",
        &(transform("first", "rows", "emit x = 1")
            + &transform("breaks", "first", "emit n = first_name.to_int()")
            + &transform("last", "breaks", "emit y = 1")),
    );
    let run = attempt(&text, &[("worse", &worse)], PEOPLE).unwrap();
    assert!(run.failure.is_some());
    let state = |run: &Capture, name: &str| told(run).into_iter().find(|s| s.0 == name).unwrap().1;
    let bad = at(&run, &["bad"]);
    let states = ["rows", "first", "breaks", "last"].map(|name| state(bad, name));
    assert_eq!(states, ["finished", "finished", "failed", "never"]);
    assert_eq!(state(&run, "bad"), "failed");
    assert_eq!(state(&run, "after"), "never");
    assert_eq!(state(&run, "out_after"), "never");
}

#[test]
fn a_rejected_record_is_told_at_its_step_and_at_the_call() {
    let inner = steps(
        "inner",
        "parse",
        &transform("parse", "rows", "emit n = first_name.to_int()"),
    );
    let outer = steps("outer", "deep", &call("deep", "inner", "rows", "rows"));
    let text = HEAD.to_owned()
        + &call("one", "outer", "rows", "people")
        + &sink("one")
        + "error_handling: { strategy: continue }\n";
    let data = "first_name,last_name\n1,a\nx,b\n3,c\n";
    let run = attempt(&text, &[("outer", &outer), ("inner", &inner)], data).unwrap();
    let errors = |run: &Capture| {
        let errors = run.errors(None, 0, 9).unwrap();
        let row = &errors["rows"][0];
        (
            row["stage"].clone(),
            row["inside"].clone(),
            row["at"].clone(),
        )
    };
    let here = |stage: &str| json!({"stage": stage, "record": 1});
    assert_eq!(
        errors(&run),
        (json!("one"), json!(["deep", "parse"]), here("one"))
    );
    assert_eq!(
        errors(at(&run, &["one"])),
        (json!("deep"), json!(["parse"]), here("deep"))
    );
    let deep = at(&run, &["one", "deep"]);
    assert_eq!(errors(deep), (json!("parse"), json!([]), here("parse")));
    assert_eq!(told(deep)[1], line("parse", "finished", true, 2));
    assert_eq!(told(&run)[1], line("one", "finished", true, 2));
}

#[test]
fn groups_inside_a_call_are_counted_and_not_traced() {
    let body = steps(
        "body",
        "named",
        "  - type: aggregate\n    name: per\n    input: rows\n    config: { group_by: [last_name], cxl: 'emit n = count(*)' }\n  - type: transform\n    name: named\n    input: per\n    config: { cxl: 'emit m = n' }\n",
    );
    let text = HEAD.to_owned() + &call("one", "body", "rows", "people") + &sink("one");
    let data = "first_name,last_name\na,X\nb,X\nc,Y\n";
    let run = attempt(&text, &[("body", &body)], data).unwrap();
    let done = |name, out| line(name, "finished", true, out);
    assert_eq!(
        told(&run),
        [done("people", 3), done("one", 2), done("out_one", 2)]
    );
    let one = at(&run, &["one"]);
    assert_eq!(
        told(one),
        [done("rows", 3), done("per", 2), done("named", 2)]
    );
    let summary = run.summary(&[]).unwrap();
    assert_eq!(summary["stages"][1]["traced"], json!(false));
}

#[test]
fn a_look_up_and_a_split_inside_a_call_are_counted() {
    let body = "_compose:\n  name: body\n  inputs: { rows: FIELDS, names: FIELDS }\n  outputs: { done: joined }\n  config_schema: {}\nnodes:\n  - type: route\n    name: split\n    input: rows\n    config: { conditions: { some: 'first_name != \"Cy\"' }, default: rest }\n  - type: transform\n    name: spare\n    input: split.rest\n    config: { cxl: 'emit x = 1' }\n  - type: combine\n    name: joined\n    input: { a: split.some, b: names }\n    config: { where: 'a.last_name == b.last_name', match: first, on_miss: skip, propagate_ck: driver, cxl: 'emit last_name = a.last_name' }\n"
        .replace("FIELDS", FIELDS);
    let text = HEAD.to_owned()
        + &transform("known", "people", "filter first_name == \"Bob\"")
        + "  - type: composition\n    name: one\n    input: people\n    use: ./body.comp.yaml\n    inputs: { rows: people, names: known }\n"
        + &sink("one");
    let run = attempt(&text, &[("body", &body)], PEOPLE).unwrap();
    assert_eq!(run.failure, None);
    let one = at(&run, &["one"]);
    let done = |name, out| line(name, "finished", true, out);
    assert_eq!(
        told(one),
        [
            done("rows", 3),
            done("names", 1),
            done("split", 3),
            done("spare", 1),
            done("joined", 1)
        ]
    );
    let summary = one.summary(&[]).unwrap();
    let split = &summary["stages"][2]["outcomes"];
    assert_eq!(
        (&split[0]["total"], &split[1]["total"]),
        (&json!(2), &json!(1))
    );
    // Records that are only looked up are not left out of anything.
    let summary = run.summary(&[]).unwrap();
    assert_eq!(summary["stages"][2]["received"], json!(3));
    assert_eq!(summary["stages"][2]["inputs"][1]["lookup"], json!(true));
}

#[test]
fn a_second_output_is_not_presented_as_counted() {
    let body = "_compose:\n  name: two\n  inputs: { rows: FIELDS }\n  outputs: { all: end, extra: shape }\n  config_schema: {}\nnodes:\n"
        .replace("FIELDS", FIELDS)
        + &transform("shape", "rows", "emit a = 1")
        + &transform("end", "shape", "emit a = 2");
    let text = HEAD.to_owned()
        + &call("one", "two", "rows", "people")
        + &transform("right", "one.all", "emit b = a")
        + &transform("wrong", "one.extra", "emit b = a")
        + &sink("right")
        + &sink("wrong");
    let run = attempt(&text, &[("two", &body)], PEOPLE).unwrap();
    assert_eq!(run.failure, None);
    let all = told(&run);
    assert_eq!(all[2], line("right", "finished", true, 3));
    assert!(!all[1].2 && !all[3].2, "{all:?}");
    let summary = run.summary(&[]).unwrap();
    assert_eq!(summary["stages"][1]["mixed"], json!(true));
    assert_eq!(summary["stages"][2]["mixed"], json!(false));
    // What the steps in there did is right.
    let done = |name, out| line(name, "finished", true, out);
    assert_eq!(
        told(at(&run, &["one"])),
        [done("rows", 3), done("shape", 3), done("end", 3)]
    );
}

#[test]
fn files_that_cannot_be_used_say_which_and_why() {
    use klinx_core::snapshot::SharedProblem;
    let text = HEAD.to_owned() + &call("one", "clean", "names", "people") + &sink("one");
    let problem = |files: &[(&str, &str)]| match attempt(&text, files, PEOPLE) {
        Err(Refusal::Shared(problem)) => problem,
        other => panic!("{:?}", other.err()),
    };
    let path = || "clean.comp.yaml".to_owned();
    assert_eq!(problem(&[]), SharedProblem::Missing(path()));
    assert!(matches!(
        problem(&[("clean", "nodes: 1")]),
        SharedProblem::Unreadable { .. }
    ));
    let opens = steps("clean", "s", &HEAD[HEAD.find("  - type").unwrap()..]);
    assert_eq!(
        problem(&[("clean", &opens)]),
        SharedProblem::Unfit(Some(path()))
    );
    // The engine tells what is wrong with an expression.
    let typo = steps("clean", "s", &transform("s", "names", "emit x = ("));
    assert!(matches!(
        attempt(&text, &[("clean", &typo)], PEOPLE),
        Err(Refusal::Invalid(_))
    ));
    // Others that the draft does not name do no harm.
    attempt(&text, &[("clean", CLEAN), ("other", "nodes: 1")], PEOPLE).unwrap();
}

#[test]
fn a_time_inside_shared_steps_is_found() {
    let body = steps(
        "body",
        "stamp",
        &transform("stamp", "rows", "emit seen_at = now"),
    );
    let text = HEAD.to_owned() + &call("one", "body", "rows", "people") + &sink("one");
    let run = attempt(&text, &[("body", &body)], PEOPLE).unwrap();
    let one = run.levels.iter().find(|l| l.stage.name == "one").unwrap();
    assert_eq!(one.stage.timed, ["seen_at"]);
    assert_eq!(one.stage.stamps, ["seen_at"]);
    // So a second test of the same draft has no effects to show.
    let again = attempt(&text, &[("body", &body)], PEOPLE).unwrap();
    let effects = run.compare(&again);
    let all = effects.as_array().unwrap();
    assert!(all.iter().all(|e| e["change"] == "time"), "{effects}");
}

/// What a step of a failed run had rejected is known once the step was done.
#[test]
fn a_step_that_was_done_before_the_run_failed_tells_what_it_left_out() {
    let body = steps(
        "body",
        "few",
        &transform("few", "rows", "filter first_name == \"Cy\""),
    );
    let text = HEAD.to_owned()
        + &call("one", "body", "rows", "people")
        + &transform("breaks", "one", "emit n = first_name.to_int()")
        + &sink("breaks");
    let run = attempt(&text, &[("body", &body)], PEOPLE).unwrap();
    assert!(run.failure.is_some());
    let one = at(&run, &["one"]).summary(&[]).unwrap();
    let ways: Vec<_> = (one["stages"][1]["outcomes"].as_array().unwrap().iter())
        .map(|o| (o["kind"].as_str().unwrap(), o["total"].as_u64().unwrap()))
        .collect();
    assert_eq!(ways, [("passed", 1), ("left_out", 2)]);
}
