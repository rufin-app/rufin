use std::net::{IpAddr, Ipv4Addr};
#[cfg(feature = "bindings")]
uniffi::custom_type!(IpAddr, String, {
    remote,
    lower: |address| address.to_string(),
    try_lift: |address| Ok(address.parse()?),
});

use secrets::SecretKey;
use serde::{Deserialize, Serialize};

use super::SettingsOwner;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ControllerSettings {
    pub enabled: bool,
    pub address: IpAddr,
    pub port: u16,
}

impl Default for ControllerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            address: Ipv4Addr::LOCALHOST.into(),
            port: 1717,
        }
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_controller_enabled(
        &self,
        enabled: bool,
    ) -> Result<ControllerSettings, super::SettingsError> {
        self.update_controller(|settings| settings.enabled = enabled)
            .map_err(Into::into)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_controller_remote(
        &self,
        remote: bool,
    ) -> Result<ControllerSettings, super::SettingsError> {
        self.update_controller(|settings| {
            settings.address = match (settings.address.is_ipv6(), remote) {
                (false, false) => Ipv4Addr::LOCALHOST.into(),
                (false, true) => Ipv4Addr::UNSPECIFIED.into(),
                (true, false) => std::net::Ipv6Addr::LOCALHOST.into(),
                (true, true) => std::net::Ipv6Addr::UNSPECIFIED.into(),
            };
        })
        .map_err(Into::into)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SettingsOwner {
    pub fn set_controller_port(
        &self,
        port: u16,
    ) -> Result<ControllerSettings, super::SettingsError> {
        self.update_controller(|settings| settings.port = port)
            .map_err(Into::into)
    }
}

impl SettingsOwner {
    fn update_controller(
        &self,
        edit: impl FnOnce(&mut ControllerSettings),
    ) -> Result<ControllerSettings, String> {
        self.file.edit(|stored| {
            edit(&mut stored.ui.web_controller);
            Ok(stored.ui.web_controller.clone())
        })
    }

    pub fn web_controller_token(&self, regenerate: bool) -> Result<String, String> {
        let store = self.secrets.current().map_err(|error| error.to_string())?;
        let key = secret_key();
        if !regenerate
            && let Some(token) = store.load_secret(&key).map_err(|error| error.to_string())?
            && !token.is_empty()
        {
            return Ok(token);
        }
        use std::fmt::Write;
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        let mut token = String::with_capacity(64);
        for byte in bytes {
            write!(&mut token, "{byte:02x}").expect("write token");
        }
        store
            .save_secret(&key, &token)
            .map_err(|error| error.to_string())?;
        if regenerate {
            self.file.web_controller_token_replaced()?;
        }
        Ok(token)
    }
}

/// How a browser session signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControllerSignIn {
    AccessToken,
    QuickConnect,
    /// The first browser of a headless Rufin that was given no token.
    FirstVisit,
}

/// A browser signed in to the controller, kept beside the token it signed in with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerSessionRecord {
    pub id: String,
    /// The hash of the secret the browser's cookie holds.
    pub secret: String,
    pub name: String,
    pub method: ControllerSignIn,
    pub address: IpAddr,
    /// Seconds since the Unix epoch.
    pub signed_in: u64,
    pub last_seen: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct StoredSessions {
    /// What the token they signed in with derives; another token's sessions are not kept.
    token: String,
    sessions: Vec<ControllerSessionRecord>,
    /// Whether a browser ever signed in, which ends a headless Rufin's first visit. Records
    /// from before it was kept count as claimed.
    #[serde(default = "claimed_before")]
    claimed: bool,
}

fn claimed_before() -> bool {
    true
}

impl SettingsOwner {
    /// The browser sessions that signed in with the token `token` names.
    /// And whether a browser ever signed in to this profile's controller.
    pub fn web_controller_sessions(
        &self,
        token: &str,
    ) -> Result<(Vec<ControllerSessionRecord>, bool), String> {
        let store = self.secrets.current().map_err(|error| error.to_string())?;
        let stored = store
            .load_secret(&sessions_key())
            .map_err(|error| error.to_string())?
            .and_then(|text| serde_json::from_str::<StoredSessions>(&text).ok())
            .unwrap_or_default();
        let sessions = if stored.token == token {
            stored.sessions
        } else {
            Vec::new()
        };
        Ok((sessions, stored.claimed))
    }

    pub fn save_web_controller_sessions(
        &self,
        token: &str,
        sessions: &[ControllerSessionRecord],
        claimed: bool,
    ) -> Result<(), String> {
        let store = self.secrets.current().map_err(|error| error.to_string())?;
        let text = serde_json::to_string(&StoredSessions {
            token: token.to_owned(),
            sessions: sessions.to_vec(),
            claimed,
        })
        .map_err(|error| error.to_string())?;
        store
            .save_secret(&sessions_key(), &text)
            .map_err(|error| error.to_string())
    }
}

pub(super) fn secret_key() -> SecretKey {
    SecretKey::namespaced("web-controller", "token", "Rufin Web Controller token")
}

pub(super) fn sessions_key() -> SecretKey {
    SecretKey::namespaced(
        "web-controller",
        "sessions",
        "Rufin Web Controller sessions",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_kept_before_the_first_visit_count_as_claimed() {
        let older: StoredSessions = serde_json::from_str(r#"{"token":"t","sessions":[]}"#).unwrap();
        assert!(
            older.claimed,
            "a profile from before keeps its controller closed"
        );
        assert!(
            !StoredSessions::default().claimed,
            "a profile with no record is fresh"
        );
    }
}
