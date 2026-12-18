// Build as a Windows GUI executable so launching Anvil never opens a console window.
#![windows_subsystem = "windows"]

fn main() {
    anvil_desktop::run();
}
