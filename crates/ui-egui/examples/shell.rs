//! Run the refined shell: `cargo run -p crita-ui-egui --example shell`.

use crita_ui_egui::{window, CritaApp};

fn main() -> eframe::Result<()> {
    // Who draws the window frame is decided once; the viewport and the
    // runtime's root frame both follow it (craft-window).
    let decision = window::decide();
    let options = window::native_options(&decision);
    eframe::run_native(
        "crita",
        options,
        Box::new(move |cc| Ok(Box::new(CritaApp::with_decision(cc, decision)))),
    )
}
