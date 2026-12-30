//! Writes the hostile test documents of one fuzz target into a directory, as seeds.
//!
//! Usage: `cargo run -p alpha2-extensions --example hostile_seeds -- <target> <dir>`

#[path = "../src/tests/hostile.rs"]
mod hostile;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(target), Some(dir)) = (args.next(), args.next()) else {
        eprintln!("usage: hostile_seeds <target> <dir>");
        std::process::exit(2);
    };
    let seeds = hostile::seeds(&target);
    if seeds.is_empty() {
        eprintln!("no hostile seeds for {target} with these features");
    }
    std::fs::create_dir_all(&dir)?;
    for (name, bytes) in seeds {
        std::fs::write(std::path::Path::new(&dir).join(name), bytes)?;
    }
    Ok(())
}
