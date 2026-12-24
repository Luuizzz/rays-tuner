#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod auto;
mod backdrop;
mod curve;
mod files;
mod lang;
mod motion;
mod response;
mod rules;
mod settings;
mod startup;
mod store;
mod system;
mod theme;
mod tray;
mod watch;
mod widgets;
mod window;

use eframe::egui::ViewportBuilder;

use lang::t;

fn main() -> eframe::Result {
    let dirs = directories::ProjectDirs::from("", "", "RaysTuner");
    let dir = dirs.map_or_else(|| "RaysTuner".into(), |d| d.data_dir().to_owned());
    let settings = settings::Settings::load(&dir);
    lang::set(settings.language);
    match tray::instance() {
        tray::Instance::First => {}
        tray::Instance::Shown => return Ok(()),
        tray::Instance::Stuck => {
            let text =
                t!("Rays Tuner ya está abierto, pero no responde. Ciérralo desde el Administrador de tareas y vuelve a abrirlo.");
            rfd::MessageDialog::new().set_title("Rays Tuner").set_description(text).show();
            return Ok(());
        }
    }
    startup::repair();
    let hidden = cfg!(windows) && std::env::args().any(|a| a == startup::HIDDEN);
    let simulate = std::env::args().any(|a| a == "--simulado");
    let viewport = ViewportBuilder::default()
        .with_title("Rays Tuner")
        .with_app_id("rays-tuner")
        .with_inner_size(settings.window)
        .with_min_inner_size(app::MIN_SIZE)
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("icono incluido"))
        .with_decorations(false);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let result = eframe::run_native(
        "Rays Tuner",
        options,
        Box::new(move |cc| Ok(Box::new(app::RaysApp::new(cc, simulate, hidden, dir, settings)))),
    );
    // En Windows no hay consola: sin este aviso la app se cerraría sin explicación.
    if let Err(e) = &result {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Rays Tuner")
            .set_description(t!("No pude iniciar la interfaz gráfica.\n\n{}", e))
            .show();
    }
    result
}
