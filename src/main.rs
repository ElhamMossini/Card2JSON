//! kartvizit-api: headless JSON service.
//!
//! Turns a business card photo into JSON and always answers with JSON. The caller
//! (a mobile app, another UI, Postman) decides what to do with the returned JSON.
//!
//!   POST /v1/card         multipart `file` (business card photo, 1-4 files)  → short summary + card details
//!   GET  /v1/results, /v1/results/{id}  → stored results (1, 2, 3...; handy for testing)
//!   GET  /health          → {"status":"ok"}
//!
//! Settings (.env):
//!   LLM_BASE_URL, LLM_API_KEY, LLM_MODEL   (required; an OpenAI-compatible model that can read images)
//!   API_BIND_ADDR      (optional, default 127.0.0.1:8090)
//!   API_DATA_FILE      (optional, default data/kartvizit-api.json: file where results are stored; photos are not stored)
//!   API_ACCESS_KEY     (optional; if set, every request needs `X-API-Key: <value>` or `Authorization: Bearer <value>`)

mod agent;
mod llm;
mod models;

use std::{net::SocketAddr, path::PathBuf, sync::{Arc, Mutex}, time::Instant};

use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Serialize;
use serde_json::{json, Value};
use tracing_subscriber::EnvFilter;

use crate::agent::{AgentError, CardAgent, CardImage};
use crate::models::{BusinessCard, PhoneItem};

const DEFAULT_ADDR: &str = "127.0.0.1:8090";
/// Maximum bytes per request (enough for 4 large photos).
const MAX_BODY_BYTES: usize = 25 * 1024 * 1024;
/// Maximum images per card (front + back, a few angles).
const MAX_CARD_IMAGES: usize = 4;

// ---------------------------------------------------------------------------------------------
// State and error type
// ---------------------------------------------------------------------------------------------

struct AppState {
    agent: CardAgent,
    store: Store,
    access_key: Option<String>,
}

type Shared = Arc<AppState>;

// ---------------------------------------------------------------------------------------------
// Result storage (handy for testing): every successful card result is stored with a number 1, 2, 3...,
// so the JSON of a result sent from somewhere else can be viewed in Postman with `GET /v1/results/{id}`.
// ---------------------------------------------------------------------------------------------

/// At most this many results are kept (older ones are deleted).
const MAX_STORED: usize = 1000;

struct Store {
    /// `None` = in memory only (tests).
    path: Option<PathBuf>,
    items: Mutex<Vec<Value>>,
}

impl Store {
    fn open(path: Option<PathBuf>) -> Result<Self, String> {
        let items = match &path {
            Some(p) if p.exists() => {
                let text = std::fs::read_to_string(p).map_err(|e| format!("could not read {}: {e}", p.display()))?;
                serde_json::from_str(&text).map_err(|e| format!("{} is corrupt: {e}", p.display()))?
            }
            _ => Vec::new(),
        };
        Ok(Self { path, items: Mutex::new(items) })
    }

    /// Assigns the next number, builds the result with `build(id)` and stores it. `kind` = result type (only "card" for now).
    fn add(&self, kind: &str, build: impl FnOnce(u64) -> Value) -> u64 {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let id = items.iter().filter_map(|v| v.get("id").and_then(Value::as_u64)).max().unwrap_or(0) + 1;
        let result = build(id);
        items.push(json!({ "id": id, "type": kind, "created_at": now_utc(), "result": result }));
        if items.len() > MAX_STORED {
            let extra = items.len() - MAX_STORED;
            items.drain(..extra);
        }
        if let Some(path) = &self.path {
            if let Err(e) = write_atomic(path, &items) {
                // Even if saving fails, the result is still returned to the caller; it is only logged.
                tracing::warn!(file = %path.display(), "could not write result to file: {e}");
            }
        }
        id
    }

    /// Newest first.
    fn list(&self) -> Vec<Value> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().cloned().collect()
    }

    fn get(&self, id: u64) -> Option<Value> {
        let items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.iter().find(|v| v.get("id").and_then(Value::as_u64) == Some(id)).cloned()
    }
}

fn write_atomic(path: &std::path::Path, items: &[Value]) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(items)?)?;
    std::fs::rename(tmp, path)
}

/// Current time, UTC: "2026-12-12T12:30:05Z".
fn now_utc() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let rem = secs % 86_400;
    format!("{}T{:02}:{:02}:{:02}Z", civil_date((secs / 86_400) as i64), rem / 3600, rem % 3600 / 60, rem % 60)
}


async fn list_results(State(state): State<Shared>) -> Json<Vec<Value>> {
    Json(state.store.list())
}

async fn get_result(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let id: u64 = id
        .trim()
        .parse()
        .map_err(|_| ApiError::bad_request("invalid_id", "id must be a number like 1, 2, 3."))?;
    state
        .store
        .get(id)
        .map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", format!("No result with id {id}.")))
}

/// Every error is returned as `{"error": "<code>", "message": "<description>"}`.
#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into() }
    }
    fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.code, "message": self.message }))).into_response()
    }
}

impl From<AgentError> for ApiError {
    fn from(e: AgentError) -> Self {
        match &e {
            AgentError::UnsupportedMediaType(m) => ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_image", m.clone()),
            AgentError::InvalidImage(m) => ApiError::bad_request("invalid_image", m.clone()),
            AgentError::Http(err) if err.is_timeout() => {
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "llm_timeout", "The AI model did not answer in time. Try again.")
            }
            AgentError::Http(_) => ApiError::new(StatusCode::BAD_GATEWAY, "llm_unreachable", "Could not reach the AI model (check LLM_BASE_URL)."),
            AgentError::Upstream { status, .. } => {
                tracing::warn!(error = %e, "LLM returned an error");
                let (code, msg) = match status {
                    401 | 403 => ("llm_auth_failed", "The AI model rejected the key (check LLM_API_KEY)."),
                    429 => ("llm_rate_limited", "The AI model is rate limited. Wait a minute and try again."),
                    _ => ("llm_error", "The AI model returned an error."),
                };
                ApiError::new(StatusCode::BAD_GATEWAY, code, format!("{msg} (HTTP {status})"))
            }
            AgentError::InvalidResponse(_) | AgentError::SchemaValidation(_) => {
                tracing::warn!(error = %e, "could not read LLM output");
                ApiError::new(StatusCode::BAD_GATEWAY, "llm_bad_output", "The AI model returned an unreadable answer. Try again.")
            }
        }
    }
}

impl From<axum::extract::multipart::MultipartError> for ApiError {
    fn from(e: axum::extract::multipart::MultipartError) -> Self {
        ApiError::new(e.status(), "invalid_multipart", format!("Could not read the multipart body: {}", e.body_text()))
    }
}

// ---------------------------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------------------------

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn router(state: Shared) -> Router {
    Router::new()
        .route("/v1/card", post(card))
        .route("/v1/results", get(list_results))
        .route("/v1/results/:id", get(get_result))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_key))
        .route("/health", get(|| async { Json(json!({ "status": "ok" })) }))
        .fallback(|| async {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "Unknown endpoint. Use POST /v1/card.")
        })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Err(e) = dotenvy::dotenv() {
        if !e.not_found() {
            return Err(format!("could not read .env: {e}").into());
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let config = llm::config_from_env().map_err(|e| format!("{e} (check the .env file)"))?;
    let agent = CardAgent::new(config)?;
    let access_key = env("API_ACCESS_KEY");
    let data_file = PathBuf::from(env("API_DATA_FILE").unwrap_or_else(|| "data/kartvizit-api.json".to_owned()));
    let store = Store::open(Some(data_file.clone()))?;
    let addr: SocketAddr = env("API_BIND_ADDR").unwrap_or_else(|| DEFAULT_ADDR.to_owned()).parse()?;

    tracing::info!(
        model = llm::model_id(),
        api_key = if access_key.is_some() { "on" } else { "off" },
        data = %data_file.display(),
        "kartvizit-api listening on http://{addr}"
    );
    let state = Arc::new(AppState { agent, store, access_key });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// Checks the key if `API_ACCESS_KEY` is set.
async fn require_key(State(state): State<Shared>, headers: HeaderMap, req: Request, next: Next) -> Response {
    if let Some(expected) = &state.access_key {
        let given = headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .or_else(|| {
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .map(|v| v.trim().to_owned())
            });
        if !given.as_deref().is_some_and(|g| constant_eq(g.as_bytes(), expected.as_bytes())) {
            return ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "Missing or wrong API key (send header X-API-Key).")
                .into_response();
        }
    }
    next.run(req).await
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------------------------------------
// 1) POST /v1/card
// ---------------------------------------------------------------------------------------------

/// Short summary of the card (company or person).
#[derive(Debug, Serialize, PartialEq)]
struct AccountDraft {
    /// "corporate" (company) or "individual" (person).
    #[serde(rename = "type")]
    account_type: &'static str,
    name: Option<String>,
    description: Option<String>,
    /// Work phone first, otherwise mobile; never fax.
    phone_number: Option<String>,
    /// From the website, otherwise from a (non-free) email address.
    domain_name: Option<String>,
    tags: Vec<String>,
}

#[derive(Debug, Serialize)]
struct CardResponse {
    /// Number of the stored result: `GET /v1/results/{id}`.
    id: u64,
    account: AccountDraft,
    card: BusinessCard,
    model: String,
    duration_ms: u64,
}

async fn card(State(state): State<Shared>, req: Request) -> Result<Json<CardResponse>, ApiError> {
    let mut multipart = multipart_of(req).await?;
    let mut images: Vec<CardImage> = Vec::new();
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_owned();
        // Text fields (without a file name) are ignored; every file is treated as a card image.
        if field.file_name().is_none() && !matches!(name.as_str(), "file" | "files" | "image" | "images") {
            continue;
        }
        if images.len() >= MAX_CARD_IMAGES {
            return Err(ApiError::bad_request("too_many_files", format!("Send at most {MAX_CARD_IMAGES} images of one card.")));
        }
        let mime = field.content_type().map(str::to_owned);
        let bytes = field.bytes().await?.to_vec();
        images.push(CardImage::validate(&name, mime.as_deref(), bytes)?);
    }
    if images.is_empty() {
        return Err(ApiError::bad_request(
            "file_required",
            "file is required: send the business card photo as multipart form field 'file' (JPEG, PNG or WEBP).",
        ));
    }

    let started = Instant::now();
    let card = state.agent.extract(&images).await?;
    let account = account_from_card(&card);
    tracing::info!(ms = started.elapsed().as_millis() as u64, images = images.len(), "card read");
    let mut resp = CardResponse {
        id: 0,
        account,
        card,
        model: llm::model_id().to_owned(),
        duration_ms: started.elapsed().as_millis() as u64,
    };
    resp.id = state.store.add("card", |id| {
        resp.id = id;
        serde_json::to_value(&resp).unwrap_or(Value::Null)
    });
    Ok(Json(resp))
}

/// Free email providers: their domain is not the company's domain.
const FREE_MAIL: &[&str] = &[
    "gmail.com", "googlemail.com", "hotmail.com", "hotmail.com.tr", "outlook.com", "outlook.com.tr", "live.com",
    "msn.com", "yahoo.com", "yahoo.com.tr", "ymail.com", "icloud.com", "me.com", "mac.com", "aol.com", "yandex.com",
    "yandex.com.tr", "yandex.ru", "mail.ru", "proton.me", "protonmail.com", "gmx.com", "gmx.de", "gmx.net", "mynet.com",
    "windowslive.com", "zoho.com",
];

/// "https://www.Ornek.com.tr/iletisim" → "ornek.com.tr"
fn host_of(url: &str) -> Option<String> {
    let s = url.trim().to_lowercase();
    let s = s.split("://").last().unwrap_or(&s);
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or("");
    let host = host.strip_prefix("www.").unwrap_or(host).trim_matches('.');
    (host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).then(|| host.to_owned())
}

/// Company domain: the website printed on the card first, otherwise the email domain (unless it is a free provider).
fn domain_from_card(card: &BusinessCard) -> Option<String> {
    if let Some(h) = card.website.as_deref().and_then(host_of) {
        return Some(h);
    }
    card.emails
        .iter()
        .filter_map(|e| e.rsplit_once('@').map(|(_, d)| d))
        .filter_map(host_of)
        .find(|d| !FREE_MAIL.contains(&d.as_str()))
}

/// Account phone: work phone first, then mobile; never fax.
fn phone_from_card(phones: &[PhoneItem]) -> Option<String> {
    let kind = |p: &PhoneItem| p.phone_type.as_deref().unwrap_or("").to_lowercase();
    phones
        .iter()
        .find(|p| kind(p) == "work")
        .or_else(|| phones.iter().find(|p| kind(p) != "fax"))
        .map(|p| p.number.clone())
}

/// Builds an account draft from the card details (no extra AI call, only what is printed on the card).
fn account_from_card(card: &BusinessCard) -> AccountDraft {
    let (account_type, name) = match (&card.company, &card.full_name) {
        (Some(c), _) => ("corporate", Some(c.clone())),
        (None, Some(p)) => ("individual", Some(p.clone())),
        (None, None) => ("corporate", None),
    };

    // Description: the person and contact details from the card (in Turkish, one paragraph; this is API output).
    let mut parts: Vec<String> = Vec::new();
    if account_type == "corporate" {
        if let Some(p) = &card.full_name {
            parts.push(match &card.job_title {
                Some(t) => format!("Kartvizit: {p} ({t})."),
                None => format!("Kartvizit: {p}."),
            });
        }
    } else if let Some(t) = &card.job_title {
        parts.push(format!("Unvan: {t}."));
    }
    if !card.emails.is_empty() {
        parts.push(format!("E-posta: {}.", card.emails.join(", ")));
    }
    if !card.phones.is_empty() {
        let list: Vec<String> = card
            .phones
            .iter()
            .map(|p| match p.phone_type.as_deref() {
                Some(t) => format!("{} ({})", p.number, phone_label(t)),
                None => p.number.clone(),
            })
            .collect();
        parts.push(format!("Telefon: {}.", list.join(", ")));
    }
    if let Some(a) = &card.address {
        parts.push(format!("Adres: {}.", a.trim_end_matches('.')));
    }
    let description = (!parts.is_empty()).then(|| parts.join(" "));

    AccountDraft {
        account_type,
        name,
        description,
        phone_number: phone_from_card(&card.phones),
        domain_name: domain_from_card(card),
        tags: card.tags.clone(),
    }
}

fn phone_label(t: &str) -> &str {
    match t.to_lowercase().as_str() {
        "mobile" => "cep",
        "work" => "iş",
        "fax" => "faks",
        "home" => "ev",
        _ => t,
    }
}

/// Days since 1970-01-01 → "YYYY-MM-DD" (Howard Hinnant's algorithm).
fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// Reads the request as multipart; otherwise returns a clear JSON error.
async fn multipart_of(req: Request) -> Result<Multipart, ApiError> {
    Multipart::from_request(req, &()).await.map_err(|_| {
        ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "multipart_required",
            "Send the request as multipart/form-data (in Postman: Body → form-data).",
        )
    })
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    fn card(company: Option<&str>, person: Option<&str>) -> BusinessCard {
        BusinessCard {
            full_name: person.map(str::to_owned),
            job_title: Some("Genel Müdür".into()),
            company: company.map(str::to_owned),
            phones: vec![
                PhoneItem { phone_type: Some("fax".into()), number: "+90 000 000 00 01".into() },
                PhoneItem { phone_type: Some("mobile".into()), number: "+90 000 000 00 02".into() },
            ],
            emails: vec!["ayse@example.com".into()],
            website: None,
            address: Some("Maslak, İstanbul".into()),
            social_links: vec![],
            raw_notes: None,
            tags: vec!["Yazılım".into(), "İstanbul".into()],
        }
    }

    #[test]
    fn domain_comes_from_email() {
        let c = card(Some("Örnek Yazılım A.Ş."), Some("Ayşe D."));
        assert_eq!(domain_from_card(&c).as_deref(), Some("example.com"));
    }

    #[test]
    fn website_preferred_over_email_domain() {
        let mut c = card(Some("Örnek"), None);
        c.website = Some("https://www.Example.org/iletisim".into());
        assert_eq!(domain_from_card(&c).as_deref(), Some("example.org"));
    }

    #[test]
    fn free_email_domain_ignored() {
        let mut c = card(None, Some("Ali Veli"));
        c.emails = vec!["ali@gmail.com".into()];
        assert_eq!(domain_from_card(&c), None);
    }

    #[test]
    fn account_draft_company_and_person() {
        let a = account_from_card(&card(Some("Örnek Yazılım A.Ş."), Some("Ayşe D.")));
        assert_eq!(a.account_type, "corporate");
        assert_eq!(a.name.as_deref(), Some("Örnek Yazılım A.Ş."));
        assert_eq!(a.phone_number.as_deref(), Some("+90 000 000 00 02"), "fax is never the account phone");
        let d = a.description.clone().unwrap();
        assert!(d.contains("Ayşe D. (Genel Müdür)") && d.contains("ayse@example.com"), "{d}");

        let b = account_from_card(&card(None, Some("Ali Veli")));
        assert_eq!(b.account_type, "individual");
        assert_eq!(b.name.as_deref(), Some("Ali Veli"));
        assert_eq!(b.tags, vec!["Yazılım", "İstanbul"]);
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["domain_name"], "example.com", "key name is domain_name");
        assert!(v.get("phone_number").is_some() && v.get("phone").is_none() && v.get("domain").is_none());
    }

    #[test]
    fn date_calculation() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20_089), "2025-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
    }

    fn test_agent() -> CardAgent {
        CardAgent::new(agent::AgentConfig {
            api_key: "test".into(),
            base_url: "http://127.0.0.1:9".into(),
            model: "test-model".into(),
            response_format: agent::ResponseFormat::JsonObject,
            timeout: std::time::Duration::from_secs(2),
            max_retries: 0,
        })
        .unwrap()
    }

    fn state(access_key: Option<&str>) -> Shared {
        Arc::new(AppState { agent: test_agent(), store: Store::open(None).unwrap(), access_key: access_key.map(str::to_owned) })
    }

    async fn call(app: Router, req: axum::http::Request<Body>) -> (StatusCode, Value) {
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    fn post(uri: &str, ct: &str, body: impl Into<Body>) -> axum::http::Request<Body> {
        axum::http::Request::post(uri).header("content-type", ct).body(body.into()).unwrap()
    }

    #[tokio::test]
    async fn card_request_without_file_returns_json_error() {
        let ct = "multipart/form-data; boundary=X";
        let body = "--X\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n--X--\r\n";
        let (s, v) = call(router(state(None)), post("/v1/card", ct, body)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], "file_required");

        let (s, v) = call(router(state(None)), post("/v1/card", "application/json", "{}")).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(v["error"], "multipart_required");
    }

    #[tokio::test]
    async fn non_image_file_rejected() {
        let ct = "multipart/form-data; boundary=X";
        let body = "--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--X--\r\n";
        let (s, v) = call(router(state(None)), post("/v1/card", ct, body)).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(v["error"], "unsupported_image");
    }

    #[tokio::test]
    async fn api_key_check() {
        let (s, v) = call(router(state(Some("gizli"))), post("/v1/card", "application/json", "{}")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert_eq!(v["error"], "unauthorized");

        let req = axum::http::Request::post("/v1/card")
            .header("content-type", "application/json")
            .header("x-api-key", "gizli")
            .body(Body::from("{}"))
            .unwrap();
        let (s, _) = call(router(state(Some("gizli"))), req).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE, "request with the right key is processed");

        let health = axum::http::Request::get("/health").body(Body::empty()).unwrap();
        let (s, _) = call(router(state(Some("gizli"))), health).await;
        assert_eq!(s, StatusCode::OK, "health is open without a key");
    }

    #[test]
    fn results_numbered_1_2_3_and_kept_in_file() {
        let dir = std::env::temp_dir().join(format!("kartvizit-api-test-{}", std::process::id()));
        let path = dir.join("data.json");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(Some(path.clone())).unwrap();
        assert_eq!(store.add("card", |id| json!({ "id": id, "n": 1 })), 1);
        assert_eq!(store.add("card", |id| json!({ "id": id, "n": 2 })), 2);
        assert_eq!(store.add("card", |id| json!({ "id": id, "n": 3 })), 3);

        // Reopen from the file as if the service had restarted.
        let again = Store::open(Some(path)).unwrap();
        let two = again.get(2).unwrap();
        assert_eq!((two["type"].as_str(), two["result"]["n"].as_i64(), two["result"]["id"].as_u64()), (Some("card"), Some(2), Some(2)));
        assert_eq!(again.list()[0]["id"], 3, "newest first");
        assert_eq!(again.add("card", |_| json!({})), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn result_endpoints() {
        let st = state(None);
        st.store.add("card", |_| json!({ "account": { "name": "Örnek" } }));
        let get = |uri: &str| axum::http::Request::get(uri).body(Body::empty()).unwrap();

        let (s, v) = call(router(st.clone()), get("/v1/results/1")).await;
        assert_eq!((s, v["result"]["account"]["name"].as_str()), (StatusCode::OK, Some("Örnek")));
        let (s, v) = call(router(st.clone()), get("/v1/results")).await;
        assert_eq!((s, v.as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
        let (s, v) = call(router(st.clone()), get("/v1/results/9")).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
        let (s, v) = call(router(st.clone()), get("/v1/results/abc")).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_id")));

        let (s, _) = call(router(state(Some("gizli"))), get("/v1/results")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "results require a key");

        // No UI: GET / also returns a JSON 404.
        let (s, v) = call(router(state(None)), get("/")).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }

    #[tokio::test]
    async fn unknown_path_json_404() {
        let req = axum::http::Request::get("/nope").body(Body::empty()).unwrap();
        let (s, v) = call(router(state(None)), req).await;
        assert_eq!((s, v["error"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    }
}
