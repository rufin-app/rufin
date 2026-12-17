//! Casting outputs: a `playback::PlaybackBackend` that plays on UPnP renderers, Google Cast
//! devices and Plex players instead of this device, with their discovery and the relay that
//! serves them the stream. The queue and playback decisions stay in `rufin-core`, as for the
//! GStreamer backend.

mod chromecast;
mod discovery;
mod live;
pub mod plex;
mod relay;
mod upnp;
mod upnp_transport;
mod visualizer;

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chromecast::GoogleCastController;
use discovery::{DiscoveredTarget, discover_google_cast, discover_upnp};
pub use live::LiveRenderer;
use playback::{
    BackendCommand, BackendError, BackendEvent, BackendFailure, EventWaker, PlaybackBackend,
    ProcessingRequest, RemoteOutput, RemoteOutputProtocol,
};
use relay::{RelayServer, available_networks, network_address, network_binding_for};
use upnp::UpnpController;
use upnp_transport::UpnpDevice;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a renderer added by address has to answer.
const ADDED_RENDERER_TIMEOUT: Duration = Duration::from_secs(3);

/// Whether discovery found the device an added address reached: by id, or a Cast device by its
/// address, which is all an added one has.
fn discovered_already(discovered: &[DiscoveredTarget], added: &DiscoveredTarget) -> bool {
    discovered.iter().any(|target| {
        target.output().id == added.output().id
            || matches!((target, added), (
                DiscoveredTarget::GoogleCast { address: found, .. },
                DiscoveredTarget::GoogleCast { address, .. },
            ) if found == address)
    })
}
const GOOGLE_CAST_STATUS_INTERVAL: Duration = Duration::from_millis(500);
const UPNP_STATUS_INTERVAL: Duration = Duration::from_secs(1);

pub struct CastManager {
    targets: Mutex<HashMap<String, DiscoveredTarget>>,
    /// The renderers added by address, as this device last reached them.
    added: Mutex<Vec<playback::AddedRenderer>>,
    proxy_media: Arc<AtomicBool>,
    network_interface: Mutex<Option<String>>,
}

pub fn network_addresses() -> Result<Vec<std::net::IpAddr>, String> {
    relay::local_interface_addresses()
        .map(|interfaces| interfaces.into_iter().map(|(_, address)| address).collect())
}

impl CastManager {
    pub fn new(proxy_media: bool, network_interface: Option<String>) -> Self {
        Self {
            targets: Mutex::new(HashMap::new()),
            added: Mutex::new(Vec::new()),
            proxy_media: Arc::new(AtomicBool::new(proxy_media)),
            network_interface: Mutex::new(network_interface),
        }
    }

    pub fn set_proxy_media(&self, enabled: bool) {
        self.proxy_media.store(enabled, Ordering::Release);
    }

    /// The renderers added by address: each kept, and asked again at the next discovery.
    pub fn set_added_renderers(&self, entries: &[String]) {
        let mut added = self.added.lock();
        let previous = std::mem::take(&mut *added);
        *added = entries
            .iter()
            .map(|entry| {
                previous
                    .iter()
                    .find(|known| known.entry == *entry)
                    .cloned()
                    .unwrap_or_else(|| playback::AddedRenderer {
                        entry: entry.clone(),
                        output: None,
                        error: None,
                    })
            })
            .collect();
    }

    pub fn added_renderers(&self) -> Vec<playback::AddedRenderer> {
        self.added.lock().clone()
    }

    /// Asks the renderer at `entry` now, from this device; one that answers can be played to.
    pub fn check_renderer(&self, entry: &str) -> playback::AddedRenderer {
        let network_interface = self.network_interface.lock().clone();
        let local_address = network_interface
            .as_deref()
            .and_then(|name| network_address(name).ok().flatten());
        let found = discovery::renderer_at(
            entry,
            local_address,
            local_address.and(network_interface.as_deref()),
            ADDED_RENDERER_TIMEOUT,
        );
        let renderer = match found {
            Ok(target) => {
                let output = target.output().clone();
                self.targets.lock().insert(output.id.clone(), target);
                playback::AddedRenderer {
                    entry: entry.to_string(),
                    output: Some(output),
                    error: None,
                }
            }
            Err(error) => playback::AddedRenderer {
                entry: entry.to_string(),
                output: None,
                error: Some(error),
            },
        };
        if let Some(known) = self
            .added
            .lock()
            .iter_mut()
            .find(|known| known.entry == entry)
        {
            *known = renderer.clone();
        }
        renderer
    }

    pub fn available_networks(&self) -> Result<Vec<playback::CastNetwork>, String> {
        available_networks()
    }

    pub fn set_network_interface(&self, network_interface: Option<String>) {
        *self.network_interface.lock() = network_interface;
    }

    pub fn discover(&self) -> Result<Vec<RemoteOutput>, String> {
        let started = Instant::now();
        let network_interface = self.network_interface.lock().clone();
        let local_address = network_interface
            .as_deref()
            .map(network_address)
            .transpose()?
            .flatten();
        if network_interface.is_some() && local_address.is_none() {
            tracing::warn!(
                network_interface = ?network_interface,
                "selected casting network is unavailable; using automatic discovery"
            );
        }
        let bound_network_interface = local_address.and(network_interface.clone());
        let added_interface = bound_network_interface.clone();
        let upnp = thread::spawn(move || {
            discover_upnp(
                DISCOVERY_TIMEOUT,
                local_address,
                bound_network_interface.as_deref(),
            )
        });
        let google_cast = thread::spawn(|| discover_google_cast(DISCOVERY_TIMEOUT));
        // The renderers added by address are asked at the same time.
        let entries = self
            .added
            .lock()
            .iter()
            .map(|added| added.entry.clone())
            .collect::<Vec<_>>();
        let added = entries
            .into_iter()
            .map(|entry| {
                let network_interface = added_interface.clone();
                thread::spawn(move || {
                    let found = discovery::renderer_at(
                        &entry,
                        local_address,
                        network_interface.as_deref(),
                        ADDED_RENDERER_TIMEOUT,
                    );
                    (entry, found)
                })
            })
            .collect::<Vec<_>>();
        let upnp = upnp
            .join()
            .map_err(|_| "UPnP discovery stopped unexpectedly".to_string())?;
        let google_cast = google_cast
            .join()
            .map_err(|_| "Google Cast discovery stopped unexpectedly".to_string())?;
        let mut reached = Vec::new();
        for (entry, found) in added.into_iter().filter_map(|worker| worker.join().ok()) {
            let renderer = match found {
                Ok(target) => {
                    let output = target.output().clone();
                    reached.push(target);
                    playback::AddedRenderer {
                        entry: entry.clone(),
                        output: Some(output),
                        error: None,
                    }
                }
                Err(error) => playback::AddedRenderer {
                    entry: entry.clone(),
                    output: None,
                    error: Some(error),
                },
            };
            if let Some(known) = self
                .added
                .lock()
                .iter_mut()
                .find(|known| known.entry == entry)
            {
                *known = renderer;
            }
        }
        let mut discovered = Vec::new();
        let mut errors = Vec::new();
        match upnp {
            Ok(targets) => discovered.extend(targets),
            Err(error) => errors.push(error),
        }
        // A renderer discovery found as well is offered once, under the id they share.
        for target in reached {
            if !discovered_already(&discovered, &target) {
                discovered.push(target);
            }
        }
        match google_cast {
            Ok(targets) => discovered.extend(targets),
            Err(error) => errors.push(error),
        }
        if discovered.is_empty() && errors.len() == 2 {
            return Err(errors.join("; "));
        }
        for error in errors {
            tracing::debug!(%error, "network output discovery was partially unavailable");
        }
        discovered.sort_by(|left, right| {
            left.output()
                .name
                .to_lowercase()
                .cmp(&right.output().name.to_lowercase())
                .then_with(|| left.output().protocol.cmp(&right.output().protocol))
        });
        let outputs = discovered
            .iter()
            .map(|target| target.output().clone())
            .collect::<Vec<_>>();
        let upnp = outputs
            .iter()
            .filter(|output| output.protocol == RemoteOutputProtocol::Upnp)
            .count();
        let google_cast = outputs.len().saturating_sub(upnp);
        tracing::debug!(
            upnp,
            google_cast,
            elapsed_ms = started.elapsed().as_millis(),
            "completed network output discovery"
        );
        *self.targets.lock() = discovered
            .into_iter()
            .map(|target| (target.output().id.clone(), target))
            .collect();
        Ok(outputs)
    }

    /// The live route to the UPnP renderer `output`: the engine's stream, served for it to
    /// play as one resource.
    pub fn live_renderer(&self, output: &RemoteOutput) -> Result<LiveRenderer, String> {
        let target = self
            .targets
            .lock()
            .get(&output.id)
            .cloned()
            .ok_or_else(|| format!("{} is no longer available", output.name))?;
        let DiscoveredTarget::Upnp {
            device, address, ..
        } = target
        else {
            return Err("Only a UPnP renderer plays the live stream".into());
        };
        let network_interface = self.network_interface.lock().clone();
        LiveRenderer::open(
            *device,
            address,
            &output.id,
            output.name.clone(),
            network_interface.as_deref(),
        )
    }

    pub fn connect(
        &self,
        output: &RemoteOutput,
        processing: tokio::sync::watch::Receiver<ProcessingRequest>,
    ) -> Result<CastPlaybackBackend, String> {
        let target = self
            .targets
            .lock()
            .get(&output.id)
            .cloned()
            .ok_or_else(|| format!("{} is no longer available", output.name))?;
        let network_interface = self.network_interface.lock().clone();
        CastPlaybackBackend::new(
            target,
            Arc::clone(&self.proxy_media),
            network_interface,
            processing,
        )
    }
}

#[derive(Default)]
struct Mailbox {
    ready: Vec<BackendEvent>,
    waker: Option<EventWaker>,
}

pub struct CastPlaybackBackend {
    commands: SyncSender<WorkerCommand>,
    events: Arc<Mutex<Mailbox>>,
    thread: Option<JoinHandle<()>>,
}

impl CastPlaybackBackend {
    fn new(
        target: DiscoveredTarget,
        proxy_media: Arc<AtomicBool>,
        network_interface: Option<String>,
        processing: tokio::sync::watch::Receiver<ProcessingRequest>,
    ) -> Result<Self, String> {
        let (selected_local_address, bound_network_interface) =
            if let Some(network_interface) = network_interface.as_deref() {
                let (address, bound_interface) =
                    network_binding_for(target.address(), Some(network_interface))?;
                (Some(address), bound_interface.map(ToOwned::to_owned))
            } else {
                (None, None)
            };
        let relay =
            RelayServer::start(target.address(), proxy_media, network_interface.as_deref())?;
        let controller = match target {
            DiscoveredTarget::Upnp { device, .. } => {
                let device = if device.local_address() == selected_local_address
                    && device.network_interface() == bound_network_interface.as_deref()
                {
                    *device
                } else {
                    UpnpDevice::from_url(
                        device.url().as_str(),
                        selected_local_address,
                        bound_network_interface.as_deref(),
                    )?
                };
                let mut controller = UpnpController::new(device)?;
                controller.verify_connection()?;
                Controller::Upnp(Box::new(controller))
            }
            DiscoveredTarget::GoogleCast { address, .. } => {
                Controller::GoogleCast(Box::new(GoogleCastController::new(address)?))
            }
        };
        let (commands, receiver) = sync_channel(64);
        let events = Arc::new(Mutex::new(Mailbox::default()));
        let worker_events = Arc::clone(&events);
        let thread = thread::Builder::new()
            .name("rufin-cast-output".to_string())
            .spawn(move || run_controller(controller, relay, receiver, worker_events, processing))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            commands,
            events,
            thread: Some(thread),
        })
    }
}

fn private_http_error(error: reqwest::Error) -> String {
    let description = if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "response body failed"
    } else if error.is_decode() {
        "response decoding failed"
    } else {
        return error.without_url().to_string();
    };
    description.to_string()
}

impl PlaybackBackend for CastPlaybackBackend {
    fn send(&mut self, command: BackendCommand) -> Result<(), BackendError> {
        self.commands
            .send(WorkerCommand::Backend(Box::new(command)))
            .map_err(|_| BackendError::ChannelClosed)
    }

    fn drain_events(&mut self) -> Vec<BackendEvent> {
        std::mem::take(&mut self.events.lock().ready)
    }

    fn set_event_waker(&mut self, waker: EventWaker) {
        let pending = {
            let mut events = self.events.lock();
            events.waker = Some(Arc::clone(&waker));
            !events.ready.is_empty()
        };
        if pending {
            waker();
        }
    }

    fn shutdown(&mut self) -> Result<(), BackendError> {
        let _ = self.commands.send(WorkerCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            thread.join().map_err(|_| {
                BackendError::Backend("cast output stopped unexpectedly".to_string())
            })?;
        }
        Ok(())
    }
}

impl Drop for CastPlaybackBackend {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

enum WorkerCommand {
    Backend(Box<BackendCommand>),
    Shutdown,
}

enum Controller {
    Upnp(Box<UpnpController>),
    GoogleCast(Box<GoogleCastController>),
}

impl Controller {
    fn current_run(&self) -> Option<playback::RunId> {
        match self {
            Self::Upnp(controller) => controller.current_run(),
            Self::GoogleCast(controller) => controller.current_run(),
        }
    }

    fn poll_interval(&self) -> Duration {
        match self {
            Self::Upnp(_) => UPNP_STATUS_INTERVAL,
            Self::GoogleCast(_) => GOOGLE_CAST_STATUS_INTERVAL,
        }
    }

    fn initial_events(&self) -> Vec<BackendEvent> {
        match self {
            Self::Upnp(controller) => controller.initial_events(),
            Self::GoogleCast(controller) => controller.initial_events(),
        }
    }

    fn handle(
        &mut self,
        command: BackendCommand,
        relay: &RelayServer,
    ) -> Result<Vec<BackendEvent>, String> {
        match self {
            Self::Upnp(controller) => controller.handle(command, relay),
            Self::GoogleCast(controller) => controller.handle(command, relay),
        }
    }

    fn poll(&mut self, relay: &RelayServer) -> Result<Vec<BackendEvent>, String> {
        match self {
            Self::Upnp(controller) => controller.poll(relay),
            Self::GoogleCast(controller) => controller.poll(relay),
        }
    }

    fn set_processing(
        &mut self,
        request: ProcessingRequest,
        relay: &RelayServer,
    ) -> Result<Vec<BackendEvent>, String> {
        match self {
            Self::Upnp(controller) => controller.set_processing(request, relay),
            Self::GoogleCast(controller) => controller.set_processing(request, relay),
        }
    }

    fn shutdown(&mut self) {
        match self {
            Self::Upnp(controller) => controller.shutdown(),
            Self::GoogleCast(controller) => controller.shutdown(),
        }
    }

    fn visualizer(&self, relay: &RelayServer) -> Option<BackendEvent> {
        match self {
            Self::Upnp(controller) => controller.visualizer(relay),
            Self::GoogleCast(controller) => controller.visualizer(relay),
        }
    }
}

fn run_controller(
    mut controller: Controller,
    mut relay: RelayServer,
    commands: Receiver<WorkerCommand>,
    events: Arc<Mutex<Mailbox>>,
    mut processing: tokio::sync::watch::Receiver<ProcessingRequest>,
) {
    publish(&events, controller.initial_events());
    let mut last_poll = Instant::now();
    let mut last_frame = Instant::now();
    let mut visualizing = false;
    let mut initial_processing = true;
    let mut held = None;
    loop {
        let mut command = held.take().map_or_else(
            || commands.recv_timeout(Duration::from_millis(if visualizing { 33 } else { 100 })),
            Ok,
        );
        // A dragged volume slider queues levels faster than a receiver confirms them; only the
        // latest one is sent.
        while let Ok(WorkerCommand::Backend(current)) = &command
            && matches!(current.as_ref(), BackendCommand::SetOutputVolume { .. })
        {
            match commands.try_recv() {
                Ok(WorkerCommand::Backend(next))
                    if matches!(next.as_ref(), BackendCommand::SetOutputVolume { .. }) =>
                {
                    command = Ok(WorkerCommand::Backend(next));
                }
                Ok(other) => {
                    held = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        if initial_processing || processing.has_changed().unwrap_or(false) {
            initial_processing = false;
            let request = processing.borrow_and_update().clone();
            let output = request.output.clone();
            match controller.set_processing(request, &relay) {
                Ok(update) => publish(&events, update),
                Err(message) => publish(
                    &events,
                    vec![BackendEvent::ProcessingFailed { output, message }],
                ),
            }
        }
        match command {
            Ok(WorkerCommand::Backend(command)) => {
                if let BackendCommand::ConfigureAudio(settings) = command.as_ref() {
                    relay.visualizer_fft_size = settings.visualizer_fft_size as usize;
                }
                let run = command.run().or_else(|| controller.current_run());
                let requested_playing = match command.as_ref() {
                    BackendCommand::Play { .. } => Some(true),
                    BackendCommand::Pause { .. } | BackendCommand::FadeOut { .. } => Some(false),
                    _ => None,
                };
                match controller.handle(*command, &relay) {
                    Ok(update) => publish(&events, update),
                    Err(error) => publish_error(
                        &events,
                        run,
                        controller.current_run(),
                        requested_playing,
                        error,
                    ),
                }
            }
            Ok(WorkerCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if last_poll.elapsed() >= controller.poll_interval() {
            let run = controller.current_run();
            match controller.poll(&relay) {
                Ok(update) => publish(&events, update),
                Err(error) => publish_error(&events, run, controller.current_run(), None, error),
            }
            last_poll = Instant::now();
        }
        if last_frame.elapsed() >= Duration::from_millis(33) {
            let frame = controller.visualizer(&relay);
            visualizing = frame.is_some();
            if let Some(frame) = frame {
                publish(&events, vec![frame]);
            }
            last_frame = Instant::now();
        }
    }
    controller.shutdown();
    relay.shutdown();
}

fn publish(events: &Mutex<Mailbox>, mut update: Vec<BackendEvent>) {
    if update.is_empty() {
        return;
    }
    let waker = {
        let mut events = events.lock();
        let wake = events.ready.is_empty();
        events.ready.append(&mut update);
        wake.then(|| events.waker.clone()).flatten()
    };
    if let Some(waker) = waker {
        waker();
    }
}

fn publish_error(
    events: &Mutex<Mailbox>,
    run: Option<playback::RunId>,
    current_run: Option<playback::RunId>,
    requested_playing: Option<bool>,
    error: String,
) {
    let error = BackendFailure::new(error);
    let event = if let Some(run) = run.filter(|run| Some(*run) != current_run) {
        BackendEvent::Error { run, error }
    } else if let (Some(run), Some(requested_playing)) = (run, requested_playing) {
        BackendEvent::TransportRejected {
            run,
            requested_playing,
            error,
        }
    } else {
        BackendEvent::OperationFailed { run, error }
    };
    publish(events, vec![event]);
}
