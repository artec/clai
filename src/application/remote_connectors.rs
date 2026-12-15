//! 连接器状态只读投影。只读已经保存的设置，不启动进程，不连接，不调用工具列表。
//! 没有把握的状态写成「还没检查」，不把命令、地址、环境变量或本机路径发出去。

use super::super::TrustedProjectApplication;
use super::super::dto::McpStatusDto;
use crate::mcp::manage::McpManaged;
use atlink_core::wire::ext::{
    CONNECTOR_GET, CONNECTOR_LIST, ConnectorGetRequest, ConnectorListRequest,
    reject_outbound_secrets,
};
use serde_json::{Value, json};
use std::path::Path;

const DENIED: (i64, &str) = (403, "connector_denied");
const INVALID: (i64, &str) = (400, "invalid_connector");
const MISSING: (i64, &str) = (404, "connector_not_found");
const UNAVAILABLE: (i64, &str) = (503, "connector_unavailable");

pub(crate) trait StatusSource {
    fn load(&self) -> Result<Value, String>;
    #[cfg(test)]
    fn probe(&self) -> Result<(), String> {
        Ok(())
    }
}

impl TrustedProjectApplication {
    pub(crate) fn remote_connectors(
        &self,
        live: bool,
        method: &str,
        request: &Value,
    ) -> Result<Value, (i64, &'static str)> {
        let source = DiskSource {
            storage: self.host_storage.root(),
            project: self.project.root(),
        };
        handle(live, method, request, &source, None)
    }
}

struct DiskSource<'a> {
    storage: &'a Path,
    project: &'a Path,
}

impl StatusSource for DiskSource<'_> {
    fn load(&self) -> Result<Value, String> {
        McpManaged::list(self.storage, self.project)
    }

    #[cfg(test)]
    fn probe(&self) -> Result<(), String> {
        Err("连接器状态页不会试连".into())
    }
}

pub(crate) fn handle(
    live: bool,
    method: &str,
    request: &Value,
    source: &impl StatusSource,
    known: Option<&McpStatusDto>,
) -> Result<Value, (i64, &'static str)> {
    if !live {
        return Err(DENIED);
    }
    let rows = project_rows(source, known)?;
    let value = match method {
        CONNECTOR_LIST => listed(request, rows)?,
        CONNECTOR_GET => one(request, rows)?,
        _ => return Err((-32601, "unsupported_capability")),
    };
    reject_outbound_secrets(&value).map_err(|_| DENIED)?;
    Ok(value)
}

fn listed(request: &Value, rows: Vec<Value>) -> Result<Value, (i64, &'static str)> {
    let parsed: ConnectorListRequest =
        serde_json::from_value(request.clone()).map_err(|_| INVALID)?;
    if !parsed.valid() {
        return Err(INVALID);
    }
    Ok(json!({"projectId": parsed.project_id, "items": rows}))
}

fn one(request: &Value, rows: Vec<Value>) -> Result<Value, (i64, &'static str)> {
    let parsed: ConnectorGetRequest =
        serde_json::from_value(request.clone()).map_err(|_| INVALID)?;
    if !parsed.valid() {
        return Err(INVALID);
    }
    let item = rows
        .iter()
        .find(|row| row["name"] == parsed.name)
        .cloned()
        .ok_or(MISSING)?;
    Ok(json!({"projectId": parsed.project_id, "item": item}))
}

fn project_rows(
    source: &impl StatusSource,
    known: Option<&McpStatusDto>,
) -> Result<Vec<Value>, (i64, &'static str)> {
    let raw = source.load().map_err(|_| UNAVAILABLE)?;
    let mut rows = Vec::new();
    push_saved(&mut rows, &raw["user"], "user", &raw["project"], known);
    push_saved(&mut rows, &raw["project"], "project", &raw["user"], known);
    push_older(&mut rows, &raw["legacy"]);
    Ok(rows)
}

fn push_saved(
    rows: &mut Vec<Value>,
    entries: &Value,
    scope: &str,
    other: &Value,
    known: Option<&McpStatusDto>,
) {
    let Some(entries) = entries.as_array() else {
        return;
    };
    for entry in entries {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        if !atlink_core::wire::ext::valid_connector_name(name) {
            continue;
        }
        let same = other
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["name"] == name));
        let relation = match (scope, same) {
            ("user", false) => "inherited",
            ("user", true) => "shadowed",
            ("project", true) => "override",
            _ => "project",
        };
        rows.push(json!({
            "name": name,
            "scope": scope,
            "relation": relation,
            "enabled": entry["enabled"].as_bool(),
            "availability": availability(name, known),
            "transport": transport(entry["transport"].as_str()),
            "credentials": credentials(entry["has_credentials"].as_bool()),
        }));
    }
}

fn push_older(rows: &mut Vec<Value>, entries: &Value) {
    let Some(entries) = entries.as_array() else {
        return;
    };
    for entry in entries {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        rows.push(json!({
            "name": name,
            "relation": "older",
            "availability": "unknown",
            "transport": transport(entry["transport"].as_str()),
            "credentials": "unknown",
        }));
    }
}

fn transport(value: Option<&str>) -> &'static str {
    match value {
        Some("stdio") => "local",
        Some("http") => "remote",
        _ => "unknown",
    }
}

fn credentials(saved: Option<bool>) -> &'static str {
    match saved {
        Some(true) => "saved",
        Some(false) => "none",
        None => "unknown",
    }
}

fn availability(name: &str, known: Option<&McpStatusDto>) -> &'static str {
    match known {
        None => "unknown",
        Some(status) if status.servers.iter().any(|server| server.name == name) => "connected",
        Some(_) => "not_connected",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::host_tests::fixture;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting {
        probes: Arc<AtomicUsize>,
        body: Value,
    }

    impl StatusSource for Counting {
        fn load(&self) -> Result<Value, String> {
            Ok(self.body.clone())
        }

        fn probe(&self) -> Result<(), String> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            Err("down".into())
        }
    }

    #[test]
    fn open_refresh_and_resume_do_not_probe_or_leak_secrets() {
        let probes = Arc::new(AtomicUsize::new(0));
        let source = Counting {
            probes: Arc::clone(&probes),
            body: json!({
                "revision": "secret-hash",
                "project_root": "/Users/me/secret-project",
                "user": [{
                    "name": "docs",
                    "enabled": true,
                    "transport": "stdio",
                    "has_credentials": true,
                    "command": "canary-connector-command",
                    "env": {"TOKEN": "canary-connector-secret"}
                }],
                "project": [{
                    "name": "docs",
                    "enabled": false,
                    "transport": "http",
                    "has_credentials": true,
                    "url": "https://example.test/canary-connector-url"
                }],
                "legacy": [{"name": "old", "transport": "stdio", "source": "legacy"}]
            }),
        };
        assert!(source.probe().is_err());
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        probes.store(0, Ordering::SeqCst);
        let request = json!({"projectId": "desk"});
        for _ in 0..3 {
            let listed = handle(true, CONNECTOR_LIST, &request, &source, None).unwrap();
            let text = listed.to_string();
            assert!(!text.contains("canary-connector"));
            assert!(!text.contains("/Users/"));
            assert!(!text.contains("secret-hash"));
            assert_eq!(listed["items"][0]["availability"], "unknown");
            assert_eq!(listed["items"][0]["relation"], "shadowed");
            assert_eq!(listed["items"][1]["relation"], "override");
            assert_eq!(listed["items"][0]["credentials"], "saved");
        }
        assert_eq!(probes.load(Ordering::SeqCst), 0);
        let known = McpStatusDto {
            failures: vec!["/Users/me/crash".into()],
            ..McpStatusDto::default()
        };
        let with_status = handle(true, CONNECTOR_LIST, &request, &source, Some(&known)).unwrap();
        assert!(!with_status.to_string().contains("/Users/"));
        assert_eq!(with_status["items"][0]["availability"], "not_connected");
        assert!(handle(false, CONNECTOR_LIST, &request, &source, None).is_err());
        assert_eq!(probes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn saved_registry_is_listed_without_starting_the_command() {
        let (root, mut host, project, _) = fixture("e-connector");
        let storage = root.join("state");
        McpManaged::save(
            &storage,
            project.root(),
            "user",
            "docs",
            "missing",
            true,
            Some(json!({"command":"canary-connector-command","env":{"TOKEN":"canary-connector-secret"}})),
        )
        .unwrap();
        let app = host.attach(project).unwrap();
        let guard = app.lock().unwrap();
        let listed = guard
            .remote_connectors(true, CONNECTOR_LIST, &json!({"projectId":"desk"}))
            .unwrap();
        let text = listed.to_string();
        assert!(text.contains("docs"));
        assert!(!text.contains("canary-connector"));
        assert_eq!(listed["items"][0]["availability"], "unknown");
        assert_eq!(listed["items"][0]["credentials"], "saved");
        drop(guard);
        drop(app);
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }
}
