//! LoopAdvisor desktop application.
//!
//! Read-only PID loop tuning advisor for Rockwell Logix controllers. In this
//! version it works on simulations and recordings; nothing in it can write
//! to a controller. Advisory only. Verify and apply under site MOC.
//!
//! Threads: the UI thread (eframe), one source worker per open source, two
//! analysis workers and one I/O worker. The UI thread never blocks on them
//! (see `app.rs`).

// Release builds are GUI programs without a console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analysis;
mod app;
mod args;
mod files;
mod help_doc;
mod io;
mod live;
mod plot;
mod saved;
mod settings;
mod store;
mod ui;
mod worker;

#[cfg(test)]
mod ui_tests;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew};
use eframe::wgpu;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

/// The wgpu set-up: DX12 with the FXC shader compiler on Windows (the
/// default `Auto` compiler searches the PATH for `dxcompiler.dll`, a DLL
/// planting risk; decision D-023), and the CPU adapter (WARP) on request.
fn wgpu_config(software: bool) -> WgpuConfiguration {
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if cfg!(windows) {
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
    }
    setup
        .instance_descriptor
        .backend_options
        .dx12
        .shader_compiler = wgpu::Dx12Compiler::Fxc;
    if software {
        setup.native_adapter_selector = Some(Arc::new(|adapters, _surface| {
            adapters
                .iter()
                .find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu)
                .cloned()
                .ok_or_else(|| "no CPU (software) adapter found".to_owned())
        }));
    }
    WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..WgpuConfiguration::default()
    }
}

/// Prints `text` for the command line. A Windows release build has no
/// console (it is a GUI program), so there the text is also shown in a
/// message box; otherwise `--help` would seem to do nothing.
fn tell(text: &str, error: bool) {
    if error {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
    #[cfg(all(windows, not(debug_assertions)))]
    {
        let level = if error {
            rfd::MessageLevel::Error
        } else {
            rfd::MessageLevel::Info
        };
        let _ = rfd::MessageDialog::new()
            .set_title("LoopAdvisor")
            .set_description(text)
            .set_level(level)
            .show();
    }
}

fn main() -> ExitCode {
    let args = match args::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            tell(&format!("loopadvisor: {e}"), true);
            return ExitCode::from(2);
        }
    };
    if args.help {
        tell(args::HELP.trim_end(), false);
        return ExitCode::SUCCESS;
    }
    if args.version {
        tell(&format!("loopadvisor {}", env!("CARGO_PKG_VERSION")), false);
        return ExitCode::SUCCESS;
    }

    // Settings are read once, before the window opens.
    let settings_path = settings::settings_path();
    let mut warnings = Vec::new();
    let settings = match settings_path.as_ref().map(std::fs::read_to_string) {
        Some(Ok(text)) => settings::parse(&text).unwrap_or_else(|e| {
            warnings.push(format!("Settings file ignored ({e}); using defaults."));
            settings::Settings::default()
        }),
        _ => settings::Settings::default(),
    };

    // Workers wake the UI through a context that exists once the window is
    // up. egui answers `request_repaint()` with two frames; a short non-zero
    // delay asks for one, which halves the idle repaint rate (and the RDP
    // traffic) while data streams in.
    let ctx_cell: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    let wake: worker::Wake = {
        let cell = ctx_cell.clone();
        Arc::new(move || {
            if let Some(c) = cell.get() {
                c.request_repaint_after(std::time::Duration::from_millis(1));
            }
        })
    };
    let log_path = settings
        .effective_data_dir()
        .map(|d| d.join("logs").join("loopadvisor.log"));
    let audit_path = settings.effective_data_dir().map(|d| d.join("audit.jsonl"));
    let (io, io_thread) = match io::spawn(settings_path, log_path, audit_path, wake.clone()) {
        Ok(x) => x,
        Err(e) => {
            tell(&format!("loopadvisor: {e}"), true);
            return ExitCode::FAILURE;
        }
    };
    let subscriber = tracing_subscriber::fmt()
        .with_writer(io::LogWriter::new(io.tx.clone(), cfg!(debug_assertions)))
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
    tracing::info!(
        "LoopAdvisor {} starting (read-only; software render: {})",
        env!("CARGO_PKG_VERSION"),
        args.software_render
    );
    let analysis = match analysis::spawn(wake.clone()) {
        Ok(a) => a,
        Err(e) => {
            tell(&format!("loopadvisor: {e}"), true);
            return ExitCode::FAILURE;
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LoopAdvisor (read-only)")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: wgpu_config(args.software_render),
        persist_window: false,
        ..eframe::NativeOptions::default()
    };
    let io_tx = io.tx.clone();
    let result = eframe::run_native(
        "LoopAdvisor",
        options,
        Box::new(move |cc| {
            let _ = ctx_cell.set(cc.egui_ctx.clone());
            if args.software_render {
                // Anti-aliasing feathers every edge with extra triangles;
                // the CPU rasterizer pays for each one.
                cc.egui_ctx
                    .tessellation_options_mut(|o| o.feathering = false);
            }
            let mut app = app::App::new(settings, io, analysis, wake, &args);
            for w in warnings {
                app.note(w, true);
            }
            Ok(Box::new(app))
        }),
    );
    // Let the I/O worker finish queued writes (spool, screenshot, bench).
    let _ = io_tx.send(io::IoCmd::Shutdown);
    let _ = io_thread.join();
    if app::SCREENSHOT_TIMED_OUT.load(std::sync::atomic::Ordering::SeqCst) {
        // No message box: a screenshot run has nobody to press OK.
        eprintln!(
            "loopadvisor: the screenshot gave up: the demo or the data was not ready in time"
        );
        return ExitCode::FAILURE;
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tell(&format!("loopadvisor: {e}"), true);
            ExitCode::FAILURE
        }
    }
}
