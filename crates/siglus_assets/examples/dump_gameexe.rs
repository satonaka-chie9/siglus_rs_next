use std::path::PathBuf;

use siglus_assets::gameexe::{GameexeConfig, GameexeDecodeOptions, decode_gameexe_dat_bytes};

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("project dir"));
    let opt = GameexeDecodeOptions::from_project_dir(&dir).expect("opts");
    let bytes = std::fs::read(dir.join("Gameexe.dat")).expect("read");
    let (text, _report) = decode_gameexe_dat_bytes(&bytes, &opt).expect("decode");
    let cfg = GameexeConfig::from_text(&text);
    let filter: Vec<String> = std::env::args().skip(2).collect();
    for e in &cfg.entries {
        let up = e.key.to_ascii_uppercase();
        if filter.is_empty() || filter.iter().any(|f| up.contains(&f.to_ascii_uppercase())) {
            println!("{} = {}", e.raw_key, e.value);
        }
    }
}
