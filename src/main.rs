#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use snick::app::App;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.is_empty() {
        console();
    }
    match snick::cli::run(&args) {
        Some(Ok(text)) => {
            println!("{text}");
            return Ok(());
        }
        Some(Err(why)) => {
            eprintln!("{why}");
            std::process::exit(1);
        }
        None => (),
    }
    let arg = args.into_iter().next();
    // smooth edges need a real graphics card, but everything else works without one
    let end = match start(4, arg.clone()) {
        Err(eframe::Error::NoGlutinConfigs(..)) => start(0, arg),
        r => r,
    };
    if let Err(e) = &end {
        // most people never see what is printed
        let text = format!("snick could not open its window. {e}");
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("snick").set_description(text).show();
    }
    end
}

/// programs with a window have to ask windows for the terminal they were started from
#[cfg(not(target_arch = "wasm32"))]
fn console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }
        unsafe { AttachConsole(u32::MAX) };
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start(samples: u16, file: Option<std::ffi::OsString>) -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([420.0, 420.0])
            .with_app_id("snick")
            .with_icon(icon),
        multisampling: samples,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "snick",
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx);
            app.restore(&cc.egui_ctx, cc.storage);
            if let Some(f) = file {
                app.load(&cc.egui_ctx, snick::platform::Input::Path(f.into()));
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;
    if web_sys::window().is_none() {
        return snick::helpers::work();
    }
    // eframe already writes the details to the console
    std::panic::set_hook(Box::new(|_| page(Some("something broke, sorry. reload the page to start again."))));
    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window().unwrap().document().unwrap().get_element_by_id("snick").unwrap().unchecked_into();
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
        page(started.err().map(|_| "this browser cannot show the app, because webgl is off. the desktop version works without it."));
    });
}

/// writes over the whole page, or clears it
#[cfg(target_arch = "wasm32")]
fn page(text: Option<&str>) {
    let doc = web_sys::window().unwrap().document().unwrap();
    let old = doc.get_element_by_id("loading");
    let Some(text) = text else { return old.into_iter().for_each(|e| e.remove()) };
    let e = old.unwrap_or_else(|| {
        let e = doc.create_element("div").unwrap();
        e.set_id("loading");
        let _ = doc.body().unwrap().append_child(&e);
        e
    });
    e.set_text_content(Some(text));
}
