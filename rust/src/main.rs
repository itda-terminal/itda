mod files;
mod ports;
mod preview;
mod side_preview;
mod ui;
mod vte;

fn main() {
    if let Err(error) = ui::run() {
        eprintln!("Itda: {error:#}");
        std::process::exit(1);
    }
}
