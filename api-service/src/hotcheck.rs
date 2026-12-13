//! One process, one issued identity, one pre-installed run. Never read site flows.
use super::*;
mod producer;
pub(super) use producer::ingest;

pub(super) struct Grant {
    subject: String,
    run: String,
    node_digest: String,
    uid: String,
    issued: u64,
    expires: u64,
}

fn digest(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

impl Grant {
    pub(super) fn parse(
        raw: &str,
        namespace: &str,
        clock: u64,
    ) -> std::result::Result<Self, &'static str> {
        let v: Value = serde_json::from_str(raw).map_err(|_| "invalid grant")?;
        let get = |k| {
            field(&v, k)
                .map(str::to_owned)
                .map_err(|_| "missing grant field")
        };
        let g = Self {
            subject: get("subject")?,
            run: get("run")?,
            node_digest: get("nodeDigest")?,
            uid: get("policyUID")?,
            issued: v["issued"].as_u64().ok_or("missing issued")?,
            expires: v["expires"].as_u64().ok_or("missing expires")?,
        };
        if !valid_name(&g.subject, false)
            || namespace != format!("advfab-check-{}", g.subject)
            || !valid_name(&g.run, false)
            || !g.run.starts_with("probe-")
            || !digest(&g.node_digest)
            || g.issued > clock
            || g.expires <= clock
            || g.expires - g.issued > 900
        {
            return Err("invalid or expired hotcheck binding");
        }
        Ok(g)
    }

    fn labels(&self) -> Value {
        json!({"advfab.org/hotcheck":self.run,"advfab.org/subject":self.subject})
    }

    fn check(&self, obj: &Value, namespace: &str, clock: u64) -> Result<()> {
        let meta = &obj["metadata"];
        if clock < self.issued
            || clock >= self.expires
            || meta["namespace"] != namespace
            || meta["name"] != self.run
            || !meta["deletionTimestamp"].is_null()
            || !self
                .labels()
                .as_object()
                .unwrap()
                .iter()
                .all(|(k, v)| meta["labels"][k] == *v)
        {
            return Err(fail(403, "expired or mismatched run"));
        }
        Ok(())
    }

    fn policy(&self, obj: &Value, namespace: &str, clock: u64) -> Result<()> {
        self.check(obj, namespace, clock)?;
        let meta = &obj["metadata"];
        let spec = &obj["spec"];
        let status = &obj["status"];
        let pods = status["resolvedPods"]
            .as_array()
            .ok_or(fail(409, "policy not resolved"))?;
        if meta["uid"] != self.uid
            || !meta["resourceVersion"].is_string()
            || spec["podSelector"] != json!({"matchLabels":self.labels()})
            || spec["destination"] != json!({"class":"cluster"})
            || !matches!(spec["profile"].as_str(), Some("balanced" | "fastest"))
            || meta["generation"].as_u64().is_none()
            || status["observedGeneration"] != meta["generation"]
            || status["profile"] != spec["profile"]
            || pods.len() != 1
            || pods[0]["pod"] != self.run
            || pods[0]["node"].as_str().map(hash).as_ref() != Some(&self.node_digest)
        {
            return Err(fail(409, "policy target, ownership or resolution changed"));
        }
        Ok(())
    }

    fn receipt(
        &self,
        obj: &Value,
        namespace: &str,
        policy: &Value,
        id: &str,
        clock: u64,
    ) -> Result<Value> {
        self.check(obj, namespace, clock)?;
        if !digest(id) {
            return Err(fail(400, "invalid flow ID"));
        }
        let raw = obj["data"][id].as_str().ok_or(fail(404, "no owned flow"))?;
        let r: Value = serde_json::from_str(raw).map_err(|_| fail(409, "invalid flow receipt"))?;
        self.validate_flow(&r, policy, id, clock)?;
        Ok(
            json!({"flowID":id,"run":self.run,"generation":r["generation"],"profile":r["profile"],
            "observedAt":r["observedAt"],"outcome":r["outcome"],"source":"independent_probe","enforcement":"not_inferred"}),
        )
    }

    fn validate_flow(&self, r: &Value, policy: &Value, id: &str, clock: u64) -> Result<()> {
        let ts = r["observedAt"]
            .as_u64()
            .ok_or(fail(409, "missing timestamp"))?;
        if ts < self.issued
            || ts > clock
            || clock - ts > 60
            || r["flowID"] != id
            || r["subject"] != self.subject
            || r["run"] != self.run
            || r["policyUID"] != self.uid
            || r["generation"] != policy["metadata"]["generation"]
            || r["profile"] != policy["spec"]["profile"]
            || r["nodeDigest"] != self.node_digest
            || !matches!(r["outcome"].as_str(), Some("delivered" | "dropped"))
        {
            return Err(fail(409, "stale or unrelated flow"));
        }
        Ok(())
    }
}

async fn load(app: &App) -> Result<(&Grant, String, Value)> {
    let grant = app.hotcheck.as_ref().ok_or(fail(403, "no run binding"))?;
    let path = format!(
        "/apis/networking.advfab.org/v1alpha1/namespaces/{}/trafficpolicies/{}",
        app.namespace, grant.run
    );
    let policy = app.kube(reqwest::Method::GET, &path, None).await?;
    grant.policy(&policy, &app.namespace, now())?;
    Ok((grant, path, policy))
}

pub(super) async fn read(State(app): State<Arc<App>>) -> Result<Response> {
    let (grant, _, policy) = load(&app).await?;
    Ok((
        [("ETag", etag(&policy))],
        Json(
            json!({"run":grant.run,"generation":policy["metadata"]["generation"],
        "profile":policy["spec"]["profile"],"readOnly":app.read_only,"expires":grant.expires}),
        ),
    )
        .into_response())
}

fn patch(
    grant: &Grant,
    policy: &Value,
    input: &Value,
    revision: &str,
) -> Result<(bool, String, Value)> {
    keys(input, &["profile", "dryRun", "approval"])?;
    if revision != etag(policy) {
        return Err(fail(412, "revision changed"));
    }
    let profile = field(input, "profile")?;
    if !matches!(profile, "balanced" | "fastest") || policy["spec"]["profile"] == profile {
        return Err(fail(400, "expected a bounded profile transition"));
    }
    let preview = input["dryRun"]
        .as_bool()
        .ok_or(fail(400, "dryRun required"))?;
    let approval = hash(
        &json!([
            grant.subject,
            grant.run,
            grant.uid,
            grant.expires,
            revision,
            profile
        ])
        .to_string(),
    );
    if !preview && input["approval"] != approval {
        return Err(fail(403, "preview approval required"));
    }
    let patch = json!({"metadata":{"uid":grant.uid,"resourceVersion":policy["metadata"]["resourceVersion"],
        "annotations":{"advfab.org/hotcheck-audit":approval}},"spec":{"profile":profile}});
    Ok((preview, approval, patch))
}

pub(super) async fn change(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    require_mutation(app.read_only)?;
    let _lock = app.gate.lock().await;
    let (grant, path, policy) = load(&app).await?;
    let revision = headers
        .get("If-Match")
        .and_then(|h| h.to_str().ok())
        .ok_or(fail(428, "If-Match required"))?;
    let (preview, approval, patch) = patch(grant, &policy, &body, revision)?;
    let dry = app
        .kube(
            reqwest::Method::PATCH,
            &format!("{path}?dryRun=All"),
            Some(&patch),
        )
        .await?;
    let mut expected = policy["spec"].clone();
    expected["profile"] = body["profile"].clone();
    grant.check(&dry, &app.namespace, now())?;
    if dry["metadata"]["uid"] != grant.uid
        || dry["spec"] != expected
        || dry["metadata"]["annotations"]["advfab.org/hotcheck-audit"] != approval
    {
        return Err(fail(409, "admission changed policy scope"));
    }
    grant.check(&policy, &app.namespace, now())?;
    if !preview {
        let result = app
            .kube(reqwest::Method::PATCH, &path, Some(&patch))
            .await?;
        if result["metadata"]["uid"] != grant.uid
            || result["spec"] != dry["spec"]
            || result["metadata"]["annotations"]["advfab.org/hotcheck-audit"] != approval
        {
            return Err(fail(
                409,
                "write result differs from preview; read back before retry",
            ));
        }
    }
    eprintln!(
        "{}",
        json!({"event":"hotcheck.policy","run":grant.run,"subject":grant.subject,"approval":approval,"preview":preview,"profile":body["profile"]})
    );
    Ok(Json(
        json!({"run":grant.run,"approval":approval,"dryRun":preview,"verification":"not_run"}),
    ))
}

pub(super) async fn flow(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let (grant, _, policy) = load(&app).await?;
    let path = format!(
        "/api/v1/namespaces/{}/configmaps/{}",
        app.namespace, grant.run
    );
    let obj = app.kube(reqwest::Method::GET, &path, None).await?;
    Ok(Json(grant.receipt(
        &obj,
        &app.namespace,
        &policy,
        &id,
        now(),
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    const NS: &str = "advfab-check-test";
    fn binding() -> Value {
        json!({"subject":"test","run":"probe-a","nodeDigest":hash("synthetic"),"policyUID":"uid-a","issued":100,"expires":900})
    }
    fn fixture() -> (Grant, Value) {
        let g = Grant::parse(&binding().to_string(), NS, 100).unwrap();
        let p = json!({"metadata":{"namespace":NS,"uid":"uid-a","name":g.run,"generation":2,"resourceVersion":"5","labels":g.labels()},
          "spec":{"profile":"balanced","podSelector":{"matchLabels":g.labels()},"destination":{"class":"cluster"}},
          "status":{"observedGeneration":2,"profile":"balanced","resolvedPods":[{"node":"synthetic","pod":g.run}]}});
        (g, p)
    }

    #[test]
    fn grant_requires_a_dedicated_namespace_and_bounded_time() {
        let mut b = binding();
        assert!(Grant::parse(&b.to_string(), "default", 100).is_err());
        assert!(Grant::parse(&b.to_string(), NS, 99).is_err());
        assert!(Grant::parse(&b.to_string(), NS, 900).is_err());
        b["expires"] = json!(1001);
        assert!(Grant::parse(&b.to_string(), NS, 101).is_err());
    }

    #[test]
    fn policy_requires_single_owned_pod_and_fresh_resolution() {
        let (g, p) = fixture();
        g.policy(&p, NS, 100).unwrap();
        for (key, value) in [
            ("/metadata/uid", json!("other")),
            ("/metadata/labels/advfab.org~1subject", json!("other")),
            ("/spec/podSelector", json!({})),
            ("/spec/destination", json!({"class":"public-internet"})),
            ("/status/resolvedPods/0/node", json!("other")),
            ("/status/observedGeneration", json!(1)),
            ("/status/resolvedPods", json!([{}, {}])),
        ] {
            let mut changed = p.clone();
            *changed.pointer_mut(key).unwrap() = value;
            assert!(g.policy(&changed, NS, 100).is_err());
        }
    }

    #[test]
    fn transition_requires_approval_and_same_version() {
        let (g, p) = fixture();
        let mut request = json!({"profile":"fastest","dryRun":true});
        let (_, approval, preview) = patch(&g, &p, &request, &etag(&p)).unwrap();
        request["dryRun"] = json!(false);
        assert!(patch(&g, &p, &request, &etag(&p)).is_err());
        request["approval"] = json!(approval);
        assert!(patch(&g, &p, &request, "stale").is_err());
        let (dry, _, actual) = patch(&g, &p, &request, &etag(&p)).unwrap();
        assert!(!dry);
        assert_eq!(preview, actual);
        assert_eq!(actual["spec"], json!({"profile":"fastest"}));
        assert_eq!(actual["metadata"]["resourceVersion"], "5");
        request["podSelector"] = json!({});
        assert!(patch(&g, &p, &request, &etag(&p)).is_err());
    }

    #[test]
    fn flow_rejects_replay_cross_subject_and_unrelated_generations() {
        let (g, p) = fixture();
        let id = hash("synthetic-flow");
        let mut cm = json!({"metadata":p["metadata"],"data":{}});
        let r = json!({"flowID":id,"subject":g.subject,"run":g.run,"nodeDigest":g.node_digest,"policyUID":g.uid,
            "generation":2,"profile":"balanced","observedAt":110,"outcome":"delivered","privateField":"omit"});
        cm["data"][&id] = json!(r.to_string());
        let result = g.receipt(&cm, NS, &p, &id, 111).unwrap();
        assert!(result.get("privateField").is_none());
        assert_eq!(result["enforcement"], "not_inferred");
        assert!(g.receipt(&cm, NS, &p, &id, 171).is_err());
        for key in [
            "subject",
            "run",
            "nodeDigest",
            "generation",
            "policyUID",
            "profile",
            "flowID",
            "outcome",
        ] {
            let mut bad = r.clone();
            bad[key] = json!("unrelated");
            cm["data"][&id] = json!(bad.to_string());
            assert!(g.receipt(&cm, NS, &p, &id, 111).is_err());
        }
    }
}
