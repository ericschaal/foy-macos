//! Build branches before redaction. Otherwise two workers waiting at different
//! native locations could collapse into the same group of anonymous frames.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use anyhow::Result;
use regex::Regex;
use serde_json::{Value, json};

use super::{SymbolSources, managed, native};

fn wait(image: &str, label: &str) -> Option<&'static str> {
    let labels: &[&'static str] = match image {
        "libsystem_c.dylib" => &["nanosleep", "sleep", "usleep"],
        "libsystem_kernel.dylib" => &[
            "__semwait_signal",
            "semaphore_wait_trap",
            "semaphore_timedwait_trap",
            "__psynch_cvwait",
            "__psynch_mutexwait",
            "__ulock_wait",
            "__ulock_wait2",
            "mach_msg_trap",
            "mach_msg2_trap",
            "poll",
            "kevent",
        ],
        "libsystem_pthread.dylib" => &[
            "_pthread_cond_wait",
            "pthread_cond_wait",
            "pthread_mutex_lock",
        ],
        "libdispatch.dylib" => &[
            "_dispatch_semaphore_wait_slow",
            "dispatch_sync",
            "dispatch_group_wait",
        ],
        _ => return None,
    };
    labels.iter().copied().find(|&allowed| label == allowed)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Site {
    Address(&'static str, u64),
    Wait(&'static str),
}

impl Site {
    fn parse(name: &str, label: &str, address: u64) -> Self {
        match name {
            native::UNITY => Self::Address("unity", address),
            native::MONO => Self::Address("mono", address),
            "<unknown binary>" => Self::Address("unknown", address),
            _ => wait(name, label).map_or(Self::Address("other", address), Self::Wait),
        }
    }
}

type Stack = Vec<Site>;

#[derive(Default)]
struct Thread {
    role: Option<&'static str>,
    stack: Vec<(usize, u64, Site)>,
    best: Vec<(&'static str, u64, Stack)>,
}

impl Thread {
    fn leaf(&mut self) {
        let Some(&(_, samples, _)) = self.stack.last() else {
            return;
        };
        let main = self.role == Some("main");
        let tail = &self.stack[self.stack.len().saturating_sub(if main { 32 } else { 14 })..];
        for focus in ["all", "unity", "mono", "unknown"] {
            if focus != "all"
                && (!main
                    || !tail
                        .iter()
                        .any(|entry| matches!(entry.2,Site::Address(m,_) if m==focus)))
            {
                continue;
            }
            let stack = || tail.iter().map(|&(_, _, frame)| frame).collect();
            if let Some(best) = self.best.iter_mut().find(|b| b.0 == focus) {
                if samples > best.1 {
                    *best = (focus, samples, stack());
                }
            } else {
                self.best.push((focus, samples, stack()));
            }
        }
    }

    fn push(&mut self, depth: usize, samples: u64, site: Site) {
        if self.stack.last().is_some_and(|s| s.0 >= depth) {
            self.leaf();
            while self.stack.last().is_some_and(|s| s.0 >= depth) {
                self.stack.pop();
            }
        }
        self.stack.push((depth, samples, site));
    }
}

#[derive(Default)]
struct Frequency {
    threads: u64,
    samples: u64,
    order: usize,
}

#[derive(Default)]
struct Workers {
    threads: usize,
    distinct: usize,
    paths: BTreeMap<Stack, Frequency>,
    selected: Vec<(Stack, Frequency)>,
}

impl Workers {
    fn select(&mut self) {
        self.distinct = self.paths.len();
        self.selected = std::mem::take(&mut self.paths).into_iter().collect();
        self.selected
            .sort_unstable_by_key(|(_, p)| (Reverse(p.threads), Reverse(p.samples), p.order));
        self.selected.truncate(3);
    }
}

#[derive(Default)]
struct Graph {
    threads: usize,
    main_samples: u64,
    unknown: usize,
    main: Vec<(&'static str, u64, Stack)>,
    workers: BTreeMap<&'static str, Workers>,
}

impl Graph {
    fn finish(&mut self, mut thread: Thread) {
        let Some(role) = thread.role else { return };
        thread.leaf();
        if role == "main" {
            for branch in thread.best {
                if let Some(item) = self.main.iter_mut().find(|b| b.0 == branch.0) {
                    *item = branch;
                } else {
                    self.main.push(branch);
                }
            }
        } else {
            let group = self.workers.entry(role).or_default();
            group.threads += 1;
            if let Some((_, samples, path)) = thread.best.into_iter().next() {
                let order = group.paths.len();
                let entry = group.paths.entry(path).or_insert_with(|| Frequency {
                    order,
                    ..Default::default()
                });
                entry.threads += 1;
                entry.samples += samples;
            }
        }
    }

    fn parse(graph: &str) -> Result<Self> {
        let thread = Regex::new(r"^ +([0-9]{1,9}) Thread_\w+\b")?;
        let frame = Regex::new(
            r"^([ +!:|\t]+)([0-9]{1,9}) (.+?) +\(in ([^)]+)\).*\[(0x[0-9a-fA-F]{1,16})\] *$",
        )?;
        let main = Regex::new(r"\bcom\.apple\.main-thread(?:\s|$)")?;
        let worker = Regex::new(r"^(Background )?Job\.worker [0-9]{1,4}$")?;
        let mut current = Thread::default();
        let mut data = Self::default();
        for line in graph.lines() {
            if let Some(c) = thread.captures(line) {
                data.finish(current);
                data.threads += 1;
                let suffix = &line[c[0].len()..];
                let label = suffix
                    .trim()
                    .strip_prefix(':')
                    .unwrap_or(suffix.trim())
                    .trim();
                let role = if main.is_match(suffix) {
                    data.main_samples = c[1].parse()?;
                    Some("main")
                } else if worker.is_match(label) {
                    Some(if label.starts_with("Background ") {
                        "background_job"
                    } else {
                        "job"
                    })
                } else {
                    match label {
                        "UnityGfxDeviceWorker" => Some("graphics"),
                        "Metal Submission Thread" => Some("metal_submission"),
                        "Finalizer" => Some("finalizer"),
                        _ => None,
                    }
                };
                current = Thread {
                    role,
                    ..Default::default()
                };
            } else if current.role.is_some()
                && line.len() <= 8192
                && let Some(c) = frame.captures(line)
            {
                let site = Site::parse(&c[4], &c[3], u64::from_str_radix(&c[5][2..], 16)?);
                if current.role == Some("main") && matches!(site, Site::Address("unknown", _)) {
                    data.unknown += 1;
                }
                current.push(c[1].len(), c[2].parse()?, site);
            }
        }
        data.finish(current);
        for group in data.workers.values_mut() {
            group.select();
        }
        Ok(data)
    }

    fn addresses(&self, module: &str) -> BTreeSet<u64> {
        let main = self.main.iter().map(|(_, _, path)| path);
        let workers = self
            .workers
            .values()
            .flat_map(|group| group.selected.iter().map(|(path, _)| path));
        main.chain(workers)
            .flatten()
            .filter_map(|&site| match site {
                Site::Address(m, pc) if module == m => Some(pc),
                _ => None,
            })
            .collect()
    }
}

pub(super) fn summary(
    sources: &SymbolSources<'_>,
    graph: &str,
    images: &str,
    intro: &str,
) -> Result<Value> {
    let data = Graph::parse(graph)?;
    let (unity_status, unity) = native::resolve(
        sources.cache,
        native::UNITY,
        &data.addresses("unity"),
        images,
    )?;
    let (mono_status, mono) =
        native::resolve(sources.cache, native::MONO, &data.addresses("mono"), images)?;
    let (managed, methods) = managed::resolve(sources, intro, &data.addresses("unknown"))?;

    let labels = |path: &[Site]| {
        let mut labels = Vec::new();
        for site in path {
            labels.push(match site {
                Site::Wait(name) => format!("system!{name}"),
                Site::Address("unknown", pc) => {
                    methods.get(pc).cloned().unwrap_or_else(|| "unknown".into())
                }
                Site::Address("other", _) if labels.last().is_some_and(|s| s == "other") => {
                    continue;
                }
                Site::Address("other", _) => "other".into(),
                Site::Address(module, pc) => {
                    let names = if *module == "unity" { &unity } else { &mono };
                    names
                        .get(pc)
                        .map_or_else(|| module.to_string(), |name| format!("{module}!{name}"))
                }
            });
        }
        labels
    };

    let mut branches = Vec::new();
    for (_, samples, path) in data.main {
        let branch = json!({"samples":samples,"frames":labels(&path)});
        if !branches.contains(&branch) {
            branches.push(branch);
        }
    }
    let mut workers = BTreeMap::new();
    for (role, group) in data.workers {
        let stacks = group
            .selected
            .into_iter()
            .map(|(path, f)| {
                json!({
                    "threads":f.threads,"samples":f.samples,"frames":labels(&path)
                })
            })
            .collect::<Vec<_>>();
        workers.insert(role,json!({"threads":group.threads,"distinct_stacks":group.distinct,"dominant_stacks":stacks}));
    }
    Ok(json!({
        "threads":data.threads,"main_samples":data.main_samples,"unknown_main_frame_nodes":data.unknown,
        "symbols":{"unity":unity_status,"mono":mono_status},"managed":managed,
        "representative_main_stacks":branches,"workers":workers
    }))
}
