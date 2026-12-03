//! The Kubernetes cluster behind kubeconfig, for the /k8snodes window: which
//! nodes it has, the accelerators attached to them, what each is using, and
//! the pods placed on it. The cluster is read the way kubectl reads it — the
//! current context of `KUBECONFIG` or `~/.kube/config` — so no kubectl has to
//! be installed.
//!
//! This module is the seam: everything kube-rs touches stays in here, behind
//! the `k8s` cargo feature, and what crosses it are the plain types in
//! [`mod@crate::tui::k8sview`], which know nothing of Kubernetes.

#[cfg(feature = "k8s")]
pub use enabled::cluster;

/// Everything kube-rs needs is behind the feature; without it there is only
/// the question of whether it is there.
#[cfg(not(feature = "k8s"))]
pub mod disabled {
    /// Why there is no cluster to show: this build was made without the feature.
    pub const NOT_BUILT: &str = "this narsil was built without the k8s feature (--no-default-features): rebuild it to see cluster nodes";
}

#[cfg(feature = "k8s")]
mod enabled {
    use std::collections::BTreeMap;

    use http::Request as HttpRequest;
    use k8s_openapi::api::core::v1::{Node as KNode, Pod as KPod};
    use serde::Deserialize;

    use crate::tui::k8sview::{Accelerators, Cluster, Metrics, Node, Pod, Usage, fmt_mem, is_accelerator};

    /// The cluster's nodes and their accelerators, as kubeconfig's current
    /// context sees them. Nodes that say nothing of accelerators are still
    /// nodes; only the counts are asked of each.
    pub async fn cluster() -> anyhow::Result<Cluster> {
        // rustls will not choose between the crypto providers when two are in
        // the tree (reqwest brings aws-lc-rs, kube here uses ring), so ring is
        // put in as the process default before the client is built.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let client = kube::Client::try_from(kube::Config::infer().await?)?;
        nodes_of(&client).await
    }

    async fn nodes_of(client: &kube::Client) -> anyhow::Result<Cluster> {
        let context = current_context();
        let nodes: kube::Api<KNode> = kube::Api::all(client.clone());
        let pods: kube::Api<KPod> = kube::Api::all(client.clone());
        // The four reads are asked at once: the window reads again every few
        // seconds, and a remote cluster's round trips add up.
        //
        // Live usage is asked for apart from the rest because a cluster
        // without a metrics server must still show its nodes, saying only
        // that usage is not available. Pods this login may not list are the
        // same as none being shown, but each node says so rather than
        // looking empty.
        let all = kube::api::ListParams::default();
        let (listed, node_usage, listed_pods, pod_usage) = tokio::join!(
            nodes.list(&all),
            node_metrics(client),
            pods.list(&all),
            pod_metrics(client),
        );
        let listed = listed?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let by_node: Option<BTreeMap<String, Vec<Pod>>> = listed_pods.ok().map(|l| {
            let mut by_node: BTreeMap<String, Vec<Pod>> = BTreeMap::new();
            for p in l.items {
                // A pod not placed yet has no node to show it on.
                let Some(node) = p.spec.as_ref().and_then(|s| s.node_name.clone()) else { continue };
                let mut pod = pod_of(&p, now);
                pod.usage = pod_usage.get(&(pod.namespace.clone(), pod.name.clone())).copied();
                by_node.entry(node).or_default().push(pod);
            }
            by_node
        });

        let mut rows: Vec<Node> = listed
            .items
            .into_iter()
            .map(|n| {
                let name = n.metadata.name.clone().unwrap_or_default();
                let status = n.status.clone().unwrap_or_default();
                let quantities = |m: Option<BTreeMap<String, k8s_openapi::apimachinery::pkg::api::resource::Quantity>>| -> BTreeMap<String, String> {
                    m.unwrap_or_default().into_iter().map(|(k, q)| (k, q.0)).collect()
                };
                let capacity = quantities(status.capacity);
                let allocatable = quantities(status.allocatable);
                let accelerators = Accelerators::from_capacity(&capacity);
                let cpus = capacity.get("cpu").cloned().unwrap_or_default();
                let memory = fmt_mem(kib(capacity.get("memory").map(|s| s.as_str()).unwrap_or("")));
                // What the scheduler hands out: allocatable, or capacity where
                // the node does not say.
                let alloc = |key: &str| allocatable.get(key).or_else(|| capacity.get(key)).map(|s| s.as_str()).unwrap_or("");
                let cpu_alloc = quantity(alloc("cpu"));
                let memory_alloc = kib(alloc("memory"));
                // Allocatable as it reads best: sizes in their unit, and the
                // kinds there are none of left out.
                let allocatable_shown = allocatable
                    .iter()
                    .filter(|(_, v)| quantity(v) != 0.0)
                    .map(|(k, v)| {
                        let sized = k == "memory" || k == "ephemeral-storage" || k.starts_with("hugepages-");
                        (k.clone(), if sized { fmt_mem(kib(v)) } else { v.clone() })
                    })
                    .collect();
                let node_pods = by_node.as_ref().map(|b| b.get(&name).cloned().unwrap_or_default());
                // What the live pods on this node hold, by accelerator kind;
                // a finished pod has given its share back.
                let mut held: BTreeMap<String, i64> = BTreeMap::new();
                for p in node_pods.iter().flatten().filter(|p| p.is_live()) {
                    for (k, v) in &p.accelerators {
                        *held.entry(k.clone()).or_insert(0) += v;
                    }
                }
                let in_use = Accelerators { kinds: held.into_iter().map(|(k, v)| (k, v.to_string())).collect() };
                Node {
                    ready: is_ready(&n),
                    taints: taints_of(&n),
                    labels: labels_of(&n),
                    conditions: conditions_of(&n),
                    usage: node_usage.get(&name).copied(),
                    name,
                    accelerators,
                    cpus,
                    memory,
                    allocatable: allocatable_shown,
                    cpu_alloc,
                    memory_alloc,
                    in_use,
                    pods: node_pods,
                }
            })
            .collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Cluster {
            context,
            nodes: rows,
            metrics: if node_usage.is_empty() { Metrics::No } else { Metrics::Yes },
        })
    }

    #[derive(Deserialize)]
    struct Meta {
        name: String,
        #[serde(default)]
        namespace: String,
    }

    /// GET a path of the metrics API; None when the cluster does not answer
    /// it, which is a cluster without a metrics server, not a failure to read.
    async fn metrics_get<T: serde::de::DeserializeOwned>(client: &kube::Client, path: &str) -> Option<T> {
        let req = HttpRequest::get(path).body(vec![]).ok()?;
        client.request::<T>(req).await.ok()
    }

    /// Live CPU and memory per node, from the metrics server, by node name;
    /// empty when there is no metrics server.
    ///
    /// The metrics API's types are not in k8s-openapi, so they are asked for
    /// by path and read into what they are: a name and a usage map.
    async fn node_metrics(client: &kube::Client) -> BTreeMap<String, Usage> {
        #[derive(Deserialize)]
        struct List {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            metadata: Meta,
            usage: BTreeMap<String, String>,
        }
        let Some(list) = metrics_get::<List>(client, "/apis/metrics.k8s.io/v1beta1/nodes").await else {
            return BTreeMap::new();
        };
        list.items.into_iter().filter_map(|m| Some((m.metadata.name, usage_of(&m.usage)?))).collect()
    }

    /// Live CPU and memory per pod, summed over its containers, by
    /// (namespace, name); empty when there is no metrics server.
    async fn pod_metrics(client: &kube::Client) -> BTreeMap<(String, String), Usage> {
        #[derive(Deserialize)]
        struct List {
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            metadata: Meta,
            containers: Vec<Container>,
        }
        #[derive(Deserialize)]
        struct Container {
            usage: BTreeMap<String, String>,
        }
        let Some(list) = metrics_get::<List>(client, "/apis/metrics.k8s.io/v1beta1/pods").await else {
            return BTreeMap::new();
        };
        list.items
            .into_iter()
            .map(|p| {
                let usage = p.containers.iter().filter_map(|c| usage_of(&c.usage)).fold(Usage { cpu: 0.0, memory: 0 }, |a, u| Usage {
                    cpu: a.cpu + u.cpu,
                    memory: a.memory + u.memory,
                });
                ((p.metadata.namespace, p.metadata.name), usage)
            })
            .collect()
    }

    /// A usage from the strings the metrics server reports: "1237m", "5894Mi".
    fn usage_of(usage: &BTreeMap<String, String>) -> Option<Usage> {
        Some(Usage { cpu: quantity(usage.get("cpu")?), memory: kib(usage.get("memory")?) })
    }

    /// A pod as the window shows it: what it asked for, how it stands, how old.
    fn pod_of(p: &KPod, now: i64) -> Pod {
        let spec = p.spec.as_ref();
        let status = p.status.as_ref();
        let mut cpu_asked = 0.0;
        let mut memory_asked = 0;
        let mut accelerators: BTreeMap<String, i64> = BTreeMap::new();
        for c in spec.map(|s| s.containers.as_slice()).unwrap_or(&[]) {
            let Some(res) = c.resources.as_ref() else { continue };
            // What a container asks for is its requests; where a kind is only
            // limited, the API server takes the limit as the request.
            let mut asked: BTreeMap<&String, &str> = BTreeMap::new();
            for (k, q) in res.limits.iter().flatten() {
                asked.insert(k, &q.0);
            }
            for (k, q) in res.requests.iter().flatten() {
                asked.insert(k, &q.0);
            }
            for (kind, q) in asked {
                match kind.as_str() {
                    "cpu" => cpu_asked += quantity(q),
                    "memory" => memory_asked += kib(q),
                    k if is_accelerator(k) => *accelerators.entry(kind.clone()).or_insert(0) += quantity(q) as i64,
                    _ => {}
                }
            }
        }
        let statuses = status.and_then(|s| s.container_statuses.as_deref()).unwrap_or(&[]);
        let total = spec.map(|s| s.containers.len()).unwrap_or(statuses.len()) as i64;
        Pod {
            name: p.metadata.name.clone().unwrap_or_default(),
            namespace: p.metadata.namespace.clone().unwrap_or_default(),
            phase: status.and_then(|s| s.phase.clone()).unwrap_or_else(|| "Unknown".into()),
            status: status_of(p),
            ready: (statuses.iter().filter(|c| c.ready).count() as i64, total),
            restarts: statuses.iter().map(|c| c.restart_count as i64).sum(),
            cpu_asked,
            memory_asked,
            accelerators,
            age: p.metadata.creation_timestamp.as_ref().map(|t| now - t.0.as_second()),
            usage: None,
        }
    }

    /// What kubectl prints in STATUS: a pod being deleted is Terminating; a
    /// reason the pod or one of its containers gives (Evicted,
    /// CrashLoopBackOff, ImagePullBackOff, OOMKilled) says more than the
    /// phase; otherwise the phase.
    fn status_of(p: &KPod) -> String {
        if p.metadata.deletion_timestamp.is_some() {
            return "Terminating".into();
        }
        let Some(status) = p.status.as_ref() else { return "Unknown".into() };
        if let Some(reason) = &status.reason {
            return reason.clone();
        }
        let containers = status.container_statuses.as_deref().unwrap_or(&[]);
        let init = status.init_container_statuses.as_deref().unwrap_or(&[]);
        // An init container still to finish holds the pod back.
        let inits_done = init.iter().filter(|c| c.state.as_ref().and_then(|s| s.terminated.as_ref()).is_some_and(|t| t.exit_code == 0)).count();
        if inits_done < init.len() {
            let waiting = init.iter().find_map(|c| c.state.as_ref()?.waiting.as_ref()?.reason.clone());
            return match waiting {
                Some(r) if r != "PodInitializing" => format!("Init:{r}"),
                _ => format!("Init:{inits_done}/{}", init.len()),
            };
        }
        for c in containers {
            let Some(state) = &c.state else { continue };
            if let Some(r) = state.waiting.as_ref().and_then(|w| w.reason.clone()) {
                return r;
            }
            if let Some(r) = state.terminated.as_ref().and_then(|t| t.reason.clone()) {
                return r;
            }
        }
        status.phase.clone().unwrap_or_else(|| "Unknown".into())
    }

    /// A Kubernetes quantity in its base unit: "1237m" → 1.237,
    /// "1178050843n" → 1.178, "5894Mi" → 6180306944, "2G" → 2e9.
    fn quantity(raw: &str) -> f64 {
        const SUFFIXES: [(&str, f64); 13] = [
            ("Ki", 1024.0),
            ("Mi", 1048576.0),
            ("Gi", 1073741824.0),
            ("Ti", 1099511627776.0),
            ("Pi", 1125899906842624.0),
            ("Ei", 1152921504606846976.0),
            ("n", 1e-9),
            ("u", 1e-6),
            ("m", 1e-3),
            ("k", 1e3),
            ("M", 1e6),
            ("G", 1e9),
            ("T", 1e12),
        ];
        let raw = raw.trim();
        for (suffix, mult) in SUFFIXES {
            if let Some(num) = raw.strip_suffix(suffix) {
                return num.parse::<f64>().map(|n| n * mult).unwrap_or(0.0);
            }
        }
        // P and E (decimal) are rare enough to fall here; a plain or
        // exponent number parses as it is.
        raw.parse::<f64>().unwrap_or(0.0)
    }

    /// KiB from a Kubernetes quantity: "5894Mi" → 6035456, "1Ki" → 1, "2048" → 2.
    fn kib(raw: &str) -> i64 {
        (quantity(raw) / 1024.0).round() as i64
    }

    /// The context kubeconfig is on, if it says one.
    fn current_context() -> Option<String> {
        kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context)
    }

    /// A node is ready when its Ready condition says so.
    fn is_ready(n: &KNode) -> bool {
        n.status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|cs| cs.iter().find(|c| c.type_ == "Ready"))
            .is_some_and(|c| c.status == "True")
    }

    /// The taints that keep ordinary work off this node, by name; for a GPU
    /// node that is often `nvidia.com/gpu`.
    fn taints_of(n: &KNode) -> Vec<String> {
        n.spec
            .as_ref()
            .and_then(|s| s.taints.as_ref())
            .map(|ts| ts.iter().map(|t| t.key.clone()).collect())
            .unwrap_or_default()
    }

    /// The conditions that hold, by their type: Ready, MemoryPressure, ...
    fn conditions_of(n: &KNode) -> Vec<String> {
        n.status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .map(|cs| cs.iter().filter(|c| c.status == "True").map(|c| c.type_.clone()).collect())
            .unwrap_or_default()
    }

    /// The labels worth reading, under plain names: `gpu.product` stands for
    /// `nvidia.com/gpu.product`, `driver` for the CUDA driver version.
    fn labels_of(n: &KNode) -> BTreeMap<String, String> {
        const WANTED: &[(&str, &str)] = &[
            ("gpu.product", "nvidia.com/gpu.product"),
            ("gpu.memory", "nvidia.com/gpu.memory"),
            ("driver", "nvidia.com/cuda.driver-version.full"),
            ("instance", "node.kubernetes.io/instance-type"),
            ("kernel", "feature.node.kubernetes.io/kernel-version.full"),
            ("os", "feature.node.kubernetes.io/system-os_release.ID"),
        ];
        let Some(labels) = n.metadata.labels.as_ref() else { return BTreeMap::new() };
        WANTED
            .iter()
            .filter_map(|(plain, full)| labels.get(*full).map(|v| (plain.to_string(), v.clone())))
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn quantities_read_in_every_unit_kubernetes_writes() {
            assert!((quantity("1237m") - 1.237).abs() < 1e-9);
            assert!((quantity("1178050843n") - 1.178050843).abs() < 1e-9);
            assert_eq!(quantity("2"), 2.0);
            assert_eq!(kib("5894Mi"), 6035456);
            assert_eq!(kib("1Ki"), 1);
            assert_eq!(kib("2048"), 2, "plain bytes");
            assert_eq!(kib("1G"), 976563, "decimal suffixes");
            assert_eq!(kib("131890340Ki"), 131890340);
            assert_eq!(quantity("1e3"), 1000.0);
        }

        fn pod(json: serde_json::Value) -> KPod {
            serde_json::from_value(json).unwrap()
        }

        #[test]
        fn a_pod_says_what_it_asked_for_and_how_it_stands() {
            let p = pod(serde_json::json!({
                "metadata": {"name": "trainer", "namespace": "ml", "creationTimestamp": "2026-12-01T00:00:00Z"},
                "spec": {"nodeName": "gpu-a", "containers": [
                    {"name": "a", "resources": {"requests": {"cpu": "500m", "memory": "1Gi"}, "limits": {"nvidia.com/gpu": "2"}}},
                    {"name": "b", "resources": {"requests": {"cpu": "1", "hugepages-2Mi": "4Mi"}}}
                ]},
                "status": {"phase": "Running", "containerStatuses": [
                    {"name": "a", "ready": true, "restartCount": 3, "image": "", "imageID": "", "state": {"running": {}}},
                    {"name": "b", "ready": false, "restartCount": 2, "image": "", "imageID": "",
                     "state": {"waiting": {"reason": "CrashLoopBackOff"}}}
                ]}
            }));
            let now = "2026-12-01T01:00:00Z".parse::<k8s_openapi::jiff::Timestamp>().unwrap().as_second(); // an hour after it was made
            let shown = pod_of(&p, now);
            assert_eq!(shown.cpu_asked, 1.5);
            assert_eq!(shown.memory_asked, 1024 * 1024);
            assert_eq!(shown.accelerators, BTreeMap::from([("nvidia.com/gpu".to_string(), 2)]), "limited only is asked; hugepages are not hardware");
            assert_eq!(shown.restarts, 5);
            assert_eq!(shown.ready, (1, 2));
            assert_eq!(shown.status, "CrashLoopBackOff");
            assert_eq!(shown.phase, "Running");
            assert_eq!(shown.age, Some(3600));
        }

        #[test]
        fn status_reads_like_kubectl() {
            let deleting = pod(serde_json::json!({"metadata": {"name": "x", "deletionTimestamp": "2026-12-01T00:00:00Z"}, "status": {"phase": "Running"}}));
            assert_eq!(status_of(&deleting), "Terminating");
            let evicted = pod(serde_json::json!({"metadata": {"name": "x"}, "status": {"phase": "Failed", "reason": "Evicted"}}));
            assert_eq!(status_of(&evicted), "Evicted");
            let init = pod(serde_json::json!({"metadata": {"name": "x"}, "status": {"phase": "Pending", "initContainerStatuses": [
                {"name": "i", "ready": false, "restartCount": 0, "image": "", "imageID": "", "state": {"running": {}}}
            ]}}));
            assert_eq!(status_of(&init), "Init:0/1");
            let fine = pod(serde_json::json!({"metadata": {"name": "x"}, "status": {"phase": "Running"}}));
            assert_eq!(status_of(&fine), "Running");
        }
    }
}
