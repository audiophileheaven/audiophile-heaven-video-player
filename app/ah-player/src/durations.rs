// SPDX-License-Identifier: GPL-3.0-or-later
//! File lengths for the playlist rows: ffprobe in one background thread,
//! nearest files first, cached across starts. Without ffprobe the rows
//! simply show no length (a file's length is also learned when it plays: the
//! store keeps it).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use crate::helpers;
use crate::settings::cache_dir;

/// (size in bytes, modified time in seconds): a cached length is only used
/// while the file is unchanged.
type Stamp = (u64, u64);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((m.len(), t))
}

fn has(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(tool).is_file()))
        .unwrap_or(false)
}

/// ffprobe at idle priority with a 20 s limit (a hung network file never
/// stalls the rest), through `timeout`, `nice` and `ionice` when present.
pub(crate) fn probe(p: &Path) -> Option<f64> {
    let mut argv: Vec<String> = Vec::new();
    // (these are unix's: Windows has another program named timeout)
    let has = |name| cfg!(unix) && has(name);
    if has("timeout") {
        argv.extend(["timeout", "20"].map(String::from));
    }
    if has("ionice") {
        argv.extend(["ionice", "-c", "3"].map(String::from));
    }
    if has("nice") {
        argv.extend(["nice", "-n", "15"].map(String::from));
    }
    argv.push(helpers::ffprobe().to_string_lossy().into_owned());
    argv.extend(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"].map(String::from));
    let out = helpers::command(&argv[0]).args(&argv[1..]).arg(p).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().ok().filter(|d| *d > 0.0)
}

pub struct Durations {
    known: HashMap<PathBuf, (Stamp, f64)>,
    asked: HashSet<PathBuf>,
    queue: Arc<Mutex<Vec<PathBuf>>>,
    wake: Option<Sender<()>>,
    done: Receiver<(PathBuf, Stamp, f64)>,
    dirty: usize,
}

impl Default for Durations {
    fn default() -> Self {
        Self::new()
    }
}

impl Durations {
    fn file() -> PathBuf {
        cache_dir().join("durations.tsv")
    }

    pub fn new() -> Self {
        let mut known = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(Self::file()) {
            for line in text.lines() {
                let f: Vec<&str> = line.split('\t').collect();
                if let [p, size, time, secs] = f[..] {
                    if let (Ok(size), Ok(time), Ok(secs)) = (size.parse(), time.parse(), secs.parse()) {
                        known.insert(PathBuf::from(p), ((size, time), secs));
                    }
                }
            }
        }
        let queue: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
        let (done_tx, done) = channel();
        let has_ffprobe = helpers::command(helpers::ffprobe()).arg("-version").output().map(|o| o.status.success()).unwrap_or(false);
        let wake = has_ffprobe.then(|| {
            let (wake_tx, wake_rx) = channel::<()>();
            let q = queue.clone();
            std::thread::Builder::new()
                .name("durations".into())
                .spawn(move || {
                    while wake_rx.recv().is_ok() {
                        loop {
                            let next = q.lock().ok().and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) });
                            let Some(p) = next else { break };
                            if let (Some(st), Some(d)) = (stamp(&p), probe(&p)) {
                                if done_tx.send((p, st, d)).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                })
                .ok();
            wake_tx
        });
        Self { known, asked: HashSet::new(), queue, wake, done, dirty: 0 }
    }

    pub fn get(&self, p: &Path) -> Option<f64> {
        self.known.get(p).map(|(_, d)| *d)
    }

    /// Ask for the lengths of a playlist, nearest to the playing file first.
    pub fn want(&mut self, items: &[PathBuf], current: usize) {
        let Some(wake) = self.wake.as_ref() else { return };
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|i| (*i as i64 - current as i64).abs());
        let mut add = Vec::new();
        for i in order {
            let p = &items[i];
            if self.asked.contains(p) {
                continue;
            }
            let fresh = match (self.known.get(p), stamp(p)) {
                (Some((st, _)), Some(now)) => *st == now,
                _ => false,
            };
            self.asked.insert(p.clone());
            if !fresh {
                self.known.remove(p);
                add.push(p.clone());
            }
        }
        if !add.is_empty() {
            if let Ok(mut q) = self.queue.lock() {
                // the newest playlist goes first
                add.extend(q.drain(..));
                *q = add;
            }
            let _ = wake.send(());
        }
    }

    /// Take finished probes; true when something new arrived.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok((p, st, d)) = self.done.try_recv() {
            self.known.insert(p, (st, d));
            self.dirty += 1;
            any = true;
        }
        if self.dirty >= 50 {
            self.save();
        }
        any
    }

    pub fn save(&mut self) {
        if self.dirty == 0 {
            return;
        }
        self.dirty = 0;
        let _ = std::fs::create_dir_all(cache_dir());
        if let Ok(mut f) = std::fs::File::create(Self::file()) {
            for (p, ((size, time), secs)) in &self.known {
                let _ = writeln!(f, "{}\t{size}\t{time}\t{secs:.3}", p.to_string_lossy());
            }
        }
    }
}

impl Drop for Durations {
    fn drop(&mut self) {
        self.save();
    }
}
