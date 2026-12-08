use chalk_sdk::prelude::*;
use chalk_csv;
use chalk_stats;

struct SelfTest;

fn check(failures: &mut Vec<String>, name: &str, ok: bool) {
    if !ok {
        failures.push(name.to_string());
    }
}

impl App for SelfTest {
    fn handle(cx: &mut Cx, _ev: Event) -> Result<Json, String> {
        let mut f: Vec<String> = Vec::new();

        // JSON
        let v = Json::parse(r#"{"a":[1,2,{"b":"x\né😀"}],"c":null,"d":true,"e":-1.5e2}"#)
            .map_err(|e| e.to_string())?;
        check(&mut f, "json.index", v["a"][2]["b"].as_str() == Some("x\né😀"));
        check(&mut f, "json.num", v["e"].as_f64() == Some(-150.0));
        check(&mut f, "json.path", v.path("a.2.b").as_str().is_some());
        check(&mut f, "json.roundtrip", Json::parse(&v.to_json()).map_err(|e| e.to_string())? == v);
        check(&mut f, "json.bad", Json::parse("{\"a\":").is_err());
        let deep = "[".repeat(200) + &"]".repeat(200);
        check(&mut f, "json.depth", Json::parse(&deep).is_err());
        let n = 3;
        let m = json!({ "n": n, "list": [1, 2, (n + 1)], "nested": { "ok": true, "none": null }, "s": "t" });
        check(&mut f, "json.macro", m.to_json() == r#"{"list":[1,2,4],"n":3,"nested":{"none":null,"ok":true},"s":"t"}"#);

        // Dates
        let d = Date::parse("2024-02-28").unwrap();
        check(&mut f, "date.leap", d.add_days(1).to_string() == "2024-02-29");
        check(&mut f, "date.weekday", Date::parse("2026-12-08").unwrap().weekday_name() == "Tuesday");
        check(&mut f, "date.months", Date::parse("2025-01-31").unwrap().add_months(1).to_string() == "2025-02-28");
        check(&mut f, "date.diff", Date::parse("2026-12-25").unwrap().days_since(&Date::parse("2026-12-08").unwrap()) == 17);
        check(&mut f, "date.epoch", Date::from_days(0).to_string() == "1970-01-01");
        let dt = DateTime::from_ms(1_765_152_000_000, -300);
        check(&mut f, "datetime.offset", dt.to_string() == "2025-12-07 19:00");
        check(&mut f, "datetime.back", dt.to_ms(-300) == 1_765_152_000_000);
        check(&mut f, "date.invalid", Date::parse("2025-02-30").is_none());

        // Math
        check(&mut f, "math.mean", math::mean(&[1.0, 2.0, 3.0]) == 2.0);
        check(&mut f, "math.median", math::median(&[3.0, 1.0, 2.0, 10.0]) == 2.5);
        check(&mut f, "math.pmt", (math::pmt(0.05 / 12.0, 360.0, 200_000.0) - 1073.64).abs() < 0.01);
        check(&mut f, "math.money", math::format_money(-1234567.891, "$") == "-$1,234,567.89");
        check(&mut f, "math.round", math::round_to(2.345678, 2) == 2.35);

        // Chart data
        let c = Chart::new().labels(["a", "b"]).series("s", [1.0, 2.0]).to_json();
        check(&mut f, "chart", c["series"][0]["values"][1].as_f64() == Some(2.0));

        // CSV and stats packages
        let rows = chalk_csv::parse("a,b\n\"x,1\",\"q\"\"r\"\r\n2,3\n").unwrap();
        check(&mut f, "csv.parse", rows.len() == 3 && rows[1][0] == "x,1" && rows[1][1] == "q\"r");
        check(&mut f, "csv.write", chalk_csv::write(&rows).contains("\"x,1\""));
        check(&mut f, "csv.unterminated", chalk_csv::parse("\"abc").is_err());
        check(&mut f, "stats.lev", chalk_stats::levenshtein("kitten", "sitting") == 3);
        check(&mut f, "stats.ma", chalk_stats::moving_average(&[1.0, 2.0, 3.0], 2) == vec![1.0, 1.5, 2.5]);

        // Host-backed helpers.
        check(&mut f, "cx.today", cx.today().year >= 2024);
        let r1 = cx.random_u64();
        let r2 = cx.random_u64();
        check(&mut f, "cx.random", r1 != r2);
        cx.store.set("greeting", "hi")?;
        check(&mut f, "store.get", cx.store.get("greeting").as_deref() == Some("hi"));
        check(&mut f, "store.keys", cx.store.keys("gre") == vec!["greeting".to_string()]);
        cx.store.delete("greeting");
        check(&mut f, "store.delete", cx.store.get("greeting").is_none());

        Ok(json!({ "failures": f }))
    }
}

export!(SelfTest);
