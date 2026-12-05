use affine_client::remote::{
    RemoteError, RemoteFuture, RemoteResult, ServerProbe, ServerProbePort,
    ensure_supported_server_version,
};
use affine_store::CanonicalOrigin;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::GraphqlResponse,
    http::{CompatV027Adapter, RawHttpTransport, check_status, decode_graphql, protocol, query},
};

const SERVER_CONFIG: &str = "query serverConfig { serverConfig { version baseUrl name features type initialized credentialsRequirement { password { minLength maxLength } } } }";
const OAUTH_PROVIDERS: &str = "query oauthProviders { serverConfig { oauthProviders } }";

/// A server that predates the `version` field fails the validation of the query.
fn is_missing_version_field(message: &str) -> bool {
    let message = message.to_ascii_lowercase().replace(['"', '\''], "");
    message.contains("version")
        && message.contains("serverconfigtype")
        && (message.contains("cannot query field") || message.contains("is not defined by type"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigData {
    server_config: Value,
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn server_config(
        &mut self,
        origin: &CanonicalOrigin,
        operation: &str,
        document: &str,
    ) -> RemoteResult<Value> {
        let request = query(&self.context(), operation, document, json!({}))?;
        let response = self.send(origin, request).await?;
        let envelope: Option<GraphqlResponse<ServerConfigData>> =
            serde_json::from_slice(&response.body).ok();
        if let Some(envelope) = &envelope
            && envelope
                .errors
                .iter()
                .any(|error| is_missing_version_field(&error.message))
        {
            return Err(RemoteError::UnsupportedServerVersion);
        }
        check_status(&response, self.now_ms)?;
        let data: ServerConfigData = decode_graphql(&response, self.now_ms)?;
        Ok(data.server_config)
    }
}

impl<T: RawHttpTransport> ServerProbePort for CompatV027Adapter<T> {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        Box::pin(async move {
            let mut config = self
                .server_config(origin, "serverConfig", SERVER_CONFIG)
                .await?;
            let version = config["version"].as_str().unwrap_or_default().to_owned();
            ensure_supported_server_version(&version)?;
            let name = config["name"]
                .as_str()
                .ok_or_else(|| protocol("Server config has no name"))?
                .to_owned();
            let features: Vec<&str> = config["features"]
                .as_array()
                .ok_or_else(|| protocol("Server config has no features"))?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let captcha_required = features.contains(&"Captcha");
            let providers = if features.contains(&"OAuth") {
                let oauth = self
                    .server_config(origin, "oauthProviders", OAUTH_PROVIDERS)
                    .await?;
                match oauth.get("oauthProviders") {
                    Some(providers @ Value::Array(_)) => providers.clone(),
                    _ => return Err(protocol("Server config has no OAuth providers")),
                }
            } else {
                Value::Array(Vec::new())
            };
            config["oauthProviders"] = providers;
            Ok(ServerProbe {
                name,
                version,
                captcha_required,
                config: Some(config),
            })
        })
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::http::{HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse};

    const ORIGIN: &str = "https://notes.example.com";

    #[derive(Default)]
    struct Tape {
        requests: Vec<RawHttpRequest>,
        replies: VecDeque<RawHttpResponse>,
    }

    impl RawHttpTransport for Tape {
        fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
            self.requests.push(request);
            let reply = self
                .replies
                .pop_front()
                .ok_or_else(|| protocol("unexpected request"));
            Box::pin(async move { reply })
        }
    }

    fn reply(status: u16, body: Value) -> RawHttpResponse {
        RawHttpResponse {
            status,
            headers: Vec::new(),
            body: body.to_string().into_bytes(),
        }
    }

    fn config(version: &str, features: &[&str]) -> Value {
        json!({
            "version": version,
            "baseUrl": ORIGIN,
            "name": "Team",
            "features": features,
            "type": "Selfhosted",
            "initialized": true,
            "credentialsRequirement": { "password": { "minLength": 8, "maxLength": 32 } },
        })
    }

    async fn probe(replies: Vec<RawHttpResponse>) -> (RemoteResult<ServerProbe>, Vec<String>) {
        let mut adapter = CompatV027Adapter::new(
            Tape {
                replies: replies.into(),
                ..Tape::default()
            },
            HttpClient::Native(NativeClient {
                installation_id: "install-1".into(),
                platform: NativePlatform::Ios,
                device_name: None,
            }),
            0,
        );
        let origin = CanonicalOrigin::parse(ORIGIN).unwrap();
        let result = adapter.probe(&origin).await;
        let operations = adapter
            .into_transport()
            .requests
            .iter()
            .map(|request| {
                assert_eq!(request.url, format!("{ORIGIN}/graphql"));
                let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
                body["operationName"].as_str().unwrap().to_owned()
            })
            .collect();
        (result, operations)
    }

    #[tokio::test]
    async fn probe_reads_the_server_config_and_oauth_providers_of_supported_servers() {
        let (result, operations) = probe(vec![
            reply(200, json!({ "data": { "serverConfig": config("0.27.5", &["Captcha", "OAuth"]) } })),
            reply(200, json!({ "data": { "serverConfig": { "oauthProviders": ["Google", "Apple"] } } })),
        ])
        .await;
        let mut expected = config("0.27.5", &["Captcha", "OAuth"]);
        expected["oauthProviders"] = json!(["Google", "Apple"]);
        assert_eq!(
            result,
            Ok(ServerProbe {
                name: "Team".into(),
                version: "0.27.5".into(),
                captcha_required: true,
                config: Some(expected),
            })
        );
        assert_eq!(operations, ["serverConfig", "oauthProviders"]);

        let (result, operations) = probe(vec![reply(
            200,
            json!({ "data": { "serverConfig": config("0.28.0-beta.1", &["Copilot"]) } }),
        )])
        .await;
        let probe = result.unwrap();
        assert!(!probe.captcha_required);
        assert_eq!(probe.config.unwrap()["oauthProviders"], json!([]));
        assert_eq!(operations, ["serverConfig"]);
    }

    #[tokio::test]
    async fn probe_rejects_servers_below_the_minimum_version_before_any_other_request() {
        let missing_field = |message: &str| {
            reply(400, json!({ "errors": [{ "message": message, "extensions": { "code": "GRAPHQL_VALIDATION_FAILED" } }] }))
        };
        let mut without_version = config("0.27.5", &["OAuth"]);
        without_version.as_object_mut().unwrap().remove("version");
        let cases = [
            reply(200, json!({ "data": { "serverConfig": without_version } })),
            reply(200, json!({ "data": { "serverConfig": config("0.27.4", &["OAuth"]) } })),
            reply(200, json!({ "data": { "serverConfig": config("0.27.4-beta.9", &["OAuth"]) } })),
            reply(200, json!({ "data": { "serverConfig": config("0.26.0", &["OAuth"]) } })),
            missing_field("Cannot query field \"version\" on type \"ServerConfigType\"."),
            missing_field("Field 'version' is not defined by type 'ServerConfigType'."),
        ];
        for case in cases {
            let (result, operations) = probe(vec![case]).await;
            assert_eq!(result, Err(RemoteError::UnsupportedServerVersion));
            assert_eq!(operations, ["serverConfig"]);
        }
        let (result, _) = probe(vec![reply(
            200,
            json!({ "errors": [{ "message": "Too many requests", "extensions": { "code": "TOO_MANY_REQUEST" } }] }),
        )])
        .await;
        assert_eq!(result, Err(RemoteError::RateLimited { retry_after_ms: None }));
    }
}
