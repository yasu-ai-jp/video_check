//! video_check: command-line entry. See `cli` for the commands.

fn main() {
    video_check::proc::install_signal_handlers();
    let mut argv: Vec<String> = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => argv.push(s),
            Err(raw) => {
                // file names are handled as UTF-8 text; an argument that is not valid UTF-8 is refused, not guessed at
                eprintln!("{}", video_check::args::USAGE);
                eprintln!("video_check: error: an argument is not valid UTF-8 text (file names must be UTF-8): {}", raw.to_string_lossy());
                std::process::exit(2);
            }
        }
    }
    let code = video_check::cli::main_std(&argv);
    std::process::exit(code);
}
