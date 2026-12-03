//! The Kubernetes cluster behind kubeconfig, for the /k8snodes window: which
//! nodes it has, and the accelerators attached to them. The cluster is read
//! the way kubectl reads it — the current context of `KUBECONFIG` or
//! `~/.kube/config` — so no kubectl has to be installed.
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

    use crate::tui::k8sview::{Accelerators, Cluster, Node};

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
        let nodes: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(client.clone());
        let listed = nodes.list(&Default::default()).await?;
        let rows: Vec<Node> = listed
            .items
            .into_iter()
            .map(|n| {
                let name = n.metadata.name.clone().unwrap_or_default();
                let status = n.status.clone().unwrap_or_default();
                let capacity = status.capacity.clone().unwrap_or_default();
                let capacity: BTreeMap<String, String> =
                    capacity.into_iter().map(|(k, q)| (k, q.0)).collect();
                let accelerators = Accelerators::from_capacity(&capacity);
                let cpus = capacity.get("cpu").cloned().unwrap_or_default();
                let memory = capacity.get("memory").cloned().unwrap_or_default();
                let ready = is_ready(&n);
                let taints = taints_of(&n);
                Node { name, accelerators, cpus, memory, ready, taints }
            })
            .collect();
        Ok(Cluster { context, nodes: rows })
    }

    /// The context kubeconfig is on, and the file it came from, if there is one.
    fn current_context() -> Option<String> {
        kube::config::Kubeconfig::read()
            .ok()
            .and_then(|k| k.current_context)
    }

    /// A node is ready when its Ready condition says so.
    fn is_ready(n: &k8s_openapi::api::core::v1::Node) -> bool {
        n.status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|cs| cs.iter().find(|c| c.type_ == "Ready"))
            .is_some_and(|c| c.status == "True")
    }

    /// The taints that keep ordinary work off this node, by name; for a GPU
    /// node that is often `nvidia.com/gpu`.
    fn taints_of(n: &k8s_openapi::api::core::v1::Node) -> Vec<String> {
        n.spec
            .as_ref()
            .and_then(|s| s.taints.as_ref())
            .map(|ts| ts.iter().map(|t| t.key.clone()).collect())
            .unwrap_or_default()
    }
}
