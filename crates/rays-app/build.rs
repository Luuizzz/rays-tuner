fn main() {
    for icon in ["icon", "icon-negro", "icon-grafito"] {
        println!("cargo:rerun-if-changed=assets/{icon}.ico");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico").set("ProductName", "Rays Tuner").set("FileDescription", "Rays Tuner");
        // El primero es el que muestra el explorador. Los otros los elige la app según el estilo.
        resource.set_icon_with_id("assets/icon-negro.ico", "2").set_icon_with_id("assets/icon-grafito.ico", "3");
        resource.compile().expect("no se pudo incluir el icono");
    }
}
