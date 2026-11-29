use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tokio::sync::watch;
#[cfg(feature = "bindings")]
uniffi::custom_type!(SocketAddr, String, {
    remote,
    lower: |address| address.to_string(),
    try_lift: |address| Ok(address.parse()?),
});

use rufin_core::runtime::ProductHandles;

#[derive(Clone, Default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ControllerStatus {
    pub address: Option<SocketAddr>,
    pub token: String,
    pub error: Option<String>,
    pub settings: rufin_core::settings::ControllerSettings,
    /// The signed-in browsers, most recently used first.
    pub sessions: Vec<ControllerSession>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ControllerSession {
    pub id: String,
    pub name: String,
    /// How it signed in, from where and when it was last active.
    pub summary: String,
}

/// The browser a Quick Connect code belongs to, shown before it is approved.
#[derive(Clone, Debug)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct QuickConnectDevice {
    pub name: String,
    pub address: String,
}

fn session_list(
    sessions: &[rufin_core::settings::ControllerSessionRecord],
) -> Vec<ControllerSession> {
    let mut sessions = sessions.to_vec();
    sessions.sort_by(|a, b| {
        b.last_seen
            .cmp(&a.last_seen)
            .then(b.signed_in.cmp(&a.signed_in))
    });
    sessions
        .iter()
        .map(|session| ControllerSession {
            id: session.id.clone(),
            name: session.name.clone(),
            summary: super::access::session_summary(session),
        })
        .collect()
}

#[cfg_attr(feature = "bindings", uniffi::export)]
pub fn controller_addresses(
    status: &ControllerStatus,
) -> Result<Vec<SocketAddr>, rufin_core::settings::SettingsError> {
    let Some(address) = status.address else {
        return Ok(Vec::new());
    };
    if !address.ip().is_unspecified() {
        return Ok(vec![address]);
    }
    let mut addresses = playback_cast::network_addresses()
        .map_err(rufin_core::settings::SettingsError::from)?
        .into_iter()
        .filter(|ip| ip.is_ipv4() == address.is_ipv4())
        .map(|ip| SocketAddr::new(ip, address.port()))
        .collect::<Vec<_>>();
    let loopback = if address.is_ipv4() {
        Ipv4Addr::LOCALHOST.into()
    } else {
        Ipv6Addr::LOCALHOST.into()
    };
    addresses.push(SocketAddr::new(loopback, address.port()));
    addresses.sort_unstable();
    addresses.dedup();
    Ok(addresses)
}

/// Owned by the host, independently of the playback and library it exposes.
#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct Controller {
    task: tokio::task::JoinHandle<()>,
    status: watch::Receiver<ControllerStatus>,
    runtime: tokio::runtime::Handle,
    settings: rufin_core::SettingsHandle,
    /// Who may use the running controller; none while it is off.
    access: Arc<std::sync::Mutex<Option<Arc<super::Authorization>>>>,
}

impl Controller {
    pub fn new(products: ProductHandles) -> Self {
        let settings = products.settings.clone();
        let runtime = products.runtime.clone();
        let mut changes = settings.changes();
        // The controller starts again when its settings or its token change.
        let wanted = |stored: &rufin_core::settings::StoredSettings| {
            (
                stored.ui.web_controller.clone(),
                stored.web_controller_token_revision,
            )
        };
        let (status, receiver) = watch::channel(ControllerStatus {
            settings: changes.borrow().ui.web_controller.clone(),
            ..Default::default()
        });
        let access = Arc::new(std::sync::Mutex::new(None::<Arc<super::Authorization>>));
        let running = access.clone();
        let task = products.runtime.clone().spawn(async move {
            let mut current = wanted(&changes.borrow_and_update());
            let changed = async |changes: &mut watch::Receiver<
                std::sync::Arc<rufin_core::settings::StoredSettings>,
            >,
                                 current: &mut (rufin_core::settings::ControllerSettings, u64)| {
                while changes.changed().await.is_ok() {
                    let next = wanted(&changes.borrow_and_update());
                    if next != *current {
                        *current = next;
                        return true;
                    }
                }
                false
            };
            loop {
                let config = current.0.clone();
                status.send_replace(ControllerStatus {
                    settings: config.clone(),
                    ..Default::default()
                });
                let run = async {
                    if !config.enabled {
                        return Ok(());
                    }
                    let settings = products.settings.clone();
                    let token =
                        tokio::task::spawn_blocking(move || settings.web_controller_token(false))
                            .await
                            .map_err(|error| error.to_string())??;
                    let authorization =
                        super::Authorization::load(&token, products.settings.clone()).await?;
                    let listener =
                        bind_available_port(SocketAddr::new(config.address, config.port))
                            .await
                            .map_err(|error| error.to_string())?;
                    let address = listener.local_addr().map_err(|error| error.to_string())?;
                    status.send_replace(ControllerStatus {
                        address: Some(address),
                        token: token.clone(),
                        settings: config.clone(),
                        ..Default::default()
                    });
                    *running.lock().expect("controller access") = Some(authorization.clone());
                    let mut sessions = authorization.sessions();
                    let listed = async {
                        loop {
                            let list = session_list(&sessions.borrow_and_update());
                            status.send_modify(|status| status.sessions = list);
                            if sessions.changed().await.is_err() {
                                return std::future::pending().await;
                            }
                        }
                    };
                    tokio::select! {
                        result = super::serve_with(listener, products.clone(), authorization) => {
                            result.map_err(|error| error.to_string())
                        }
                        () = listed => Ok(()),
                    }
                };
                let finished = tokio::select! {
                    result = run => Some(result),
                    more = changed(&mut changes, &mut current) => {
                        if !more { break; }
                        None
                    }
                };
                // The approvals and removals the apps send need the running server.
                *running.lock().expect("controller access") = None;
                if let Some(result) = finished {
                    if let Err(error) = result {
                        tracing::warn!(%error, "web controller stopped");
                        status.send_replace(ControllerStatus {
                            settings: config.clone(),
                            error: Some(error),
                            ..Default::default()
                        });
                    }
                    if !changed(&mut changes, &mut current).await {
                        break;
                    }
                }
            }
        });
        Self {
            task,
            status: receiver,
            runtime,
            settings,
            access,
        }
    }

    pub fn status(&self) -> watch::Receiver<ControllerStatus> {
        self.status.clone()
    }

    pub fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn bind_available_port(mut address: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    loop {
        match tokio::net::TcpListener::bind(address).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                let Some(port) = address.port().checked_add(1) else {
                    return Err(error);
                };
                address.set_port(port);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl Controller {
    pub fn subscribe(&self) -> Arc<ControllerSubscription> {
        let mut changes = self.status();
        changes.mark_changed();
        Arc::new(ControllerSubscription {
            changes: tokio::sync::Mutex::new(changes),
        })
    }
    pub async fn token(
        &self,
        regenerate: bool,
    ) -> Result<String, rufin_core::settings::SettingsError> {
        let settings = self.settings.clone();
        self.runtime
            .spawn_blocking(move || settings.web_controller_token(regenerate))
            .await
            .map_err(|error| rufin_core::settings::SettingsError::from(error.to_string()))?
            .map_err(Into::into)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl Controller {
    /// The browser waiting with Quick Connect code `code`, to show before approving it.
    pub fn quick_connect_device(
        &self,
        code: String,
    ) -> Result<QuickConnectDevice, rufin_core::settings::SettingsError> {
        let request = self
            .running()?
            .quick_connect_request(&code)
            .ok_or_else(|| localization::tr("This code is not valid or has expired"))?;
        Ok(QuickConnectDevice {
            name: request.name,
            address: request.address.to_string(),
        })
    }

    /// Lets the browser waiting with `code` sign in.
    pub fn approve_quick_connect(
        &self,
        code: String,
    ) -> Result<(), rufin_core::settings::SettingsError> {
        if self.running()?.approve(&code) {
            Ok(())
        } else {
            Err(localization::tr("This code is not valid or has expired").into())
        }
    }

    /// Signs a browser out.
    pub fn remove_session(&self, id: String) -> Result<(), rufin_core::settings::SettingsError> {
        if self.running()?.remove(&id) {
            Ok(())
        } else {
            Err(localization::tr("This device is not signed in").into())
        }
    }
}

impl Controller {
    fn running(&self) -> Result<Arc<super::Authorization>, rufin_core::settings::SettingsError> {
        self.access
            .lock()
            .expect("controller access")
            .clone()
            .ok_or_else(|| localization::tr("Controller is not running").into())
    }
}

#[cfg_attr(feature = "bindings", derive(uniffi::Object))]
pub struct ControllerSubscription {
    changes: tokio::sync::Mutex<watch::Receiver<ControllerStatus>>,
}
#[cfg_attr(feature = "bindings", uniffi::export)]
impl ControllerSubscription {
    pub async fn next(&self) -> Result<ControllerStatus, rufin_core::settings::SettingsError> {
        let mut changes = self.changes.lock().await;
        changes
            .changed()
            .await
            .map_err(|error| rufin_core::settings::SettingsError::from(error.to_string()))?;
        Ok(changes.borrow_and_update().clone())
    }
}
