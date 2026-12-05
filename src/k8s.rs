//! The Kubernetes cluster behind kubeconfig, for the /kubenodes window: which
//! nodes it has, the accelerators attached to them, what each is using, and
//! the pods placed on it. The cluster is read the way kubectl reads it — the
//! current context of `KUBECONFIG` or `~/.kube/config` — so no kubectl has to
//! be installed; /kubeconfig chooses another context for narsil to read
//! through, and leaves the kubeconfig itself alone.
//!
//! This module is the seam: everything kube-rs touches stays in here, behind
//! the `k8s` cargo feature, and what crosses it are the plain types in
//! [`mod@crate::tui::k8sview`], which know nothing of Kubernetes.

/// Why the cluster could not be read, in a shape the UI can act on: a config
/// that could not be inferred means there is no cluster to show at all, so
/// the strip hides rather than complain, while any other failure is said.
#[cfg_attr(not(feature = "k8s"), allow(dead_code))]
#[derive(Debug)]
pub enum ReadError {
    /// There was no kubeconfig to infer (and no in-cluster config): nothing
    /// to show.
    NoConfig,
    /// Everything else: the config was read, but the cluster could not be.
    Other(anyhow::Error),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::NoConfig => write!(f, "no kubeconfig to infer"),
            ReadError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

/// The kubeconfig context narsil reads the cluster through, when one has
/// been chosen with /kubeconfig: its name, and the kubeconfig file it is in
/// when that is not the one kubectl would read.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub context: String,
    pub file: Option<std::path::PathBuf>,
}

/// What /kubeconfig is told to go back to whatever context the kubeconfig
/// itself is on, as kubectl does.
pub const AUTO: &str = "auto";

/// The context chosen, for every tab: None follows the kubeconfig.
static CHOSEN: std::sync::RwLock<Option<Choice>> = std::sync::RwLock::new(None);

pub fn chosen() -> Option<Choice> {
    CHOSEN.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg_attr(not(feature = "k8s"), allow(dead_code))]
pub fn choose(choice: Option<Choice>) {
    *CHOSEN.write().unwrap_or_else(|e| e.into_inner()) = choice;
}

/// The choice as it is written, offered and kept in config.toml: the
/// context's name, with `@file` after it when it is in a kubeconfig of its
/// own (by name alone for one in `~/.kube`), or `auto` for none.
pub fn label(choice: Option<&Choice>) -> String {
    let Some(choice) = choice else { return AUTO.to_string() };
    match &choice.file {
        None => choice.context.clone(),
        Some(file) => {
            let short = file.strip_prefix(kube_dir()).unwrap_or(file);
            format!("{}@{}", choice.context, short.display())
        }
    }
}

/// One context there is to choose, as the /kubeconfig window lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    /// As it is written after /kubeconfig, and kept.
    pub label: String,
    /// The address of the cluster it leads to, if its kubeconfig says one.
    pub server: String,
    /// The kubeconfig file it is in, home-relative.
    pub file: String,
}

/// Where kubeconfigs are kept.
fn kube_dir() -> std::path::PathBuf {
    crate::util::home().join(".kube")
}

#[cfg(feature = "k8s")]
pub use enabled::{agent_kubeconfig, cluster, listing, logs, own_context, resolve};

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
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use http::Request as HttpRequest;
    use k8s_openapi::api::core::v1::{Event as KEvent, Node as KNode, Pod as KPod};
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    use serde::Deserialize;

    use super::{Choice, Listed, ReadError};
    use crate::tui::k8sview::{
        Accelerators, Cluster, Container, Event, GpuStat, GpuStats, LogKey, Metrics, Node, NodeInfo, Pod, Taint, Usage, fmt_cores,
        fmt_mem, is_accelerator,
    };

    /// How long one node's DCGM exporter is given to answer before its GPUs
    /// are shown without telemetry: a hung exporter must not hold up the rest.
    const SCRAPE_WAIT: Duration = Duration::from_secs(3);

    /// How many lines of a pod's logs are read.
    const LOG_TAIL: i64 = 200;

    /// The kubeconfig files kubectl would read: those `KUBECONFIG` names, or `~/.kube/config`.
    fn standard_files() -> Vec<PathBuf> {
        match std::env::var_os("KUBECONFIG") {
            Some(v) if !v.is_empty() => std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect(),
            _ => vec![super::kube_dir().join("config")],
        }
    }

    /// The names of the contexts in one kubeconfig file; none if it is not one.
    fn contexts_of(file: &Path) -> Vec<String> {
        servers_of(file).into_iter().map(|(name, _)| name).collect()
    }

    /// The contexts in one kubeconfig file, each with the address of the
    /// cluster it leads to (empty if the file does not say); none if it is
    /// not a kubeconfig.
    fn servers_of(file: &Path) -> Vec<(String, String)> {
        let Ok(config) = kube::config::Kubeconfig::read_from(file) else { return Vec::new() };
        let server = |cluster: &str| config.clusters.iter().find(|c| c.name == cluster).and_then(|c| c.cluster.as_ref()).and_then(|c| c.server.clone());
        config
            .contexts
            .iter()
            .map(|c| (c.name.clone(), c.context.as_ref().and_then(|ctx| server(&ctx.cluster)).unwrap_or_default()))
            .collect()
    }

    /// A path as it is said to its owner: under home, from `~`.
    fn said(file: &Path) -> String {
        match file.strip_prefix(crate::util::home()) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => file.display().to_string(),
        }
    }

    /// Every context there is to choose, as it is written: those of the
    /// kubeconfig kubectl would read, by name, then those of the other
    /// kubeconfig files kept in `dir` (`~/.kube`), each as `context@file`.
    /// `kind export kubeconfig --kubeconfig ~/.kube/kind` makes such a file.
    #[cfg(test)]
    fn contexts_in(standard: &[PathBuf], dir: &Path) -> Vec<String> {
        listing_in(standard, dir).into_iter().map(|l| l.label).collect()
    }

    /// The same, each with where it leads and the file it is in.
    fn listing_in(standard: &[PathBuf], dir: &Path) -> Vec<Listed> {
        let mut out: Vec<Listed> = Vec::new();
        for file in standard {
            for (name, server) in servers_of(file) {
                // As kubectl merges them: the first file to name a context has it.
                if !out.iter().any(|l| l.label == name) {
                    out.push(Listed { label: name, server, file: said(file) });
                }
            }
        }
        let same = |a: &Path, b: &Path| a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b);
        let mut others: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            // Files only, and not the caches and locks kubectl keeps beside them, nor the
            // copies people leave of a kubeconfig before changing it.
            .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.') || is_backup(&n.to_string_lossy())))
            .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= 1 << 20))
            .filter(|p| !standard.iter().any(|s| same(s, p)))
            .collect();
        others.sort();
        for file in others {
            let short = file.strip_prefix(dir).unwrap_or(&file).display().to_string();
            out.extend(servers_of(&file).into_iter().map(|(name, server)| Listed { label: format!("{name}@{short}"), server, file: said(&file) }));
        }
        out
    }

    /// Whether a file's name says it is a copy kept of another: `config.bak`,
    /// `config.bak.1792676832`, `config.before-kind-20260908`, `config~`. Such
    /// a file is not offered, though it can still be chosen by naming it.
    fn is_backup(name: &str) -> bool {
        let name = name.to_lowercase();
        name.ends_with('~')
            || [".bak", ".backup", ".old", ".orig", ".before", ".save", ".prev", ".tmp", ".swp"].iter().any(|mark| {
                // The mark as a whole part of the name: `.bak`, `.bak.3`, `.before-x`, not `.oldtown`.
                name.match_indices(mark).any(|(at, _)| !name[at + mark.len()..].starts_with(|c: char| c.is_ascii_alphabetic()))
            })
    }

    /// The kubeconfig the agent's shell is given so that it is on the context
    /// `written` (as /kubeconfig keeps it): a copy of the kubeconfig that
    /// context is in, with it as the current one, kept in `dir` for narsil
    /// alone to read. None when nothing was chosen, and the shell is left
    /// with the kubeconfig it had. The copy is written afresh whenever what
    /// it would hold has changed, so it follows the kubeconfig it is made from.
    pub fn agent_kubeconfig(written: &str, dir: &Path) -> Result<Option<PathBuf>, String> {
        agent_kubeconfig_in(written, &standard_files(), &super::kube_dir(), dir)
    }

    fn agent_kubeconfig_in(written: &str, standard: &[PathBuf], kube: &Path, dir: &Path) -> Result<Option<PathBuf>, String> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let Some(choice) = resolve_in(written, standard, kube)? else { return Ok(None) };
        // Read as kubectl would: every file it names, merged, their own paths made whole.
        let mut merged: Option<kube::config::Kubeconfig> = None;
        for file in choice.file.as_ref().map_or(standard.to_vec(), |f| vec![f.clone()]) {
            let Ok(next) = kube::config::Kubeconfig::read_from(&file) else { continue };
            merged = Some(match merged {
                Some(have) => have.merge(next).map_err(|e| format!("{}: {e}", file.display()))?,
                None => next,
            });
        }
        let mut config = merged.ok_or_else(|| "there is no kubeconfig to read".to_string())?;
        config.current_context = Some(choice.context);
        // JSON is YAML: kubectl reads it as it reads any kubeconfig.
        let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        let path = dir.join("agent-kubeconfig.json");
        if std::fs::read_to_string(&path).is_ok_and(|have| have == text) {
            return Ok(Some(path));
        }
        // It holds what the kubeconfig holds, keys and tokens too: for its owner only, from
        // the moment it exists, and put in place whole.
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let fresh = dir.join(format!("agent-kubeconfig.{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&fresh);
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&fresh)
            .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
            .and_then(|()| std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o600)))
            .and_then(|()| std::fs::rename(&fresh, &path));
        match written {
            Ok(()) => Ok(Some(path)),
            Err(e) => {
                let _ = std::fs::remove_file(&fresh);
                Err(format!("{}: {e}", path.display()))
            }
        }
    }

    /// Every context there is to choose, with where each leads and the file it is in.
    pub fn listing() -> Vec<Listed> {
        listing_in(&standard_files(), &super::kube_dir())
    }

    /// The context the kubeconfig itself is on: what `auto` follows.
    pub fn own_context() -> Option<String> {
        kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context)
    }

    /// What `written` after /kubeconfig chooses: `auto` (or nothing) for
    /// the kubeconfig's own current context, a context of the kubeconfig
    /// kubectl would read by its name, one in another file as
    /// `context@file`, or a kubeconfig file alone for the context it is on.
    /// A file is looked for as written, then in `~/.kube`.
    pub fn resolve(written: &str) -> Result<Option<Choice>, String> {
        resolve_in(written, &standard_files(), &super::kube_dir())
    }

    fn resolve_in(written: &str, standard: &[PathBuf], dir: &Path) -> Result<Option<Choice>, String> {
        let written = written.trim();
        // A context's own name comes first, whatever it is: `auto`, or one with an @ in it.
        if standard.iter().flat_map(|file| contexts_of(file)).any(|name| name == written) {
            return Ok(Some(Choice { context: written.to_string(), file: None }));
        }
        if written.is_empty() || written == super::AUTO {
            return Ok(None);
        }
        let find = |name: &str| -> Option<PathBuf> {
            let given = crate::util::expand_tilde(name);
            [given.clone(), dir.join(&given)].into_iter().find(|p| !name.is_empty() && p.is_file())
        };
        if let Some((context, name)) = written.rsplit_once('@')
            && let Some(file) = find(name)
        {
            return match contexts_of(&file).iter().any(|c| c == context) {
                true => Ok(Some(Choice { context: context.to_string(), file: Some(file) })),
                false => Err(format!("there is no context {context:?} in {}", file.display())),
            };
        }
        if let Some(file) = find(written) {
            let config = kube::config::Kubeconfig::read_from(&file).map_err(|e| format!("{} is not a kubeconfig: {e}", file.display()))?;
            let only = (config.contexts.len() == 1).then(|| config.contexts[0].name.clone());
            return match config.current_context.or(only) {
                Some(context) => Ok(Some(Choice { context, file: Some(file) })),
                None => Err(format!("{} is on no context: say which, as context@{written}", file.display())),
            };
        }
        Err(format!("there is no context {written:?} in kubeconfig: /kubeconfig lists them"))
    }

    /// A client for the context chosen with /kubeconfig, or else for
    /// kubeconfig's current context.
    async fn client() -> anyhow::Result<kube::Client> {
        // rustls will not choose between the crypto providers when two are in
        // the tree (reqwest brings aws-lc-rs, kube here uses ring), so ring is
        // put in as the process default before the client is built.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let config = match super::chosen() {
            None => kube::Config::infer().await?,
            Some(choice) => {
                let kubeconfig = match &choice.file {
                    Some(file) => kube::config::Kubeconfig::read_from(file)?,
                    None => kube::config::Kubeconfig::read()?,
                };
                let options = kube::config::KubeConfigOptions { context: Some(choice.context), ..Default::default() };
                kube::Config::from_custom_kubeconfig(kubeconfig, &options).await?
            }
        };
        Ok(kube::Client::try_from(config)?)
    }

    /// The cluster's nodes and their accelerators, as kubeconfig's current
    /// context sees them, with all the window can find out besides. Only the
    /// node list must answer; every other source failing is said, not fatal.
    pub async fn cluster() -> Result<Cluster, ReadError> {
        let client = match client().await {
            Ok(c) => c,
            Err(e) if e.downcast_ref::<kube::config::InferConfigError>().is_some() => return Err(ReadError::NoConfig),
            Err(e) => return Err(ReadError::Other(e)),
        };
        nodes_of(&client).await.map_err(ReadError::Other)
    }

    /// The tail of one container's logs, a line an entry, with what a
    /// terminal would act on (colours, carriage returns) taken out.
    pub async fn logs(key: &LogKey) -> anyhow::Result<Vec<String>> {
        let pods: kube::Api<KPod> = kube::Api::namespaced(client().await?, &key.namespace);
        let lp = kube::api::LogParams { container: Some(key.container.clone()), tail_lines: Some(LOG_TAIL), ..Default::default() };
        let text = pods.logs(&key.pod, &lp).await?;
        Ok(text.lines().map(clean).collect())
    }

    /// A log line made safe to draw: escape sequences dropped, tabs opened
    /// out, other control characters taken away.
    fn clean(line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\u{1b}' => {
                    // CSI: ESC [ ... final byte in @..~
                    if chars.peek() == Some(&'[') {
                        chars.next();
                        for f in chars.by_ref() {
                            if ('@'..='~').contains(&f) {
                                break;
                            }
                        }
                    }
                }
                '\t' => out.push_str("    "),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    async fn nodes_of(client: &kube::Client) -> anyhow::Result<Cluster> {
        let context = current_context();
        let nodes: kube::Api<KNode> = kube::Api::all(client.clone());
        let pods: kube::Api<KPod> = kube::Api::all(client.clone());
        let events: kube::Api<KEvent> = kube::Api::all(client.clone());
        let all = kube::api::ListParams::default();
        let warnings = kube::api::ListParams::default().fields("type=Warning");
        // The reads are asked at once: the window reads again every few
        // seconds, and a remote cluster's round trips add up.
        //
        // Live usage is asked for apart from the rest because a cluster
        // without a metrics server must still show its nodes, saying only
        // that usage is not available. Pods or events this login may not
        // list are said to be missing rather than shown as none.
        let (listed, node_usage, listed_pods, pod_usage, listed_events) =
            tokio::join!(nodes.list(&all), node_metrics(client), pods.list(&all), pod_metrics(client), events.list(&warnings));
        let listed = listed?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);

        // Warnings by what they are about: (kind, namespace, name).
        let events_listed = listed_events.is_ok();
        let mut about: BTreeMap<(String, String, String), Vec<Event>> = BTreeMap::new();
        for e in listed_events.map(|l| l.items).unwrap_or_default() {
            let o = &e.involved_object;
            let key = (o.kind.clone().unwrap_or_default(), o.namespace.clone().unwrap_or_default(), o.name.clone().unwrap_or_default());
            about.entry(key).or_default().push(event_of(&e, now));
        }
        for list in about.values_mut() {
            list.sort_by_key(|e| e.age.unwrap_or(i64::MAX));
        }

        // The pods, placed by node or waiting for one; and the DCGM exporter
        // on each node, to ask what its GPUs are doing.
        let pods_listed = listed_pods.is_ok();
        let mut by_node: BTreeMap<String, Vec<Pod>> = BTreeMap::new();
        let mut pending: Vec<Pod> = Vec::new();
        let mut exporters: BTreeMap<String, (String, String, u16)> = BTreeMap::new();
        for p in listed_pods.map(|l| l.items).unwrap_or_default() {
            let mut pod = pod_of(&p, now);
            pod.usage = pod_usage.get(&pod.key_of()).copied();
            pod.events = about.get(&("Pod".to_string(), pod.namespace.clone(), pod.name.clone())).cloned().unwrap_or_default();
            match pod.node.clone() {
                Some(node) => {
                    if pod.name.contains("dcgm-exporter") && pod.phase == "Running" {
                        exporters.insert(node.clone(), (pod.namespace.clone(), pod.name.clone(), metrics_port(&p)));
                    }
                    by_node.entry(node).or_default().push(pod);
                }
                None if pod.is_live() => pending.push(pod),
                None => {}
            }
        }

        // GPU telemetry, every node's exporter at once, each given a few
        // seconds.
        let gpu_nodes: Vec<String> = listed
            .items
            .iter()
            .filter(|n| {
                n.status.as_ref().and_then(|s| s.capacity.as_ref()).is_some_and(|c| c.iter().any(|(k, q)| k.ends_with("/gpu") && q.0 != "0"))
            })
            .filter_map(|n| n.metadata.name.clone())
            .collect();
        let scrapes = futures_util::future::join_all(gpu_nodes.iter().map(|name| {
            let target = exporters.get(name).cloned();
            async move {
                let stats = match target {
                    _ if !pods_listed => GpuStats::Missing("pods could not be listed to find a dcgm-exporter".into()),
                    None => GpuStats::Missing("no dcgm-exporter runs on this node".into()),
                    Some((ns, pod, port)) => match tokio::time::timeout(SCRAPE_WAIT, scrape(client, &ns, &pod, port)).await {
                        Ok(Ok(stats)) if stats.is_empty() => GpuStats::Missing(format!("{ns}/{pod} reports no GPUs")),
                        Ok(Ok(stats)) => GpuStats::Found(stats),
                        Ok(Err(e)) => GpuStats::Missing(format!("{ns}/{pod} could not be read: {}", short_error(&e))),
                        Err(_) => GpuStats::Missing(format!("{ns}/{pod} did not answer in {}s", SCRAPE_WAIT.as_secs())),
                    },
                };
                (name.clone(), stats)
            }
        }))
        .await;
        let mut gpu_stats: BTreeMap<String, GpuStats> = scrapes.into_iter().collect();

        let mut rows: Vec<Node> = listed
            .items
            .into_iter()
            .map(|n| {
                let name = n.metadata.name.clone().unwrap_or_default();
                let status = n.status.clone().unwrap_or_default();
                let quantities = |m: Option<BTreeMap<String, Quantity>>| -> BTreeMap<String, String> {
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
                let pod_limit = quantity(alloc("pods")) as i64;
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
                let node_pods = pods_listed.then(|| by_node.get(&name).cloned().unwrap_or_default());
                // What the live pods on this node hold, by accelerator kind;
                // a finished pod has given its share back.
                let mut held: BTreeMap<String, i64> = BTreeMap::new();
                for p in node_pods.iter().flatten().filter(|p| p.is_live()) {
                    for (k, v) in &p.accelerators {
                        *held.entry(k.clone()).or_insert(0) += v;
                    }
                }
                let in_use = Accelerators { kinds: held.into_iter().map(|(k, v)| (k, v.to_string())).collect() };
                // Warnings on the node itself and on the pods on it, newest first.
                let mut events = about.get(&("Node".to_string(), String::new(), name.clone())).cloned().unwrap_or_default();
                events.extend(node_pods.iter().flatten().flat_map(|p| p.events.iter().cloned()));
                events.sort_by_key(|e| e.age.unwrap_or(i64::MAX));
                let info = status.node_info.as_ref();
                Node {
                    ready: is_ready(&n),
                    cordoned: n.spec.as_ref().and_then(|s| s.unschedulable).unwrap_or(false),
                    taints: taints_of(&n),
                    labels: labels_of(&n),
                    conditions: conditions_of(&n),
                    usage: node_usage.get(&name).copied(),
                    info: NodeInfo {
                        kubelet: info.map(|i| i.kubelet_version.clone()).unwrap_or_default(),
                        runtime: info.map(|i| i.container_runtime_version.clone()).unwrap_or_default(),
                        os_image: info.map(|i| i.os_image.clone()).unwrap_or_default(),
                        kernel: info.map(|i| i.kernel_version.clone()).unwrap_or_default(),
                        arch: info.map(|i| i.architecture.clone()).unwrap_or_default(),
                        address: status.addresses.iter().flatten().find(|a| a.type_ == "InternalIP").map(|a| a.address.clone()),
                        age: n.metadata.creation_timestamp.as_ref().map(|t| now - t.0.as_second()),
                        pod_limit,
                    },
                    gpus: gpu_stats.remove(&name).unwrap_or_default(),
                    events,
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
        pending.sort_by(|a, b| a.age.unwrap_or(i64::MAX).cmp(&b.age.unwrap_or(i64::MAX)));
        Ok(Cluster {
            context,
            nodes: rows,
            metrics: if node_usage.is_empty() { Metrics::No } else { Metrics::Yes },
            pending: pods_listed.then_some(pending),
            events_listed,
        })
    }

    /// The first line of an error, without the chain kube puts after it.
    fn short_error(e: &anyhow::Error) -> String {
        let s = format!("{e}");
        s.lines().next().unwrap_or("").chars().take(120).collect()
    }

    /// The port a DCGM exporter serves its metrics on: the container port
    /// named `metrics`, or 9400, the exporter's own default.
    fn metrics_port(p: &KPod) -> u16 {
        p.spec
            .iter()
            .flat_map(|s| s.containers.iter())
            .flat_map(|c| c.ports.iter().flatten())
            .find(|port| port.name.as_deref() == Some("metrics"))
            .and_then(|port| u16::try_from(port.container_port).ok())
            .unwrap_or(9400)
    }

    /// What a node's GPUs are doing, from its DCGM exporter, through the API
    /// server's pod proxy (so it works wherever kubectl does, given the
    /// `pods/proxy` permission).
    async fn scrape(client: &kube::Client, namespace: &str, pod: &str, port: u16) -> anyhow::Result<Vec<GpuStat>> {
        let path = format!("/api/v1/namespaces/{namespace}/pods/{pod}:{port}/proxy/metrics");
        let req = HttpRequest::get(path).body(vec![])?;
        let text = client.request_text(req).await?;
        Ok(parse_dcgm(&text))
    }

    /// GPUs from DCGM's Prometheus text: a GPU an entry, by its `gpu` label
    /// (and `GPU_I_ID` for a MIG instance), sorted by index.
    fn parse_dcgm(text: &str) -> Vec<GpuStat> {
        let mut gpus: BTreeMap<(u32, String), GpuStat> = BTreeMap::new();
        let mut engine: BTreeMap<(u32, String), f64> = BTreeMap::new();
        for line in text.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let Some((name, labels, value)) = sample(line) else { continue };
            let Some(gpu) = labels.get("gpu") else { continue };
            let mig = labels.get("GPU_I_ID").cloned().unwrap_or_default();
            let key = (gpu.parse::<u32>().unwrap_or(u32::MAX), mig.clone());
            let g = gpus.entry(key.clone()).or_insert_with(|| GpuStat {
                index: if mig.is_empty() { gpu.clone() } else { format!("{gpu}/{mig}") },
                model: labels.get("modelName").cloned().unwrap_or_default(),
                ..Default::default()
            });
            match name {
                "DCGM_FI_DEV_GPU_UTIL" => g.util = Some(value),
                "DCGM_FI_PROF_GR_ENGINE_ACTIVE" => {
                    engine.insert(key, value * 100.0);
                }
                "DCGM_FI_DEV_FB_USED" => g.mem_used = Some(value as i64),
                "DCGM_FI_DEV_FB_FREE" => g.mem_free = Some(value as i64),
                "DCGM_FI_DEV_GPU_TEMP" => g.temp = Some(value),
                "DCGM_FI_DEV_POWER_USAGE" => g.power = Some(value),
                "DCGM_FI_DEV_XID_ERRORS" => g.xid = Some(value as i64),
                _ => continue,
            }
            // The exporter names the pod a GPU is given to, where the kubelet
            // lets it; the names differ by version.
            let ns = labels.get("namespace").or_else(|| labels.get("exported_namespace"));
            let p = labels.get("pod").or_else(|| labels.get("exported_pod"));
            if let (Some(ns), Some(p)) = (ns, p)
                && !p.is_empty()
            {
                g.pod = Some((ns.clone(), p.clone()));
            }
        }
        // Where the exporter has only the profiling field for how busy, that.
        for (key, util) in engine {
            if let Some(g) = gpus.get_mut(&key)
                && g.util.is_none()
            {
                g.util = Some(util);
            }
        }
        gpus.into_values().collect()
    }

    /// One Prometheus sample line: `name{a="b",c="d"} 1.5`.
    fn sample(line: &str) -> Option<(&str, BTreeMap<String, String>, f64)> {
        let (head, value) = match line.find('{') {
            Some(_) => {
                let close = line.rfind('}')?;
                (&line[..close + 1], line[close + 1..].trim())
            }
            None => line.split_once(' ')?,
        };
        let value: f64 = value.split_whitespace().next()?.parse().ok()?;
        let Some(open) = head.find('{') else { return Some((head.trim(), BTreeMap::new(), value)) };
        let name = &head[..open];
        let body = &head[open + 1..head.len() - 1];
        let mut labels = BTreeMap::new();
        let mut chars = body.chars().peekable();
        loop {
            let key: String = chars.by_ref().take_while(|c| *c != '=').collect::<String>().trim_start_matches(',').trim().to_string();
            if key.is_empty() {
                break;
            }
            if chars.next() != Some('"') {
                break;
            }
            let mut val = String::new();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => match chars.next() {
                        Some('n') => val.push('\n'),
                        Some(o) => val.push(o),
                        None => break,
                    },
                    '"' => break,
                    c => val.push(c),
                }
            }
            labels.insert(key, val);
        }
        Some((name, labels, value))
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
                let usage = p.containers.iter().filter_map(|c| usage_of(&c.usage)).fold(Usage::default(), |a, u| Usage {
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

    trait KeyOf {
        fn key_of(&self) -> (String, String);
    }

    impl KeyOf for Pod {
        fn key_of(&self) -> (String, String) {
            (self.namespace.clone(), self.name.clone())
        }
    }

    /// A warning as the window shows it.
    fn event_of(e: &KEvent, now: i64) -> Event {
        let o = &e.involved_object;
        let object = match (&o.namespace, &o.name) {
            (Some(ns), Some(n)) if !ns.is_empty() => format!("{} {ns}/{n}", o.kind.as_deref().unwrap_or("")),
            (_, n) => format!("{} {}", o.kind.as_deref().unwrap_or(""), n.as_deref().unwrap_or("")),
        };
        let at = e
            .last_timestamp
            .as_ref()
            .map(|t| t.0.as_second())
            .or_else(|| e.event_time.as_ref().map(|t| t.0.as_second()))
            .or_else(|| e.metadata.creation_timestamp.as_ref().map(|t| t.0.as_second()));
        Event {
            object,
            reason: e.reason.clone().unwrap_or_default(),
            message: e.message.clone().unwrap_or_default(),
            count: e.count.unwrap_or(1) as i64,
            age: at.map(|at| now - at),
        }
    }

    /// Resources as they read: `cpu 500m · memory 1.0Gi · nvidia.com/gpu 2`.
    fn resources(m: Option<&BTreeMap<String, Quantity>>) -> String {
        m.into_iter()
            .flatten()
            .map(|(k, q)| match k.as_str() {
                "cpu" => format!("cpu {}", fmt_cores(quantity(&q.0))),
                "memory" | "ephemeral-storage" => format!("{k} {}", fmt_mem(kib(&q.0))),
                _ => format!("{k} {}", q.0),
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// What made a pod: its controlling owner, with a ReplicaSet's
    /// Deployment named instead, the way people think of it.
    fn owner_of(p: &KPod) -> Option<String> {
        let owner = p.metadata.owner_references.as_ref()?.iter().find(|o| o.controller == Some(true))?;
        if owner.kind == "ReplicaSet"
            && let Some(hash) = p.metadata.labels.as_ref().and_then(|l| l.get("pod-template-hash"))
            && let Some(deployment) = owner.name.strip_suffix(&format!("-{hash}"))
        {
            return Some(format!("Deployment/{deployment}"));
        }
        Some(format!("{}/{}", owner.kind, owner.name))
    }

    /// A pod as the window shows it: what it asked for, how it stands, how
    /// old, what made it, and its containers.
    fn pod_of(p: &KPod, now: i64) -> Pod {
        let spec = p.spec.as_ref();
        let status = p.status.as_ref();
        let mut cpu_asked = 0.0;
        let mut memory_asked = 0;
        let mut accelerators: BTreeMap<String, i64> = BTreeMap::new();
        let statuses = status.and_then(|s| s.container_statuses.as_deref()).unwrap_or(&[]);
        let mut containers = Vec::new();
        for c in spec.map(|s| s.containers.as_slice()).unwrap_or(&[]) {
            let res = c.resources.as_ref();
            // What a container asks for is its requests; where a kind is only
            // limited, the API server takes the limit as the request.
            let mut asked: BTreeMap<&String, &str> = BTreeMap::new();
            for (k, q) in res.and_then(|r| r.limits.as_ref()).into_iter().flatten() {
                asked.insert(k, &q.0);
            }
            for (k, q) in res.and_then(|r| r.requests.as_ref()).into_iter().flatten() {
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
            let st = statuses.iter().find(|s| s.name == c.name);
            let ended = |t: &k8s_openapi::api::core::v1::ContainerStateTerminated| {
                format!("{} (exit {})", t.reason.as_deref().unwrap_or("ended"), t.exit_code)
            };
            let state = match st.and_then(|s| s.state.as_ref()) {
                Some(s) if s.running.is_some() => "running".to_string(),
                Some(s) if s.waiting.is_some() => format!("waiting: {}", s.waiting.as_ref().and_then(|w| w.reason.clone()).unwrap_or_default()),
                Some(s) if s.terminated.is_some() => format!("terminated: {}", s.terminated.as_ref().map(ended).unwrap_or_default()),
                _ => "not started".to_string(),
            };
            containers.push(Container {
                name: c.name.clone(),
                image: c.image.clone().unwrap_or_default(),
                ready: st.is_some_and(|s| s.ready),
                restarts: st.map(|s| s.restart_count as i64).unwrap_or(0),
                state,
                last: st.and_then(|s| s.last_state.as_ref()).and_then(|l| l.terminated.as_ref()).map(ended),
                requests: resources(res.and_then(|r| r.requests.as_ref())),
                limits: resources(res.and_then(|r| r.limits.as_ref())),
            });
        }
        let total = spec.map(|s| s.containers.len()).unwrap_or(statuses.len()) as i64;
        // Why it is not running: the scheduler's word, when it has one.
        let unscheduled = status.and_then(|s| s.conditions.as_ref()).and_then(|cs| cs.iter().find(|c| c.type_ == "PodScheduled" && c.status == "False"));
        let message = unscheduled.and_then(|c| c.message.clone()).or_else(|| status.and_then(|s| s.message.clone()));
        let mut shown = status_of(p);
        if shown == "Pending"
            && let Some(reason) = unscheduled.and_then(|c| c.reason.clone())
        {
            shown = reason;
        }
        Pod {
            name: p.metadata.name.clone().unwrap_or_default(),
            namespace: p.metadata.namespace.clone().unwrap_or_default(),
            phase: status.and_then(|s| s.phase.clone()).unwrap_or_else(|| "Unknown".into()),
            status: shown,
            ready: (statuses.iter().filter(|c| c.ready).count() as i64, total),
            restarts: statuses.iter().map(|c| c.restart_count as i64).sum(),
            cpu_asked,
            memory_asked,
            accelerators,
            age: p.metadata.creation_timestamp.as_ref().map(|t| now - t.0.as_second()),
            usage: None,
            qos: status.and_then(|s| s.qos_class.clone()).unwrap_or_default(),
            owner: owner_of(p),
            node: spec.and_then(|s| s.node_name.clone()),
            message,
            containers,
            events: Vec::new(),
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

    /// The context the cluster is read through: the one chosen, or else the
    /// one kubeconfig is on, if it says one.
    fn current_context() -> Option<String> {
        match super::chosen() {
            Some(choice) => Some(choice.context),
            None => kube::config::Kubeconfig::read().ok().and_then(|k| k.current_context),
        }
    }

    /// A node is ready when its Ready condition says so.
    fn is_ready(n: &KNode) -> bool {
        n.status
            .as_ref()
            .and_then(|s| s.conditions.as_ref())
            .and_then(|cs| cs.iter().find(|c| c.type_ == "Ready"))
            .is_some_and(|c| c.status == "True")
    }

    /// The taints that keep work off this node; for a GPU node that is often
    /// `nvidia.com/gpu`.
    fn taints_of(n: &KNode) -> Vec<Taint> {
        n.spec
            .as_ref()
            .and_then(|s| s.taints.as_ref())
            .map(|ts| ts.iter().map(|t| Taint { key: t.key.clone(), value: t.value.clone(), effect: t.effect.clone() }).collect())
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
            ("gpu.count", "nvidia.com/gpu.count"),
            ("gpu.family", "nvidia.com/gpu.family"),
            ("mig.strategy", "nvidia.com/mig.strategy"),
            ("mig.state", "nvidia.com/mig.config.state"),
            ("driver", "nvidia.com/cuda.driver-version.full"),
            ("instance", "node.kubernetes.io/instance-type"),
            ("zone", "topology.kubernetes.io/zone"),
            ("region", "topology.kubernetes.io/region"),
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

        /// A kubeconfig with these contexts, on the first unless `current` names another.
        fn kubeconfig(file: &Path, contexts: &[&str], current: Option<&str>) {
            let mut text = String::from("apiVersion: v1\nkind: Config\nclusters:\n");
            for c in contexts {
                text.push_str(&format!("- name: {c}\n  cluster:\n    server: https://{c}.example:6443\n"));
            }
            text.push_str("users:\n- name: me\n  user: {}\ncontexts:\n");
            for c in contexts {
                text.push_str(&format!("- name: {c}\n  context:\n    cluster: {c}\n    user: me\n"));
            }
            if let Some(current) = current {
                text.push_str(&format!("current-context: {current}\n"));
            }
            std::fs::write(file, text).unwrap();
        }

        #[test]
        fn contexts_are_offered_from_kubeconfig_and_the_files_beside_it() {
            let dir = std::env::temp_dir().join(format!("narsil-kube-{}-{}", std::process::id(), crate::util::new_id()));
            std::fs::create_dir_all(dir.join("cache")).unwrap();
            let config = dir.join("config");
            kubeconfig(&config, &["prod", "admin@staging"], Some("prod"));
            kubeconfig(&dir.join("kind"), &["kind-dev", "kind-ci"], None);
            kubeconfig(&dir.join("lab.yaml"), &["lab"], None);
            std::fs::write(dir.join("notes.txt"), "not a kubeconfig").unwrap();
            std::fs::write(dir.join(".lock"), "").unwrap();
            let standard = vec![config.clone()];

            // kubectl's own first, by name; then each other file's, saying which file.
            assert_eq!(contexts_in(&standard, &dir), vec!["prod", "admin@staging", "kind-dev@kind", "kind-ci@kind", "lab@lab.yaml"]);
            let listed = listing_in(&standard, &dir);
            assert_eq!(listed[0].server, "https://prod.example:6443", "where it leads");
            assert!(listed[0].file.ends_with("/config") && listed[2].file.ends_with("/kind"), "{listed:?}");
            // With KUBECONFIG naming two files, both are kubectl's own and neither is listed again.
            let both = vec![config.clone(), dir.join("kind")];
            assert_eq!(contexts_in(&both, &dir), vec!["prod", "admin@staging", "kind-dev", "kind-ci", "lab@lab.yaml"]);
            assert!(contexts_in(&[dir.join("nowhere")], &dir.join("nowhere")).is_empty());

            let choice = |context: &str, file: Option<&str>| Some(Choice { context: context.into(), file: file.map(|f| dir.join(f)) });
            let resolve = |written: &str| resolve_in(written, &standard, &dir);
            assert_eq!(resolve("prod"), Ok(choice("prod", None)));
            assert_eq!(resolve("admin@staging"), Ok(choice("admin@staging", None)), "a context's own name, @ and all");
            assert_eq!(resolve("kind-dev@kind"), Ok(choice("kind-dev", Some("kind"))));
            assert_eq!(resolve(&format!("kind-ci@{}", dir.join("kind").display())), Ok(choice("kind-ci", Some("kind"))), "the file in full");
            assert_eq!(resolve("lab.yaml"), Ok(choice("lab", Some("lab.yaml"))), "a file alone, for its only context");
            assert_eq!((resolve("auto"), resolve(""), resolve("  ")), (Ok(None), Ok(None), Ok(None)));
            assert!(resolve("kind").unwrap_err().contains("is on no context"), "two contexts and no current one: which?");
            assert!(resolve("nope@kind").unwrap_err().contains("no context \"nope\""));
            assert!(resolve("nope").unwrap_err().contains("/kubeconfig lists them"));
            assert!(resolve("notes.txt").is_err());

            // Copies kept of a kubeconfig are not offered, though they can be named.
            kubeconfig(&dir.join("config.bak.1792676832"), &["prod-then"], None);
            kubeconfig(&dir.join("config.before-kind-20260908"), &["older"], None);
            kubeconfig(&dir.join("oldtown.yaml"), &["oldtown"], None);
            let offered = contexts_in(&standard, &dir);
            assert!(!offered.iter().any(|c| c.contains("prod-then") || c.contains("older")), "{offered:?}");
            assert!(offered.contains(&"oldtown@oldtown.yaml".to_string()), "a name that only looks like one: {offered:?}");
            assert_eq!(resolve("config.bak.1792676832"), Ok(choice("prod-then", Some("config.bak.1792676832"))));
            for (name, backup) in [("config.bak", true), ("config~", true), ("kind.yaml.orig", true), ("config.OLD", true), ("config", false), ("kind.yaml", false), ("backup-cluster", false)] {
                assert_eq!(is_backup(name), backup, "{name}");
            }

            // The agent's shell is given a kubeconfig that is on the context chosen: a copy,
            // for its owner alone, of the kubeconfig that context is in.
            use std::os::unix::fs::PermissionsExt;
            let run = dir.join("run");
            let agent = |written: &str| agent_kubeconfig_in(written, &standard, &dir, &run);
            assert_eq!(agent("auto"), Ok(None), "nothing chosen: the shell keeps the kubeconfig it had");
            let path = agent("staging-not-there");
            assert!(path.is_err());
            let path = agent("admin@staging").unwrap().unwrap();
            let copy = kube::config::Kubeconfig::read_from(&path).unwrap();
            assert_eq!(copy.current_context.as_deref(), Some("admin@staging"));
            assert_eq!(copy.contexts.len(), 2, "the whole kubeconfig, so the context's cluster and user are there");
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            let before = std::fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(agent("admin@staging").unwrap().unwrap(), path);
            assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before, "unchanged, it is not written again");
            // Another choice, from a file of its own, takes its place; the user's files are as they were.
            let config_before = std::fs::read_to_string(&config).unwrap();
            let path = agent("kind-dev@kind").unwrap().unwrap();
            let copy = kube::config::Kubeconfig::read_from(&path).unwrap();
            assert_eq!((copy.current_context.as_deref(), copy.contexts.len()), (Some("kind-dev"), 2));
            assert_eq!(std::fs::read_to_string(&config).unwrap(), config_before);
            assert_eq!(std::fs::read_dir(&run).unwrap().count(), 1, "one copy, and nothing left beside it");

            // As written back: by name, and by file name for one kept beside kubeconfig.
            assert_eq!(super::super::label(None), "auto");
            assert_eq!(super::super::label(choice("prod", None).as_ref()), "prod");
            let kept = Choice { context: "kind-dev".into(), file: Some(super::super::kube_dir().join("kind")) };
            assert_eq!(super::super::label(Some(&kept)), "kind-dev@kind");
            let _ = std::fs::remove_dir_all(&dir);
        }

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
        fn a_pod_says_what_it_asked_for_how_it_stands_and_what_made_it() {
            let p = pod(serde_json::json!({
                "metadata": {"name": "web-6565c67d4b-tnw8s", "namespace": "ml", "creationTimestamp": "2026-12-01T00:00:00Z",
                    "labels": {"pod-template-hash": "6565c67d4b"},
                    "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-6565c67d4b", "uid": "u", "controller": true}]},
                "spec": {"nodeName": "gpu-a", "containers": [
                    {"name": "a", "image": "vllm:1", "resources": {"requests": {"cpu": "500m", "memory": "1Gi"}, "limits": {"nvidia.com/gpu": "2"}}},
                    {"name": "b", "image": "proxy:2", "resources": {"requests": {"cpu": "1", "hugepages-2Mi": "4Mi"}}}
                ]},
                "status": {"phase": "Running", "qosClass": "Burstable", "containerStatuses": [
                    {"name": "a", "ready": true, "restartCount": 3, "image": "", "imageID": "", "state": {"running": {}},
                     "lastState": {"terminated": {"exitCode": 137, "reason": "OOMKilled"}}},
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
            assert_eq!(shown.qos, "Burstable");
            assert_eq!(shown.owner.as_deref(), Some("Deployment/web"), "a ReplicaSet's Deployment, by name");
            assert_eq!(shown.node.as_deref(), Some("gpu-a"));
            let a = &shown.containers[0];
            assert_eq!((a.image.as_str(), a.state.as_str(), a.last.as_deref()), ("vllm:1", "running", Some("OOMKilled (exit 137)")));
            assert_eq!(a.requests, "cpu 500m · memory 1.0Gi");
            assert_eq!(a.limits, "nvidia.com/gpu 2");
            assert_eq!(shown.containers[1].state, "waiting: CrashLoopBackOff");
        }

        #[test]
        fn a_pod_waiting_for_a_node_says_why() {
            let p = pod(serde_json::json!({
                "metadata": {"name": "queued", "namespace": "ml"},
                "spec": {"containers": [{"name": "a", "resources": {"limits": {"nvidia.com/gpu": "8"}}}]},
                "status": {"phase": "Pending", "conditions": [{"type": "PodScheduled", "status": "False", "reason": "Unschedulable",
                    "message": "0/2 nodes are available: 2 Insufficient nvidia.com/gpu."}]}
            }));
            let shown = pod_of(&p, 0);
            assert_eq!(shown.status, "Unschedulable");
            assert_eq!(shown.node, None);
            assert!(shown.message.as_deref().unwrap().contains("Insufficient nvidia.com/gpu"));
            assert_eq!(shown.gpus(), 8);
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

        #[test]
        fn dcgm_metrics_read_into_a_gpu_each() {
            let text = r#"# HELP DCGM_FI_DEV_GPU_UTIL GPU utilization (in %).
# TYPE DCGM_FI_DEV_GPU_UTIL gauge
DCGM_FI_DEV_GPU_UTIL{gpu="1",UUID="GPU-b",device="nvidia1",modelName="NVIDIA B200",Hostname="n",DCGM_FI_DRIVER_VERSION="595.91.07"} 37
DCGM_FI_DEV_GPU_UTIL{gpu="0",UUID="GPU-a",device="nvidia0",modelName="NVIDIA B200",Hostname="n",container="main",namespace="ml",pod="trainer-0"} 91
DCGM_FI_DEV_FB_USED{gpu="0",UUID="GPU-a",modelName="NVIDIA B200",namespace="ml",pod="trainer-0"} 120000
DCGM_FI_DEV_FB_FREE{gpu="0",UUID="GPU-a",modelName="NVIDIA B200"} 59000
DCGM_FI_DEV_GPU_TEMP{gpu="0",UUID="GPU-a"} 71
DCGM_FI_DEV_POWER_USAGE{gpu="0",UUID="GPU-a"} 812.5
DCGM_FI_DEV_XID_ERRORS{gpu="0",UUID="GPU-a",err_msg="a \"quoted\" message"} 79
DCGM_FI_PROF_GR_ENGINE_ACTIVE{gpu="2",UUID="GPU-c"} 0.25
DCGM_FI_DEV_SM_CLOCK{gpu="0",UUID="GPU-a"} 1980
"#;
            let gpus = parse_dcgm(text);
            assert_eq!(gpus.len(), 3);
            assert_eq!(gpus[0].index, "0", "sorted by index");
            assert_eq!(gpus[0].util, Some(91.0));
            assert_eq!((gpus[0].mem_used, gpus[0].mem_free), (Some(120000), Some(59000)));
            assert_eq!((gpus[0].temp, gpus[0].power, gpus[0].xid), (Some(71.0), Some(812.5), Some(79)));
            assert_eq!(gpus[0].pod, Some(("ml".to_string(), "trainer-0".to_string())));
            assert_eq!(gpus[0].model, "NVIDIA B200");
            assert_eq!(gpus[1].util, Some(37.0));
            assert_eq!(gpus[1].pod, None, "a GPU given to no pod");
            assert_eq!(gpus[2].util, Some(25.0), "busy from the profiling field where that is all there is");
            assert!(parse_dcgm("garbage\n{}\nDCGM_FI_DEV_GPU_UTIL{gpu=\"0\"} not-a-number\n").is_empty());
        }

        #[test]
        fn log_lines_are_made_safe_to_draw() {
            assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\tok\r"), "red    ok");
        }
    }
}
