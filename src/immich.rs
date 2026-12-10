use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const PAGE_SIZE: usize = 1000;
const BULK_CHUNK: usize = 1000;

#[derive(Clone)]
pub struct Immich {
    http: reqwest::Client,
    base: String,
}

#[derive(Debug, Deserialize)]
pub struct ServerVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

#[derive(Debug, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct Tag {
    pub id: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub album_name: String,
}

#[derive(Debug)]
pub struct Asset {
    pub id: String,
    pub people: usize,
}

#[derive(Debug, Deserialize)]
pub struct BulkResult {
    pub id: String,
    pub success: bool,
    pub error: Option<String>,
}

impl Immich {
    pub fn new(base: &str, api_key: &str) -> Result<Self> {
        let mut key =
            HeaderValue::from_str(api_key).context("API key contains invalid characters")?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", key);
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("immich-dynamic-albums/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base: format!("{}/api", base.trim_end_matches('/')),
        })
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Response> {
        let mut req = self
            .http
            .request(method.clone(), format!("{}{path}", self.base));
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            bail!("{method} {path} returned {status}: {text}");
        }
        Ok(resp)
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let resp = self.send(method.clone(), path, body).await?;
        resp.json()
            .await
            .with_context(|| format!("decoding response of {method} {path}"))
    }

    pub async fn version(&self) -> Result<ServerVersion> {
        self.call(Method::GET, "/server/version", None).await
    }

    pub async fn people(&self) -> Result<Vec<Person>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            people: Vec<Person>,
            has_next_page: Option<bool>,
        }
        let mut out = Vec::new();
        for page in 1.. {
            let p: Page = self
                .call(
                    Method::GET,
                    &format!("/people?withHidden=true&size={PAGE_SIZE}&page={page}"),
                    None,
                )
                .await?;
            let n = p.people.len();
            out.extend(p.people);
            if !p.has_next_page.unwrap_or(n == PAGE_SIZE) || n == 0 {
                break;
            }
        }
        Ok(out)
    }

    pub async fn tags(&self) -> Result<Vec<Tag>> {
        self.call(Method::GET, "/tags", None).await
    }

    pub async fn albums(&self) -> Result<Vec<Album>> {
        self.call(Method::GET, "/albums", None).await
    }

    pub async fn create_album(&self, name: &str, description: Option<&str>) -> Result<Album> {
        let body = json!({ "albumName": name, "description": description });
        self.call(Method::POST, "/albums", Some(&body)).await
    }

    pub async fn search(&self, filter: &Value, with_people: bool) -> Result<Vec<Asset>> {
        #[derive(Deserialize)]
        struct Response {
            assets: Page,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            items: Vec<Item>,
            next_cursor: Option<String>,
        }
        #[derive(Deserialize)]
        struct Item {
            id: String,
            #[serde(default)]
            people: Option<Vec<Value>>,
        }

        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut body =
                json!({ "filter": filter, "size": PAGE_SIZE, "withPeople": with_people });
            if let Some(c) = &cursor {
                body["cursor"] = c.clone().into();
            }
            let resp: Response = self
                .call(Method::POST, "/search/metadata", Some(&body))
                .await?;
            let last = resp.assets.items.len() < PAGE_SIZE;
            out.extend(resp.assets.items.into_iter().map(|i| Asset {
                id: i.id,
                people: i.people.map_or(0, |p| p.len()),
            }));
            match resp.assets.next_cursor {
                Some(c) if !last => cursor = Some(c),
                _ => break,
            }
        }
        Ok(out)
    }

    pub async fn add_assets(&self, album_id: &str, ids: &[String]) -> Result<Vec<BulkResult>> {
        self.bulk(Method::PUT, album_id, ids).await
    }

    pub async fn remove_assets(&self, album_id: &str, ids: &[String]) -> Result<Vec<BulkResult>> {
        self.bulk(Method::DELETE, album_id, ids).await
    }

    async fn bulk(
        &self,
        method: Method,
        album_id: &str,
        ids: &[String],
    ) -> Result<Vec<BulkResult>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(BULK_CHUNK) {
            let body = json!({ "ids": chunk });
            let res: Vec<BulkResult> = self
                .call(
                    method.clone(),
                    &format!("/albums/{album_id}/assets"),
                    Some(&body),
                )
                .await?;
            out.extend(res);
        }
        Ok(out)
    }
}
