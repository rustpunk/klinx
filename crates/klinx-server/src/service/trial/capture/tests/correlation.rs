//! Records that are written together or not at all.
use super::*;

/// Two sources with a key each, two outputs and a total for the first one.
const WEEK: &str = include_str!("correlation/week.yaml");
const TIME: &str = "employee_id,site,code,hours\n\
    7,North,REG,8\n\
    8,North,REG,8\n\
    7,South,OT,2\n\
    7,North,REG,late\n\
    9,South,REG,7\n\
    8,South,OT,1\n\
    ,North,REG,5\n\
    ,North,REG,none\n";
const CLAIMS: &str = "employee_id,payroll_id,cost\n7,7,10\n7,7,20\n8,8,oops\n9,9,5\n8,8,6\n";

fn week() -> Capture {
    let capture = run(WEEK, &[("time", TIME), ("claims", CLAIMS)]);
    assert!(capture.withheld().is_none());
    capture
}

fn wanted(value: Value) -> Wanted {
    serde_json::from_value(value).unwrap()
}

fn list(capture: &Capture, extra: Value) -> Vec<(String, Value, u64, u64)> {
    let mut ask = json!({"offset": 0, "limit": 50});
    (ask.as_object_mut().unwrap()).extend(extra.as_object().unwrap().clone());
    let found = capture.correlated(&wanted(ask)).unwrap();
    (found["rows"].as_array().unwrap().iter())
        .map(|g| {
            let number = |key: &str| g[key].as_u64().unwrap();
            let source = g["source"].as_str().unwrap().to_owned();
            (
                source,
                g["values"].clone(),
                number("failed"),
                number("held"),
            )
        })
        .collect()
}

fn group(source: &str, value: &str, failed: u64, held: u64) -> (String, Value, u64, u64) {
    (source.into(), json!([value]), failed, held)
}

/// How many records of each outcome are held back somewhere.
fn held(summary: &Value, stage: &str) -> Vec<(String, u64)> {
    let stages = summary["stages"].as_array().unwrap();
    let stage = stages.iter().find(|s| s["name"] == stage).unwrap();
    (stage["outcomes"].as_array().unwrap().iter())
        .filter_map(|o| Some((o["key"].as_str()?.to_owned(), o["held"].as_u64()?)))
        .collect()
}

#[test]
fn held_back_records_are_counted_at_every_stage() {
    let capture = week();
    let all = capture.summary(&[]).unwrap();
    is(&all, "time", &[("read", 8)]);
    is(
        &all,
        "paid",
        &[("passed", 6), ("stopped:type_coercion_failure:paid", 2)],
    );
    is(&all, "regular", &[("written", 3), ("held", 1)]);
    is(&all, "overtime", &[("written", 1), ("held", 1)]);
    is(&all, "refunds", &[("written", 3), ("held", 1)]);
    assert_eq!(held(&all, "time"), [("read".into(), 2)]);
    assert_eq!(held(&all, "paid"), [("passed".into(), 2)]);
    assert_eq!(
        held(&all, "kinds"),
        [("to:overtime".into(), 1), ("to:regular".into(), 1)]
    );
    // Sites are no part of the key, so their totals are written and count them.
    is(&all, "totals", &[("written", 2)]);
    assert_eq!(held(&all, "sites"), []);
    let stages = all["stages"].as_array().unwrap();
    let sites = stages.iter().find(|s| s["name"] == "sites").unwrap();
    assert_eq!(sites["counts_held"], 2);
    let ends = &all["ends"];
    assert_eq!(
        (&ends["records"], &ends["through"]),
        (&json!(13), &json!(7))
    );
    assert_eq!((&ends["held"], &ends["lost"]), (&json!(3), &json!(0)));
    let mut ways: Vec<_> = all["journeys"]["list"].as_array().unwrap().iter().collect();
    ways.retain(|j| {
        j["way"]
            .as_array()
            .unwrap()
            .iter()
            .any(|step| step[1] == "held")
    });
    assert_eq!(
        ways.iter()
            .map(|j| j["count"].as_u64().unwrap())
            .sum::<u64>(),
        3
    );
    assert!(ways.iter().all(|j| j["trouble"] == true));
}

#[test]
fn equal_values_in_two_sources_are_two_groups() {
    let capture = week();
    let about = &capture.summary(&[]).unwrap()["correlation"];
    let numbers = |at: usize| {
        let source = &about["sources"][at];
        ["groups", "alone", "lost", "failed", "held", "largest"]
            .map(|k| source[k].as_u64().unwrap())
    };
    // Every record without an employee is alone.
    assert_eq!(numbers(0), [5, 2, 2, 2, 2, 3]);
    assert_eq!(numbers(1), [3, 0, 1, 1, 1, 2]);
    assert_eq!(about["causes"][0]["stage"], "paid");
    assert_eq!(
        about["causes"][0]["values"][0],
        json!({"value": "late", "groups": 1, "held": 2})
    );
    assert_eq!(
        list(&capture, json!({"lost": true})),
        [
            group("time", "7", 1, 2),
            group("claims", "8", 1, 1),
            group("time", "", 1, 0)
        ]
    );
    assert_eq!(
        list(&capture, json!({"find": "8"})),
        [group("claims", "8", 1, 1), group("time", "8", 0, 0)]
    );
    assert_eq!(
        list(&capture, json!({"source": "claims", "lost": true})).len(),
        1
    );
    // At a step only the groups with a record there.
    let here = capture.correlated(&wanted(
        json!({"stage": "overtime", "offset": 0, "limit": 9}),
    ));
    let here = &here.unwrap()["rows"];
    let told = |i: usize| (here[i]["values"][0].clone(), here[i]["here"].clone());
    assert_eq!(
        [told(0), told(1)],
        [(json!("7"), json!(1)), (json!("8"), json!(1))]
    );
    let first = capture.correlated(&wanted(json!({"find": "8", "offset": 0, "limit": 1})));
    let first = &first.unwrap()["rows"][0];
    assert_eq!(first["also_in"], json!(["time"]));
    assert_eq!(
        (&first["cause"]["stage"], &first["cause"]["value"]),
        (&json!("checked"), &json!("oops"))
    );
}

#[test]
fn the_groups_lost_for_one_reason_can_be_chosen() {
    let capture = week();
    let all = capture.correlated(&wanted(json!({"lost": true, "offset": 0, "limit": 9})));
    let all = all.unwrap();
    let lost = &all["rows"][0];
    let only = [clause(
        json!({"stage": lost["source"], "lost": lost["cause"]["kind"]}),
    )];
    let shown = capture.summary(&only).unwrap();
    let stages = shown["stages"].as_array().unwrap();
    let read = stages.iter().find(|s| s["name"] == lost["source"]).unwrap();
    let known = shown["correlation"]["causes"].as_array().unwrap();
    let cause = known.iter().find(|c| c["id"] == lost["cause"]["kind"]);
    let cause = cause.unwrap();
    assert_eq!(
        read["outcomes"][0]["shown"].as_u64().unwrap(),
        cause["failed"].as_u64().unwrap() + cause["held"].as_u64().unwrap()
    );
}

#[test]
fn one_group_can_be_followed() {
    let capture = week();
    let only = [clause(json!({"stage": "time", "group": ["7"]}))];
    let all = capture.summary(&only).unwrap();
    let shown = |stage: &str| -> Vec<u64> {
        let stages = all["stages"].as_array().unwrap();
        let stage = stages.iter().find(|s| s["name"] == stage).unwrap();
        (stage["outcomes"].as_array().unwrap().iter())
            .map(|o| o["shown"].as_u64().unwrap())
            .collect()
    };
    assert_eq!((shown("time"), shown("paid")), (vec![3], vec![2, 1]));
    // The group with this value in the other source is another one.
    assert_eq!((shown("regular"), shown("claims")), (vec![0, 1], vec![0]));
    let rows = capture.rows("time", &only, None, 0, 9).unwrap();
    let rows = rows["rows"].as_array().unwrap();
    assert_eq!(rows[0]["group"]["values"], json!(["7"]));
    let told: Vec<_> = rows
        .iter()
        .map(|r| (r["held"] == true, &r["failed"]["value"]))
        .collect();
    assert_eq!(
        told,
        [
            (true, &Value::Null),
            (true, &Value::Null),
            (false, &json!("late"))
        ]
    );
    // Those of a source without such a group fit nothing.
    let none = [clause(json!({"stage": "claims", "group": ["9000"]}))];
    assert_eq!(
        capture.rows("claims", &none, None, 0, 9).unwrap()["total"],
        0
    );
}

#[test]
fn an_error_of_a_held_back_record_leads_to_it() {
    let capture = week();
    let all = capture.errors(None, 0, 50).unwrap();
    let rows = all["rows"].as_array().unwrap();
    let along: Vec<_> = rows
        .iter()
        .filter(|r| r["reason"] == "correlated")
        .collect();
    assert_eq!(along.len(), 3);
    for error in along {
        let place = &error["at"];
        let (stage, id) = (
            place["stage"].as_str().unwrap(),
            place["record"].as_u64().unwrap(),
        );
        let record = capture.record(stage, id as u32).unwrap();
        assert_eq!(record["after"]["from"]["number"], error["row"]);
        assert_eq!(record["after"]["held"], true);
    }
}

#[test]
fn a_key_can_be_tried_before_it_is_set() {
    let by = |fields: &[&[&str]]| -> Vec<Vec<String>> {
        let own = |list: &&[&str]| list.iter().map(|f| (*f).to_owned()).collect();
        fields.iter().map(own).collect()
    };
    let tried = by(&[
        &["employee_id"],
        &["site"],
        &["employee_id", "code"],
        &["none"],
        &[],
    ]);
    let with = week().keyed("time", &tried).unwrap();
    let key = "      correlation_key: employee_id\n";
    let loose = run(
        &WEEK.replace(key, ""),
        &[("time", TIME), ("claims", CLAIMS)],
    );
    let without = loose.keyed("time", &tried).unwrap();
    assert_eq!(with, without);
    assert_eq!(
        with[0],
        json!({"groups": 5, "alone": 2, "failed": 2, "lost": 1, "held": 2})
    );
    assert_eq!(with[1]["held"], 3);
    assert_eq!(
        (&with[2]["groups"], &with[2]["held"]),
        (&json!(6), &json!(2))
    );
    assert_eq!((&with[3], &with[4]), (&Value::Null, &Value::Null));
    // It is what a run with that key then does.
    let real = WEEK.replace(key, "      correlation_key: [employee_id, code]\n");
    let real = run(&real, &[("time", TIME), ("claims", CLAIMS)])
        .summary(&[])
        .unwrap();
    let real = &real["correlation"]["sources"][0];
    assert_eq!((&real["groups"], &real["held"]), (&json!(6), &json!(2)));
}

#[test]
fn a_run_without_failures_loses_no_group() {
    let time = TIME.replace("late", "3").replace("none", "3");
    let all = run(
        WEEK,
        &[("time", &time), ("claims", &CLAIMS.replace("oops", "3"))],
    );
    let all = all.summary(&[]).unwrap();
    is(&all, "regular", &[("written", 6)]);
    assert_eq!(all["ends"]["clean"], true);
    assert_eq!(all["correlation"]["sources"][0]["lost"], 0);
    assert_eq!(all["correlation"]["causes"], json!([]));
}

/// The engine cannot run a step behind the total of a whole group yet, and the
/// attached outputs are such steps. Nothing is then said about single stages.
#[test]
fn a_total_of_a_group_hides_how_far_its_records_came() {
    let text = WEEK.replace("group_by: [site]", "group_by: [employee_id]");
    let text = text.replace("emit site = site", "emit employee_id = employee_id");
    let capture = attempt(&text, &[("time", TIME), ("claims", CLAIMS)]).unwrap();
    assert_eq!(capture.withheld().unwrap()["failure"], Value::Null);
}

/// Clinker goes by the value that a composition was given, if that is another
/// one than the source read.
#[test]
fn the_group_is_the_one_that_clinker_goes_by() {
    let steps = "_compose:\n  name: money\n  inputs:\n    rows: { schema: [{ name: employee_id, type: string }, { name: hours, type: string }] }\n  outputs:\n    out: paid\nnodes:\n  - type: transform\n    name: paid\n    input: rows\n    config: { cxl: 'emit paid = hours.to_float()' }\n";
    let text = "pipeline: { name: t }\nerror_handling: { strategy: continue, dlq: { path: ./e.csv } }\nnodes:\n  - type: source\n    name: time\n    config: { name: time, type: csv, path: ./t.csv, correlation_key: employee_id, schema: [{ name: employee_id, type: string }, { name: site, type: string }, { name: hours, type: string }] }\n  - type: transform\n    name: moved\n    input: time\n    config: { cxl: 'emit employee_id = site' }\n  - type: composition\n    name: money\n    input: moved\n    use: ./money.comp.yaml\n    inputs: { rows: moved }\n  - type: sink\n    name: out\n    input: money\n    config: { name: out, type: csv, path: ./o.csv }\n";
    let data = "employee_id,site,hours\n1,N,2\n1,S,bad\n2,N,3\n2,S,4\n3,N,1\n";
    let request = Request {
        text: text.into(),
        inputs: [("time".into(), vec![upload("t.csv", data)])].into(),
        schemas: [("money.comp.yaml".into(), steps.into())]
            .into_iter()
            .collect(),
        channel: None,
    };
    let (report, records) = conduct(|pass| apart(MAX_RECORDS, pass, &request))
        .unwrap()
        .unwrap();
    // The record of site S goes, and the other one of employee 1 stays.
    let held: Vec<_> = (report.stops.iter().filter(|s| !s.own))
        .map(|s| s.row)
        .collect();
    let capture = Capture::new(report, &records).unwrap();
    is(
        &capture.summary(&[]).unwrap(),
        "out",
        &[("written", 3), ("held", 1)],
    );
    let expected = match held[..] {
        [4] => group("time", "S", 1, 1),
        [1] => group("time", "1", 1, 1),
        _ => panic!("{held:?}"),
    };
    assert_eq!(list(&capture, json!({"lost": true})), [expected]);
}

/// Every record of a file is rejected with one that failed, which no
/// correlation group explains.
#[test]
fn records_rejected_with_their_file_are_not_taken_for_a_group() {
    let text = WEEK.replace("      correlation_key: employee_id\n", "");
    let text = text.replace("correlation_key: payroll_id", "dlq_granularity: document");
    let capture = attempt(&text, &[("time", TIME), ("claims", CLAIMS)]).unwrap();
    assert!(capture.withheld().is_some());
}

#[test]
fn a_group_that_fails_twice_counts_each_failure_by_its_own_reason() {
    let text = WEEK.replacen(
        "emit paid = hours.to_float()\n",
        "emit paid = hours.to_float()\n        emit desk = site.to_float()\n",
        1,
    );
    let time = "employee_id,site,code,hours\n7,1,REG,8\n7,1,REG,late\n7,x,REG,8\n8,1,REG,8\n";
    let claims = "employee_id,payroll_id,cost\n9,9,5\n";
    let capture = run(&text, &[("time", time), ("claims", claims)]);
    let shown = capture.summary(&[]).unwrap();
    let causes = shown["correlation"]["causes"].as_array().unwrap();
    let told: Vec<_> = (causes.iter())
        .map(|c| json!([c["field"], c["groups"], c["failed"], c["held"]]))
        .collect();
    // The first failure lost the group, so the record held back is its cost.
    assert_eq!(told, [json!(["paid", 1, 1, 1]), json!(["desk", 0, 1, 0])]);
    for cause in causes {
        let only = [clause(json!({"stage": "time", "lost": cause["id"]}))];
        let chosen = capture.summary(&only).unwrap();
        let stages = chosen["stages"].as_array().unwrap();
        let read = stages.iter().find(|s| s["name"] == "time").unwrap();
        let lost = cause["failed"].as_u64().unwrap() + cause["held"].as_u64().unwrap();
        assert_eq!(read["outcomes"][0]["shown"], lost);
    }
}
