mod config;

fn main() {
    let path = config::default_config_path();
    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("omafanu: cannot read {}: {e}", path.display());
            std::process::exit(2);
        }
    };
    if let Err(e) = config::load_from_str(&src) {
        eprintln!("omafanu: invalid config: {e}");
        std::process::exit(2);
    }
    println!("omafanu: config ok ({})", path.display());
}
