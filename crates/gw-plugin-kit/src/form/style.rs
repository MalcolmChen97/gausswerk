//! Lines that several panels have, as data.

use std::ops::RangeInclusive;

use gw_core::primitive::SplatStyle;

use super::{Decimals, Entry, Field, Form};

impl Form {
    /// How the splats a command makes look, and how far they're moved off their
    /// pattern, for one that has them on one.
    pub fn splat_style(
        &mut self,
        (style, default): (&mut SplatStyle, SplatStyle),
        jitter: Option<(&mut f32, f32)>,
    ) {
        self.slider("Splat size", (&mut style.size, default.size), 0.3..=1.5)
            .unit(" × spacing")
            .hint("Around 0.7 the splats blend into a closed surface.");
        let thickness = (&mut style.thickness, default.thickness);
        self.slider("Thickness", thickness, 0.01..=1.0)
            .hint("1 makes round blobs, small values flat discs.");
        self.slider("Opacity", (&mut style.opacity, default.opacity), 0.01..=1.0);
        if let Some(jitter) = jitter {
            self.slider("Jitter", jitter, 0.0..=1.0)
                .hint("Moves splats randomly so their regular pattern doesn't show.");
        }
    }

    /// A slider for a share (0 to 1), shown in percent with `decimals` decimals.
    pub fn share<'v>(
        &mut self,
        label: &str,
        value: impl Into<Field<'v, f32>>,
        range: RangeInclusive<f32>,
        decimals: u32,
    ) -> Entry<'_> {
        // Rounded, so 0.07 isn't 7.000000029802322 %.
        let percent = |share: f32| (f64::from(share) * 1e6).round() / 1e4;
        let Field { value, default } = value.into();
        let mut shown = percent(*value);
        let field = Field::new(&mut shown, default.map(percent));
        let range = percent(*range.start())..=percent(*range.end());
        let entry = self.slider(label, field, range);
        let entry = entry.unit(" %").decimals(Decimals::Fixed(decimals));
        if entry.changed() {
            *value = (shown / 100.0) as f32;
        }
        entry
    }
}
