fn main() {
    // Writing to a whole disk needs administrator rights: Windows asks when the program starts.
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        use embed_manifest::manifest::ExecutionLevel;
        embed_manifest::embed_manifest(embed_manifest::new_manifest("GlyphexOS.Desktop").requested_execution_level(ExecutionLevel::RequireAdministrator)).expect("manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
