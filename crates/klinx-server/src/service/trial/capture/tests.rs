use super::*;
mod correlation;
mod shared;
use crate::compile::trial::{
    MAX_RECORDS, Pass, Refusal, Request, Unfit, Upload, conduct, evaluate_within,
};

fn attempt(text: &str, inputs: &[(&str, &str)]) -> Result<Capture, Refusal> {
    attempt_within(MAX_RECORDS, text, inputs)
}

fn attempt_within(most: u64, text: &str, inputs: &[(&str, &str)]) -> Result<Capture, Refusal> {
    let one = |(name, data): &(&str, &str)| ((*name).into(), vec![upload("mine.csv", data)]);
    given(most, text, inputs.iter().map(one).collect())
}

fn upload(name: &str, text: &str) -> Upload {
    Upload {
        name: name.into(),
        modified: None,
        text: text.into(),
        latin1: false,
    }
}

fn given(
    most: u64,
    text: &str,
    inputs: std::collections::BTreeMap<String, Vec<Upload>>,
) -> Result<Capture, Refusal> {
    let request = Request {
        text: text.into(),
        inputs,
        schemas: Default::default(),
        channel: None,
    };
    let (report, records) = conduct(|pass| apart(most, pass, &request)).unwrap()?;
    Ok(Capture::new(report, &records).unwrap())
}

const APART: &str = "KLINX_TEST_RUN";

/// Run a pass in a process of its own, as the server does. Other tests measure
/// the memory of this one.
fn apart(most: u64, pass: Pass, request: &Request) -> std::io::Result<Vec<u8>> {
    let folder = std::env::temp_dir().join(format!("klinx-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&folder)?;
    std::fs::write(
        folder.join("klinx_in"),
        serde_json::to_vec(&(most, pass, request))?,
    )?;
    let ended = std::process::Command::new(std::env::current_exe()?)
        .args([
            &format!("{}::worker", module_path!().split_once("::").unwrap().1),
            "--exact",
        ])
        .env(APART, &folder)
        .current_dir(&folder)
        .output();
    let bytes = std::fs::read(folder.join("klinx_out"));
    std::fs::remove_dir_all(&folder)?;
    let ended = ended?;
    assert!(ended.status.success(), "{ended:?}");
    bytes
}

/// The other side of `apart`. There is nothing to do when all tests run.
#[test]
fn worker() {
    let Some(folder) = std::env::var_os(APART).map(std::path::PathBuf::from) else {
        return;
    };
    let (most, pass, request): (u64, Pass, Request) =
        serde_json::from_slice(&std::fs::read(folder.join("klinx_in")).unwrap()).unwrap();
    let out = std::fs::File::create(folder.join("klinx_out")).unwrap();
    evaluate_within(most, pass, &request, &folder, out).unwrap();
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
    let sort = |descending| Sort::Field {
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
    assert_eq!(
        groups["top"][0],
        json!({"value": "y", "count": 3, "bad": 0, "of": 3})
    );
    let one = [clause(json!({"stage": "readings", "record": 0}))];
    let alone = readings(80).groups("readings", None, &one).unwrap();
    assert_eq!(alone["field"], Value::Null);
}

#[test]
fn a_breakdown_says_how_many_of_all_records_have_each_value() {
    let warm = [clause(
        json!({"stage": "readings", "field": {"name": "celsius", "op": "above", "value": "30"}}),
    )];
    let groups = readings(80)
        .groups("readings", Some("device"), &warm)
        .unwrap();
    assert_eq!(
        groups,
        json!({"field": "device", "total": 2, "of": 5, "distinct": 2, "top": [
            {"value": "a", "count": 1, "bad": 0, "of": 3},
            {"value": "b", "count": 1, "bad": 0, "of": 1},
        ]})
    );
}

#[test]
fn every_field_is_summed_up_in_one_answer() {
    let all = readings(80).columns("readings", &[]).unwrap();
    assert_eq!(all["total"], 5);
    assert_eq!(
        all["columns"][0],
        json!({"field": "device", "distinct": 3, "empty": 0, "top": [
            {"value": "a", "count": 3}, {"value": "b", "count": 1}, {"value": "c", "count": 1},
        ]})
    );
    // Values that none of the chosen records has keep their place.
    let first = [clause(json!({"stage": "readings", "record": 1}))];
    let one = readings(80).columns("readings", &first).unwrap();
    assert_eq!(one["total"], 1);
    assert_eq!(
        one["columns"][0],
        json!({"field": "device", "distinct": 1, "empty": 0, "top": [
            {"value": "a", "count": 0}, {"value": "b", "count": 1}, {"value": "c", "count": 0},
        ]})
    );
    assert!(readings(80).columns("nowhere", &[]).is_none());
}

#[test]
fn a_field_with_many_values_is_counted_but_not_listed() {
    let text = pipeline(&format!(
        "{}{}",
        source("people", &[("id", "string"), ("nick", "string")]),
        sink("out", "people"),
    ));
    let rows: String = (0..30)
        .map(|i| format!("p{i},{}\n", if i < 4 { "" } else { "x" }))
        .collect();
    let capture = run(&text, &[("people", &format!("id,nick\n{rows}"))]);
    let all = capture.columns("people", &[]).unwrap();
    assert_eq!(
        all["columns"][0],
        json!({"field": "id", "distinct": 30, "empty": 0})
    );
    assert_eq!(all["columns"][1]["empty"], 4);
    assert_eq!(
        all["columns"][1]["top"][0],
        json!({"value": "x", "count": 26})
    );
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

#[test]
fn a_changed_rule_names_some_of_the_records_it_affects() {
    let text = |rate: i32, least: i32| {
        pipeline(
            &[
                source("sales", &[("town", "string"), ("price", "int")]),
                format!("  - type: transform\n    name: taxed\n    input: sales\n    config:\n      cxl: |\n        filter price > {least}\n        emit town = town\n        emit price = price\n        emit tax = price * {rate}\n"),
                "  - type: aggregate\n    name: by_town\n    input: taxed\n    config:\n      group_by: [town]\n      cxl: |\n        emit total = sum(tax)\n".into(),
                sink("report", "by_town"),
            ]
            .concat(),
        )
    };
    let data = "town,price\nHull,1\nYork,2\nHull,3\nLeeds,4\nLeeds,5\nBath,6\nBath,7\n";
    let run = |rate, least| run(&text(rate, least), &[("sales", data)]);
    let old = run(2, 1);
    let effects = old.compare(&run(3, 2));
    let at = |stage: &str| {
        let all = effects.as_array().unwrap();
        all.iter().find(|e| e["stage"] == stage).unwrap()["examples"].clone()
    };
    let taxed = at("taxed");
    assert_eq!(taxed.as_array().unwrap().len(), 5);
    // York passed before, and is left out now.
    assert_eq!(
        (
            &taxed[0]["row"],
            &taxed[0]["was"]["kind"],
            &taxed[0]["now"]["kind"]
        ),
        (&json!(2), &json!("passed"), &json!("left_out"))
    );
    assert_eq!(
        (&taxed[1]["of"], &taxed[1]["row"]),
        (&json!("sales"), &json!(3))
    );
    assert_eq!(taxed[1]["cells"], json!([["tax", {"n": "6"}, {"n": "9"}]]));
    assert_eq!(taxed[1]["more"], 0);
    // The record as it is now, or as it was if it does not come any more.
    assert_eq!(
        taxed[1]["record"],
        json!([["town", "Hull"], ["price", {"n": "3"}], ["tax", {"n": "9"}]])
    );
    // What became of the others is counted for all, not only for these.
    let ways = effects.as_array().unwrap().iter();
    let ways = ways.clone().find(|e| e["stage"] == "taxed").unwrap()["ways"].clone();
    let ways: Vec<_> = (ways.as_array().unwrap().iter())
        .map(|w| {
            (
                w["outcome"]["kind"].clone(),
                w["before"].clone(),
                w["after"].clone(),
            )
        })
        .collect();
    assert_eq!(
        ways,
        [("passed", 6, 5), ("left_out", 1, 2)].map(|(k, b, a)| (json!(k), json!(b), json!(a)))
    );
    let towns = at("by_town");
    let gone = towns.as_array().unwrap().last().unwrap();
    assert_eq!(gone["group"], json!([["town", "York"]]));
    assert!(gone["now"].is_null(), "{gone}");
    assert_eq!(
        gone["record"],
        json!([["town", "York"], ["total", {"n": "4"}]])
    );
    // Another name for the steps that records start at makes no new records.
    let renamed = text(3, 1)
        .replace("sales", "sold")
        .replace("by_town", "towns");
    let renamed = renamed.replace("report", "towns_report");
    let renamed = format!("{renamed}{}", step("next", "towns", "emit twice = total"));
    let first = format!(
        "{}{}",
        text(2, 1),
        step("next", "by_town", "emit twice = total")
    );
    let effects =
        (self::run(&first, &[("sales", data)])).compare(&self::run(&renamed, &[("sold", data)]));
    for (stage, field) in [("taxed", "tax"), ("next", "twice")] {
        let of = effects.as_array().unwrap().iter();
        let of = of.clone().find(|e| e["stage"] == stage).unwrap();
        for example in of["examples"].as_array().unwrap() {
            assert!(example["was"].is_object() && example["now"].is_object());
            let changed = example["cells"].as_array().unwrap();
            assert!(changed.iter().any(|c| c[0] == field), "{example}");
        }
        assert_ne!(of["examples"], json!([]));
    }
    // Copies of one record cannot be told apart, so none of them is named.
    let copied = |rate| {
        let text = format!(
            "{}  - type: merge\n    name: both\n    inputs: [taxed, taxed_too]\n    config: {{ mode: concat }}\n",
            [
                source("sales", &[("price", "int")]),
                step("taxed", "sales", &format!("emit price = price * {rate}")),
                step(
                    "taxed_too",
                    "sales",
                    &format!("emit price = price * {rate}")
                )
            ]
            .concat()
        );
        self::run(
            &pipeline(&format!("{text}{}", sink("report", "both"))),
            &[("sales", "price\n1\n2\n")],
        )
    };
    let effects = copied(2).compare(&copied(3));
    let both = effects
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["stage"] == "both")
        .unwrap();
    assert_eq!(both["examples"], json!([]));
}

#[test]
fn another_source_with_the_same_fields_is_not_taken_for_a_renamed_one() {
    let read = |name: &str, data: &str| {
        let text = [
            source(name, &[("k", "string"), ("v", "int")]),
            step("next", name, "emit w = v"),
            sink("report", "next"),
        ];
        run(&pipeline(&text.concat()), &[(name, data)])
    };
    let old = read("a", "k,v\nx,1\n");
    let told = |new: &Capture| {
        let effects = old.compare(new);
        let next = (effects.as_array().unwrap().iter()).find(|e| e["stage"] == "next");
        next.map(|e| e["examples"].clone())
    };
    let examples = told(&read("c", "k,v\nq,70\n")).unwrap();
    let examples = examples.as_array().unwrap();
    assert_eq!(examples.len(), 2);
    assert_eq!(
        (&examples[0]["of"], &examples[0]["was"]),
        (&json!("c"), &json!(null))
    );
    assert_eq!(
        (&examples[1]["of"], &examples[1]["now"]),
        (&json!("a"), &json!(null))
    );
    assert_eq!(told(&read("c", "k,v\nx,1\n")), None);
}

#[test]
fn records_that_begin_to_come_twice_are_not_said_to_be_gone() {
    let examples = |old: &Capture, new: &Capture, stage: &str| {
        let effects = old.compare(new);
        let of = (effects.as_array().unwrap().iter()).find(|e| e["stage"] == stage);
        of.unwrap_or_else(|| panic!("{stage}: {effects}"))["examples"].clone()
    };
    let merged = |inputs: &str| {
        let text = [
            source("sales", &[("price", "int")]),
            step("taxed", "sales", "emit price = price * 2"),
            step("free", "sales", "emit price = price"),
            format!(
                "  - type: merge\n    name: both\n    inputs: [{inputs}]\n    config: {{ mode: concat }}\n"
            ),
            sink("report", "both"),
        ];
        run(&pipeline(&text.concat()), &[("sales", "price\n1\n2\n")])
    };
    let split = |mode: &str| {
        let text = [
            source("sales", &[("price", "int")]),
            format!("  - type: route\n    name: sizes\n    input: sales\n    config:\n      mode: {mode}\n      conditions: {{ some: 'price > 0', many: 'price > 1' }}\n      default: none\n"),
            "  - type: merge\n    name: both\n    inputs: [sizes.some, sizes.many, sizes.none]\n    config: { mode: concat }\n".into(),
            sink("report", "both"),
        ];
        run(&pipeline(&text.concat()), &[("sales", "price\n1\n2\n")])
    };
    let looked = |matches: &str| {
        let text = look_up(matches, "r.w");
        run(
            &text,
            &[("a", "k,v\na,1\nb,2\n"), ("b", "k,w\na,1\na,2\nb,3\n")],
        )
    };
    for (once, twice, stage) in [
        (merged("taxed"), merged("taxed, free"), "both"),
        (split("exclusive"), split("inclusive"), "both"),
        (looked("first"), looked("all"), "c"),
    ] {
        assert_eq!(examples(&once, &twice, stage), json!([]));
        assert_eq!(examples(&twice, &once, stage), json!([]));
    }
}

#[test]
fn a_sample_shows_the_first_records_of_one_stage() {
    let capture = readings(80);
    let sample = capture.sample("usable").unwrap();
    assert_eq!(sample["stage"]["name"], "usable");
    assert_eq!(sample["records"].as_array().unwrap().len(), 3);
    assert_eq!(sample["records"][0]["from"], "readings");
    assert!(capture.sample("nowhere").is_none());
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
    let first = Sort::Problems {
        problems_first: true,
    };
    let rows = kept.rows("with_member", &[], Some(&first), 0, 1).unwrap();
    assert_eq!(rows["rows"][0]["outcome"], "unmatched");
    let by_isbn = kept.groups("with_member", Some("isbn"), &[]).unwrap();
    let bad: Vec<_> = (by_isbn["top"].as_array().unwrap().iter())
        .map(|g| (g["count"].as_u64().unwrap(), g["bad"].as_u64().unwrap()))
        .collect();
    assert_eq!(bad, [(1, 0), (1, 1), (1, 0)]);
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

fn field(stage: &str, name: &str, op: &str, value: &str) -> [Clause; 1] {
    [clause(
        json!({"stage": stage, "field": {"name": name, "op": op, "value": value}}),
    )]
}

fn shown(capture: &Capture, stage: &str, only: &[Clause]) -> u64 {
    capture.rows(stage, only, None, 0, 1).unwrap()["total"]
        .as_u64()
        .unwrap()
}

fn listed(text: &str) -> String {
    text.replace(
        "{ strategy: continue }",
        "{ strategy: continue, dlq: { path: ./errors.csv } }",
    )
}

/// Records with a field each fill as many columns as there are records. The
/// limit is small here because other tests measure this process's memory.
#[test]
fn records_that_share_no_fields_cannot_use_up_memory() {
    let attempt = |field: &dyn Fn(usize) -> String| {
        let rows: String = (0..3000)
            .map(|i| format!("{{\"{}\":1,\"{ROW}\":{i},\"{ORIGIN}\":\"a\"}}\n", field(i)))
            .collect();
        let report = Report {
            stages: vec![],
            inputs: vec![],
            tables: vec![rows.len() as u64],
            known: vec![],
            stops: vec![],
            columns: vec![],
            files: vec![],
            written: None,
            together: false,
            varies: false,
            by_time: false,
            failure: None,
            within: vec![],
            keys: vec![],
            held: vec![],
        };
        Capture::within(4 << 20, report, rows.as_bytes()).err()
    };
    assert_eq!(attempt(&|i| format!("k{i}")), Some(Problem::TooLarge));
    assert_eq!(attempt(&|_| "same".into()), None);
}

#[test]
fn a_kept_run_never_exceeds_the_limit_for_one() {
    let capture = readings(80);
    assert!(capture.size() <= MOST);
    const { assert!(MOST < super::super::TOTAL_BYTES) };
    const { assert!(MOST <= super::super::DEMO_BYTES) };
}

/// Shipments where one failure rejects every record of the same parcel.
#[test]
fn records_rejected_together_are_listed_and_counted() {
    let text = listed(&pipeline(&format!(
        "{}{}{}",
        source("scans", &[("parcel", "string"), ("at", "string")]).replace(
            "      schema:",
            "      correlation_key: parcel\n      schema:"
        ),
        "  - type: transform\n    name: dated\n    input: scans\n    config:\n      cxl: |\n        emit day = at.to_date(\"%Y-%m-%d\")\n",
        sink("out", "dated"),
    )));
    let bad = [("scans", "parcel,at\nA,2026-01-01\nA,later\nB,2026-01-02\n")];
    // The records of parcel A are withheld from every output, whether or not
    // the draft names a file to list them in.
    let unlisted = pipeline(text.split_once("nodes:\n").unwrap().1);
    for (draft, path) in [(&text, json!("./errors.csv")), (&unlisted, Value::Null)] {
        let capture = attempt(draft, &bad).unwrap();
        assert!(capture.withheld().is_none());
        is(
            &capture.summary(&[]).unwrap(),
            "out",
            &[("written", 1), ("held", 1)],
        );
        let all = capture.errors(None, 0, 9).unwrap();
        assert_eq!(all["files"], json!([{"path": path, "rows": 2}]));
        assert_eq!((&all["all"], &all["own"]), (&json!(2), &json!(1)));
        let rows = all["rows"].as_array().unwrap();
        let along = rows.iter().find(|r| r["own"] == false).unwrap();
        assert_eq!(along["reason"], "correlated");
        assert_eq!(along["row"], 1);
        assert_eq!(along["at"], json!({"stage": "scans", "record": 0}));
        assert_eq!(all["fields"][0], "parcel");
        assert_eq!(along["cells"][0], "A");
    }

    // A group that is too large is lost for a reason that no record of it has.
    let small = text.replace(
        "strategy: continue,",
        "strategy: continue, max_group_buffer: 1,",
    );
    let why = attempt(&small, &bad).unwrap().withheld().unwrap();
    assert_eq!(why["first"]["stage"], "dated");
    assert_eq!(
        (&why["first"]["row"], &why["first"]["value"]),
        (&json!(2), &json!("later"))
    );

    let good = "parcel,at\nA,2026-01-01\nA,2026-01-03\nB,2026-01-02\n";
    let all = run(&text, &[("scans", good)]).summary(&[]).unwrap();
    is(&all, "scans", &[("read", 3)]);
    is(&all, "dated", &[("passed", 3)]);

    // Attached outputs also count towards this limit. They must not cause it.
    let tight = text.replace(
        "strategy: continue,",
        "strategy: continue, max_group_buffer: 2,",
    );
    let all = run(&tight, &[("scans", good)]).summary(&[]).unwrap();
    is(&all, "out", &[("written", 3)]);
}

#[test]
fn an_error_limit_is_judged_on_the_draft_as_written() {
    let draft = |rate: &str| {
        pipeline(&format!(
            "{}{}{}{}",
            source("loans", &[("isbn", "string"), ("card", "string")]),
            source("members", &[("card", "string"), ("since", "string")]),
            "  - type: combine\n    name: joined\n    input: { loans: loans, members: members }\n    config:\n      where: 'loans.card == members.card'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        emit isbn = loans.isbn\n        emit since = members.since.to_date(\"%Y-%m-%d\")\n      propagate_ck: driver\n",
            sink("report", "joined"),
        ))
        .replace(
            "{ strategy: continue }",
            &format!("{{ strategy: continue, dlq: {{ path: ./e.csv, max_rate: {rate}, min_records: 1 }} }}"),
        )
    };
    let data = [
        ("loans", "isbn,card\n1,7\n2,7\n3,7\n4,8\n"),
        ("members", "card,since\n7,2020-01-01\n8,long ago\n"),
    ];
    // One loan fails, and the engine rejects both records it was made from:
    // two of six. Its hidden double must not make that four.
    let kept = attempt(&draft("0.4"), &data).unwrap();
    assert_eq!(kept.failure, None);
    let joined = counts(&kept.summary(&[]).unwrap(), "joined");
    assert_eq!(joined[0], ("matched".into(), 3));
    assert!(joined[1].0.starts_with("stopped"), "{joined:?}");
    assert_eq!(joined[1].1, 1);
    let failed = attempt(&draft("0.1"), &data).unwrap();
    assert!(failed.failure.is_some_and(|f| f.contains("0.1")));
}

#[test]
fn a_record_its_source_cannot_read_is_shown() {
    let text = pipeline(
        &[
            source("a", &[("id", "string"), ("n", "int")]),
            sink("b", "a"),
        ]
        .concat(),
    );
    let data = [("a", "id,n\nx,1\ny,bad\nz,3\n")];
    let capture = run(&listed(&text), &data);
    let all = capture.summary(&[]).unwrap();
    let read = counts(&all, "a");
    assert_eq!(read[0], ("read".into(), 2));
    assert_eq!(read[1].1, 1);
    assert_eq!(all["stages"][0]["received"], 3);
    assert_eq!(all["stages"][0]["outcomes"][1]["listed"], 1);
    is(&all, "b", &[("written", 2)]);
    let rows = capture.rows("a", &[], None, 0, 9).unwrap();
    assert_eq!(rows["rows"][1]["cells"], json!(["y", "bad"]));
    assert_eq!(rows["rows"][1]["value"], "bad");
    let first = |sort: serde_json::Value| {
        let sort: Sort = serde_json::from_value(sort).unwrap();
        let rows = capture.rows("a", &[], Some(&sort), 0, 9).unwrap();
        let ids = rows["rows"].as_array().unwrap().iter();
        ids.map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(first(json!({"problems_first": true})), [1, 0, 2]);
    assert_eq!(first(json!({"problems_first": false})), [0, 1, 2]);
    assert_eq!(first(json!({"field": "id", "descending": true})), [2, 1, 0]);

    // Without an errors file the engine stops at such a record.
    let unlisted = attempt(&text, &data).unwrap();
    assert!(unlisted.failure.is_some_and(|f| f.contains("dlq")));
}

#[test]
fn a_named_record_is_found_at_every_step_it_comes_to() {
    let text = pipeline(&format!(
        "{}{}{}{}",
        source("loans", &[("isbn", "string"), ("card", "string")]),
        source("visits", &[("card", "string"), ("day", "string")]),
        "  - type: combine\n    name: joined\n    input: { loans: loans, visits: visits }\n    config:\n      where: 'loans.card == visits.card'\n      match: all\n      on_miss: skip\n      cxl: |\n        emit isbn = loans.isbn\n        emit day = visits.day\n      propagate_ck: driver\n",
        sink("report", "joined"),
    ));
    let days: String = (1..=7).map(|day| format!("7,{day}\n")).collect();
    let visits = format!("card,day\n{days}8,1\n");
    let data = [
        ("loans", "isbn,card\n111,7\n222,9\n333,8\n"),
        ("visits", visits.as_str()),
    ];
    let capture = run(&text, &data);
    let names = |numbers: &[u64]| -> Vec<Name> {
        (numbers.iter())
            .map(|n| serde_json::from_value(json!({"of": "loans", "number": n})).unwrap())
            .collect()
    };
    let read = capture.named("loans", &names(&[2]), &[]).unwrap();
    assert_eq!(read["records"][0]["rows"][0]["cells"], json!(["222", "9"]));

    // Joined to seven visits, to none and to one.
    let only = [clause(
        json!({"stage": "loans", "field": {"name": "isbn", "op": "same", "value": "333"}}),
    )];
    let joined = capture.named("report", &names(&[1, 2, 3]), &only).unwrap();
    let said: Vec<_> = (joined["records"].as_array().unwrap().iter())
        .map(|r| {
            let listed = r["rows"].as_array().unwrap().len();
            (r["found"].as_u64().unwrap(), listed, r["chosen"] == true)
        })
        .collect();
    assert_eq!(said, [(7, COPIES, false), (0, 0, false), (1, 1, true)]);
    let from = &joined["records"][2]["rows"][0]["from"];
    assert_eq!((&from["of"], &from["number"]), (&json!("loans"), &json!(3)));
    assert!(capture.named("nowhere", &names(&[1]), &[]).is_none());
}

#[test]
fn a_record_a_total_cannot_use_is_not_one_of_its_group() {
    let text = listed(&pipeline(&format!(
        "{}{}{}",
        source("sales", &[("shop", "string"), ("amount", "string")]),
        "  - type: aggregate\n    name: totals\n    input: sales\n    config:\n      group_by: [shop]\n      cxl: |\n        emit total = sum(amount.to_int())\n",
        sink("out", "totals"),
    )));
    let capture = run(&text, &[("sales", "shop,amount\nn,1\nn,x\nn,2\ns,4\n")]);
    let all = capture.summary(&[]).unwrap();
    let totals = counts(&all, "totals");
    assert_eq!(totals[0], ("groups".into(), 2));
    assert_eq!((totals.len(), totals[1].1), (2, 1), "{totals:?}");
    assert_eq!(capture.record("totals", 0).unwrap()["members"], 2);
    let only = [clause(json!({"stage": "totals", "outcome": totals[1].0}))];
    is(&capture.summary(&only).unwrap(), "sales", &[("read", 1)]);
    is(&capture.summary(&only).unwrap(), "out", &[("written", 0)]);
}

#[test]
fn an_error_in_one_of_several_splits_is_named_there() {
    let split = |name: &str, input: &str, rule: &str| {
        format!(
            "  - type: route\n    name: {name}\n    input: {input}\n    config:\n      mode: exclusive\n      conditions: {{ yes: '{rule}' }}\n      default: no\n"
        )
        .replace("default: no", "default: other")
    };
    let text = listed(&pipeline(&format!(
        "{}{}{}{}{}{}{}",
        source("a", &[("n", "string")]),
        split("first", "a", "n != \"zzz\""),
        split("second", "first.yes", "n.to_int() > 1"),
        sink("w", "first.other"),
        sink("x", "second.yes"),
        sink("y", "second.other"),
        ""
    )));
    let all = run(&text, &[("a", "n\n1\n2\nq\n")]).summary(&[]).unwrap();
    is(&all, "first", &[("to:yes", 3), ("to:other", 0)]);
    let second = counts(&all, "second");
    assert!(second[2].0.starts_with("stopped"), "{second:?}");
    assert_eq!(second[2].1, 1);
}

#[test]
fn exact_numbers_compare_by_value() {
    let text = pipeline(
        &[
            source(
                "a",
                &[("big", "int"), ("price", "decimal"), ("code", "string")],
            ),
            sink("b", "a"),
        ]
        .concat(),
    );
    let data = "big,price,code\n9007199254740993,100.25,007\n9007199254740992,9.50,7\n-3,20.00, NY \n1,1.00,ny\n";
    let capture = run(&text, &[("a", data)]);
    let count =
        |name: &str, op: &str, value: &str| shown(&capture, "a", &field("a", name, op, value));
    assert_eq!(count("big", "is", "9007199254740993"), 1);
    assert_eq!(count("big", "above", "9007199254740992"), 1);
    assert_eq!(count("big", "below", "0"), 1);
    assert_eq!(count("price", "above", "9.5"), 2);
    assert_eq!(count("price", "is", "9.5"), 1);
    assert_eq!(count("code", "is", "7"), 1);
    assert_eq!(count("code", "same", "ny"), 1);
    let order = |field: &str| -> Vec<u64> {
        let sort = Sort::Field {
            field: field.into(),
            descending: false,
        };
        capture.rows("a", &[], Some(&sort), 0, 9).unwrap()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(order("price"), [3, 1, 2, 0]);
    assert_eq!(order("big"), [2, 3, 1, 0]);
    // Every listed value leads to exactly as many records as it was given.
    for name in ["big", "price", "code"] {
        let groups = capture.groups("a", Some(name), &[]).unwrap();
        for group in groups["top"].as_array().unwrap() {
            let value = &group["value"];
            let text = value["n"].as_str().or(value.as_str()).unwrap();
            assert_eq!(group["count"], count(name, "same", text), "{name} {text}");
        }
    }
}

#[test]
fn numbers_compare_by_their_digits() {
    use Ordering::*;
    for (a, b, expected) in [
        ("1", "1.0", Some(Equal)),
        ("-2", "1", Some(Less)),
        ("-2", "-10", Some(Greater)),
        ("0.5", "0.45", Some(Greater)),
        ("-0", "0", Some(Equal)),
        ("1e3", "999", Some(Greater)),
        ("10", "9", Some(Greater)),
        ("0x1", "1", None),
        ("", "1", None),
        ("inf", "1", None),
        ("nan", "nan", None),
        (".", "1", None),
    ] {
        assert_eq!(compare(a, b), expected, "{a} {b}");
    }
}

#[test]
fn a_condition_on_looked_up_records_is_not_answered_with_zero() {
    let text = pipeline(&format!(
        "{}{}{}{}",
        source("loans", &[("isbn", "string"), ("card", "string")]),
        source("members", &[("card", "string"), ("branch", "string")]),
        "  - type: combine\n    name: joined\n    input: { loans: loans, members: members }\n    config:\n      where: 'loans.card == members.card'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        emit isbn = loans.isbn\n        emit branch = members.branch\n      propagate_ck: driver\n",
        sink("report", "joined"),
    ));
    let capture = run(
        &text,
        &[
            ("loans", "isbn,card\n1,7\n"),
            ("members", "card,branch\n7,North\n"),
        ],
    );
    let followed = |stage: &str| -> Vec<bool> {
        let only = [clause(json!({"stage": stage, "record": 0}))];
        capture.summary(&only).unwrap()["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["followed"].as_bool().unwrap())
            .collect()
    };
    assert_eq!(followed("members"), [true, true, false, false]);
    // The member was used for this loan, but no row says so.
    assert_eq!(followed("loans"), [true, false, true, true]);
    assert_eq!(followed("report"), [true, false, true, true]);
}

/// Loans with a due date that may be unreadable, from two branches.
fn loans(handling: &str) -> (String, [(&'static str, &'static str); 2]) {
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        source("north", &[("isbn", "string"), ("due", "string")]),
        source("south", &[("isbn", "string"), ("due", "string")]),
        "  - type: merge\n    name: all\n    inputs: [north, south]\n",
        "  - type: transform\n    name: dated\n    input: all\n    config:\n      cxl: |\n        emit day = due.to_date(\"%Y-%m-%d\")\n",
        sink("out", "dated"),
    ))
    .replace("{ strategy: continue }", handling);
    let data = [
        ("north", "isbn,due\n1,2026-01-01\n2,soon\n3,later\n"),
        ("south", "isbn,due\n4,2026-02-01\n5,never\n"),
    ];
    (text, data)
}

#[test]
fn every_error_is_listed_as_a_run_would_write_it() {
    let (text, data) = loans(
        "{ strategy: continue, dlq: { path: ./e.csv, per_source: { south: { path: ./south.csv } } } }",
    );
    let capture = run(&text, &data);
    assert_eq!(capture.summary(&[]).unwrap()["errors"], 3);
    assert_eq!(capture.withheld(), None);
    let all = capture.errors(None, 0, 9).unwrap();
    let mut files = all["files"].as_array().unwrap().clone();
    files.sort_by_key(|f| f["path"].to_string());
    assert_eq!(
        json!(files),
        json!([{"path": "./e.csv", "rows": 2}, {"path": "./south.csv", "rows": 1}])
    );
    assert_eq!(all["kinds"].as_array().unwrap().len(), 1);
    let kind = &all["kinds"][0];
    assert_eq!(
        (&kind["stage"], &kind["count"]),
        (&json!("dated"), &json!(3))
    );
    assert_eq!(all["fields"], json!(["isbn", "due"]));
    let rows = all["rows"].as_array().unwrap();
    let north: Vec<_> = rows.iter().filter(|r| r["origin"] == "north").collect();
    assert_eq!(
        north.iter().map(|r| &r["cells"]).collect::<Vec<_>>(),
        [&json!(["2", "soon"]), &json!(["3", "later"])]
    );
    assert_eq!(
        (&north[0]["row"], &north[0]["own"]),
        (&json!(2), &json!(true))
    );
    assert!(north[0]["detail"].as_str().unwrap().contains("soon"));
    // Each one can be followed from the stage that stopped it.
    let at = &north[1]["at"];
    assert_eq!(at["stage"], "dated");
    let here = capture
        .record("dated", at["record"].as_u64().unwrap() as u32)
        .unwrap();
    assert_eq!(here["after"]["value"], "later");
    assert_eq!(here["before"]["cells"][0], "3");

    let page = capture.errors(Some(0), 1, 1).unwrap();
    assert_eq!(
        (&page["total"], page["rows"].as_array().unwrap().len()),
        (&json!(3), 1)
    );
    assert_eq!(page["rows"][0]["id"], rows[1]["id"]);
    assert!(capture.errors(Some(1), 0, 9).is_none());
}

#[test]
fn errors_are_explained_when_the_draft_leaves_the_reason_out() {
    for (handling, path) in [
        ("{ strategy: continue }", Value::Null),
        // A file for one source lists nothing from the other.
        (
            "{ strategy: continue, dlq: { per_source: { south: { path: ./s.csv } } } }",
            Value::Null,
        ),
        (
            "{ strategy: continue, dlq: { path: ./e.csv, include_reason: false, include_source_row: false } }",
            json!("./e.csv"),
        ),
    ] {
        let (text, data) = loans(handling);
        let all = run(&text, &data).errors(None, 0, 9).unwrap();
        assert_eq!(all["all"], 3, "{handling}");
        assert_eq!(all["kinds"][0]["reason"], "type_coercion_failure");
        let files = all["files"].as_array().unwrap();
        assert!(
            files.iter().any(|f| f["path"] == path),
            "{handling}: {files:?}"
        );
        assert_eq!(all["fields"], json!(["isbn", "due"]));
    }
    let (text, data) = loans("{ strategy: fail_fast }");
    let stopped = attempt(&text, &data).unwrap();
    assert!(stopped.failure.is_some());
    assert_eq!(stopped.errors(None, 0, 9).unwrap()["all"], 0);
}

#[test]
fn a_failed_look_up_lists_both_records_once() {
    let text = listed(&pipeline(&format!(
        "{}{}{}{}",
        source("loans", &[("isbn", "string"), ("card", "string")]),
        source("members", &[("card", "string"), ("since", "string")]),
        "  - type: combine\n    name: joined\n    input: { loans: loans, members: members }\n    config:\n      where: 'loans.card == members.card'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        emit isbn = loans.isbn\n        emit since = members.since.to_date(\"%Y-%m-%d\")\n      propagate_ck: driver\n",
        sink("report", "joined"),
    )));
    let data = [
        ("loans", "isbn,card\n1,7\n4,8\n"),
        ("members", "card,since\n7,2020-01-01\n8,long ago\n"),
    ];
    let all = run(&text, &data).errors(None, 0, 9).unwrap();
    assert_eq!(
        (&all["all"], &all["own"]),
        (&json!(2), &json!(1)),
        "{all:#}"
    );
    let rows = all["rows"].as_array().unwrap();
    let who: Vec<_> = rows.iter().map(|r| (&r["origin"], &r["own"])).collect();
    assert_eq!(
        who,
        [
            (&json!("loans"), &json!(true)),
            (&json!("members"), &json!(false))
        ]
    );
    assert_eq!(rows[0]["at"]["stage"], "joined");
}

/// People and their managers, both read from one file.
#[test]
fn an_error_is_not_given_to_the_record_that_was_looked_up() {
    let test = |miss: &str| {
        let text = listed(&pipeline(&format!(
            "{}{}{}",
            source(
                "staff",
                &[("id", "string"), ("boss", "string"), ("level", "string")]
            ),
            format_args!(
                "  - type: combine\n    name: led\n    input: {{ a: staff, b: staff }}\n    config:\n      where: 'a.boss == b.id'\n      match: first\n      on_miss: {miss}\n      cxl: |\n        emit id = a.id\n        emit n = b.level.to_int()\n      propagate_ck: driver\n"
            ),
            sink("out", "led"),
        )));
        // Nobody leads person 2, whose own level spoils the record of person 1.
        let capture = run(&text, &[("staff", "id,boss,level\n1,2,5\n2,99,x\n3,1,7\n")]);
        let all = counts(&capture.summary(&[]).unwrap(), "led");
        let stopped = capture.errors(None, 0, 9).unwrap()["rows"][0]["cells"][0].clone();
        assert_eq!(stopped, "1");
        all.into_iter()
            .map(|(key, n)| (key.split(':').next().unwrap().to_owned(), n))
            .collect::<Vec<_>>()
    };
    let is = |found: Vec<(String, u64)>, expected: [(&str, u64); 3]| {
        assert_eq!(found, expected.map(|(k, n)| (k.to_owned(), n)));
    };
    is(
        test("skip"),
        [("matched", 1), ("stopped", 1), ("left_out", 1)],
    );
    is(
        test("null_fields"),
        [("matched", 1), ("unmatched", 1), ("stopped", 1)],
    );
}

/// The command line checks these before it runs anything.
#[test]
fn a_draft_no_run_would_start_is_not_shown_as_finishing() {
    let two = [
        source("a", &[("id", "string")]),
        source("b", &[("id", "string")]),
        "  - type: merge\n    name: both\n    inputs: [a, b]\n    config: {}\n".into(),
    ]
    .concat();
    let test = |nodes: &str| {
        let data = [("a", "id\n1\n"), ("b", "id\n2\n")];
        attempt(
            &pipeline(nodes),
            &data[..if nodes.contains("name: b\n") { 2 } else { 1 }],
        )
    };
    let to = |path: &str| [&two, &*sink("out", "both").replace("./out.csv", path)].concat();
    let refused = |nodes: &str, why: &str| match test(nodes) {
        Err(Refusal::Invalid(message)) => assert!(message.contains(why), "{message}"),
        other => panic!("{:?}", other.err()),
    };
    refused(&two, "no output");
    refused(&to("'./{date}.csv'"), "unknown path template token");
    refused(&to("'./{source_name}.csv'"), "ambiguous");
    refused(&to("./"), "names a folder");
    let one = source("a", &[("id", "string")]) + &sink("out", "a");
    for path in [
        "{source_name}",
        "{source_file}",
        "{timestamp}_{execution_id}",
    ] {
        let all = test(&one.replace("./out.csv", &format!("'./{path}.csv'"))).unwrap();
        is(&all.summary(&[]).unwrap(), "out", &[("written", 1)]);
    }
}

#[test]
fn a_test_that_needs_other_files_names_the_stage_that_does() {
    use klinx_core::snapshot::Needs;
    let text = pipeline(&(source("a", &[("id", "string")]) + &sink("out", "a")));
    let refused = |from: &str, to: &str| {
        assert!(text.contains(from));
        match attempt(&text.replace(from, to), &[("a", "id\n1\n")]) {
            Err(Refusal::External { stage, needs }) => (stage, needs),
            other => panic!("{:?}", other.err()),
        }
    };
    let at = |stage: &str| Some(stage.to_owned());
    assert_eq!(
        refused("path: ./a.csv", "resource: orders"),
        (at("a"), Needs::OtherData)
    );
    assert_eq!(
        refused("path: ./a.csv", "path: ../a.csv"),
        (at("a"), Needs::Path)
    );
    assert_eq!(
        refused("path: ./out.csv", "path: ../out.csv"),
        (at("out"), Needs::Path)
    );
    assert_eq!(
        refused(
            "{ strategy: continue }",
            "{ strategy: continue, dlq: { path: ../e.csv } }"
        ),
        (None, Needs::Path)
    );
    assert_eq!(
        refused("{ strategy: continue }", "{ strategy: continue } # ${HOME}"),
        (None, Needs::Environment)
    );
    let rules = |cxl: &str| {
        let text = pipeline(
            &[
                source("a", &[("id", "string")]),
                step("tidy", "a", cxl),
                sink("out", "tidy"),
            ]
            .concat(),
        );
        attempt(&text, &[("a", "id\n1\n")]).err()
    };
    let import = "use shared.dates as d\n        emit day = d.day(id)";
    assert!(matches!(
        rules(import),
        Some(Refusal::External { stage: Some(stage), needs: Needs::Rules }) if stage == "tidy"
    ));
    // A field may have the name of the statement.
    assert!(rules("emit used = \"use shared.dates as d\"").is_none());
}

#[test]
fn a_record_that_cannot_be_written_is_not_counted_as_written() {
    let text = listed(&pipeline(
        &[
            source("films", &[("id", "string"), ("tags", "string")])
                .replace("type: csv", "type: json")
                .replace("      options: { has_header: true }\n", "")
                .replace(
                    "name: tags, type: string",
                    "name: tags, type: string, multiple: true",
                ),
            sink("out", "films").replace("type: csv,", "type: csv, join_values: [tags],"),
        ]
        .concat(),
    ));
    let films = r#"[{"id":"1","tags":["a;b","c"]},{"id":"2","tags":["x","y"]}]"#;
    let capture = run(&text, &[("films", films)]);
    let all = capture.summary(&[]).unwrap();
    is(
        &all,
        "out",
        &[
            ("written", 1),
            ("stopped:multi_value_join_collision:tags", 1),
        ],
    );
    let errors = capture.errors(None, 0, 9).unwrap();
    assert_eq!(
        errors["rows"][0]["at"],
        json!({"stage": "out", "record": 0})
    );
    assert_eq!(errors["rows"][0]["value"], "a;b");
}

#[test]
fn a_test_that_outgrows_its_limit_is_refused_and_not_called_a_failure() {
    // Each of eleven steps passes on 27 KB.
    let steps: String = (0..11)
        .map(|i| {
            let from = if i == 0 { "a".into() } else { format!("t{}", i - 1) };
            format!("  - type: transform\n    name: t{i}\n    input: {from}\n    config:\n      cxl: |\n        emit f{i} = 1\n")
        })
        .collect();
    let text = pipeline(
        &[
            source("a", &[("id", "string"), ("t", "string")]),
            steps,
            sink("out", "t10"),
        ]
        .concat(),
    );
    let pad = "x".repeat(200);
    let data: String = (0..135).map(|i| format!("{i},{pad}\n")).collect();
    let data = [("a", &*format!("id,t\n{data}"))];
    for handling in [
        "{ strategy: continue }",
        "{ strategy: continue, dlq: { path: ./e.csv, max_rate: 0.5, min_records: 1 } }",
        "{ strategy: continue, type_error_threshold: 0.5 }",
    ] {
        let text = text.replace("{ strategy: continue }", handling);
        assert!(attempt_within(1 << 20, &text, &data).is_ok(), "{handling}");
        let refused = attempt_within(1 << 18, &text, &data).err();
        assert!(matches!(refused, Some(Refusal::Limit)), "{handling}");
    }
}

/// A worker may stop during any of the runs a draft needs. None of them may be
/// left out silently, because each one settles something the others cannot.
#[test]
fn a_run_that_did_not_finish_is_never_read_as_an_empty_one() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("scans", &[("parcel", "string"), ("weight", "string")]).replace(
            "      schema:",
            "      correlation_key: parcel\n      schema:"
        ),
        "  - type: transform\n    name: weighed\n    input: scans\n    config:\n      cxl: |\n        emit grams = weight.to_int()\n",
        sink("out", "weighed"),
    ));
    let request = |text: &str| Request {
        text: text.into(),
        inputs: [(
            "scans".to_owned(),
            vec![upload("scans.csv", "parcel,weight\nn,1\nn,x\ns,4\n")],
        )]
        .into(),
        schemas: Default::default(),
        channel: None,
    };
    let real = |text: &str, pass| apart(MAX_RECORDS, pass, &request(text));
    let passes = [Pass::Stages, Pass::Written, Pass::Rejected];
    let mut seen = vec![];
    let whole = conduct(|pass| {
        seen.push(pass);
        real(&text, pass)
    });
    assert_eq!(seen[..3], passes);
    assert_eq!(seen[3..], [Pass::Reached]);
    let whole = whole.unwrap().unwrap().0;
    assert_eq!((whole.stops.len(), whole.together), (2, false));
    // Without the last one it is only not known how far the others came.
    let short = conduct(|pass| match pass {
        Pass::Reached => Err(std::io::Error::other("stopped")),
        _ => real(&text, pass),
    });
    assert!(short.unwrap().unwrap().0.together);
    for stopped in passes {
        let refused = conduct(|pass| {
            if pass == stopped {
                return Err(std::io::Error::other("stopped"));
            }
            real(&text, pass)
        });
        let refused = refused.unwrap().err();
        assert!(matches!(refused, Some(Refusal::Limit)), "{stopped:?}");
    }
    // The engine refuses a budget its process already exceeds. The same draft
    // may well start elsewhere, so this is not a failure of the draft.
    let tiny = text.replace("{ name: t }", "{ name: t, memory: { limit: 1K } }");
    for starved in passes {
        let refused = conduct(|pass| real(if pass == starved { &tiny } else { &text }, pass));
        let refused = refused.unwrap().err();
        assert!(matches!(refused, Some(Refusal::Limit)), "{starved:?}");
    }
    // A list cut short by anything else is no better.
    let strict = text.replace("strategy: continue", "strategy: fail_fast");
    let refused = conduct(|pass| {
        real(
            if pass == Pass::Rejected {
                &strict
            } else {
                &text
            },
            pass,
        )
    });
    assert!(matches!(refused.unwrap().err(), Some(Refusal::Engine)));
    // With a rule that goes by the time, records can fail in one run only.
    let late = |zero: u8| {
        let rule = format!("(now.year() - now.year() + {zero})");
        text.replace("weight.to_int()", &format!("1 / {rule}"))
    };
    for (failing, refuses) in [(Pass::Stages, true), (Pass::Rejected, false)] {
        let answer = conduct(|pass| real(&late(u8::from(pass != failing)), pass)).unwrap();
        assert_eq!(
            matches!(answer, Err(Refusal::Varies)),
            refuses,
            "{failing:?}"
        );
        assert!(answer.is_err() || answer.unwrap().0.together);
    }
}

/// Scans where a failed record rejects its parcel and a limit fails the run.
#[test]
fn a_run_that_fails_is_never_shown_as_one_that_finishes() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("scans", &[("parcel", "string"), ("weight", "string")]).replace(
            "      schema:",
            "      correlation_key: parcel\n      schema:"
        ),
        "  - type: transform\n    name: weighed\n    input: scans\n    config:\n      cxl: |\n        emit grams = weight.to_int()\n",
        sink("out", "weighed"),
    ));
    let data = [("scans", "parcel,weight\nn,1\nn,x\nz,y\ns,4\ns,5\n")];
    let handled = |limits: &str| {
        text.replace(
            "{ strategy: continue }",
            &format!("{{ strategy: continue, {limits} }}"),
        )
    };
    // The second limit counts only values that a source could not convert.
    let typed: fn(String) -> String = |draft| {
        draft
            .replace("name: weight, type: string", "name: weight, type: int")
            .replace("weight.to_int()", "weight")
    };
    let limits = "dlq: { path: ./e.csv, max_rate: 0.1, min_records: 1 }";
    let types = "type_error_threshold: 0.1, dlq: { path: ./e.csv }";
    let free = "dlq: { path: ./e.csv }";
    let same: fn(String) -> String = |draft| draft;
    for (shape, limits) in [(same, limits), (typed, limits), (typed, types)] {
        let fine = attempt(&shape(handled(free)), &data).unwrap();
        assert!(fine.withheld().is_none() && fine.failure.is_none());
        let fine = fine.errors(None, 0, 9).unwrap();
        let capture = attempt(&shape(handled(limits)), &data).unwrap();
        let why = capture.withheld().unwrap();
        assert!(why["failure"].is_string(), "{limits}: {why}");
        // The limit must not shorten the list either.
        assert_eq!(why["rejected"], fine["all"], "{limits}");
        let all = capture.errors(None, 0, 9).unwrap();
        assert_eq!(
            (&all["all"], &all["failure"]),
            (&fine["all"], &why["failure"])
        );
    }
}

/// Parcels looked up by route, where the look-up has rules of its own.
#[test]
fn a_lookup_with_its_own_rules_says_which_one_left_a_record_out() {
    let test = |mode: &str, miss: &str, rule: &str| {
        let text = pipeline(&format!(
            "{}{}{}{}",
            source("parcels", &[("id", "string"), ("route", "string")]),
            source("routes", &[("route", "string"), ("stop", "string")]),
            format_args!(
                "  - type: combine\n    name: routed\n    input: {{ p: parcels, r: routes }}\n    config:\n      where: 'p.route == r.route'\n      match: {mode}\n      on_miss: {miss}\n      cxl: |\n        {rule}\n        emit id = p.id\n        emit stop = r.stop\n      propagate_ck: driver\n"
            ),
            sink("out", "routed"),
        ));
        let data = [
            ("parcels", "id,route\n1,A\n2,B\n3,C\n4,none\n"),
            ("routes", "route,stop\nA,x\nA,1\nB,2\nC,3\n"),
        ];
        run(&text, &data).summary(&[]).unwrap()
    };
    // The first route found for parcel 1 is left out, and the second is not.
    let all = test("all", "null_fields", "filter r.stop != \"x\"");
    is(&all, "routed", &[("matched", 3), ("unmatched", 1)]);
    let filtered = test("first", "null_fields", "filter p.id != \"2\"");
    is(
        &filtered,
        "routed",
        &[("matched", 2), ("unmatched", 1), ("left_out", 1)],
    );
    assert_eq!(filtered["stages"][2]["outcomes"][2]["reason"], "filter");
    let either = test("first", "skip", "filter p.id != \"2\"");
    is(&either, "routed", &[("matched", 2), ("left_out", 2)]);
    assert_eq!(either["stages"][2]["outcomes"][1]["reason"], "unstated");
    // Statements need no space after their name and no line of their own.
    for rule in ["filter(p.id != \"2\")", "let a = 1 filter p.id != \"2\""] {
        let either = test("first", "skip", rule);
        is(&either, "routed", &[("matched", 2), ("left_out", 2)]);
        assert_eq!(either["stages"][2]["outcomes"][1]["reason"], "unstated");
    }
}

/// Nested data has fields named after the path to each value.
#[test]
fn a_field_with_a_dot_in_its_name_is_shown_and_used_under_that_name() {
    let nested = "  - type: source\n    name: people\n    config:\n      name: people\n      type: json\n      path: ./people.json\n      options: { format: ndjson }\n      schema:\n        - { name: id, type: int }\n        - { name: addr.city, type: string }\n";
    let draft = pipeline(
        &[
            nested.to_owned(),
            step("marked", "people", "emit note = {\"by\": \"us\"}"),
            sink("sorted", "marked").replace(
                "type: csv,",
                "type: csv, exclude: [note], sort_order: [{ field: addr.city, null_order: drop }],",
            ),
            "  - type: aggregate\n    name: cities\n    input: people\n    config: { group_by: [addr.city], cxl: emit n = count(*) }\n".to_owned(),
            sink("out", "cities"),
        ]
        .concat(),
    );
    // One of them has fields that the schema does not list.
    let data = [(
        "people",
        "{\"id\":1,\"addr\":{\"city\":\"x\",\"geo\":{\"lat\":1}}}\n{\"id\":2,\"addr\":{\"city\":\"x\"}}\n",
    )];
    let capture = run(&draft, &data);
    let all = capture.summary(&[]).unwrap();
    is(&all, "sorted", &[("written", 2)]);
    is(&all, "cities", &[("groups", 1)]);
    for stage in all["stages"].as_array().unwrap() {
        assert_eq!(
            (&stage["seen"], &stage["traced"]),
            (&json!(true), &json!(true))
        );
    }
    let names = |all: &Value, stage: usize| -> Vec<String> {
        let fields = all["stages"][stage]["fields"].as_array().unwrap();
        (fields
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_owned()))
        .collect()
    };
    assert_eq!(names(&all, 1), ["id", "addr.city", "note", "addr.geo.lat"]);
    // CSV can have both a field and one that starts like it.
    let both = |fields: &[(&str, &str)]| {
        let nodes = [source("s", fields), sink("out", "s")].concat();
        attempt(&pipeline(&nodes), &[("s", "a.b,a,a\\c\n1,x,3\n2,y,4\n")])
    };
    let listed = [("a.b", "int"), ("a", "string"), ("a\\c", "int")];
    let all = both(&listed).unwrap().summary(&[]).unwrap();
    is(&all, "out", &[("written", 2)]);
    assert_eq!(names(&all, 0), ["a.b", "a", "a\\c"]);
    // The engine cannot write them if the schema does not say so.
    assert!(matches!(
        both(&[("a", "string")]).err(),
        Some(Refusal::Unwritable)
    ));
}

/// Trips written in order of a time that some of them lack.
#[test]
fn a_record_without_a_value_to_sort_by_is_not_counted_as_written() {
    let draft = |order: &str| {
        pipeline(&format!(
            "{}{}",
            [
                source("trips", &[("id", "string"), ("at", "string")]),
                step(
                    "timed",
                    "trips",
                    "emit left = if at == \"\" then null else at"
                ),
            ]
            .concat(),
            sink("out", "timed").replace(
                "type: csv,",
                &format!("type: csv, sort_order: [{{ field: left, null_order: {order} }}],")
            ),
        ))
    };
    let data = [("trips", "id,at\n1,5\n2,\n3,4\n4,\n")];
    let capture = run(&draft("drop"), &data);
    let all = capture.summary(&[]).unwrap();
    is(&all, "timed", &[("passed", 4)]);
    is(&all, "out", &[("written", 2), ("left_out", 2)]);
    assert_eq!(all["stages"][2]["outcomes"][1]["reason"], "unsorted");
    assert_eq!(all["stages"][2]["seen"], true);
    let rows = capture.rows("out", &[], None, 0, 9).unwrap();
    assert_eq!(rows["rows"][1]["outcome"], "left_out");
    let all = run(&draft("last"), &data).summary(&[]).unwrap();
    is(&all, "out", &[("written", 4)]);
}

/// A count the engine does not share is not vouched for.
#[test]
fn a_total_that_differs_from_the_engines_is_not_presented_as_complete() {
    let row = format!("{{\"id\":1,\"{ROW}\":1,\"{ORIGIN}\":\"a\"}}\n");
    let report = |written: Option<u64>| -> Report {
        let stage = |name: &str, kind: &str, inputs: Value, outputs: Value| {
            json!({
                "name": name, "kind": kind, "inputs": inputs, "outputs": outputs,
                "group_by": [], "leaves": "unstated", "selects": false,
            })
        };
        serde_json::from_value(json!({
            "stages": [
                stage("a", "source", json!([]), json!([{"port": null, "table": 0}])),
                stage("b", "sink", json!([{"stage": "a", "port": null, "lookup": false}]), json!([])),
            ],
            "tables": [row.len()], "stops": [], "columns": [], "files": [],
            "written": written, "together": false, "failure": null,
        }))
        .unwrap()
    };
    for (written, seen) in [(None, true), (Some(1), true), (Some(2), false)] {
        let capture = Capture::within(4 << 20, report(written), row.as_bytes()).unwrap();
        let all = capture.summary(&[]).unwrap();
        assert_eq!(all["stages"][1]["seen"], seen, "{written:?}");
        // A comparison cannot rest on counts that are not complete either.
        let effects = capture.compare(&capture);
        let doubt = json!([{"stage": "b", "change": "uncounted"}]);
        assert_eq!(effects, if seen { json!([]) } else { doubt });
    }
}

/// Only one of two sources names a file for its errors.
#[test]
fn an_error_says_whether_a_run_would_list_it() {
    let text = pipeline(
        &[
            source("a", &[("id", "string"), ("n", "string")]),
            source("b", &[("id", "string"), ("n", "string")]),
            "  - type: merge\n    name: both\n    inputs: [a, b]\n    config: {}\n".into(),
            step("checked", "both", "emit m = n.to_int()"),
            sink("out", "checked"),
        ]
        .concat(),
    )
    .replace(
        "{ strategy: continue }",
        "{ strategy: continue, dlq: { per_source: { a: { path: ./a-errors.csv } } } }",
    );
    let data = [("a", "id,n\n1,x\n2,2\n"), ("b", "id,n\n3,y\n4,z\n")];
    let capture = run(&text, &data);
    let all = capture.summary(&[]).unwrap();
    let checked = &all["stages"][3]["outcomes"][1];
    assert_eq!(
        (&checked["total"], &checked["listed"]),
        (&json!(3), &json!(1))
    );
    let rows = capture.rows("checked", &[], None, 0, 9).unwrap();
    let mut listed: Vec<_> = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| Some((r["cells"][0].as_str()?, r["listed"].as_bool()?)))
        .collect();
    listed.sort();
    assert_eq!(listed, [("1", true), ("3", false), ("4", false)]);
}

#[test]
fn a_grouping_that_filters_does_not_claim_to_know_its_members() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("scans", &[("depot", "string"), ("weight", "int")]),
        "  - type: aggregate\n    name: heavy\n    input: scans\n    config:\n      group_by: [depot]\n      cxl: |\n        filter weight > 1\n        emit n = count(*)\n",
        sink("out", "heavy"),
    ));
    let rule = "filter weight > 1\n        emit n = count(*)";
    for spelled in [
        rule,
        "filter(weight > 1)\n        emit n = count(*)",
        "emit n = count(*) filter weight > 1",
    ] {
        let capture = run(
            &text.replace(rule, spelled),
            &[("scans", "depot,weight\nN,1\nN,2\nN,3\n")],
        );
        let all = capture.summary(&[]).unwrap();
        is(&all, "heavy", &[("groups", 1)]);
        assert_eq!(all["stages"][1]["traced"], false, "{spelled}");
        assert_eq!(all["stages"][1]["selects"], true, "{spelled}");
    }
}

fn step(name: &str, input: &str, cxl: &str) -> String {
    let cxl = cxl.replace('\n', "\n        ");
    format!(
        "  - type: transform\n    name: {name}\n    input: {input}\n    config:\n      cxl: |\n        {cxl}\n"
    )
}

/// The engine gives a step that reads a split by its bare name the branch that
/// has the step's name, or the records a Cull removes.
#[test]
fn a_bare_name_reads_what_the_engine_gives_it() {
    let route = "  - type: route\n    name: r\n    input: a\n    config:\n      mode: exclusive\n      conditions: { high: 'v > 2' }\n      default: low\n";
    let cull = "  - type: cull\n    name: r\n    input: a\n    config:\n      partition_by: [k]\n      removed_to: high\n      rules: [{ name: big, drop_group_when: 'max(v) > 2' }]\n";
    let look = |from: &str| {
        format!(
            "  - type: combine\n    name: high\n    input: {{ l: {from}, f: b }}\n    config:\n      where: 'l.k == f.k'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        emit k = l.k\n        emit w = f.v\n      propagate_ck: driver\n"
        )
    };
    let join = |from: &str| {
        format!(
            "  - type: merge\n    name: high\n    inputs: [{from}, b]\n    config: {{ mode: concat }}\n"
        )
    };
    let inputs = [("a", "k,v\n1,1\n2,2\n3,3\n4,4\n5,5\n"), ("b", "k,v\n3,9\n")];
    let table = |name: &str| source(name, &[("k", "string"), ("v", "int")]);
    let test = |split: &str, reader: &str| {
        let other = if split == route { "r.low" } else { "r" };
        let nodes = [
            table("a"),
            table("b"),
            split.into(),
            reader.into(),
            sink("rest", other),
            sink("b_out", "b"),
        ];
        let capture = run(&pipeline(&nodes.concat()), &inputs);
        let all = capture.summary(&[]).unwrap();
        assert!(
            all["stages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["seen"] == true),
            "{all:#}"
        );
        (capture, all)
    };
    for split in [route, cull] {
        for make in [
            &(|from: &str| sink("high", from)) as &dyn Fn(&str) -> String,
            &|from: &str| step("high", from, "emit k = k") + &sink("out", "high"),
            &|from: &str| look(from) + &sink("out", "high"),
            &|from: &str| join(from) + &sink("out", "high"),
        ] {
            let (bare, short) = test(split, &make("r"));
            let (named, long) = test(split, &make("r.high"));
            assert_eq!(short, long);
            assert_eq!(bare.compare(&named), json!([]));
        }
        let (_, all) = test(split, &sink("high", "r"));
        is(&all, "high", &[("written", 3)]);
        is(&all, "rest", &[("written", 2)]);
    }
    // The main output of a Cull has a name too.
    let (_, all) = test(cull, &(sink("high", "r") + &sink("kept", "r.main")));
    is(&all, "kept", &[("written", 2)]);
}

/// Visits sent two ways, joined again, then checked.
#[test]
fn an_error_is_not_counted_for_another_copy_of_its_record() {
    let draft = |check: &str| {
        listed(&pipeline(&format!(
            "{}{}{}{}{}{}",
            source("visits", &[("id", "string"), ("minutes", "string")]),
            step("a", "visits", "emit way = \"a\""),
            step("b", "visits", "emit way = \"b\""),
            "  - type: merge\n    name: both\n    inputs: [a, b]\n    config: {}\n",
            step("checked", "both", check),
            sink("out", "checked"),
        )))
    };
    // One copy of the record fails, and the other is left out by the rule.
    let one = draft("filter way == \"a\"\nemit m = minutes.to_int()");
    let data = [("visits", "id,minutes\n1,long\n")];
    let all = run(&one, &data).summary(&[]).unwrap();
    let checked = &all["stages"][4];
    assert_eq!(checked["name"], "checked");
    assert_eq!(all["errors"], 1);
    assert_eq!(checked["seen"], false, "{checked}");
    assert!(
        counts(&all, "checked").iter().all(|(_, n)| *n == 0),
        "{checked}"
    );

    // Both copies fail in the same way, so nothing is uncertain.
    let both = draft("emit m = minutes.to_int()");
    let all = run(&both, &data).summary(&[]).unwrap();
    assert_eq!(all["errors"], 2);
    assert_eq!(all["stages"][4]["seen"], true);
    let stopped: u64 = counts(&all, "checked").iter().map(|(_, n)| n).sum();
    assert_eq!(stopped, 2);

    // Neither fails.
    let none = draft("filter way == \"c\"");
    let all = run(&none, &data).summary(&[]).unwrap();
    is(&all, "checked", &[("passed", 0), ("left_out", 2)]);
}

#[test]
fn an_error_after_a_group_is_not_called_a_rule() {
    let text = listed(&pipeline(&format!(
        "{}{}{}{}",
        source("visits", &[("ward", "string"), ("minutes", "string")]),
        "  - type: aggregate\n    name: wards\n    input: visits\n    config:\n      group_by: [ward]\n      cxl: |\n        emit ward = ward\n        emit n = count(*)\n",
        step(
            "checked",
            "wards",
            "filter ward != \"z\"\nemit m = ward.to_int()"
        ),
        sink("out", "checked"),
    )));
    let all = run(&text, &[("visits", "ward,minutes\nx,1\ny,2\nz,3\n")])
        .summary(&[])
        .unwrap();
    assert_eq!(all["errors"], 2);
    let checked = &all["stages"][2];
    let left: u64 = counts(&all, "checked")
        .iter()
        .filter(|(key, _)| key == "left_out")
        .map(|(_, n)| n)
        .sum();
    assert!(checked["seen"] == false || left == 1, "{checked}");
}

/// Everything a record became is shown, not only what follows the stage asked
/// about.
#[test]
fn records_are_followed_to_other_branches() {
    let text = pipeline(&format!(
        "{}{}{}{}",
        source("visits", &[("id", "string")]),
        step("late", "visits", "filter id == \"3\""),
        sink("some", "late"),
        sink("all", "visits"),
    ));
    let capture = run(&text, &[("visits", "id\n1\n2\n3\n")]);
    let shown = |key: &str| {
        let only = [clause(json!({"stage": "late", "outcome": key}))];
        capture.summary(&only).unwrap()
    };
    is(&shown("left_out"), "all", &[("written", 2)]);
    is(&shown("left_out"), "some", &[("written", 0)]);
    is(&shown("passed"), "all", &[("written", 1)]);

    // A record can also go around a step that its copies pass through.
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        source("visits", &[("id", "string")]),
        "  - type: cull\n    name: large\n    input: visits\n    config:\n      partition_by: [id]\n      removed_to: gone\n      rules:\n        - name: any\n          drop_group_when: 'count(*) > 0'\n",
        "  - type: merge\n    name: both\n    inputs: [visits, large]\n    config: {}\n",
        sink("all", "both"),
        sink("gone", "large.gone"),
    ));
    let capture = run(&text, &[("visits", "id\n1\n2\n")]);
    let only = [clause(json!({"stage": "all", "record": 0}))];
    let one = capture.summary(&only).unwrap();
    is(&one, "large", &[("passed", 0), ("to:gone", 1)]);
    is(&one, "gone", &[("written", 1)]);

    // A split that sends a record both ways.
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        source("visits", &[("id", "string")]),
        "  - type: route\n    name: ways\n    input: visits\n    config:\n      mode: inclusive\n      conditions: { low: 'id != \"3\"', high: 'id != \"1\"' }\n      default: rest\n",
        step("kept", "ways.low", "filter id == \"2\""),
        sink("one", "kept"),
        sink("two", "ways.high"),
    ));
    let capture = run(&text, &[("visits", "id\n1\n2\n3\n")]);
    let only = [clause(json!({"stage": "ways", "outcome": "to:low"}))];
    let low = capture.summary(&only).unwrap();
    is(
        &low,
        "ways",
        &[("to:low", 2), ("to:high", 0), ("to:rest", 0)],
    );
    is(&low, "one", &[("written", 1)]);
    is(&low, "two", &[("written", 1)]);
    let only = [clause(json!({"stage": "one", "outcome": "written"}))];
    let kept = capture.summary(&only).unwrap();
    is(
        &kept,
        "ways",
        &[("to:low", 1), ("to:high", 1), ("to:rest", 0)],
    );
    is(&kept, "two", &[("written", 1)]);

    // Two copies of a record reach the split, which does not say which of them
    // it sent where. The other branch cannot be answered from either side.
    let text = pipeline(&format!(
        "{}{}{}{}{}{}",
        source("visits", &[("id", "string")]),
        step("again", "visits", "emit id = id"),
        "  - type: merge\n    name: both\n    inputs: [visits, again]\n    config: {}\n",
        "  - type: route\n    name: ways\n    input: both\n    config:\n      mode: inclusive\n      conditions: { low: 'id != \"3\"', high: 'id != \"1\"' }\n      default: rest\n",
        sink("one", "ways.low"),
        sink("two", "ways.high"),
    ));
    let capture = run(&text, &[("visits", "id\n1\n2\n3\n")]);
    for (stage, outcome) in [("ways", "to:low"), ("one", "written")] {
        let only = [clause(json!({"stage": stage, "outcome": outcome}))];
        let summary = capture.summary(&only).unwrap();
        let stages = summary["stages"].as_array().unwrap();
        let two = stages.iter().find(|s| s["name"] == "two").unwrap();
        assert_eq!(two["followed"], json!(false), "{stage}: {two:#}");
    }
}

/// A bus trip with a driver and a depot, looked up in one step. The engine
/// applies `on_miss` to the last look-up only, and drops a record that misses an
/// earlier one.
#[test]
fn a_lookup_in_several_inputs_does_not_say_which_records_matched() {
    let trips = |miss: &str| {
        let text = pipeline(&format!(
            "{}{}{}{}{}",
            source(
                "trips",
                &[("id", "string"), ("driver", "string"), ("depot", "string")]
            ),
            source("drivers", &[("driver", "string"), ("name", "string")]),
            source("depots", &[("depot", "string"), ("town", "string")]),
            format_args!(
                "  - type: combine\n    name: full\n    input: {{ t: trips, d: drivers, p: depots }}\n    config:\n      where: 't.driver == d.driver and t.depot == p.depot'\n      match: first\n      on_miss: {miss}\n      cxl: |\n        emit id = t.id\n        emit name = d.name\n        emit town = p.town\n      propagate_ck: driver\n"
            ),
            sink("report", "full"),
        ));
        let data = [
            ("trips", "id,driver,depot\n1,a,x\n2,a,-\n3,-,x\n4,-,-\n"),
            ("drivers", "driver,name\na,Ann\n"),
            ("depots", "depot,town\nx,Hull\n"),
        ];
        run(&text, &data).summary(&[]).unwrap()
    };
    let kept = trips("null_fields");
    is(&kept, "full", &[("passed", 2), ("left_out", 2)]);
    assert_eq!(kept["stages"][3]["outcomes"][1]["reason"], "no_match");
    is(&kept, "report", &[("written", 2)]);
    // One of the two that went on found no depot, and nothing says which.
    assert_eq!(kept["ends"], ends(4, 2, 0, 0, false));
    assert_eq!(kept["stages"][3]["unsaid"], true);
    for journey in kept["journeys"]["list"].as_array().unwrap() {
        assert_eq!(journey["sure"], false);
    }
    let strict = trips("skip");
    is(&strict, "full", &[("passed", 1), ("left_out", 3)]);
    assert_eq!(strict["ends"], ends(4, 1, 0, 0, true));
}

/// The engine opens an output's file under one name and looks for it under the
/// other, so a real run would not write what arrives at the step.
#[test]
fn a_source_or_output_with_two_names_is_refused() {
    let whole = pipeline(&(source("a", &[("id", "string")]) + &sink("out", "a")));
    let data = [("a", "id\n1\n")];
    assert!(attempt(&whole, &data).is_ok());
    for name in ["out", "a"] {
        // The last place that gives the name is the one in the `config`.
        let inner = format!("name: {name}");
        let at = whole.rfind(&inner).unwrap();
        let text = format!("{}name: other{}", &whole[..at], &whole[at + inner.len()..]);
        match attempt(&text, &data) {
            Err(Refusal::Names(stage)) => assert_eq!(stage, name),
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("{name} was tested"),
        }
    }
}

/// The engine has no count while a source is read, and the attached outputs make
/// it finish reading first.
#[test]
fn a_stage_that_reads_the_count_of_its_source_is_refused() {
    let data = [("a", "id,v\n1,5\n2,6\n")];
    let refused = |nodes: &str| {
        let text = pipeline(&[&source("a", &[("id", "string"), ("v", "int")]), nodes].concat());
        match attempt(&text, &data) {
            Err(Refusal::SourceCount(stage)) => Some(stage),
            Err(other) => panic!("{other:?}"),
            Ok(_) => None,
        }
    };
    let after = |cxl: &str| refused(&(step("s", "a", cxl) + &sink("out", "s")));
    let named = Some("s".to_owned());
    assert_eq!(after("emit n = $source.count"), named);
    assert_eq!(after("filter v > 1 or $source.count > 1"), named);
    assert_eq!(after("emit n = $source.row # $source.count"), None);
    assert_eq!(after("emit n = \"$source.count\""), None);
    let route = "  - type: route\n    name: s\n    input: a\n    config: { mode: exclusive, conditions: { one: '$source.count == 1' }, default: rest }\n";
    let outs = sink("one", "s.one") + &sink("rest", "s.rest");
    assert_eq!(refused(&(route.to_owned() + &outs)), named);
}

#[test]
fn rules_read_the_file_name_the_pipeline_states() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("visits", &[("id", "string")]),
        step("mine", "visits", "filter $source.file == \"./visits.csv\""),
        sink("out", "mine"),
    ));
    let data = [("visits", "id\n1\n2\n")];
    is(
        &run(&text, &data).summary(&[]).unwrap(),
        "out",
        &[("written", 2)],
    );
}

/// What the records of a stage are called, in the order it had them.
fn called(capture: &Capture, stage: &str) -> Vec<String> {
    let page = capture.rows(stage, &[], None, 0, 99).unwrap();
    let from = |row: &Value| {
        let (of, number) = (&row["from"]["of"], &row["from"]["number"]);
        format!("{} {number}", of.as_str().unwrap())
    };
    page["rows"].as_array().unwrap().iter().map(from).collect()
}

#[test]
fn a_record_has_one_number_at_every_step() {
    let text = pipeline(&format!(
        "{}{}{}{}{}{}",
        source("visits", &[("shop", "string"), ("n", "string")]),
        step("few", "visits", "filter n != \"0\""),
        step("sized", "few", "emit shop = shop\nemit n = n.to_int()"),
        sink("all", "sized"),
        "  - type: aggregate\n    name: totals\n    input: sized\n    config:\n      group_by: [shop]\n      cxl: |\n        emit shop = shop\n        emit total = sum(n)\n",
        step("big", "totals", "filter total > 5") + &sink("out", "big"),
    ));
    let data = [("visits", "shop,n\na,0\na,1\nb,x\nb,9\n")];
    let capture = run(&text, &data);
    assert_eq!(
        called(&capture, "few")[1..],
        ["visits 2", "visits 3", "visits 4"]
    );
    assert_eq!(called(&capture, "all"), ["visits 2", "visits 4"]);
    let failed = &capture.errors(None, 0, 9).unwrap()["rows"][0];
    assert_eq!(
        (&failed["origin"], &failed["row"]),
        (&json!("visits"), &json!(3))
    );
    // A group keeps its place among the groups behind the grouping.
    let groups = capture.rows("totals", &[], None, 0, 9).unwrap();
    let b = groups["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|r| r["cells"][0] == "b");
    let b = format!("totals {}", b.unwrap() + 1);
    assert_eq!(called(&capture, "out"), [b]);
}

#[test]
fn records_of_several_files_have_numbers_of_their_own() {
    let files = [upload("b.csv", "id\n3\n"), upload("a.csv", "id\n1\n2\n")];
    let text = found_by("glob: ./*.csv");
    let capture = given(
        MAX_RECORDS,
        &text,
        [("visits".to_owned(), files.to_vec())].into(),
    );
    assert_eq!(
        called(&capture.unwrap(), "out"),
        ["visits 1", "visits 2", "visits 3"]
    );
}

/// A source with these settings in place of its path, and rules that keep the
/// name of the file each record came from.
fn found_by(settings: &str) -> String {
    let text = pipeline(&format!(
        "{}{}{}",
        source("visits", &[("id", "string")]).replace("path: ./visits.csv", settings),
        step(
            "mine",
            "visits",
            "emit id = id\nemit from = $source.file\nemit row = $source.row"
        ),
        sink("out", "mine"),
    ));
    assert!(text.contains(settings));
    text
}

/// The files that records of a run came from, in the order it read them.
fn read_from(text: &str, files: &[Upload]) -> Result<Vec<String>, Refusal> {
    let capture = given(
        MAX_RECORDS,
        text,
        [("visits".to_owned(), files.to_vec())].into(),
    )?;
    assert_eq!(capture.failure, None);
    let page = capture.rows("mine", &[], None, 0, 99).unwrap();
    let from = |row: &Value| row["cells"][1].as_str().unwrap().to_owned();
    let mut read: Vec<_> = page["rows"].as_array().unwrap().iter().map(from).collect();
    read.dedup();
    Ok(read)
}

#[test]
fn a_source_reads_every_file_that_its_pattern_finds() {
    let files = [
        upload("may_2.csv", "id\n3\n"),
        upload("may_1.csv", "id\n1\n2\n"),
        upload("june_1.csv", "id\n4\n"),
    ];
    for (settings, read) in [
        ("glob: ./in/may_*.csv", ["in/may_1.csv", "in/may_2.csv"]),
        (
            "glob: 'in/*/may_?.csv'",
            ["in/x/may_1.csv", "in/x/may_2.csv"],
        ),
        (
            "regex: 'in/may_\\d+\\.csv$'",
            ["./in/may_1.csv", "./in/may_2.csv"],
        ),
        (
            "glob: '*.csv'\n      exclude: ['june*']",
            ["may_1.csv", "may_2.csv"],
        ),
        (
            "paths: [./b/may_2.csv, ./a/may_1.csv]",
            ["./a/may_1.csv", "./b/may_2.csv"],
        ),
        (
            "glob: /mnt/share/in/may_*.csv",
            ["/mnt/share/in/may_1.csv", "/mnt/share/in/may_2.csv"],
        ),
        (
            "glob: /mnt/share/in/*.csv\n      exclude: [/mnt/share/in/june*]",
            ["/mnt/share/in/may_1.csv", "/mnt/share/in/may_2.csv"],
        ),
        (
            "glob: ../in/may_*.csv",
            ["../in/may_1.csv", "../in/may_2.csv"],
        ),
        (
            "glob: 'Z:\\in\\may_*.csv'",
            ["Z:\\in\\may_1.csv", "Z:\\in\\may_2.csv"],
        ),
        (
            "glob: '\\\\files\\daily in\\*.csv'\n      exclude: [june*]",
            [
                "\\\\files\\daily in\\may_1.csv",
                "\\\\files\\daily in\\may_2.csv",
            ],
        ),
        ("glob: 'in\\may_*.csv'", ["in/may_1.csv", "in/may_2.csv"]),
        (
            "paths: [/mnt/b/may_2.csv, /mnt/a/may_1.csv]",
            ["/mnt/a/may_1.csv", "/mnt/b/may_2.csv"],
        ),
    ] {
        assert_eq!(
            read_from(&found_by(settings), &files).unwrap(),
            read,
            "{settings}"
        );
    }
}

#[test]
fn each_file_goes_to_a_folder_in_which_its_pattern_reads_it() {
    let files = [upload("a.csv", "id\n1\n"), upload("b.csv", "id\n2\n3\n")];
    for (settings, read) in [
        (
            r"regex: '(north/a|south/b)\.csv$'",
            ["./north/a.csv", "./south/b.csv"],
        ),
        (
            r"regex: 'in/a\.csv|out/b\.csv'",
            ["./in/a.csv", "./out/b.csv"],
        ),
        (r"regex: '\p{L}+/[ab]\.csv$'", ["./x/a.csv", "./x/b.csv"]),
        (r"regex: '/[ab]\.csv$'", ["./a.csv", "./b.csv"]),
        (
            "regex: '[[:alpha:]]+/[ab]\\.csv$'",
            ["./x/a.csv", "./x/b.csv"],
        ),
        (
            r"regex: 'in/[^\w]/[ab]\.csv$'",
            ["./in/-/a.csv", "./in/-/b.csv"],
        ),
        ("glob: 'in/[]x]/*.csv'", ["in/x/a.csv", "in/x/b.csv"]),
        ("glob: 'in/[!]]/*.csv'", ["in/x/a.csv", "in/x/b.csv"]),
        (
            "glob: './in/*/*.csv'\n      exclude: ['**/x/**']",
            ["in/a/a.csv", "in/a/b.csv"],
        ),
        (
            "regex: '(north/a|south/b)\\.csv$'\n      files: { sort_by: name, take_first: 5 }",
            ["./north/a.csv", "./south/b.csv"],
        ),
    ] {
        assert_eq!(
            read_from(&found_by(settings), &files).unwrap(),
            read,
            "{settings}"
        );
    }
}

#[test]
fn paths_on_a_drive_never_reach_the_disk_of_the_server() {
    let drive = std::env::temp_dir().join(format!("klinx-drive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&drive).unwrap();
    std::fs::write(drive.join("a.csv"), "id\n7\n8\n9\n").unwrap();
    let at = |name: &str| format!("path: {}/{name}", drive.display());
    let text = pipeline(&(source("a", &[("id", "string")]) + &sink("out", "a")))
        .replace("path: ./a.csv", &at("a.csv"))
        .replace("path: ./out.csv", &at("new/out.csv"))
        .replace(
            "{ strategy: continue }",
            &format!("{{ strategy: continue, dlq: {{ {} }} }}", at("e.csv")),
        );
    let result = attempt(&text, &[("a", "id\n1\n")]).unwrap();
    is(&result.summary(&[]).unwrap(), "out", &[("written", 1)]);
    let left: Vec<_> = std::fs::read_dir(&drive).unwrap().collect();
    let count = left.len();
    std::fs::remove_dir_all(&drive).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn rules_can_take_the_name_out_of_a_windows_path() {
    let text = found_by("glob: 'Z:\\in\\*.csv'")
        .replace(
            "emit from = $source.file",
            "let whole = $source.file\n        emit from = whole\n        emit name = whole.file_name()\n        emit folder = whole.parent_name()\n        emit way = whole.parent()",
        )
        .replace("path: ./out.csv", "path: 'Z:\\out\\{source_file}.csv'");
    let files = [upload("a.csv", "id\n1\n")];
    let given = given(
        MAX_RECORDS,
        &text,
        [("visits".into(), files.to_vec())].into(),
    )
    .unwrap();
    assert_eq!(given.failure, None);
    let rows = given.rows("mine", &[], None, 0, 9).unwrap();
    let cells = rows["rows"][0]["cells"].as_array().unwrap();
    assert!(cells.contains(&json!("Z:\\in\\a.csv")), "{cells:?}");
    for part in ["a.csv", "in", "Z:\\in"] {
        assert!(cells.contains(&json!(part)), "{cells:?}");
    }
}

#[test]
fn a_test_says_when_an_output_would_replace_its_input_on_a_drive() {
    let text = pipeline(&(source("a", &[("id", "string")]) + &sink("out", "a")))
        .replace("path: ./a.csv", "path: /mnt/x/a.csv")
        .replace("path: ./out.csv", "path: /mnt/x/a.csv, if_exists: error");
    let result = attempt(&text, &[("a", "id\n1\n")]).unwrap();
    let told = result.summary(&[]).unwrap().to_string();
    assert!(told.contains("/mnt/x/a.csv"), "{told}");
    assert!(!told.contains("klinx_tap"), "{told}");
}

#[test]
fn files_are_chosen_by_age_and_size_as_a_run_would() {
    let day = 24 * 60 * 60 * 1000;
    let mut files = [
        upload("a.csv", "id\n1\n"),
        upload("b.csv", "id\n2\n"),
        upload("c.csv", "id\n3\n4\n5\n6\n"),
    ];
    for (file, at) in files.iter_mut().zip([20_002, 20_001, 20_000]) {
        file.modified = Some(at * day);
    }
    for (more, read) in [
        (
            "files: { sort_by: modified }",
            vec!["c.csv", "b.csv", "a.csv"],
        ),
        ("files: { sort_by: modified, take_last: 1 }", vec!["a.csv"]),
        ("max_size: 6B", vec!["a.csv", "b.csv"]),
    ] {
        let text = found_by(&format!("glob: '*.csv'\n      {more}"));
        assert_eq!(read_from(&text, &files).unwrap(), read, "{more}");
    }
}

/// Whether another run may read other files than this one: because the folder is
/// guessed, by where it starts, or by an age.
fn doubts(text: &str, files: &[Upload]) -> [bool; 3] {
    let request = Request {
        text: text.into(),
        inputs: [("visits".to_owned(), files.to_vec())].into(),
        schemas: Default::default(),
        channel: None,
    };
    let (report, _) = conduct(|pass| apart(MAX_RECORDS, pass, &request))
        .unwrap()
        .unwrap();
    let read = &report.inputs[0];
    [read.guessed, read.by_start, read.tied]
}

/// An `exclude` is held against a path that begins with the folder of the
/// pipeline as it was typed.
#[test]
fn a_test_says_when_an_exclude_goes_by_where_a_run_starts() {
    let files = [upload("old_a.csv", "id\n1\n"), upload("b.csv", "id\n2\n")];
    let all = "glob: './in/*.csv'";
    let listed = "paths: [./in/old_a.csv, ./in/b.csv]";
    for (reads, more, by_start) in [
        (all, "exclude: ['in/old_*']", true),
        (listed, "exclude: ['./in/old_*']", true),
        // This one rules out nothing, wherever a run starts.
        (all, "exclude: ['./in/old_*']", false),
        (all, "exclude: ['**/in/old_*']", false),
        (listed, "exclude: ['**/old_*']", false),
        (all, "exclude: ['other/**']", false),
        (all, "files: { sort_by: name }", false),
        // The place of a file on a drive is the same for each run.
        ("glob: /mnt/in/*.csv", "exclude: ['/mnt/in/old_*']", false),
        (r"glob: 'Z:\in\*.csv'", "exclude: ['Z:/in/old_*']", false),
        ("glob: '../in/*.csv'", "exclude: ['../in/old_*']", true),
    ] {
        let text = found_by(&format!("{reads}\n      {more}"));
        assert_eq!(
            doubts(&text, &files),
            [false, by_start, false],
            "{reads} {more}"
        );
    }
}

/// The engine finds no file for a `regex` when the pipeline is typed as a bare
/// file name, so where it does find some depends on how a run is started.
#[test]
fn a_test_says_that_a_regex_goes_by_how_a_run_is_started() {
    let files = [upload("a.csv", "id\n1\n")];
    for reads in [r"regex: '^\./a\.csv$'", r"regex: 'in/a\.csv$'"] {
        let [_, by_start, tied] = doubts(&found_by(reads), &files);
        assert!(by_start && !tied, "{reads}");
    }
}

#[test]
fn a_test_says_when_two_files_are_the_same_age_for_a_browser() {
    let mut files = [upload("a.csv", "id\n1\n"), upload("b.csv", "id\n2\n")];
    files[0].modified = Some(1_000);
    for (other, tied) in [(1_000, true), (1_001, false)] {
        files[1].modified = Some(other);
        for (sort, by_age) in [("modified", true), ("name", false)] {
            let text = found_by(&format!(
                "glob: '*.csv'\n      files: {{ sort_by: {sort} }}"
            ));
            let expected = [false, false, tied && by_age];
            assert_eq!(doubts(&text, &files), expected, "{sort} {other}");
        }
    }
}

#[test]
fn a_test_does_not_make_up_the_age_of_a_file() {
    let undated = [upload("a.csv", "id\n1\n")];
    for more in [
        "modified_after: 1h",
        "modified_before: 2020-01-01T00:00:00Z",
    ] {
        let refused = read_from(&found_by(&format!("glob: '*.csv'\n      {more}")), &undated);
        assert!(
            matches!(
                &refused,
                Err(Refusal::Files {
                    why: Unfit::Age,
                    ..
                })
            ),
            "{more}: {refused:?}"
        );
    }
    // One file is in order however old it is.
    let one = found_by("glob: '*.csv'\n      files: { sort_by: modified }");
    assert_eq!(read_from(&one, &undated).unwrap(), ["a.csv"]);
}

#[test]
fn a_source_that_counts_the_age_of_its_files_can_end_differently_later() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let mut file = upload("a.csv", "id\n1\n");
    file.modified = Some(now.unwrap().as_millis() as u64 - 600_000);
    for (more, later) in [
        ("modified_after: 1h", true),
        ("modified_after: 2020-01-01T00:00:00Z", false),
        ("max_size: 1KB", false),
    ] {
        let text = found_by(&format!("glob: '*.csv'\n      {more}"));
        let result = given(
            MAX_RECORDS,
            &text,
            [("visits".into(), vec![file.clone()])].into(),
        )
        .unwrap();
        let summary = result.summary(&[]).unwrap();
        assert_eq!(summary["stages"][0]["by_time"], later, "{more}");
    }
}

#[test]
fn a_file_that_a_source_lists_twice_is_read_twice() {
    let text = found_by("paths: [./in/a.csv, in/a.csv]");
    let capture = given(
        MAX_RECORDS,
        &text,
        [("visits".to_owned(), vec![upload("a.csv", "id\n1\n")])].into(),
    )
    .unwrap();
    is(&capture.summary(&[]).unwrap(), "out", &[("written", 2)]);
}

#[test]
fn files_that_a_source_would_not_read_are_refused() {
    let two = [upload("a.csv", "id\n1\n"), upload("b.csv", "id\n2\n")];
    for (settings, expected) in [
        ("path: ./visits.csv", Unfit::Several),
        (
            "paths: [./a.csv, ./c.csv]",
            Unfit::Missing(vec!["c.csv".into()]),
        ),
        (
            "paths: [./x/a.csv, ./y/a.csv]",
            Unfit::Alike("a.csv".into()),
        ),
        ("glob: './*.txt'", Unfit::None),
        ("regex: 'c\\.csv'", Unfit::Folder),
        ("glob: './*/c.csv'", Unfit::Folder),
        (r"regex: 'Z:/in/[ab]\.csv'", Unfit::Outside),
        (r"regex: '^[A-Z]:[\\/]in[\\/].*\.csv$'", Unfit::Outside),
        (r"regex: '\\\\files\\in\\[ab]\.csv'", Unfit::Outside),
        (
            "glob: '*.csv'\n      files: { sort_by: created }",
            Unfit::Created,
        ),
    ] {
        match read_from(&found_by(settings), &two) {
            Err(Refusal::Files { stage, why }) => {
                assert_eq!((stage.as_str(), why), ("visits", expected), "{settings}");
            }
            Err(other) => panic!("{settings}: {other:?}"),
            Ok(read) => panic!("{settings}: {read:?}"),
        }
    }
}

/// The engine reads the smaller of two unrelated files first. How many records
/// it has read by then decides whether an error passes the limit.
#[test]
fn an_error_limit_is_reached_when_a_real_run_would_reach_it() {
    let text = pipeline(&format!(
        "{}{}{}{}{}",
        source("small", &[("n", "string")]),
        source("large", &[("n", "string")]),
        "  - type: aggregate\n    name: totals\n    input: small\n    config:\n      group_by: [n]\n      cxl: |\n        emit n = n\n        emit total = sum(n.to_int())\n",
        sink("rest", "large"),
        sink("sums", "totals"),
    ))
    .replace(
        "{ strategy: continue }",
        "{ strategy: continue, dlq: { path: ./e.csv, max_rate: 0.3, min_records: 1 } }",
    );
    let many = format!("n\n{}", "1\n".repeat(20));
    let data = [("small", "n\n1\nbad\n"), ("large", many.as_str())];
    let failed = attempt(&text, &data).unwrap().failure;
    assert!(failed.is_some_and(|f| f.contains("1/2 records")));
}

#[test]
fn a_look_up_that_fails_for_one_match_of_several_says_so() {
    let text = pipeline(&format!(
        "{}{}{}{}",
        source("loans", &[("isbn", "string"), ("card", "string")]),
        source("members", &[("card", "string"), ("since", "string")]),
        "  - type: combine\n    name: joined\n    input: { loans: loans, members: members }\n    config:\n      where: 'loans.card == members.card'\n      match: all\n      on_miss: null_fields\n      cxl: |\n        emit isbn = loans.isbn\n        emit since = members.since.to_date(\"%Y-%m-%d\")\n      propagate_ck: driver\n",
        sink("report", "joined"),
    ));
    let known = |members: &str| {
        let data = [("loans", "isbn,card\n1,7\n2,8\n"), ("members", members)];
        let summary = run(&text, &data).summary(&[]).unwrap();
        let stages = summary["stages"].as_array().unwrap();
        let joined = stages.iter().find(|s| s["name"] == "joined").unwrap();
        joined["seen"].as_bool().unwrap()
    };
    assert!(known("card,since\n7,2020-01-01\n8,2020-01-01\n"));
    // Nothing of the second loan is left, so its error is counted.
    assert!(known("card,since\n7,2020-01-01\n8,long ago\n"));
    // The first loan passes with one member and fails with the other.
    assert!(!known(
        "card,since\n7,2020-01-01\n7,long ago\n8,2020-01-01\n"
    ));
}

/// The engine writes the parts of a split output itself.
#[test]
fn a_split_output_needs_no_folder_and_can_still_fail() {
    let draft = |split: &str| {
        pipeline(&format!(
            "{}  - type: sink\n    name: parts\n    input: visits\n    config: {{ name: parts, type: csv, path: ./output/parts.csv, split: {split} }}\n",
            source("visits", &[("id", "string"), ("day", "string")]),
        ))
    };
    let data = [("visits", "id,day\n1,a\n2,a\n3,b\n")];
    let named = "{ max_records: 2, naming: 'part_{stem}_{seq:02}.{ext}' }";
    let capture = run(&draft(named), &data);
    is(&capture.summary(&[]).unwrap(), "parts", &[("written", 3)]);
    let strict = "{ max_records: 1, group_key: day, oversize_group: error }";
    let failure = attempt(&draft(strict), &data).unwrap().failure.unwrap();
    let place = std::env::temp_dir();
    assert!(!failure.contains(place.to_str().unwrap()), "{failure}");
}

/// The name of a source file fills in part of an output's path, and "..csv"
/// without its ending is "..". Nothing may be made outside for it.
#[test]
fn a_path_that_leaves_the_private_directory_makes_nothing() {
    for more in ["", ", split: { max_records: 1 }"] {
        // Above the worker's own directory, and named like no other test's.
        let name = format!("klinx-outside-{}", uuid::Uuid::new_v4());
        let text = pipeline(&format!(
            "{}  - type: sink\n    name: out\n    input: a\n    config: {{ name: out, type: csv, path: './{{source_file}}/{name}/o.csv'{more} }}\n",
            source("a", &[("id", "string")]).replace("path: ./a.csv", "paths: ['./...csv']"),
        ));
        let failure = attempt(&text, &[("a", "id\n1\n2\n")]).unwrap().failure;
        let made = std::env::temp_dir().join(name);
        assert!(!made.exists(), "{made:?}");
        assert!(
            failure.as_ref().is_some_and(|f| f.contains("traversal")),
            "{failure:?}"
        );
    }
}

/// A part can go to a folder above only if its naming rule says so.
#[test]
fn a_naming_rule_that_leaves_the_private_directory_writes_nothing() {
    let name = format!("klinx-outside-{}", uuid::Uuid::new_v4());
    let text = pipeline(&format!(
        "{}  - type: sink\n    name: out\n    input: a\n    config: {{ name: out, type: csv, path: ./o.csv, split: {{ max_records: 1, naming: '../{name}_{{seq:02}}.{{ext}}' }} }}\n",
        source("a", &[("id", "string")]),
    ));
    let result = attempt(&text, &[("a", "id\n1\n2\n")]);
    let left = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(&name)
        })
        .count();
    assert_eq!(left, 0);
    assert!(!matches!(&result, Ok(run) if run.failure.is_none()));
}

/// Which files a run writes is known only once it does. The command line
/// refuses each of these at that point.
#[test]
fn files_of_a_run_that_get_in_each_others_way_fail_it() {
    let rows = "id,n\n1,1\n2,2\n3,x\n";
    let failure = |errors: &str, outputs: &[(&str, &str)]| {
        let mut nodes = source("visits", &[("id", "string"), ("n", "string")]);
        nodes += "  - type: transform\n    name: number\n    input: visits\n    config: { cxl: 'emit m = n.to_int()' }\n";
        for (index, (path, more)) in outputs.iter().enumerate() {
            nodes += &format!(
                "  - type: sink\n    name: o{index}\n    input: number\n    config: {{ name: o{index}, type: csv, path: '{path}'{more} }}\n"
            );
        }
        let text = format!(
            "pipeline: {{ name: t }}\nerror_handling: {{ strategy: continue, dlq: {{ path: '{errors}' }} }}\nnodes:\n{nodes}"
        );
        attempt(&text, &[("visits", rows)]).unwrap().failure
    };
    let fails = |errors: &str, outputs: &[(&str, &str)], why: &str| {
        let found = failure(errors, outputs);
        assert!(
            found.as_ref().is_some_and(|f| f.contains(why)),
            "{errors} {outputs:?}: {found:?}"
        );
    };
    let split = ", split: { max_records: 1 }";
    let part = ", split: { max_records: 1, naming: 'part_{seq:04}.{ext}' }";
    let clash = "output destination collision";
    fails("./e.csv", &[("./x.csv", part), ("./y.csv", part)], clash);
    fails(
        "./e.csv",
        &[("./x.csv", split), ("./x_0002.csv", "")],
        clash,
    );
    fails("./x_0001.csv", &[("./x.csv", split)], clash);
    // The third part is never started.
    let apart = [("./x.csv", split), ("./x_0003.csv", "")];
    assert_eq!(failure("./e.csv", &apart), None);
    let numbered =
        ", if_exists: unique_suffix, split: { max_records: 1, naming: 'part_{seq:04}.{ext}' }";
    let both = [("./x.csv", numbered), ("./y.csv", numbered)];
    assert_eq!(failure("./e.csv", &both), None);
    let meta = [("./x.csv", ", write_meta: true"), ("./x.csv.meta.json", "")];
    fails("./e.csv", &meta, clash);
    for folder in [".", "./", ""] {
        fails(folder, &[("./x.csv", "")], "names a folder and not a file");
    }
    // The last part of a path is the file, also before a slash.
    assert_eq!(failure("./e/", &[("./x/", "")]), None);
    fails("./out", &[("./out/x.csv", "")], "is a folder");
    let elsewhere = ", split: { max_records: 1, naming: 'more/{stem}_{seq:04}.{ext}' }";
    fails("./e.csv", &[("./x.csv", elsewhere)], "");
    let below = [("./x.csv", elsewhere), ("./more/below/y.csv", "")];
    fails("./e.csv", &below, "in a folder that no output names");
    // An output that replaces the file it was read from is allowed.
    assert_eq!(failure("./e.csv", &[("./visits.csv", "")]), None);
    // No record is listed, so no file is made.
    let text = pipeline(&(source("visits", &[("id", "string")]) + &sink("out", "visits"))).replace(
        "strategy: continue",
        "strategy: continue, dlq: { path: ./out/ }",
    );
    assert!(text.contains("dlq:"));
    assert!(run(&text, &[("visits", "id\n1\n")]).failure.is_none());
}

/// An output can have a file for each source file.
#[test]
fn an_output_for_each_source_file_is_named_after_it() {
    let failure = |files: &str, path: &str, other: &str| {
        let text = pipeline(
            &(source("visits", &[("id", "string")])
                .replace("path: ./visits.csv", &format!("paths: [{files}]"))
                + &sink("out", "visits").replace("./out.csv", path)
                + &sink("other", "visits").replace("./other.csv", other)),
        );
        assert!(text.contains("paths:"));
        let rows = "id\n1\n2\n";
        let files = vec![upload("may.csv", rows), upload("june.csv", rows)];
        given(MAX_RECORDS, &text, [("visits".to_owned(), files)].into())
            .unwrap()
            .failure
    };
    let two = "./may.csv, ./june.csv";
    let each = "'./{source_file}_out.csv'";
    assert_eq!(failure(two, each, "./other.csv"), None);
    let taken = failure(two, each, "./june_out.csv").unwrap();
    assert!(taken.contains("output destination collision"), "{taken}");
    let parts = "'./{source_file}_out.csv', split: { max_records: 1 }";
    assert_eq!(failure(two, parts, "./may_out_0003.csv"), None);
    let taken = failure(two, parts, "./may_out_0002.csv").unwrap();
    assert!(taken.contains("output destination collision"), "{taken}");
    // Outputs are named without the ending of the source file.
    let text = pipeline(
        &(source("visits", &[("id", "string")]).replace("path: ./visits.csv", "glob: ./may.*")
            + &sink("out", "visits").replace("./out.csv", each)),
    );
    let files = vec![upload("may.csv", "id\n1\n"), upload("may.txt", "id\n2\n")];
    let capture = given(MAX_RECORDS, &text, [("visits".to_owned(), files)].into()).unwrap();
    let same = capture.failure.unwrap();
    assert!(same.contains("for two source files"), "{same}");
}

#[test]
fn records_listed_by_a_run_that_stops_at_failures_are_not_missed() {
    // A group over the limit is withheld without stopping the run.
    let text = pipeline(&format!(
        "{}{}",
        source("visits", &[("id", "string")])
            .replace("      path:", "      correlation_key: id\n      path:"),
        sink("out", "visits"),
    ))
    .replace(
        "strategy: continue",
        "strategy: fail_fast, max_group_buffer: 1",
    );
    let capture = run(&text, &[("visits", "id\nx\nx\ny\n")]);
    assert!(capture.withheld().is_some());
    assert_ne!(capture.errors(None, 0, 9).unwrap()["all"], json!(0));
    // Without that limit the group would be too large for its file as well.
    let split = text.replace(
        "path: ./out.csv",
        "path: ./out.csv, split: { max_records: 1, group_key: id, oversize_group: error }",
    );
    assert_ne!(split, text);
    let capture = run(&split, &[("visits", "id\nx\nx\ny\n")]);
    assert!(capture.withheld().is_some());

    // The last login comes after its window has closed.
    let text = include_str!("../../../../../../examples/pipelines/multi_source_session.yaml");
    let web = include_str!("../../../../../../examples/pipelines/data/session_logins.csv");
    let mobile = include_str!("../../../../../../examples/pipelines/data/session_mobile.csv");
    let capture = run(text, &[("src_web", web), ("src_mobile", mobile)]);
    assert_eq!(capture.errors(None, 0, 9).unwrap()["all"], json!(1));
    let sessions = counts(&capture.summary(&[]).unwrap(), "user_sessions");
    assert_eq!(sessions[0], ("groups".into(), 5));
    assert!(sessions[1].0.starts_with("stopped"), "{sessions:?}");
    assert_eq!(sessions[1].1, 1);
}

#[test]
fn a_step_that_receives_copies_says_when_some_are_missing() {
    let seen = |rule: &str| {
        let text = pipeline(&format!(
            "{}{}{}{}{}",
            source("visits", &[("n", "string")]),
            step("again", "visits", "emit n = n"),
            "  - type: merge\n    name: both\n    inputs: [visits, again]\n    config: {}\n",
            step("last", "both", rule),
            sink("out", "last"),
        ));
        let summary = run(&text, &[("visits", "n\n1\nbad\n3\n")])
            .summary(&[])
            .unwrap();
        let stages = summary["stages"].as_array().unwrap();
        let last = stages.iter().find(|s| s["name"] == "last").unwrap();
        last["seen"].as_bool().unwrap()
    };
    assert!(seen("emit n = n"));
    assert!(!seen("emit n = n.to_int()"));
    assert!(!seen("filter n != \"3\""));
}

#[test]
fn a_run_is_given_only_to_the_session_and_document_it_belongs_to() {
    use crate::service::trial::{Owner, Trials};
    use klinx_api::{DocumentId, WorkspaceId, WorkspacePath};
    let owner = |session: &str, workspace: &str| Owner {
        session: Some(blake3::hash(session.as_bytes())),
        document: DocumentId {
            workspace: WorkspaceId(workspace.into()),
            path: WorkspacePath::try_from("pipeline.yaml").unwrap(),
        },
    };
    let kept = Trials::default();
    let id = kept.keep(owner("ann", "first"), readings(1)).ok().unwrap();
    assert!(kept.get(&owner("ann", "first"), &id).is_ok());
    assert!(kept.get(&owner("ben", "first"), &id).is_err());
    assert!(kept.get(&owner("ann", "second"), &id).is_err());
    let other = kept.keep(owner("ben", "first"), readings(1)).ok().unwrap();
    kept.end(blake3::hash(b"ann"));
    assert!(kept.get(&owner("ann", "first"), &id).is_err());
    assert!(kept.get(&owner("ben", "first"), &other).is_ok());
}

#[test]
fn the_oldest_run_makes_room_when_all_together_would_take_too_much() {
    use crate::service::trial::{Owner, Trials};
    let owner = || Owner {
        session: None,
        document: klinx_api::DocumentId {
            workspace: klinx_api::WorkspaceId("demo".into()),
            path: klinx_api::WorkspacePath::try_from("pipeline.yaml").unwrap(),
        },
    };
    let kept = Trials::within(2 * readings(1).size());
    let ids: Vec<_> = (0..3)
        .map(|_| kept.keep(owner(), readings(1)).ok().unwrap())
        .collect();
    let there: Vec<_> = ids
        .iter()
        .map(|id| kept.get(&owner(), id).is_ok())
        .collect();
    assert_eq!(there, [false, true, true]);
}

/// Read whole, millions of tiny entries would take the memory of everybody.
#[test]
fn a_request_with_too_many_entries_is_not_read_to_its_end() {
    use crate::service::trial::{MAX_FILES, MAX_SOURCES, Start};
    let file = r#"{"name":"a","text":""}"#;
    let list = |n: usize| vec![file; n].join(",");
    let named = |n: usize, one: &str| {
        let all: Vec<_> = (0..n).map(|i| format!(r#""{i}":{one}"#)).collect();
        all.join(",")
    };
    // What follows the entries is not JSON, so only one that stops early
    // complains about their number.
    let read = |inputs: &str, schemas: &str, end: &str| {
        let text = format!(
            r#"{{"document":{{"workspace":"demo","path":"a.yaml"}},"text":"","schemas":{{{schemas}}},"inputs":{{{inputs}}}{end}"#
        );
        serde_json::from_str::<Start>(&text).map_err(|e| e.to_string())
    };
    let files = |n| format!(r#""a":{{"files":[{}]}}"#, list(n));
    let schemas = crate::compile::MAX_SCHEMAS;
    let source = r#"{"files":[]}"#;
    assert!(read(&files(MAX_FILES), &named(schemas, "\"\""), "}").is_ok());
    assert!(read(&named(MAX_SOURCES, source), "", "}").is_ok());
    for (inputs, schemas) in [
        (files(MAX_FILES + 1), String::new()),
        (named(MAX_SOURCES + 1, source), String::new()),
        (String::new(), named(schemas + 1, "\"\"")),
    ] {
        let error = read(&inputs, &schemas, "?").err().unwrap();
        assert!(error.contains("expected at most"), "{error}");
    }
}

/// The records of a test may be private. They must not stay on a server that
/// nobody uses.
#[tokio::test]
async fn an_expired_run_is_dropped_without_another_request() {
    use crate::service::{Host, trial};
    use std::{sync::Arc, time::Duration};
    let owner = trial::Owner {
        session: None,
        document: klinx_api::DocumentId {
            workspace: klinx_api::WorkspaceId("demo".into()),
            path: klinx_api::WorkspacePath::try_from("pipeline.yaml").unwrap(),
        },
    };
    let host = Arc::new(Host::new("http://127.0.0.1:5555".into()));
    let id = host.trials.keep(owner, readings(1)).ok().unwrap();
    let held = Arc::downgrade(&host.trials.held.lock().unwrap()[&id].capture);
    let (tick, long) = (Duration::from_millis(1), Duration::from_secs(60));
    let idle = tokio::spawn(trial::sweep(Arc::downgrade(&host), tick, long));
    tokio::time::sleep(20 * tick).await;
    assert!(held.upgrade().is_some());
    idle.abort();
    let sweep = tokio::spawn(trial::sweep(Arc::downgrade(&host), tick, Duration::ZERO));
    tokio::time::timeout(long, async {
        while held.upgrade().is_some() {
            tokio::time::sleep(tick).await;
        }
    })
    .await
    .unwrap();
    // It must not keep a stopped server alive either.
    drop(host);
    tokio::time::timeout(long, sweep).await.unwrap().unwrap();
}

/// Without this, a crash would be blamed on the size of the test.
#[test]
fn a_fault_of_the_engine_is_named_as_one() {
    let text = pipeline(&format!(
        "{}{}{}{}",
        source("loans", &[("isbn", "string"), ("card", "string")]),
        source("members", &[("card", "string")]),
        "  - type: combine\n    name: joined\n    input: { loans: loans, members: members }\n    config:\n      where: 'loans.card == members.card'\n      match: first\n      on_miss: skip\n      cxl: |\n        distinct by isbn\n        emit isbn = loans.isbn\n      propagate_ck: driver\n",
        sink("report", "joined"),
    ));
    let data = [("loans", "isbn,card\n1,7\n1,7\n"), ("members", "card\n7\n")];
    assert!(matches!(attempt(&text, &data).err(), Some(Refusal::Engine)));
}

/// A weighted average whose weights add up to nothing cannot be worked out.
/// The engine then leaves out other groups too, a different number each time.
#[test]
fn counts_after_a_total_that_cannot_be_worked_out_are_not_vouched_for() {
    let data: String = std::iter::once("shop,amount,weight\n".into())
        .chain((0..10).map(|i| format!("s{i},{i},{}\n", u8::from(i != 4))))
        .collect();
    let nodes = [
        source(
            "sales",
            &[("shop", "string"), ("amount", "int"), ("weight", "int")],
        ),
        source("shops", &[("shop", "string")]),
        "  - type: aggregate\n    name: totals\n    input: sales\n    config:\n      group_by: [shop]\n      cxl: |\n        emit mean = weighted_avg(amount, weight)\n".into(),
        step("after", "totals", "emit shop = shop\n        emit mean = mean"),
        "  - type: combine\n    name: joined\n    input: { shops: shops, totals: totals }\n    config:\n      where: 'shops.shop == totals.shop'\n      match: first\n      on_miss: skip\n      cxl: |\n        emit shop = shops.shop\n      propagate_ck: driver\n".into(),
        sink("out", "after"),
        sink("known", "joined"),
        sink("raw", "sales"),
    ]
    .concat();
    let draft = |note: &str| listed(&pipeline(&nodes.replace("emit mean = mean", note)));
    let inputs = [("sales", data.as_str()), ("shops", "shop\ns1\ns2\n")];
    let saved = run(&draft("emit mean = mean"), &inputs);
    let all = saved.summary(&[]).unwrap();
    let doubted: Vec<_> = all["stages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["varies"] == "total")
        .map(|s| {
            assert_eq!(s["seen"], false, "{s}");
            s["name"].as_str().unwrap()
        })
        .collect();
    let after = ["totals", "after", "joined", "out", "known"];
    assert_eq!(doubted, after);
    is(&all, "raw", &[("written", 10)]);
    // The same draft again, and one that does change a step.
    for draft in [draft("emit mean = mean"), draft("emit mean = 1")] {
        let changes = saved.compare(&run(&draft, &inputs));
        let (told, rest) = changes.as_array().unwrap().split_at(after.len());
        let unknown = after.map(|stage| json!({"stage": stage, "change": "unknown"}));
        assert_eq!(told, unknown);
        // How many groups the engine drops is chance. What the outputs wrote
        // together seldom adds up, and then this one is not known either. If
        // it does add up, nothing changed here.
        let uncounted = json!({"stage": "raw", "change": "uncounted"});
        assert!(rest.iter().all(|change| *change == uncounted), "{rest:?}");
    }
}

/// The engine totals records as they arrive from a step that nothing else
/// reads, and an attached output is another reader. A total that cannot be
/// worked out is one rejected group either way, and ends a run that is to stop
/// at the first problem.
#[test]
fn a_total_that_cannot_be_worked_out_is_a_rejected_group_or_a_failure() {
    let draft = |input: &str| {
        listed(&pipeline(
            &[
                source("sales", &[("shop", "string"), ("weight", "int")]),
                step("kept", "sales", "filter weight >= 0"),
                format!("  - type: aggregate\n    name: totals\n    input: {input}\n    config:\n      group_by: [shop]\n      cxl: |\n        emit mean = weighted_avg(weight, weight)\n"),
                sink("out", "totals"),
            ]
            .concat(),
        ))
    };
    let data = [("sales", "shop,weight\na,1\nb,0\nc,3\n")];
    for input in ["kept", "sales"] {
        let run = attempt(&draft(input), &data).unwrap();
        assert_eq!(run.summary(&[]).unwrap()["failure"], json!(null), "{input}");
        let errors = run.errors(None, 0, 9).unwrap();
        assert_eq!(errors["rows"].as_array().unwrap().len(), 1, "{errors}");
        assert_eq!(errors["rows"][0]["stage"], "totals");

        let strict = draft(input).replace("strategy: continue", "strategy: fail_fast");
        let failed = attempt(&strict, &data).unwrap().summary(&[]).unwrap()["failure"].clone();
        assert!(
            failed
                .as_str()
                .is_some_and(|why| why.contains("accumulator finalize failed")),
            "{input}: {failed}"
        );
    }
}

/// What a run had finished when it failed is the same each time.
#[test]
fn a_draft_that_fails_does_not_differ_from_itself() {
    let data: String = std::iter::once("id,n\n".into())
        .chain((0..3000).map(|i| {
            format!(
                "{i},{}\n",
                if i == 2500 { "x".into() } else { i.to_string() }
            )
        }))
        .collect();
    let text = pipeline(
        &[
            source("a", &[("id", "string"), ("n", "string")]),
            source("b", &[("id", "string"), ("n", "string")]),
            "  - type: merge\n    name: both\n    inputs: [a, b]\n".into(),
            step("whole", "both", "emit id = id\n        emit n = n.to_int()"),
            step("later", "whole", "emit id = id"),
            sink("out", "later"),
        ]
        .concat(),
    )
    .replace("strategy: continue", "strategy: fail_fast");
    let inputs = [("a", data.as_str()), ("b", data.as_str())];
    let first = attempt(&text, &inputs).unwrap();
    assert!(first.failure.is_some());
    for _ in 0..5 {
        assert_eq!(first.compare(&attempt(&text, &inputs).unwrap()), json!([]));
    }
}

/// The engine keeps groups in a hash table, and reads both inputs of an
/// interleaved merge at once. A later step that keeps the first of something
/// then keeps another one each time.
#[test]
fn steps_that_go_by_an_order_that_is_not_fixed_are_not_vouched_for() {
    let table = |name: &str| source(name, &[("k", "string"), ("v", "int")]);
    let totals = "  - type: aggregate\n    name: totals\n    input: a\n    config:\n      group_by: [k]\n      cxl: |\n        emit n = sum(v)\n";
    let merge = |config: &str| {
        format!(
            "  - type: merge\n    name: totals\n    inputs: [a, b]\n    config: {{ {config} }}\n"
        )
    };
    let find = |mode: &str| {
        format!(
            "  - type: combine\n    name: found\n    input: {{ b: b, totals: totals }}\n    config:\n      where: 'b.k == totals.k'\n      match: {mode}\n      on_miss: skip\n      cxl: |\n        emit k = b.k\n      propagate_ck: driver\n"
        )
    };
    let once = step("once", "totals", "distinct by k");
    let after = step("after", "once", "filter k != \"1\"");
    let window = step("ranked", "totals", "emit first = $window.first().k").replace(
        "      cxl: |",
        "      analytic_window: { group_by: [k] }\n      cxl: |",
    );
    let collected = "  - type: aggregate\n    name: ranked\n    input: totals\n    config:\n      group_by: []\n      cxl: |\n        emit all = collect(k)\n";
    let counted = collected.replace("collect(k)", "count(*)");
    let inputs = [("a", "k,v\n1,1\n2,5\n"), ("b", "k,v\n1,4\n3,6\n")];
    let doubted = |steps: &[&str], last: &str| {
        let nodes = [
            table("a"),
            table("b"),
            steps.concat(),
            sink("out", last).replace("csv", "json"),
        ];
        let capture = run(&pipeline(&nodes.concat()), &inputs);
        let all = capture.summary(&[]).unwrap();
        let stages = all["stages"].as_array().unwrap();
        for stage in stages.iter().filter(|s| s["varies"] == "order") {
            assert_eq!(stage["seen"], false, "{stage}");
        }
        let names: Vec<String> = stages
            .iter()
            .filter(|s| !s["varies"].is_null())
            .map(|s| s["name"].as_str().unwrap().into())
            .collect();
        // Comparing a draft with itself never reports a change.
        let changed = capture.compare(&run(&pipeline(&nodes.concat()), &inputs));
        let expected: Vec<_> = names
            .iter()
            .map(|n| json!({"stage": n, "change": "unknown"}))
            .collect();
        assert_eq!(changed, json!(expected));
        names
    };
    let interleaved = merge("mode: interleave");
    for start in [totals, &interleaved] {
        assert_eq!(
            doubted(&[start, &once, &after], "after"),
            ["once", "after", "out"]
        );
        assert_eq!(doubted(&[start, collected], "ranked"), ["ranked", "out"]);
        assert_eq!(doubted(&[start, &find("first")], "found"), ["found", "out"]);
        // Totals and matches of every kind do not go by the order.
        assert!(doubted(&[start, &counted], "ranked").is_empty());
        assert!(doubted(&[start, &find("all")], "found").is_empty());
    }
    // A window cannot follow a merge.
    assert_eq!(doubted(&[totals, &window], "ranked"), ["ranked", "out"]);
    // These merges have the same order every time.
    for config in ["mode: concat", "mode: interleave, interleave_seed: 7"] {
        assert!(doubted(&[&merge(config), &once, &after], "after").is_empty());
    }
}

/// JSON has no infinity, but a CSV output does and such a run finishes.
#[test]
fn a_result_that_is_not_a_finite_number_is_shown() {
    let text = |emit: &str| {
        pipeline(&[
            source("sales", &[("shop", "string"), ("cost", "float"), ("units", "int")]),
            "  - type: aggregate\n    name: means\n    input: sales\n    config:\n      group_by: [shop]\n      cxl: |\n        emit mean = sum(cost) / sum(units)\n".into(),
            step("after", "means", emit),
            sink("out", "after"),
        ].concat())
    };
    let data = [("sales", "shop,cost,units\na,3,2\nb,1,0\nc,-1,0\nd,0,0\n")];
    let capture = run(
        &text(
            "emit twice = mean * 2\n        emit mixed = if shop == \"\" then \"none\" else mean",
        ),
        &data,
    );
    for (stage, field) in [("means", "mean"), ("after", "twice"), ("after", "mixed")] {
        let page = capture.rows(stage, &[], None, 0, 10).unwrap();
        let text = page.to_string();
        for value in ["\"inf\"", "\"-inf\"", "\"NaN\""] {
            assert!(text.contains(value), "{field}: {text}");
        }
    }
    is(&capture.summary(&[]).unwrap(), "out", &[("written", 4)]);
    // Nothing can stand in for one inside a list, which only the count reads.
    let count = "  - type: aggregate\n    name: count\n    input: after\n    config:\n      group_by: []\n      cxl: |\n        emit n = count(*)\n";
    let listed =
        text("emit all = [mean]").replace("    input: after\n", "    input: count\n") + count;
    assert!(matches!(
        attempt(&listed, &data).err(),
        Some(Refusal::Unwritable)
    ));
}

/// Which groups come first decides which record is kept, and so what fails.
#[test]
fn what_a_run_rejects_is_not_called_final_when_it_goes_by_an_order() {
    let table = |name: &str| source(name, &[("k", "string"), ("w", "string")]);
    let merged =
        "  - type: merge\n    name: both\n    inputs: [a, b]\n    config: { mode: interleave }\n";
    let text = |sources: &str, rule: &str| {
        listed(&pipeline(
            &[
                sources,
                merged,
                &step("dated", "both", &format!("{rule}emit day = w.to_int()")),
                &sink("out", "dated"),
            ]
            .concat(),
        ))
    };
    let inputs = [("a", "k,w\n1,x\n2,5\n"), ("b", "k,w\n1,y\n3,6\n")];
    let plain = table("a") + &table("b");
    let once = "distinct by k\n        ";
    let capture = run(&text(&plain, once), &inputs);
    assert_eq!(capture.summary(&[]).unwrap()["varies"], "order");
    assert_eq!(capture.errors(None, 0, 9).unwrap()["varies"], "order");
    let sure = run(&text(&plain, ""), &inputs);
    assert_eq!(sure.summary(&[]).unwrap()["varies"], Value::Null);
    assert_eq!(sure.errors(None, 0, 9).unwrap()["varies"], Value::Null);
    // The errors so far are compared with the records read so far.
    let limit = |text: String| text.replace("errors.csv }", "errors.csv, max_rate: 0.9 }");
    let limited = run(&limit(text(&plain, "")), &inputs);
    assert_eq!(limited.summary(&[]).unwrap()["varies"], "order");
    let grouped = plain.replace("      schema:", "      correlation_key: k\n      schema:");
    let rejected = |rule: &str| {
        let capture = run(&text(&grouped, rule), &inputs);
        capture.errors(None, 0, 9).unwrap()["varies"].clone()
    };
    assert_eq!(rejected(once), "order");
    assert_eq!(rejected(""), Value::Null);
    // Rows of one group that do not follow each other count as two groups.
    let split = |policy: &str| {
        let nodes = [
            plain.as_str(),
            merged,
            &sink("out", "both").replace(
                "path: ./out.csv",
                &format!("path: ./out.csv, split: {{ max_records: 9, group_key: k, oversize_group: {policy} }}"),
            ),
        ];
        run(&pipeline(&nodes.concat()), &inputs)
            .summary(&[])
            .unwrap()["varies"]
            .clone()
    };
    assert_eq!(split("error"), "order");
    assert_eq!(split("warn"), Value::Null);
}

/// The time and the ids of the run are other ones in every test, whatever was
/// edited.
#[test]
fn values_from_the_time_of_the_run_are_not_called_an_effect_of_a_change() {
    let nodes = |stamp: &str, after: &str| {
        pipeline(
            &[
                source("a", &[("id", "string"), ("v", "int")]),
                step("stamped", "a", stamp),
                step("next", "stamped", after),
                sink("out", "next"),
            ]
            .concat(),
        )
    };
    let inputs = [("a", "id,v\n1,5\n2,6\n")];
    let compared = |old: (&str, &str), new: (&str, &str)| {
        let old = run(&nodes(old.0, old.1), &inputs);
        let mut effects = old.compare(&run(&nodes(new.0, new.1), &inputs));
        for effect in effects.as_array_mut().unwrap() {
            // Nor do the examples tell of such a value.
            if let Some(examples) = effect.as_object_mut().unwrap().remove("examples") {
                for example in examples.as_array().unwrap() {
                    let cells = example["cells"].as_array().unwrap();
                    assert!(
                        cells.iter().all(|c| c[0] == "w" || c[0] == "x"),
                        "{example}"
                    );
                }
            }
        }
        effects
    };
    for clock in [
        "now",
        "$pipeline.start_time",
        "$source.ingestion_timestamp",
        "$source.batch",
        "$pipeline.execution_id",
    ] {
        let stamp = format!("emit at = {clock}\n        emit w = v");
        let plain = (stamp.as_str(), "emit x = v");
        let only = json!({"stage": "stamped", "change": "time", "timed": ["at"]});
        assert_eq!(compared(plain, plain), json!([only]), "{clock}");
        // A real change beside it is still found, there and later.
        let more = stamp.replace("w = v", "w = v + 1");
        let changed = |stage: &str| json!({"stage": stage, "change": "values", "before": 2, "after": 2, "differ": 2});
        let mut first = changed("stamped");
        first["timed"] = json!(["at"]);
        assert_eq!(
            compared(plain, (&more, "emit x = v")),
            json!([first, changed("next"), changed("out")]),
            "{clock}"
        );
        // A value worked out from it is not compared either.
        let worked = (stamp.as_str(), "emit at = v\n        emit y = at.is_null()");
        assert_eq!(
            compared(worked, worked),
            json!([only, {"stage": "next", "change": "time", "timed": ["y"]}]),
            "{clock}"
        );
        // Where it decides which records stay, nothing later can be compared.
        let kept = (stamp.as_str(), "filter not at.is_null()");
        let unknown = |stage: &str| json!({"stage": stage, "change": "unknown"});
        assert_eq!(
            compared(kept, kept),
            json!([only, unknown("next"), unknown("out")]),
            "{clock}"
        );
    }
    let kept = run(&nodes("emit at = now", "filter not at.is_null()"), &inputs);
    let stages = kept.summary(&[]).unwrap()["stages"].clone();
    let by_time: Vec<_> = (stages.as_array().unwrap().iter())
        .map(|s| s["by_time"].clone())
        .collect();
    assert_eq!(by_time, [false, false, true, true]);
}

/// A step can read a variable that an init step set, without being behind it.
#[test]
fn what_an_init_step_sets_is_followed_to_every_reader() {
    let text = |before: &str, set: &str, read: &str| {
        let early = step("early", if before.is_empty() { "b" } else { "sums" }, set).replace(
            "config:\n",
            "config:\n      phase: init\n      declares: [{ name: last, scope: pipeline, type: int }]\n",
        );
        pipeline(
            &[
                source("a", &[("id", "string"), ("v", "int")]),
                source("b", &[("k", "string"), ("w", "int")]),
                before.to_owned(),
                early,
                step("next", "a", read),
                step("other", "a", "emit y = v"),
                sink("out", "next"),
                sink("rest", "other"),
            ]
            .concat(),
        )
    };
    let inputs = [("a", "id,v\n1,5\n2,6\n"), ("b", "k,w\nx,1\ny,1\n")];
    let sums = "  - type: aggregate
    name: sums
    input: b
    config:
      group_by: [k]
      cxl: |
        emit k = k
        emit w = sum(w)
";
    // Zero in every run, so that the test does not vary.
    let clock = "emit $pipeline.last = now.year() - now.year()";
    let plain = "emit $pipeline.last = w";
    let marks = |text: &str| {
        let capture = attempt(text, &inputs).unwrap();
        let summary = capture.summary(&[]).unwrap();
        let of = |name: &str| {
            let stages = summary["stages"].as_array().unwrap();
            let at = stages.iter().position(|s| s["name"] == name).unwrap();
            let timed = &capture.levels[at].stage.timed;
            json!([stages[at]["varies"], stages[at]["by_time"], timed])
        };
        let all = json!([of("next"), of("out")]);
        assert_eq!(of("other"), json!([null, false, []]), "{text}");
        (all, summary["varies"].clone())
    };
    let sure = json!([null, false, []]);
    let copy = "emit q = $pipeline.last";
    let keep = "filter v > $pipeline.last";
    let same = |mark: Value| json!([mark.clone(), mark]);
    assert_eq!(marks(&text("", plain, keep)), (same(sure), Value::Null));
    assert_eq!(
        marks(&text("", clock, copy)),
        (same(json!([null, false, ["q"]])), Value::Null)
    );
    assert_eq!(
        marks(&text("", clock, keep)),
        (same(json!([null, true, []])), json!("time"))
    );
    // The last group decides it, and groups come in no fixed order.
    assert_eq!(
        marks(&text(sums, plain, keep)),
        (same(json!(["order", false, []])), json!("order"))
    );
}

/// Windows can leave gaps between them, and one record can be in several.
#[test]
fn a_grouping_by_time_does_not_claim_its_records() {
    let grouping = |by: &str, window: &str| {
        let rides = source("rides", &[("k", "string"), ("at", "date_time")]).replace(
            "      options:",
            "      watermark: { column: at }\n      options:",
        );
        let by_time = format!(
            "  - type: aggregate\n    name: hours\n    input: rides\n    config:\n      group_by: [{by}]\n      time_window: {{ {window} }}\n      cxl: |\n        emit n = count(*)\n"
        );
        pipeline(&[rides, by_time, sink("out", "hours")].concat())
    };
    let data = "k,at\na,2026-01-01T00:05:00\na,2026-01-01T00:06:00\na,2026-01-01T00:50:00\n";
    for (by, window, count) in [
        ("", "hopping: { size: 10m, slide: 1h }", "2"),
        ("k", "hopping: { size: 10m, slide: 1h }", "2"),
        ("k", "tumbling: { size: 1h }", "3"),
    ] {
        let capture = run(&grouping(by, window), &[("rides", data)]);
        let all = capture.summary(&[]).unwrap();
        is(&all, "hours", &[("groups", 1)]);
        assert_eq!(all["stages"][1]["traced"], false, "{window}");
        let record = capture.record("hours", 0).unwrap();
        assert_eq!(record["members"], Value::Null, "{window}");
        assert!(record["after"]["cells"].to_string().contains(count));
    }
}

/// A step that passes nothing on still shows what came in.
#[test]
fn records_that_all_end_at_a_step_keep_their_fields() {
    let people = source("people", &[("name", "string"), ("age", "int")]);
    for (nodes, outcome) in [
        (step("grown", "people", "filter age > 17"), "left_out"),
        (step("grown", "people", "emit x = 1 / age"), "stopped:"),
    ] {
        let text = pipeline(&[people.clone(), nodes, sink("out", "grown")].concat());
        let capture = run(&text, &[("people", "name,age\nada,0\nbo,0\n")]);
        let all = capture.summary(&[]).unwrap();
        let ended = counts(&all, "grown");
        assert!(
            ended.iter().any(|(k, n)| k.starts_with(outcome) && *n == 2),
            "{ended:?}"
        );
        let fields: Vec<_> = (all["stages"][1]["fields"].as_array().unwrap().iter())
            .map(|f| (f["name"].clone(), f["new"].clone()))
            .collect();
        assert_eq!(
            fields,
            [(json!("name"), json!(false)), (json!("age"), json!(false))]
        );
        let rows = capture.rows("grown", &[], None, 0, 9).unwrap();
        assert_eq!(rows["fields"], json!(["name", "age"]));
        assert_eq!(rows["rows"][0]["cells"][0], "ada");
        let record = capture.record("grown", 0).unwrap();
        assert_eq!(record["after"]["cells"], record["before"]["cells"]);
        assert!(capture.groups("grown", Some("name"), &[]).is_some());
        assert_eq!(
            capture.compare(&run(&text, &[("people", "name,age\nada,0\nbo,0\n")])),
            json!([])
        );
    }
}

/// How far a failed run got says nothing about the change.
#[test]
fn a_version_that_fails_is_not_compared_by_its_counts() {
    let people = source("people", &[("name", "string"), ("age", "int")]);
    let text = |rule: &str| {
        let nodes = [people.clone(), step("s", "people", rule), sink("out", "s")].concat();
        pipeline(&nodes).replace("strategy: continue", "strategy: fail_fast")
    };
    let data = [("people", "name,age\nada,3\nbo,0\n")];
    let good = run(&text("emit x = age"), &data);
    let bad = attempt(&text("emit x = 6 / age"), &data).unwrap();
    assert!(good.failure.is_none() && bad.failure.is_some());
    for (old, new) in [(&good, &bad), (&bad, &good)] {
        let effects = old.compare(new);
        let found = effects.as_array().unwrap();
        assert!(found.iter().any(|e| e["stage"] == "s"), "{effects}");
        assert!(found.iter().all(|e| e["change"] == "failed"), "{effects}");
    }
}

/// The planner takes no output on an init step. The others keep theirs, with
/// everything they can write.
#[test]
fn an_init_step_does_not_cost_the_others_their_infinity() {
    let nodes = [
        source("a", &[("v", "float"), ("n", "int")]),
        source("b", &[("w", "int")]),
        step("early", "b", "emit $pipeline.last = w").replace(
            "config:\n",
            "config:\n      phase: init\n      declares: [{ name: last, scope: pipeline, type: int }]\n",
        ),
        "  - type: aggregate\n    name: means\n    input: a\n    config:\n      group_by: []\n      cxl: |\n        emit mean = sum(v) / sum(n)\n".into(),
        sink("out", "means"),
    ];
    let inputs = [("a", "v,n\n1.5,0\n"), ("b", "w\n1\n")];
    let page = run(&pipeline(&nodes.concat()), &inputs).rows("means", &[], None, 0, 10);
    assert!(page.unwrap().to_string().contains("\"inf\""));
}

/// Which records fail, and whether the run does, can go by the time as well.
#[test]
fn failures_that_go_by_the_time_of_the_run_are_not_certain() {
    let text = |cxl: &str, strategy: &str| {
        pipeline(
            &[
                source("a", &[("id", "string"), ("v", "int")]),
                step("next", "a", cxl),
                sink("out", "next"),
            ]
            .concat(),
        )
        .replace("strategy: continue", strategy)
    };
    let run = |text: &str, inputs: &[_]| attempt(text, inputs).unwrap();
    let inputs = [("a", "id,v\n1,5\n2,6\n")];
    // A divisor that is zero in every run, so that the test does not vary.
    let zero = "(now.year() - now.year())";
    let fails = format!("emit x = v / {zero}");
    let may = format!("emit x = v / ({zero} + 1)");
    let carry_on = "strategy: continue";
    let stop = "strategy: fail_fast";
    for (cxl, strategy, varies) in [
        (fails.as_str(), stop, json!("time")),
        (fails.as_str(), carry_on, json!("time")),
        (may.as_str(), stop, json!("time")),
        ("filter now.year() > v", stop, json!("time")),
        ("emit x = v / 2\n        emit at = now", stop, Value::Null),
    ] {
        let capture = run(&text(cxl, strategy), &inputs);
        let summary = capture.summary(&[]).unwrap();
        assert_eq!(summary["varies"], varies, "{cxl}");
        assert_eq!(
            capture.errors(None, 0, 9).unwrap()["varies"],
            varies,
            "{cxl}"
        );
        assert_eq!(summary["stages"][1]["by_time"], !varies.is_null(), "{cxl}");
        // The counts of this run are right all the same.
        assert_eq!(summary["stages"][1]["varies"], Value::Null, "{cxl}");
    }
    // An unchanged draft never counts as changed.
    let (old, new) = (
        run(&text(&fails, carry_on), &inputs),
        run(&text(&fails, carry_on), &inputs),
    );
    let unknown = |stage: &str| json!({"stage": stage, "change": "unknown"});
    assert_eq!(old.compare(&new), json!([unknown("next"), unknown("out")]));
    // Nor does how far the other steps got before such a run failed.
    let envelope = |name: &str, from: &str, head: &str| {
        format!("  - type: envelope\n    name: {name}\n    body: {from}\n    {head}\n")
    };
    let beside = |cxl: &str| {
        let nodes = [
            source("b", &[("id", "string")]),
            source("a", &[("id", "string"), ("v", "int")]),
            step("next", "a", cxl),
            envelope(
                "titled",
                "a",
                "config: { strategy: preserve, header: { head: { x: '1' } } }",
            ),
            step("title", "titled", "filter id == \"1\""),
            // This ends the run when every record of its body has failed.
            envelope(
                "framed",
                "next",
                "header: title\n    config: { strategy: preserve }",
            ),
            sink("out", "framed"),
            step("later", "b", "emit w = id"),
            sink("other", "later"),
        ];
        run(
            &pipeline(&nodes.concat()),
            &[("a", "id,v\n1,5\n2,6\n"), ("b", "id\n1\n2\n")],
        )
    };
    let (failed, finished) = (beside(&fails), beside(&may));
    assert!(failed.failure.is_some() && finished.failure.is_none());
    let effects = failed.compare(&finished);
    for effect in effects.as_array().unwrap() {
        assert_eq!(effect["change"], "unknown", "{effects}");
    }
}

/// Every other kind of stage that can go by a time or carry it on.
#[test]
fn the_time_of_the_run_is_followed_through_every_kind_of_stage() {
    let start = [
        source("a", &[("id", "string"), ("v", "int")]),
        source("b", &[("id", "string")]),
        step("stamped", "a", "emit at = now"),
    ]
    .concat();
    let inputs = [("a", "id,v\n1,5\n2,6\n"), ("b", "id\n1\n2\n")];
    // What a comparison of a draft with itself says about its last step.
    let last = |node: &str, from: &str| {
        let text = pipeline(&[&start, node, &sink("out", from).replace("csv", "json")].concat());
        let changes = run(&text, &inputs).compare(&run(&text, &inputs));
        let changes = changes.as_array().unwrap().clone();
        let of = |stage: &str| {
            let found = changes.iter().find(|c| c["stage"] == stage);
            found.map(|c| c["change"].as_str().unwrap().to_owned())
        };
        (of("s"), of("out"))
    };
    let unknown = || (Some("unknown".to_owned()), Some("unknown".to_owned()));
    let time = || (Some("time".to_owned()), None);
    let group = |by: &str, cxl: &str| {
        format!(
            "  - type: aggregate\n    name: s\n    input: stamped\n    config:\n      group_by: [{by}]\n      cxl: |\n        {cxl}\n"
        )
    };
    assert_eq!(last(&group("id", "emit last = max(at)"), "s"), time());
    assert_eq!(last(&group("id", "emit n = count(*)"), "s"), (None, None));
    assert_eq!(last(&group("at", "emit n = count(*)"), "s"), unknown());
    let join = |on: &str, cxl: &str| {
        format!(
            "  - type: combine\n    name: s\n    input: {{ b: b, l: stamped }}\n    config:\n      where: '{on}'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        {cxl}\n      propagate_ck: driver\n"
        )
    };
    let same = "b.id == l.id";
    assert_eq!(last(&join(same, "emit seen = l.at"), "s"), time());
    assert_eq!(last(&join(same, "emit v = l.v"), "s"), (None, None));
    let recent = "b.id == l.id and not l.at.is_null()";
    assert_eq!(last(&join(recent, "emit v = l.v"), "s"), unknown());
    let list = join(same, "").replace("match: first", "match: collect");
    assert_eq!(last(&list, "s"), time());
    let route = |rule: &str| {
        format!(
            "  - type: route\n    name: s\n    input: stamped\n    config: {{ mode: exclusive, conditions: {{ new: '{rule}' }}, default: rest }}\n"
        )
    };
    let rest = sink("other", "s.rest");
    let recent = route("not at.is_null()") + &rest;
    assert_eq!(last(&recent, "s.new"), unknown());
    assert_eq!(last(&(route("v > 1") + &rest), "s.new"), (None, None));
    let cull = |rule: &str| {
        format!(
            "  - type: cull\n    name: s\n    input: stamped\n    config:\n      partition_by: [id]\n      removed_to: gone\n      rules: [{{ name: r, drop_group_when: '{rule}' }}]\n"
        )
    };
    let gone = sink("other", "s.gone");
    assert_eq!(last(&(cull("max(at) < min(at)") + &gone), "s"), unknown());
    assert_eq!(last(&(cull("max(v) > 5") + &gone), "s"), (None, None));
    let reshape = |when: &str, value: &str| {
        format!(
            "  - type: reshape\n    name: s\n    input: stamped\n    config:\n      partition_by: [id]\n      rules: [{{ name: r, when: '{when}', mutate: {{ set: {{ v: '{value}' }} }} }}]\n"
        )
    };
    assert_eq!(last(&reshape("v > 5", "v + 1"), "s"), (None, None));
    assert_eq!(
        last(&reshape("v > 5", "if at.is_null() then 1 else 0"), "s"),
        time()
    );
    assert_eq!(last(&reshape("not at.is_null()", "v + 1"), "s"), unknown());
    // One envelope gives the documents of another their header.
    let framed = |body: &str, at: &str, cxl: &str| {
        let head = format!(
            "  - type: envelope\n    name: dated\n    body: stamped\n    config: {{ strategy: preserve, header: {{ head: {{ at: '{at}' }} }} }}\n"
        );
        let second = format!(
            "  - type: envelope\n    name: framed\n    body: {body}\n    header: one\n    config: {{ strategy: preserve }}\n"
        );
        [
            head,
            step("one", "dated", "filter v == 5"),
            second,
            step("s", "framed", cxl),
        ]
        .concat()
    };
    assert_eq!(
        last(&framed("a", "now", "emit y = $doc.head.at"), "s"),
        time()
    );
    assert_eq!(
        last(
            &framed("a", "now", "filter not $doc.head.at.is_null()"),
            "s"
        ),
        unknown()
    );
    assert_eq!(
        last(&framed("a", "1", "emit y = $doc.head.at"), "s"),
        (None, None)
    );
    // The other fields of a header record do not go on.
    assert_eq!(last(&framed("a", "now", "emit y = v"), "s"), (None, None));
}

/// A step that is read but not listed could be removed under its reader.
#[test]
fn every_step_that_another_reads_is_listed() {
    let text = pipeline(
        &[
            source("a", &[("id", "string")]),
            step("one", "a", "filter id == \"1\""),
            "  - type: envelope\n    name: framed\n    body: a\n    header: one\n    config: { strategy: preserve }\n".into(),
            sink("out", "framed"),
        ]
        .concat(),
    );
    let capture = run(&text, &[("a", "id\n1\n2\n")]);
    let summary = capture.summary(&[]).unwrap();
    let framed = summary["stages"].as_array().unwrap().iter();
    let framed = framed.clone().find(|s| s["name"] == "framed").unwrap();
    assert_eq!(
        framed["inputs"],
        json!([
            {"stage": "a", "port": null, "lookup": false},
            {"stage": "one", "port": null, "lookup": true}
        ])
    );
    // The header record is not one of its records.
    assert_eq!(framed["received"], 2);
}

/// Fields kept in another file behave as if they were in the pipeline.
#[test]
fn a_schema_file_gives_the_same_test_as_its_fields_in_the_pipeline() {
    let inline = pipeline(&format!(
        "{}{}",
        source("scans", &[("parcel", "string"), ("grams", "int")]),
        sink("out", "scans"),
    ));
    let fields = inline.find("\n        - { name").unwrap();
    let end = inline.find("  - type: sink").unwrap();
    let (head, list) = (&inline[..fields], &inline[fields..end]);
    let shared = format!("{head} ./fields/scans.schema.yaml\n{}", &inline[end..]);
    let ask = |text: &str, schemas: &[(&str, &str)]| {
        let request = Request {
            text: text.into(),
            inputs: [(
                "scans".to_owned(),
                vec![upload("scans.csv", "parcel,grams\na,1\nb,x\n")],
            )]
            .into(),
            schemas: schemas
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect(),
            channel: None,
        };
        conduct(|pass| apart(MAX_RECORDS, pass, &request)).unwrap()
    };
    let path = "./fields/scans.schema.yaml";
    let told = |found: Result<_, Refusal>| {
        let (report, records): (crate::compile::trial::Report, Vec<u8>) = found.unwrap();
        (serde_json::to_value(report).unwrap(), records)
    };
    let expected = told(ask(&inline, &[]));
    assert_eq!(expected.0["stops"].as_array().unwrap().len(), 1);
    assert_eq!(told(ask(&shared, &[(path, list)])), expected);
    let refused = |schemas: &[(&str, &str)]| match ask(&shared, schemas) {
        Err(Refusal::Schema(problem)) => (problem.stage, problem.path, problem.detail.is_some()),
        other => panic!("{:?}", other.err()),
    };
    assert_eq!(refused(&[]), ("scans".into(), path.into(), false));
    for broken in ["[", "other.schema.yaml", "- { name: a, type: nothing }"] {
        assert!(refused(&[(path, broken)]).2, "{broken}");
    }
}

/// Every format the engine reads shows its records at each step.
#[test]
fn each_format_can_be_tested() {
    const ISA: &str = "ISA*00*          *00*          *ZZ*SENDER         *ZZ*RECEIVER       *240101*1200*U*00401*000000001*0*P*:~";
    let x12 = format!(
        "{ISA}GS*PO*SENDER*RECEIVER*20240101*1200*1*X*004010~ST*850*0001~BEG*00*NE*PO12345**20240101~PO1*1*10*EA*9.99~SE*4*0001~GE*1*1~IEA*1*000000001~"
    );
    // The format, its options, the fields, a sample, a condition that
    // keeps one record, and how many are read.
    let cases = [
        (
            "json",
            "{ format: array }",
            "{ name: id, type: int }",
            r#"[{"id":1},{"id":2}]"#,
            "id > 1",
            2,
        ),
        (
            "json",
            "{ format: ndjson }",
            "{ name: id, type: int }",
            "{\"id\":1}\n{\"id\":2}\n",
            "id > 1",
            2,
        ),
        (
            "xml",
            "{ record_path: items/item }",
            "{ name: id, type: int }",
            "<items><item><id>1</id></item><item><id>2</id></item></items>",
            "id > 1",
            2,
        ),
        (
            "fixed_width",
            "{ line_separator: lf }",
            "{ name: id, type: int, start: 0, width: 3 }, { name: city, type: string, start: 3, width: 5 }",
            "001Oslo \n002Rome \n",
            "id > 1",
            2,
        ),
        (
            "x12",
            "{}",
            "{ name: seg_id, type: string }, { name: e01, type: string }",
            &x12,
            "seg_id == \"PO1\"",
            3,
        ),
        (
            "edifact",
            "{}",
            "{ name: seg_id, type: string }, { name: e01, type: string }",
            "UNB+UNOA:1+SENDER+RECEIVER+240101:1200+REF1'UNH+M1+ORDERS:D:96A:UN'BGM+220+12345'NAD+BY+ACME'UNT+4+M1'UNZ+1+REF1'",
            "seg_id == \"NAD\"",
            3,
        ),
        (
            "hl7",
            "{}",
            "{ name: seg_id, type: string }, { name: f01, type: string }",
            "MSH|^~\\&|ADMIT|HOSP|REG|HOSP|20240101120000||ADT^A01|ADT0001|P|2.5\rEVN|A01|20240101120000\rPID|1||PATID123",
            "seg_id == \"PID\"",
            3,
        ),
        (
            "swift",
            "{}",
            "{ name: tag, type: string }, { name: value, type: string }",
            "{1:F01BANKBEBBAXXX0000000000}{2:I103BANKDEFFXXXXN}{4:\r\n:20:REFERENCE12345\r\n:23B:CRED\r\n:32A:240101USD1000,00\r\n-}{5:{CHK:1234567890AB}}",
            "tag == \"20\"",
            3,
        ),
    ];
    for (format, options, fields, sample, condition, read) in cases {
        let own = match format {
            "fixed_width" => {
                "schema: [{ name: id, type: int, start: 0, width: 3 }, { name: city, type: string, start: 3, width: 5 }]"
            }
            "x12" => {
                "options: { interchange: ['00', '          ', '00', '          ', 'ZZ', 'SENDER         ', 'ZZ', 'RECEIVER       ', '240101', '1200', 'U', '00401', '000000001', '0', 'P', ':'], group_header: [PO, SENDER, RECEIVER, '20240101', '1200', '1', X, '004010'], set_type: '850' }"
            }
            "edifact" => {
                "options: { interchange: ['UNOA:1', SENDER, RECEIVER, '240101:1200', REF1], message_type: 'ORDERS:D:96A:UN' }"
            }
            _ => "options: {}",
        };
        for (output, settings) in [
            ("csv", "options: {}"),
            ("json", "options: {}"),
            ("xml", "options: {}"),
            (format, own),
        ] {
            let text = pipeline(&format!(
                "  - type: source\n    name: given\n    config:\n      name: given\n      type: {format}\n      path: ./given.dat\n      options: {options}\n      schema: [{fields}]\n  - type: transform\n    name: some\n    input: given\n    config:\n      cxl: |\n        filter {condition}\n  - type: sink\n    name: out\n    input: some\n    config: {{ name: out, type: {output}, path: ./out.dat, {settings} }}\n"
            ));
            let all = attempt(&text, &[("given", sample)])
                .unwrap_or_else(|refusal| panic!("{format} to {output}: {refusal:?}"));
            assert_eq!(all.failure, None, "{format} to {output}");
            let all = all.summary(&[]).unwrap();
            is(&all, "given", &[("read", read)]);
            is(&all, "some", &[("passed", 1), ("left_out", read - 1)]);
            is(&all, "out", &[("written", 1)]);
        }
    }
}

#[test]
fn a_file_that_is_not_utf_8_is_read_byte_by_byte() {
    let text = |encoding: &str| {
        pipeline(&format!(
            "  - type: source\n    name: given\n    config:\n      name: given\n      type: csv\n      path: ./given.csv\n      options: {{ {encoding} }}\n      schema: [{{ name: city, type: string }}]\n  - type: transform\n    name: some\n    input: given\n    config:\n      cxl: |\n        filter city.length() == 5\n{}",
            sink("out", "some")
        ))
    };
    let mut file = upload("mine.csv", "city\nMalmö\nKöln\n");
    file.latin1 = true;
    assert_eq!(file.bytes().unwrap().len(), "city\nMalm.\nK.ln\n".len());
    let run = |text: &str| {
        let inputs = [("given".to_owned(), vec![file.clone()])].into();
        given(MAX_RECORDS, text, inputs).unwrap()
    };
    let all = run(&text("encoding: iso-8859-1"));
    assert_eq!(all.failure, None);
    is(&all.summary(&[]).unwrap(), "out", &[("written", 1)]);
    // The engine says so when the pipeline expects UTF-8.
    let failure = run(&text("has_header: true")).failure.unwrap();
    assert!(failure.contains("not valid UTF-8"), "{failure}");
    file.text.push('€');
    assert!(file.bytes().is_none());
}

/// A workspace with one channel, `north`, which belongs to a group.
fn north(overlay: &str) -> crate::compile::channels::Selection {
    let files = [
        (
            "clinker.toml",
            "[catalog.pipelines]\nt = \"t.yaml\"\n[catalog.channels]\nnorth = \"channel/north\"\n",
        ),
        (
            "channel/north/channel.cfg.yaml",
            "channel: { name: north, targets: [t] }\nlabels: { tier: gold }\n",
        ),
        (
            "group/gold.group.yaml",
            "group: { name: gold, targets: { pipelines: [t] }, match: 'tier == \"gold\"', priority: 1 }\nvars: { static: { least: { type: int, default: 3 } } }\n",
        ),
        ("channel/north/t.channel.yaml", overlay),
    ];
    crate::compile::channels::Selection {
        id: "north".into(),
        pipeline: "t".into(),
        path: "t.yaml".into(),
        own: Some("channel/north/t.channel.yaml".into()),
        flaw: None,
        files: files.map(|(path, text)| (path.into(), text.into())).into(),
    }
}

/// Counts parcels of a weight or more, after a step that doubles them.
fn weighed(channel: Option<&str>, data: &str) -> Result<Capture, Refusal> {
    let text = format!(
        "pipeline:\n  name: t\n  vars:\n    least: {{ type: int, default: 1 }}\nnodes:\n{}{}{}{}",
        source("scans", &[("parcel", "string"), ("weight", "int")]),
        "  - type: transform\n    name: doubled\n    input: scans\n    config:\n      cxl: |\n        emit weight = weight * 2\n",
        "  - type: transform\n    name: heavy\n    input: doubled\n    config:\n      cxl: |\n        filter weight >= $vars.least\n",
        sink("out", "heavy"),
    );
    let request = Request {
        text,
        inputs: [("scans".to_owned(), vec![upload("scans.csv", data)])].into(),
        schemas: Default::default(),
        channel: channel.map(north),
    };
    let (report, records) = conduct(|pass| apart(MAX_RECORDS, pass, &request)).unwrap()?;
    Ok(Capture::new(report, &records).unwrap())
}

#[test]
fn a_run_for_a_channel_uses_what_it_changes() {
    let data = "parcel,weight\na,1\nb,2\nc,3\n";
    let kept = |channel: Option<&str>, data: &str| {
        let capture = weighed(channel, data).unwrap();
        assert_eq!(capture.failure, None);
        let all = capture.summary(&[]).unwrap();
        let steps: Vec<_> = (all["stages"].as_array().unwrap().iter())
            .map(|stage| stage["name"].as_str().unwrap().to_owned())
            .collect();
        (counts(&all, "out")[0].1, steps.join(" "))
    };
    let steps = "scans doubled heavy out".to_owned();
    assert_eq!(kept(None, data), (3, steps.clone()));
    // Its group asks for more than the pipeline, and its own file for more yet.
    let plain = "channel: { target: t }\n";
    assert_eq!(kept(Some(plain), data), (2, steps.clone()));
    let vars = "vars: { static: { least: { type: int, default: 5 } } }\n";
    assert_eq!(
        kept(Some(&format!("{plain}{vars}")), data),
        (1, steps.clone())
    );
    // It reads files with another separator, and leaves out a step.
    let options = "sources: { scans: { options: { delimiter: ';' } } }\n";
    assert_eq!(
        kept(Some(&format!("{plain}{options}")), &data.replace(',', ";")),
        (2, steps)
    );
    let bypass = "overrides: [{ op: bypass, target: doubled }]\n";
    assert_eq!(
        kept(Some(&format!("{plain}{bypass}")), data),
        (1, "scans heavy out".to_owned())
    );
}

/// The command line fills in the names of outputs for the channel, so two of
/// them can be one file for one channel only.
#[test]
fn an_output_is_named_for_the_channel() {
    let run = |channel: Option<&str>, paths: [&str; 2]| {
        let outputs = ["one", "two"].map(|name| sink(name, "scans"));
        let outputs = [
            outputs[0].replace("./one.csv", paths[0]),
            outputs[1].replace("./two.csv", paths[1]),
        ];
        let request = Request {
            text: pipeline(&format!(
                "{}{}{}",
                source("scans", &[("parcel", "string")]),
                outputs[0],
                outputs[1]
            )),
            inputs: [("scans".to_owned(), vec![upload("scans.csv", "parcel\na\n")])].into(),
            schemas: Default::default(),
            channel: channel.map(north),
        };
        let (report, records) = conduct(|pass| apart(MAX_RECORDS, pass, &request)).unwrap()?;
        Ok(Capture::new(report, &records).unwrap().failure)
    };
    let plain = Some("channel: { target: t }\n");
    let told = |result: Result<Option<String>, Refusal>| format!("{result:?}");
    assert_eq!(
        run(plain, ["'./{channel}.csv'", "./south.csv"]).unwrap(),
        None
    );
    let same = told(run(plain, ["'./{channel}.csv'", "./north.csv"]));
    assert!(same.contains("north.csv"), "{same}");
    // The name of the channel is the name of the file here.
    assert_eq!(run(plain, ["'./res/{channel}'", "./b.csv"]).unwrap(), None);
}

/// The fields of a schema file are there before a channel changes them.
#[test]
fn a_channel_changes_a_field_of_a_schema_file() {
    let text = format!(
        "pipeline: {{ name: t }}\nnodes:\n{}{}",
        source("scans", &[("parcel", "string"), ("weight", "int")]),
        sink("out", "scans"),
    );
    let (before, rest) = text.split_once("      schema:").unwrap();
    let after = rest.split_once("  - type: sink").unwrap().1;
    let text = format!("{before}      schema: scans.schema.yaml\n  - type: sink{after}");
    let schema = "- { name: parcel, type: string }\n- { name: weight, type: int }\n";
    let run = |overlay: &str| {
        let request = Request {
            text: text.clone(),
            inputs: [(
                "scans".to_owned(),
                vec![upload("scans.csv", "parcel,weight\na,1.5\nb,2\n")],
            )]
            .into(),
            schemas: [("scans.schema.yaml".to_owned(), schema.to_owned())].into(),
            channel: Some(north(&format!("channel: {{ target: t }}\n{overlay}"))),
        };
        let (report, records) = conduct(|pass| apart(MAX_RECORDS, pass, &request)).unwrap()?;
        let capture = Capture::new(report, &records).unwrap();
        let all = capture.summary(&[]).unwrap();
        Ok::<_, Refusal>((
            capture.failure.is_some(),
            counts(&all, "out").first().map(|c| c.1),
        ))
    };
    let whole = run("").unwrap();
    assert_ne!(whole, (false, Some(2)));
    let sources = "sources: { scans: { schema: { weight: { type: float } } } }\n";
    assert_eq!(run(sources).unwrap(), (false, Some(2)));
}

#[test]
fn a_channel_that_does_not_fit_the_draft_says_why() {
    for (overlay, reason) in [
        (
            "channel: { target: t }\nvars: { static: { least: { type: string, default: x } } }\n",
            "least",
        ),
        (
            "channel: { target: t }\noverrides: [{ op: bypass, target: gone }]\n",
            "gone",
        ),
        ("channel: { target: other }\n", "other"),
        ("channel: [", "t.channel.yaml"),
    ] {
        match weighed(Some(overlay), "parcel,weight\na,1\n") {
            Err(Refusal::Channel(message)) => {
                assert!(message.contains(reason), "{message}");
                assert!(!message.contains("/klinx-"), "{message}");
            }
            Err(other) => panic!("{overlay}: {other:?}"),
            Ok(_) => panic!("{overlay}: ran"),
        }
    }
}

/// Each listed journey as its number of records and its way in words.
fn journeys(summary: &Value) -> Vec<(u64, String)> {
    let list = summary["journeys"]["list"].as_array().unwrap();
    list.iter()
        .map(|j| {
            let way = j["way"].as_array().unwrap().iter();
            let way: Vec<_> = way
                .map(|s| {
                    let outcome = s[1].as_str().unwrap_or("?");
                    format!("{} {outcome}", s[0].as_str().unwrap())
                })
                .collect();
            (j["count"].as_u64().unwrap(), way.join(", "))
        })
        .collect()
}

/// What became of the records when some record or group was rejected.
fn rejected(mut ends: Value) -> Value {
    ends["stopped"] = true.into();
    ends
}

/// What became of the records when none was rejected.
fn ends(records: u64, through: u64, unmatched: u64, lost: u64, clean: bool) -> Value {
    json!({"records": records, "through": through, "unmatched": unmatched, "lost": lost, "stopped": false, "clean": clean})
}

#[test]
fn records_that_go_the_same_way_make_one_journey() {
    let capture = readings(80);
    let all = capture.summary(&[]).unwrap();
    assert_eq!(
        journeys(&all),
        [
            (
                2,
                "readings read, usable passed, by_heat to:hot, per_device ?, alarms written".into()
            ),
            (2, "readings read, usable left_out".into()),
            // A group is a record of its own from there on.
            (2, "per_device groups, totals written".into()),
            (
                1,
                "readings read, usable passed, by_heat to:normal, per_device ?, log written".into()
            ),
        ]
    );
    let told = &all["journeys"];
    assert_eq!((&told["all"], &told["read"]), (&json!(4), &json!(3)));
    // Two of the five were left out, and none of them had a problem.
    assert_eq!(all["ends"], ends(5, 3, 0, 0, true));

    let key = told["list"][0]["key"].clone();
    let hot = clause(json!({"stage": "readings", "journey": key}));
    let only = capture.summary(std::slice::from_ref(&hot)).unwrap();
    is(&only, "readings", &[("read", 2)]);
    is(&only, "usable", &[("passed", 2), ("left_out", 0)]);
    is(&only, "log", &[("written", 0)]);
    is(&only, "per_device", &[("groups", 2)]);
    let shown = |s: &Value| -> Vec<_> {
        let list = s["journeys"]["list"].as_array().unwrap();
        list.iter().map(|j| j["shown"].as_u64()).collect()
    };
    assert_eq!(shown(&only), [Some(2), Some(0), Some(2), Some(0)]);
    // One followed record belongs to one of them.
    let one = clause(json!({"stage": "log", "record": 0}));
    assert_eq!(
        shown(&capture.summary(&[one]).unwrap()),
        [Some(0), Some(0), Some(1), Some(1)]
    );

    // The same way has the same key in another run, and none has a made up one.
    assert_eq!(readings(80).summary(&[hot]).unwrap(), only);
    let unknown = clause(json!({"stage": "readings", "journey": "0"}));
    assert!(capture.summary(&[unknown]).is_none());
}

#[test]
fn a_journey_tells_problems_and_does_not_count_records_that_are_only_looked_up() {
    let nodes = [
        source("loans", &[("book", "string"), ("days", "int")]),
        source("books", &[("code", "string"), ("title", "string")]),
        step("shelf", "books", "emit code = code\n        emit title = title"),
        "  - type: combine\n    name: named\n    input: { loan: loans, book: shelf }\n    config:\n      where: 'loan.book == book.code'\n      match: first\n      on_miss: null_fields\n      cxl: |\n        emit book = loan.book\n        emit title = book.title\n      propagate_ck: driver\n".to_owned(),
        sink("out", "named"),
    ]
    .concat();
    let capture = run(
        &listed(&pipeline(&nodes)),
        &[
            ("loans", "book,days\nA,1\nZ,2\nA,x\nA,4\n"),
            ("books", "code,title\nA,Atlas\nB,Birds\n"),
        ],
    );
    let all = capture.summary(&[]).unwrap();
    let told = &all["journeys"];
    assert_eq!(
        journeys(&all),
        [
            (2, "loans read, named matched, out written".into()),
            (1, "loans read, named unmatched, out written".into()),
            (1, "loans stopped:type_coercion_failure:days".into()),
        ]
    );
    let trouble: Vec<_> = (0..3).map(|i| told["list"][i]["trouble"] == true).collect();
    assert_eq!(trouble, [false, true, true]);
    assert_eq!(all["ends"], rejected(ends(4, 3, 1, 0, false)));
    let supply: Vec<_> = (0..5).map(|i| all["stages"][i]["supply"] == true).collect();
    assert_eq!(supply, [false, true, true, false, false]);
}

#[test]
fn a_journey_ends_where_records_cannot_be_followed_any_further() {
    let text = pipeline(&format!(
        "{}{}{}",
        source("scans", &[("depot", "string"), ("weight", "int")]),
        "  - type: aggregate\n    name: heavy\n    input: scans\n    config:\n      group_by: [depot]\n      cxl: |\n        filter weight > 1\n        emit n = count(*)\n",
        sink("out", "heavy"),
    ));
    let capture = run(&text, &[("scans", "depot,weight\nN,1\nN,2\nN,3\n")]);
    assert_eq!(
        journeys(&capture.summary(&[]).unwrap()),
        [
            (3, "scans read, heavy ?".into()),
            (1, "heavy groups, out written".into()),
        ]
    );
}

#[test]
fn a_problem_is_listed_however_many_other_journeys_are_larger() {
    // Every city goes its own way, and one record finds no match.
    let conditions: String = (0..70)
        .map(|i| format!("        p{i}: 'city == \"c{i}\"'\n"))
        .collect();
    let nodes = [
        source("trips", &[("city", "string"), ("fare", "int")]),
        format!("  - type: route\n    name: by_city\n    input: trips\n    config:\n      mode: exclusive\n      conditions:\n{conditions}      default: rest\n"),
        (0..70).map(|i| sink(&format!("o{i}"), &format!("by_city.p{i}"))).collect(),
        sink("others", "by_city.rest"),
    ]
    .concat();
    let mut rows = String::from("city,fare\n");
    for i in 0..70 {
        rows += &format!("c{i},1\nc{i},2\n");
    }
    rows += "c1,x\n";
    let all = run(&listed(&pipeline(&nodes)), &[("trips", &rows)])
        .summary(&[])
        .unwrap();
    assert_eq!(all["journeys"]["all"], 71);
    assert_eq!(all["ends"], rejected(ends(141, 140, 0, 0, false)));
    let list = all["journeys"]["list"].as_array().unwrap();
    assert_eq!(list.len(), 60);
    assert_eq!(list.iter().filter(|j| j["trouble"] == true).count(), 1);
}

#[test]
fn a_followed_record_is_given_at_every_stage_it_came_to() {
    let capture = readings(80);
    let one = clause(json!({"stage": "readings", "record": 1}));
    let seen = capture.follow(std::slice::from_ref(&one)).unwrap();
    let seen = seen.as_array().unwrap();
    let stages: Vec<_> = seen.iter().map(|r| r["stage"].as_str().unwrap()).collect();
    // Past a group, it is the group that is followed.
    assert_eq!(
        stages,
        [
            "readings",
            "usable",
            "by_heat",
            "per_device",
            "alarms",
            "totals"
        ]
    );
    assert_eq!(seen[1]["after"]["cells"][3], json!({"n": "194.9"}));
    assert_eq!(seen[1]["before"]["cells"][0], json!("b"));
    // Several records are not one, and no condition chooses none.
    let read = clause(json!({"stage": "readings", "outcome": "read"}));
    let ends = capture.follow(&[read]).unwrap();
    assert!(ends.as_array().unwrap().iter().all(|r| r["stage"] == "log"));
    assert!(capture.follow(&[]).is_none());
}

const KEYED: &[(&str, &str)] = &[("k", "string"), ("v", "int")];

#[test]
fn a_group_that_stops_takes_its_records_with_it() {
    let nodes = [
        source("a", KEYED),
        "  - type: aggregate\n    name: g\n    input: a\n    config:\n      group_by: [k]\n      cxl: |\n        emit k = k\n        emit n = sum(v)\n".to_owned(),
        step("d", "g", "filter n < 100\n        emit z = 10 / (n - 4)"),
        sink("out", "d"),
    ]
    .concat();
    let rows = "k,v\nx,1\nx,2\ny,4\nz,900\n";
    let all = run(&listed(&pipeline(&nodes)), &[("a", rows)])
        .summary(&[])
        .unwrap();
    // Group y stopped and group z was filtered out.
    is(&all, "out", &[("written", 1)]);
    assert_eq!(all["ends"], rejected(ends(4, 2, 0, 0, false)));
}

#[test]
fn a_record_that_stops_at_a_grouping_is_not_said_to_join_it() {
    let total = |by: &str, cxl: &str, rows: &str| {
        let nodes = [
            source("a", KEYED),
            format!(
                "  - type: aggregate\n    name: g\n    input: a\n    config:\n      group_by: [{by}]\n      cxl: |\n        {cxl}\n"
            ),
            sink("out", "g"),
        ];
        run(&listed(&pipeline(&nodes.concat())), &[("a", rows)])
            .summary(&[])
            .unwrap()
    };
    for all in [
        total(
            "k",
            "filter v < 100\n        emit k = k\n        emit n = sum(6 / v)",
            "k,v\nx,1\nx,0\ny,2\nz,200\n",
        ),
        total("", "emit n = sum(6 / v)", "k,v\nx,0\ny,0\n"),
    ] {
        let list = all["journeys"]["list"].as_array().unwrap();
        let stopped: Vec<_> = list.iter().filter(|j| j["trouble"] == true).collect();
        assert_eq!(stopped.len(), 1, "{all}");
        let way = stopped[0]["way"].as_array().unwrap();
        assert!(way.iter().all(|step| !step[1].is_null()), "{way:?}");
    }
}

#[test]
fn records_that_cannot_be_followed_are_not_said_to_have_gone_through() {
    // Both steps give the merge the same source records.
    let nodes = [
        source("a", KEYED),
        step("t1", "a", "emit x = v"),
        step("t2", "a", "emit x = v + 1"),
        "  - type: merge\n    name: m\n    inputs: [t1, t2]\n    config: { mode: concat }\n"
            .to_owned(),
        step("d", "m", "filter x > 3\n        emit z = 10 / (x - 5)"),
        sink("out", "d"),
    ]
    .concat();
    let all = run(
        &listed(&pipeline(&nodes)),
        &[("a", "k,v\nx,1\nx,2\ny,4\nz,9\n")],
    )
    .summary(&[])
    .unwrap();
    assert_eq!(all["ends"], rejected(ends(4, 0, 0, 4, false)));
    let list = all["journeys"]["list"].as_array().unwrap();
    assert!(list.iter().all(|j| j["sure"] == false));
}

#[test]
fn a_record_written_once_went_through_whatever_its_other_ways() {
    let nodes = [
        source("a", KEYED),
        step("few", "a", "filter v > 2"),
        sink("out", "a"),
        sink("some", "few"),
    ]
    .concat();
    let all = run(&pipeline(&nodes), &[("a", "k,v\nx,1\ny,2\nz,3\n")])
        .summary(&[])
        .unwrap();
    assert_eq!(all["ends"], ends(3, 3, 0, 0, true));

    // Nothing reads the other branch.
    let split = "  - type: route\n    name: r\n    input: a\n    config:\n      mode: exclusive\n      conditions: { hi: 'v > 2' }\n      default: rest\n";
    let nodes = [source("a", KEYED), split.to_owned(), sink("out", "r.hi")].concat();
    let all = run(&pipeline(&nodes), &[("a", "k,v\nx,1\ny,2\nz,3\n")])
        .summary(&[])
        .unwrap();
    assert_eq!(all["ends"], ends(3, 1, 0, 0, true));
}

fn look_up(matches: &str, cxl: &str) -> String {
    let nodes = [
        source("a", KEYED),
        source("b", &[("k", "string"), ("w", "int")]),
        format!(
            "  - type: combine\n    name: c\n    input: {{ l: a, r: b }}\n    config:\n      where: 'l.k == r.k'\n      match: {matches}\n      on_miss: skip\n      cxl: |\n        emit k = l.k\n        emit w = {cxl}\n      propagate_ck: driver\n"
        ),
        sink("out", "c"),
    ];
    listed(&pipeline(&nodes.concat()))
}

#[test]
fn a_problem_beside_the_records_that_went_through_is_not_hidden() {
    // A row that is only looked up could not be read.
    let a = ("a", "k,v\nx,1\ny,2\n");
    let all = run(
        &look_up("first", "r.w"),
        &[a, ("b", "k,w\nx,1\ny,2\nq,no\n")],
    )
    .summary(&[])
    .unwrap();
    assert_eq!(all["ends"], rejected(ends(2, 2, 0, 0, false)));

    // One of two rows that x matches gives no result.
    let all = run(
        &look_up("all", "6 / r.w"),
        &[a, ("b", "k,w\nx,1\nx,0\ny,2\n")],
    )
    .summary(&[])
    .unwrap();
    assert_eq!(all["ends"], rejected(ends(2, 2, 0, 0, false)));
    let list = all["journeys"]["list"].as_array().unwrap();
    assert!(
        list.iter()
            .all(|j| j["trouble"] == true || j["sure"] == false)
    );

    // What was looked up for some records is not known.
    let capture = run(&look_up("first", "r.w"), &[a, ("b", "k,w\nx,1\n")]);
    let read = clause(json!({"stage": "a", "record": 0}));
    let one = capture.summary(&[read]).unwrap();
    let followed: Vec<_> = (0..4)
        .map(|i| one["stages"][i]["followed"] == true)
        .collect();
    assert_eq!(followed, [true, false, true, true]);

    // Nor when the same rows are also written on their own.
    let both = look_up("first", "r.w").replacen(
        "  - type: combine",
        &(sink("rows", "b") + "  - type: combine"),
        1,
    );
    let capture = run(&both, &[a, ("b", "k,w\nx,1\n")]);
    let read = clause(json!({"stage": "a", "record": 0}));
    let one = capture.summary(&[read]).unwrap();
    let followed: HashMap<_, _> = (one["stages"].as_array().unwrap().iter())
        .map(|s| (s["name"].as_str().unwrap(), s["followed"] == true))
        .collect();
    assert_eq!(
        (followed["a"], followed["b"], followed["out"]),
        (true, false, true)
    );
}

#[test]
fn a_long_pipeline_still_tells_its_journeys() {
    let mut nodes = source("a", KEYED);
    let mut from = "a".to_owned();
    for i in 0..89 {
        let name = format!("f{i}");
        nodes += &step(&name, &from, &format!("filter v > {i}"));
        from = name;
    }
    nodes += &sink("out", &from);
    let mut rows = String::from("k,v\n");
    for i in 0..90 {
        rows += &format!("k{i},{i}\n");
    }
    let all = run(&pipeline(&nodes), &[("a", &rows)])
        .summary(&[])
        .unwrap();
    assert_eq!(all["journeys"]["all"], 90);
    assert_eq!(all["ends"], ends(90, 1, 0, 0, true));
}
