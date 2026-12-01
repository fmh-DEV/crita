//! Run the refined shell: `cargo run -p crita-ui-egui --example shell`.

use crita_ui_egui::CritaApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "crita",
        options,
        Box::new(|cc| Ok(Box::new(CritaApp::new(cc)))),
    )
}
