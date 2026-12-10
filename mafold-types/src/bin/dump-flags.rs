//! Print the flag registry as the JSON `publish-flags.yml` uploads to
//! `publishFlagRegistry` — the authored const, serialized, so nobody keeps a
//! JSON copy that could drift from it.
//!
//!   cargo run -p mafold-types --bin dump-flags            # the registry
//!   cargo run -p mafold-types --bin dump-flags -- count   # how many keys

use mafold_types::flags::KNOWN_FLAGS;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("count") => println!("{}", KNOWN_FLAGS.len()),
        _ => println!("{}", serde_json::to_string(KNOWN_FLAGS).expect("the registry serializes")),
    }
}
