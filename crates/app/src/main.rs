// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("relay") => {
            let listen = args.get(2).map_or("127.0.0.1:8787", String::as_str);
            if let Err(e) = overlap::relay::serve(listen) {
                eprintln!("overlap relay: {e}");
                std::process::exit(1);
            }
        }
        Some("--version") => println!("overlap {}", env!("CARGO_PKG_VERSION")),
        #[cfg(not(feature = "gui"))]
        _ => {
            eprintln!("This build has no window. Usage: overlap relay [ADDRESS:PORT]");
            std::process::exit(64);
        }
        #[cfg(feature = "gui")]
        _ => {
            if let Err(e) = overlap::gui::run() {
                eprintln!("overlap: {e}");
                std::process::exit(1);
            }
        }
    }
}
