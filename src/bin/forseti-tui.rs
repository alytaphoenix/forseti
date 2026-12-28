use std::process::ExitCode;

use forseti::tui;

fn main() -> ExitCode {
    match tui::parse_args(std::env::args().skip(1)) {
        Ok(options) if options.help => {
            println!("{}", tui::usage_text());
            ExitCode::SUCCESS
        }
        Ok(options) => match tui::run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("forseti-tui: {error}");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
