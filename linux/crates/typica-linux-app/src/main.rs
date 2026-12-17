mod app;
mod auth_dialog;
mod editor;
mod libsecret_keyring;
mod palette;
mod quick_capture;
mod share_dialog;
mod theme;
mod theme_studio;
mod viewers;

use libadwaita::prelude::*;

fn main() {
    let app = app::build_application();
    app.run();
}
