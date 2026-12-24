#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod backdrop;
mod curve;
mod files;
mod motion;
mod store;
mod theme;
mod widgets;
mod window;

use eframe::egui::ViewportBuilder;

fn main() -> eframe::Result {
    let simulate = std::env::args().any(|a| a == "--simulado");
    let viewport = ViewportBuilder::default()
        .with_title("Rays Tuner")
        .with_app_id("rays-tuner")
        .with_inner_size([1120.0, 720.0])
        .with_min_inner_size([960.0, 640.0])
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("icono incluido"))
        .with_decorations(false);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let result = eframe::run_native("Rays Tuner", options, Box::new(move |cc| Ok(Box::new(app::RaysApp::new(cc, simulate)))));
    // En Windows no hay consola: sin este aviso la app se cerraría sin explicación.
    if let Err(e) = &result {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Rays Tuner")
            .set_description(format!("No pude iniciar la interfaz gráfica.\n\n{e}"))
            .show();
    }
    result
}
