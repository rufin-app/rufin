//! The card's reservation over org.freedesktop.ReserveDevice1, which PulseAudio, WirePlumber
//! and JACK hand ALSA cards to each other with (their reserve.c).

use super::alsa::{AlsaDevice, watch_removal};
use crate::lock_recover;
use gio::glib;
use gio::glib::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use tracing::{debug, info, warn};

/// Above WirePlumber (−20) and PulseAudio (0), which hand a card to any higher priority; below
/// JACK (`i32::MAX`).
const PRIORITY: i32 = 10;
/// The desktop audio servers ask at or below this.
const AUDIO_SERVERS: i32 = 0;
/// reserve.c takes a RequestRelease left unanswered for 5 s as a refusal.
const RELEASE_TIMEOUT_MS: i32 = 5000;
const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const ALLOW_REPLACEMENT: u32 = 1;
const REPLACE_EXISTING: u32 = 2;
const DO_NOT_QUEUE: u32 = 4;
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;
const XML: &str = r#"<node><interface name="org.freedesktop.ReserveDevice1">
<method name="RequestRelease"><arg name="priority" type="i" direction="in"/><arg name="result" type="b" direction="out"/></method>
<property name="Priority" type="i" access="read"/>
<property name="ApplicationName" type="s" access="read"/>
<property name="ApplicationDeviceName" type="s" access="read"/>
</interface></node>"#;

/// Whom a hold gives its card to when asked, as playback goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldState {
    /// Playing: nobody.
    Playing,
    /// Not playing: applications above the audio servers, once Rufin releases the card.
    Paused,
}

/// What happens to a hold that Rufin doesn't decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldEvent {
    /// Another application asks for the card while Rufin doesn't play: it hears back once
    /// Rufin drops the hold, or is refused when Rufin plays again.
    ReleaseRequested,
    /// Another application took the reservation without asking; the hold ended.
    Taken,
    /// The card is gone; the hold ended.
    Removed,
}

thread_local! {
    /// The requests for a hold's card that wait for Rufin to release it, on the hold's thread.
    static PENDING: RefCell<Vec<gio::DBusMethodInvocation>> = const { RefCell::new(Vec::new()) };
}

/// Answers every request waiting on this hold's thread.
fn answer_pending(released: bool) {
    for invocation in PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut())) {
        invocation.return_value(Some(&(released,).to_variant()));
    }
}

/// A card held for Rufin alone: its reservation and a watch on its removal, served from a
/// thread of their own. Dropping it gives the card back.
pub struct Hold {
    state: Arc<Mutex<HoldState>>,
    context: glib::MainContext,
    main_loop: glib::MainLoop,
    thread: Option<thread::JoinHandle<()>>,
}

impl Hold {
    /// Takes `device`'s card from its owner, blocking until it has it or is refused; the hold
    /// starts as `Playing`. `events` runs on the hold's thread and must not wait on anything
    /// that drops this hold. Without a session bus the card is held with no reservation.
    pub fn acquire(
        device: &AlsaDevice,
        events: impl Fn(HoldEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(HoldState::Playing));
        let context = glib::MainContext::new();
        let main_loop = glib::MainLoop::new(Some(&context), false);
        let (ready, taken) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("rufin-card-hold".to_string())
            .spawn({
                let (device, state) = (device.clone(), state.clone());
                let (context, main_loop) = (context.clone(), main_loop.clone());
                move || {
                    let _ = context.with_thread_default(|| match hold(&device, state, events) {
                        Ok(holding) => {
                            let _ = ready.send(Ok(()));
                            main_loop.run();
                            // Whoever asked for the card hears back: an audio server whose
                            // request goes unanswered ignores the name coming free.
                            while context.iteration(false) {}
                            drop(holding);
                            while context.iteration(false) {}
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                    });
                }
            })
            .map_err(|error| error.to_string())?;
        let held = taken
            .recv()
            .unwrap_or_else(|_| Err("The card hold did not start".to_string()));
        if let Err(error) = held {
            let _ = thread.join();
            return Err(error);
        }
        info!(device = device.pcm_name(), "Holding the card");
        Ok(Self {
            state,
            context,
            main_loop,
            thread: Some(thread),
        })
    }

    /// Whom the hold gives its card to from now on: playing refuses whoever waits.
    pub fn set_state(&self, state: HoldState) {
        let previous = std::mem::replace(&mut *lock_recover(&self.state), state);
        if previous != state && state == HoldState::Playing {
            self.context.invoke(|| answer_pending(false));
        }
    }
}

impl Drop for Hold {
    /// Whoever asked for the card hears back now that Rufin closed it.
    fn drop(&mut self) {
        let main_loop = self.main_loop.clone();
        self.context.invoke(move || {
            answer_pending(true);
            main_loop.quit();
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The card's reservation and the watch on its removal, let go on the hold's thread: the
/// watch's state belongs to it.
struct Holding {
    _reservation: Option<Reservation>,
    removal: glib::Source,
}

impl Drop for Holding {
    fn drop(&mut self) {
        self.removal.destroy();
    }
}

/// Takes the card and watches it, on the hold's thread.
fn hold(
    device: &AlsaDevice,
    state: Arc<Mutex<HoldState>>,
    events: impl Fn(HoldEvent) + 'static,
) -> Result<Holding, String> {
    let events: Rc<dyn Fn(HoldEvent)> = Rc::new(events);
    let done = Rc::new(Cell::new(false));
    let end: Rc<dyn Fn(HoldEvent)> = Rc::new({
        let (done, events) = (done.clone(), events.clone());
        move |how| {
            if !done.replace(true) {
                info!(?how, "The card hold ended");
                events(how);
            }
        }
    });
    let reservation = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => Some(Reservation::take(
            bus,
            device,
            state,
            done,
            events,
            end.clone(),
        )?),
        Err(error) => {
            debug!(%error, "No session bus: the card is held without a reservation");
            None
        }
    };
    let removal = watch_removal(device.index, move || end(HoldEvent::Removed))?;
    Ok(Holding {
        _reservation: reservation,
        removal,
    })
}

/// The card's reservation name, served while owned; dropping it lets the name go.
struct Reservation {
    bus: gio::DBusConnection,
    name: String,
    registration: Option<gio::RegistrationId>,
    _lost: gio::SignalSubscription,
}

impl Reservation {
    fn take(
        bus: gio::DBusConnection,
        device: &AlsaDevice,
        state: Arc<Mutex<HoldState>>,
        done: Rc<Cell<bool>>,
        events: Rc<dyn Fn(HoldEvent)>,
        end: Rc<dyn Fn(HoldEvent)>,
    ) -> Result<Self, String> {
        let name = format!("{INTERFACE}.Audio{}", device.index);
        let path = format!("/org/freedesktop/ReserveDevice1/Audio{}", device.index);
        let node = gio::DBusNodeInfo::for_xml(XML).map_err(|error| error.to_string())?;
        let interface = node
            .lookup_interface(INTERFACE)
            .ok_or("The reservation interface is missing")?;
        let pcm_name = device.pcm_name();
        // An audio server asks back as soon as the name is taken; the answer waits until
        // the thread's loop runs. A request Rufin gives way to waits until the card is closed.
        let registration = bus
            .register_object(&path, &interface)
            .method_call(move |_, _, _, _, _, parameters, invocation| {
                let priority = parameters
                    .get::<(i32,)>()
                    .map_or(i32::MIN, |(priority,)| priority);
                let releases = !done.get() && gives_way(*lock_recover(&state), priority);
                debug!(
                    priority,
                    releases,
                    ended = done.get(),
                    "Asked for the held card"
                );
                if releases {
                    PENDING.with(|pending| pending.borrow_mut().push(invocation));
                    events(HoldEvent::ReleaseRequested);
                } else {
                    invocation.return_value(Some(&(done.get(),).to_variant()));
                }
            })
            .property(move |_, _, _, _, property| match property {
                "Priority" => PRIORITY.to_variant(),
                "ApplicationName" => "Rufin".to_variant(),
                _ => pcm_name.to_variant(),
            })
            .build()
            .map_err(|error| error.to_string())?;
        let lost = bus.subscribe_to_signal(
            Some(BUS),
            Some(BUS),
            Some("NameLost"),
            Some(BUS_PATH),
            Some(&name),
            gio::DBusSignalFlags::NONE,
            move |_| end(HoldEvent::Taken),
        );
        let reservation = Self {
            bus,
            name,
            registration: Some(registration),
            _lost: lost,
        };
        reservation.acquire(device, &path)?;
        Ok(reservation)
    }

    /// reserve.c's acquire: the name when it is free, else after its owner releases it. Rufin
    /// waits in the name's queue meanwhile, so the bus hands it over as the owner lets go:
    /// WirePlumber takes a name it sees free back at once, sets the card up again, and then
    /// lists the card's outputs under new names (through 0.5.20).
    fn acquire(&self, device: &AlsaDevice, path: &str) -> Result<(), String> {
        let first = self.request_name(ALLOW_REPLACEMENT);
        if let Ok(app_id) = std::env::var("FLATPAK_ID") {
            let own_name = first.is_err();
            let devices = !Path::new(&format!("/dev/snd/controlC{}", device.index)).exists();
            if own_name || devices {
                return Err(flatpak_refusal(&app_id, own_name, devices));
            }
        }
        if first.map_err(|error| error.to_string())? == PRIMARY_OWNER {
            return Ok(());
        }
        let busy = || format!("Another application is using {} and keeps it", device.name);
        let released = self
            .bus
            .call_sync(
                Some(&self.name),
                path,
                INTERFACE,
                "RequestRelease",
                Some(&(PRIORITY,).to_variant()),
                Some(&<(bool,)>::static_variant_type()),
                gio::DBusCallFlags::NONE,
                RELEASE_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(bool,)>())
            .is_some_and(|(released,)| released);
        if !released {
            return Err(busy());
        }
        match self.request_name(DO_NOT_QUEUE | ALLOW_REPLACEMENT | REPLACE_EXISTING) {
            Ok(PRIMARY_OWNER | ALREADY_OWNER) => Ok(()),
            Ok(_) => Err(busy()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn request_name(&self, flags: u32) -> Result<u32, glib::Error> {
        self.bus
            .call_sync(
                Some(BUS),
                BUS_PATH,
                BUS,
                "RequestName",
                Some(&(self.name.as_str(), flags).to_variant()),
                Some(&<(u32,)>::static_variant_type()),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .map(|reply| reply.get::<(u32,)>().map_or(0, |(reply,)| reply))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // A name it waits for leaves the queue; one it does not own is answered as such.
        if let Err(error) = self.bus.call_sync(
            Some(BUS),
            BUS_PATH,
            BUS,
            "ReleaseName",
            Some(&(self.name.as_str(),).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        ) {
            warn!(%error, name = self.name, "Could not let the card's reservation go");
        }
        if let Some(registration) = self.registration.take() {
            let _ = self.bus.unregister_object(registration);
        }
    }
}

/// Whether Rufin releases its card for a request at `priority`.
fn gives_way(state: HoldState, priority: i32) -> bool {
    match state {
        HoldState::Playing => false,
        HoldState::Paused => priority > AUDIO_SERVERS,
    }
}

/// Flatpak grants neither the reservation names nor, without the PulseAudio socket, /dev/snd;
/// the user has to.
fn flatpak_refusal(app_id: &str, own_name: bool, devices: bool) -> String {
    let mut command = String::from("flatpak override --user");
    if own_name {
        command.push_str(" --own-name='org.freedesktop.ReserveDevice1.*'");
    }
    if devices {
        command.push_str(" --device=all");
    }
    format!(
        "Rufin's Flatpak sandbox cannot take the sound card for itself. Allow it with \
         `{command} {app_id}`, then restart Rufin."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_give_way_by_state_and_priority() {
        const WIREPLUMBER: i32 = -20;
        const PULSEAUDIO: i32 = 0;
        const PLAYER: i32 = 1;
        const JACK: i32 = i32::MAX;
        for priority in [WIREPLUMBER, PULSEAUDIO, PLAYER, JACK] {
            assert!(!gives_way(HoldState::Playing, priority));
        }
        assert!(!gives_way(HoldState::Paused, WIREPLUMBER));
        assert!(!gives_way(HoldState::Paused, PULSEAUDIO));
        assert!(gives_way(HoldState::Paused, PLAYER));
        assert!(gives_way(HoldState::Paused, JACK));
    }

    #[test]
    fn flatpak_refusal_gives_the_override() {
        let command = |own_name, devices| {
            let message = flatpak_refusal("app.rufin.rufin", own_name, devices);
            message
                .split('`')
                .nth(1)
                .map(str::to_owned)
                .unwrap_or_default()
        };
        assert_eq!(
            command(true, false),
            "flatpak override --user --own-name='org.freedesktop.ReserveDevice1.*' \
             app.rufin.rufin"
        );
        assert_eq!(
            command(false, true),
            "flatpak override --user --device=all app.rufin.rufin"
        );
        assert_eq!(
            command(true, true),
            "flatpak override --user --own-name='org.freedesktop.ReserveDevice1.*' \
             --device=all app.rufin.rufin"
        );
    }
}
