//! Embeds the craft-i18n interface catalogs (ADR-0012) from `CRAFT_I18N_DIR`.
//! Without it the interface is English only; the lookup mechanism still
//! works, so a language can be added without code changes.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    match craft_i18n_build::Catalogs::new("crita")
        .app_dir("i18n")
        .write("craft_i18n.rs")
    {
        Ok(locales) => {
            for locale in locales {
                for path in locale.files() {
                    println!("cargo::rerun-if-changed={}", path.display());
                }
            }
        }
        Err(e) => println!("cargo::warning=craft-i18n: {e}; the interface is English only"),
    }
}
