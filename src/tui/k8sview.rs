//! The /k8snodes window: the cluster behind kubeconfig, drawn as a node a
//! box, with the accelerators attached to each shown as filled blocks inside
//! it, and how many of them there are in the whole cluster. A node opens onto
//! what it is and the pods running on it, which can be searched and sorted.
//! It knows nothing of Kubernetes itself — the types here are filled in by
//! `crate::k8s` — so the window renders with or without the `k8s` cargo
//! feature, saying the build lacks it when it does.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// One node of the cluster, as the window shows it.
#[derive(Debug, Clone, PartialEq)]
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
    /// The keys of the taints on the node, if any.
    pub taints: Vec<String>,
    /// The labels worth reading, by their plain name: `gpu.product` for
    /// `nvidia.com/gpu.product`, `driver` for `nvidia.com/cuda.driver-version.full`,
    /// `instance` for `node.kubernetes.io/instance-type`, `kernel`, `os`.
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

    /// Whether every term is found in the node's name, its labels, or one of
    /// its pods.
    fn matches(&self, terms: &[String]) -> bool {
        if terms.is_empty() {
            return true;
        }
        let own = format!("{} {}", self.name, self.labels.values().cloned().collect::<Vec<_>>().join(" ")).to_lowercase();
        terms.iter().all(|t| own.contains(t.as_str())) || self.pods.iter().flatten().any(|p| p.matches(terms))
    }
}

/// CPU and memory a node or a pod is using, as the metrics server reported it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    /// Cores: "1237m" → 1.237.
    pub cpu: f64,
    /// KiB.
    pub memory: i64,
}

/// A pod placed on a node, as the detail window shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Pod {
    pub name: String,
    pub namespace: String,
    /// Running, Pending, Succeeded, Failed, Unknown.
    pub phase: String,
    /// What kubectl would print in STATUS: the phase, or the reason that
    /// says more — CrashLoopBackOff, OOMKilled, Terminating, Evicted.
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

    /// Whether every term is found in `namespace/name status`.
    fn matches(&self, terms: &[String]) -> bool {
        let hay = format!("{}/{} {}", self.namespace, self.name, self.status).to_lowercase();
        terms.iter().all(|t| hay.contains(t.as_str()))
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

/// A share of something drawn as a bar `w` cells wide, and its percent:
/// `█████░░░  61%`.
fn bar(share: f64, w: usize) -> String {
    bar_runs(share, w).into_iter().map(|(_, t)| t).collect()
}

/// The same bar as runs to draw: the filled part coloured by how full it is,
/// the empty track dim, the percent plain. Anything above nothing fills at
/// least one cell, so a node at 1% does not look idle.
fn bar_runs(share: f64, w: usize) -> Vec<(Tone, String)> {
    let share = if share.is_finite() { share.max(0.0) } else { 0.0 };
    let mut filled = ((share.min(1.0) * w as f64).round() as usize).min(w);
    if share > 0.0 && filled == 0 && w > 0 {
        filled = 1;
    }
    let tone = if share >= 0.9 {
        Tone::High
    } else if share >= 0.6 {
        Tone::Mid
    } else {
        Tone::Low
    };
    vec![
        (tone, "█".repeat(filled)),
        (Tone::Dim, "░".repeat(w - filled)),
        (Tone::Plain, format!(" {:>3.0}%", share * 100.0)),
    ]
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

/// The cluster as a whole: the context it was read through, its nodes, and
/// whether anything offered live usage figures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cluster {
    /// The kubeconfig context the nodes were read through, if kubeconfig said one.
    pub context: Option<String>,
    pub nodes: Vec<Node>,
    /// Why there are no usage figures, when there are none: the cluster has
    /// no metrics server (or it answered nothing), so usage shows as `—`.
    pub metrics: Metrics,
}

/// Whether the cluster answered the metrics API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
}

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Read the cluster again.
    Refresh,
}

/// How a line of the window is drawn: the cluster's shape read once, a node
/// that can be trusted, one that cannot, ordinary text, or what is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Plain,
    Quiet,
    Ready,
    Down,
    /// A pod that has finished: there, but no longer holding anything; the
    /// empty track of a bar.
    Dim,
    /// The filled part of a bar: lightly, fairly, or nearly fully loaded.
    Low,
    Mid,
    High,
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

/// How wide a node's box is, borders and the room after it included.
const BOX_W: usize = 46;

/// How wide the load bars inside a box are.
const BOX_BAR: usize = 7;

/// The lines at the top of the boxes view, before the first row of boxes:
/// the summary and a blank.
const BOXES_HEAD: usize = 2;

/// The /k8snodes window: the cluster behind kubeconfig, as it stands and as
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
    /// The width the boxes were last laid out for, set at each draw.
    pub width: usize,
    /// When the cluster was last read, to read it again while the window is
    /// open; None until it has been read once.
    read: Option<std::time::Instant>,
    /// The node open in the detail view, by name, so a read that adds or
    /// drops nodes leaves the same one open.
    pub open: Option<String>,
    /// How far down the detail view's lines it has been read.
    pub open_scroll: usize,
    /// What the boxes are searched for: nodes by name or label, or by the
    /// pods on them.
    pub node_filter: String,
    /// What the open node's pods are searched for.
    pub pod_filter: String,
    /// Whether keys are going into the search of the view in front.
    pub typing: bool,
    /// What the open node's pods are ordered by, and whether turned round.
    pub sort: PodSort,
    pub sort_rev: bool,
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
            read: None,
            open: None,
            open_scroll: 0,
            node_filter: String::new(),
            pod_filter: String::new(),
            typing: false,
            sort: PodSort::Cpu,
            sort_rev: false,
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

    /// Whether the cluster should be read again: some seconds have passed
    /// since the last read, so the window follows the cluster as it changes.
    pub fn due(&mut self) -> bool {
        if self.loading {
            return false;
        }
        let Some(at) = self.read else { return true };
        if at.elapsed() >= std::time::Duration::from_secs(5) {
            self.read = Some(std::time::Instant::now());
            return true;
        }
        false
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

    /// The node open in the detail view, if it is still in the cluster.
    fn open_node(&self) -> Option<&Node> {
        let name = self.open.as_deref()?;
        self.nodes().iter().find(|n| n.name == name)
    }

    /// How many boxes fit side by side in the width.
    fn per_row(&self) -> usize {
        ((self.width + 1) / (BOX_W + 1)).max(1)
    }

    pub fn title(&self) -> String {
        if let Some(name) = &self.open {
            return format!("kubernetes · {name}");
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
            let (what, filter) = if self.open.is_some() { ("pods", &self.pod_filter) } else { ("nodes", &self.node_filter) };
            format!("search {what}: {filter}▏ · enter keep · esc clear")
        } else if self.open.is_some() {
            "↑↓ scroll · / search · s sort · S reverse · r again · esc back".to_string()
        } else {
            "←↑↓→ nodes · enter open · / search · r again · esc close".to_string()
        }
    }

    /// How a node's accelerators are drawn: one block per unit — filled `▣`
    /// where a pod has asked for it, a hollow `·` where it is free — in rows
    /// as wide as the box, the kind's name riding on the last row when there
    /// is room. Counts that are not plain numbers keep the text they came
    /// with.
    fn gpu_lines(&self, node: &Node, inner_w: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for (kind, count) in &node.accelerators.kinds {
            let short = kind.rsplit('/').next().unwrap_or(kind);
            match count.parse::<usize>() {
                Ok(n) if n > 0 => {
                    let used = node.in_use.count(kind).max(0) as usize;
                    let per_row = (inner_w / 2).max(1);
                    let mut line = String::new();
                    for i in 0..n {
                        if i > 0 && i % per_row == 0 {
                            lines.push(format!("{line:<inner_w$}"));
                            line.clear();
                        }
                        let block = if i < used { "▣" } else { "·" };
                        if !line.is_empty() {
                            line.push(' ');
                        }
                        line.push_str(block);
                    }
                    if line.chars().count() + short.chars().count() < inner_w {
                        lines.push(format!("{line} {short}"));
                    } else {
                        lines.push(line);
                        lines.push(short.to_string());
                    }
                }
                _ => lines.push(format!("{count} {short}")),
            }
        }
        if lines.is_empty() {
            lines.push("—".to_string());
        }
        lines
    }

    /// The node's head lines: its state and shape on one, and on the next
    /// how loaded it is — what it is using when the cluster says so, or what
    /// its pods have asked for when there is no metrics server to ask.
    fn node_head(&self, node: &Node) -> Vec<String> {
        let state = if node.ready { "ready" } else { "down" };
        let mut head = format!("● {state} · {} cpus · {}", node.cpus, node.memory);
        if let Some(pods) = &node.pods {
            head = format!("{head} · {} pods", pods.iter().filter(|p| p.is_live()).count());
        }
        if !node.taints.is_empty() {
            let taints = node.taints.iter().map(|t| t.rsplit('/').next().unwrap_or(t)).collect::<Vec<_>>().join(",");
            head = format!("{head} · tainted: {taints}");
        }
        let load = |label: &str, cpu: f64, mem: i64| -> String {
            if node.cpu_alloc > 0.0 && node.memory_alloc > 0 {
                format!(
                    "{label:<5} cpu {} · mem {}",
                    bar(cpu / node.cpu_alloc, BOX_BAR),
                    bar(mem as f64 / node.memory_alloc as f64, BOX_BAR)
                )
            } else {
                format!("{label:<5} {} cores · {}", fmt_cores(cpu), fmt_mem(mem))
            }
        };
        let use_ = match (node.usage, &node.pods) {
            (Some(u), _) => load("used", u.cpu, u.memory),
            (None, Some(_)) => {
                let (cpu, mem) = node.asked();
                load("asked", cpu, mem)
            }
            (None, None) if self.metrics() == Metrics::No => "usage not available".to_string(),
            _ => String::new(),
        };
        if use_.is_empty() { vec![head] } else { vec![head, use_] }
    }

    /// One node drawn as a box, marked or not: its name on the frame, its
    /// shape, load and accelerators inside, a not-ready node saying so and
    /// marked with `!`. The box is `BOX_W` columns wide in all, borders
    /// included, and drawn whole in the tone of its node. The selected box
    /// carries a ▶ on its frame, so the cursor can be seen at a glance.
    fn node_box(&self, node: &Node, marked: bool) -> Vec<(Tone, String)> {
        let inner_w = BOX_W.saturating_sub(4);
        // A name too long for the frame loses its middle: cluster node
        // names often share a long prefix and differ at the end.
        let bang = if node.ready { "" } else { " !" };
        let name = format!("{}{bang}", middle(&node.name, BOX_W - 7 - bang.len()));
        let dashes = BOX_W.saturating_sub(name.chars().count() + 4);
        let top = if marked {
            format!("┌▶ {} {}{}", name, "─".repeat(dashes.saturating_sub(1)), "◀")
        } else {
            format!("┌─ {} {}", name, "─".repeat(dashes))
        };
        let tone = if node.ready { Tone::Ready } else { Tone::Down };
        let mut lines = vec![(tone, top)];
        for l in self.node_head(node).into_iter().chain(self.gpu_lines(node, inner_w)) {
            let shown: String = l.chars().take(inner_w).collect();
            lines.push((tone, format!("│ {shown:<inner_w$} │")));
        }
        lines.push((tone, format!("└{}┘", "─".repeat(inner_w + 2))));
        lines
    }

    /// The summary line over the boxes: how big the cluster is, how many
    /// accelerators it has and how many are asked for, how loaded it is, and
    /// what the search leaves showing.
    fn summary(&self, c: &Cluster, shown: usize) -> String {
        let accelerators = c.accelerators();
        let in_use = c.in_use();
        let mut head = format!("~ {} nodes · {} ready", c.nodes.len(), c.ready());
        // In use and free are told of GPUs where there are any: summed with
        // the other kinds (an RDMA share, say) they would mean nothing.
        let gpus = c.gpus();
        if gpus > 0 {
            let used: i64 = in_use.kinds.iter().filter(|(k, _)| k.ends_with("/gpu")).filter_map(|(_, v)| v.parse::<i64>().ok()).sum();
            head = format!("{head} · {gpus} GPUs, {used} in use, {} free", (gpus - used).max(0));
        } else if !accelerators.is_empty() {
            head = format!("{head} · {} accelerators, {} in use", accelerators.total(), in_use.total());
        }
        head = format!("{head} · {}", accelerators.shown());
        match (c.load(), c.metrics) {
            (Some((cpu, mem)), _) => head = format!("{head} · cpu {:.0}% · mem {:.0}%", cpu * 100.0, mem * 100.0),
            (None, Metrics::No) => head = format!("{head} · usage not available"),
            _ => {}
        }
        if !self.node_filter.is_empty() {
            head = format!("{head} · {shown} match “{}”", self.node_filter);
        }
        head
    }

    /// The lines of the window, each as runs of (tone, text) so every box in a
    /// row keeps the tone of its own node: what the cluster is, then the nodes
    /// as boxes, as many side by side as the width has room for. More nodes
    /// than fit make further rows, which the scroll moves through.
    fn boxes_lines(&self) -> Vec<Vec<(Tone, String)>> {
        let Some(c) = &self.cluster else {
            let text = if self.loading { "reading the cluster…".to_string() } else if self.said.is_empty() { "…".to_string() } else { self.said.clone() };
            return vec![vec![(Tone::Quiet, format!("~ {text}"))]];
        };
        let visible = self.visible();
        let mut lines = vec![vec![(Tone::Quiet, self.summary(c, visible.len()))], Vec::new()];
        if visible.is_empty() && !self.node_filter.is_empty() {
            lines.push(vec![(Tone::Quiet, format!("~ no node, and no pod on one, matches “{}”", self.node_filter))]);
        }
        let per_row = self.per_row();
        for (r, row) in visible.chunks(per_row).enumerate() {
            let boxes: Vec<Vec<(Tone, String)>> = row
                .iter()
                .enumerate()
                .map(|(b, &i)| self.node_box(&c.nodes[i], r * per_row + b == self.sel))
                .collect();
            let tall = boxes.iter().map(|b| b.len()).max().unwrap_or(0);
            for i in 0..tall {
                // One run per box: its tone and its piece of the line, blank
                // room padded to the box width. Runs of one tone are joined.
                let mut runs: Vec<(Tone, String)> = Vec::new();
                for b in &boxes {
                    let (tone, piece) = match b.get(i) {
                        Some((tone, l)) => (*tone, format!("{l:<BOX_W$} ")),
                        None => (Tone::Plain, " ".repeat(BOX_W + 1)),
                    };
                    match runs.last_mut() {
                        Some((last, text)) if *last == tone => text.push_str(&piece),
                        _ => runs.push((tone, piece)),
                    }
                }
                if let Some((_, text)) = runs.last_mut() {
                    *text = text.trim_end().to_string();
                }
                lines.push(runs);
            }
            lines.push(Vec::new());
        }
        if !self.said.is_empty() {
            lines.push(vec![(Tone::Quiet, format!("~ {}", self.said))]);
        }
        lines
    }

    /// The open node's pods the search leaves, in the order asked for.
    fn pods_shown<'a>(&self, pods: &'a [Pod]) -> Vec<&'a Pod> {
        let terms = Self::terms(&self.pod_filter);
        let mut shown: Vec<&Pod> = pods.iter().filter(|p| p.matches(&terms)).collect();
        shown.sort_by(|a, b| {
            let o = self.sort.order(a, b);
            if self.sort_rev { o.reverse() } else { o }
        });
        shown
    }

    /// The pods as a table: a header, then a pod a line, columns sized to
    /// what is in them and the name taking what is left of the width.
    fn pod_table(&self, pods: &[&Pod]) -> Vec<Vec<(Tone, String)>> {
        let cell = |p: &Pod| -> [String; 7] {
            let cpu = match p.usage {
                Some(u) => format!("{}/{}", fmt_cores(u.cpu), fmt_cores(p.cpu_asked)),
                None => format!("—/{}", fmt_cores(p.cpu_asked)),
            };
            let mem = match p.usage {
                Some(u) => format!("{}/{}", fmt_mem(u.memory), fmt_mem(p.memory_asked)),
                None => format!("—/{}", fmt_mem(p.memory_asked)),
            };
            let gpus = if p.gpus() > 0 { p.gpus().to_string() } else { "·".to_string() };
            [
                p.status.clone(),
                format!("{}/{}", p.ready.0, p.ready.1),
                p.restarts.to_string(),
                cpu,
                mem,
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
        let fixed: usize = widths.iter().sum::<usize>() + 2 * widths.len() + ns_w + 2;
        let name_w = self.width.saturating_sub(fixed + 1).max(12);
        let line = |ns: &str, name: &str, cells: &[String]| -> String {
            let mut l = format!("{}  {}", fit(ns, ns_w), fit(name, name_w));
            for (i, (c, w)) in cells.iter().zip(widths.iter()).enumerate() {
                // Status and the slashed pairs read from the left; counts from the right.
                if i == 0 { l.push_str(&format!("  {}", fit(c, *w))) } else { l.push_str(&format!("  {c:>w$}")) }
            }
            l.trim_end().to_string()
        };
        let mut out = vec![vec![(Tone::Quiet, line("NAMESPACE", "NAME", &HEAD.map(String::from)))]];
        for (p, r) in pods.iter().zip(rows.iter()) {
            let tone = if !p.is_live() {
                if p.phase == "Failed" { Tone::Down } else { Tone::Dim }
            } else if p.healthy() {
                Tone::Plain
            } else {
                Tone::Down
            };
            out.push(vec![(tone, line(&p.namespace, &p.name, r))]);
        }
        out
    }

    /// The lines of one node, opened: what it is, how loaded, then the pods
    /// on it, searched and sorted.
    fn node_lines(&self, node: &Node) -> Vec<Vec<(Tone, String)>> {
        let mut lines = Vec::new();
        let fact = |lines: &mut Vec<Vec<(Tone, String)>>, what: &str, that: &str| {
            lines.push(vec![(Tone::Plain, format!("{what:<13} {that}"))]);
        };
        let state = if node.ready { "ready" } else { "not ready" };
        lines.push(vec![(if node.ready { Tone::Quiet } else { Tone::Down }, format!("~ {state} · {} cpus · {}", node.cpus, node.memory))]);
        lines.push(Vec::new());

        // Load: what it is using against what it can give, and what its pods
        // have asked for — the scheduler's view, there with or without metrics.
        let (cpu_asked, mem_asked) = node.asked();
        // A gauge: its label, a coloured bar where there is a whole to
        // measure against, and the figures after it.
        let gauge = |lines: &mut Vec<Vec<(Tone, String)>>, what: &str, of: f64, total: f64, said: String| {
            let mut runs = vec![(Tone::Plain, format!("{what:<13} "))];
            if total > 0.0 {
                runs.extend(bar_runs(of / total, 20));
                runs.push((Tone::Plain, format!("  {said}")));
            } else {
                runs.push((Tone::Plain, said));
            }
            lines.push(runs);
        };
        if let Some(u) = node.usage {
            gauge(&mut lines, "cpu used", u.cpu, node.cpu_alloc, format!("{} of {} cores", fmt_cores(u.cpu), fmt_cores(node.cpu_alloc)));
        }
        if node.pods.is_some() {
            gauge(&mut lines, "cpu asked", cpu_asked, node.cpu_alloc, format!("{} of {} cores", fmt_cores(cpu_asked), fmt_cores(node.cpu_alloc)));
        }
        if let Some(u) = node.usage {
            gauge(&mut lines, "memory used", u.memory as f64, node.memory_alloc as f64, format!("{} of {}", fmt_mem(u.memory), fmt_mem(node.memory_alloc)));
        }
        if node.pods.is_some() {
            gauge(&mut lines, "memory asked", mem_asked as f64, node.memory_alloc as f64, format!("{} of {}", fmt_mem(mem_asked), fmt_mem(node.memory_alloc)));
        }
        if node.usage.is_none() && self.metrics() == Metrics::No {
            fact(&mut lines, "used", "not available: the cluster has no metrics server");
        }
        // A line per kind of accelerator: how many of them the pods hold.
        let mut label = "accelerators";
        for (kind, count) in &node.accelerators.kinds {
            match count.parse::<i64>() {
                Ok(0) => continue,
                Ok(n) => {
                    let used = node.in_use.count(kind);
                    gauge(&mut lines, label, used as f64, n as f64, format!("{used} of {n} {kind} in use"));
                }
                Err(_) => fact(&mut lines, label, &format!("{count} {kind}")),
            }
            label = "";
        }
        for (label, key) in [("gpu", "gpu.product"), ("gpu memory", "gpu.memory"), ("driver", "driver"), ("instance", "instance"), ("kernel", "kernel"), ("os", "os")] {
            if let Some(v) = node.labels.get(key) {
                // The GPU's memory is labelled in MiB.
                let v = match (key, v.parse::<i64>()) {
                    ("gpu.memory", Ok(mib)) => fmt_mem(mib * 1024),
                    _ => v.clone(),
                };
                fact(&mut lines, label, &v);
            }
        }
        if !node.allocatable.is_empty() {
            let alloc: Vec<String> = node.allocatable.iter().map(|(k, v)| format!("{v} {k}")).collect();
            fact(&mut lines, "allocatable", &alloc.join(", "));
        }
        if !node.taints.is_empty() {
            fact(&mut lines, "taints", &node.taints.join(", "));
        }
        // Ready is in the head; any other condition that holds is trouble.
        let trouble: Vec<&str> = node.conditions.iter().map(|c| c.as_str()).filter(|c| *c != "Ready").collect();
        if !trouble.is_empty() {
            lines.push(vec![(Tone::Down, format!("{:<13} {}", "conditions", trouble.join(", ")))]);
        }
        lines.push(Vec::new());

        match &node.pods {
            None => lines.push(vec![(Tone::Quiet, "~ the pods on this node could not be listed".to_string())]),
            Some(pods) if pods.is_empty() => lines.push(vec![(Tone::Quiet, "~ no pods on this node".to_string())]),
            Some(pods) => {
                let shown = self.pods_shown(pods);
                let running = pods.iter().filter(|p| p.phase == "Running").count();
                let mut head = format!("~ {} pods, {running} running · {}", pods.len(), self.sort.said(self.sort_rev));
                if !self.pod_filter.is_empty() {
                    head = format!("{head} · {} match “{}”", shown.len(), self.pod_filter);
                }
                lines.push(vec![(Tone::Quiet, head)]);
                if shown.is_empty() {
                    lines.push(vec![(Tone::Quiet, format!("~ no pod on this node matches “{}”", self.pod_filter))]);
                } else {
                    lines.extend(self.pod_table(&shown));
                }
            }
        }
        lines
    }

    /// All the lines of whichever view the window is in: the boxes, or one
    /// node opened.
    pub fn lines(&self) -> Vec<Vec<(Tone, String)>> {
        match (&self.open, self.open_node()) {
            (None, _) => self.boxes_lines(),
            (Some(_), Some(n)) => self.node_lines(n),
            (Some(name), None) if self.cluster.is_none() => vec![vec![(Tone::Quiet, format!("~ reading {name}…"))]],
            (Some(name), None) => vec![vec![(Tone::Down, format!("~ {name} is no longer in the cluster: esc goes back to the nodes"))]],
        }
    }

    /// Where each showing node's box is, the hit map for a click on one:
    /// its place among the showing nodes, its lines as indexes into
    /// [`Self::lines`] (first, end), and its columns from the start of the
    /// line (first, end).
    pub fn box_hits(&self) -> Vec<BoxHit> {
        if self.open.is_some() || self.cluster.is_none() {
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
        let visible = self.visible();
        let per_row = self.per_row();
        let mut at = BOXES_HEAD;
        if visible.is_empty() && !self.node_filter.is_empty() {
            at += 1;
        }
        for (r, chunk) in visible.chunks(per_row).enumerate() {
            let tall = chunk.iter().map(|&i| self.node_box(&self.nodes()[i], false).len()).max().unwrap_or(0);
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

    /// Open the node under the cursor. A search that found it by its pods
    /// carries over to them, so what was looked for is what is shown.
    fn open_selected(&mut self) {
        let Some(&i) = self.visible().get(self.sel) else { return };
        let node = &self.nodes()[i];
        let terms = Self::terms(&self.node_filter);
        let by_pods = !terms.is_empty() && node.pods.iter().flatten().any(|p| p.matches(&terms));
        let name = node.name.clone();
        self.pod_filter = if by_pods { self.node_filter.clone() } else { String::new() };
        self.open = Some(name);
        self.open_scroll = 0;
        self.typing = false;
    }

    /// The search of the view in front.
    fn filter_mut(&mut self) -> &mut String {
        if self.open.is_some() { &mut self.pod_filter } else { &mut self.node_filter }
    }

    /// The search changed: start from the top of what it leaves.
    fn searched(&mut self) {
        if self.open.is_some() {
            self.open_scroll = 0;
        } else {
            self.sel = 0;
            self.scroll = 0;
        }
    }

    /// A key pressed in the window. While a search is typed, letters go to
    /// it and the arrows still move. Otherwise the boxes are walked with the
    /// arrows, enter opens one, and an open node scrolls, searches and sorts
    /// its pods; asking again reads the cluster afresh.
    pub fn key(&mut self, key: KeyEvent, room: usize) -> Act {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Act::Close;
        }
        if self.typing {
            match key.code {
                KeyCode::Esc => {
                    self.filter_mut().clear();
                    self.typing = false;
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Enter => {
                    self.typing = false;
                    return Act::Nothing;
                }
                KeyCode::Backspace => {
                    self.filter_mut().pop();
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Char('u') if ctrl => {
                    self.filter_mut().clear();
                    self.searched();
                    return Act::Nothing;
                }
                KeyCode::Char(c) if !ctrl => {
                    self.filter_mut().push(c);
                    self.searched();
                    return Act::Nothing;
                }
                // Anything else — the arrows, paging — moves as it would.
                _ => {}
            }
        } else if key.code == KeyCode::Char('/') {
            self.typing = true;
            return Act::Nothing;
        }
        if self.open.is_some() {
            self.open_key(key, room)
        } else {
            self.boxes_key(key, room)
        }
    }

    fn open_key(&mut self, key: KeyEvent, room: usize) -> Act {
        let total = self.lines().len();
        let last = total.saturating_sub(room.max(1));
        let page = room.saturating_sub(1).max(1);
        match key.code {
            // Esc first lets go of a search, then goes back to the boxes.
            KeyCode::Esc if !self.pod_filter.is_empty() => {
                self.pod_filter.clear();
                self.open_scroll = 0;
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                self.open = None;
                self.open_scroll = 0;
                self.pod_filter.clear();
            }
            KeyCode::Up | KeyCode::Char('k') => self.open_scroll = self.open_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.open_scroll = (self.open_scroll + 1).min(last),
            KeyCode::PageUp => self.open_scroll = self.open_scroll.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.open_scroll = (self.open_scroll + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.open_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.open_scroll = last,
            KeyCode::Char('s') => self.sort = self.sort.next(),
            KeyCode::Char('S') => self.sort_rev = !self.sort_rev,
            KeyCode::Char('r') => return Act::Refresh,
            _ => {}
        }
        Act::Nothing
    }

    fn boxes_key(&mut self, key: KeyEvent, room: usize) -> Act {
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
            KeyCode::Enter => self.open_selected(),
            _ => {}
        }
        self.sel = self.sel.min(end);
        self.follow_selection(room);
        Act::Nothing
    }

    /// Move the scroll to the row of boxes the selected node is in, so the
    /// cursor is always on screen.
    fn follow_selection(&mut self, room: usize) {
        let sel = self.sel;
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
        } else if at + tall > self.scroll + room.max(1) {
            self.scroll = (at + tall).saturating_sub(room.max(1));
        }
    }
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
            allocatable: BTreeMap::new(),
            cpu_alloc: 32.0,
            memory_alloc: 1030 * 1024,
            ready,
            taints: Vec::new(),
            labels,
            conditions: vec!["Ready".to_string()],
            usage: None,
            in_use: Accelerators::default(),
            pods: Some(Vec::new()),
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
            restarts: 0,
            cpu_asked: cpu,
            memory_asked: 0,
            accelerators,
            age: Some(60),
            usage,
        }
    }

    fn cluster(nodes: Vec<Node>) -> Cluster {
        Cluster { context: Some("nscale-eu-west".into()), nodes, metrics: Metrics::Yes }
    }

    fn press(view: &mut K8sView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    fn typed(view: &mut K8sView, text: &str) {
        for c in text.chars() {
            press(view, KeyCode::Char(c));
        }
    }

    fn text(v: &K8sView) -> Vec<String> {
        v.lines().into_iter().map(|l| l.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("")).collect()
    }

    #[test]
    fn the_summary_counts_accelerators_in_use_and_free() {
        let mut v = K8sView::new();
        let mut a = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        a.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "3".to_string())]) };
        let mut b = node("gpu-b", true, &[("nvidia.com/gpu", "8")]);
        b.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "2".to_string())]) };
        v.set(cluster(vec![a, b]));
        assert!(text(&v)[0].contains("16 GPUs, 5 in use, 11 free"), "{:?}", text(&v));
    }

    #[test]
    fn blocks_show_used_as_filled_and_free_as_hollow() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        n.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "3".to_string())]) };
        v.set(cluster(vec![n]));
        let whole = text(&v);
        let blocks = whole.iter().find(|l| l.contains("▣ ▣ ▣ ·")).expect("blocks");
        assert!(blocks.contains("▣ ▣ ▣ · · · · · gpu"), "{blocks:?}");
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
        assert!(whole.iter().any(|l| l.contains("· 1 pods")), "{whole:?}");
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
    fn the_detail_view_shows_facts_then_a_pod_table_busiest_first() {
        let mut v = K8sView::new();
        v.width = 150;
        let mut n = node("gpu-a", true, &[("nvidia.com/gpu", "8")]);
        let mut busy = pod("busy", "default", "Running", 12.0, 2, Some(Usage { cpu: 11.0, memory: 1024 * 1024 }));
        busy.restarts = 7;
        let mut crashing = pod("crashing", "default", "Running", 0.5, 0, None);
        crashing.status = "CrashLoopBackOff".into();
        crashing.ready = (0, 1);
        n.pods = Some(vec![pod("idle", "default", "Running", 0.1, 0, None), busy, crashing]);
        n.in_use = Accelerators { kinds: BTreeMap::from([("nvidia.com/gpu".to_string(), "2".to_string())]) };
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        let lines = v.lines();
        let whole = text(&v);
        let at = |what: &str| whole.iter().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what}: {whole:?}"));
        assert!(at("NAMESPACE") < at("busy") && at("busy") < at("crashing") && at("crashing") < at("idle"), "busiest first: {whole:?}");
        assert!(whole.iter().any(|l| l.starts_with("gpu ") && l.contains("NVIDIA B200")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("driver") && l.contains("570")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("accelerators") && l.contains("2 of 8 nvidia.com/gpu in use")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("cpu asked") && l.contains("13 of 32 cores")), "{whole:?}");
        let busy = &whole[at("busy")];
        assert!(busy.contains("Running") && busy.contains("11/12") && busy.contains("1.0Gi/0") && busy.contains(" 7 "), "{busy:?}");
        assert_eq!(lines[at("crashing")][0].0, Tone::Down, "a pod in trouble stands out");
        assert_eq!(lines[at("idle")][0].0, Tone::Plain);
        let cpu = &lines[at("cpu asked")];
        assert!(cpu.iter().any(|(t, s)| *t == Tone::Low && s.contains('█')), "the bar's fill is coloured: {cpu:?}");
        assert!(cpu.iter().any(|(t, s)| *t == Tone::Dim && s.contains('░')), "its track is dim: {cpu:?}");
    }

    #[test]
    fn pods_are_searched_and_sorted() {
        let mut v = K8sView::new();
        let mut n = node("gpu-a", true, &[]);
        let mut old = pod("trainer-old", "ml", "Running", 1.0, 0, None);
        old.age = Some(86400 * 3);
        n.pods = Some(vec![old, pod("trainer-new", "ml", "Running", 2.0, 0, None), pod("coredns", "kube-system", "Running", 0.1, 0, None)]);
        v.set(cluster(vec![n]));
        press(&mut v, KeyCode::Enter);
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "ml train");
        assert!(v.hint().contains("search pods: ml train"), "{}", v.hint());
        // Letters are text while a search is typed, not keys.
        assert!(v.open.is_some() && v.typing);
        press(&mut v, KeyCode::Enter);
        let whole = text(&v);
        assert!(!whole.iter().any(|l| l.contains("coredns")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("2 match “ml train”")), "{whole:?}");
        let order = |v: &K8sView| -> Vec<String> {
            text(v).into_iter().filter(|l| l.starts_with("ml ")).map(|l| l.split_whitespace().nth(1).unwrap().to_string()).collect()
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
        assert!(v.open.is_some() && v.pod_filter.is_empty());
        assert!(text(&v).iter().any(|l| l.contains("coredns")));
        press(&mut v, KeyCode::Esc);
        assert!(v.open.is_none());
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
        assert_eq!(v.open.as_deref(), Some("gpu-a"));
        assert_eq!(v.pod_filter, "vllm", "found by a pod: the search carries over");
        assert!(!text(&v).iter().any(|l| l.contains("other")));
        press(&mut v, KeyCode::Char('q'));
        assert!(v.open.is_none() && v.pod_filter.is_empty());
        press(&mut v, KeyCode::Char('/'));
        typed(&mut v, "nothing-here");
        assert!(text(&v).iter().any(|l| l.contains("no node, and no pod on one, matches")));
        assert!(v.box_hits().is_empty());
        press(&mut v, KeyCode::Enter);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing, "nothing to open");
        assert!(v.open.is_none());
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
        assert_eq!(v.open_node().map(|n| n.name.as_str()), Some("c"));
        v.set(cluster(vec![node("a", true, &[])]));
        assert!(text(&v)[0].contains("c is no longer in the cluster"), "{:?}", text(&v));
        assert_eq!(v.sel, 0, "the cursor is kept inside what there is");
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Refresh, "r reads again from a node too");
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
        // A box drawn whole in the tone of its node: the down node's box is one
        // run of its own on every line of it, beside the ready ones.
        let row = whole.iter().position(|l| l.contains("gpu-b")).unwrap();
        for (i, runs) in lines.iter().enumerate().skip(row).take(4) {
            let down: Vec<&str> = runs.iter().filter(|(t, _)| *t == Tone::Down).map(|(_, s)| s.as_str()).collect();
            assert_eq!(down.len(), 1, "line {i}: the down node's box is one run of its own: {runs:?}");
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
        assert!(v.open.is_none());
        v.click(1);
        assert_eq!(v.open.as_deref(), Some("gpu-b"));
        let open_total = v.lines().len();
        press(&mut v, KeyCode::Down);
        assert_eq!(v.open_scroll, open_total.saturating_sub(10).min(1));
        press(&mut v, KeyCode::Esc);
        assert!(v.open.is_none(), "esc went back to the boxes");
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
    fn the_read_is_due_again_after_five_seconds() {
        let mut v = K8sView::new();
        assert!(v.due(), "never read: due at once");
        v.set(cluster(vec![node("a", true, &[])]));
        assert!(!v.due(), "just read: not due");
        v.read = Some(std::time::Instant::now() - std::time::Duration::from_secs(6));
        assert!(v.due(), "past five seconds: due again");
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
    }
}
