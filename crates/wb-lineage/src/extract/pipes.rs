//! ClickPipe nodes: `Ingests` from the source endpoint and to each destination table.

use std::collections::BTreeMap;

use super::{Builder, new_node};
use crate::engines::{self, Endpoint};
use crate::ids;
use crate::model::{ClickPipeRow, EdgeKind, NodeKind, NodeState};
use crate::sql;

impl Builder<'_> {
    pub(super) fn clickpipes(&mut self) {
        for pipe in self.pipes.clone() {
            self.pipe(&pipe);
        }
    }

    /// `p:<id>` with `Ingests` from its source endpoint and to each destination table.
    fn pipe(&mut self, pipe: &ClickPipeRow) {
        let key = pipe
            .id
            .as_deref()
            .or(pipe.name.as_deref())
            .filter(|k| !k.is_empty())
            .unwrap_or("unknown");
        let id = ids::pipe(key);
        let mut node = new_node(
            id.clone(),
            NodeKind::ClickPipe,
            None,
            pipe.name.as_deref().unwrap_or(key),
        );
        node.state = pipe_state(pipe.state.as_deref().unwrap_or_default());
        if let Some(state) = &pipe.state {
            node.detail.insert("pipe_state", state.clone());
        }
        let source = pipe.source.clone().unwrap_or_default();
        let mut endpoints = Vec::new();
        let mut mappings = Vec::new();
        if let Some(kafka) = &source.kafka {
            node.detail.insert("source", "kafka".into());
            let brokers = kafka.brokers.as_deref().unwrap_or_default();
            let group = kafka.consumer_group.as_deref().unwrap_or_default();
            for topic in kafka
                .topics
                .as_deref()
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
            {
                if !topic.is_empty() {
                    endpoints.push(engines::kafka(brokers, topic, group));
                }
            }
        }
        if let Some(storage) = &source.object_storage {
            let kind = storage
                .r#type
                .as_deref()
                .unwrap_or("s3")
                .to_ascii_lowercase();
            node.detail.insert("source", kind.clone());
            let location = storage
                .url
                .as_deref()
                .or(storage.path.as_deref())
                .unwrap_or_default();
            if kind.contains("azure") {
                let container = storage.azure_container_name.as_deref().unwrap_or_default();
                let path = storage.path.as_deref().unwrap_or_default();
                endpoints.extend(engines::endpoint(
                    "azureBlobStorage",
                    &[str_arg(""), str_arg(container), str_arg(path)],
                    &BTreeMap::new(),
                ));
            } else if !location.is_empty() {
                endpoints.push(engines::object(
                    if kind == "gcs" { "gcs" } else { "s3" },
                    location,
                ));
            }
        }
        for (scheme, database) in [("pg", &source.postgres), ("mysql", &source.mysql)] {
            if let Some(database) = database {
                node.detail.insert(
                    "source",
                    if scheme == "pg" {
                        "postgres".into()
                    } else {
                        "mysql".into()
                    },
                );
                let host = database
                    .host
                    .as_deref()
                    .map(ids::strip_userinfo)
                    .unwrap_or_default();
                let host = match database.port {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_string(),
                };
                let db = database.database.as_deref().unwrap_or_default();
                endpoints.push(Endpoint::named(
                    scheme,
                    format!("{host}/{db}"),
                    &[("host", &host), ("database", db)],
                ));
                mappings.extend(database.table_mappings.clone().unwrap_or_default());
            }
        }
        if let Some(mongo) = &source.mongodb {
            node.detail.insert("source", "mongodb".into());
            let host = mongo
                .uri
                .as_deref()
                .and_then(ids::parse_url)
                .map(|url| url.host)
                .unwrap_or_default();
            endpoints.push(Endpoint::named("mongo", host.clone(), &[("host", &host)]));
            mappings.extend(mongo.table_mappings.clone().unwrap_or_default());
        }
        if let Some(kinesis) = &source.kinesis {
            node.detail.insert("source", "kinesis".into());
            let region = kinesis.region.as_deref().unwrap_or_default();
            let stream = kinesis.stream_name.as_deref().unwrap_or_default();
            endpoints.push(Endpoint::named(
                "kinesis",
                format!("{region}/{stream}"),
                &[("topic", stream)],
            ));
        }
        if let Some(pubsub) = &source.pubsub {
            node.detail.insert("source", "pubsub".into());
            let project = pubsub.project_id.as_deref().unwrap_or_default();
            let topic = pubsub.topic.as_deref().unwrap_or_default();
            endpoints.push(Endpoint::named(
                "pubsub",
                format!("{project}/{topic}"),
                &[("topic", topic)],
            ));
        }
        self.nodes.entry(id.clone()).or_insert(node);
        for endpoint in endpoints {
            let source = self.endpoint(endpoint, NodeKind::Endpoint);
            self.edge(&source, &id, EdgeKind::Ingests, None);
        }
        let destination = pipe.destination.clone().unwrap_or_default();
        let dest_db = destination
            .database
            .as_deref()
            .filter(|db| !db.is_empty())
            .unwrap_or("default");
        // CDC pipes: one `Ingests` per table mapping; others: the destination table.
        let mut targets: Vec<(String, String)> = mappings
            .iter()
            .filter_map(|mapping| mapping.target_table.as_deref().filter(|t| !t.is_empty()))
            .map(|target| match target.split_once('.') {
                Some((db, table)) if !db.is_empty() && !table.is_empty() => {
                    (db.to_string(), table.to_string())
                }
                _ => (dest_db.to_string(), target.to_string()),
            })
            .collect();
        if targets.is_empty()
            && let Some(table) = destination.table.as_deref().filter(|t| !t.is_empty())
        {
            targets.push((dest_db.to_string(), table.to_string()));
        }
        targets.sort();
        targets.dedup();
        for (database, table) in targets {
            let target = self.resolve(&database, &table, &id);
            self.edge(&id, &target, EdgeKind::Ingests, None);
        }
    }
}

fn str_arg(text: &str) -> sql::Arg {
    sql::Arg::Str(text.to_string())
}

/// A ClickPipe's state in the one lowercase vocabulary the map and lineage both show (FU-19):
/// `running`, `paused`, `stopped`, `failed`, `provisioning`, or the raw state lowercased.
pub fn pipe_state_word(state: &str) -> String {
    match state {
        "Running" | "Completed" => "running".into(),
        "Paused" | "Pausing" => "paused".into(),
        "Stopped" | "Stopping" => "stopped".into(),
        "Failed" | "InternalError" | "Degraded" => "failed".into(),
        "Provisioning" | "Setup" | "Snapshot" | "Modifying" | "Resync" => "provisioning".into(),
        other => other.to_lowercase(),
    }
}

fn pipe_state(state: &str) -> NodeState {
    match state {
        "Running" | "Completed" => NodeState::Ok,
        "Provisioning" | "Setup" | "Snapshot" | "Modifying" | "Resync" => NodeState::Loading,
        "Stopped" | "Stopping" | "Paused" | "Pausing" => NodeState::Paused,
        "Failed" | "InternalError" | "Degraded" => NodeState::Failed {
            message: format!("ClickPipe {state}"),
        },
        _ => NodeState::Unknown,
    }
}
