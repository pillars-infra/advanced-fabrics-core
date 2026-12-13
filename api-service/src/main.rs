mod hotcheck;
#[path = "../../delivery/kube_tls.rs"]
mod kube_tls;
#[path = "../../delivery/tls.rs"]
mod product_tls;
use axum::{
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    env,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, Failure>;
#[derive(Debug)]
struct Failure(StatusCode, &'static str);
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"error":{"code":self.0.as_u16(),"message":self.1}})),
        )
            .into_response()
    }
}
struct App {
    client: kube_tls::Client,
    kube: String,
    sa_file: String,
    auth_file: String,
    instance: String,
    namespace: String,
    service: String,
    read_only: bool,
    hotcheck: Option<hotcheck::Grant>,
    plans: Mutex<HashMap<String, Value>>,
    plan_cache_bytes: usize,
    plan_ttl_seconds: u64,
    gate: tokio::sync::Mutex<()>,
}
fn fail(code: u16, msg: &'static str) -> Failure {
    Failure(StatusCode::from_u16(code).unwrap(), msg)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn hash(v: &str) -> String {
    format!("{:x}", Sha256::digest(v.as_bytes()))
}
fn etag(v: &Value) -> String {
    format!(
        "\"{}\"",
        hash(&format!(
            "{}:{}",
            v["metadata"]["uid"].as_str().unwrap_or(""),
            v["metadata"]["resourceVersion"].as_str().unwrap_or("")
        ))
    )
}
fn valid_name(v: &str, sub: bool) -> bool {
    if v.is_empty() || v.len() > if sub { 253 } else { 63 } {
        return false;
    }
    if !sub && v.contains('.') {
        return false;
    }
    v.split('.').all(|p| {
        !p.is_empty()
            && p.len() <= 63
            && p.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && p.as_bytes()[0] != b'-'
            && p.as_bytes()[p.len() - 1] != b'-'
    })
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(fail(400, "missing or invalid field"))
}
fn keys(v: &Value, allowed: &[&str]) -> Result<()> {
    if !v.is_object()
        || v.as_object()
            .unwrap()
            .keys()
            .any(|k| !allowed.contains(&k.as_str()))
    {
        return Err(fail(400, "unknown fields are not allowed"));
    }
    Ok(())
}
impl App {
    async fn kube(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let token = std::fs::read_to_string(&self.sa_file)
            .map_err(|_| fail(503, "service identity unavailable"))?;
        let mut request = self
            .client
            .get()
            .map_err(|_| fail(503, "cluster trust unavailable"))?
            .request(method, self.kube.clone() + path)
            .bearer_auth(token.trim());
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/merge-patch+json")
                .json(body)
        }
        let response = request
            .send()
            .await
            .map_err(|_| fail(503, "Kubernetes adapter unavailable"))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(fail(
                if status == 409 { 409 } else { 503 },
                if status == 409 {
                    "target changed; create a fresh plan"
                } else {
                    "Kubernetes adapter rejected operation"
                },
            ));
        }
        response
            .json()
            .await
            .map_err(|_| fail(503, "invalid adapter response"))
    }
    fn target_path(&self) -> String {
        format!(
            "/apis/networking.advfab.org/v1alpha1/advancedfabrics/{}",
            self.instance
        )
    }
    async fn current(&self) -> Result<Value> {
        let v = self
            .kube(reqwest::Method::GET, &self.target_path(), None)
            .await?;
        validate_instance_access(&v, self.read_only)?;
        Ok(v)
    }
    async fn observe(&self, path: &str) -> Result<Value> {
        self.kube(
            reqwest::Method::GET,
            &format!(
                "/api/v1/namespaces/{}/services/{}:8080/proxy{}",
                self.namespace, self.service, path
            ),
            None,
        )
        .await
    }
}
fn validate_instance_access(value: &Value, read_only: bool) -> Result<()> {
    if read_only
        && ["observe-only", "guarded-apply"].contains(&value["spec"]["mode"].as_str().unwrap_or(""))
    {
        return Ok(());
    }
    if value["spec"]["mode"] != "observe-only" || value["spec"]["applyEnabled"] == true {
        return Err(fail(
            409,
            "only observe-only instances with applyEnabled=false are supported",
        ));
    }
    Ok(())
}
fn require_mutation(read_only: bool) -> Result<()> {
    if read_only {
        return Err(fail(403, "API is configured read-only"));
    }
    Ok(())
}
async fn authenticate(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let expected = std::fs::read_to_string(&app.auth_file).unwrap_or_default();
    let actual = request
        .headers()
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    let expected = expected.trim().as_bytes();
    let mut mismatch = expected.len() ^ actual.len();
    for (i, c) in actual.bytes().enumerate() {
        mismatch |= (c ^ expected.get(i).copied().unwrap_or(0)) as usize;
    }
    if expected.len() < 32 || mismatch != 0 {
        return fail(401, "product authentication required").into_response();
    }
    next.run(request).await
}
async fn status(State(app): State<Arc<App>>) -> Result<Json<Value>> {
    let current = app.current().await?;
    let health = app.observe("/healthz").await?;
    Ok(Json(
        json!({"apiVersion":"v1","product":"fabric","mode":current["spec"]["mode"],"readOnly":app.read_only,"target":{"id":app.instance,"uid":current["metadata"]["uid"],"revision":current["metadata"]["resourceVersion"]},"freshnessSeconds":current["spec"]["componentAPI"]["validitySeconds"],"observationReady":health["ready"]==true,"verification":{"state":"not_run","evidence":[]}}),
    ))
}
async fn subjects(
    State(app): State<Arc<App>>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>> {
    if q.keys().any(|v| v != "kind") {
        return Err(fail(400, "unknown query parameter"));
    }
    let path = match q.get("kind").map(String::as_str).unwrap_or("Node") {
        "Node" => "/api/v1/subjects",
        "Service" => "/api/v1/subjects?kind=Service",
        _ => return Err(fail(400, "kind must be Node or Service")),
    };
    let current = app.current().await?;
    Ok(Json(
        json!({"apiVersion":"v1","mode":current["spec"]["mode"],"readOnly":app.read_only,"data":app.observe(path).await?}),
    ))
}
async fn snapshot(
    State(app): State<Arc<App>>,
    Path((kind, name)): Path<(String, String)>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>> {
    if q.keys().any(|v| v != "serviceNamespace") {
        return Err(fail(400, "unknown query parameter"));
    }
    if !valid_name(&name, kind == "Node") {
        return Err(fail(400, "invalid subject name"));
    }
    let path = match kind.as_str() {
        "Node" => format!("/api/v1/subjects/node/{name}/snapshot"),
        "Service" => {
            let ns = q
                .get("serviceNamespace")
                .ok_or(fail(400, "Service snapshot requires serviceNamespace"))?;
            if !valid_name(ns, false) {
                return Err(fail(400, "invalid service namespace"));
            }
            format!("/api/v1/subjects/service/{ns}/{name}/snapshot")
        }
        _ => return Err(fail(400, "kind must be Node or Service")),
    };
    let current = app.current().await?;
    Ok(Json(
        json!({"apiVersion":"v1","mode":current["spec"]["mode"],"readOnly":app.read_only,"data":app.observe(&path).await?}),
    ))
}
async fn relationships(State(app): State<Arc<App>>) -> Result<Json<Value>> {
    let current = app.current().await?;
    Ok(Json(
        json!({"apiVersion":"v1","mode":current["spec"]["mode"],"readOnly":app.read_only,"data":app.observe("/api/v1/relationships").await?}),
    ))
}
async fn episodes(State(app): State<Arc<App>>) -> Result<Json<Value>> {
    let current = app.current().await?;
    Ok(Json(
        json!({"apiVersion":"v1","mode":current["spec"]["mode"],"readOnly":app.read_only,"data":app.observe("/api/v1/episodes").await?}),
    ))
}
async fn plan(
    State(app): State<Arc<App>>,
    body: std::result::Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>> {
    require_mutation(app.read_only)?;
    let Json(body) = body.map_err(|_| fail(400, "valid JSON body required"))?;
    keys(&body, &["action", "target", "parameters"])?;
    if field(&body, "action")? != "freshness.set" || field(&body, "target")? != app.instance {
        return Err(fail(400, "unsupported action or target"));
    }
    keys(&body["parameters"], &["seconds"])?;
    let seconds = body["parameters"]["seconds"]
        .as_i64()
        .filter(|n| (30..=3600).contains(n))
        .ok_or(fail(400, "seconds must be between 30 and 3600"))?;
    let current = app.current().await?;
    let patch = json!({"metadata":{"uid":current["metadata"]["uid"],"resourceVersion":current["metadata"]["resourceVersion"]},"spec":{"componentAPI":{"validitySeconds":seconds}}});
    let preview = app
        .kube(
            reqwest::Method::PATCH,
            &format!("{}?dryRun=All", app.target_path()),
            Some(&patch),
        )
        .await?;
    if preview["spec"]["componentAPI"]["validitySeconds"] != seconds {
        return Err(fail(503, "server preview did not accept desired value"));
    }
    let target =
        json!({"uid":current["metadata"]["uid"],"revision":current["metadata"]["resourceVersion"]});
    let desired = json!({"freshnessSeconds":seconds});
    let expires = now() + app.plan_ttl_seconds;
    let digest = hash(
        &json!({"action":body["action"],"target":target,"desired":desired,"expiresAt":expires})
            .to_string(),
    );
    let id = format!(
        "plan-{}",
        &hash(&format!(
            "{digest}:{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))[..24]
    );
    let value = json!({"planID":id,"planDigest":digest,"target":target,"etag":etag(&current),"delta":{"freshnessSeconds":{"before":current["spec"]["componentAPI"]["validitySeconds"],"after":seconds}},"desired":desired,"expiresAt":expires});
    let mut plans = app
        .plans
        .lock()
        .map_err(|_| fail(503, "plan store unavailable"))?;
    plans.retain(|_, v| v["expiresAt"].as_u64().unwrap_or(0) > now());
    if plans.len() >= 128 || !within_plan_budget(&plans, &value, app.plan_cache_bytes) {
        return Err(fail(429, "pending plan capacity reached; wait for expiry"));
    }
    plans.insert(id, value.clone());
    Ok(Json(value))
}
fn within_plan_budget(plans: &HashMap<String, Value>, value: &Value, limit: usize) -> bool {
    plans
        .values()
        .map(|v| v.to_string().len())
        .sum::<usize>()
        .saturating_add(value.to_string().len())
        <= limit
}
fn require_same_target(record: &Value, current: &Value) -> Result<()> {
    if record["targetUID"] != current["metadata"]["uid"] {
        return Err(fail(412, "target identity replaced"));
    }
    Ok(())
}
fn ledger(current: &Value) -> Result<BTreeMap<String, Value>> {
    match current["metadata"]["annotations"]["api.pillars.network/operations"].as_str() {
        Some(s) => {
            serde_json::from_str(s).map_err(|_| fail(503, "invalid durable operation ledger"))
        }
        None => Ok(BTreeMap::new()),
    }
}
async fn execute(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: std::result::Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Result<Response> {
    require_mutation(app.read_only)?;
    let Json(body) = body.map_err(|_| fail(400, "valid JSON body required"))?;
    keys(&body, &["planID", "planDigest"])?;
    let id = field(&body, "planID")?;
    let digest = field(&body, "planDigest")?;
    let match_header = headers
        .get("If-Match")
        .and_then(|v| v.to_str().ok())
        .ok_or(fail(428, "If-Match required"))?;
    let key = headers
        .get("Idempotency-Key")
        .and_then(|v| v.to_str().ok())
        .filter(|v| {
            v.len() >= 8
                && v.len() <= 128
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or(fail(400, "valid Idempotency-Key required"))?;
    let _guard = app.gate.lock().await;
    let current = app.current().await?;
    let mut records = ledger(&current)?;
    records.retain(|_, record| {
        record["acceptedAt"]
            .as_u64()
            .map(|t| t + 86400 > now())
            .unwrap_or(true)
    });
    let key_hash = hash(key);
    if let Some(record) = records.get(&key_hash) {
        require_same_target(record, &current)?;
        if record["planID"] != id || record["planDigest"] != digest {
            return Err(fail(
                409,
                "idempotency key already accepted for another plan",
            ));
        }
        return Ok((StatusCode::OK, Json(record["operation"].clone())).into_response());
    }
    let p = app
        .plans
        .lock()
        .map_err(|_| fail(503, "plan store unavailable"))?
        .get(id)
        .cloned()
        .ok_or(fail(404, "plan not found; create a fresh preview"))?;
    if p["planDigest"] != digest {
        return Err(fail(409, "plan digest mismatch"));
    }
    if p["expiresAt"].as_u64().unwrap_or(0) <= now() {
        return Err(fail(410, "plan expired"));
    }
    if p["etag"] != match_header || etag(&current) != match_header {
        return Err(fail(412, "target revision changed; create a fresh preview"));
    }
    if records.len() >= 128 {
        return Err(fail(
            507,
            "durable idempotency capacity reached; operator maintenance required",
        ));
    }
    let opid = format!("op-{}", &hash(&format!("{key_hash}:{id}:{digest}"))[..24]);
    let intent_revision = hash(&p["desired"].to_string());
    let operation = json!({"operationID":opid,"status":"reconciling","delivery":{"state":"persisted","resourceRevision":null},"desired":{"revision":intent_revision,"state":p["desired"]},"observed":{"revision":null,"state":null},"verification":{"state":"not_run","evidence":[]}});
    records.insert(key_hash,json!({"planID":id,"planDigest":digest,"targetUID":current["metadata"]["uid"],"acceptedAt":now(),"operation":operation}));
    let ledger =
        serde_json::to_string(&records).map_err(|_| fail(503, "ledger serialization failed"))?;
    if ledger.len() > 65536 {
        return Err(fail(507, "durable ledger byte capacity reached"));
    }
    let patch = json!({"metadata":{"uid":p["target"]["uid"],"resourceVersion":p["target"]["revision"],"annotations":{"api.pillars.network/operations":ledger}},"spec":{"componentAPI":{"validitySeconds":p["desired"]["freshnessSeconds"]}}});
    let changed = app
        .kube(reqwest::Method::PATCH, &app.target_path(), Some(&patch))
        .await?;
    if changed["metadata"]["uid"] != p["target"]["uid"]
        || changed["spec"]["componentAPI"]["validitySeconds"] != p["desired"]["freshnessSeconds"]
    {
        return Err(fail(
            503,
            "mutation accepted but readback differs; inspect operation before retry",
        ));
    }
    Ok((
        StatusCode::CREATED,
        [("Location", format!("/v1/operations/{opid}"))],
        Json(operation),
    )
        .into_response())
}
async fn operation(State(app): State<Arc<App>>, Path(id): Path<String>) -> Result<Json<Value>> {
    let current = app.current().await?;
    let records = ledger(&current)?;
    let record = records
        .values()
        .find(|v| v["operation"]["operationID"] == id)
        .ok_or(fail(404, "operation not found"))?;
    require_same_target(record, &current)?;
    Ok(Json(record["operation"].clone()))
}
async fn openapi() -> impl IntoResponse {
    (
        [("Content-Type", "application/json")],
        include_str!("../../api/openapi.json"),
    )
}
async fn docs() -> Html<&'static str> {
    Html(include_str!("../../api/docs/index.html"))
}
async fn scalar() -> impl IntoResponse {
    (
        [("Content-Type", "application/javascript")],
        include_str!("../../api/docs/scalar-1.87.0.js"),
    )
}
#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let need = |k: &str| env::var(k).map_err(|_| format!("{k} is required"));
    let client =
        kube_tls::Client::new(need("PRODUCT_KUBE_CA_FILE")?).map_err(std::io::Error::other)?;
    let kube = need("PRODUCT_KUBE_URL")?;
    let u = reqwest::Url::parse(&kube)?;
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err("adapter requires a trusted HTTPS Kubernetes endpoint".into());
    }
    let instance = need("PRODUCT_INSTANCE")?;
    let namespace = need("PRODUCT_NAMESPACE")?;
    let service =
        env::var("PRODUCT_OBSERVATION_SERVICE").unwrap_or("advanced-fabric-observation-api".into());
    if !valid_name(&instance, true)
        || !valid_name(&namespace, false)
        || !valid_name(&service, false)
    {
        return Err("invalid fixed service configuration".into());
    }
    let hotcheck = match env::var("PRODUCT_HOTCHECK_BINDING") {
        Ok(raw) => Some(hotcheck::Grant::parse(&raw, &namespace, now())?),
        Err(env::VarError::NotPresent) => None,
        Err(_) => return Err("invalid hotcheck binding".into()),
    };
    let ingest = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [command] if command == "ingest-hotcheck-receipt" => true,
        _ => return Err("unexpected fabric-api command".into()),
    };
    let auth_file = if ingest {
        if hotcheck.is_none()
            || env::var("PRODUCT_READ_ONLY").as_deref() != Ok("false")
            || env::var_os("PRODUCT_API_TOKEN_FILE").is_some()
            || env::var_os("PRODUCT_HOTCHECK_TOKEN_FILE").is_some()
        {
            return Err("dedicated probe writer binding required".into());
        }
        // The one-shot writer never starts an HTTP listener.
        String::new()
    } else if hotcheck.is_some() {
        if env::var_os("PRODUCT_API_TOKEN_FILE").is_some()
            || env::var_os("PRODUCT_READ_ONLY").is_none()
        {
            return Err("dedicated hotcheck identity and explicit access mode required".into());
        }
        need("PRODUCT_HOTCHECK_TOKEN_FILE")?
    } else {
        need("PRODUCT_API_TOKEN_FILE")?
    };
    let app = Arc::new(App {
        client,
        kube: kube.trim_end_matches('/').into(),
        sa_file: need("PRODUCT_SA_TOKEN_FILE")?,
        auth_file,
        hotcheck,
        instance,
        namespace,
        service,
        read_only: match env::var("PRODUCT_READ_ONLY").as_deref() {
            Ok("true") => true,
            Ok("false") | Err(_) => false,
            _ => return Err("PRODUCT_READ_ONLY must be true or false".into()),
        },
        plans: Mutex::new(HashMap::new()),
        plan_cache_bytes: env::var("PRODUCT_PLAN_CACHE_BYTES")
            .unwrap_or("8388608".into())
            .parse::<usize>()?
            .clamp(1024, 33554432),
        plan_ttl_seconds: env::var("PRODUCT_PLAN_TTL_SECONDS")
            .unwrap_or("120".into())
            .parse::<u64>()?
            .clamp(1, 300),
        gate: tokio::sync::Mutex::new(()),
    });
    if ingest {
        let uid = need("PRODUCT_HOTCHECK_RECEIPT_UID")?;
        let result = hotcheck::ingest(&app, &uid).await.map_err(|err| err.1)?;
        println!("{result}");
        return Ok(());
    }
    let protected = if app.hotcheck.is_some() {
        Router::new()
            .route(
                "/v1/hotcheck/policy",
                get(hotcheck::read).post(hotcheck::change),
            )
            .route("/v1/hotcheck/flows/{id}", get(hotcheck::flow))
    } else {
        Router::new()
            .route("/v1/status", get(status))
            .route("/v1/subjects", get(subjects))
            .route("/v1/snapshots/{kind}/{name}", get(snapshot))
            .route("/v1/relationships", get(relationships))
            .route("/v1/episodes", get(episodes))
            .route("/v1/plans", post(plan))
            .route("/v1/operations", post(execute))
            .route("/v1/operations/{id}", get(operation))
    }
    .route_layer(middleware::from_fn_with_state(app.clone(), authenticate));
    let router = Router::new()
        .merge(protected)
        .route("/openapi.json", get(openapi))
        .route("/docs", get(docs))
        .route("/docs/assets/scalar-1.87.0.js", get(scalar))
        .with_state(app);
    let listen = env::var("PRODUCT_LISTEN").unwrap_or("127.0.0.1:17881".into());
    product_tls::serve(
        &listen,
        env::var("PRODUCT_TLS_CERT_FILE").ok(),
        env::var("PRODUCT_TLS_KEY_FILE").ok(),
        router,
    )
    .await
    .map_err(std::io::Error::other)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_accepts_active_without_changing_default_boundary() {
        let active = json!({"spec":{"mode":"guarded-apply","applyEnabled":true}});
        assert!(validate_instance_access(&active, true).is_ok());
        assert!(validate_instance_access(&active, false).is_err());
        let observe = json!({"spec":{"mode":"observe-only","applyEnabled":false}});
        assert!(validate_instance_access(&observe, false).is_ok());
        assert!(validate_instance_access(&json!({"spec":{"mode":"unknown"}}), true).is_err());
        assert!(require_mutation(true).is_err());
        assert!(require_mutation(false).is_ok());
    }
    #[test]
    fn copied_ledger_target_guard() {
        let record = json!({"targetUID":"old"});
        let current = json!({"metadata":{"uid":"new"}});
        assert!(require_same_target(&record, &current).is_err());
    }
    #[test]
    fn domain_names() {
        assert!(valid_name("owner.fabric", true));
        for x in ["-x", "../bad", "CAPS", "a/b"] {
            assert!(!valid_name(x, true))
        }
    }
    #[test]
    fn plan_byte_budget() {
        let mut plans = HashMap::new();
        plans.insert("existing".into(), json!({"intent":"payload"}));
        assert!(within_plan_budget(&plans, &json!({"intent":"ok"}), 1024));
        assert!(!within_plan_budget(
            &plans,
            &json!({"intent":"x".repeat(1024)}),
            1024
        ));
    }
    #[test]
    fn strong_revision_etag() {
        let a = json!({"metadata":{"uid":"u","resourceVersion":"1"}});
        let b = json!({"metadata":{"uid":"u","resourceVersion":"2"}});
        assert_ne!(etag(&a), etag(&b));
        assert!(etag(&a).starts_with('"'));
    }
}
