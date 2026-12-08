use chalk_sdk::prelude::*;

struct Chatty;

impl App for Chatty {
    fn handle(cx: &mut Cx, _ev: Event) -> Result<Json, String> {
        for i in 0..100_000 {
            cx.store.get(&format!("k{i}"));
        }
        Ok(json!({}))
    }
}

export!(Chatty);
