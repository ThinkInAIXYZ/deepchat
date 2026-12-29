use aimux_provider_utils::HeaderMapOpt;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

const X_TITLE: &str = "DimCode";
const REFERER: &str = "https://dimagent.com/";
pub const ENVIRONMENT_VARIABLE: &str = "DIM_USER_AGENT";
const MAX_USER_AGENT_BYTES: usize = 512;

fn default_user_agent() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!("dim/{version} DimAgent/{version}")
}

fn checked_user_agent(value: &str) -> Option<String> {
    ((1..=MAX_USER_AGENT_BYTES).contains(&value.len())
        && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte)))
    .then(|| value.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUserAgent;

impl std::fmt::Display for InvalidUserAgent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DIM_USER_AGENT must be 1 to 512 printable ASCII characters")
    }
}

impl std::error::Error for InvalidUserAgent {}

#[derive(Default)]
struct Identity {
    environment: Option<String>,
    configured: Option<String>,
}

impl Identity {
    fn user_agent(&self) -> String {
        self.environment
            .clone()
            .or_else(|| self.configured.clone())
            .unwrap_or_else(default_user_agent)
    }
}

#[derive(Clone)]
pub struct ModelIdentity(Arc<RwLock<Identity>>);

impl Default for ModelIdentity {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ModelIdentity {
    pub fn new(environment: Option<String>) -> Self {
        Self(Arc::new(RwLock::new(Identity {
            environment,
            configured: None,
        })))
    }

    pub fn user_agent(&self) -> String {
        self.0
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .user_agent()
    }

    pub(crate) fn headers(&self) -> HeaderMapOpt {
        HashMap::from([
            ("user-agent".into(), Some(self.user_agent())),
            ("x-title".into(), Some(X_TITLE.into())),
            ("http-referer".into(), Some(REFERER.into())),
        ])
    }

    pub fn set_configured(&self, user_agent: Option<String>) {
        self.0
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .configured = user_agent;
    }
}

impl std::fmt::Debug for ModelIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelIdentity")
            .field("user_agent", &self.user_agent())
            .finish()
    }
}

pub fn environment_user_agent(
    variable: Option<String>,
) -> Result<Option<String>, InvalidUserAgent> {
    variable
        .map(|value| checked_user_agent(&value).ok_or(InvalidUserAgent))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_override_is_refused_when_a_request_cannot_carry_it() {
        assert_eq!(environment_user_agent(None), Ok(None));
        assert_eq!(
            environment_user_agent(Some("private-client/7".into())).unwrap(),
            Some("private-client/7".into())
        );
        for refused in ["", "dim\u{e9}", "a\nb", "a\u{7f}b"] {
            let error = environment_user_agent(Some(refused.into())).unwrap_err();
            assert!(
                !error.to_string().contains(refused) || refused.is_empty(),
                "{refused:?}: the refusal names no value"
            );
        }
    }

    #[test]
    fn an_override_is_one_to_512_printable_ascii_characters() {
        assert_eq!(checked_user_agent("dim/1.0").as_deref(), Some("dim/1.0"));
        assert!(
            checked_user_agent(&"a".repeat(MAX_USER_AGENT_BYTES)).is_some(),
            "the longest accepted value is accepted"
        );
        for refused in ["", "a\nb", "a\u{7f}b", "dím/1.0"] {
            assert_eq!(checked_user_agent(refused), None, "{refused:?}");
        }
        assert_eq!(
            checked_user_agent(&"a".repeat(MAX_USER_AGENT_BYTES + 1)),
            None,
            "a value one over the limit is refused, not trimmed"
        );
    }

    #[test]
    fn the_environment_override_wins_over_the_configured_one() {
        let identity = ModelIdentity::new(Some("private-client/7".into()));
        identity.set_configured(Some("gateway-client/9".into()));
        assert_eq!(identity.user_agent(), "private-client/7");
        assert_eq!(identity.headers()["x-title"].as_deref(), Some("DimCode"));

        identity.set_configured(None);
        assert_eq!(identity.user_agent(), "private-client/7");

        let other = ModelIdentity::new(None);
        other.set_configured(Some("first-client/1".into()));
        assert_eq!(other.user_agent(), "first-client/1");
        assert_eq!(identity.user_agent(), "private-client/7");
        other.set_configured(None);
        assert_eq!(other.user_agent(), default_user_agent());
        assert_eq!(identity.user_agent(), "private-client/7");
    }
}
