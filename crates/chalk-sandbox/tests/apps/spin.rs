use chalk_sdk::prelude::*;

struct Spin;

impl App for Spin {
    fn handle(_cx: &mut Cx, _ev: Event) -> Result<Json, String> {
        let mut n: u64 = 0;
        loop {
            n = std::hint::black_box(n.wrapping_add(1));
        }
    }
}

export!(Spin);
