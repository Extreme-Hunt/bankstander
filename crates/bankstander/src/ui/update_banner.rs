//! The banner saying a newer version is out: the last row inside the top bar's panel, on
//! every screen and size class (`App::top_panel`), with Update (where this copy can update
//! itself) or Download (the release page), and ✕, which hides it until the next version.

use eframe::egui::{self, RichText};

use crate::ui::{theme, widgets};
pub(crate) use crate::update::BannerTap;

/// What the close button is called to assistive tech.
pub(crate) const HIDE_NAME: &str = "Hide until the next version";

/// What the banner shows.
pub(crate) struct Banner<'a> {
    /// What it says ("Bankstander 0.1.7 is out.").
    pub text: &'a str,
    /// This copy can update itself: Update rather than Download.
    pub can_update: bool,
    /// An update runs: a spinner, and no buttons but ✕.
    pub busy: bool,
}

/// The banner's row, under the rest of the top bar; what was tapped.
pub(crate) fn banner(ui: &mut egui::Ui, b: &Banner) -> Option<BannerTap> {
    let mut tap = None;
    ui.add_space(theme::SPACE_XS);
    ui.horizontal_wrapped(|ui| {
        if b.busy {
            ui.spinner();
        }
        ui.label(RichText::new(b.text).color(theme::TEXT));
        let (text, what) = if b.can_update { ("Update", BannerTap::Update) } else { ("Download", BannerTap::Download) };
        if ui.add_enabled(!b.busy, |ui: &mut egui::Ui| widgets::button(ui, text)).clicked() {
            tap = Some(what);
        }
        // The cross's slot, then the cross in it (it takes no room of its own).
        let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(widgets::close_width()), egui::Sense::hover());
        if widgets::close_button(ui, slot.center(), HIDE_NAME).clicked() {
            tap = Some(BannerTap::Close);
        }
    });
    tap
}
