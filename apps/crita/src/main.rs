//! Canonical Crita desktop binary (`cargo run -p crita [-- file.crita]`, ADR-0028 S4).

fn main() -> eframe::Result<()> {
    // Optional first CLI argument: an existing `.crita` file to open on startup.
    let initial = std::env::args_os()
        .nth(1)
        .map(std::path::PathBuf::from)
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("crita"))
        });
    crita_ui_egui::run_with_initial_file(initial)
}
