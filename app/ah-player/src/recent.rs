// SPDX-License-Identifier: GPL-3.0-or-later
//! Which of the recent files are still there. The disk is asked on threads of
//! its own, one for each folder: a network folder whose server is gone
//! answers after minutes or never, and it must hold up neither the window nor
//! the files of other folders (the window's thread once asked for every file
//! itself, and stood still with such a folder in the list).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Answer = (PathBuf, Vec<(String, bool)>);

pub struct Recent {
    /// The last answer for a file. One not answered for yet is taken to be
    /// there: most are, and a list that fills up while it is being read,
    /// seconds after the window (a disk that slept), moves under the pointer.
    there: HashMap<String, bool>,
    /// Folders whose answer is still to come: not asked a second time, or a
    /// dead one would collect a waiting thread with every menu.
    asked: HashSet<PathBuf>,
    /// Played since their folder was asked: known better than its answer.
    newer: HashSet<String>,
    tx: mpsc::Sender<Answer>,
    rx: mpsc::Receiver<Answer>,
    look: fn(&Path) -> bool,
}

impl Recent {
    pub fn new() -> Self {
        Self::by(|p| p.exists())
    }

    fn by(look: fn(&Path) -> bool) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { there: HashMap::new(), asked: HashSet::new(), newer: HashSet::new(), tx, rx, look }
    }

    /// Have these looked for again; `hear` has the answers.
    pub fn ask(&mut self, files: &[String]) {
        let mut folders: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
        for f in files {
            folders.entry(Path::new(f).parent().unwrap_or(Path::new("")).to_path_buf()).or_default().push(f.clone());
        }
        for (folder, files) in folders {
            if !self.asked.insert(folder.clone()) {
                continue;
            }
            let (tx, look, name) = (self.tx.clone(), self.look, folder.clone());
            let started = std::thread::Builder::new().name("ah-recent".into()).spawn(move || {
                let there = files.into_iter().map(|f| (look(Path::new(&f)), f)).map(|(t, f)| (f, t)).collect();
                let _ = tx.send((name, there));
            });
            if started.is_err() {
                self.asked.remove(&folder);
            }
        }
    }

    /// Take in the answers that have come; true when one changes the list.
    pub fn hear(&mut self) -> bool {
        let mut changed = false;
        while let Ok(a) = self.rx.try_recv() {
            changed |= self.take(a);
        }
        changed
    }

    /// Wait for all of them, for a moment at most: at the start, so that the
    /// list is in the first picture and does not pop in after it.
    pub fn wait(&mut self, most: Duration) {
        let end = Instant::now() + most;
        while !self.asked.is_empty() {
            let Ok(a) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) else { return };
            self.take(a);
        }
    }

    fn take(&mut self, (folder, files): Answer) -> bool {
        self.asked.remove(&folder);
        let mut changed = false;
        for (f, there) in files {
            if !self.newer.remove(&f) {
                changed |= self.there.insert(f, there).unwrap_or(true) != there;
            }
        }
        changed
    }

    /// This one plays: it is there.
    pub fn plays(&mut self, file: &str) {
        self.there.insert(file.to_string(), true);
        if self.waits(Path::new(file)) {
            self.newer.insert(file.to_string());
        }
    }

    /// Its folder has not answered yet.
    pub fn waits(&self, file: &Path) -> bool {
        file.parent().is_some_and(|d| self.asked.contains(d))
    }

    /// It was looked for, and is not there.
    pub fn gone(&self, file: &Path) -> bool {
        self.there.get(&*file.to_string_lossy()) == Some(&false)
    }

    /// Those of `files` not known to be gone, in their order.
    pub fn shown<'a>(&self, files: &'a [String]) -> impl Iterator<Item = &'a String> {
        files.iter().filter(|f| !self.gone(Path::new(f)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(f: &[&str]) -> Vec<String> {
        f.iter().map(|s| s.to_string()).collect()
    }

    /// (a folder on a server that is gone: no answer while the test runs)
    fn look(p: &Path) -> bool {
        if p.starts_with("/dead") {
            std::thread::sleep(Duration::from_secs(600));
        }
        !p.ends_with("gone.mkv")
    }

    #[test]
    fn a_dead_folder_holds_nothing_up() {
        let mut r = Recent::by(look);
        let list = files(&["/dead/a.mkv", "/m/b.mkv", "/m/gone.mkv", "/n/c.flac", "/dead/d.mkv"]);
        let t = Instant::now();
        r.ask(&list);
        assert!(t.elapsed() < Duration::from_millis(100), "asking waits for nothing: {:?}", t.elapsed());
        r.wait(Duration::from_millis(300));
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        // (the dead folder's are in it: a click on one waits, not the window)
        assert_eq!(r.shown(&list).collect::<Vec<_>>(), ["/dead/a.mkv", "/m/b.mkv", "/n/c.flac", "/dead/d.mkv"]);
        assert!(r.waits(Path::new("/dead/a.mkv")) && !r.waits(Path::new("/m/b.mkv")) && r.gone(Path::new("/m/gone.mkv")));
        // the dead one is asked once, however often the menu opens
        for _ in 0..5 {
            r.ask(&list);
        }
        assert_eq!(r.asked.iter().filter(|f| f.starts_with("/dead")).count(), 1);
    }

    #[test]
    fn what_plays_is_there_whatever_an_older_look_says() {
        let mut r = Recent::by(look);
        r.asked.insert("/m".into());
        r.plays("/m/gone.mkv");
        assert!(!r.take(("/m".into(), vec![("/m/gone.mkv".into(), false)])));
        assert!(!r.gone(Path::new("/m/gone.mkv")));
        // the next look counts again
        r.asked.insert("/m".into());
        assert!(r.take(("/m".into(), vec![("/m/gone.mkv".into(), false)])));
    }

    #[test]
    fn the_list_changes_only_when_a_file_does() {
        let mut r = Recent::by(look);
        let list = files(&["/m/b.mkv", "/m/gone.mkv"]);
        let again = |r: &mut Recent| {
            r.ask(&list);
            let end = Instant::now() + Duration::from_secs(5);
            let mut changed = false;
            while !r.asked.is_empty() {
                assert!(Instant::now() < end);
                changed |= r.hear();
            }
            changed
        };
        // (a file that is not there and never was is no change)
        assert!(again(&mut r));
        assert!(!again(&mut r));
        // deleted since
        r.plays("/m/gone.mkv");
        assert!(again(&mut r));
        assert_eq!(r.shown(&list).collect::<Vec<_>>(), ["/m/b.mkv"]);
    }
}
