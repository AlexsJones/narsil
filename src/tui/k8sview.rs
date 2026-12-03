//! The /k8snodes window: the cluster behind kubeconfig, drawn as a node a
//! box, with the accelerators attached to each shown as filled blocks inside
//! it, and how many of them there are in the whole cluster. It knows nothing
//! of Kubernetes itself — the types here are filled in by `crate::k8s` — so
//! the window renders with or without the `k8s` cargo feature, saying the
//! build lacks it when it does.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// One node of the cluster, as the window shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub accelerators: Accelerators,
    /// Raw capacity strings, as kubectl would print them: "32", "1030Mi".
    pub cpus: String,
    pub memory: String,
    pub ready: bool,
    /// The keys of the taints on the node, if any.
    pub taints: Vec<String>,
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
        const PLAIN: [&str; 6] = ["cpu", "memory", "ephemeral-storage", "pods", "attachable-volumes-aws-ebs", "hugepages-2Mi"];
        Accelerators {
            kinds: capacity
                .iter()
                .filter(|(k, _)| !PLAIN.contains(&k.as_str()) && !k.starts_with("hugepages-"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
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

/// The cluster as a whole: the context it was read through, and its nodes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cluster {
    /// The kubeconfig context the nodes were read through, if kubeconfig said one.
    pub context: Option<String>,
    pub nodes: Vec<Node>,
}

impl Cluster {
    /// How many accelerators the whole cluster has, counted by kind.
    pub fn accelerators(&self) -> Accelerators {
        let mut kinds: BTreeMap<String, i64> = BTreeMap::new();
        for node in &self.nodes {
            for (kind, count) in &node.accelerators.kinds {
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
/// that can be trusted, one that cannot, or ordinary text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Plain,
    Quiet,
    Ready,
    Down,
}

/// How wide a node's box is, borders and the room after it included.
const BOX_W: usize = 38;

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
    /// The width the boxes were last laid out for, set at each draw.
    pub width: usize,
}

impl K8sView {
    pub fn new() -> K8sView {
        K8sView { cluster: None, said: String::new(), loading: false, scroll: 0, width: 80 }
    }

    /// The cluster as it now stands, and what to say about asking again.
    pub fn set(&mut self, cluster: Cluster) {
        self.cluster = Some(cluster);
        self.said.clear();
        self.loading = false;
    }

    /// Why the cluster could not be read; asking again may work.
    pub fn failed(&mut self, why: String) {
        self.said = why;
        self.loading = false;
    }

    fn nodes(&self) -> &[Node] {
        self.cluster.as_ref().map(|c| c.nodes.as_slice()).unwrap_or(&[])
    }

    pub fn title(&self) -> String {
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

    pub fn hint(&self) -> &'static str {
        "↑↓ scroll · r read the cluster again · esc close"
    }

    /// How a node's accelerators are drawn: one ▣ per unit, in rows as wide as
    /// the box, the kind's name riding on the last row when there is room.
    /// Counts that are not plain numbers keep the text they came with.
    fn gpu_lines(&self, node: &Node, inner_w: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for (kind, count) in &node.accelerators.kinds {
            let short = kind.rsplit('/').next().unwrap_or(kind);
            match count.parse::<usize>() {
                Ok(n) if n > 0 => {
                    let per_row = (inner_w / 2).max(1);
                    let mut line = String::new();
                    for i in 0..n {
                        if i > 0 && i % per_row == 0 {
                            lines.push(format!("{line:<inner_w$}"));
                            line.clear();
                        }
                        line.push_str(if line.is_empty() { "▣" } else { " ▣" });
                    }
                    if line.chars().count() + short.chars().count() + 1 <= inner_w {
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

    /// One node drawn as a box: its name on the frame, its shape and its
    /// accelerators inside, a not-ready node saying so and marked with `!`.
    /// The box is `BOX_W` columns wide in all, borders included, and drawn
    /// whole in the given tone: ready, or a node that is not to be trusted.
    fn node_box(&self, node: &Node) -> Vec<(Tone, String)> {
        let inner_w = BOX_W.saturating_sub(4);
        let name = if node.ready { node.name.clone() } else { format!("{} !", node.name) };
        let top = if name.chars().count() + 5 <= BOX_W {
            format!("┌─ {} {}", name, "─".repeat(BOX_W - name.chars().count() - 4))
        } else {
            let cut: String = name.chars().take(BOX_W - 5).collect();
            format!("┌─ {}…", cut)
        };
        let mut head = format!("● {} · {} cpus · {}", if node.ready { "ready" } else { "down" }, node.cpus, node.memory);
        if !node.taints.is_empty() {
            let taints = node.taints.iter().map(|t| t.rsplit('/').next().unwrap_or(t)).collect::<Vec<_>>().join(",");
            head = format!("{head} · tainted: {taints}");
        }
        let tone = if node.ready { Tone::Ready } else { Tone::Down };
        let mut lines = vec![(tone, top)];
        for l in [head].into_iter().chain(self.gpu_lines(node, inner_w)) {
            let shown: String = l.chars().take(inner_w).collect();
            lines.push((tone, format!("│ {:<inner_w$} │", shown)));
        }
        lines.push((tone, format!("└{}┘", "─".repeat(inner_w + 2))));
        lines
    }

    /// The lines of the window, each as runs of (tone, text) so every box in a
    /// row keeps the tone of its own node: what the cluster is, then the nodes
    /// as boxes, as many side by side as the width has room for. More nodes
    /// than fit make further rows, which the scroll moves through.
    pub fn lines(&self) -> Vec<Vec<(Tone, String)>> {
        let Some(c) = &self.cluster else {
            let text = if self.loading { "reading the cluster…".to_string() } else if self.said.is_empty() { "…".to_string() } else { self.said.clone() };
            return vec![vec![(Tone::Quiet, format!("~ {text}"))]];
        };
        let mut lines = Vec::new();
        // What was asked of the window: how big the cluster is, and how many accelerators it has.
        let accelerators = c.accelerators();
        let gpus = c.gpus();
        let head = if gpus > 0 {
            format!("~ {} nodes · {} ready · {} GPUs · {}", c.nodes.len(), c.ready(), gpus, accelerators.shown())
        } else {
            format!("~ {} nodes · {} ready · {}", c.nodes.len(), c.ready(), accelerators.shown())
        };
        lines.push(vec![(Tone::Quiet, head)]);
        lines.push(Vec::new());
        let per_row = ((self.width + 1) / (BOX_W + 1)).max(1);
        for row in self.nodes().chunks(per_row) {
            let boxes: Vec<Vec<(Tone, String)>> = row.iter().map(|n| self.node_box(n)).collect();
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

    /// A key pressed in the window. The boxes run to more lines than the
    /// window holds: up and down move through them, and asking again reads
    /// the cluster afresh.
    pub fn key(&mut self, key: KeyEvent, room: usize) -> Act {
        let total = self.lines().len();
        let page = room.saturating_sub(1).max(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Act::Close,
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll = (self.scroll + 1).min(total.saturating_sub(1)),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll = (self.scroll + page).min(total.saturating_sub(1)),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = total.saturating_sub(1),
            KeyCode::Char('r') => return Act::Refresh,
            _ => {}
        }
        Act::Nothing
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
        Node {
            name: name.to_string(),
            accelerators: Accelerators::from_capacity(&capacity),
            cpus: capacity["cpu"].clone(),
            memory: capacity["memory"].clone(),
            ready,
            taints: Vec::new(),
        }
    }

    fn cluster(nodes: Vec<Node>) -> Cluster {
        Cluster { context: Some("nscale-eu-west".into()), nodes }
    }

    fn press(view: &mut K8sView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    #[test]
    fn the_accelerator_column_shows_only_attached_hardware() {
        assert_eq!(node("a", true, &[]).accelerators.shown(), "—");
        assert_eq!(node("b", true, &[("nvidia.com/gpu", "8")]).accelerators.shown(), "8 × nvidia.com/gpu");
        // Everything Kubernetes itself defines is a plain resource, not attached hardware.
        let count = Accelerators::from_capacity(&BTreeMap::from([
            ("cpu".to_string(), "8".into()),
            ("memory".to_string(), "16Gi".into()),
            ("ephemeral-storage".to_string(), "988319088Ki".into()),
            ("hugepages-1Gi".to_string(), "0".into()),
            ("pods".to_string(), "110".into()),
            ("nvidia.com/gpu".to_string(), "4".into()),
            ("amd.com/gpu".to_string(), "2".into()),
            ("intel.com/sgx".to_string(), "1".into()),
        ]));
        assert_eq!(count.shown(), "2 × amd.com/gpu, 1 × intel.com/sgx, 4 × nvidia.com/gpu", "kinds are listed by name");
    }

    #[test]
    fn the_cluster_counts_nodes_and_accelerators() {
        let c = cluster(vec![
            node("gpu-a", true, &[("nvidia.com/gpu", "8")]),
            node("gpu-b", true, &[("nvidia.com/gpu", "8"), ("rdma/rdma_shared_device_pools", "1")]),
            node("cpu-a", true, &[]),
            node("gpu-c", false, &[("nvidia.com/gpu", "4")]),
        ]);
        assert_eq!(c.nodes.len(), 4);
        assert_eq!(c.ready(), 3);
        assert_eq!(c.accelerators().shown(), "20 × nvidia.com/gpu, 1 × rdma/rdma_shared_device_pools");
        assert_eq!(c.gpus(), 20, "only kinds ending /gpu are GPUs");
    }

    #[test]
    fn a_node_with_a_zero_count_or_odd_value_still_shows_something() {
        assert_eq!(node("a", true, &[("nvidia.com/gpu", "0")]).accelerators.shown(), "—", "0 attached is none");
        assert_eq!(node("b", true, &[("vpc.amazonaws.com/efa", "unknown")]).accelerators.shown(), "unknown vpc.amazonaws.com/efa");
        assert_eq!(node("c", true, &[("nvidia.com/gpu", "0")]).accelerators.total(), 0);
    }
    #[test]
    fn the_window_says_what_the_cluster_is_and_draws_nodes_as_boxes() {
        let mut v = K8sView::new();
        // Nothing read yet: what loading looks like, said quietly.
        v.loading = true;
        assert!(v.lines() == vec![vec![(Tone::Quiet, "~ reading the cluster…".to_string())]], "{:?}", v.lines());
        assert_eq!(v.title(), "kubernetes nodes");

        v.width = 120;
        v.set(cluster(vec![
            node("gpu-a", true, &[("nvidia.com/gpu", "8")]),
            node("gpu-b", false, &[("nvidia.com/gpu", "8")]),
            node("cpu-a", true, &[]),
        ]));
        assert_eq!(v.title(), "kubernetes nodes · nscale-eu-west · 2/3 ready");
        // Each line is runs of (tone, text); the whole of it, read plainly.
        let lines = v.lines();
        let whole: Vec<String> = lines.iter().map(|l| l.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("")).collect();
        assert_eq!(whole[0], "~ 3 nodes · 2 ready · 16 GPUs · 16 × nvidia.com/gpu", "{lines:?}");
        assert_eq!(lines[0][0].0, Tone::Quiet, "the cluster's shape is said quietly");
        // A node a box: the name on the frame, its shape and accelerators inside.
        assert!(whole.iter().any(|l| l.starts_with("┌─ gpu-a ")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("● ready · 32 cpus")), "{whole:?}");
        assert!(whole.iter().any(|l| l.contains("▣ ▣ ▣ ▣ ▣ ▣ ▣ ▣ gpu")), "eight blocks, named by kind: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("gpu-b !")), "a not-ready node is marked on its frame: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("● down")), "and says so inside: {whole:?}");
        assert!(whole.iter().any(|l| l.contains("│ —")), "a node with no accelerators shows a bare dash: {whole:?}");
        // A box drawn whole in the tone of its node: the down node's box is one
        // run of its own on every line of it, beside the ready ones.
        let row = whole.iter().position(|l| l.starts_with("┌─")).unwrap();
        for (i, runs) in lines.iter().enumerate().skip(row).take(4) {
            let down: Vec<&str> = runs.iter().filter(|(t, _)| *t == Tone::Down).map(|(_, s)| s.as_str()).collect();
            assert_eq!(down.len(), 1, "line {i}: the down node's box is one run of its own: {runs:?}");
            assert!(down[0].contains("gpu-b") || down[0].contains("down") || down[0].contains("▣") || down[0].starts_with("└"), "line {i}: the run is the down node's: {runs:?}");
            let ready: Vec<&str> = runs.iter().filter(|(t, _)| *t == Tone::Ready).map(|(_, s)| s.as_str()).collect();
            assert!(!ready.iter().any(|s| s.contains("gpu-b") || s.contains("down")), "line {i}: a ready node's run says nothing of the down one: {runs:?}");
        }
        // Every line of a box row is as wide as its boxes: three boxes and the
        // room after the first two, in the 120 columns the view was given.
        let top = &whole[row];
        let boxes = top.matches('┌').count();
        assert_eq!(boxes, 3, "a 120-column window fits three boxes a row: {whole:?}");
        assert_eq!(top.chars().count(), boxes * (BOX_W + 1) - 1, "boxes side by side, one space between: {whole:?}");
        for l in whole.iter().filter(|l| l.starts_with('│')) {
            assert_eq!(l.matches('│').count(), boxes * 2, "the boxes in a row are as tall as the tallest: {l:?}");
        }

        // The scroll moves through the lines and stops at the ends.
        let total = lines.len();
        assert_eq!(press(&mut v, KeyCode::Down), Act::Nothing);
        assert_eq!(v.scroll, 1);
        assert_eq!(press(&mut v, KeyCode::PageDown), Act::Nothing);
        assert_eq!(v.scroll, (1 + 9).min(total.saturating_sub(1)), "the page is the room it has");
        assert_eq!(press(&mut v, KeyCode::End), Act::Nothing);
        assert_eq!(v.scroll, total.saturating_sub(1));
        assert_eq!(press(&mut v, KeyCode::Down), Act::Nothing, "it stops at the last line");
        assert_eq!(press(&mut v, KeyCode::Home), Act::Nothing);
        assert_eq!(v.scroll, 0);
        assert_eq!(press(&mut v, KeyCode::Up), Act::Nothing, "and before the first");
        assert_eq!(v.scroll, 0);
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Refresh);
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
        assert_eq!(press(&mut v, KeyCode::Char('c')), Act::Nothing, "plain c is not close");
        // What the last read said stays under the boxes.
        v.failed("the cluster is away".into());
        let last: String = v.lines().last().unwrap().iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("");
        assert!(last.contains("the cluster is away"));
    }

    #[test]
    fn a_wide_window_fits_more_boxes_side_by_side_than_a_narrow_one() {
        let mut v = K8sView::new();
        let nodes: Vec<Node> = (0..6).map(|i| node(&format!("n{i}"), true, &[("nvidia.com/gpu", "8")])).collect();
        v.set(cluster(nodes));
        let tops = |v: &K8sView| -> Vec<String> {
            v.lines()
                .into_iter()
                .map(|l| l.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(""))
                .filter(|l| l.starts_with('┌'))
                .collect()
        };
        v.width = 50;
        let narrow = tops(&v);
        assert_eq!(narrow.len(), 6, "one box a row when two do not fit: {:?}", v.lines());
        v.width = 200;
        let wide = tops(&v);
        assert_eq!(wide.len(), 2, "five boxes fit a 200-column window: {:?}", v.lines());
        assert!(wide[0].contains("n0") && wide[0].contains("n1") && wide[0].contains("n2") && wide[0].contains("n3") && wide[0].contains("n4"), "{}", wide[0]);
    }
}
