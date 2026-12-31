use super::{
    OAuthManager, accept_oauth_callback, encode_form, generate_pkce_pair, generate_random_b64url,
};
use crate::providers::{TOKENDANCE_APP_URL, TOKENDANCE_GATEWAY, TOKENDANCE_PORTAL};
use crate::schema::{encrypt_secret, now_ms, with_main_db};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::{Duration, timeout};
use tokio_util::sync::CancellationToken;

const CALLBACK: &str = "/tokendance/callback";
const FAILED: &str = "TokenDance authorization failed";

impl OAuthManager {
    pub(crate) fn cancel_token_dance(&self, owner: Option<i32>) {
        let mut pending = self.token_dance.lock().unwrap();
        if pending
            .as_ref()
            .is_some_and(|(id, _)| owner.is_none_or(|w| w == *id))
            && let Some((_, cancel)) = pending.take()
        {
            cancel.cancel();
        }
    }

    pub(super) async fn connect_token_dance(&self, owner: i32) -> Result<Value, String> {
        let cancel = CancellationToken::new();
        {
            let mut pending = self.token_dance.lock().unwrap();
            if pending
                .as_ref()
                .is_some_and(|(_, token)| !token.is_cancelled())
            {
                return Ok(json!({"success":false}));
            }
            *pending = Some((owner, cancel.clone()));
        }
        let _guard = cancel.clone().drop_guard();
        let result = tokio::select! {
            _ = cancel.cancelled() => return Ok(json!({"success":false})),
            result = timeout(Duration::from_secs(600), self.request_token_dance_key()) => result,
        };
        let connected = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut pending = self.token_dance.lock().unwrap();
            if cancel.is_cancelled() {
                return Ok(false);
            }
            pending.take();
            let key = result.map_err(|_| FAILED)?.map_err(|_| FAILED)?;
            self.save_token_dance_key(conn, &key)?;
            Ok(true)
        })?;
        if connected {
            self.ctx
                .emit("providers.changed", json!({"providerIds":["tokendance"]}));
        }
        Ok(json!({"success":connected}))
    }

    fn check_token_dance_target(&self) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT 1 FROM providers WHERE id='tokendance' AND custom=0
                 AND api_key='' AND api_type='openai-completions'
                 AND (trim(base_url)='' OR rtrim(trim(base_url), '/')=?1)",
                [TOKENDANCE_GATEWAY],
                |_| Ok(()),
            )
            .map_err(|_| FAILED.into())
        })
    }

    async fn request_token_dance_key(&self) -> Result<String, String> {
        self.check_token_dance_target()?;
        let (verifier, challenge) = generate_pkce_pair();
        let state = generate_random_b64url(32);
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|_| FAILED)?;
        let addr = listener.local_addr().map_err(|_| FAILED)?;
        let callback = format!("http://{addr}{CALLBACK}?state={state}");
        let query = encode_form(&[
            ("key_name", "DeepChat"),
            ("app_url", TOKENDANCE_APP_URL),
            ("callback_url", &callback),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        self.ctx
            .host
            .open_external(&format!("https://tokendance.space/auth?{query}"))?;
        let code = accept_oauth_callback(listener, CALLBACK, &state).await?;
        self.check_token_dance_target()?;
        let data = self
            .ctx
            .http_client_builder(30)?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| FAILED)?
            .post(format!("{TOKENDANCE_PORTAL}/auth/keys"))
            .json(&json!({"code":code, "code_verifier":verifier, "code_challenge_method":"S256"}))
            .send()
            .await
            .map_err(|_| FAILED)?;
        if !data.status().is_success() {
            return Err(FAILED.into());
        }
        let body: Value = data.json().await.map_err(|_| FAILED)?;
        body["key"]
            .as_str()
            .filter(|key| !key.is_empty() && !key.contains(char::is_whitespace))
            .map(str::to_owned)
            .ok_or_else(|| FAILED.into())
    }

    fn save_token_dance_key(&self, conn: &rusqlite::Connection, key: &str) -> Result<(), String> {
        let master = self.ctx.master_key.as_ref().ok_or(FAILED)?;
        let encrypted = encrypt_secret(Some(master), key);
        if encrypted == key {
            return Err(FAILED.into());
        }
        // The browser may finish after a manual key or gateway was saved.
        let changed = conn
            .execute(
                "UPDATE providers SET api_key=?1, updated_at=?2 WHERE id='tokendance' AND custom=0
             AND api_key='' AND api_type='openai-completions'
             AND (trim(base_url)='' OR rtrim(trim(base_url), '/')=?3)",
                rusqlite::params![encrypted, now_ms(), TOKENDANCE_GATEWAY],
            )
            .map_err(|_| FAILED)?;
        if changed != 1 {
            return Err(FAILED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{oauth::callback_code, tests::make_test_core};

    #[test]
    fn token_dance_requires_one_state_and_one_code() {
        let parse = |query: &str| {
            callback_code(&format!("GET {CALLBACK}?{query} HTTP/1.1"), CALLBACK, "one")
        };
        assert_eq!(parse("state=one&code=a%2Bb").as_deref(), Some("a+b"));
        for query in [
            "state=one&code=a&code=b",
            "state=one&state=one&code=a",
            "state=two&code=b",
            "state=one&error=denied&code=b",
        ] {
            assert_eq!(parse(query), None);
        }
    }

    #[tokio::test]
    async fn token_dance_cannot_replace_a_manually_saved_key() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(dir.path());
        let auth = &core.oauth;
        auth.check_token_dance_target().unwrap();
        let save = |key| {
            with_main_db(&auth.storage, &auth.main_db_handle, |conn| {
                auth.save_token_dance_key(conn, key)
            })
        };
        save("approved").unwrap();
        assert_eq!(
            core.providers
                .get_provider("tokendance")
                .unwrap()
                .unwrap()
                .api_key,
            "approved"
        );
        core.handle_route(
            "providers.update",
            &json!({"providerId":"tokendance","updates":{"apiKey":"manual"}}),
            7,
        )
        .await
        .unwrap();
        assert!(auth.check_token_dance_target().is_err());
        assert!(save("late").is_err());
        assert_eq!(
            core.providers
                .get_provider("tokendance")
                .unwrap()
                .unwrap()
                .api_key,
            "manual"
        );
    }
}
