use chalk_sdk::prelude::*;

struct Classify;

impl App for Classify {
    fn handle(cx: &mut Cx, ev: Event) -> Result<Json, String> {
        let text = ev.text("text");
        let label = cx.ai.classify(&text, &["Food", "Rent", "Travel"])?;
        let summary = cx.ai.summarize(&text, 10)?;
        cx.notify("Classified", &label)?;
        Ok(json!({ "label": label, "summary": summary }))
    }
}

export!(Classify);
