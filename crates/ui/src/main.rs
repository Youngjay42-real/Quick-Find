mod settings;
mod window;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "settings") {
        settings::run();
        return;
    }
    // GNOME custom shortcuts invoke `quickfind toggle`. Drop launcher verbs so
    // GTK does not treat them as files to open (which skips activate).
    window::run();
}
