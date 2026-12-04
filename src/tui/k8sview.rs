//! The /kubenodes window: the cluster behind kubeconfig, drawn as a node a
//! box, each GPU inside it a cell coloured by how busy it is, and the whole
//! cluster summed on a line over them. A node opens onto what it is, its
//! GPUs one a row, its recent warnings and the pods running on it, which can
//! be searched, sorted and grouped by what owns them; a pod opens onto its
//! containers, its events and its logs. Pods still waiting for a node have a
//! page of their own. The same cluster, in a few lines, is the strip at the
//! foot of the side panel.
//!
//! It knows nothing of Kubernetes itself — the types here are filled in by
//! `crate::k8s` — so the window renders with or without the `k8s` cargo
//! feature, saying the build lacks it when it does. Every source past the
//! node list (metrics, pods, events, GPU telemetry, logs) may be missing, and
//! the window says which instead of showing nothing.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A line of the window: runs of text, each in its own tone.
pub type Runs = Vec<(Tone, String)>;

/// One node of the cluster, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub accelerators: Accelerators,
    /// Capacity as it reads: "32" cores, "1.0Gi".
    pub cpus: String,
    pub memory: String,
    /// Allocatable by resource, as it reads: sizes in their unit ("1.9Ti"),
    /// counts as they are, and resources there are none of left out.
    pub allocatable: BTreeMap<String, String>,
    /// Allocatable cores and KiB as numbers: what usage and requests are
    /// measured against. Zero when the node did not say.
    pub cpu_alloc: f64,
    pub memory_alloc: i64,
    pub ready: bool,
    /// Marked unschedulable: ready, but taking no new work.
    pub cordoned: bool,
    pub taints: Vec<Taint>,
    /// The labels worth reading, by their plain name: `gpu.product` for
    /// `nvidia.com/gpu.product`, `driver` for `nvidia.com/cuda.driver-version.full`,
    /// `instance`, `zone`, `region`, `gpu.count`, `gpu.family`, `mig.strategy`, `mig.state`.
    pub labels: BTreeMap<String, String>,
    /// The conditions that are true, by type: "Ready", "MemoryPressure", ...
    pub conditions: Vec<String>,
    /// The CPU and memory the node is using right now, if the cluster has a
    /// metrics server to ask.
    pub usage: Option<Usage>,
    /// The accelerators asked for by the node's live pods, by kind: what is
    /// taken, as against [`Node::accelerators`], which is what is there.
    pub in_use: Accelerators,
    /// The pods on this node; None where the pods could not be listed (no
    /// permission, say) rather than there being none.
    pub pods: Option<Vec<Pod>>,
    pub info: NodeInfo,
    /// What each GPU is doing, from the node's DCGM exporter.
    pub gpus: GpuStats,
    /// Recent warnings about the node or the pods on it, newest first.
    pub events: Vec<Event>,
}

/// What the kubelet reports of the machine.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeInfo {
    pub kubelet: String,
    pub runtime: String,
    pub os_image: String,
    pub kernel: String,
    pub arch: String,
    /// Its InternalIP.
    pub address: Option<String>,
    /// Seconds since the node joined.
    pub age: Option<i64>,
    /// How many pods it takes.
    pub pod_limit: i64,
}

/// A taint on a node: what keeps work off it, and how hard.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Taint {
    pub key: String,
    pub value: Option<String>,
    /// NoSchedule, PreferNoSchedule or NoExecute.
    pub effect: String,
}

impl Taint {
    /// The key's last part: `gpu` for `nvidia.com/gpu`.
    fn short(&self) -> &str {
        self.key.rsplit('/').next().unwrap_or(&self.key)
    }

    /// As kubectl writes one: `nvidia.com/gpu=present:NoSchedule`.
    fn shown(&self) -> String {
        match &self.value {
            Some(v) if !v.is_empty() => format!("{}={v}:{}", self.key, self.effect),
            _ => format!("{}:{}", self.key, self.effect),
        }
    }
}

/// What a node's GPUs are doing, as far as could be found out.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(not(feature = "k8s"), allow(dead_code))]
pub enum GpuStats {
    /// Not asked: the node has no GPUs, or the read has not got to it.
    #[default]
    NotAsked,
    /// The node's DCGM exporter answered, a GPU an entry.
    Found(Vec<GpuStat>),
    /// Why there is nothing: no exporter on the node, or it could not be read.
    Missing(String),
}

/// One GPU, as DCGM reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuStat {
    /// Its index on the node: "0", or "0/1" for a MIG instance.
    pub index: String,
    pub model: String,
    /// Percent busy.
    pub util: Option<f64>,
    /// Framebuffer used and free, MiB.
    pub mem_used: Option<i64>,
    pub mem_free: Option<i64>,
    /// Degrees C.
    pub temp: Option<f64>,
    /// Watts.
    pub power: Option<f64>,
    /// The last XID error, where the exporter reports them; 0 is none.
    pub xid: Option<i64>,
    /// The pod it is given to, (namespace, name), where the exporter knows.
    pub pod: Option<(String, String)>,
}

impl GpuStat {
    fn mem_total(&self) -> Option<i64> {
        Some(self.mem_used? + self.mem_free?)
    }
}

/// A warning event about a node or a pod.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Event {
    /// What it is about: `Node gpu-a`, `Pod ml/trainer-0`.
    pub object: String,
    pub reason: String,
    pub message: String,
    /// How many times it happened.
    pub count: i64,
    /// Seconds since it last happened.
    pub age: Option<i64>,
}

impl Node {
    /// Cores and KiB asked for by the pods still running or waiting to.
    pub fn asked(&self) -> (f64, i64) {
        self.pods
            .iter()
            .flatten()
            .filter(|p| p.is_live())
            .fold((0.0, 0), |(c, m), p| (c + p.cpu_asked, m + p.memory_asked))
    }

    fn live_pods(&self) -> Option<usize> {
        self.pods.as_ref().map(|ps| ps.iter().filter(|p| p.is_live()).count())
    }

    /// The node's GPUs on average: share busy, and framebuffer used of all, MiB.
    fn gpu_load(&self) -> Option<(f64, i64, i64)> {
        let GpuStats::Found(stats) = &self.gpus else { return None };
        let utils: Vec<f64> = stats.iter().filter_map(|g| g.util).collect();
        if utils.is_empty() {
            return None;
        }
        let used = stats.iter().filter_map(|g| g.mem_used).sum();
        let total = stats.iter().filter_map(|g| g.mem_total()).sum();
        Some((utils.iter().sum::<f64>() / utils.len() as f64 / 100.0, used, total))
    }

    /// Whether every term is found in the node's name, its labels, or one of
    /// its pods.
    fn matches(&self, terms: &[String]) -> bool {
        if terms.is_empty() {
            return true;
        }
        let own = format!("{} {}", self.name, self.labels.values().cloned().collect::<Vec<_>>().join(" ")).to_lowercase();
        terms.iter().all(|t| own.contains(t.as_str())) || self.pods.iter().flatten().any(|p| p.matches(terms))
    }

    /// The GPUs given to each pod, where DCGM says.
    fn gpus_by_pod(&self) -> BTreeMap<(String, String), Vec<&GpuStat>> {
        let mut by: BTreeMap<(String, String), Vec<&GpuStat>> = BTreeMap::new();
        if let GpuStats::Found(stats) = &self.gpus {
            for g in stats {
                if let Some(p) = &g.pod {
                    by.entry(p.clone()).or_default().push(g);
                }
            }
        }
        by
    }

    /// The cells one kind of accelerator is drawn as, a unit a cell: solid
    /// (`█`) where a pod holds it, shaded (`░`) where it is free, so every
    /// unit is there to be counted. A GPU DCGM reports is coloured by how
    /// busy it is — grey idle, cyan, green, amber, red flat out — so a held
    /// GPU doing nothing is a grey block, and a free one somebody is using
    /// anyway is coloured too. Without telemetry a held unit is plain.
    fn cells(&self, kind: &str, n: usize) -> Vec<(Tone, &'static str)> {
        let used = self.in_use.count(kind).max(0) as usize;
        let stats: Vec<&GpuStat> = match (&self.gpus, kind.ends_with("/gpu")) {
            (GpuStats::Found(s), true) => s.iter().collect(),
            _ => Vec::new(),
        };
        // Which units are held: by the pod DCGM names on each where it names
        // any, else the first as many as the pods asked for.
        let named = stats.iter().any(|g| g.pod.is_some());
        (0..n)
            .map(|i| {
                let held = if named { stats.get(i).is_some_and(|g| g.pod.is_some()) } else { i < used };
                match stats.get(i).and_then(|g| g.util) {
                    Some(u) if held || u >= 5.0 => (util_tone(u), HELD),
                    Some(_) => (Tone::Dim, FREE),
                    None if held => (Tone::Plain, HELD),
                    None => (Tone::Dim, FREE),
                }
            })
            .collect()
    }

    /// The GPU kind, or failing that the first accelerator, with its count.
    fn main_kind(&self) -> Option<(&str, usize)> {
        let counted = || self.accelerators.kinds.iter().filter_map(|(k, v)| v.parse::<usize>().ok().filter(|n| *n > 0).map(|n| (k.as_str(), n)));
        counted().find(|(k, _)| k.ends_with("/gpu")).or_else(|| counted().next())
    }
}

/// CPU and memory a node or a pod is using, as the metrics server reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Cores: "1237m" → 1.237.
    pub cpu: f64,
    /// KiB.
    pub memory: i64,
}

/// A pod, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pod {
    pub name: String,
    pub namespace: String,
    /// Running, Pending, Succeeded, Failed, Unknown.
    pub phase: String,
    /// What kubectl would print in STATUS: the phase, or the reason that
    /// says more — CrashLoopBackOff, OOMKilled, Terminating, Unschedulable.
    pub status: String,
    /// Containers ready, of how many.
    pub ready: (i64, i64),
    /// Restarts over all the pod's containers.
    pub restarts: i64,
    /// Cores asked for, summed over containers.
    pub cpu_asked: f64,
    /// KiB asked for, summed over containers.
    pub memory_asked: i64,
    /// The accelerator kinds asked for, with counts: kind → count.
    pub accelerators: BTreeMap<String, i64>,
    /// Seconds since the pod was made, when the cluster said.
    pub age: Option<i64>,
    /// What it is using now, if there is a metrics server.
    pub usage: Option<Usage>,
    /// Guaranteed, Burstable or BestEffort.
    pub qos: String,
    /// What made it: `Deployment/web`, `LeaderWorkerSet/llama`, `Job/train`.
    pub owner: Option<String>,
    /// The node it is on, once placed.
    pub node: Option<String>,
    /// Why it is not running, where the cluster says: the scheduler's
    /// "0/2 nodes are available: 2 Insufficient nvidia.com/gpu".
    pub message: Option<String>,
    pub containers: Vec<Container>,
    /// Its warnings, newest first.
    pub events: Vec<Event>,
}

/// One container of a pod.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub ready: bool,
    pub restarts: i64,
    /// running, `waiting: CrashLoopBackOff`, `terminated: OOMKilled (exit 137)`.
    pub state: String,
    /// How it last ended, when it has restarted: `OOMKilled (exit 137)`.
    pub last: Option<String>,
    /// What it asks for and is held to, as they read: `cpu 500m · memory 1.0Gi`.
    pub requests: String,
    pub limits: String,
}

impl Pod {
    pub fn gpus(&self) -> i64 {
        self.accelerators.values().sum()
    }

    /// A pod that still holds what it asked for: not finished, one way or
    /// the other.
    pub fn is_live(&self) -> bool {
        self.phase != "Succeeded" && self.phase != "Failed"
    }

    /// Whether all is well: running, with every container ready.
    fn healthy(&self) -> bool {
        self.phase == "Running" && self.status == "Running" && self.ready.0 == self.ready.1
    }

    /// Cores it is using, or asked for where nothing says what it uses.
    fn cpu(&self) -> f64 {
        self.usage.map(|u| u.cpu).unwrap_or(self.cpu_asked)
    }

    fn memory(&self) -> i64 {
        self.usage.map(|u| u.memory).unwrap_or(self.memory_asked)
    }

    fn key(&self) -> (String, String) {
        (self.namespace.clone(), self.name.clone())
    }

    /// Whether every term is found in `namespace/name status owner`.
    fn matches(&self, terms: &[String]) -> bool {
        let hay = format!("{}/{} {} {}", self.namespace, self.name, self.status, self.owner.as_deref().unwrap_or("")).to_lowercase();
        terms.iter().all(|t| hay.contains(t.as_str()))
    }

    fn tone(&self) -> Tone {
        if !self.is_live() {
            if self.phase == "Failed" { Tone::Down } else { Tone::Dim }
        } else if self.healthy() {
            Tone::Plain
        } else {
            Tone::Down
        }
    }
}

/// What the pods of an open node are ordered by. Each puts the biggest, the
/// newest, or A first; reversing turns it round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PodSort {
    Cpu,
    Memory,
    Gpu,
    Restarts,
    Age,
    Name,
    Namespace,
}

impl PodSort {
    const ALL: [PodSort; 7] = [PodSort::Cpu, PodSort::Memory, PodSort::Gpu, PodSort::Restarts, PodSort::Age, PodSort::Name, PodSort::Namespace];

    fn next(self) -> PodSort {
        let i = PodSort::ALL.iter().position(|s| *s == self).unwrap_or(0);
        PodSort::ALL[(i + 1) % PodSort::ALL.len()]
    }

    /// What the summary line says of the order: by what, and which end first.
    fn said(self, reversed: bool) -> String {
        let (what, first, last) = match self {
            PodSort::Cpu => ("cpu", "busiest first", "idlest first"),
            PodSort::Memory => ("memory", "largest first", "smallest first"),
            PodSort::Gpu => ("accelerators", "most first", "fewest first"),
            PodSort::Restarts => ("restarts", "most first", "fewest first"),
            PodSort::Age => ("age", "newest first", "oldest first"),
            PodSort::Name => ("name", "a→z", "z→a"),
            PodSort::Namespace => ("namespace", "a→z", "z→a"),
        };
        format!("by {what}, {}", if reversed { last } else { first })
    }

    fn order(self, a: &Pod, b: &Pod) -> Ordering {
        let f = |x: f64, y: f64| y.partial_cmp(&x).unwrap_or(Ordering::Equal);
        let by = match self {
            PodSort::Cpu => f(a.cpu(), b.cpu()),
            PodSort::Memory => b.memory().cmp(&a.memory()),
            PodSort::Gpu => b.gpus().cmp(&a.gpus()),
            PodSort::Restarts => b.restarts.cmp(&a.restarts),
            // Newest first: the smallest age; a pod of no known age last.
            PodSort::Age => a.age.unwrap_or(i64::MAX).cmp(&b.age.unwrap_or(i64::MAX)),
            PodSort::Name => a.name.cmp(&b.name),
            PodSort::Namespace => a.namespace.cmp(&b.namespace),
        };
        by.then_with(|| a.namespace.cmp(&b.namespace)).then_with(|| a.name.cmp(&b.name))
    }
}

/// The accelerators attached to a node: what kind and how many. The count is
/// kept as it is written in capacity (a string there), formatted for reading.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Accelerators {
    /// kind (`nvidia.com/gpu`) → count, in the order Kubernetes writes them.
    pub kinds: BTreeMap<String, String>,
}

impl Accelerators {
    /// The accelerators in a node's `status.capacity`: every key that is not
    /// one of the resources every node has. CPU, memory, pods and the
    /// extended-resources Kubernetes itself defines are left out; what
    /// remains names attached hardware (a GPU, an FPGA, a NIC).
    #[cfg_attr(not(feature = "k8s"), allow(dead_code))]
    pub fn from_capacity(capacity: &BTreeMap<String, String>) -> Accelerators {
        Accelerators {
            kinds: capacity
                .iter()
                .filter(|(k, _)| is_accelerator(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    }

    /// The count of one kind, where it is a plain number.
    pub fn count(&self, kind: &str) -> i64 {
        self.kinds.get(kind).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0)
    }

    pub fn total(&self) -> i64 {
        self.kinds.values().filter_map(|v| v.parse::<i64>().ok()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.values().all(|v| v == "0" || v.is_empty())
    }

    /// What the window prints in the cluster's summary line: `16 × nvidia.com/gpu`,
    /// or `—` when the cluster has none.
    pub fn shown(&self) -> String {
        if self.is_empty() {
            return "—".to_string();
        }
        self.kinds
            .iter()
            .map(|(k, v)| match v.parse::<i64>() {
                Ok(n) => format!("{n} × {k}"),
                Err(_) => format!("{v} {k}"),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Whether a resource name is attached hardware rather than one every node
/// and pod has: not cpu, memory, storage, pods, hugepages or volume slots.
pub fn is_accelerator(kind: &str) -> bool {
    const PLAIN: [&str; 4] = ["cpu", "memory", "ephemeral-storage", "pods"];
    !PLAIN.contains(&kind) && !kind.starts_with("hugepages-") && !kind.starts_with("attachable-volumes-")
}

/// Cores as they are best read: 4m, 120m, 1.2, 12 — under a core in
/// millicores, the way `kubectl top` prints them.
pub fn fmt_cores(cores: f64) -> String {
    if cores >= 10.0 {
        format!("{cores:.0}")
    } else if cores >= 0.9995 {
        format!("{cores:.1}")
    } else if cores > 0.0 {
        format!("{}m", ((cores * 1000.0).round() as i64).max(1))
    } else {
        "0".to_string()
    }
}

/// KiB as it is best read: 512Mi, 5.8Gi, 1.2Ti.
pub fn fmt_mem(kib: i64) -> String {
    const MI: f64 = 1024.0;
    const GI: f64 = 1024.0 * 1024.0;
    const TI: f64 = 1024.0 * 1024.0 * 1024.0;
    let k = kib as f64;
    if k >= TI {
        format!("{:.1}Ti", k / TI)
    } else if k >= 10.0 * GI {
        format!("{:.0}Gi", k / GI)
    } else if k >= GI {
        format!("{:.1}Gi", k / GI)
    } else if k >= MI {
        format!("{:.0}Mi", k / MI)
    } else if kib > 0 {
        format!("{kib}Ki")
    } else {
        "0".to_string()
    }
}

/// Seconds as kubectl prints an age: 45s, 12m, 3h, 5d.
pub fn fmt_age(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 120 {
        format!("{secs}s")
    } else if secs < 2 * 3600 {
        format!("{}m", secs / 60)
    } else if secs < 2 * 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

/// How loaded a share of CPU, memory or accelerators is: green, amber near
/// the top, red at it.
fn load_tone(share: f64) -> Tone {
    if share >= 0.9 {
        Tone::High
    } else if share >= 0.6 {
        Tone::Mid
    } else {
        Tone::Low
    }
}

/// How busy a GPU is, by percent: grey when idle, then cyan, green, amber,
/// and red when it is flat out.
pub fn util_tone(util: f64) -> Tone {
    if util < 5.0 {
        Tone::Dim
    } else if util < 30.0 {
        Tone::Cool
    } else if util < 60.0 {
        Tone::Low
    } else if util < 90.0 {
        Tone::Mid
    } else {
        Tone::High
    }
}

/// A unit a pod holds, and one that is free: a solid block, a shaded one.
const HELD: &str = "█";
const FREE: &str = "░";

/// A share of something drawn as a bar `w` cells wide, and its percent:
/// `█████░░░  61%`.
#[cfg(test)]
fn bar(share: f64, w: usize) -> String {
    bar_runs(share, w).into_iter().map(|(_, t)| t).collect()
}

/// The bar as runs to draw: the filled part coloured by how full it is, the
/// empty track dim, the percent plain. Anything above nothing fills at least
/// one cell, so a node at 1% does not look idle.
fn bar_runs(share: f64, w: usize) -> Runs {
    bar_toned(share, w, load_tone(share))
}

/// A GPU's bar: coloured by how busy, on the GPU scale.
fn gpu_bar(share: f64, w: usize) -> Runs {
    bar_toned(share, w, util_tone(share * 100.0))
}

fn bar_toned(share: f64, w: usize, tone: Tone) -> Runs {
    let share = if share.is_finite() { share.max(0.0) } else { 0.0 };
    let mut filled = ((share.min(1.0) * w as f64).round() as usize).min(w);
    if share > 0.0 && filled == 0 && w > 0 {
        filled = 1;
    }
    vec![
        (tone, "█".repeat(filled)),
        (Tone::Dim, "░".repeat(w - filled)),
        (Tone::Plain, format!(" {:>3.0}%", share * 100.0)),
    ]
}

/// How many columns a line of runs takes.
fn width(runs: &[(Tone, String)]) -> usize {
    runs.iter().map(|(_, t)| t.chars().count()).sum()
}

/// Runs cut to `w` columns.
fn cut(runs: Runs, w: usize) -> Runs {
    let mut left = w;
    let mut out = Vec::new();
    for (tone, text) in runs {
        if left == 0 {
            break;
        }
        let n = text.chars().count();
        if n <= left {
            left -= n;
            out.push((tone, text));
        } else {
            out.push((tone, text.chars().take(left).collect()));
            left = 0;
        }
    }
    out
}

/// Join runs of one tone that sit side by side.
fn merge(runs: Runs) -> Runs {
    let mut out: Runs = Vec::new();
    for (tone, text) in runs {
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some((last, t)) if *last == tone => t.push_str(&text),
            _ => out.push((tone, text)),
        }
    }
    out
}

/// `text` cut to `w` columns by taking out its middle, so names that share a
/// long prefix keep the end that tells them apart.
fn middle(text: &str, w: usize) -> String {
    let n = text.chars().count();
    if n <= w || w < 3 {
        return text.to_string();
    }
    let head = (w - 1) / 2;
    let tail = w - 1 - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(n - tail).collect();
    format!("{start}…{end}")
}

/// `text` cut to `w` columns with an ellipsis, or padded out to them.
fn fit(text: &str, w: usize) -> String {
    if text.chars().count() > w {
        let cut: String = text.chars().take(w.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        format!("{text:<w$}")
    }
}

/// Words wrapped to lines of at most `w` columns.
fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(10);
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > w {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The cluster as a whole: the context it was read through, its nodes, the
/// pods waiting for one, and which sources answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cluster {
    /// The kubeconfig context the nodes were read through, if kubeconfig said one.
    pub context: Option<String>,
    pub nodes: Vec<Node>,
    /// Whether the cluster answered the metrics API.
    pub metrics: Metrics,
    /// Pods not yet placed on a node; None where pods could not be listed.
    pub pending: Option<Vec<Pod>>,
    /// Whether warning events could be listed.
    pub events_listed: bool,
}

/// Whether the cluster answered the metrics API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(not(feature = "k8s"), allow(dead_code))]
pub enum Metrics {
    /// Every node's `usage` is filled in.
    Yes,
    /// The cluster has no metrics server; usage is not available.
    No,
    /// The read has not answered that question yet.
    #[default]
    Unknown,
}

impl Cluster {
    /// How many accelerators the whole cluster has, counted by kind.
    pub fn accelerators(&self) -> Accelerators {
        self.sum(|n| n.accelerators.clone())
    }

    /// How many accelerators the cluster's pods have asked for, by kind.
    pub fn in_use(&self) -> Accelerators {
        self.sum(|n| n.in_use.clone())
    }

    fn sum(&self, what: impl Fn(&Node) -> Accelerators) -> Accelerators {
        let mut kinds: BTreeMap<String, i64> = BTreeMap::new();
        for node in &self.nodes {
            for (kind, count) in &what(node).kinds {
                if let Ok(n) = count.parse::<i64>() {
                    *kinds.entry(kind.clone()).or_insert(0) += n;
                }
            }
        }
        Accelerators { kinds: kinds.into_iter().map(|(k, v)| (k, v.to_string())).collect() }
    }

    pub fn gpus(&self) -> i64 {
        self.accelerators()
            .kinds
            .iter()
            .filter(|(k, _)| k.ends_with("/gpu"))
            .filter_map(|(_, v)| v.parse::<i64>().ok())
            .sum()
    }

    /// GPUs the pods have asked for.
    fn gpus_held(&self) -> i64 {
        self.in_use().kinds.iter().filter(|(k, _)| k.ends_with("/gpu")).filter_map(|(_, v)| v.parse::<i64>().ok()).sum()
    }

    pub fn ready(&self) -> usize {
        self.nodes.iter().filter(|n| n.ready).count()
    }

    /// The share of the cluster's allocatable CPU and memory in use, over the
    /// nodes that report usage; None where none do.
    fn load(&self) -> Option<(f64, f64)> {
        let measured: Vec<(&Node, Usage)> = self.nodes.iter().filter_map(|n| n.usage.map(|u| (n, u))).collect();
        if measured.is_empty() {
            return None;
        }
        let cpu: f64 = measured.iter().map(|(_, u)| u.cpu).sum();
        let cpu_of: f64 = measured.iter().map(|(n, _)| n.cpu_alloc).sum();
        let mem: i64 = measured.iter().map(|(_, u)| u.memory).sum();
        let mem_of: i64 = measured.iter().map(|(n, _)| n.memory_alloc).sum();
        (cpu_of > 0.0 && mem_of > 0).then(|| (cpu / cpu_of, mem as f64 / mem_of as f64))
    }

    /// How busy the cluster's GPUs are on average, over those DCGM reports.
    fn gpu_util(&self) -> Option<f64> {
        let utils: Vec<f64> = self
            .nodes
            .iter()
            .filter_map(|n| match &n.gpus {
                GpuStats::Found(s) => Some(s.iter().filter_map(|g| g.util)),
                _ => None,
            })
            .flatten()
            .collect();
        (!utils.is_empty()).then(|| utils.iter().sum::<f64>() / utils.len() as f64)
    }

    fn any_gpu_stats(&self) -> bool {
        self.nodes.iter().any(|n| matches!(n.gpus, GpuStats::Found(_)))
    }

    fn waiting(&self) -> usize {
        self.pending.as_ref().map(|p| p.len()).unwrap_or(0)
    }
}

/// Which pod's logs, of which container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogKey {
    pub namespace: String,
    pub pod: String,
    pub container: String,
}

/// The logs last read for a pod: None while they are being read.
#[derive(Debug, Clone, PartialEq)]
pub struct Logs {
    pub key: LogKey,
    pub lines: Option<Result<Vec<String>, String>>,
}

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Read the cluster again.
    Refresh,
    /// Read the open pod's logs: ask [`K8sView::want_logs`] which.
    Logs,
    /// Put this on the clipboard.
    Copy(String),
}

/// How a run of the window is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Headings and the window's own remarks.
    Quiet,
    /// A node that can be trusted.
    Ready,
    /// A node, pod or event that cannot.
    Down,
    /// What is over or empty: a finished pod, a bar's track, an idle GPU.
    Dim,
    /// A GPU lightly busy.
    Cool,
    /// Fill of a bar or a GPU: lightly, fairly, or nearly fully loaded.
    Low,
    Mid,
    High,
}

/// How wide a node's box is, borders and the room after it included.
const BOX_W: usize = 46;

/// How wide the load bars inside a box are.
const BOX_BAR: usize = 7;

/// How often the cluster is read while the window is open, and while only
/// the panel's strip shows it.
pub const EVERY_OPEN: Duration = Duration::from_secs(5);
pub const EVERY_STRIP: Duration = Duration::from_secs(15);

/// A page opened over the boxes.
#[derive(Debug, Clone, PartialEq)]
pub enum Page {
    /// One node, by name, so a read that adds or drops nodes keeps it.
    Node(String),
    /// The pods waiting for a node.
    Pending,
    /// One pod.
    Pod { namespace: String, name: String },
}

/// A page and where it was left: the pod under the cursor, and the scroll.
#[derive(Debug, Clone, PartialEq)]
struct Opened {
    page: Page,
    sel: usize,
    scroll: usize,
}

/// A page's lines, and which of them are pods the cursor can be on: (line,
/// namespace, name).
struct Built {
    lines: Vec<Runs>,
    rows: Vec<(usize, String, String)>,
    /// The line the pods' heading is on, where a search snaps the page to.
    pods_at: Option<usize>,
}

/// Where a node's box is drawn, for a click to find it.
#[derive(Debug, Clone, PartialEq)]
pub struct BoxHit {
    /// The node's place among the nodes showing.
    pub at: usize,
    /// Its lines, as indexes into [`K8sView::lines`].
    pub lines: std::ops::Range<usize>,
    /// Its columns from the start of the line.
    pub columns: std::ops::Range<usize>,
}

/// The /kubenodes window: the cluster behind kubeconfig, as it stands and as
/// it was last read. The nodes arrive from `crate::k8s` off the UI thread.
pub struct K8sView {
    /// The cluster as it was last read, once it has been.
    pub cluster: Option<Cluster>,
    /// Why there is nothing to show, when there is not.
    pub said: String,
    /// Whether the cluster is being read right now.
    pub loading: bool,
    /// How far down the boxes the window has been read, in lines.
    pub scroll: usize,
    /// The node the cursor is on, in the boxes view, as an index into the
    /// nodes the search leaves showing; drawn marked, and enter opens it.
    pub sel: usize,
    /// The width the lines were last laid out for, set at each draw.
    pub width: usize,
    /// How many lines the window shows, set at each draw.
    pub room: usize,
    /// How often the cluster is read again.
    pub every: Duration,
    /// When the cluster was last read, to read it again while the window is
    /// open; None until it has been read once.
    read: Option<std::time::Instant>,
    /// The pages opened over the boxes, the one in front last.
    stack: Vec<Opened>,
    /// What the boxes are searched for: nodes by name or label, or by the
    /// pods on them.
    pub node_filter: String,
    /// What a page's pods are searched for.
    pub pod_filter: String,
    /// Whether keys are going into the search of the view in front.
    pub typing: bool,
    /// What pods are ordered by, and whether turned round.
    pub sort: PodSort,
    pub sort_rev: bool,
    /// Whether pods are grouped under what owns them.
    pub grouped: bool,
    /// Which of the open pod's containers the logs are of.
    pub container: usize,
    /// The open pod's logs.
    pub logs: Option<Logs>,
}

impl Default for K8sView {
    fn default() -> Self {
        Self::new()
    }
}

impl K8sView {
    pub fn new() -> K8sView {
        K8sView {
            cluster: None,
            said: String::new(),
            loading: false,
            scroll: 0,
            sel: 0,
            width: 80,
            room: 20,
            every: EVERY_OPEN,
            read: None,
            stack: Vec::new(),
            node_filter: String::new(),
            pod_filter: String::new(),
            typing: false,
            sort: PodSort::Cpu,
            sort_rev: false,
            grouped: false,
            container: 0,
            logs: None,
        }
    }

    /// The cluster as it now stands, and what to say about asking again.
    pub fn set(&mut self, cluster: Cluster) {
        self.cluster = Some(cluster);
        self.said.clear();
        self.loading = false;
        self.read = Some(std::time::Instant::now());
        self.sel = self.sel.min(self.visible().len().saturating_sub(1));
    }

    /// Why the cluster could not be read; asking again may work.
    pub fn failed(&mut self, why: String) {
        self.said = why;
        self.loading = false;
        self.read = Some(std::time::Instant::now());
    }

    /// Whether the cluster should be read again: [`K8sView::every`] has
    /// passed since the last read, so the view follows the cluster as it changes.
    pub fn due(&mut self) -> bool {
        if self.loading {
            return false;
        }
        let Some(at) = self.read else { return true };
        if at.elapsed() >= self.every {
            self.read = Some(std::time::Instant::now());
            return true;
        }
        false
    }

    /// Back to the boxes, with nothing searched: the window as it opens,
    /// keeping the cluster as last read.
    pub fn reset(&mut self) {
        self.stack.clear();
        self.node_filter.clear();
        self.pod_filter.clear();
        self.typing = false;
        self.logs = None;
        self.scroll = 0;
    }

    /// The page in front, if one is open over the boxes.
    pub fn page(&self) -> Option<&Page> {
        self.stack.last().map(|o| &o.page)
    }

    pub fn is_open(&self) -> bool {
        !self.stack.is_empty()
    }

    /// How far down the view in front has been read.
    pub fn scrolled(&self) -> usize {
        self.stack.last().map(|o| o.scroll).unwrap_or(self.scroll)
    }

    /// The mouse wheel: the view in front moves by lines.
    pub fn wheel(&mut self, delta: i64) {
        let total = self.lines().len();
        let room = self.room.max(1);
        let s = match self.stack.last_mut() {
            Some(o) => &mut o.scroll,
            None => &mut self.scroll,
        };
        *s = ((*s as i64 - delta).max(0) as usize).min(total.saturating_sub(room));
    }

    fn nodes(&self) -> &[Node] {
        self.cluster.as_ref().map(|c| c.nodes.as_slice()).unwrap_or(&[])
    }

    fn metrics(&self) -> Metrics {
        self.cluster.as_ref().map(|c| c.metrics).unwrap_or_default()
    }

    /// The search's words, lower-cased: every one must be found.
    fn terms(filter: &str) -> Vec<String> {
        filter.split_whitespace().map(|t| t.to_lowercase()).collect()
    }

    /// The nodes the search leaves showing, as indexes into the cluster's.
    fn visible(&self) -> Vec<usize> {
        let terms = Self::terms(&self.node_filter);
        self.nodes().iter().enumerate().filter(|(_, n)| n.matches(&terms)).map(|(i, _)| i).collect()
    }

    fn node_named(&self, name: &str) -> Option<&Node> {
        self.nodes().iter().find(|n| n.name == name)
    }

    /// A pod by namespace and name, on whichever node it is, or waiting.
    fn find_pod(&self, namespace: &str, name: &str) -> Option<(&Pod, Option<&Node>)> {
        let hit = |p: &&Pod| p.namespace == namespace && p.name == name;
        for n in self.nodes() {
            if let Some(p) = n.pods.iter().flatten().find(hit) {
                return Some((p, Some(n)));
            }
        }
        let pending = self.cluster.as_ref().and_then(|c| c.pending.as_ref())?;
        pending.iter().find(hit).map(|p| (p, None))
    }

    /// How many boxes fit side by side in the width.
    fn per_row(&self) -> usize {
        ((self.width + 1) / (BOX_W + 1)).max(1)
    }

    pub fn title(&self) -> String {
        match self.page() {
            Some(Page::Node(name)) => return format!("kubernetes · {name}"),
            Some(Page::Pending) => return "kubernetes · pods waiting for a node".to_string(),
            Some(Page::Pod { namespace, name }) => return format!("kubernetes · {namespace}/{name}"),
            None => {}
        }
        match (&self.cluster, self.loading) {
            (_, true) => "kubernetes nodes".to_string(),
            (Some(c), _) => match (&c.context, c.ready()) {
                (Some(ctx), ready) if ready < c.nodes.len() => format!("kubernetes nodes · {ctx} · {}/{} ready", ready, c.nodes.len()),
                (Some(ctx), _) => format!("kubernetes nodes · {ctx} · {} ready", c.nodes.len()),
                (None, _) => format!("kubernetes nodes · {} nodes", c.nodes.len()),
            },
            (None, _) => "kubernetes nodes".to_string(),
        }
    }

    pub fn hint(&self) -> String {
        if self.typing {
            let (what, filter) = if self.is_open() { ("pods", &self.pod_filter) } else { ("nodes", &self.node_filter) };
            return format!("search {what}: {filter}▏ · enter keep · esc clear");
        }
        match self.page() {
            None => "←↑↓→ nodes · enter open · / search · p pending · r again · esc close".to_string(),
            Some(Page::Node(_)) | Some(Page::Pending) => {
                "↑↓ pods · enter open · / search · s sort · S reverse · o group · y copy · esc back".to_string()
            }
            Some(Page::Pod { .. }) => "↑↓ scroll · c container · l logs again · y describe · Y logs -f · esc back".to_string(),
        }
    }

    // ---- the strip in the side panel ----

    /// The cluster in a few lines for the side panel, `w` columns wide and at
    /// most `rows` tall: what it holds and how busy, then a node a line —
    /// its state, its GPUs as the same coloured cells as its box, and its
    /// name — and how many more there are than fit.
    pub fn strip(&self, w: usize, rows: usize) -> Vec<Runs> {
        let rows = rows.max(1);
        let Some(c) = &self.cluster else {
            let text = if !self.said.is_empty() { self.said.as_str() } else { "reading the cluster…" };
            return vec![vec![(Tone::Dim, fit(text, w).trim_end().to_string())]];
        };
        let mut head: Runs = Vec::new();
        let gpus = c.gpus();
        if gpus > 0 {
            head.push((Tone::Quiet, format!("{} of {gpus} GPUs held", c.gpus_held())));
        } else {
            head.push((Tone::Quiet, format!("{}/{} nodes ready", c.ready(), c.nodes.len())));
        }
        if let Some(u) = c.gpu_util() {
            head.push((Tone::Quiet, " · busy ".to_string()));
            head.push((util_tone(u), format!("{u:.0}%")));
        }
        // Pods waiting for a node ride on the summary when they fit, else
        // have a line of their own: they are why a GPU is wanted.
        let mut out = Vec::new();
        let waiting = format!(" · {} waiting", c.waiting());
        if c.waiting() > 0 && width(&head) + waiting.chars().count() <= w {
            head.push((Tone::Down, waiting));
            out.push(merge(head));
        } else if c.waiting() > 0 {
            out.push(cut(merge(head), w));
            out.push(vec![(Tone::Down, fit(&format!("{} pods waiting for a node", c.waiting()), w).trim_end().to_string())]);
        } else {
            out.push(cut(merge(head), w));
        }
        let out_head = out.len();
        let room = rows.saturating_sub(out_head);
        let fits = if c.nodes.len() > room { room.saturating_sub(1) } else { room };
        // The cells line up under each other: as wide as the most a node has.
        let cells_w = c.nodes.iter().filter_map(|n| n.main_kind()).map(|(_, n)| n).max().unwrap_or(0).min(w.saturating_sub(8) / 2 * 2);
        for node in c.nodes.iter().take(fits) {
            let dot = match (node.ready, node.cordoned) {
                (false, _) => Tone::Down,
                (true, true) => Tone::Mid,
                (true, false) => Tone::Low,
            };
            let mut runs: Runs = vec![(dot, "● ".to_string())];
            let cells: Vec<(Tone, &str)> = node.main_kind().map(|(k, n)| node.cells(k, n)).unwrap_or_default();
            for (t, g) in cells.iter().take(cells_w) {
                runs.push((*t, g.to_string()));
            }
            if cells_w > 0 {
                runs.push((Tone::Plain, " ".repeat(cells_w - cells.len().min(cells_w) + 1)));
            }
            let left = w.saturating_sub(width(&runs));
            runs.push((if node.ready { Tone::Plain } else { Tone::Down }, middle(&node.name, left)));
            out.push(cut(merge(runs), w));
        }
        if c.nodes.len() > fits && room > 0 {
            out.push(vec![(Tone::Dim, format!("+{} more", c.nodes.len() - fits))]);
        }
        out.truncate(rows);
        out
    }

    /// How many lines the strip would take, given as many as it likes.
    pub fn strip_height(&self) -> usize {
        self.cluster.as_ref().map(|c| 1 + c.nodes.len() + usize::from(c.waiting() > 0)).unwrap_or(1)
    }

    // ---- the boxes ----

    /// How a node's accelerators are drawn: a row of cells per kind (see
    /// [`Node::cells`]), as wide as the box, the kind's name riding on the
    /// last row when there is room. Counts that are not plain numbers keep
    /// the text they came with.
    fn gpu_lines(&self, node: &Node, inner_w: usize, tone: Tone) -> Vec<Runs> {
        let mut lines = Vec::new();
        for (kind, count) in &node.accelerators.kinds {
            let short = kind.rsplit('/').next().unwrap_or(kind);
            let Ok(n) = count.parse::<usize>() else {
                lines.push(vec![(tone, format!("{count} {short}"))]);
                continue;
            };
            if n == 0 {
                continue;
            }
            // A unit two columns wide, a space between: big enough to see
            // its colour at a glance.
            let cells = node.cells(kind, n);
            let per_row = ((inner_w + 1) / 3).max(1);
            for (r, chunk) in cells.chunks(per_row).enumerate() {
                let mut runs: Runs = Vec::new();
                for (i, (t, g)) in chunk.iter().enumerate() {
                    if i > 0 {
                        runs.push((tone, " ".to_string()));
                    }
                    runs.push((*t, g.repeat(2)));
                }
                let last = (r + 1) * per_row >= n;
                if last && width(&runs) + short.chars().count() < inner_w {
                    runs.push((tone, format!(" {short}")));
                    lines.push(merge(runs));
                } else if last {
                    lines.push(merge(runs));
                    lines.push(vec![(tone, short.to_string())]);
                } else {
                    lines.push(merge(runs));
                }
            }
        }
        if lines.is_empty() {
            lines.push(vec![(tone, "—".to_string())]);
        }
        lines
    }

    /// The node's head lines: its state and shape on one; then how loaded it
    /// is — what it is using when the cluster says so, or what its pods have
    /// asked for when there is no metrics server to ask; then how busy its
    /// GPUs are, when DCGM says.
    fn node_head(&self, node: &Node, tone: Tone) -> Vec<Runs> {
        let (dot, state) = match (node.ready, node.cordoned) {
            (false, _) => (Tone::Down, "down"),
            (true, true) => (Tone::Mid, "ready, cordoned"),
            (true, false) => (Tone::Low, "ready"),
        };
        let mut head = format!(" {state} · {} cpus · {}", node.cpus, node.memory);
        if let Some(live) = node.live_pods() {
            head = if node.info.pod_limit > 0 { format!("{head} · {live}/{} pods", node.info.pod_limit) } else { format!("{head} · {live} pods") };
        }
        if !node.taints.is_empty() {
            let taints = node.taints.iter().map(|t| t.short()).collect::<Vec<_>>().join(",");
            head = format!("{head} · tainted: {taints}");
        }
        let mut lines = vec![vec![(dot, "●".to_string()), (tone, head)]];
        let load = |label: &str, cpu: f64, mem: i64| -> Runs {
            if node.cpu_alloc > 0.0 && node.memory_alloc > 0 {
                let mut runs = vec![(tone, format!("{label:<5} cpu "))];
                runs.extend(bar_runs(cpu / node.cpu_alloc, BOX_BAR));
                runs.push((tone, " · mem ".to_string()));
                runs.extend(bar_runs(mem as f64 / node.memory_alloc as f64, BOX_BAR));
                runs
            } else {
                vec![(tone, format!("{label:<5} {} cores · {}", fmt_cores(cpu), fmt_mem(mem)))]
            }
        };
        match (node.usage, &node.pods) {
            (Some(u), _) => lines.push(load("used", u.cpu, u.memory)),
            (None, Some(_)) => {
                let (cpu, mem) = node.asked();
                lines.push(load("asked", cpu, mem));
            }
            (None, None) if self.metrics() == Metrics::No => lines.push(vec![(tone, "usage not available".to_string())]),
            _ => {}
        }
        match (&node.gpus, node.gpu_load()) {
            (_, Some((util, used, total))) => {
                let mut runs = vec![(tone, "gpu   use ".to_string())];
                runs.extend(gpu_bar(util, BOX_BAR));
                runs.push((tone, " · mem ".to_string()));
                runs.extend(bar_runs(if total > 0 { used as f64 / total as f64 } else { 0.0 }, BOX_BAR));
                lines.push(runs);
            }
            (GpuStats::Missing(_), _) => lines.push(vec![(Tone::Dim, "gpu   load not available".to_string())]),
            _ => {}
        }
        lines
    }

    /// One node drawn as a box, marked or not: its name on the frame, its
    /// shape, load and accelerators inside, a not-ready node saying so and
    /// marked with `!`. The box is `BOX_W` columns wide in all, borders
    /// included; its frame is drawn in the tone of its node, what is inside
    /// in the colours of what it says. The selected box carries a ▶ on its
    /// frame, so the cursor can be seen at a glance.
    fn node_box(&self, node: &Node, marked: bool) -> Vec<Runs> {
        let inner_w = BOX_W.saturating_sub(4);
        // A name too long for the frame loses its middle: cluster node
        // names often share a long prefix and differ at the end.
        let bang = if node.ready { "" } else { " !" };
        let name = format!("{}{bang}", middle(&node.name, BOX_W - 7 - bang.len()));
        let dashes = BOX_W.saturating_sub(name.chars().count() + 4);
        let top = if marked {
            format!("┌▶ {} {}◀┐", name, "─".repeat(dashes.saturating_sub(2)))
        } else {
            format!("┌─ {} {}┐", name, "─".repeat(dashes.saturating_sub(1)))
        };
        let tone = if node.ready { Tone::Ready } else { Tone::Down };
        let mut lines = vec![vec![(tone, top)]];
        for l in self.node_head(node, tone).into_iter().chain(self.gpu_lines(node, inner_w, tone)) {
            let l = cut(l, inner_w);
            let pad = inner_w - width(&l);
            let mut runs = vec![(tone, "│ ".to_string())];
            runs.extend(l);
            runs.push((tone, format!("{} │", " ".repeat(pad))));
            lines.push(merge(runs));
        }
        lines.push(vec![(tone, format!("└{}┘", "─".repeat(inner_w + 2)))]);
        lines
    }

    /// The summary line over the boxes: how big the cluster is, its GPUs and
    /// how busy they are, how loaded it is, what is waiting, and what the
    /// search leaves showing.
    fn summary(&self, c: &Cluster, shown: usize) -> Runs {
        let accelerators = c.accelerators();
        let in_use = c.in_use();
        let mut runs: Runs = vec![(Tone::Quiet, format!("~ {} nodes · {} ready", c.nodes.len(), c.ready()))];
        let say = |runs: &mut Runs, text: String| runs.push((Tone::Quiet, text));
        let cordoned = c.nodes.iter().filter(|n| n.cordoned).count();
        if cordoned > 0 {
            say(&mut runs, format!(" · {cordoned} cordoned"));
        }
        // In use and free are told of GPUs where there are any: summed with
        // the other kinds (an RDMA share, say) they would mean nothing.
        let gpus = c.gpus();
        if gpus > 0 {
            let used = c.gpus_held();
            say(&mut runs, format!(" · {gpus} GPUs, {used} in use, {} free", (gpus - used).max(0)));
        } else if !accelerators.is_empty() {
            say(&mut runs, format!(" · {} accelerators, {} in use", accelerators.total(), in_use.total()));
        }
        if let Some(util) = c.gpu_util() {
            say(&mut runs, " · GPUs busy ".to_string());
            runs.push((util_tone(util), format!("{util:.0}%")));
        }
        match (c.load(), c.metrics) {
            (Some((cpu, mem)), _) => {
                say(&mut runs, " · cpu ".to_string());
                runs.push((load_tone(cpu), format!("{:.0}%", cpu * 100.0)));
                say(&mut runs, " · mem ".to_string());
                runs.push((load_tone(mem), format!("{:.0}%", mem * 100.0)));
            }
            (None, Metrics::No) => say(&mut runs, " · usage not available".to_string()),
            _ => {}
        }
        if let Some(pending) = &c.pending
            && !pending.is_empty()
        {
            let asked: i64 = pending.iter().map(|p| p.gpus()).sum();
            let text = if asked > 0 { format!(" · {} pending, asking {asked} accelerators", pending.len()) } else { format!(" · {} pending", pending.len()) };
            runs.push((Tone::Down, text));
        }
        say(&mut runs, format!(" · {}", accelerators.shown()));
        if !self.node_filter.is_empty() {
            say(&mut runs, format!(" · {shown} match “{}”", self.node_filter));
        }
        merge(runs)
    }

    /// The colours a GPU can be, as a line to read them by.
    fn legend() -> Runs {
        let mut runs = vec![(Tone::Quiet, "  GPU  ".to_string()), (Tone::Dim, FREE.repeat(2)), (Tone::Plain, " free".to_string())];
        for (util, said) in [(0.0, "held, idle"), (20.0, "<30%"), (45.0, "<60%"), (75.0, "<90%"), (100.0, "90%+")] {
            runs.push((Tone::Plain, "   ".to_string()));
            runs.push((util_tone(util), HELD.repeat(2)));
            runs.push((Tone::Plain, format!(" {said}")));
        }
        runs
    }

    /// The lines over the first row of boxes: the summary, the GPU legend
    /// when there are GPUs DCGM reports, and a blank.
    fn boxes_head(&self, c: &Cluster, shown: usize) -> Vec<Runs> {
        let mut head = vec![self.summary(c, shown)];
        if c.any_gpu_stats() {
            head.push(Self::legend());
        }
        head.push(Vec::new());
        if shown == 0 && !self.node_filter.is_empty() {
            head.push(vec![(Tone::Quiet, format!("~ no node, and no pod on one, matches “{}”", self.node_filter))]);
        }
        head
    }

    /// The lines of the boxes view: what the cluster is, then the nodes as
    /// boxes, as many side by side as the width has room for. More nodes
    /// than fit make further rows, which the scroll moves through.
    fn boxes_lines(&self) -> Vec<Runs> {
        let Some(c) = &self.cluster else {
            let text = if self.loading { "reading the cluster…".to_string() } else if self.said.is_empty() { "…".to_string() } else { self.said.clone() };
            return vec![vec![(Tone::Quiet, format!("~ {text}"))]];
        };
        let visible = self.visible();
        let mut lines = self.boxes_head(c, visible.len());
        let per_row = self.per_row();
        for (r, row) in visible.chunks(per_row).enumerate() {
            let boxes: Vec<Vec<Runs>> = row.iter().enumerate().map(|(b, &i)| self.node_box(&c.nodes[i], r * per_row + b == self.sel)).collect();
            let tall = boxes.iter().map(|b| b.len()).max().unwrap_or(0);
            for i in 0..tall {
                // Each box's piece of the line, padded to the box width, a
                // space between boxes.
                let mut runs: Runs = Vec::new();
                for (b, lines) in boxes.iter().enumerate() {
                    if b > 0 {
                        runs.push((Tone::Plain, " ".to_string()));
                    }
                    match lines.get(i) {
                        Some(l) => {
                            let pad = BOX_W.saturating_sub(width(l));
                            runs.extend(l.iter().cloned());
                            if b + 1 < boxes.len() {
                                runs.push((Tone::Plain, " ".repeat(pad)));
                            }
                        }
                        None if b + 1 < boxes.len() => runs.push((Tone::Plain, " ".repeat(BOX_W))),
                        None => {}
                    }
                }
                lines.push(merge(runs));
            }
            lines.push(Vec::new());
        }
        if !self.said.is_empty() {
            lines.push(vec![(Tone::Quiet, format!("~ {}", self.said))]);
        }
        lines
    }

    // ---- pages ----

    /// Pods the search leaves, in the order asked for; grouped, the pods of
    /// one owner together, the groups in the order of their first pod.
    fn pods_shown<'a>(&self, pods: &'a [Pod]) -> Vec<&'a Pod> {
        let terms = Self::terms(&self.pod_filter);
        let mut shown: Vec<&Pod> = pods.iter().filter(|p| p.matches(&terms)).collect();
        shown.sort_by(|a, b| {
            let o = self.sort.order(a, b);
            if self.sort_rev { o.reverse() } else { o }
        });
        if self.grouped {
            let mut first: BTreeMap<String, usize> = BTreeMap::new();
            for (i, p) in shown.iter().enumerate() {
                first.entry(owner_of(p)).or_insert(i);
            }
            shown.sort_by_key(|p| first[&owner_of(p)]);
        }
        shown
    }

    /// Pods as a table: a header, then a pod a line under a cursor column,
    /// columns sized to what is in them and the name taking what is left of
    /// the width; grouped, a line over each owner's pods. Where DCGM says
    /// which GPUs a pod has, how busy they are rides in its ACCEL column.
    fn pod_table(&self, pods: &[&Pod], gpus: &BTreeMap<(String, String), Vec<&GpuStat>>, sel: usize, out: &mut Built) {
        let util_of = |p: &Pod| -> Option<f64> {
            let held = gpus.get(&p.key())?;
            let u: Vec<f64> = held.iter().filter_map(|g| g.util).collect();
            (!u.is_empty()).then(|| u.iter().sum::<f64>() / u.len() as f64)
        };
        let cell = |p: &Pod| -> [String; 7] {
            let pair = |used: Option<String>, asked: String| format!("{}/{asked}", used.unwrap_or_else(|| "—".to_string()));
            let gpus = match (p.gpus(), util_of(p)) {
                (0, _) => "·".to_string(),
                (n, Some(u)) => format!("{n} {u:>3.0}%"),
                (n, None) => n.to_string(),
            };
            [
                p.status.clone(),
                format!("{}/{}", p.ready.0, p.ready.1),
                p.restarts.to_string(),
                pair(p.usage.map(|u| fmt_cores(u.cpu)), fmt_cores(p.cpu_asked)),
                pair(p.usage.map(|u| fmt_mem(u.memory)), fmt_mem(p.memory_asked)),
                gpus,
                p.age.map(fmt_age).unwrap_or_else(|| "?".to_string()),
            ]
        };
        const HEAD: [&str; 7] = ["STATUS", "READY", "RESTARTS", "CPU use/ask", "MEM use/ask", "ACCEL", "AGE"];
        let rows: Vec<[String; 7]> = pods.iter().map(|p| cell(p)).collect();
        let mut widths: [usize; 7] = HEAD.map(|h| h.chars().count());
        for r in &rows {
            for (w, c) in widths.iter_mut().zip(r.iter()) {
                *w = (*w).max(c.chars().count());
            }
        }
        widths[0] = widths[0].min(18);
        let ns_w = pods.iter().map(|p| p.namespace.chars().count()).max().unwrap_or(0).clamp(9, 22);
        let fixed: usize = widths.iter().sum::<usize>() + 2 * widths.len() + ns_w + 2 + 2;
        let name_w = self.width.saturating_sub(fixed + 1).max(12);
        let line = |mark: &str, ns: &str, name: &str, cells: &[String], tone: Tone, accel: Tone| -> Runs {
            let mut runs = vec![(tone, format!("{mark}{}  {}", fit(ns, ns_w), fit(name, name_w)))];
            for (i, (c, w)) in cells.iter().zip(widths.iter()).enumerate() {
                // Status reads from the left; counts and pairs from the right.
                let text = if i == 0 { format!("  {}", fit(c, *w)) } else { format!("  {c:>w$}") };
                runs.push((if i == 5 { accel } else { tone }, text));
            }
            if let Some((_, last)) = runs.last_mut() {
                *last = last.trim_end().to_string();
            }
            merge(runs)
        };
        out.lines.push(line("  ", "NAMESPACE", "NAME", &HEAD.map(String::from), Tone::Quiet, Tone::Quiet));
        let mut group: Option<String> = None;
        for (i, (p, r)) in pods.iter().zip(rows.iter()).enumerate() {
            if self.grouped {
                let owner = owner_of(p);
                if group.as_ref() != Some(&owner) {
                    let mine: Vec<&&Pod> = pods.iter().filter(|q| owner_of(q) == owner).collect();
                    let gpus: i64 = mine.iter().map(|q| q.gpus()).sum();
                    let cpu: f64 = mine.iter().map(|q| q.cpu()).sum();
                    let mut head = format!("  ▸ {owner} · {} pods · {} cores", mine.len(), fmt_cores(cpu));
                    if gpus > 0 {
                        head = format!("{head} · {gpus} accelerators");
                    }
                    out.lines.push(vec![(Tone::Quiet, head)]);
                    group = Some(owner);
                }
            }
            let tone = p.tone();
            let accel = util_of(p).map(util_tone).unwrap_or(tone);
            out.rows.push((out.lines.len(), p.namespace.clone(), p.name.clone()));
            out.lines.push(line(if i == sel { "▶ " } else { "  " }, &p.namespace, &p.name, r, tone, accel));
        }
    }

    /// The page of one node: what it is and how loaded, its GPUs, its recent
    /// warnings, then its pods, searched and sorted, under a cursor.
    fn node_page(&self, node: &Node, sel: usize) -> Built {
        let mut out = Built { lines: Vec::new(), rows: Vec::new(), pods_at: None };
        let lines = &mut out.lines;
        let fact = |lines: &mut Vec<Runs>, what: &str, that: &str| {
            lines.push(vec![(Tone::Plain, format!("{what:<13} {that}"))]);
        };
        // A gauge: its label, a coloured bar where there is a whole to
        // measure against, and the figures after it.
        let gauge = |lines: &mut Vec<Runs>, what: &str, bar: Option<Runs>, said: String| {
            let mut runs = vec![(Tone::Plain, format!("{what:<13} "))];
            match bar {
                Some(b) => {
                    runs.extend(b);
                    runs.push((Tone::Plain, format!("  {said}")));
                }
                None => runs.push((Tone::Plain, said)),
            }
            lines.push(runs);
        };
        let share = |of: f64, total: f64| (total > 0.0).then(|| bar_runs(of / total, 20));
        let state = match (node.ready, node.cordoned) {
            (false, _) => "not ready",
            (true, true) => "ready, cordoned: taking no new work",
            (true, false) => "ready",
        };
        let tone = if !node.ready { Tone::Down } else if node.cordoned { Tone::Mid } else { Tone::Quiet };
        lines.push(vec![(tone, format!("~ {state} · {} cpus · {}", node.cpus, node.memory))]);
        lines.push(Vec::new());

        // Load: what it is using against what it can give, and what its pods
        // have asked for — the scheduler's view, there with or without metrics.
        let (cpu_asked, mem_asked) = node.asked();
        if let Some(u) = node.usage {
            gauge(lines, "cpu used", share(u.cpu, node.cpu_alloc), format!("{} of {} cores", fmt_cores(u.cpu), fmt_cores(node.cpu_alloc)));
        }
        if node.pods.is_some() {
            gauge(lines, "cpu asked", share(cpu_asked, node.cpu_alloc), format!("{} of {} cores", fmt_cores(cpu_asked), fmt_cores(node.cpu_alloc)));
        }
        if let Some(u) = node.usage {
            gauge(lines, "memory used", share(u.memory as f64, node.memory_alloc as f64), format!("{} of {}", fmt_mem(u.memory), fmt_mem(node.memory_alloc)));
        }
        if node.pods.is_some() {
            gauge(lines, "memory asked", share(mem_asked as f64, node.memory_alloc as f64), format!("{} of {}", fmt_mem(mem_asked), fmt_mem(node.memory_alloc)));
        }
        if node.usage.is_none() && self.metrics() == Metrics::No {
            fact(lines, "used", "not available: the cluster has no metrics server");
        }
        if let Some(live) = node.live_pods()
            && node.info.pod_limit > 0
        {
            gauge(lines, "pods", share(live as f64, node.info.pod_limit as f64), format!("{live} of {}", node.info.pod_limit));
        }
        // A line per kind of accelerator: how many of them the pods hold.
        let mut label = "accelerators";
        for (kind, count) in &node.accelerators.kinds {
            match count.parse::<i64>() {
                Ok(0) => continue,
                Ok(n) => {
                    let used = node.in_use.count(kind);
                    gauge(lines, label, share(used as f64, n as f64), format!("{used} of {n} {kind} in use"));
                }
                Err(_) => fact(lines, label, &format!("{count} {kind}")),
            }
            label = "";
        }
        if let Some((util, used, total)) = node.gpu_load() {
            gauge(lines, "gpus busy", Some(gpu_bar(util, 20)), "on average".to_string());
            gauge(lines, "gpu memory", share(used as f64, total as f64), format!("{} of {}", fmt_mem(used * 1024), fmt_mem(total * 1024)));
        }

        // The GPUs one a row, when DCGM says what they are doing.
        match &node.gpus {
            GpuStats::Found(stats) if !stats.is_empty() => {
                lines.push(Vec::new());
                lines.push(vec![(Tone::Quiet, format!("{:<5} {:<25} {:<29} {:>5} {:>6} {:>4}  HELD BY", "GPU", "BUSY", "MEMORY", "TEMP", "POWER", "XID"))]);
                for g in stats {
                    let mut runs = vec![(Tone::Plain, format!("{:<5} ", g.index))];
                    match g.util {
                        Some(u) => runs.extend(gpu_bar(u / 100.0, 20)),
                        None => runs.push((Tone::Dim, format!("{:<25}", "—"))),
                    }
                    match (g.mem_used, g.mem_total()) {
                        (Some(used), Some(total)) if total > 0 => {
                            runs.push((Tone::Plain, " ".to_string()));
                            runs.extend(bar_runs(used as f64 / total as f64, 10));
                            runs.push((Tone::Plain, format!(" {:>13}", format!("{}/{}", fmt_mem(used * 1024), fmt_mem(total * 1024)))));
                        }
                        _ => runs.push((Tone::Dim, format!(" {:<29}", "—"))),
                    }
                    let temp = g.temp.map(|t| format!("{t:.0}°C")).unwrap_or_else(|| "—".into());
                    let temp_tone = match g.temp {
                        Some(t) if t >= 85.0 => Tone::High,
                        Some(t) if t >= 75.0 => Tone::Mid,
                        _ => Tone::Plain,
                    };
                    runs.push((temp_tone, format!(" {temp:>5}")));
                    runs.push((Tone::Plain, format!(" {:>6}", g.power.map(|p| format!("{p:.0}W")).unwrap_or_else(|| "—".into()))));
                    match g.xid {
                        Some(x) if x != 0 => runs.push((Tone::High, format!(" {x:>4}"))),
                        _ => runs.push((Tone::Dim, format!(" {:>4}", "·"))),
                    }
                    let held = g.pod.as_ref().map(|(ns, n)| format!("{ns}/{n}")).unwrap_or_else(|| "·".into());
                    runs.push((if g.pod.is_some() { Tone::Plain } else { Tone::Dim }, format!("  {held}")));
                    lines.push(merge(runs));
                }
            }
            GpuStats::Missing(why) => {
                lines.push(Vec::new());
                lines.push(vec![(Tone::Dim, format!("{:<13} not available: {why}", "gpu load"))]);
            }
            _ => {}
        }
        lines.push(Vec::new());

        // What the machine is.
        for (label, key) in [("gpu", "gpu.product"), ("gpu count", "gpu.count"), ("gpu family", "gpu.family"), ("gpu memory", "gpu.memory")] {
            if let Some(v) = node.labels.get(key) {
                // The GPU's memory is labelled in MiB.
                let v = match (key, v.parse::<i64>()) {
                    ("gpu.memory", Ok(mib)) => fmt_mem(mib * 1024),
                    _ => v.clone(),
                };
                fact(lines, label, &v);
            }
        }
        match (node.labels.get("mig.strategy"), node.labels.get("mig.state")) {
            (None, None) => {}
            (s, st) => fact(lines, "mig", &[s.map(|s| format!("strategy {s}")), st.map(|s| format!("config {s}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
        }
        let i = &node.info;
        for (label, v) in [
            ("driver", node.labels.get("driver").cloned().unwrap_or_default()),
            ("kubelet", i.kubelet.clone()),
            ("runtime", i.runtime.clone()),
            ("os", [i.os_image.as_str(), i.arch.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ")),
            ("kernel", i.kernel.clone()),
            ("address", i.address.clone().unwrap_or_default()),
            ("instance", node.labels.get("instance").cloned().unwrap_or_default()),
            ("zone", [node.labels.get("region"), node.labels.get("zone")].into_iter().flatten().cloned().collect::<Vec<_>>().join(" · ")),
            ("age", i.age.map(fmt_age).unwrap_or_default()),
        ] {
            if !v.is_empty() {
                fact(lines, label, &v);
            }
        }
        if !node.allocatable.is_empty() {
            let alloc: Vec<String> = node.allocatable.iter().map(|(k, v)| format!("{v} {k}")).collect();
            fact(lines, "allocatable", &alloc.join(", "));
        }
        for (n, t) in node.taints.iter().enumerate() {
            fact(lines, if n == 0 { "taints" } else { "" }, &t.shown());
        }
        // Ready is in the head; any other condition that holds is trouble.
        let trouble: Vec<&str> = node.conditions.iter().map(|c| c.as_str()).filter(|c| *c != "Ready").collect();
        if !trouble.is_empty() {
            lines.push(vec![(Tone::Down, format!("{:<13} {}", "conditions", trouble.join(", ")))]);
        }

        // What has gone wrong lately, on the node or its pods.
        self.events_lines(lines, &node.events, "warnings on this node and its pods");
        lines.push(Vec::new());

        match &node.pods {
            None => lines.push(vec![(Tone::Quiet, "~ the pods on this node could not be listed".to_string())]),
            Some(pods) if pods.is_empty() => lines.push(vec![(Tone::Quiet, "~ no pods on this node".to_string())]),
            Some(pods) => {
                let running = pods.iter().filter(|p| p.phase == "Running").count();
                let head = format!("~ {} pods, {running} running", pods.len());
                self.pods_section(&mut out, pods, &node.gpus_by_pod(), sel, head, "on this node");
            }
        }
        out
    }

    /// The pods of a page under their heading: searched, sorted, grouped.
    fn pods_section(&self, out: &mut Built, pods: &[Pod], gpus: &BTreeMap<(String, String), Vec<&GpuStat>>, sel: usize, head: String, where_: &str) {
        let shown = self.pods_shown(pods);
        let mut head = format!("{head} · {}", self.sort.said(self.sort_rev));
        if self.grouped {
            head = format!("{head} · grouped by owner");
        }
        if !self.pod_filter.is_empty() {
            head = format!("{head} · {} match “{}”", shown.len(), self.pod_filter);
        }
        out.pods_at = Some(out.lines.len());
        out.lines.push(vec![(Tone::Quiet, head)]);
        if shown.is_empty() {
            out.lines.push(vec![(Tone::Quiet, format!("~ no pod {where_} matches “{}”", self.pod_filter))]);
        } else {
            self.pod_table(&shown, gpus, sel.min(shown.len() - 1), out);
        }
    }

    /// Warning events under a heading, newest first, at most ten.
    fn events_lines(&self, lines: &mut Vec<Runs>, events: &[Event], what: &str) {
        if !self.cluster.as_ref().is_some_and(|c| c.events_listed) {
            lines.push(Vec::new());
            lines.push(vec![(Tone::Dim, format!("~ {what}: events could not be listed"))]);
            return;
        }
        if events.is_empty() {
            return;
        }
        lines.push(Vec::new());
        let more = events.len().saturating_sub(10);
        lines.push(vec![(Tone::Quiet, if more > 0 { format!("~ {what}, the latest 10 of {}", events.len()) } else { format!("~ {what}") })]);
        for e in events.iter().take(10) {
            let reason = if e.count > 1 { format!("{} ×{}", e.reason, e.count) } else { e.reason.clone() };
            let age = e.age.map(fmt_age).unwrap_or_else(|| "?".into());
            lines.push(vec![(Tone::Down, format!("{age:>4}  {}  {}  {}", fit(&e.object, 34), fit(&reason, 22), e.message.replace('\n', " ")))]);
        }
    }

    /// The page of the pods waiting for a node, and why.
    fn pending_page(&self, sel: usize) -> Built {
        let mut out = Built { lines: Vec::new(), rows: Vec::new(), pods_at: None };
        match self.cluster.as_ref().and_then(|c| c.pending.as_ref()) {
            None => out.lines.push(vec![(Tone::Quiet, "~ pods could not be listed".to_string())]),
            Some(p) if p.is_empty() => out.lines.push(vec![(Tone::Quiet, "~ no pod is waiting for a node".to_string())]),
            Some(pods) => {
                let asked: i64 = pods.iter().map(|p| p.gpus()).sum();
                let head = format!("~ {} pods waiting for a node, asking {asked} accelerators", pods.len());
                self.pods_section(&mut out, pods, &BTreeMap::new(), sel, head, "waiting");
                // Why the one under the cursor waits.
                let shown = self.pods_shown(pods);
                if let Some(p) = shown.get(sel.min(shown.len().saturating_sub(1)))
                    && let Some(m) = &p.message
                {
                    out.lines.push(Vec::new());
                    out.lines.push(vec![(Tone::Quiet, format!("~ why {} waits", p.name))]);
                    for l in wrap(m, self.width.saturating_sub(4)) {
                        out.lines.push(vec![(Tone::Down, format!("  {l}"))]);
                    }
                }
            }
        }
        out
    }

    /// The page of one pod: what it is, its GPUs, why it waits, its
    /// containers, its events, and the tail of its logs.
    fn pod_page(&self, pod: &Pod, node: Option<&Node>) -> Vec<Runs> {
        let mut lines: Vec<Runs> = Vec::new();
        let fact = |lines: &mut Vec<Runs>, what: &str, that: &str| {
            if !that.is_empty() {
                lines.push(vec![(Tone::Plain, format!("{what:<13} {that}"))]);
            }
        };
        let tone = match pod.tone() {
            Tone::Plain => Tone::Quiet,
            t => t,
        };
        lines.push(vec![(tone, format!("~ {} · {}/{} ready · {} restarts", pod.status, pod.ready.0, pod.ready.1, pod.restarts))]);
        lines.push(Vec::new());
        fact(&mut lines, "node", pod.node.as_deref().unwrap_or("not placed yet"));
        fact(&mut lines, "owner", pod.owner.as_deref().unwrap_or("none: a bare pod"));
        fact(&mut lines, "qos", &pod.qos);
        fact(&mut lines, "age", &pod.age.map(fmt_age).unwrap_or_default());
        let used = |u: Option<String>| u.map(|u| format!(", using {u}")).unwrap_or_default();
        fact(&mut lines, "cpu", &format!("asks {}{}", fmt_cores(pod.cpu_asked), used(pod.usage.map(|u| fmt_cores(u.cpu)))));
        fact(&mut lines, "memory", &format!("asks {}{}", fmt_mem(pod.memory_asked), used(pod.usage.map(|u| fmt_mem(u.memory)))));
        let acc: Vec<String> = pod.accelerators.iter().map(|(k, v)| format!("{v} {k}")).collect();
        fact(&mut lines, "accelerators", &acc.join(", "));
        // Which GPUs it has, and how busy each is.
        if let Some(held) = node.map(|n| n.gpus_by_pod()).and_then(|mut by| by.remove(&pod.key())) {
            let mut runs = vec![(Tone::Plain, format!("{:<13}", "gpus"))];
            for g in held {
                runs.push((Tone::Plain, format!(" gpu {} ", g.index)));
                match g.util {
                    Some(u) => runs.push((util_tone(u), format!("{} {u:.0}%", HELD.repeat(2)))),
                    None => runs.push((Tone::Dim, "—".to_string())),
                }
                runs.push((Tone::Plain, " ".to_string()));
            }
            lines.push(merge(runs));
        }
        if let Some(m) = &pod.message {
            lines.push(Vec::new());
            for (i, l) in wrap(m, self.width.saturating_sub(14)).into_iter().enumerate() {
                lines.push(vec![(Tone::Down, format!("{:<13} {l}", if i == 0 { "why" } else { "" }))]);
            }
        }
        if !pod.containers.is_empty() {
            lines.push(Vec::new());
            lines.push(vec![(Tone::Quiet, format!("~ {} containers", pod.containers.len()))]);
            for c in &pod.containers {
                let t = if c.ready { Tone::Plain } else { Tone::Down };
                lines.push(vec![(t, format!("{} · {} · {} restarts{}", c.name, c.state, c.restarts, if c.ready { "" } else { " · not ready" }))]);
                lines.push(vec![(Tone::Dim, format!("  image  {}", c.image))]);
                if !c.requests.is_empty() {
                    lines.push(vec![(Tone::Dim, format!("  asks   {}", c.requests))]);
                }
                if !c.limits.is_empty() {
                    lines.push(vec![(Tone::Dim, format!("  limit  {}", c.limits))]);
                }
                if let Some(last) = &c.last {
                    lines.push(vec![(Tone::Down, format!("  last ended: {last}"))]);
                }
            }
        }
        self.events_lines(&mut lines, &pod.events, "warnings on this pod");
        lines.push(Vec::new());
        // The tail of its logs.
        let n = pod.containers.len();
        let container = pod.containers.get(self.container % n.max(1)).map(|c| c.name.as_str()).unwrap_or("");
        let of = if n > 1 { format!(" of {container} ({} of {n}; c for the next)", self.container % n + 1) } else { String::new() };
        match self.logs.as_ref().filter(|l| l.key.namespace == pod.namespace && l.key.pod == pod.name && l.key.container == container) {
            _ if n == 0 => lines.push(vec![(Tone::Quiet, "~ no containers to read logs of".to_string())]),
            None | Some(Logs { lines: None, .. }) => lines.push(vec![(Tone::Quiet, format!("~ reading the logs{of}…"))]),
            Some(Logs { lines: Some(Err(e)), .. }) => lines.push(vec![(Tone::Dim, format!("~ the logs{of} could not be read: {e}"))]),
            Some(Logs { lines: Some(Ok(l)), .. }) if l.is_empty() => lines.push(vec![(Tone::Quiet, format!("~ no logs{of} yet"))]),
            Some(Logs { lines: Some(Ok(l)), .. }) => {
                lines.push(vec![(Tone::Quiet, format!("~ the last {} lines of the logs{of}", l.len()))]);
                for line in l {
                    lines.push(vec![(Tone::Plain, format!("  {line}"))]);
                }
            }
        }
        lines
    }

    /// The page in front, built: its lines and where its pods are.
    fn build(&self) -> Built {
        let Some(o) = self.stack.last() else {
            return Built { lines: self.boxes_lines(), rows: Vec::new(), pods_at: None };
        };
        let gone = |what: String| Built { lines: vec![vec![(Tone::Down, format!("~ {what} is no longer in the cluster: esc goes back"))]], rows: Vec::new(), pods_at: None };
        if self.cluster.is_none() {
            return Built { lines: vec![vec![(Tone::Quiet, "~ reading the cluster…".to_string())]], rows: Vec::new(), pods_at: None };
        }
        match &o.page {
            Page::Node(name) => match self.node_named(name) {
                Some(n) => self.node_page(n, o.sel),
                None => gone(name.clone()),
            },
            Page::Pending => self.pending_page(o.sel),
            Page::Pod { namespace, name } => match self.find_pod(namespace, name) {
                Some((p, n)) => Built { lines: self.pod_page(p, n), rows: Vec::new(), pods_at: None },
                None => gone(format!("{namespace}/{name}")),
            },
        }
    }

    /// All the lines of whichever view the window is in.
    pub fn lines(&self) -> Vec<Runs> {
        self.build().lines
    }

    // ---- the cursor and keys ----

    /// Each showing node's box: the hit map for a click on one.
    pub fn box_hits(&self) -> Vec<BoxHit> {
        if self.is_open() || self.cluster.is_none() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        self.walk_rows(|first, at, tall, count| {
            for b in 0..count {
                let x = b * (BOX_W + 1);
                hits.push(BoxHit { at: first + b, lines: at..at + tall, columns: x..x + BOX_W });
            }
        });
        hits
    }

    /// Go over the rows of boxes: the place of the row's first node, the
    /// line the row starts at, how tall it is, and how many boxes are in it.
    fn walk_rows(&self, mut each: impl FnMut(usize, usize, usize, usize)) {
        let Some(c) = &self.cluster else { return };
        let visible = self.visible();
        let per_row = self.per_row();
        let mut at = self.boxes_head(c, visible.len()).len();
        for (r, chunk) in visible.chunks(per_row).enumerate() {
            let tall = chunk.iter().map(|&i| self.node_box(&c.nodes[i], false).len()).max().unwrap_or(0);
            each(r * per_row, at, tall, chunk.len());
            at += tall + 1; // the row, and the blank line after it
        }
    }

    /// A click on the box of the `at`th showing node: the first puts the
    /// cursor on it, a second opens it.
    pub fn click(&mut self, at: usize) {
        if self.sel == at {
            self.open_selected();
        } else {
            self.sel = at;
        }
    }

    fn push(&mut self, page: Page) {
        self.stack.push(Opened { page, sel: 0, scroll: 0 });
        self.typing = false;
    }

    /// Back a page; leaving a list of pods lets go of its search.
    fn pop(&mut self) {
        if let Some(o) = self.stack.pop()
            && !matches!(o.page, Page::Pod { .. })
        {
            self.pod_filter.clear();
        }
    }

    /// Open the node under the cursor. A search that found it by its pods
    /// carries over to them, so what was looked for is what is shown.
    fn open_selected(&mut self) {
        let Some(&i) = self.visible().get(self.sel) else { return };
        let node = &self.nodes()[i];
        let terms = Self::terms(&self.node_filter);
        let by_pods = !terms.is_empty() && node.pods.iter().flatten().any(|p| p.matches(&terms));
        let name = node.name.clone();
        self.pod_filter = if by_pods { self.node_filter.clone() } else { String::new() };
        self.push(Page::Node(name));
    }

    /// Which logs the open pod wants: marks them as being read, keeping the
    /// last ones on screen while the same are read again. Asked when a pod
    /// opens, its container changes, and at each read of the cluster, so the
    /// tail follows the pod.
    pub fn want_logs(&mut self) -> Option<LogKey> {
        let Some(Page::Pod { namespace, name }) = self.page().cloned() else { return None };
        let (pod, _) = self.find_pod(&namespace, &name)?;
        let n = pod.containers.len();
        let container = pod.containers.get(self.container % n.max(1))?.name.clone();
        let key = LogKey { namespace, pod: name, container };
        match &self.logs {
            Some(l) if l.key == key => {}
            _ => self.logs = Some(Logs { key: key.clone(), lines: None }),
        }
        Some(key)
    }

    /// The logs read for a pod, kept if they are still the ones wanted.
    pub fn got_logs(&mut self, key: LogKey, lines: Result<Vec<String>, String>) {
        if let Some(l) = &mut self.logs
            && l.key == key
        {
            l.lines = Some(lines);
        }
    }

    /// The search changed: start from the top of what it leaves.
    /// Where the page scrolls to put its pods at the top, as far as there
    /// is page below to let it.
    fn pods_top(&self) -> Option<usize> {
        let built = self.build();
        let last = built.lines.len().saturating_sub(self.room.max(1));
        built.pods_at.map(|at| at.min(last))
    }

    /// A search changed: back to the first match. On a page of pods the
    /// page snaps to the pods, so what the search finds is what is in view.
    fn searched(&mut self) {
        let pods_at = if self.stack.is_empty() { None } else { self.pods_top() };
        match self.stack.last_mut() {
            Some(o) => {
                o.sel = 0;
                o.scroll = pods_at.unwrap_or(0);
            }
            None => {
                self.sel = 0;
                self.scroll = 0;
            }
        }
    }

    /// A key pressed in the window. While a search is typed, letters go to
    /// it and the arrows still move. Otherwise the boxes are walked with the
    /// arrows, enter opens one, a node's pods are walked, searched, sorted
    /// and opened, and a pod's page scrolls; asking again reads the cluster
    /// afresh.
    pub fn key(&mut self, key: KeyEvent, room: usize) -> Act {
        self.room = room.max(1);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Act::Close;
        }
        let searchable = !matches!(self.page(), Some(Page::Pod { .. }));
        if self.typing {
            let filter = if self.is_open() { &mut self.pod_filter } else { &mut self.node_filter };
            match key.code {
                KeyCode::Esc => {
                    filter.clear();
                    self.typing = false;
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Enter => {
                    self.typing = false;
                    return Act::Nothing;
                }
                KeyCode::Backspace => {
                    filter.pop();
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Char('u') if ctrl => {
                    filter.clear();
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Char(c) if !ctrl => {
                    filter.push(c);
                    self.searched();
                    return Act::Nothing;
                }
                // Anything else — the arrows, paging — moves as it would.
                _ => {}
            }
        } else if key.code == KeyCode::Char('/') && searchable {
            self.typing = true;
            // Starting a search on a page of pods brings the pods into view.
            if self.is_open() {
                let pods_at = self.pods_top();
                if let (Some(at), Some(o)) = (pods_at, self.stack.last_mut()) {
                    o.scroll = at;
                }
            }
            return Act::Nothing;
        }
        match self.page() {
            None => self.boxes_key(key),
            Some(Page::Pod { .. }) => self.pod_key(key),
            Some(_) => self.list_key(key),
        }
    }

    /// Keys on a page of pods: a node's, or the waiting ones.
    fn list_key(&mut self, key: KeyEvent) -> Act {
        let built = self.build();
        let count = built.rows.len();
        let page = self.room.saturating_sub(1).max(1);
        let filter_set = !self.pod_filter.is_empty();
        let Some(o) = self.stack.last_mut() else { return Act::Nothing };
        match key.code {
            // Esc first lets go of a search, then goes back.
            KeyCode::Esc if filter_set => {
                self.pod_filter.clear();
                o.sel = 0;
                o.scroll = built.pods_at.unwrap_or(0).min(built.lines.len().saturating_sub(self.room.max(1)));
                return Act::Nothing;
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                self.pop();
                return Act::Nothing;
            }
            // Up past the first pod reads back up the page: the node's
            // facts and GPUs above the table.
            KeyCode::Up | KeyCode::Char('k') if o.sel == 0 => {
                o.scroll = o.scroll.saturating_sub(1);
                return Act::Nothing;
            }
            KeyCode::PageUp if o.sel == 0 => {
                o.scroll = o.scroll.saturating_sub(page);
                return Act::Nothing;
            }
            KeyCode::Up | KeyCode::Char('k') => o.sel = o.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => o.sel = (o.sel + 1).min(count.saturating_sub(1)),
            KeyCode::PageUp => o.sel = o.sel.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => o.sel = (o.sel + page).min(count.saturating_sub(1)),
            KeyCode::Home | KeyCode::Char('g') => {
                o.sel = 0;
                o.scroll = 0;
                return Act::Nothing;
            }
            KeyCode::End | KeyCode::Char('G') => o.sel = count.saturating_sub(1),
            KeyCode::Char('s') => self.sort = self.sort.next(),
            KeyCode::Char('S') => self.sort_rev = !self.sort_rev,
            KeyCode::Char('o') => self.grouped = !self.grouped,
            KeyCode::Char('r') => return Act::Refresh,
            KeyCode::Char('y') => {
                return match &o.page {
                    Page::Node(name) => Act::Copy(format!("kubectl describe node {name}")),
                    _ => Act::Copy("kubectl get pods -A --field-selector=status.phase=Pending".to_string()),
                };
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some((_, ns, name)) = built.rows.get(o.sel.min(count.saturating_sub(1))) {
                    let page = Page::Pod { namespace: ns.clone(), name: name.clone() };
                    self.container = 0;
                    self.logs = None;
                    self.push(page);
                    return Act::Logs;
                }
                return Act::Nothing;
            }
            _ => return Act::Nothing,
        }
        self.follow_row();
        Act::Nothing
    }

    /// Keep the pod under the cursor on screen, with the table's header when
    /// it is the first.
    fn follow_row(&mut self) {
        let built = self.build();
        let room = self.room.max(1);
        let Some(o) = self.stack.last_mut() else { return };
        let Some(&(line, ..)) = built.rows.get(o.sel.min(built.rows.len().saturating_sub(1))) else { return };
        let top = if o.sel == 0 { line.saturating_sub(2) } else { line };
        if top < o.scroll {
            o.scroll = top;
        } else if line >= o.scroll + room {
            o.scroll = line + 1 - room;
        }
    }

    /// Keys on a pod's page.
    fn pod_key(&mut self, key: KeyEvent) -> Act {
        let total = self.lines().len();
        let room = self.room.max(1);
        let last = total.saturating_sub(room);
        let page = room.saturating_sub(1).max(1);
        let Some(Page::Pod { namespace, name }) = self.page().cloned() else { return Act::Nothing };
        let container = self.logs.as_ref().map(|l| l.key.container.clone()).unwrap_or_default();
        let Some(o) = self.stack.last_mut() else { return Act::Nothing };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                self.pop();
                self.logs = None;
            }
            KeyCode::Up | KeyCode::Char('k') => o.scroll = o.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => o.scroll = (o.scroll + 1).min(last),
            KeyCode::PageUp => o.scroll = o.scroll.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => o.scroll = (o.scroll + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => o.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => o.scroll = last,
            KeyCode::Char('c') => {
                self.container += 1;
                return Act::Logs;
            }
            KeyCode::Char('l') => {
                self.logs = None;
                return Act::Logs;
            }
            KeyCode::Char('r') => return Act::Refresh,
            KeyCode::Char('y') => return Act::Copy(format!("kubectl describe pod -n {namespace} {name}")),
            KeyCode::Char('Y') => {
                let c = if container.is_empty() { String::new() } else { format!(" -c {container}") };
                return Act::Copy(format!("kubectl logs -f -n {namespace} {name}{c}"));
            }
            _ => {}
        }
        Act::Nothing
    }

    fn boxes_key(&mut self, key: KeyEvent) -> Act {
        let room = self.room;
        let count = self.visible().len();
        let end = count.saturating_sub(1);
        let per_row = self.per_row();
        // A page is as many rows of boxes as the window holds, at least one.
        let tall = self.visible().first().map(|&i| self.node_box(&self.nodes()[i], false).len() + 1).unwrap_or(1);
        let page = per_row * (room / tall).max(1);
        match key.code {
            KeyCode::Esc if !self.node_filter.is_empty() => {
                self.node_filter.clear();
                self.searched();
            }
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            // The cursor moves between nodes, whole boxes at a time: across a
            // row with left and right, between rows with up and down; the
            // scroll follows to keep it on screen.
            KeyCode::Left | KeyCode::Char('h') => self.sel = self.sel.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') => self.sel = (self.sel + 1).min(end),
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(per_row),
            KeyCode::Down | KeyCode::Char('j') => {
                // Down from the row above the last, short one lands on its end.
                if self.sel / per_row < end / per_row {
                    self.sel = (self.sel + per_row).min(end);
                }
            }
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.sel = (self.sel + page).min(end),
            KeyCode::Home | KeyCode::Char('g') => self.sel = 0,
            KeyCode::End | KeyCode::Char('G') => self.sel = end,
            KeyCode::Char('r') => return Act::Refresh,
            KeyCode::Char('p') => {
                self.pod_filter.clear();
                self.push(Page::Pending);
                return Act::Nothing;
            }
            KeyCode::Enter => self.open_selected(),
            _ => {}
        }
        self.sel = self.sel.min(end);
        self.follow_selection();
        Act::Nothing
    }

    /// Move the scroll to the row of boxes the selected node is in, so the
    /// cursor is always on screen.
    fn follow_selection(&mut self) {
        let sel = self.sel;
        let room = self.room.max(1);
        let mut found = None;
        self.walk_rows(|first, at, tall, count| {
            if (first..first + count).contains(&sel) {
                found = Some((at, tall));
            }
        });
        let Some((at, tall)) = found else { return };
        if sel < self.per_row() {
            // The first row: show the summary over it too.
            self.scroll = 0;
        } else if at < self.scroll {
            self.scroll = at;
        } else if at + tall > self.scroll + room {
            self.scroll = (at + tall).saturating_sub(room);
        }
    }
}

/// What a pod is grouped under: its owner, or that it has none.
fn owner_of(p: &Pod) -> String {
    p.owner.clone().unwrap_or_else(|| "no owner".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, ready: bool, kinds: &[(&str, &str)]) -> Node {
        let mut capacity = BTreeMap::new();
        capacity.insert("cpu".to_string(), "32".to_string());
        capacity.insert("memory".to_string(), "1030Mi".to_string());
        capacity.insert("pods".to_string(), "110".to_string());
        for (k, v) in kinds {
            capacity.insert(k.to_string(), v.to_string());
        }
        let mut labels = BTreeMap::new();
        labels.insert("gpu.product".to_string(), "NVIDIA B200".to_string());
        labels.insert("driver".to_string(), "570.148.06".to_string());
        Node {
            name: name.to_string(),
            accelerators: Accelerators::from_capacity(&capacity),
            cpus: capacity["cpu"].clone(),
            memory: capacity["memory"].clone(),
            cpu_alloc: 32.0,
            memory_alloc: 1030 * 1024,
            ready,
            labels,
            conditions: vec!["Ready".to_string()],
            pods: Some(Vec::new()),
            info: NodeInfo { pod_limit: 110, kubelet: "v1.33.1".into(), ..Default::default() },
            ..Default::default()
        }
    }

    fn pod(name: &str, namespace: &str, phase: &str, cpu: f64, gpus: i64, usage: Option<Usage>) -> Pod {
        let mut accelerators = BTreeMap::new();
        if gpus > 0 {
            accelerators.insert("nvidia.com/gpu".to_string(), gpus);
        }
        Pod {
            name: name.to_string(),
            namespace: namespace.to_string(),
            phase: phase.to_string(),
            status: phase.to_string(),
            ready: (1, 1),
            cpu_asked: cpu,
            accelerators,
            age: Some(60),
            usage,
            containers: vec![Container { name: "main".into(), image: "img:1".into(), ready: true, state: "running".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    fn gpu(i: usize, util: f64, pod: Option<(&str, &str)>) -> GpuStat {
        GpuStat {
            index: i.to_string(),
            model: "NVIDIA B200".into(),
            util: Some(util),
            mem_used: Some(1000),
            mem_free: Some(3000),
            temp: Some(50.0),
            power: Some(300.0),
            xid: None,
            pod: pod.map(|(n, p)| (n.to_string(), p.to_string())),
        }
    }

    fn cluster(nodes: Vec<Node>) -> Cluster {
        Cluster { context: Some("example-cluster".into()), nodes, metrics: Metrics::Yes, pending: Some(Vec::new()), events_listed: true }
    }

    fn press(view: &mut K8sView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    fn typed(view: &mut K8sView, text: &str) {
        for c in text.chars() {
            press(view, KeyCode::Char(c));
        }
    }

    fn flat(runs: &Runs) -> String {
        runs.iter().map(|(_, t)| t.as_str()).collect()
    }

    fn text(v: &K8sView) -> Vec<String> {
        v.lines().iter().map(flat).collect()
    }

    fn open_name(v: &K8sView) -> Option<&str> {
        match v.page() {
            Some(Page::Node(n)) => Some(n),
            _ => None,
        }
    }

    #[test]
    fn the_summary_counts_accelerators_in_use_and_free() {
        let mut v = K8sView::new();
        let mut a = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        a.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "3".to_string())]) };
        let mut b = node("gpu-b", true, &[("nvidia.com/gpu", "8")]);
        b.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "2".to_string())]) };
        b.cordoned = true;
        let mut c = cluster(vec![a, b]);
        let mut waiting = pod("queued", "ml", "Pending", 1.0, 4, None);
        waiting.message = Some("0/2 nodes are available: 2 Insufficient nvidia.com/gpu.".into());
        c.pending = Some(vec![waiting]);
        v.set(c);
        let head = &text(&v)[0];
        assert!(head.contains("16 GPUs, 5 in use, 11 free"), "{head:?}");
        assert!(head.contains("1 cordoned"), "{head:?}");
        assert!(head.contains("1 pending, asking 4 accelerators"), "{head:?}");
        assert!(text(&v).iter().any(|l| l.contains("ready, cordoned")), "{:?}", text(&v));
    }

    #[test]
    fn without_telemetry_blocks_show_held_as_solid_and_free_as_shaded() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "3".to_string())]) };
        v.set(cluster(vec![n]));
        let whole = text(&v);
        let blocks = whole.iter().find(|l| l.contains("██ ██ ██ ░░")).expect("blocks");
        assert!(blocks.contains("██ ██ ██ ░░ ░░ ░░ ░░ ░░ gpu"), "{blocks:?}");
    }

    #[test]
    fn each_gpu_is_a_bar_coloured_by_how_busy_it_is() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "4")]);
        n.gpus = GpuStats::Found(vec![gpu(0, 100.0, Some(("ml", "a"))), gpu(1, 45.0, Some(("ml", "a"))), gpu(2, 0.0, Some(("ml", "b"))), gpu(3, 0.0, None)]);
        v.set(cluster(vec![n]));
        let lines = v.lines();
        let row = lines.iter().find(|l| flat(l).contains("░░ gpu")).expect("a gpu row inside the box");
        let cells: Vec<(Tone, &str)> = row.iter().filter(|(_, t)| ["██", "░░"].contains(&t.as_str())).map(|(t, s)| (*t, s.as_str())).collect();
        assert_eq!(cells, [(Tone::High, "██"), (Tone::Low, "██"), (Tone::Dim, "██"), (Tone::Dim, "░░")], "flat out, half, held idle, free: {row:?}");
        assert!(flat(row).contains("██ ██ ██ ░░ gpu"), "{row:?}");
        let whole = text(&v);
        assert!(whole[0].contains("GPUs busy 36%"), "{whole:?}");
        assert!(whole[1].contains("░░ free") && whole[1].contains("██ 90%+"), "a legend under the summary: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("gpu   use ███░░░░  36%")), "{whole:?}");
        // The hits still find the boxes under the legend.
        let h = &v.box_hits()[0];
        assert!(whole[h.lines.start].starts_with("┌▶ gpu-a"), "{h:?}: {whole:?}");
    }

    #[test]
    fn gpu_telemetry_that_is_missing_says_so() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.gpus = GpuStats::Missing("no dcgm-exporter runs on this node".into());
        v.set(cluster(vec![n]));
        assert!(text(&v).iter().any(|l| l.contains("gpu   load not available")), "{:?}", text(&v));
        press(&mut v, KeyCode::Enter);
        assert!(text(&v).iter().any(|l| l.contains("gpu load") && l.contains("no dcgm-exporter runs on this node")), "{:?}", text(&v));
    }

    #[test]
    fn the_strip_is_the_cluster_in_a_few_lines() {
        let mut v = K8sView::new();
        assert!(flat(&v.strip(30, 5)[0]).contains("reading the cluster"));
        let mut a = node("nks-f74ad948-placement-0", true, &[("nvidia.com/gpu", "4")]);
        a.gpus = GpuStats::Found(vec![gpu(0, 100.0, Some(("ml", "a"))), gpu(1, 45.0, Some(("ml", "a"))), gpu(2, 0.0, None), gpu(3, 0.0, None)]);
        a.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "2".to_string())]) };
        let mut b = node("nks-f74ad948-placement-1", false, &[("nvidia.com/gpu", "4")]);
        b.cordoned = true;
        let c = node("cpu-only", true, &[]);
        let mut cl = cluster(vec![a, b, c]);
        cl.pending = Some(vec![pod("q", "ml", "Pending", 1.0, 8, None)]);
        v.set(cl);
        let strip = v.strip(30, 5);
        let lines: Vec<String> = strip.iter().map(flat).collect();
        assert!(lines[0].contains("2 of 8 GPUs held") && lines[0].contains("busy 36%"), "{lines:?}");
        assert!(lines[1].contains("1 pods waiting"), "too narrow to ride on the summary, it has its own line: {lines:?}");
        assert!(lines[2].starts_with("● ██░░ ") && lines[2].ends_with("placement-0"), "cells, then the name's end: {lines:?}");
        assert!(strip[2].iter().any(|(t, s)| *t == Tone::High && s == "█"), "{:?}", strip[2]);
        assert_eq!(strip[3][0].0, Tone::Down, "a node that is down: {:?}", strip[3]);
        assert!(lines[4].starts_with("●      cpu-only"), "a node without GPUs keeps the column: {lines:?}");
        assert!(lines.iter().all(|l| l.chars().count() <= 30), "{lines:?}");
        assert_eq!(v.strip_height(), 5);
        let wide: Vec<String> = v.strip(60, 5).iter().map(flat).collect();
        assert!(wide[0].ends_with("· 1 waiting"), "{wide:?}");
        let short: Vec<String> = v.strip(30, 4).iter().map(flat).collect();
        assert_eq!(short.len(), 4);
        assert_eq!(short[3], "+2 more", "{short:?}");
        v.failed("the cluster is away".into());
        v.cluster = None;
        assert!(flat(&v.strip(30, 5)[0]).contains("the cluster is away"));
    }

    #[test]
    fn a_box_shows_load_against_allocatable_and_the_summary_sums_it() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.usage = Some(Usage { cpu: 16.0, memory: 1030 * 1024 / 4 });
        v.set(cluster(vec![n]));
        let whole = text(&v);
        assert!(whole.iter().any(|l| l.contains("used  cpu ████░░░  50% · mem ██░░░░░  25%")), "{whole:?}");
        assert!(whole[0].contains("cpu 50% · mem 25%"), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("0/110 pods")), "{whole:?}");
    }

    #[test]
    fn without_metrics_a_box_shows_what_its_pods_asked_for() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.pods = Some(vec![pod("a", "x", "Running", 8.0, 0, None), pod("done", "x", "Succeeded", 8.0, 0, None)]);
        let mut c = cluster(vec![n]);
        c.metrics = Metrics::No;
        v.set(c);
        let whole = text(&v);
        assert!(whole[0].contains("usage not available"), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("asked cpu ██░░░░░  25%")), "a finished pod holds nothing: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("· 1/110 pods")), "{whole:?}");
    }

    #[test]
    fn a_usage_line_says_where_it_went_when_the_pods_could_not_be_listed() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.pods = None;
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        assert!(text(&v).iter().any(|l| l.contains("could not be listed")), "{:?}", text(&v));
    }

    #[test]
    fn the_node_page_shows_facts_gpus_warnings_then_a_pod_table_busiest_first() {
        let mut v = K8sView::new();
        v.width = 150;
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        let mut hot = pod("trainer", "default", "Running", 12.0, 2, Some(Usage { cpu: 11.0, memory: 1024 * 1024 }));
        hot.restarts = 7;
        let mut crashing = pod("crashing", "default", "Running", 0.5, 0, None);
        crashing.status = "CrashLoopBackOff".into();
        crashing.ready = (0, 1);
        n.pods = Some(vec![pod("idle", "default", "Running", 0.1, 0, None), hot, crashing]);
        n.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "2".to_string())]) };
        n.gpus = GpuStats::Found(vec![gpu(0, 80.0, Some(("default", "trainer"))), gpu(1, 60.0, Some(("default", "trainer")))]);
        n.taints = vec![Taint { key: "nvidia.com/gpu".into(), value: Some("present".into()), effect: "NoSchedule".into() }];
        n.events = vec![Event { object: "Pod default/crashing".into(), reason: "BackOff".into(), message: "Back-off restarting failed container".into(), count: 12, age: Some(30) }];
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        let lines = v.lines();
        let whole = text(&v);
        let at = |what: &str| whole.iter().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what}: {whole:?}"));
        // A pod's row in the table: its name and its READY column.
        let row_of = |name: &str| whole.iter().position(|l| l.contains(&format!("{name} ")) && l.contains("/1 ")).unwrap_or_else(|| panic!("{name}: {whole:?}"));
        assert!(at("NAMESPACE") < row_of("trainer") && row_of("trainer") < row_of("crashing") && row_of("crashing") < row_of("idle"), "busiest first: {whole:?}");
        assert!(whole.iter().any(|l| l.starts_with("gpu ") && l.contains("NVIDIA B200")), "{whole:?}");
        assert!(whole.iter().any(|l| l.starts_with("kubelet") && l.contains("v1.33.1")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("taints") && l.contains("nvidia.com/gpu=present:NoSchedule")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("accelerators") && l.contains("2 of 8 nvidia.com/gpu in use")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("cpu asked") && l.contains("13 of 32 cores")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("BackOff ×12") && l.contains("Back-off restarting")), "{whole:?}");
        let gpu_row = &lines[at("default/trainer")];
        assert!(gpu_row.iter().any(|(t, s)| *t == Tone::Mid && s.contains('█')), "a GPU's bar is coloured: {gpu_row:?}");
        let row = &whole[row_of("trainer")];
        assert!(row.starts_with("▶ "), "the cursor is on the first pod: {row:?}");
        assert!(row.contains("Running") && row.contains("11/12") && row.contains("1.0Gi/0") && row.contains(" 7 ") && row.contains("2  70%"), "{row:?}");
        assert!(lines[row_of("trainer")].iter().any(|(t, s)| *t == Tone::Mid && s.contains("70%")), "its GPUs' load is coloured: {:?}", lines[row_of("trainer")]);
        assert_eq!(lines[row_of("crashing")][0].0, Tone::Down, "a pod in trouble stands out");
        assert_eq!(lines[row_of("idle")][0].0, Tone::Plain);
        let cpu = &lines[at("cpu asked")];
        assert!(cpu.iter().any(|(t, s)| *t == Tone::Low && s.contains('█')), "the bar's fill is coloured: {cpu:?}");
        assert!(cpu.iter().any(|(t, s)| *t == Tone::Dim && s.contains('░')), "its track is dim: {cpu:?}");
        assert_eq!(press(&mut v, KeyCode::Char('y')), Act::Copy("kubectl describe node gpu-a".into()));
    }

    #[test]
    fn pods_are_searched_sorted_and_grouped() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[]);
        let mut old = pod("trainer-old", "ml", "Running", 1.0, 0, None);
        old.age = Some(86400 * 3);
        old.owner = Some("Job/train".into());
        let mut new = pod("trainer-new", "ml", "Running", 2.0, 0, None);
        new.owner = Some("Job/train".into());
        let mut dns = pod("coredns", "kube-system", "Running", 0.1, 0, None);
        dns.owner = Some("Deployment/coredns".into());
        dns.age = Some(86400 * 10);
        n.pods = Some(vec![old, new, dns]);
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "ml train");
        assert!(v.hint().contains("search pods: ml train"), "{}", v.hint());
        // Letters are text while a search is typed, not keys.
        assert!(v.is_open() && v.typing);
        press(&mut v, KeyCode::Enter);
        let whole = text(&v);
        assert!(!whole.iter().any(|l| l.contains("coredns")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("2 match “ml train”")), "{whole:?}");
        let order = |v: &K8sView| -> Vec<String> {
            text(v).into_iter().filter_map(|l| l.split_whitespace().find(|w| w.starts_with("trainer-") || *w == "coredns").map(String::from)).collect()
        };
        assert_eq!(order(&v), ["trainer-new", "trainer-old"], "by cpu");
        press(&mut v, KeyCode::Char('S'));
        assert_eq!(order(&v), ["trainer-old", "trainer-new"], "reversed");
        press(&mut v, KeyCode::Char('S'));
        for _ in 0..4 {
            press(&mut v, KeyCode::Char('s'));
        }
        assert_eq!(v.sort, PodSort::Age);
        assert_eq!(order(&v), ["trainer-new", "trainer-old"], "newest first");
        assert!(text(&v).iter().any(|l| l.contains("by age, newest first")));
        assert!(text(&v).iter().any(|l| l.contains("trainer-old") && l.contains("3d")));
        // Esc lets go of the search first, then goes back to the boxes.
        press(&mut v, KeyCode::Esc);
        assert!(v.is_open() && v.pod_filter.is_empty());
        // Grouped by owner: a line over each owner's pods.
        press(&mut v, KeyCode::Char('o'));
        let whole = text(&v);
        let train = whole.iter().position(|l| l.contains("▸ Job/train · 2 pods")).expect("a group line");
        let dns = whole.iter().position(|l| l.contains("▸ Deployment/coredns · 1 pods")).expect("a group line");
        assert!(train < dns, "{whole:?}");
        assert!(whole[train + 1].contains("trainer") && whole[train + 2].contains("trainer"), "{whole:?}");
        press(&mut v, KeyCode::Esc);
        assert!(!v.is_open());
    }

    #[test]
    fn a_pod_opens_onto_its_containers_events_and_logs() {
        let mut v = K8sView::new();
        v.width = 120;
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        let mut p = pod("trainer-0", "ml", "Running", 4.0, 2, None);
        p.owner = Some("LeaderWorkerSet/llama".into());
        p.node = Some("gpu-a".into());
        p.qos = "Burstable".into();
        p.containers.push(Container { name: "sidecar".into(), image: "proxy:2".into(), ready: false, state: "waiting: CrashLoopBackOff".into(), last: Some("OOMKilled (exit 137)".into()), ..Default::default() });
        n.pods = Some(vec![p]);
        n.gpus = GpuStats::Found(vec![gpu(0, 95.0, Some(("ml", "trainer-0"))), gpu(1, 10.0, Some(("ml", "trainer-0")))]);
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Logs, "opening a pod asks for its logs");
        assert_eq!(v.title(), "kubernetes · ml/trainer-0");
        let key = v.want_logs().expect("the first container's logs");
        assert_eq!(key.container, "main");
        assert!(text(&v).iter().any(|l| l.contains("reading the logs of main")), "{:?}", text(&v));
        v.got_logs(key, Ok(vec!["step 10 loss 1.2".into()]));
        let whole = text(&v);
        let lines = v.lines();
        assert!(whole.iter().any(|l| l.contains("owner") && l.contains("LeaderWorkerSet/llama")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("qos") && l.contains("Burstable")), "{whole:?}");
        let gpus = whole.iter().position(|l| l.starts_with("gpus")).expect("its GPUs");
        assert!(lines[gpus].iter().any(|(t, s)| *t == Tone::High && s.contains("95%")), "{:?}", lines[gpus]);
        assert!(whole.iter().any(|l| l.contains("sidecar · waiting: CrashLoopBackOff")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("last ended: OOMKilled (exit 137)")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("step 10 loss 1.2")), "{whole:?}");
        // Reading the same logs again keeps the last ones on screen.
        let again = v.want_logs().unwrap();
        assert_eq!(again.container, "main");
        assert!(text(&v).iter().any(|l| l.contains("step 10 loss 1.2")));
        // The next container's logs, and the commands to copy.
        assert_eq!(press(&mut v, KeyCode::Char('c')), Act::Logs);
        let key = v.want_logs().unwrap();
        assert_eq!(key.container, "sidecar");
        v.got_logs(key, Err("container is waiting to start".into()));
        assert!(text(&v).iter().any(|l| l.contains("logs of sidecar (2 of 2; c for the next) could not be read: container is waiting")), "{:?}", text(&v));
        assert_eq!(press(&mut v, KeyCode::Char('y')), Act::Copy("kubectl describe pod -n ml trainer-0".into()));
        assert_eq!(press(&mut v, KeyCode::Char('Y')), Act::Copy("kubectl logs -f -n ml trainer-0 -c sidecar".into()));
        press(&mut v, KeyCode::Esc);
        assert_eq!(open_name(&v), Some("gpu-a"), "back to the node");
        assert!(v.logs.is_none());
    }

    #[test]
    fn pending_pods_have_a_page_that_says_why_they_wait() {
        let mut v = K8sView::new();
        v.width = 120;
        let mut c = cluster(vec![node("gpu-a", true, &[])]);
        let mut waiting = pod("queued", "ml", "Pending", 1.0, 4, None);
        waiting.status = "Unschedulable".into();
        waiting.message = Some("0/2 nodes are available: 2 Insufficient nvidia.com/gpu.".into());
        c.pending = Some(vec![waiting]);
        v.set(c);
        press(&mut v, KeyCode::Char('p'));
        assert_eq!(v.page(), Some(&Page::Pending));
        let whole = text(&v);
        assert!(whole.iter().any(|l| l.contains("1 pods waiting for a node, asking 4 accelerators")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("queued") && l.contains("Unschedulable")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("2 Insufficient nvidia.com/gpu")), "{whole:?}");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Logs);
        assert!(text(&v).iter().any(|l| l.starts_with("node") && l.contains("not placed yet")), "{:?}", text(&v));
        assert!(text(&v).iter().any(|l| l.starts_with("why") && l.contains("Insufficient")), "{:?}", text(&v));
        press(&mut v, KeyCode::Esc);
        press(&mut v, KeyCode::Esc);
        assert!(!v.is_open());
    }

    #[test]
    fn missing_events_say_so() {
        let mut v = K8sView::new();
        let mut c = cluster(vec![node("gpu-a", true, &[])]);
        c.events_listed = false;
        v.set(c);
        press(&mut v, KeyCode::Enter);
        assert!(text(&v).iter().any(|l| l.contains("events could not be listed")), "{:?}", text(&v));
    }

    #[test]
    fn the_pod_cursor_walks_and_the_scroll_follows() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[]);
        n.pods = Some((0..30).map(|i| pod(&format!("p{i:02}"), "x", "Running", 30.0 - i as f64, 0, None)).collect());
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        for _ in 0..20 {
            press(&mut v, KeyCode::Down);
        }
        let whole = text(&v);
        let marked = whole.iter().position(|l| l.starts_with("▶ ")).unwrap();
        assert!(whole[marked].contains("p20"), "{}", whole[marked]);
        let s = v.scrolled();
        assert!(s <= marked && marked < s + 10, "the cursor is on screen: line {marked}, scroll {s}");
        press(&mut v, KeyCode::Char('G'));
        assert!(text(&v).iter().any(|l| l.starts_with("▶ ") && l.contains("p29")));
    }

    #[test]
    fn up_from_the_first_pod_scrolls_back_to_the_node_above_the_table() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.pods = Some((0..30).map(|i| pod(&format!("p{i:02}"), "x", "Running", 30.0 - i as f64, 0, None)).collect());
        v.set(cluster(vec![n]));
        v.room = 10;
        press(&mut v, KeyCode::Enter);
        for _ in 0..20 {
            press(&mut v, KeyCode::Down);
        }
        assert!(v.scrolled() > 0);
        for _ in 0..60 {
            press(&mut v, KeyCode::Up);
        }
        assert_eq!(v.scrolled(), 0, "back at the top, the node's facts and GPUs on screen");
        assert!(text(&v).iter().any(|l| l.starts_with("▶ ") && l.contains("p00")), "the cursor stays on the first pod");
        press(&mut v, KeyCode::Down);
        assert!(text(&v).iter().any(|l| l.starts_with("▶ ") && l.contains("p01")));
    }

    #[test]
    fn searching_a_node_snaps_the_page_to_its_pods() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.pods = Some((0..30).map(|i| pod(&format!("p{i:02}"), "x", "Running", 30.0 - i as f64, 0, None)).collect());
        v.set(cluster(vec![n]));
        v.room = 10;
        press(&mut v, KeyCode::Enter);
        assert_eq!(v.scrolled(), 0, "opened at the top, on the node");
        press(&mut v, KeyCode::Char('/'));
        let top = |v: &K8sView| text(v)[v.scrolled()].clone();
        assert!(top(&v).starts_with("~ 30 pods"), "the pods' heading at the top: {:?}", top(&v));
        press(&mut v, KeyCode::Char('p'));
        press(&mut v, KeyCode::Char('2'));
        assert!(top(&v).contains("match “p2”"), "{:?}", top(&v));
    }

    #[test]
    fn a_node_search_finds_nodes_by_name_label_or_pod_and_carries_into_the_node() {
        let mut v = K8sView::new();
        v.width = 200;
        let mut a = node("gpu-a", true, &[]);
        a.pods = Some(vec![pod("vllm-0", "serve", "Running", 1.0, 0, None), pod("other", "x", "Running", 1.0, 0, None)]);
        let b = node("gpu-b", true, &[]);
        let mut c = node("cpu-c", true, &[]);
        c.labels.insert("gpu.product".into(), "none".into());
        v.set(cluster(vec![a, b, c]));
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "gpu-b");
        let tops = |v: &K8sView| text(v).into_iter().filter(|l| l.starts_with('┌')).collect::<Vec<_>>();
        assert!(tops(&v).len() == 1 && tops(&v)[0].contains("gpu-b") && !tops(&v)[0].contains("gpu-a"), "{:?}", tops(&v));
        assert!(text(&v)[0].contains("1 match “gpu-b”"));
        press(&mut v, KeyCode::Esc);
        assert!(v.node_filter.is_empty() && !v.typing);
        assert!(tops(&v)[0].contains("cpu-c"), "all back: {:?}", tops(&v));
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "vllm");
        press(&mut v, KeyCode::Enter);
        assert!(tops(&v)[0].contains("gpu-a") && !tops(&v)[0].contains("gpu-b"), "{:?}", tops(&v));
        press(&mut v, KeyCode::Enter);
        assert_eq!(open_name(&v), Some("gpu-a"));
        assert_eq!(v.pod_filter, "vllm", "found by a pod: the search carries over");
        assert!(!text(&v).iter().any(|l| l.contains("other")));
        press(&mut v, KeyCode::Char('q'));
        assert!(!v.is_open() && v.pod_filter.is_empty());
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "nothing-here");
        assert!(text(&v).iter().any(|l| l.contains("no node, and no pod on one, matches")));
        assert!(v.box_hits().is_empty());
        press(&mut v, KeyCode::Enter);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing, "nothing to open");
        assert!(!v.is_open());
    }

    #[test]
    fn the_open_node_is_kept_by_name_across_reads() {
        let mut v = K8sView::new();
        v.set(cluster(vec![node("b", true, &[]), node("c", true, &[])]));
        press(&mut v, KeyCode::Right);
        press(&mut v, KeyCode::Enter);
        assert_eq!(v.title(), "kubernetes · c");
        // A new node sorts in ahead of it: the same node stays open.
        v.set(cluster(vec![node("a", true, &[]), node("b", true, &[]), node("c", true, &[])]));
        assert_eq!(open_name(&v), Some("c"));
        assert!(text(&v)[0].contains("~ ready"), "{:?}", text(&v));
        v.set(cluster(vec![node("a", true, &[])]));
        assert!(text(&v)[0].contains("c is no longer in the cluster"), "{:?}", text(&v));
        assert_eq!(v.sel, 0, "the cursor is kept inside what there is");
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Refresh, "r reads again from a node too");
        v.reset();
        assert!(!v.is_open() && v.cluster.is_some(), "reset goes back to the boxes and keeps the cluster");
    }

    #[test]
    fn the_boxes_view_is_walked_as_a_grid() {
        let mut v = K8sView::new();
        let mut a = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        a.pods = Some(vec![pod("p", "default", "Running", 1.0, 0, None)]);
        let b = node("gpu-b", false, &[]);
        let c = node("cpu-c", true, &[("nvidia.com/gpu", "8"), ("rdma", "4")]);
        v.set(cluster(vec![a, b, c]));
        v.width = 120;
        let lines = v.lines();
        let whole = text(&v);
        assert!(whole.iter().any(|l| l.contains("┌▶ gpu-a")), "the first box is selected, and marked: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("gpu-b !")), "a not-ready node is marked on its frame: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("● down")), "and says so inside: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("│ —")), "a node with no accelerators shows a bare dash: {whole:?}");
        // A down node's frame is drawn in its tone on every line of its box,
        // and a ready node's runs say nothing of it.
        let row = whole.iter().position(|l| l.contains("gpu-b")).unwrap();
        for (i, runs) in lines.iter().enumerate().skip(row).take(4) {
            assert!(runs.iter().any(|(t, s)| *t == Tone::Down && (s.contains('│') || s.contains('┌'))), "line {i}: the down node's frame: {runs:?}");
            let ready: Vec<&str> = runs.iter().filter(|(t, _)| *t == Tone::Ready).map(|(_, s)| s.as_str()).collect();
            assert!(!ready.iter().any(|s| s.contains("gpu-b") || s.contains("down")), "line {i}: a ready node's run says nothing of the down one: {runs:?}");
        }
        // Every box row is as wide as its boxes, one space between, and the
        // marked frame as wide as an unmarked one.
        let top = &whole[row];
        assert_eq!(top.matches('┌').count(), 2, "a 120-column window fits two boxes a row: {whole:?}");
        assert_eq!(top.chars().count(), 2 * (BOX_W + 1) - 1, "{top:?}");
        let mut in_row = 0;
        for l in &whole {
            if l.starts_with('┌') {
                in_row = l.matches('┌').count();
            } else if l.starts_with('│') {
                assert_eq!(l.matches('│').count(), in_row * 2, "the boxes in a row are as tall as the tallest: {l:?}");
            }
        }

        // Two a row: right goes across, down to the row below, and both stop at the ends.
        press(&mut v, KeyCode::Right);
        assert_eq!(v.sel, 1);
        press(&mut v, KeyCode::Right);
        assert_eq!(v.sel, 2);
        press(&mut v, KeyCode::Right);
        assert_eq!(v.sel, 2, "it stops at the last node");
        press(&mut v, KeyCode::Up);
        assert_eq!(v.sel, 0, "up a row");
        press(&mut v, KeyCode::Down);
        assert_eq!(v.sel, 2, "down a row");
        press(&mut v, KeyCode::Down);
        assert_eq!(v.sel, 2, "no row below the last");
        let marked: Vec<String> = text(&v).into_iter().filter(|l| l.starts_with("┌▶")).collect();
        assert!(marked.len() == 1 && marked[0].contains("cpu-c"), "the cursor moved with the selection: {marked:?}");
        assert_eq!(press(&mut v, KeyCode::Home), Act::Nothing);
        assert_eq!(v.sel, 0);
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Refresh);

        // A click puts the cursor on a box, a second opens it.
        v.click(1);
        assert_eq!(v.sel, 1);
        assert!(!v.is_open());
        v.click(1);
        assert_eq!(open_name(&v), Some("gpu-b"));
        press(&mut v, KeyCode::Esc);
        assert!(!v.is_open(), "esc went back to the boxes");
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
        assert_eq!(press(&mut v, KeyCode::Char('c')), Act::Nothing, "plain c is not close");

        // What the last read said stays under the boxes.
        v.failed("the cluster is away".into());
        assert!(text(&v).last().unwrap().contains("the cluster is away"));
    }

    #[test]
    fn box_hits_follow_the_lines_they_name() {
        let mut v = K8sView::new();
        v.width = 50;
        v.set(cluster((0..3).map(|i| node(&format!("n{i}"), true, &[("nvidia.com/gpu", "8")])).collect()));
        let whole = text(&v);
        for h in v.box_hits() {
            assert!(whole[h.lines.start].starts_with('┌') && whole[h.lines.start].contains(&format!("n{}", h.at)), "{h:?}: {whole:?}");
            assert!(whole[h.lines.end - 1].starts_with('└'), "{h:?}: {whole:?}");
        }
        // Side by side, each box has its own columns.
        v.width = 200;
        let hits = v.box_hits();
        let whole = text(&v);
        for h in &hits {
            let top: String = whole[h.lines.start].chars().skip(h.columns.start).take(h.columns.len()).collect();
            assert!(top.starts_with('┌') && top.contains(&format!("n{}", h.at)), "{h:?}: {top:?}");
        }
    }

    #[test]
    fn a_wide_window_fits_more_boxes_side_by_side_than_a_narrow_one() {
        let mut v = K8sView::new();
        let nodes: Vec<Node> = (0..6).map(|i| node(&format!("n{i}"), true, &[("nvidia.com/gpu", "8")])).collect();
        v.set(cluster(nodes));
        let tops = |v: &K8sView| -> Vec<String> { text(v).into_iter().filter(|l| l.starts_with('┌')).collect() };
        v.width = 50;
        assert_eq!(tops(&v).len(), 6, "one box a row when two do not fit");
        v.width = 200;
        let wide = tops(&v);
        assert_eq!(wide.len(), 2, "four boxes fit a 200-column window");
        assert!(wide[0].contains("n0") && wide[0].contains("n1") && wide[0].contains("n2") && wide[0].contains("n3"), "{}", wide[0]);
    }

    #[test]
    fn the_read_is_due_again_after_its_interval() {
        let mut v = K8sView::new();
        assert!(v.due(), "never read: due at once");
        v.set(cluster(vec![node("a", true, &[])]));
        assert!(!v.due(), "just read: not due");
        v.read = Some(std::time::Instant::now() - std::time::Duration::from_secs(6));
        assert!(v.due(), "past five seconds: due again");
        v.every = EVERY_STRIP;
        v.read = Some(std::time::Instant::now() - std::time::Duration::from_secs(6));
        assert!(!v.due(), "the strip reads less often");
    }

    #[test]
    fn gpus_count_only_kinds_ending_in_gpu() {
        let c = cluster(vec![
            node("a", true, &[("nvidia.com/gpu", "8"), ("rdma", "4")]),
            node("b", true, &[("nvidia.com/gpu", "12")]),
            node("c", true, &[("example.com/fpga", "2"), ("hugepages-1Gi", "0")]),
        ]);
        assert_eq!(c.gpus(), 20, "only kinds ending /gpu are GPUs");
        assert_eq!(c.nodes[2].accelerators.kinds.len(), 1, "hugepages are not attached hardware");
        assert_eq!(node("c", true, &[("nvidia.com/gpu", "0")]).accelerators.total(), 0);
    }

    #[test]
    fn figures_read_the_way_kubectl_prints_them() {
        assert_eq!(fmt_cores(0.123), "123m");
        assert_eq!(fmt_cores(0.0001), "1m", "something, however little");
        assert_eq!(fmt_cores(0.0), "0");
        assert_eq!(fmt_cores(1.25), "1.2");
        assert_eq!(fmt_cores(12.4), "12");
        assert_eq!(fmt_mem(512 * 1024), "512Mi");
        assert_eq!(fmt_mem(6 * 1024 * 1024), "6.0Gi");
        assert_eq!(fmt_mem(40 * 1024 * 1024), "40Gi");
        assert_eq!(fmt_age(59), "59s");
        assert_eq!(fmt_age(3600), "60m");
        assert_eq!(fmt_age(3 * 3600), "3h");
        assert_eq!(fmt_age(3 * 86400), "3d");
        assert_eq!(bar(0.5, 4), "██░░  50%");
        assert_eq!(bar(1.7, 4), "████ 170%", "over the top still says by how much");
        assert_eq!(bar(0.01, 20), format!("█{}   1%", "░".repeat(19)), "a little load is not drawn as none");
        assert_eq!(bar(0.0, 4), "░░░░   0%");
        assert_eq!(bar_runs(0.3, 4)[0].0, Tone::Low);
        assert_eq!(bar_runs(0.7, 4)[0].0, Tone::Mid);
        assert_eq!(bar_runs(0.95, 4)[0].0, Tone::High);
        assert_eq!(util_tone(0.0), Tone::Dim);
        assert_eq!(util_tone(20.0), Tone::Cool);
        assert_eq!(util_tone(95.0), Tone::High);
        assert_eq!(wrap("a b c d", 3).len(), 1, "never narrower than ten");
        assert_eq!(wrap("aaaa bbbb cccc", 10), ["aaaa bbbb", "cccc"]);
    }
}
