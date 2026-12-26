//! Daedalus DB: the Daedalus Platform with the Database plugin.
#![cfg_attr(windows, windows_subsystem = "windows")]

use daedalus_ui::egui::Color32;
use daedalus_ui::ext::Product;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Daedalus AI's helper is this program too: before anything else, nothing opens.
    if daedalus_ai::helper::main(&args) {
        return;
    }
    let product = Product {
        name: "Daedalus DB",
        folder: "DB1.0",
        version: env!("CARGO_PKG_VERSION"),
        releases: "MrWizardTB/DaedalusDB-IDE",
        about: "For databases: PostgreSQL, MySQL, SQLite, SQL Server, Oracle, MongoDB and Redis.",
        // The working IDE keeps the blue of focus and selection, as every Daedalus IDE;
        // the brand's blue is in the tile, the splash, Welcome and About.
        accent: Color32::from_rgb(0x5b, 0x7b, 0xff),
        tile: include_bytes!("../../brand/db.svg"),
        tile_small: include_bytes!("../../brand/db-small.svg"),
        plugins: vec![
            Box::new(daedalus_plugin_db::Database),
            Box::new(daedalus_ai::DaedalusAi),
        ],
    };
    if let Err(e) = daedalus_ui::launch(product) {
        eprintln!("Daedalus DB did not start: {e}");
        std::process::exit(1);
    }
}
