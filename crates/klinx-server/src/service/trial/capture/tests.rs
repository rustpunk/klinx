use super::*;
use crate::compile::trial::{Refusal, Request, evaluate};

fn attempt(text: &str, inputs: &[(&str, &str)]) -> Result<Capture, Refusal> {
    let mut bytes = vec![];
    let request = Request {
        text: text.into(),
        inputs: inputs
            .iter()
            .map(|(name, data)| ((*name).into(), (*data).into()))
            .collect(),
    };
    evaluate(&request, &std::env::temp_dir(), &mut bytes).unwrap();
    let end = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(bytes.len());
    let report: Result<Report, Refusal> = serde_json::from_slice(&bytes[..end]).unwrap();
    Ok(Capture::new(report?, bytes.get(end + 1..).unwrap_or_default()).unwrap())
}

fn run(text: &str, inputs: &[(&str, &str)]) -> Capture {
    let capture = attempt(text, inputs).unwrap();
    assert_eq!(capture.failure, None);
    capture
}

fn source(name: &str, fields: &[(&str, &str)]) -> String {
    let schema: String = fields
        .iter()
        .map(|(n, t)| format!("        - {{ name: {n}, type: {t} }}\n"))
        .collect();
    format!(
        "  - type: source\n    name: {name}\n    config:\n      name: {name}\n      type: csv\n      path: ./{name}.csv\n      options: {{ has_header: true }}\n      schema:\n{schema}"
    )
}

fn sink(name: &str, input: &str) -> String {
    format!(
        "  - type: sink\n    name: {name}\n    input: {input}\n    config: {{ name: {name}, type: csv, path: ./{name}.csv }}\n"
    )
}

fn pipeline(nodes: &str) -> String {
    format!("pipeline: {{ name: t }}\nerror_handling: {{ strategy: continue }}\nnodes:\n{nodes}")
}

fn counts(value: &Value, stage: &str) -> Vec<(String, u64)> {
    let stages = value["stages"].as_array().unwrap();
    let stage = stages.iter().find(|s| s["name"] == stage).unwrap();
    stage["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            (
                o["key"].as_str().unwrap().into(),
                o["shown"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn is(value: &Value, stage: &str, expected: &[(&str, u64)]) {
    let expected: Vec<_> = expected.iter().map(|(k, n)| ((*k).into(), *n)).collect();
    assert_eq!(counts(value, stage), expected, "{stage}");
}

fn clause(value: Value) -> Clause {
    serde_json::from_value(value).unwrap()
}

/// Sensor readings: a filter, a route and totals.
fn readings(limit: u32) -> Capture {
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        source(
            "readings",
            &[("device", "string"), ("celsius", "float"), ("ok", "string")]
        ),
        "  - type: transform\n    name: usable\n    input: readings\n    config:\n      cxl: |\n        filter ok == \"y\"\n        emit fahrenheit = celsius * 1.8 + 32\n",
        format_args!(
            "  - type: route\n    name: by_heat\n    input: usable\n    config:\n      mode: exclusive\n      conditions: {{ hot: 'celsius >= {limit}' }}\n      default: normal\n"
        ),
        "  - type: aggregate\n    name: per_device\n    input: usable\n    config:\n      group_by: [device]\n      cxl: |\n        emit readings = count(*)\n",
        [
            sink("alarms", "by_heat.hot"),
            sink("log", "by_heat.normal"),
            sink("totals", "per_device"),
        ]
        .concat(),
    ));
    run(
        &text,
        &[(
            "readings",
            "device,celsius,ok\na,20,y\nb,90.5,y\na,25,n\na,95,y\nc,1,n\n",
        )],
    )
}

#[test]
fn every_record_is_accounted_for_at_each_stage() {
    let capture = readings(80);
    let all = capture.summary(&[]).unwrap();
    is(&all, "readings", &[("read", 5)]);
    is(&all, "usable", &[("passed", 3), ("left_out", 2)]);
    is(&all, "by_heat", &[("to:hot", 2), ("to:normal", 1)]);
    is(&all, "per_device", &[("groups", 2)]);
    is(&all, "alarms", &[("written", 2)]);
    is(&all, "totals", &[("written", 2)]);
    let usable = &all["stages"][1];
    assert_eq!(usable["outcomes"][1]["reason"], "filter");
    assert_eq!(
        usable["fields"][3],
        json!({"name": "fahrenheit", "new": true})
    );
    assert_eq!(usable["fields"][0], json!({"name": "device", "new": false}));
    // Arrival order is kept, so a dropped record sits where it was read.
    let rows = capture.rows("usable", &[], None, 0, 10).unwrap();
    let outcomes: Vec<_> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["passed", "passed", "left_out", "passed", "left_out"]
    );
    assert_eq!(rows["rows"][2]["cells"][3], json!({"missing": true}));
}

#[test]
fn a_filter_applies_before_and_after_the_stage_it_names() {
    let capture = readings(80);
    let hot = capture
        .summary(&[clause(json!({"stage": "alarms", "outcome": "written"}))])
        .unwrap();
    is(&hot, "readings", &[("read", 2)]);
    is(&hot, "usable", &[("passed", 2), ("left_out", 0)]);
    is(&hot, "by_heat", &[("to:hot", 2), ("to:normal", 0)]);

    let left = capture
        .summary(&[clause(json!({"stage": "usable", "outcome": "left_out"}))])
        .unwrap();
    is(&left, "readings", &[("read", 2)]);
    is(&left, "by_heat", &[("to:hot", 0), ("to:normal", 0)]);
    is(&left, "per_device", &[("groups", 0)]);

    let group = [clause(json!({"stage": "per_device", "field":
        {"name": "device", "op": "is", "value": "A"}}))];
    let members = capture.summary(&group).unwrap();
    is(&members, "readings", &[("read", 2)]);
    is(&members, "per_device", &[("groups", 1)]);

    let both = [
        group[0].clone(),
        clause(json!({"stage": "usable", "field":
            {"name": "celsius", "op": "above", "value": "50"}})),
    ];
    is(
        &capture.summary(&both).unwrap(),
        "usable",
        &[("passed", 1), ("left_out", 0)],
    );
    let one = clause(json!({"stage": "readings", "record": 1}));
    is(
        &capture.summary(&[one]).unwrap(),
        "alarms",
        &[("written", 1)],
    );
}

#[test]
fn questions_about_unknown_names_are_refused() {
    let capture = readings(80);
    for bad in [
        json!({"stage": "nowhere", "record": 0}),
        json!({"stage": "readings", "record": 99}),
        json!({"stage": "readings", "outcome": "written"}),
        json!({"stage": "readings", "field": {"name": "celsius", "op": "above", "value": "warm"}}),
    ] {
        assert!(capture.summary(&[clause(bad)]).is_none());
    }
    assert!(capture.rows("nowhere", &[], None, 0, 1).is_none());
    assert!(capture.groups("readings", Some("nothing"), &[]).is_none());
    assert!(capture.record("readings", 99).is_none());
}

#[test]
fn rows_sort_by_value_and_page() {
    let capture = readings(80);
    let sort = |descending| Sort {
        field: "celsius".into(),
        descending,
    };
    let first = |s: Sort, offset| {
        let page = capture.rows("readings", &[], Some(&s), offset, 1).unwrap();
        assert_eq!(page["total"], 5);
        page["rows"][0]["cells"][1]["n"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap()
    };
    assert_eq!(first(sort(false), 0), 1.);
    assert_eq!(first(sort(false), 1), 20.);
    assert_eq!(first(sort(true), 0), 95.);
}

#[test]
fn records_are_grouped_by_the_most_telling_field() {
    let groups = readings(80).groups("readings", None, &[]).unwrap();
    assert_eq!(groups["field"], "ok");
    assert_eq!(groups["top"][0], json!({"value": "y", "count": 3}));
    let one = [clause(json!({"stage": "readings", "record": 0}))];
    let alone = readings(80).groups("readings", None, &one).unwrap();
    assert_eq!(alone["field"], Value::Null);
}

#[test]
fn a_changed_rule_reports_the_stages_it_affects() {
    let (before, after) = (readings(80), readings(92));
    let changed = before.compare(&after);
    let stages: Vec<_> = changed
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["stage"].as_str().unwrap())
        .collect();
    assert_eq!(stages, ["by_heat", "alarms", "log"]);
    assert_eq!(before.compare(&readings(80)), json!([]));
}

/// Library loans: a lookup, both ways of treating a loan without a member.
#[test]
fn a_lookup_tells_matched_records_from_unmatched_ones() {
    let loans = |miss: &str| {
        let text = pipeline(&format!(
            "{}{}{}{}",
            source("loans", &[("isbn", "string"), ("card", "string")]),
            source("members", &[("card", "string"), ("branch", "string")]),
            format_args!(
                "  - type: combine\n    name: with_member\n    input: {{ loans: loans, members: members }}\n    config:\n      where: 'loans.card == members.card'\n      match: first\n      on_miss: {miss}\n      cxl: |\n        emit isbn = loans.isbn\n        emit branch = members.branch\n      propagate_ck: driver\n"
            ),
            sink("report", "with_member"),
        ));
        run(
            &text,
            &[
                ("loans", "isbn,card\n111,7\n222,9\n333,7\n"),
                ("members", "card,branch\n7,North\n8,South\n"),
            ],
        )
    };
    let kept = loans("null_fields");
    let all = kept.summary(&[]).unwrap();
    is(&all, "with_member", &[("matched", 2), ("unmatched", 1)]);
    is(&all, "report", &[("written", 3)]);
    let only = [clause(
        json!({"stage": "with_member", "outcome": "unmatched"}),
    )];
    let rows = kept.rows("loans", &only, None, 0, 9).unwrap();
    assert_eq!(rows["total"], 1);
    assert_eq!(rows["rows"][0]["cells"][0], "222");

    let dropped = loans("skip").summary(&[]).unwrap();
    is(&dropped, "with_member", &[("matched", 2), ("left_out", 1)]);
    assert_eq!(dropped["stages"][2]["outcomes"][1]["reason"], "no_match");
    // The looked-up table never continues, so it is not a received record.
    assert_eq!(dropped["stages"][2]["received"], 3);
}

/// Clinic visits from two sites whose rows share numbers, with a bad date.
#[test]
fn merged_sources_keep_their_records_apart() {
    let site = |name: &str| source(name, &[("patient", "string"), ("seen", "string")]);
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        site("east"),
        site("west"),
        "  - type: merge\n    name: visits\n    inputs: [east, west]\n    config: { mode: concat }\n",
        "  - type: transform\n    name: dated\n    input: visits\n    config:\n      cxl: |\n        emit day = seen.to_date(\"%Y-%m-%d\")\n",
        sink("all_visits", "dated"),
    ));
    let capture = run(
        &text,
        &[
            ("east", "patient,seen\np1,2026-01-02\np2,2026-01-03\n"),
            ("west", "patient,seen\np3,2026-02-02\np4,soon\n"),
        ],
    );
    let all = capture.summary(&[]).unwrap();
    is(&all, "visits", &[("passed", 4)]);
    assert_eq!(all["stages"][2]["traced"], true);
    let dated = counts(&all, "dated");
    assert_eq!(dated[0], ("passed".into(), 3));
    assert_eq!(dated[1].1, 1);
    let stopped = [clause(json!({"stage": "dated", "outcome": dated[1].0}))];
    let rows = capture.rows("dated", &stopped, None, 0, 9).unwrap();
    assert_eq!(rows["rows"][0]["cells"][0], "p4");
    assert_eq!(rows["rows"][0]["value"], "soon");
    is(&capture.summary(&stopped).unwrap(), "west", &[("read", 1)]);
    let record = capture
        .record("dated", rows["rows"][0]["id"].as_u64().unwrap() as u32)
        .unwrap();
    assert_eq!(record["from"], "visits");
    assert_eq!(record["before"]["cells"][1], "soon");
}

#[test]
fn a_repeated_record_is_named_as_such() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("tags", &[("tag", "string")]),
        "  - type: transform\n    name: once\n    input: tags\n    config:\n      cxl: |\n        distinct by tag\n        emit tag = tag\n",
        sink("out", "once"),
    ));
    let capture = run(&text, &[("tags", "tag\nx\ny\nx\n")]);
    let all = capture.summary(&[]).unwrap();
    is(&all, "once", &[("passed", 2), ("left_out", 1)]);
    assert_eq!(all["stages"][1]["outcomes"][1]["reason"], "repeat");
}

#[test]
fn a_test_without_data_or_with_a_broken_draft_is_refused() {
    let text = pipeline(&[source("a", &[("x", "string")]), sink("b", "a")].concat());
    assert!(matches!(
        attempt(&text, &[]),
        Err(Refusal::MissingInput(name)) if name == "a"
    ));
    assert!(matches!(
        attempt(&text.replace("input: a", "input: gone"), &[("a", "x\n1\n")]),
        Err(Refusal::Invalid(_))
    ));
    assert!(matches!(
        attempt(&text.replace("name: a", "name: klinx_tap_0"), &[]),
        Err(Refusal::Invalid(_))
    ));
}

#[test]
fn numbers_keep_every_digit() {
    let text = pipeline(&[source("a", &[("x", "int")]), sink("b", "a")].concat());
    let capture = run(&text, &[("a", "x\n9007199254740993\n")]);
    let rows = capture.rows("a", &[], None, 0, 1).unwrap();
    assert_eq!(
        rows["rows"][0]["cells"][0],
        json!({"n": "9007199254740993"})
    );
}
