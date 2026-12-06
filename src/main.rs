use omafanu::{config, geometry};

fn main() {
    let path = config::default_config_path();
    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("omafanu: cannot read {}: {e}", path.display());
            std::process::exit(2);
        }
    };
    let cfg = match config::load_from_str(&src) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("omafanu: invalid config: {e}");
            std::process::exit(2);
        }
    };
    let n_max = geometry::max_blades(&cfg.geometry);
    if cfg.blades.len() > n_max {
        eprintln!(
            "omafanu: invalid config: blades: got {}, maximum is {n_max} (N_max)",
            cfg.blades.len()
        );
        std::process::exit(2);
    }
    println!(
        "omafanu: config ok ({} blade(s), N_max={n_max})",
        cfg.blades.len()
    );
}
