//! What tests of plugins' windows draw on where there's no Direct2D (window_tests.rs has it on Windows).
use super::Ui;
use crate::paint::Painter;

pub(crate) struct Canvas;

impl Canvas {
    pub(crate) fn begin(&self, ui: &mut Ui) {
        ui.painter().begin(800, 600, 1.0);
    }

    pub(crate) fn end(&self, ui: &mut Ui) {
        ui.painter().end();
    }
}

pub(crate) unsafe fn bare() -> Option<(Canvas, Ui)> {
    let data = crate::data::Data { settings: serde_json::json!({}), plugins: vec![], themes: vec![], error: None, read_only: true };
    Some((Canvas, Ui::with_data(Painter::with(&[]), Default::default(), data)))
}
