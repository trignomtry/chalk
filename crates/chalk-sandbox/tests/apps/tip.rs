use chalk_sdk::prelude::*;

struct Tip;

impl App for Tip {
    fn handle(cx: &mut Cx, ev: Event) -> Result<Json, String> {
        let mut history = cx.store.get_json_or("history", Json::arr());
        if ev.action == "calc" {
            let bill = ev.require_number("bill")?;
            let pct = ev.number_or("pct", 18.0);
            let tip = math::round_to(bill * pct / 100.0, 2);
            history.push(json!({ "bill": bill, "tip": tip, "on": (cx.today().to_string()) }));
            cx.store.set_json("history", &history)?;
            cx.toast("Saved");
        }
        let count = history.len();
        Ok(json!({ "history": history, "count": count, "today": (cx.today().long()) }))
    }
}

export!(Tip);
