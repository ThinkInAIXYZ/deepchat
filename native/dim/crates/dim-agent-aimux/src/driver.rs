use crate::{identity::ModelIdentity, request, stream};
use aimux_core::decide::{DecideOptions, decide as run_decide};
use aimux_provider::{
    AbortSignal, AiMuxError, Provider,
    decision_model::{DecisionAnswer, DecisionInput, DecisionModel, DecisionQuestion},
    language_model::LanguageModel,
};
use aimux_provider_utils::{
    Fetch, FetchError, FetchFunction, FetchRequest, FetchResponse, HeaderMapOpt, ProxyConfig,
    ReqwestFetch, Resolvable,
};
use aimux_providers::{
    anthropic::{AnthropicProviderSettings, create_anthropic},
    bedrock::{AmazonBedrockProviderSettings, create_amazon_bedrock},
    google::{GoogleProviderSettings, create_google},
    jev::{JevConfig, JevProvider},
    open_responses::{OpenResponsesProviderSettings, create_open_responses},
    openai::{OpenAIProviderSettings, create_openai},
    openai_compatible::{OpenAICompatibleProviderSettings, create_openai_compatible},
    xai::{XAIProviderSettings, create_xai},
};
use dim_agent_capabilities::host::*;
use dim_agent_types::{ModelRequest, deepseek_responses_base_url};
use futures_util::{Stream, StreamExt};
use std::{
    collections::{BTreeMap, HashMap},
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod budget;
use budget::{MAX_REQUEST_BODY_BYTES, RequestBudget};

const OPENAI_CODEX_PRESET: &str = "openai-codex";
pub(crate) const OPENAI_CHATGPT_PRESET: &str = "openai-chatgpt";
const COMPATIBLE_PACKAGES: [&str; 2] = ["deepseek", "xai"];
const MAX_REDIRECTS: usize = 10;

pub(crate) fn compatible_preset(name: &str) -> bool {
    COMPATIBLE_PACKAGES.contains(&name) || aimux_providers::preset::lookup(name).is_some()
}
const REDIRECT_TARGET_HEADER: &str = "x-dim-redirect-target";

fn is_redirect(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

struct DimFetch {
    transport: ReqwestFetch,
    timeout: Option<Duration>,
    query: Vec<(String, String)>,
}

impl std::fmt::Debug for DimFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DimFetch")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl Fetch for DimFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        let mut request = with_connection_query(request, &self.query);
        request.timeout = request.timeout.or(self.timeout);
        follow_redirects(&self.transport, request).await
    }
}

fn with_connection_query(mut request: FetchRequest, query: &[(String, String)]) -> FetchRequest {
    if query.is_empty() {
        return request;
    }
    let mut pairs: Vec<(String, String)> = request
        .url
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    for (name, value) in query {
        if !pairs.iter().any(|(existing, _)| existing == name) {
            pairs.push((name.clone(), value.clone()));
        }
    }
    request.url.query_pairs_mut().clear().extend_pairs(pairs);
    request
}

fn split_query(base_url: &str) -> (String, Vec<(String, String)>) {
    let Some((base, query)) = base_url.split_once('?') else {
        return (base_url.to_owned(), Vec::new());
    };
    let query = query.split('#').next().unwrap_or_default();
    let pairs = url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    (base.to_owned(), pairs)
}

async fn follow_redirects(
    transport: &ReqwestFetch,
    mut request: FetchRequest,
) -> Result<FetchResponse, FetchError> {
    let mut followed = 0;
    loop {
        let response = transport.fetch(request.clone()).await?;
        if !is_redirect(response.status) {
            return Ok(response);
        }
        let Some(location) = response.headers().get(http::header::LOCATION) else {
            return Ok(response);
        };
        let Ok(location) = location.to_str() else {
            return Ok(response);
        };
        let Ok(target) = request.url.join(location) else {
            return Ok(response);
        };
        let keeps_method = matches!(response.status.as_u16(), 307 | 308);
        let same_origin = target.origin() == request.url.origin();
        if keeps_method && same_origin && followed < MAX_REDIRECTS {
            followed += 1;
            request.url = target;
            continue;
        }
        return Ok(refuse(response, &target));
    }
}

fn refuse(mut response: FetchResponse, target: &url::Url) -> FetchResponse {
    let mut target = target.clone();
    target.set_query(None);
    target.set_fragment(None);
    let _ = target.set_username("");
    let _ = target.set_password(None);
    response.headers.remove(http::header::LOCATION);
    if let Ok(value) = http::HeaderValue::from_str(target.as_str()) {
        response.headers.insert(REDIRECT_TARGET_HEADER, value);
    }
    response
}

fn name_redirect_target(mut error: AiMuxError) -> AiMuxError {
    let AiMuxError::ApiCall(detail) = &mut error else {
        return error;
    };
    let Some(status) = detail.status_code else {
        return error;
    };
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return error;
    }
    let Some(target) = detail
        .response_headers
        .as_ref()
        .and_then(|headers| headers.get(REDIRECT_TARGET_HEADER))
        .cloned()
    else {
        return error;
    };
    let reason = if url::Url::parse(&detail.url)
        .ok()
        .zip(url::Url::parse(&target).ok())
        .is_some_and(|(base, target)| base.origin() != target.origin())
    {
        "the target is a different origin"
    } else if !matches!(status, 307 | 308) {
        "the request would be re-sent as a GET without its body; update the provider URL to the target"
    } else {
        "the redirect limit was reached"
    };
    detail.message = format!("redirect to {target} was not followed: {reason}");
    error
}

struct BodyLimitedFetch {
    inner: FetchFunction,
    max_request_body_bytes: usize,
    body_limit_hit: AtomicBool,
}

impl BodyLimitedFetch {
    fn new(
        inner: FetchFunction,
        network: &ModelNetwork,
        model_limit: Option<std::num::NonZeroU32>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            max_request_body_bytes: MAX_REQUEST_BODY_BYTES
                .min(
                    network
                        .max_request_body_bytes
                        .map_or(usize::MAX, |n| n.get()),
                )
                .min(model_limit.map_or(usize::MAX, |n| n.get() as usize)),
            body_limit_hit: AtomicBool::new(false),
        })
    }
}

#[async_trait::async_trait]
impl Fetch for BodyLimitedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        let body_bytes = request.body.len();
        if body_bytes > self.max_request_body_bytes {
            self.body_limit_hit.store(true, Ordering::Relaxed);
            return Err(FetchError::Other(
                format!(
                    "HTTP request body is {body_bytes} bytes; the limit is {} bytes. Shorten the prompt or use a smaller image",
                    self.max_request_body_bytes
                )
                .into(),
            ));
        }
        self.inner.fetch(request).await
    }
}

fn fetch(
    shared: &ReqwestFetch,
    network: &ModelNetwork,
    query: Vec<(String, String)>,
) -> FetchFunction {
    let transport = match &network.proxy {
        Some(proxy) => ReqwestFetch::new(ProxyConfig {
            all_url: Some(proxy.clone()),
            ..ProxyConfig::default()
        }),
        None => shared.clone(),
    };
    Arc::new(DimFetch {
        transport,
        timeout: network.timeout_ms.map(Duration::from_millis),
        query,
    })
}

fn anthropic_base_url(base_url: &str) -> String {
    let base_url = base_url.trim_end_matches('/');
    if base_url.ends_with("/v1") {
        base_url.to_owned()
    } else {
        format!("{base_url}/v1")
    }
}

struct ResponseReport {
    status: http::StatusCode,
    received: tokio::time::Instant,
}

struct ResponseWatch {
    inner: FetchFunction,
    omit_effort: bool,
    status: Mutex<Option<tokio::sync::oneshot::Sender<ResponseReport>>>,
}

#[async_trait::async_trait]
impl Fetch for ResponseWatch {
    async fn fetch(&self, mut request: FetchRequest) -> Result<FetchResponse, FetchError> {
        if self.omit_effort {
            let mut body: serde_json::Map<String, serde_json::Value> =
                serde_json::from_slice(&request.body)
                    .map_err(|error| FetchError::Other(error.to_string().into()))?;
            body.retain(|key, _| key != "reasoning_effort");
            request.body = serde_json::to_vec(&body)
                .map_err(|error| FetchError::Other(error.to_string().into()))?
                .into();
        }
        let response = self.inner.fetch(request).await?;
        let received = tokio::time::Instant::now();
        if let Some(status) = self.status.lock().unwrap().take() {
            let _ = status.send(ResponseReport {
                status: response.status(),
                received,
            });
        }
        if response.status().is_success() {
            return Ok(response);
        }
        let FetchResponse {
            status,
            headers,
            url,
            body,
        } = response;
        let deadline = Box::pin(tokio::time::sleep(stream::STREAM_IDLE_TIMEOUT));
        Ok(FetchResponse {
            status,
            headers,
            url,
            body: body.take_until(deadline).boxed(),
        })
    }
}

pub struct MediaTransport {
    transport: ReqwestFetch,
}
impl MediaTransport {
    pub fn new() -> Self {
        Self {
            transport: ReqwestFetch::default(),
        }
    }
    pub fn resolve(&self, network: &ModelNetwork, base_url: &str) -> (String, FetchFunction) {
        let (base, query) = split_query(base_url);
        (
            base,
            BodyLimitedFetch::new(fetch(&self.transport, network, query), network, None),
        )
    }
    pub fn client(
        network: Option<&ModelNetwork>,
        credentialed: bool,
    ) -> Result<reqwest::Client, String> {
        let mut builder = reqwest::Client::builder();
        if let Some(proxy) = network.and_then(|network| network.proxy.as_ref()) {
            builder = builder.proxy(
                reqwest::Proxy::all(proxy)
                    .map_err(|_| "the connection's proxy URL cannot be used".to_owned())?,
            );
        }
        if credentialed {
            builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
                let original = attempt.previous().first().map(url::Url::origin);
                let same_origin = original == Some(attempt.url().origin());
                if matches!(attempt.status().as_u16(), 307 | 308)
                    && same_origin
                    && attempt.previous().len() < MAX_REDIRECTS
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }));
        }
        builder
            .build()
            .map_err(|_| "the media download client cannot be built".to_owned())
    }
}
impl Default for MediaTransport {
    fn default() -> Self {
        Self::new()
    }
}

fn no_credential(header: &str) -> HeaderMapOpt {
    HashMap::from([(header.to_string(), None)])
}

fn provider_headers(identity: &ModelIdentity, credential: Option<&str>) -> HeaderMapOpt {
    let mut headers = identity.headers();
    if let Some(credential) = credential {
        headers.extend(no_credential(credential));
    }
    headers
}

struct BuildRoute<'a> {
    base_url: &'a str,
    protocol: &'a ModelProtocol,
    preset: Option<&'a str>,
    official_deepseek: Option<&'a str>,
}

fn build_model(
    connection: &ModelConnection,
    route: BuildRoute<'_>,
    model_id: &str,
    identity: &ModelIdentity,
    fetch: FetchFunction,
) -> Result<Arc<dyn LanguageModel>, AiMuxError> {
    let BuildRoute {
        base_url,
        protocol,
        preset,
        official_deepseek,
    } = route;
    if matches!(connection, ModelConnection::Local) {
        return Err(AiMuxError::invalid_argument(
            "Aimux requires a resolved model connection",
        ));
    }
    let impersonated = preset == Some(OPENAI_CODEX_PRESET);
    let identity_headers = |credential: Option<&str>| {
        if impersonated {
            credential.map_or_else(HeaderMapOpt::new, no_credential)
        } else {
            provider_headers(identity, credential)
        }
    };
    let base_url = base_url.to_owned();
    match protocol {
        ModelProtocol::OpenaiChat => {
            let provider = create_openai(OpenAIProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("authorization"))),
                fetch: Some(fetch),
                ..OpenAIProviderSettings::default()
            })?;
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::OpenaiCompatible => {
            if let Some(preset) = preset
                && aimux_providers::preset::lookup(preset).is_some()
            {
                let provider = aimux_providers::preset::create(
                    preset,
                    aimux_providers::PresetSettings {
                        api_key: Some(Resolvable::Value(String::new())),
                        base_url: Some(base_url),
                        headers: Some(identity_headers(Some("authorization"))),
                        fetch: Some(fetch),
                        ..aimux_providers::PresetSettings::default()
                    },
                )?;
                return Ok(Arc::new(provider.chat(model_id)));
            }
            let provider = create_openai_compatible(OpenAICompatibleProviderSettings {
                name: preset.unwrap_or("openai").to_owned(),
                base_url,
                api_key: None,
                headers: Some(identity_headers(None)),
                include_usage: Some(true),
                fetch: Some(fetch),
                ..OpenAICompatibleProviderSettings::default()
            })?;
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::OpenaiResponses => {
            if let Some(base) = official_deepseek {
                let mut settings = OpenResponsesProviderSettings::new("deepseek", base);
                settings.api_key = Some(Resolvable::Value(String::new()));
                settings.headers = Some(Resolvable::Value(identity_headers(Some("authorization"))));
                settings.fetch = Some(fetch);
                let provider = create_open_responses(settings)?;
                return Ok(Arc::new(provider.responses(model_id)));
            }
            let provider = create_openai(OpenAIProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("authorization"))),
                fetch: Some(fetch),
                ..OpenAIProviderSettings::default()
            })?;
            Ok(Arc::new(provider.responses(model_id)))
        }
        ModelProtocol::Xai => {
            let provider = create_openai_compatible(OpenAICompatibleProviderSettings {
                name: "xai".into(),
                base_url,
                api_key: None,
                headers: Some(identity_headers(None)),
                include_usage: Some(true),
                fetch: Some(fetch),
                ..OpenAICompatibleProviderSettings::default()
            })?;
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::XaiResponses => {
            let provider = create_xai(XAIProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("authorization"))),
                fetch: Some(fetch),
            })?;
            Ok(Arc::new(provider.responses(model_id)))
        }
        ModelProtocol::Anthropic => {
            let provider = create_anthropic(AnthropicProviderSettings {
                base_url: Some(anthropic_base_url(&base_url)),
                api_key: Some(String::new()),
                auth_token: None,
                headers: Some(identity_headers(Some("x-api-key"))),
                fetch: Some(fetch),
                ..AnthropicProviderSettings::default()
            })?;
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::Gemini => {
            let provider = create_google(GoogleProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("x-goog-api-key"))),
                fetch: Some(fetch),
                ..GoogleProviderSettings::default()
            })?;
            if preset == Some("google-ai-ultra") {
                return Ok(Arc::new(
                    provider.per_user_quota(model_id, &identity.user_agent()),
                ));
            }
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::Bedrock => {
            let ModelConnection::Bedrock(connection) = connection else {
                return Err(AiMuxError::invalid_argument(
                    "Bedrock requires a native Bedrock connection",
                ));
            };
            let (key, credentials) = match &connection.auth {
                BedrockAuth::Bearer(token) => (
                    Some(Resolvable::Value(token.clone())),
                    (None, None, None, None),
                ),
                BedrockAuth::SigV4 {
                    credentials,
                    region,
                } => (
                    Some(Resolvable::Value(String::new())),
                    (
                        Some(credentials.access_key_id.clone()),
                        Some(credentials.secret_access_key.clone()),
                        credentials.session_token.clone(),
                        Some(region.clone()),
                    ),
                ),
            };
            let provider = create_amazon_bedrock(AmazonBedrockProviderSettings {
                region: credentials.3,
                api_key: key,
                access_key_id: credentials.0,
                secret_access_key: credentials.1,
                session_token: credentials.2,
                base_url: Some(base_url.clone()),
                headers: Some(identity_headers(None)),
                fetch: Some(fetch),
                transform_request_body: request::tool_result_status_rewrite(protocol, model_id),
                ..AmazonBedrockProviderSettings::default()
            })?;
            Ok(Arc::new(provider.chat(model_id)))
        }
        ModelProtocol::Jev => Err(AiMuxError::UnsupportedFunctionality(
            "Jev only supports decision models".into(),
        )),
    }
}

fn build_decision_model(
    connection: &ModelConnection,
    route: BuildRoute<'_>,
    model_id: &str,
    identity: &ModelIdentity,
    fetch: FetchFunction,
) -> Result<(Arc<dyn DecisionModel>, Option<&'static str>), AiMuxError> {
    let BuildRoute {
        base_url,
        protocol,
        preset,
        ..
    } = route;
    if matches!(
        connection,
        ModelConnection::Local | ModelConnection::Bedrock(_)
    ) {
        return Err(AiMuxError::UnsupportedFunctionality(
            "Decision models require an HTTP provider connection".into(),
        ));
    }
    let impersonated = preset == Some(OPENAI_CODEX_PRESET);
    let identity_headers = |credential: Option<&str>| {
        if impersonated {
            credential.map_or_else(HeaderMapOpt::new, no_credential)
        } else {
            provider_headers(identity, credential)
        }
    };
    let base_url = base_url.to_owned();
    let missing = || {
        AiMuxError::UnsupportedFunctionality(format!(
            "Model '{model_id}' does not support decision calls"
        ))
    };
    match protocol {
        ModelProtocol::Jev => {
            let mut config = JevConfig::new(String::new()).with_endpoint(base_url);
            config.headers = identity_headers(None)
                .into_iter()
                .filter_map(|(key, value)| value.map(|value| (key, value)))
                .collect();
            let provider = JevProvider::new(config);
            let model = provider.decision_model(model_id).ok_or_else(missing)??;
            Ok((model, None))
        }
        ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => {
            let provider = create_openai(OpenAIProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("authorization"))),
                fetch: Some(fetch),
                ..OpenAIProviderSettings::default()
            })?;
            let model = provider.decision_model(model_id).ok_or_else(missing)??;
            Ok((model, Some("openai")))
        }
        ModelProtocol::OpenaiCompatible => {
            let Some(preset_name) = preset else {
                return Err(missing());
            };
            if !protocol.supports_decision_model(preset) {
                return Err(missing());
            }
            let provider = aimux_providers::preset::create(
                preset_name,
                aimux_providers::PresetSettings {
                    api_key: Some(Resolvable::Value(String::new())),
                    base_url: Some(base_url),
                    headers: Some(identity_headers(Some("authorization"))),
                    fetch: Some(fetch),
                    ..aimux_providers::PresetSettings::default()
                },
            )?;
            let model = provider.decision_model(model_id).ok_or_else(missing)??;
            let image_provider = match preset_name {
                "ollama" => Some("ollama"),
                "llamacpp" => Some("llamacpp"),
                "localai" => Some("localai"),
                "vllm" => Some("vllm"),
                "sglang" => Some("sglang"),
                "cloudflare" => Some("cloudflare"),
                "cloudflare_workers_ai" => Some("cloudflare_workers_ai"),
                _ => None,
            };
            Ok((model, image_provider))
        }
        ModelProtocol::Anthropic => {
            let provider = create_anthropic(AnthropicProviderSettings {
                base_url: Some(anthropic_base_url(&base_url)),
                api_key: Some(String::new()),
                auth_token: None,
                headers: Some(identity_headers(Some("x-api-key"))),
                fetch: Some(fetch),
                ..AnthropicProviderSettings::default()
            })?;
            let model = provider.decision_model(model_id).ok_or_else(missing)??;
            Ok((model, None))
        }
        ModelProtocol::Gemini => {
            let provider = create_google(GoogleProviderSettings {
                base_url: Some(base_url),
                api_key: Some(String::new()),
                headers: Some(identity_headers(Some("x-goog-api-key"))),
                fetch: Some(fetch),
                ..GoogleProviderSettings::default()
            })?;
            Ok((Arc::new(provider.evaluation(model_id)), None))
        }
        ModelProtocol::Xai | ModelProtocol::XaiResponses | ModelProtocol::Bedrock => Err(missing()),
    }
}

fn headers_arrived_reason(protocol: ModelProtocol) -> String {
    let ended = match protocol {
        ModelProtocol::OpenaiResponses => "the stream did not start",
        _ => "no stream event followed",
    };
    format!(
        "the response headers arrived, but {ended} within {} seconds",
        stream::STREAM_IDLE_TIMEOUT.as_secs()
    )
}

pub(crate) struct AimuxDriver {
    files: Option<Arc<dim_agent_capabilities::host::SessionFiles>>,
    identity: ModelIdentity,
    recording: Option<crate::recording::ModelRequestRecording>,
    transport: ReqwestFetch,
    fetch: FetchFunction,
    generation: CancellationToken,
    tasks: TaskTracker,
    streams: Mutex<Vec<Weak<Mutex<Option<ModelStream>>>>>,
    requests: RequestBudget,
}
impl AimuxDriver {
    pub fn with_recording(
        generation: CancellationToken,
        files: Option<Arc<dim_agent_capabilities::host::SessionFiles>>,
        identity: ModelIdentity,
        recording: Option<crate::recording::ModelRequestRecording>,
    ) -> Result<Arc<Self>, HostError> {
        let transport = ReqwestFetch::default();
        Ok(Arc::new(Self {
            files,
            identity,
            recording,
            fetch: fetch(&transport, &ModelNetwork::default(), Vec::new()),
            transport,
            generation,
            tasks: TaskTracker::new(),
            streams: Mutex::new(Vec::new()),
            requests: RequestBudget::production(),
        }))
    }
    pub async fn close(&self) {
        {
            self.generation.cancel();
        }
        for stream in self
            .streams
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|stream| stream.upgrade())
        {
            stream.lock().unwrap().take();
        }
        self.tasks.close();
        self.tasks.wait().await;
    }
}
impl ModelDriver for AimuxDriver {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            let lease = {
                if self.generation.is_cancelled() {
                    return Err(HostError::classified(
                        HostErrorKind::OwnerClosed,
                        "Aimux owner is closed",
                    ));
                }
                self.tasks.token()
            };
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Model invocation cancelled".into()));
            }
            let (protocol, preset, connection_headers, network) = match &connection {
                ModelConnection::Http(connection)
                    if connection.protocol != ModelProtocol::Bedrock =>
                {
                    (
                        connection.protocol,
                        connection.preset.as_deref(),
                        &connection.headers,
                        &connection.network,
                    )
                }
                ModelConnection::Bedrock(connection) => (
                    ModelProtocol::Bedrock,
                    None,
                    &connection.headers,
                    &connection.network,
                ),
                ModelConnection::Http(_) => {
                    return Err(HostError::classified(
                        HostErrorKind::InvalidRequest,
                        "Bedrock requires a native Bedrock connection",
                    ));
                }
                ModelConnection::Local => {
                    return Err(HostError::classified(
                        HostErrorKind::InvalidRequest,
                        "Aimux requires a resolved model connection",
                    ));
                }
            };
            let (base_url, query) = match &connection {
                ModelConnection::Http(connection) => split_query(&connection.base_url),
                ModelConnection::Bedrock(connection) => split_query(&connection.base_url),
                ModelConnection::Local => unreachable!("the connection was checked above"),
            };
            let official_deepseek = deepseek_responses_base_url(
                protocol,
                &base_url,
                &request.model_id,
                connection_headers
                    .keys()
                    .any(|name| name.eq_ignore_ascii_case("host")),
            );
            let model_limit = request
                .capability_snapshot
                .as_ref()
                .and_then(|s| s.capabilities.input_limits)
                .and_then(|limits| limits.max_request_bytes);
            let inner =
                if network.proxy.is_none() && network.timeout_ms.is_none() && query.is_empty() {
                    self.fetch.clone()
                } else {
                    fetch(&self.transport, network, query)
                };
            let transport = BodyLimitedFetch::new(inner, network, model_limit);
            let (report, mut response) = tokio::sync::oneshot::channel();
            if preset == Some(OPENAI_CODEX_PRESET) && protocol != ModelProtocol::OpenaiResponses {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    "openai-codex requires the OpenAI Responses protocol",
                ));
            }
            let _lease = self
                .requests
                .acquire(
                    &request,
                    &base_url,
                    "Model invocation cancelled",
                    &self.generation,
                    &cancel,
                )
                .await?;
            let request = tokio::select! {
                biased;
                _ = self.generation.cancelled() => return Err(HostError::classified(
                    HostErrorKind::OwnerClosed, "Aimux owner is closed",
                )),
                _ = cancel.cancelled() => return Err(HostError::Cancelled("Model invocation cancelled".into())),
                result = dim_agent_capabilities::file_storage::session_files::materialize(
                    &request, self.files.as_deref(), &cancel,
                ) => result?,
            };
            let request::PreparedRequest {
                mut options,
                tool_names,
                omit_effort,
            } = request::convert_on_route(
                &request,
                &protocol,
                preset,
                request::ResponseRoute {
                    official_deepseek: official_deepseek.is_some(),
                },
            )?;
            if protocol == ModelProtocol::Gemini
                && options
                    .provider_options
                    .as_ref()
                    .and_then(|providers| providers.get("google"))
                    .and_then(|google| google.get("thinkingConfig"))
                    .and_then(|thinking| thinking.get("thinkingLevel"))
                    .is_some_and(|level| level == "xhigh")
            {
                return Err(stream::error(
                    AiMuxError::invalid_argument(
                        "Invalid argument for parameter providerOptions: invalid google provider options",
                    ),
                    &cancel,
                ));
            }
            let mut pending = self.recording.as_ref().and_then(|instance| {
                instance.capture(|| {
                    request
                        .metadata
                        .as_ref()
                        .and_then(|metadata| {
                            metadata.extensions.get(crate::plugin::REQUEST_ID_EXTENSION)
                        })
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
                })
            });
            let model_id = request.model_id.clone();
            drop(request);
            if preset == Some(OPENAI_CODEX_PRESET) {
                options.max_output_tokens = None;
                options
                    .provider_options
                    .get_or_insert_default()
                    .entry("openai".into())
                    .or_default()
                    .insert("store".into(), serde_json::Value::Bool(false));
            }
            let mut headers = HashMap::new();
            let authorization = if protocol == ModelProtocol::Anthropic {
                "authorization"
            } else {
                "Authorization"
            };
            if let ModelConnection::Http(connection) = &connection {
                if let Some(bearer) = &connection.bearer {
                    headers.insert(authorization.into(), format!("Bearer {bearer}"));
                }
                if let Some(key) = &connection.api_key {
                    let (name, value) = match protocol {
                        ModelProtocol::Anthropic => ("x-api-key", key.clone()),
                        ModelProtocol::Gemini => ("x-goog-api-key", key.clone()),
                        _ => (authorization, format!("Bearer {key}")),
                    };
                    headers.insert(name.into(), value);
                }
            }
            for (name, value) in connection_headers {
                let name = if name.eq_ignore_ascii_case("authorization") {
                    authorization.into()
                } else if name.eq_ignore_ascii_case("content-type") {
                    "Content-Type".into()
                } else {
                    name.to_ascii_lowercase()
                };
                headers.insert(name, value.clone());
            }
            options.headers = Some(headers);
            let abort = AbortSignal::new();
            options.abort_signal = Some(abort.clone());
            let fetch: FetchFunction = Arc::new(ResponseWatch {
                inner: match &pending {
                    Some(capture) => capture.observe(transport.clone()),
                    None => transport.clone(),
                },
                omit_effort,
                status: Mutex::new(Some(report)),
            });
            let model = match build_model(
                &connection,
                BuildRoute {
                    base_url: &base_url,
                    protocol: &protocol,
                    preset,
                    official_deepseek: official_deepseek.as_deref(),
                },
                &model_id,
                &self.identity,
                fetch,
            ) {
                Ok(model) => model,
                Err(error) => {
                    return Err(stream::error(name_redirect_target(error), &cancel));
                }
            };
            if let Some(capture) = &mut pending {
                capture.input(&options, model.provider(), &model_id);
            }
            if omit_effort {
                options
                    .provider_options
                    .get_or_insert_default()
                    .entry("openai".into())
                    .or_default()
                    .insert("reasoningEffort".into(), "medium".into());
            }
            let result = {
                let mut awaiting_headers = true;
                let mut headers_arrived = false;
                let mut bounded = true;
                let mut deadline_at = tokio::time::Instant::now() + stream::STREAM_IDLE_TIMEOUT;
                let mut deadline = Box::pin(tokio::time::sleep_until(deadline_at));
                let exchange = model.do_stream(&options);
                tokio::pin!(exchange);
                loop {
                    tokio::select! {
                        biased;
                        _ = self.generation.cancelled() => {
                            abort.abort();
                            return Err(HostError::classified(HostErrorKind::OwnerClosed, "Aimux owner is closed"));
                        }
                        _ = cancel.cancelled() => {
                            abort.abort();
                            return Err(HostError::Cancelled("Model invocation cancelled".into()));
                        }
                        _ = &mut deadline, if bounded => {
                            if awaiting_headers
                                && let Ok(report) = response.try_recv()
                                && report.received <= deadline_at
                            {
                                awaiting_headers = false;
                                headers_arrived = true;
                                if report.status.is_success() {
                                    deadline_at = report.received + stream::STREAM_IDLE_TIMEOUT;
                                    deadline.as_mut().reset(deadline_at);
                                    continue;
                                }
                                bounded = false;
                                continue;
                            }
                            abort.abort();
                            let error = stream::idle_failure(if headers_arrived {
                                headers_arrived_reason(protocol)
                            } else {
                                format!(
                                    "no response headers arrived within {} seconds of sending the request",
                                    stream::STREAM_IDLE_TIMEOUT.as_secs()
                                )
                            });
                            if let Some(pending) = pending.as_mut() {
                                pending.failed(crate::recording::failure_kind(&error));
                            }
                            return Err(error);
                        }
                        report = &mut response, if awaiting_headers => {
                            awaiting_headers = false;
                            if let Ok(report) = report {
                                if report.received > deadline_at {
                                    abort.abort();
                                    let error = stream::idle_failure(format!(
                                        "no response headers arrived within {} seconds of sending the request",
                                        stream::STREAM_IDLE_TIMEOUT.as_secs()
                                    ));
                                    if let Some(pending) = pending.as_mut() {
                                        pending.failed(crate::recording::failure_kind(&error));
                                    }
                                    return Err(error);
                                }
                                headers_arrived = true;
                                if report.status.is_success() {
                                    deadline_at = report.received + stream::STREAM_IDLE_TIMEOUT;
                                    deadline.as_mut().reset(deadline_at);
                                } else {
                                    bounded = false;
                                }
                            }
                        }
                        result = &mut exchange => {
                            if awaiting_headers
                                && let Ok(report) = response.try_recv()
                                && report.received > deadline_at
                            {
                                abort.abort();
                                let error = stream::idle_failure(format!(
                                    "no response headers arrived within {} seconds of sending the request",
                                    stream::STREAM_IDLE_TIMEOUT.as_secs()
                                ));
                                if let Some(pending) = pending.as_mut() {
                                    pending.failed(crate::recording::failure_kind(&error));
                                }
                                return Err(error);
                            }
                            match result.map_err(|error| {
                                let error = name_redirect_target(error);
                                let mut error = stream::error(error, &cancel);
                                if transport.body_limit_hit.load(Ordering::Relaxed)
                                    && let HostError::Failed { kind, .. } = &mut error
                                {
                                    *kind = HostErrorKind::RequestTooLarge;
                                }
                                error
                            }) {
                                Ok(result) => break result,
                                Err(error) => {
                                    if let Some(pending) = pending.as_mut() {
                                        pending.failed(crate::recording::failure_kind(&error));
                                    }
                                    return Err(error);
                                }
                            }
                        }
                    }
                }
            };
            let stream = stream::convert_on_route(
                result,
                tool_names,
                protocol,
                stream::StreamStops {
                    cancel,
                    abort,
                    recording: pending,
                },
                self.generation.clone(),
                lease,
                if official_deepseek.is_some() {
                    stream::StreamRoute::DeepseekWebSearch
                } else if preset == Some("alibaba") {
                    stream::StreamRoute::Alibaba
                } else {
                    stream::StreamRoute::Standard
                },
            );
            let mut streams = self.streams.lock().unwrap();
            if self.generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Aimux owner is closed",
                ));
            }
            streams.retain(|stream| stream.strong_count() > 0);
            let stream = Arc::new(Mutex::new(Some(stream)));
            streams.push(Arc::downgrade(&stream));
            Ok(Box::pin(OwnedStream {
                stream,
                ended: false,
            }) as ModelStream)
        })
    }

    fn decide(
        &self,
        request: Arc<ModelDecisionRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelDecisionReply> {
        Box::pin(async move {
            let _lease = {
                if self.generation.is_cancelled() {
                    return Err(HostError::classified(
                        HostErrorKind::OwnerClosed,
                        "Aimux owner is closed",
                    ));
                }
                self.tasks.token()
            };
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Decision invocation cancelled".into()));
            }
            let ModelConnection::Http(http) = &connection else {
                return Err(HostError::classified(
                    HostErrorKind::Unsupported,
                    "Decision models require an HTTP provider connection",
                ));
            };
            let protocol = http.protocol;
            let preset = http.preset.as_deref();
            let (base_url, query) = split_query(&http.base_url);
            let inner = if http.network.proxy.is_none()
                && http.network.timeout_ms.is_none()
                && query.is_empty()
            {
                self.fetch.clone()
            } else {
                fetch(&self.transport, &http.network, query)
            };
            let transport = BodyLimitedFetch::new(inner, &http.network, None);
            let _lease = self
                .requests
                .acquire_decision(
                    &request,
                    &base_url,
                    "Decision invocation cancelled",
                    &self.generation,
                    &cancel,
                )
                .await?;
            let (model, image_provider) = build_decision_model(
                &connection,
                BuildRoute {
                    base_url: &base_url,
                    protocol: &protocol,
                    preset,
                    official_deepseek: None,
                },
                &request.model_id,
                &self.identity,
                transport,
            )
            .map_err(|error| stream::error(name_redirect_target(error), &cancel))?;
            let mut headers = HashMap::new();
            let authorization = if protocol == ModelProtocol::Anthropic {
                "authorization"
            } else {
                "Authorization"
            };
            if let Some(bearer) = &http.bearer {
                headers.insert(authorization.into(), format!("Bearer {bearer}"));
            }
            if let Some(key) = &http.api_key {
                let (name, value) = match protocol {
                    ModelProtocol::Anthropic => ("x-api-key", key.clone()),
                    ModelProtocol::Gemini => ("x-goog-api-key", key.clone()),
                    _ => (authorization, format!("Bearer {key}")),
                };
                headers.insert(name.into(), value);
            }
            for (name, value) in &http.headers {
                let name = if name.eq_ignore_ascii_case("authorization") {
                    authorization.into()
                } else if name.eq_ignore_ascii_case("content-type") {
                    "Content-Type".into()
                } else {
                    name.to_ascii_lowercase()
                };
                headers.insert(name, value.clone());
            }
            let questions = request
                .questions
                .iter()
                .map(|question| {
                    let criteria = question
                        .options
                        .iter()
                        .map(|option| {
                            (
                                option.id.clone(),
                                Some(DecisionInput::Text(option.description.clone())),
                            )
                        })
                        .collect();
                    (
                        question.id.clone(),
                        DecisionQuestion::Choice {
                            instructions: Some(DecisionInput::Text(question.instructions.clone())),
                            criteria,
                        },
                    )
                })
                .collect();
            let mut options = DecideOptions::new(request.state.clone(), questions);
            options.max_retries = Some(0);
            options.headers = Some(headers);
            let abort = AbortSignal::new();
            options.abort_signal = Some(abort.clone());
            if !request.images.is_empty() {
                let Some(provider_key) = image_provider else {
                    return Err(HostError::classified(
                        HostErrorKind::Unsupported,
                        "Decision model does not support image inputs",
                    ));
                };
                let mut encoded_images = Vec::with_capacity(request.images.len());
                for source in &request.images {
                    let Some(data) = &source.data else {
                        return Err(HostError::classified(
                            HostErrorKind::Unsupported,
                            "Decision model requires inline image bytes",
                        ));
                    };
                    encoded_images.push(serde_json::json!({
                        "data": data,
                        "mediaType": source.media_type,
                    }));
                }
                let mut entry = serde_json::Map::new();
                entry.insert("images".into(), serde_json::Value::Array(encoded_images));
                let mut provider_options = aimux_provider::shared::SharedProviderOptions::new();
                provider_options.insert(provider_key.to_owned(), entry);
                options.provider_options = Some(provider_options);
            }
            let outcome = tokio::select! {
                biased;
                _ = self.generation.cancelled() => {
                    abort.abort();
                    return Err(HostError::classified(HostErrorKind::OwnerClosed, "Aimux owner is closed"));
                }
                _ = cancel.cancelled() => {
                    abort.abort();
                    return Err(HostError::Cancelled("Decision invocation cancelled".into()));
                }
                result = run_decide(model.as_ref(), options) => result,
            };
            let result =
                outcome.map_err(|error| stream::error(name_redirect_target(error), &cancel))?;
            let mut answers = BTreeMap::new();
            for (id, answer) in result.answers {
                if let DecisionAnswer::Choice {
                    choice,
                    probabilities,
                } = answer
                {
                    if let Some(probs) = &probabilities {
                        let selected = probs[&choice];
                        if probs.values().any(|p| *p > selected + 1e-6) {
                            let error = AiMuxError::invalid_response_data(format!(
                                "Question \"{id}\" did not select a highest-probability option."
                            ));
                            let failure = aimux_provider_utils::invalid_response_api_call(
                                &error,
                                200,
                                &base_url,
                                serde_json::Value::Null,
                                serde_json::Value::Null,
                                result.response.headers.unwrap_or_default(),
                            );
                            return Err(stream::error(failure, &cancel));
                        }
                    }
                    answers.insert(
                        id,
                        DecisionChoiceAnswer {
                            choice,
                            probabilities: probabilities.map(|map| map.into_iter().collect()),
                        },
                    );
                }
            }
            let usage = (result.usage.input_tokens.is_some()
                || result.usage.output_tokens.is_some()
                || result.usage.total_tokens.is_some())
            .then(|| {
                let prompt = result.usage.input_tokens.unwrap_or(0) as f64;
                let completion = result.usage.output_tokens.unwrap_or(0) as f64;
                let total = result
                    .usage
                    .total_tokens
                    .map(|count| count as f64)
                    .unwrap_or(prompt + completion);
                dim_agent_types::Usage {
                    prompt_tokens: prompt,
                    completion_tokens: completion,
                    total_tokens: total,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    reasoning_tokens: None,
                    cost: None,
                    currency: None,
                }
            });
            Ok(ModelDecisionReply { answers, usage })
        })
    }
}

struct OwnedStream {
    stream: Arc<Mutex<Option<ModelStream>>>,
    ended: bool,
}
impl Stream for OwnedStream {
    type Item = Result<ModelChunk, HostError>;
    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }
        let mut stream = this.stream.lock().unwrap();
        let result = match stream.as_mut() {
            Some(stream) => stream.as_mut().poll_next(context),
            None => {
                this.ended = true;
                return Poll::Ready(Some(Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Aimux owner is closed",
                ))));
            }
        };
        if matches!(result, Poll::Ready(None)) {
            stream.take();
            this.ended = true;
        }
        result
    }
}

#[cfg(test)]
mod tests;
