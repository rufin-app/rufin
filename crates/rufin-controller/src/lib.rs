//! Headless Rufin: runs the shared runtime without GTK, optionally serving the browser controller
//! and HTTP API. Its own executable is the GTK-free build; the packaged `rufin --headless` runs
//! the same `run`. It also hosts the source discovery worker process.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use rufin_core::{
    app,
    diagnostics::{Build, Client, Diagnostics},
    paths,
};

pub fn discovery_worker_argument() -> Option<ExitCode> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().as_deref() != Some(std::ffi::OsStr::new("--discovery-worker")) {
        return None;
    }
    let result = (|| {
        let timeout = arguments
            .next()
            .and_then(|value| value.to_str().and_then(|value| value.parse::<u64>().ok()))
            .ok_or("Usage: rufin --discovery-worker TIMEOUT_SECONDS".to_string())?;
        if arguments.next().is_some() {
            return Err("Usage: rufin --discovery-worker TIMEOUT_SECONDS".to_string());
        }
        sources::run_discovery_worker(timeout).map_err(|error| error.to_string())
    })();
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "{error}");
            ExitCode::FAILURE
        }
    })
}

pub fn run(arguments: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    match run_inner(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_inner(arguments: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    localization::initialize()?;
    let mut arguments = arguments.peekable();
    let mut address: Option<SocketAddr> = None;
    let mut files = Vec::new();
    while let Some(option) = arguments.next() {
        if option == "--listen" {
            address = Some(
                match arguments
                    .peek()
                    .and_then(|value| value.to_str())
                    .and_then(|value| value.parse::<SocketAddr>().ok())
                {
                    Some(value) => {
                        arguments.next();
                        value
                    }
                    None => "127.0.0.1:1717".parse().unwrap(),
                },
            );
        } else if option == "--" {
            files.extend(arguments);
            break;
        } else if option.to_string_lossy().starts_with('-') {
            return Err(format!(
                "Unknown option: {}; see rufin --help",
                option.to_string_lossy()
            ));
        } else {
            files.push(option);
        }
    }
    // Else the profile's controller token, made if it has none.
    let given = std::env::var("RUFIN_API_TOKEN")
        .ok()
        .filter(|token| !token.is_empty());
    let paths = paths::roots();
    let settings = app::startup_settings(&paths);
    let (diagnostics, _stderr) = Diagnostics::install(
        paths.state_dir(),
        Build::new(
            build_info::VERSION,
            build_info::DESCRIBE,
            build_info::PACKAGE,
            Client::Headless,
        ),
        settings.load().ui.debug_logging,
    );
    app::with_runtime(|runtime| {
        let inputs = runtime.block_on(app::runtime_inputs(
            diagnostics,
            false,
            settings,
            paths,
            |processing| playback_gstreamer::start_backend(processing, None),
            playback_gstreamer::available_audio_outputs,
        ))?;
        drop(inputs.receivers);
        let _commands = web::Local::start(inputs.products.clone(), {
            let products = inputs.products.clone();
            Arc::new(move |request: web::OpenRequest| {
                let products = products.clone();
                Box::pin(async move {
                    let local = products.settings.local_configuration();
                    rufin_core::open::arguments(
                        Arc::clone(&products.playback),
                        &products.library,
                        local.as_ref(),
                        request.files.into_iter().map(Into::into).collect(),
                    )
                    .await
                })
            })
        });
        let result = runtime.block_on(async {
            if !files.is_empty() {
                let local = inputs.products.settings.local_configuration();
                rufin_core::open::arguments(
                    Arc::clone(&inputs.products.playback),
                    &inputs.products.library,
                    local.as_ref(),
                    files,
                )
                .await
                .map_err(io::Error::other)?;
            }
            if let Some(address) = address {
                let first_visit = given.is_none();
                let token = match given {
                    Some(token) => token,
                    None => {
                        // Printed every start: a recreated container has no log of the first.
                        let token = inputs
                            .products
                            .settings
                            .web_controller_token(false)
                            .map_err(io::Error::other)?;
                        let _ =
                            writeln!(io::stdout().lock(), "Sign in with the access token {token}");
                        token
                    }
                };
                let listener = tokio::net::TcpListener::bind(address).await?;
                let _ = writeln!(
                    io::stdout().lock(),
                    "Rufin API listening on http://{}",
                    listener.local_addr()?
                );
                tokio::select! {
                    result = web::serve(listener, inputs.products.clone(), token, first_visit) => result,
                    result = wait_for_shutdown() => result,
                }
            } else {
                let _ = writeln!(
                    io::stdout().lock(),
                    "Rufin is running without a UI. Press Ctrl+C to stop."
                );
                wait_for_shutdown().await
            }
        });
        let stopped = inputs.products.shutdown(false);
        result.map_err(|error| error.to_string()).and(stopped)
    })
    .map_err(|error| error.to_string())?
}

async fn wait_for_shutdown() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
