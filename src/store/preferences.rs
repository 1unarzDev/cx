//! Small preference files (pins, launch modes, Claude accounts) that the viewer changes
//! on the thread that reads keys. Any write there can wait seconds on a busy disk: not
//! only fsync, but also rename over a file, chmod and the lock another cx holds while it
//! writes. So while a viewer runs (`save_in_background`), a change is applied in memory
//! at once and one other thread makes the durable write under the file's lock. Elsewhere
//! (the CLI) the write happens before `edit` returns.
use super::{
    ensure_at, private_lock, private_state_name, read_state_at, state_dir, write_state_at,
};
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
};

pub(super) struct File {
    pub name: &'static str,
    pub lock: &'static str,
    pub limit: usize,
}

/// One change, kept as the change itself rather than its result, so what another cx saved
/// meanwhile stays. It may be applied again to a file that already holds it (a read
/// racing the writer), so it must give the same result twice.
type Change = Arc<dyn Fn(&mut Value) -> Result<()> + Send + Sync>;

struct Pending {
    seq: u64,
    dir: PathBuf,
    file: &'static File,
    change: Change,
}
#[derive(Default)]
struct State {
    next: u64,
    pending: Vec<Pending>,
    failed: Option<String>,
    /// The last failure, until a save works: a listing that retries one repeats it.
    failing: Option<String>,
    closing: bool,
}
#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}
impl Queue {
    /// Never held across a file operation: the input thread takes it.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }
    fn run(&self) {
        let mut state = self.state();
        loop {
            let Some(first) = state.pending.first() else {
                if state.closing {
                    return;
                }
                state = self.wait(state);
                continue;
            };
            // Everything waiting for one file goes in one write.
            let (dir, file) = (first.dir.clone(), first.file);
            let same = |p: &&Pending| p.dir == dir && p.file.name == file.name;
            let last = state.pending.iter().filter(same).map(|p| p.seq).max();
            let changes: Vec<Change> = state
                .pending
                .iter()
                .filter(same)
                .map(|p| p.change.clone())
                .collect();
            drop(state);
            let result = save(&dir, file, &changes);
            state = self.state();
            // (Only now: until the file holds them, reads apply them on top of it.)
            state
                .pending
                .retain(|p| p.dir != dir || p.file.name != file.name || Some(p.seq) > last);
            let failing = result.err().map(|e| format!("{e:#}"));
            if failing.is_some() && failing != state.failing {
                state.failed = failing.clone();
            }
            state.failing = failing;
            self.changed.notify_all();
        }
    }
}

thread_local! {
    /// Set on the viewer's input thread only.
    static BACKGROUND: RefCell<Option<Arc<Queue>>> = const { RefCell::new(None) };
}
fn background() -> Option<Arc<Queue>> {
    BACKGROUND.with(|b| b.borrow().clone())
}

/// Until dropped, this thread's preference changes are saved by another thread. Dropping
/// it waits for them, so a change made just before quitting is kept.
pub struct Saver(Option<(Arc<Queue>, thread::JoinHandle<()>)>);
pub fn save_in_background() -> Saver {
    let queue = Arc::new(Queue::default());
    let worker = queue.clone();
    // (No thread to be had: changes are saved in place, as in the CLI.)
    let started = thread::Builder::new()
        .name("preferences".into())
        .spawn(move || worker.run());
    Saver(started.ok().map(|handle| {
        BACKGROUND.with(|b| *b.borrow_mut() = Some(queue.clone()));
        (queue, handle)
    }))
}
impl Saver {
    /// Wait for every change so far to be on disk (before an `exec`, which drops nothing).
    pub fn flush(&self) {
        if let Some((queue, _)) = &self.0 {
            let mut state = queue.state();
            while !state.pending.is_empty() {
                state = queue.wait(state);
            }
        }
    }
    /// Why a change could not be saved, once.
    pub fn failure(&self) -> Option<String> {
        self.0.as_ref()?.0.state().failed.take()
    }
}
impl Drop for Saver {
    fn drop(&mut self) {
        if let Some((queue, handle)) = self.0.take() {
            BACKGROUND.with(|b| *b.borrow_mut() = None);
            queue.state().closing = true;
            queue.changed.notify_all();
            let _ = handle.join();
        }
    }
}

/// The preference as this thread sees it: the file, with its changes still to be saved.
pub(super) fn read<T: Serialize + DeserializeOwned + Default>(file: &'static File) -> Result<T> {
    let dir = state_dir();
    // Taken before the file is read: a change saved in between is then applied twice
    // (harmless) instead of missed.
    let pending: Vec<Change> = background().map_or_else(Vec::new, |queue| {
        let state = queue.state();
        let ours = |p: &&Pending| p.dir == dir && p.file.name == file.name;
        let pending = state.pending.iter().filter(ours);
        pending.map(|p| p.change.clone()).collect()
    });
    if pending.is_empty() {
        return Ok(read_state_at(&dir, file.name, file.limit as u64)?.unwrap_or_default());
    }
    let mut value: Value = read_state_at(&dir, file.name, file.limit as u64)?.unwrap_or_default();
    for change in &pending {
        // (One that no longer applies is reported by the writer.)
        let mut next = value.clone();
        if change(&mut next).is_ok() {
            value = next;
        }
    }
    typed(value)
}
fn typed<T: DeserializeOwned + Default>(value: Value) -> Result<T> {
    if value.is_null() {
        return Ok(T::default());
    }
    Ok(serde_json::from_value(value)?)
}

/// Change a preference and return it as changed. `change` runs more than once (see
/// `Change`). What it refuses is refused here; a disk error in the background is
/// `Saver::failure`.
pub(super) fn edit<T: Serialize + DeserializeOwned + Default + 'static>(
    file: &'static File,
    change: impl Fn(&mut T) -> Result<()> + Send + Sync + 'static,
) -> Result<T> {
    let erased: Change = {
        let change = Arc::new(change);
        Arc::new(move |value: &mut Value| {
            let mut t: T = typed(value.take())?;
            change(&mut t)?;
            *value = serde_json::to_value(t)?;
            Ok(())
        })
    };
    let Some(queue) = background() else {
        save(&ensure_at(state_dir())?, file, &[erased])?;
        return read(file);
    };
    let before = serde_json::to_value(read::<T>(file)?)?;
    let mut after = before.clone();
    erased(&mut after)?;
    if after != before {
        private_state_name(file.name)?;
        anyhow::ensure!(
            serde_json::to_vec(&after)?.len() <= file.limit,
            "private state exceeds limit"
        );
        let mut state = queue.state();
        state.next += 1;
        let seq = state.next;
        state.pending.push(Pending {
            seq,
            dir: state_dir(),
            file,
            change: erased,
        });
        queue.changed.notify_all();
    }
    typed(after)
}

/// Apply `changes` to the file under its lock, writing it (durably) when they changed it.
/// A change that is refused does not hold back the others.
fn save(dir: &Path, file: &File, changes: &[Change]) -> Result<()> {
    let dir = ensure_at(dir.to_path_buf())?;
    let _lock = private_lock(&dir, file.lock, true)?;
    let before: Value = read_state_at(&dir, file.name, file.limit as u64)?.unwrap_or_default();
    let mut after = before.clone();
    let mut refused = Ok(());
    for change in changes {
        let mut next = after.clone();
        match change(&mut next) {
            Ok(()) => after = next,
            Err(e) => refused = Err(e),
        }
    }
    if after != before {
        write_state_at(&dir, file.name, &after, file.limit)?;
    }
    refused.with_context(|| format!("change {}", file.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::time::Duration;

    static MODES: File = File {
        name: "launch-modes.json",
        lock: "launch-modes.lock",
        limit: 1024,
    };
    fn add(word: &'static str) -> Result<BTreeSet<String>> {
        edit(&MODES, move |s: &mut BTreeSet<String>| {
            anyhow::ensure!(word != "refused", "no");
            s.insert(word.into());
            Ok(())
        })
    }
    fn on_disk() -> BTreeSet<String> {
        read_state_at(&state_dir(), MODES.name, 1024)
            .unwrap()
            .unwrap_or_default()
    }
    fn words(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    /// The lock another cx holds while the disk is busy stands in for any slow write:
    /// the changing thread goes on, sees its changes, and keeps the other's.
    #[test]
    fn a_viewer_never_waits_for_the_disk_and_keeps_both_viewers_changes() {
        super::super::isolate_test_state();
        let dir = ensure_at(state_dir()).unwrap();
        let saver = save_in_background();
        let busy = private_lock(&dir, MODES.lock, true).unwrap();
        let (done, waited) = std::sync::mpsc::channel();
        let theirs = dir.clone();
        let guard = thread::spawn(move || {
            // Let go of the lock if the test's thread is stuck behind it.
            let late = waited.recv_timeout(Duration::from_secs(20)).is_err();
            // The other cx's change, made while ours wait.
            write_state_at(&theirs, MODES.name, &words(&["theirs"]), 1024).unwrap();
            drop(busy);
            late
        });
        assert_eq!(add("a").unwrap(), words(&["a"]));
        assert_eq!(add("b").unwrap(), words(&["a", "b"]));
        assert_eq!(
            read::<BTreeSet<String>>(&MODES).unwrap(),
            words(&["a", "b"])
        );
        assert!(add("refused").is_err(), "refused at once");
        assert!(on_disk().is_empty(), "nothing is written by this thread");
        let _ = done.send(());
        assert!(!guard.join().unwrap(), "the changes waited for the lock");
        saver.flush();
        assert_eq!(on_disk(), words(&["a", "b", "theirs"]));
        assert_eq!(saver.failure(), None);
        // A change made just before quitting is saved.
        add("last").unwrap();
        drop(saver);
        assert_eq!(on_disk(), words(&["a", "b", "last", "theirs"]));
        // Without a viewer the write is done on return.
        add("cli").unwrap();
        assert!(on_disk().contains("cli"));
    }
    #[test]
    fn a_failed_save_is_reported_once_and_the_next_one_works() {
        super::super::isolate_test_state();
        let dir = ensure_at(state_dir()).unwrap();
        let saver = save_in_background();
        std::fs::create_dir(dir.join(MODES.lock)).unwrap();
        add("a").unwrap();
        saver.flush();
        assert!(saver.failure().is_some());
        assert_eq!(saver.failure(), None);
        add("a").unwrap();
        saver.flush();
        assert_eq!(saver.failure(), None, "the same failure is not repeated");
        std::fs::remove_dir(dir.join(MODES.lock)).unwrap();
        add("b").unwrap();
        saver.flush();
        assert_eq!(on_disk(), words(&["b"]));
    }
}
