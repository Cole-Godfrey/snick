#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use snick::app::App;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let arg = std::env::args_os().nth(1);
    if arg.as_ref().is_some_and(|a| a == "--version" || a == "-V") {
        println!("snick {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([420.0, 420.0])
            .with_app_id("snick")
            .with_icon(icon),
        multisampling: 4,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "snick",
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx);
            app.restore(&cc.egui_ctx, cc.storage);
            if let Some(a) = arg {
                app.load(&cc.egui_ctx, snick::platform::Input::Path(a.into()));
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;
    wasm_bindgen_futures::spawn_local(async {
        let doc = web_sys::window().unwrap().document().unwrap();
        let canvas = doc.get_element_by_id("snick").unwrap().unchecked_into();
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| {
                    let mut app = App::new(&cc.egui_ctx);
                    app.restore(&cc.egui_ctx, cc.storage);
                    Ok(Box::new(app))
                }),
            )
            .await;
        if let Some(e) = doc.get_element_by_id("loading") {
            match started {
                Ok(()) => e.remove(),
                Err(_) => e.set_text_content(Some("this browser cannot show the app. it needs webgl 2.")),
            }
        }
    });
}
