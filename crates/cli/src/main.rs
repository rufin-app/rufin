//! The `rufin` command of the Windows installation. The app there is a window program, which
//! a terminal neither waits for nor shows the output of, so this console program stands in
//! front of it: commands and files for a running Rufin end here, and anything else starts the
//! app beside it, shows what it prints and ends as it does.

use std::env;
use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::process::{Command, ExitCode, Stdio};
use std::thread;

#[cfg(windows)]
mod path;

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Some(result) = path::command(env::args_os().skip(1)) {
        return result;
    }
    if let Some(result) = cli::run(env::args_os().skip(1)) {
        return result;
    }
    let ended = env::current_exe().and_then(|client| {
        // The installation keeps this program in `cli` and the app in `bin`.
        let app = client
            .parent()
            .and_then(|folder| folder.parent())
            .ok_or(io::ErrorKind::NotFound)?
            .join("bin")
            .join(format!("rufin{}", env::consts::EXE_SUFFIX));
        // A window program cannot write to the console it is started from, only to pipes.
        let mut app = Command::new(app)
            .args(env::args_os().skip(1))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let shown = [
            app.stdout
                .take()
                .map(|printed| thread::spawn(move || show(printed, io::stdout()))),
            app.stderr
                .take()
                .map(|printed| thread::spawn(move || show(printed, io::stderr()))),
        ];
        let status = app.wait()?;
        for shown in shown.into_iter().flatten() {
            let _ = shown.join();
        }
        Ok(status)
    });
    match ended {
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        ),
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "Could not start Rufin: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Passes on what the app prints, a line at a time: the console takes only whole characters.
fn show(printed: impl Read, mut to: impl Write) {
    for line in BufReader::new(printed).split(b'\n') {
        let Ok(line) = line else { break };
        if writeln!(to, "{}", String::from_utf8_lossy(&line)).is_err() {
            break;
        }
    }
}
