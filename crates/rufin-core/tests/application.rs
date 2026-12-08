use std::time::Duration;

use playback::{BackendCommand, BackendError, BackendEvent, PlaybackBackend};
use rufin_core::{
    app,
    diagnostics::{Build, Client, Diagnostics},
    paths::Paths,
};

struct IdleBackend;

impl PlaybackBackend for IdleBackend {
    fn send(&mut self, _: BackendCommand) -> Result<(), BackendError> {
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }
}

#[test]
fn application_starts_on_a_worker_and_reopens_saved_settings_without_a_ui() {
    let directory = tempfile::tempdir().unwrap();
    let paths = Paths {
        config: directory.path().join("config"),
        cache: directory.path().join("cache"),
        data: directory.path().join("data"),
        state: directory.path().join("state"),
    };
    let (diagnostics, _stderr) = Diagnostics::install(
        paths.state_dir(),
        Build::new(env!("CARGO_PKG_VERSION"), "", "", Client::Headless),
        false,
    );
    let legacy_device = paths.connect_dir().join("device.json");
    std::fs::create_dir_all(paths.connect_dir()).unwrap();
    std::fs::write(
        &legacy_device,
        br#"{"name":"Saved device","relay":"https://relay.example"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(paths.store_file().parent().unwrap()).unwrap();
    std::fs::write(paths.store_file(), b"unreadable database").unwrap();
    for reopening in [false, true] {
        app::with_runtime(|runtime| {
            let inputs = runtime
                .block_on(runtime.spawn(app::runtime_inputs(
                    diagnostics.clone(),
                    false,
                    app::startup_settings(&paths),
                    paths.clone(),
                    |_| Ok(Box::new(IdleBackend) as Box<dyn PlaybackBackend>),
                    Vec::new,
                )))
                .unwrap()
                .unwrap();
            assert!(!inputs.temporary_store);
            let relay = if reopening {
                rufin_connect::IrohRelay::Off
            } else {
                rufin_connect::IrohRelay::Custom {
                    url: "https://relay.example".into(),
                }
            };
            let connect = inputs.products.connect.status();
            assert_eq!(connect.settings.name, "Saved device");
            assert_eq!(connect.settings.relay.as_deref(), relay.custom_url());
            assert_eq!(inputs.products.settings.iroh_relay(), relay);
            let device: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&legacy_device).unwrap()).unwrap();
            assert!(device.get("relay").is_none());
            assert_eq!(
                inputs.products.settings.load().application.private_mode,
                reopening
            );
            let settings = inputs.products.settings.clone();
            runtime
                .block_on(runtime.spawn_blocking(move || {
                    settings.set_private_mode(true).unwrap();
                    settings
                        .set_iroh_relay(rufin_connect::IrohRelay::Off)
                        .unwrap();
                    settings.flush().unwrap();
                }))
                .unwrap();
            inputs.products.playback.set_muted(true);
            let mut playback = inputs.products.playback.updates.subscribe();
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let Some(projection) = playback.recv().await.unwrap() else {
                            continue;
                        };
                        if projection.view.controls.muted {
                            break;
                        }
                    }
                })
                .await
                .expect("shared playback commands publish without GTK");
            });
            inputs.receivers.visualizer.close();
            drop(inputs.receivers);
            inputs.products.shutdown(false).unwrap();
        })
        .unwrap();
    }
}
