mod app;
mod libsecret_keyring;
mod palette;
mod quick_capture;
mod theme;

use libadwaita::prelude::*;

fn main() {
    let app = app::build_application();
    app.run();
}
