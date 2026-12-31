use aimux_provider::AiMuxError;
use aimux_provider::image_model::ImageModel;
use aimux_provider::provider::Provider;
use aimux_provider::speech_model::SpeechModel;
use aimux_provider::transcription_model::TranscriptionModel;
use aimux_provider::video_model::VideoModel;
use aimux_provider_utils::{FetchFunction, Resolvable};
use aimux_providers::PresetSettings;
use dim_agent_aimux::MediaTransport;
use dim_agent_capabilities::host::{ModalityConnection, ModelConnection, ModelNetwork};
use dim_modality::AdapterError;
use std::collections::HashMap;
use std::sync::Arc;

use crate::vendor::{Base, Binding, Operation, Package};

pub enum Transport {
    Shared(MediaTransport),
    Fixed(FetchFunction),
}

impl Transport {
    fn resolve(&self, network: &ModelNetwork, base_url: &str) -> (String, FetchFunction) {
        match self {
            Self::Shared(transport) => transport.resolve(network, base_url),
            Self::Fixed(fetch) => (base_url.to_owned(), fetch.clone()),
        }
    }
    pub fn client(
        &self,
        network: &ModelNetwork,
        credentialed: bool,
    ) -> Result<reqwest::Client, AdapterError> {
        match self {
            Self::Shared(_) => MediaTransport::client(Some(network), credentialed)
                .map_err(AdapterError::provider_error),
            Self::Fixed(_) => {
                MediaTransport::client(None, credentialed).map_err(AdapterError::provider_error)
            }
        }
    }
}

fn take_case_insensitive(headers: &mut HashMap<String, String>, name: &str) -> Option<String> {
    let key = headers
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))?
        .clone();
    headers.remove(&key)
}

fn binding_base(binding: &Binding, operation: Operation, url: &str) -> String {
    let url = url.trim_end_matches('/');
    match (binding.base, operation) {
        (Base::FalImage, Operation::Image) => {
            if let Some(rest) = url.strip_prefix("https://queue.fal.run") {
                format!("https://fal.run{rest}")
            } else {
                url.to_owned()
            }
        }
        (Base::Strip(suffix), _) => url
            .strip_suffix(suffix)
            .map(str::to_owned)
            .unwrap_or_else(|| url.to_owned()),
        (Base::Append(suffix), _) => {
            if url.ends_with(suffix) {
                url.to_owned()
            } else {
                format!("{url}{suffix}")
            }
        }
        (_, _) => url.to_owned(),
    }
}

pub fn provider(
    connection: &ModalityConnection,
    binding: &Binding,
    operation: Operation,
    transport: &Transport,
    provider_id: &str,
) -> Result<Arc<dyn Provider>, AdapterError> {
    match &connection.resolved.connection {
        ModelConnection::Http(http) => {
            let (base_url, fetch) = transport.resolve(
                &http.network,
                &binding_base(binding, operation, &http.base_url),
            );
            let base_url = (!base_url.is_empty()).then_some(base_url);
            let mut credential = http
                .bearer
                .clone()
                .or_else(|| http.api_key.clone())
                .unwrap_or_default();
            let mut headers = http.headers.clone();
            if credential.is_empty()
                && let Some(header) = binding.credential_header
                && let Some(value) = take_case_insensitive(&mut headers, header)
            {
                credential = value;
            }
            let unavailable = |error: AiMuxError| {
                AdapterError::unavailable(format!(
                    "The {provider_id} provider is unavailable: {error}"
                ))
            };
            match binding.package {
                Package::Preset(name) => {
                    let settings = PresetSettings {
                        api_key: Some(Resolvable::Value(credential)),
                        base_url,
                        headers: Some(
                            headers
                                .iter()
                                .map(|(name, value)| (name.clone(), Some(value.clone())))
                                .collect(),
                        ),
                        fetch: Some(fetch),
                        ..Default::default()
                    };
                    aimux_providers::create_provider(name, settings).map_err(unavailable)
                }
                Package::Codex => {
                    let account_id = take_case_insensitive(&mut headers, "chatgpt-account-id");
                    let originator = take_case_insensitive(&mut headers, "originator");
                    let headers = (!headers.is_empty()).then(|| {
                        headers
                            .into_iter()
                            .map(|(name, value)| (name, Some(value)))
                            .collect()
                    });
                    let settings = aimux_providers::codex::CodexProviderSettings {
                        mode: aimux_providers::codex::CodexMode::ChatGptAccount {
                            token: Resolvable::Value(credential),
                            account_id,
                        },
                        base_url,
                        headers,
                        originator,
                        fetch: Some(fetch),
                        ..Default::default()
                    };
                    aimux_providers::codex::create_codex(settings)
                        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
                        .map_err(unavailable)
                }
                Package::OpenaiCompatible => {
                    let settings =
                        aimux_providers::openai_compatible::OpenAICompatibleProviderSettings {
                            name: binding.options.to_owned(),
                            base_url: base_url.unwrap_or_default(),
                            api_key: (!credential.is_empty()).then_some(credential),
                            headers: Some(
                                headers
                                    .iter()
                                    .map(|(name, value)| (name.clone(), Some(value.clone())))
                                    .collect(),
                            ),
                            fetch: Some(fetch),
                            ..Default::default()
                        };
                    aimux_providers::openai_compatible::create_openai_compatible(settings)
                        .map(|provider| Arc::new(provider) as Arc<dyn Provider>)
                        .map_err(unavailable)
                }
            }
        }
        ModelConnection::Bedrock(_) => Err(AdapterError::unavailable(
            "No bundled catalog model declares media on an Amazon Bedrock connection",
        )),
        ModelConnection::Local => Err(AdapterError::unavailable(
            "The model's connection is local and serves no media call",
        )),
    }
}

pub fn serves_edit(binding: &Binding, model: &str) -> bool {
    if !binding.image_edit {
        return false;
    }
    match binding.package {
        Package::Preset(name) => {
            let Ok(provider) = aimux_providers::create_provider(name, PresetSettings::default())
            else {
                return true;
            };
            match provider.image_model(model) {
                Ok(image) => image.supports_file_inputs() != Some(false),
                Err(_) => true,
            }
        }
        Package::Codex => {
            let settings = aimux_providers::codex::CodexProviderSettings {
                mode: aimux_providers::codex::CodexMode::ChatGptAccount {
                    token: Resolvable::Value(String::new()),
                    account_id: None,
                },
                ..Default::default()
            };
            let Ok(provider) = aimux_providers::codex::create_codex(settings) else {
                return true;
            };
            match Provider::image_model(&provider, model) {
                Ok(image) => image.supports_file_inputs() != Some(false),
                Err(_) => false,
            }
        }
        Package::OpenaiCompatible => {
            let settings = aimux_providers::openai_compatible::OpenAICompatibleProviderSettings {
                base_url: "http://127.0.0.1".to_owned(),
                ..Default::default()
            };
            let Ok(provider) =
                aimux_providers::openai_compatible::create_openai_compatible(settings)
            else {
                return true;
            };
            match Provider::image_model(&provider, model) {
                Ok(image) => image.supports_file_inputs() != Some(false),
                Err(_) => true,
            }
        }
    }
}

pub fn image_model(
    provider: &Arc<dyn Provider>,
    model: &str,
) -> Result<Arc<dyn ImageModel>, AdapterError> {
    match provider.image_model(model) {
        Ok(model) => Ok(model),
        Err(AiMuxError::NoSuchModel { .. }) => Err(AdapterError::unavailable(format!(
            "The provider serves no image model `{model}`"
        ))),
        Err(error) => Err(AdapterError::unavailable(format!(
            "The provider refused `{model}`: {error}"
        ))),
    }
}

pub fn video_model(
    provider: &Arc<dyn Provider>,
    model: &str,
) -> Result<Arc<dyn VideoModel>, AdapterError> {
    optional(provider.video_model(model), "video", model)
}

pub fn speech_model(
    provider: &Arc<dyn Provider>,
    model: &str,
) -> Result<Arc<dyn SpeechModel>, AdapterError> {
    optional(provider.speech_model(model), "speech", model)
}

pub fn transcription_model(
    provider: &Arc<dyn Provider>,
    model: &str,
) -> Result<Arc<dyn TranscriptionModel>, AdapterError> {
    optional(provider.transcription_model(model), "transcription", model)
}

fn optional<T: ?Sized>(
    model: Option<Result<Arc<T>, AiMuxError>>,
    kind: &str,
    id: &str,
) -> Result<Arc<T>, AdapterError> {
    let refusal =
        || AdapterError::unavailable(format!("The provider serves no {kind} model `{id}`"));
    match model {
        Some(Ok(model)) => Ok(model),
        Some(Err(error)) => Err(AdapterError::unavailable(format!(
            "The provider refused the {kind} model `{id}`: {error}"
        ))),
        None => Err(refusal()),
    }
}
