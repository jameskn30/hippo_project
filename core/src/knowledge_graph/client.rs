use std::{env, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use sha2::{Digest, Sha256};
use ureq::{Agent, Body, http::Response};

use crate::vault::{NoteCapture, Vault};

pub struct Client {
    endpoint: String,
    http: Agent,
}

impl Client {
    pub fn from_env() -> Result<Self> {
        let endpoint = match env::var("HIPPO_GRAPH_URL") {
            Ok(url) => url,
            Err(env::VarError::NotPresent) => "http://127.0.0.1:8765".to_owned(),
            Err(error) => return Err(error).context("Read HIPPO_GRAPH_URL"),
        };
        let uri = endpoint
            .parse::<ureq::http::Uri>()
            .context("Parse HIPPO_GRAPH_URL")?;
        ensure!(
            uri.scheme_str() == Some("http")
                && uri
                    .authority()
                    .is_some_and(|authority| !authority.as_str().contains('@'))
                && uri.path() == "/"
                && uri.query().is_none()
                && !endpoint.contains('#'),
            "HIPPO_GRAPH_URL must be an HTTP origin such as http://127.0.0.1:8765"
        );
        let http = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(180)))
            .build()
            .into();
        Ok(Self {
            endpoint: endpoint.trim_end_matches('/').to_owned(),
            http,
        })
    }

    pub fn check(&self) -> Result<()> {
        let health: Health = self.decode(self.http.get(self.url("health")).call())?;
        ensure!(
            health.status == "ready",
            "Knowledge graph service is not ready"
        );
        Ok(())
    }

    pub fn ingest(
        &self,
        catalog: &str,
        vault: &Vault,
        note: &NoteCapture,
    ) -> Result<EpisodeReceipt> {
        ensure!(
            vault.id == note.vault_id,
            "Note belongs to a different vault"
        );
        let payload = json!({
            "group_id": group_id(catalog, vault),
            "source": {"note_id": note.id, "revision": note.revision, "path": note.path},
            "content": note.content,
        });
        let response = self
            .http
            .post(self.url("ingest"))
            .config()
            .timeout_global(Some(Duration::from_secs(600)))
            .build()
            .send_json(&payload);
        if matches!(response, Err(ureq::Error::StatusCode(504))) {
            bail!("The graph model timed out during ingestion. Retry this note or vault.");
        }
        self.decode(response)
    }

    pub fn search(
        &self,
        catalog: &str,
        vault: &Vault,
        query: &str,
        limit: i64,
    ) -> Result<Vec<Fact>> {
        self.search_scope(catalog, std::slice::from_ref(vault), None, query, limit)
    }

    pub(super) fn search_scope(
        &self,
        catalog: &str,
        vaults: &[Vault],
        note_id: Option<i64>,
        query: &str,
        limit: i64,
    ) -> Result<Vec<Fact>> {
        ensure!(
            !query.trim().is_empty(),
            "Graph search query must not be blank"
        );
        let payload = match vaults {
            [] => return Ok(Vec::new()),
            [vault] if note_id.is_none() => {
                json!({"group_id": group_id(catalog, vault), "query": query, "limit": limit})
            }
            _ => {
                let group_ids: Vec<_> = vaults
                    .iter()
                    .map(|vault| group_id(catalog, vault))
                    .collect();
                json!({"group_ids": group_ids, "note_id": note_id, "query": query, "limit": limit})
            }
        };
        self.decode(self.http.post(self.url("search")).send_json(&payload))
    }

    pub fn entities(&self, content: &str) -> Result<Vec<EntityMention>> {
        let payload = json!({"content": content});
        self.decode(self.http.post(self.url("entities")).send_json(&payload))
    }

    fn url(&self, route: &str) -> String {
        format!("{}/{route}", self.endpoint)
    }

    fn decode<T: DeserializeOwned>(
        &self,
        response: Result<Response<Body>, ureq::Error>,
    ) -> Result<T> {
        let mut response =
            response.with_context(|| format!("Request to knowledge graph at {}", self.endpoint))?;
        ensure!(
            response.status().is_success(),
            "Graph service returned {}",
            response.status()
        );
        response
            .body_mut()
            .read_json()
            .context("Read graph response")
    }
}

// A note ID is local to its catalog. Keep paths inside the CLI.
fn group_id(catalog: &str, vault: &Vault) -> String {
    let mut hash = Sha256::new();
    hash.update(catalog.as_bytes());
    hash.update([0]);
    hash.update(vault.id.to_be_bytes());
    hash.update(vault.root.as_os_str().as_encoded_bytes());
    format!("hippo-{:x}", hash.finalize())
}

#[derive(Deserialize)]
struct Health {
    status: String,
}

#[derive(Deserialize)]
pub struct EpisodeReceipt {
    pub episode_id: String,
    pub already_ingested: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Fact {
    pub text: String,
    pub valid_at: Option<String>,
    pub invalid_at: Option<String>,
    pub sources: Vec<Source>,
}

#[derive(Deserialize, Serialize)]
pub struct Source {
    pub note_id: i64,
    pub revision: i64,
    pub path: String,
}

#[derive(Deserialize, Serialize)]
pub struct EntityMention {
    pub label: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub confidence: f64,
}
