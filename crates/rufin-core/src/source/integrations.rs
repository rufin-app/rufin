use super::*;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct FileIntegration {
    pub id: SourceId,
    pub name: String,
    pub kind: String,
    /// The plugin whose drive it is, for kind `plugin`.
    pub plugin: Option<String>,
    pub music_source: bool,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SourceOwner {
    /// Adds a plugin's drive or music service as a music source, or a drive with
    /// `integration` as a connection only, such as Connect's sync folder. An empty name is the
    /// plugin's own.
    pub async fn save_plugin_source(
        &self,
        plugin: String,
        name: String,
        integration: bool,
    ) -> sources::SourceResult<SourceId> {
        let name = match name.trim() {
            "" => (self.shared.plugins.source_rows().into_iter())
                .find(|row| row.id == plugin)
                .map_or_else(|| plugin.clone(), |row| row.title),
            name => name.to_owned(),
        };
        let input = SourceSetup::Plugin { plugin, name };
        let added = if integration {
            self.configure_file_integration(input).recv().await
        } else {
            (self.configure_source(input).recv().await)
                .map(|selected| selected.map(|selected| selected.source_id))
        };
        added
            .map_err(|error| SourceError::Other(error.to_string()))?
            .map_err(SourceError::Other)
    }

    pub async fn save_files(
        &self,
        source_id: Option<SourceId>,
        smb: bool,
        integration: bool,
        name: String,
        settings: sources::FileSourceSettings,
        credentials: sources::FileCredentialsEdit,
    ) -> sources::SourceResult<SourceId> {
        let result: Result<SourceId, String> = async {
            if let Some(source_id) = source_id {
                let input = SourceSettingsChange::Files {
                    source_id: source_id.clone(),
                    name,
                    settings,
                    credentials,
                };
                let result = if integration {
                    self.update_file_integration(input)
                } else {
                    self.update_source(input)
                };
                result.recv().await.map_err(string_error)??;
                Ok(source_id)
            } else {
                let credentials = sources::FileCredentials {
                    secret: credentials.secret.unwrap_or_default(),
                    headers: credentials.headers.unwrap_or_default(),
                };
                let input = if smb {
                    SourceSetup::Smb {
                        name,
                        settings,
                        credentials,
                    }
                } else {
                    SourceSetup::WebDav {
                        name,
                        settings,
                        credentials,
                    }
                };
                if integration {
                    self.configure_file_integration(input)
                        .recv()
                        .await
                        .map_err(string_error)?
                } else {
                    self.configure_source(input)
                        .recv()
                        .await
                        .map_err(string_error)?
                        .map(|selected| selected.source_id)
                }
            }
        }
        .await;
        result.map_err(SourceError::Other)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl SourceOwner {
    /// Removes a connection that is not a music source, here and on the paired devices. The
    /// files on it stay; a sync folder on it turns off. A music source is forgotten instead.
    pub async fn remove_file_integration(&self, source_id: SourceId) -> sources::SourceResult<()> {
        let mut removed = None;
        self.shared
            .settings
            .update(|stored| {
                let integrations = &mut stored.sources.integrations;
                if let Some(index) = integrations
                    .iter()
                    .position(|item| item.configuration.source_id == source_id)
                {
                    removed = Some(integrations.remove(index));
                }
                Ok(())
            })
            .map_err(SourceError::Other)?;
        let removed = removed.ok_or_else(|| {
            SourceError::Other(localization::tr("The connection no longer exists"))
        })?;
        self.remove_source_resources(&source_id, removed.credential)
            .await;
        if let Some(connect) = self.connect() {
            connect.connection_gone(&source_id);
        }
        Ok(())
    }

    pub fn file_integrations(&self) -> Vec<FileIntegration> {
        let stored = self.shared.settings.load();
        stored
            .sources
            .configured
            .iter()
            .map(|s| (s, true))
            .chain(stored.sources.integrations.iter().map(|s| (s, false)))
            .filter(|(s, _)| {
                s.configuration
                    .is(|kind| kind.file_library() && kind != library::SourceKind::Local)
            })
            .map(|(s, music_source)| FileIntegration {
                id: s.configuration.source_id.clone(),
                name: s.configuration.name.clone(),
                kind: s.configuration.kind.clone(),
                plugin: s.configuration.drive_plugin(),
                music_source,
            })
            .collect()
    }
}

impl SourceOwner {
    /// Authorize a reusable connection without selecting or scanning a music source.
    pub fn configure_file_integration(
        &self,
        input: SourceSetup,
    ) -> Receiver<Result<SourceId, String>> {
        let (sender, receiver) = async_channel::bounded(1);
        let owner = self.clone();
        self.shared.runtime.spawn(async move {
            let result = async {
                if !matches!(
                    input,
                    SourceSetup::WebDav { .. }
                        | SourceSetup::Smb { .. }
                        | SourceSetup::Plugin { .. }
                ) {
                    return Err("Choose WebDAV, SMB / Samba or a plugin's drive".into());
                }
                let drives = Some(owner.drives());
                let connected = Source::connect(fresh_source_id()?, input, "", drives)
                    .await
                    .map_err(string_error)?;
                let (configuration, _, credential) = connected.into_parts();
                let id = configuration.source_id.clone();
                owner
                    .persist_file_integration(configuration, credential)
                    .await?;
                Ok(id)
            }
            .await;
            let _ = sender.send(result).await;
        });
        receiver
    }

    pub fn update_file_integration(
        &self,
        input: SourceSettingsChange,
    ) -> Receiver<Result<(), String>> {
        let id = input.source_id().clone();
        if self
            .shared
            .settings
            .load()
            .sources
            .configured
            .iter()
            .any(|s| s.configuration.source_id == id)
        {
            return self.update_source(input);
        }
        let (sender, receiver) = async_channel::bounded(1);
        let owner = self.clone();
        self.shared.runtime.spawn(async move {
            let result = async {
                let stored = owner.shared.settings.load();
                let saved = stored
                    .sources
                    .integrations
                    .iter()
                    .find(|s| s.configuration.source_id == id)
                    .ok_or("The connection no longer exists")?;
                let credential = saved.credential.as_ref().and_then(|r| {
                    load_provider_secret(owner.shared.secrets.as_ref(), r)
                        .ok()
                        .flatten()
                });
                match Source::edit(saved.configuration.clone(), credential, input, None)
                    .await
                    .map_err(string_error)?
                {
                    sources::SourceEditResult::Unchanged => Ok(()),
                    sources::SourceEditResult::ConfigurationOnly(configuration) => {
                        owner.shared.settings.update(|stored| {
                            if let Some(saved) = stored
                                .sources
                                .integrations
                                .iter_mut()
                                .find(|s| s.configuration.source_id == id)
                            {
                                saved.configuration = configuration;
                            }
                            Ok(())
                        })
                    }
                    sources::SourceEditResult::Connected(connected) => {
                        let (configuration, _, credential) = connected.into_parts();
                        owner
                            .persist_file_integration(configuration, credential)
                            .await
                    }
                }
            }
            .await;
            let _ = sender.send(result).await;
        });
        receiver
    }

    async fn persist_file_integration(
        &self,
        configuration: SourceConfiguration,
        credential: Option<String>,
    ) -> Result<(), String> {
        let settings = self.shared.settings.clone();
        let secrets = self.shared.secrets.clone();
        tokio::task::spawn_blocking(move || {
            let credential = credential
                .as_deref()
                .map(|value| seal_credential(secrets.as_ref(), value))
                .transpose()?;
            settings.update(|stored| {
                let next = ConfiguredSource {
                    configuration,
                    credential,
                    music_folder_id: None,
                    local_access: Vec::new(),
                };
                if let Some(saved) = stored
                    .sources
                    .integrations
                    .iter_mut()
                    .find(|s| s.configuration.source_id == next.configuration.source_id)
                {
                    *saved = next;
                } else {
                    stored.sources.integrations.push(next);
                }
                Ok(())
            })
        })
        .await
        .map_err(string_error)?
    }
}
