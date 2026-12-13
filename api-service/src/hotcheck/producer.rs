//! Single-use metadata sink for the independent, dedicated synthetic probe.
use super::*;
use std::io::Read;

fn read_event(input: impl Read) -> Result<Value> {
    let mut data = Vec::new();
    input
        .take(2049)
        .read_to_end(&mut data)
        .map_err(|_| fail(400, "cannot read probe metadata"))?;
    if data.len() > 2048 {
        return Err(fail(413, "probe metadata exceeds size limit"));
    }
    let event: Value =
        serde_json::from_slice(&data).map_err(|_| fail(400, "invalid probe metadata"))?;
    keys(
        &event,
        &[
            "subject",
            "run",
            "nodeDigest",
            "policyUID",
            "generation",
            "profile",
            "flowID",
            "observedAt",
            "outcome",
        ],
    )?;
    if !digest(field(&event, "flowID")?) {
        return Err(fail(400, "invalid flow ID"));
    }
    Ok(event)
}

fn append(cm: &Value, uid: &str, event: &Value) -> Result<Option<Value>> {
    let meta = &cm["metadata"];
    if uid.is_empty() || meta["uid"] != uid || cm["immutable"] == true {
        return Err(fail(409, "receipt store binding changed"));
    }
    let revision = field(meta, "resourceVersion")?;
    let id = field(event, "flowID")?;
    if let Some(data) = cm.get("data") {
        let entries = data.as_object().ok_or(fail(409, "invalid receipt store"))?;
        if let Some(existing) = entries.get(id) {
            if existing == &Value::String(event.to_string()) {
                return Ok(None);
            }
            return Err(fail(409, "flow ID already in use"));
        }
        if entries.len() >= 64 {
            return Err(fail(409, "receipt limit reached"));
        }
    }
    Ok(Some(
        json!({"metadata":{"uid":uid,"resourceVersion":revision},"data":{(id):event.to_string()}}),
    ))
}

pub(crate) async fn ingest(app: &App, uid: &str) -> Result<Value> {
    require_mutation(app.read_only)?;
    let event = read_event(std::io::stdin().lock())?;
    let id = field(&event, "flowID")?;
    let (grant, _, policy) = load(app).await?;
    let path = format!(
        "/api/v1/namespaces/{}/configmaps/{}",
        app.namespace, grant.run
    );
    let cm = app.kube(reqwest::Method::GET, &path, None).await?;
    let clock = now();
    grant.check(&cm, &app.namespace, clock)?;
    grant.validate_flow(&event, &policy, id, clock)?;
    let patch = append(&cm, uid, &event)?;
    if let Some(ref change) = patch {
        app.kube(reqwest::Method::PATCH, &path, Some(change))
            .await?;
    }
    // Policy and receipt objects have separate revisions. Confirm both after a write.
    let stored = app.kube(reqwest::Method::GET, &path, None).await?;
    let (_, _, current) = load(app).await?;
    if stored["metadata"]["uid"] != uid || stored["data"][id] != event.to_string() {
        return Err(fail(409, "receipt readback mismatch"));
    }
    let receipt = grant.receipt(&stored, &app.namespace, &current, id, now())?;
    Ok(json!({"result":if patch.is_some(){"recorded"}else{"unchanged"},"receipt":receipt}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_rejects_extra_fields_and_invalid_or_oversize_ids() {
        let id = hash("fixture");
        for event in [
            json!({"flowID":id,"extra":"not accepted"}),
            json!({"flowID":"bad"}),
            json!({"flowID":id,"run":"x".repeat(2100)}),
        ] {
            assert!(read_event(event.to_string().as_bytes()).is_err());
        }
    }
    #[test]
    fn compare_and_swap_cannot_overwrite_a_flow_or_replace_store() {
        let id = hash("fixture");
        let e = json!({"flowID":id});
        let mut store = json!({"metadata":{"uid":"test","resourceVersion":"9"}});
        let patch = append(&store, "test", &e).unwrap().unwrap();
        assert_eq!(patch["metadata"], store["metadata"]);
        assert!(append(&store, "foreign", &e).is_err());
        store["data"] = patch["data"].clone();
        assert!(append(&store, "test", &e).unwrap().is_none());
        assert!(append(&store, "test", &json!({"flowID":id,"outcome":"dropped"})).is_err());
        for i in 0..63 {
            store["data"][hash(&i.to_string())] = json!("occupied")
        }
        assert!(append(&store, "test", &json!({"flowID":hash("new")})).is_err());
    }
}
