use super::*;
fn summarize(doc: &Value, site: &str) -> Result<Value> {
    let events = doc["events"]
        .as_array()
        .filter(|_| doc["schema"] == "pillars-network-flows-v1" && doc["generatedAt"].is_string())
        .ok_or(fail(503, "invalid flow sample"))?;
    let mut counts = BTreeMap::<String, u64>::new();
    let mut recent = Vec::new();
    for e in events
        .iter()
        .rev()
        .filter(|e| e["f"] == site || e["to"] == site)
    {
        let kind = e["k"].as_str().unwrap_or("unknown");
        *counts.entry(kind.to_string()).or_default() += 1;
        if recent.len() < 50 {
            let direction = if e["f"] == site {
                "out"
            } else if e["f"].is_string() {
                "in"
            } else {
                e["d"].as_str().unwrap_or("unknown")
            };
            recent.push(json!({"at":e["t"].as_str(),"kind":kind,"direction":direction,"verdict":e["v"].as_str()}));
        }
    }
    Ok(
        json!({"generatedAt":doc["generatedAt"],"sampled":true,"counts":counts,"recent":recent,"policyAttribution":"unavailable"}),
    )
}
pub async fn verify(State(app): State<Arc<App>>, Path(name): Path<String>) -> Result<Json<Value>> {
    if !valid_name(&name, false) {
        return Err(fail(400, "invalid name"));
    }
    let bindings: Value = std::env::var("FABRIC_TRAFFIC_CHECKS")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or(fail(503, "traffic checks unavailable"))?;
    let p = &bindings[&name];
    let site = p["site"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(fail(404, "site unavailable"))?;
    let node = p["node"]
        .as_str()
        .filter(|s| valid_name(s, true))
        .ok_or(fail(503, "invalid node"))?;
    let current = app.current().await?;
    if !current["spec"]["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|n| n["name"] == node))
    {
        return Err(fail(409, "node outside fabric"));
    }
    let policy = app
        .kube(
            reqwest::Method::GET,
            &format!(
                "/apis/networking.advfab.org/v1alpha1/namespaces/{}/trafficpolicies/{name}",
                app.namespace
            ),
            None,
        )
        .await?;
    if !p["uid"].is_string() || policy["metadata"]["uid"] != p["uid"] {
        return Err(fail(409, "stale policy binding"));
    }
    let observed = policy["metadata"]["generation"].is_u64()
        && policy["metadata"]["generation"] == policy["status"]["observedGeneration"]
        && policy["spec"]["profile"] == policy["status"]["profile"];
    let matched = policy["status"]["resolvedPods"]
        .as_array()
        .filter(|_| observed)
        .map(|pods| pods.iter().filter(|v| v["node"] == node).count());
    let cm = app
        .kube(
            reqwest::Method::GET,
            "/api/v1/namespaces/kube-system/configmaps/pillars-network-flows",
            None,
        )
        .await?;
    let doc: Value = serde_json::from_str(cm["data"]["flows.json"].as_str().unwrap_or(""))
        .map_err(|_| fail(503, "flow data unavailable"))?;
    Ok(Json(
        json!({"profile":policy["spec"]["profile"].as_str(),"controllerObserved":observed,"matchedPodsOnNode":matched,"enforcement":"not_verified","siteSample":summarize(&doc,site)?}),
    ))
}
#[test]
fn restrict_sample_and_omit_remote_details() {
    let doc = json!({"schema":"pillars-network-flows-v1","generatedAt":"time","events":[{"f":"else","to":"other","k":"db"},{"to":"site","d":"out","ext":"private","k":"dns","v":"F"}]});
    let s = summarize(&doc, "site").unwrap();
    assert_eq!(s["counts"], json!({"dns":1}));
    assert_eq!(s["recent"][0]["direction"], "out");
    assert!(!s.to_string().contains("private"));
    assert!(summarize(&Value::Null, "site").is_err());
}
