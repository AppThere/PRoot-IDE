//! `cargo run -p protocol-codegen [-- --check]`: regenerate the Rust and
//! Kotlin protocol types, or with `--check` fail if they are stale (ARC-011).

fn main() -> anyhow::Result<()> {
    let check = std::env::args().skip(1).any(|a| a == "--check");
    let paths = protocol_codegen::Paths::from_repo_root(protocol_codegen::repo_root());
    let changed = protocol_codegen::run(&paths, check)?;
    for p in &changed {
        println!(
            "{} {}",
            if check { "stale:" } else { "wrote:" },
            p.display()
        );
    }
    if check && !changed.is_empty() {
        anyhow::bail!("generated protocol files are stale; run `cargo run -p protocol-codegen`");
    }
    Ok(())
}
