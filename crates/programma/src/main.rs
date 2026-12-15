//! programma — Linux GUI for the GQ-4X (GQ-4X4 / PRG-1121) universal programmer.

mod app;
mod buffer;
mod hexview;
mod icon;
mod worker;

use clap::Parser;

/// Linux GUI for the GQ-4X (GQ-4X4 / PRG-1121) universal programmer.
#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Start connected to the simulated programmer (no hardware needed).
    #[arg(long)]
    simulator: bool,
    /// Select this chip at start-up, e.g. W25Q256.
    #[arg(long)]
    chip: Option<String>,
    /// File to load into the buffer (binary, Intel HEX or S-record).
    file: Option<std::path::PathBuf>,
}

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = Args::parse();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("programma — GQ-4X programmer")
            // Matches programma.desktop so GNOME / KDE show the right icon on Wayland.
            .with_app_id("programma")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([820.0, 520.0])
            .with_icon(icon::icon())
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "programma",
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(cc);
            if let Some(c) = &args.chip {
                app.select_chip_by_name(c);
            }
            if let Some(f) = &args.file {
                app.load_file(f);
            }
            if args.simulator {
                app.connect_simulator();
            }
            Ok(Box::new(app))
        }),
    )
}
