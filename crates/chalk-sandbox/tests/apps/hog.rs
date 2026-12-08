use chalk_sdk::prelude::*;

struct Hog;

impl App for Hog {
    fn handle(_cx: &mut Cx, _ev: Event) -> Result<Json, String> {
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        loop {
            blocks.push(vec![7u8; 1 << 20]);
            std::hint::black_box(&blocks);
        }
    }
}

export!(Hog);
