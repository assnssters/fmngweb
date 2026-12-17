mod app;
mod network;
mod options;
mod panels;
mod remote_ui;
mod renderer;
mod smoke;
mod streams;

use options::Options;

pub fn desktop_main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(options) = Options::parse().map_err(std::io::Error::other)? else {
        return Ok(());
    };
    if options.smoke_api {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        runtime
            .block_on(smoke::api(&options))
            .map_err(std::io::Error::other)?;
        return Ok(());
    }
    let native_options = native_options(&options);
    eframe::run_native(
        "WinMNG",
        native_options,
        Box::new(move |cc| Ok(Box::new(app::WinMngApp::new(cc, options)))),
    )
    .map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(())
}

fn native_options(options: &Options) -> eframe::NativeOptions {
    eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("WinMNG")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([320.0, 360.0]),
        wgpu_options: renderer::configuration(options.render),
        ..Default::default()
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(android_app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    let options = Options::default();
    // SAFETY: `AndroidApp::vm_as_ptr` is the process JVM; `JavaVM` only wraps
    // the pointer and does not take ownership or destroy the VM.
    let java_vm = unsafe { jni::JavaVM::from_raw(android_app.vm_as_ptr().cast()) }
        .ok()
        .map(std::sync::Arc::new);
    let mut native_options = native_options(&options);
    native_options.android_app = Some(android_app);
    if let Err(error) = eframe::run_native(
        "WinMNG",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(app::WinMngApp::new_with_android_vm(
                cc, options, java_vm,
            )))
        }),
    ) {
        log::error!("WinMNG could not create the native window: {error}");
    }
}
