fn main() {
    if let Err(error) = forseti::app::run() {
        eprintln!("Forseti failed: {error}");
    }
}
