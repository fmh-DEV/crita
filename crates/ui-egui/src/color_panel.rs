//! Color panel composed from craft's primitives (ADR-0009), mirroring
//! Pigment.O's Picker: foreground/background wells, a persistent
//! hue-ring + saturation/brightness triangle (`ColorWheel`), the channel
//! rows of the chosen model with gradient tracks (`ChannelRow`), and a
//! swatch palette with a recent row.
//!
//! Everything is a craft widget; this module only arranges them and maps
//! their edit events onto one working colour (`Srgba`, sRGB 0..1). It does
//! not draw color itself and does not use the monolithic `ColorPanel`
//! (whose built-in cube/ramp does not match Pigment.O's layout).

use craft::color_ui::ui::{ChannelRow, ChannelRule, ChannelUnit, ColorWheel, PairWell, SwatchPair, SwatchPalette};
use craft::color_ui::CmykModel;
use craft::theme::{ColorModel as _, HsbModel, LabModel, ModelValues, RgbModel, Srgba};
use craft::ui::contract::{Bind, Show as _};
use craft::ui::runtime::env::Label;
use eframe::egui;

/// The slider model shown under the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rows {
    #[default]
    Rgb,
    Hsb,
    Cmyk,
    Lab,
}

/// State the color panel keeps across frames.
pub struct ColorPanelCtx {
    pub rows: Rows,
    /// HSB values driving the wheel; hue survives a drag through grey.
    wheel: ModelValues,
    /// The colour the wheel last produced, to detect external changes.
    wheel_echo: Srgba,
    /// Which foreground/background well is active.
    active_well: craft::color_ui::ui::Well,
    /// Background well colour.
    background: Srgba,
}

impl Default for ColorPanelCtx {
    fn default() -> Self {
        let echo = Srgba::rgb(0.078, 0.078, 0.102);
        Self {
            rows: Rows::Rgb,
            wheel: HsbModel.from_srgb(echo),
            wheel_echo: echo,
            active_well: craft::color_ui::ui::Well::Primary,
            background: Srgba::rgb(1.0, 1.0, 1.0),
        }
    }
}

impl ColorPanelCtx {
    /// Draws the panel; edits write `color` (foreground). Returns nothing;
    /// the eyedropper is a tool, resolved by the app.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        color: &mut Srgba,
        palette: &[(Label, Srgba)],
        recent: &[Srgba],
    ) {
        // Foreground/background wells (Photoshop-style pair with swap).
        let wells = [
            PairWell::new("foreground", *color),
            PairWell::new("background", self.background),
        ];
        let out = SwatchPair::new("wells", wells, Bind::bound(&mut self.active_well))
            .popover(false)
            .frame_active(true)
            .swap_button("swap")
            .default_button("default")
            .show(ui);
        if out.swap {
            std::mem::swap(color, &mut self.background);
            self.wheel = HsbModel.from_srgb(*color);
            self.wheel_echo = *color;
        }
        if out.defaults {
            *color = Srgba::rgb(0.0, 0.0, 0.0);
            self.background = Srgba::rgb(1.0, 1.0, 1.0);
            self.wheel = HsbModel.from_srgb(*color);
            self.wheel_echo = *color;
        }
        ui.add_space(4.0);

        // Hue ring + SV triangle. The wheel edits HSB; keep its hue across
        // frames and resync when the colour changed elsewhere.
        if *color != self.wheel_echo {
            self.wheel = HsbModel.from_srgb(*color);
        }
        ColorWheel::new("color wheel", Bind::bound(&mut self.wheel)).show(ui);
        let wheel_rgb = HsbModel.to_srgb(&self.wheel.values);
        if wheel_rgb != self.wheel_echo {
            *color = wheel_rgb;
            self.wheel_echo = wheel_rgb;
        }
        ui.add_space(4.0);

        // Model selector + channel rows with gradient tracks.
        ui.horizontal_wrapped(|ui| {
            for (rows, label) in [
                (Rows::Rgb, "RGB"),
                (Rows::Hsb, "HSB"),
                (Rows::Cmyk, "CMYK"),
                (Rows::Lab, "Lab"),
            ] {
                ui.selectable_value(&mut self.rows, rows, label);
            }
        });
        self.show_rows(ui, color);
        ui.add_space(6.0);

        let _ = SwatchPalette::new("palette", Bind::bound(color), palette)
            .recent("recent", recent)
            .show(ui);
    }

    fn show_rows(&self, ui: &mut egui::Ui, color: &mut Srgba) {
        let cmyk = CmykModel::new(craft::cms::convert::CmykConverter::coated().clone());
        let model: &dyn craft::theme::ColorModel = match self.rows {
            Rows::Rgb => &RgbModel,
            Rows::Hsb => &HsbModel,
            Rows::Cmyk => &cmyk,
            Rows::Lab => &LabModel,
        };
        let mut vals = model.from_srgb(*color).values;
        let mut changed = false;
        for (i, ch) in model.channels().iter().enumerate() {
            let track = model.track(i, &ModelValues::new(model.id(), &vals));
            let mut v = f64::from(vals[i]);
            let out = ChannelRow::new(ch.name, Bind::bound(&mut v), ChannelRule::of(ch))
                .short(ch.label)
                .unit(ChannelUnit::of(ch.unit))
                .track(track)
                .show(ui);
            if let Some(edit) = out {
                if let Some(nv) = edit.events.value() {
                    vals[i] = *nv as f32;
                    changed = true;
                }
            }
        }
        if changed {
            *color = model.to_srgb(&vals);
        }
    }
}
