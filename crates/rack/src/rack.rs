use crate::remote::{Monitor, Ramp, Remote};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU32, Ordering::*},
    },
    thread,
    time::Duration,
};
use undenoise_host::{Effect, HOP};

/// One place in the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Never used twice, so it also names the settings file.
    pub id: u32,
    pub plugin: PathBuf,
    /// Switched off, it keeps its place and settings, but no process runs.
    pub on: bool,
    /// The original sound never passes in its place. Silence does. See [`Monitor::guard`].
    pub guard: bool,
}
impl Entry {
    /// Whether the running process can stay. The guard changes without a restart.
    fn same(&self, other: &Self) -> bool {
        (self.id, self.on) == (other.id, other.on) && self.plugin == other.plugin
    }
}

/// Used by the audio thread alone, except when it is put in and taken out. So the lock is always free.
type Stage = Arc<Mutex<Remote>>;

struct Item {
    entry: Entry,
    stage: Stage,
    monitor: Arc<Monitor>,
}

// Capture the guard flags and order together for the audio thread.
type Layout = Vec<(Stage, bool)>;

struct Shared {
    list: Mutex<Arc<Layout>>,
    generation: AtomicU32,
}

/// The external plug-ins in their order. They live on when devices change.
pub struct Rack {
    program: PathBuf,
    folder: PathBuf,
    items: Mutex<Vec<Item>>,
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Rack {
    /// `program` runs one plug-in, `folder` keeps their settings. Starts nothing.
    pub fn new(program: PathBuf, folder: PathBuf) -> Self {
        let shared = Shared {
            list: Mutex::default(),
            generation: AtomicU32::new(0),
        };
        Self {
            program,
            folder,
            items: Mutex::default(),
            shared: Arc::new(shared),
        }
    }

    /// Bring the running plug-ins in line with `entries`, in this order. Those that stay are not
    /// interrupted. Returns at once; the sound follows at the next hop.
    pub fn arrange(&self, entries: &[Entry]) -> io::Result<()> {
        self.renew(entries, None)
    }
    /// The same with one that starts anew. It never leaves the chain, so nothing gets past it.
    fn renew(&self, entries: &[Entry], fresh: Option<u32>) -> io::Result<()> {
        let mut items = lock(&self.items);
        let mut old = std::mem::take(&mut *items);
        // A stage moved behind a guard may still contain dry history of
        // arbitrary length. Never carry that instance across the boundary.
        let previous: Vec<_> = old.iter().map(|i| i.entry.clone()).collect();
        let mut failure = None;
        for entry in entries.iter().filter(|e| e.on) {
            let crossed = entries
                .iter()
                .take_while(|e| e.id != entry.id)
                .filter(|e| e.on && e.guard)
                .any(|guard| {
                    !previous
                        .iter()
                        .take_while(|e| e.id != entry.id)
                        .any(|e| e.guard && e.same(guard))
                });
            let stays = |i: &Item| !crossed && i.entry.same(entry) && fresh != Some(entry.id);
            if let Some(at) = old.iter().position(stays) {
                let mut item = old.swap_remove(at);
                item.monitor.guard(entry.guard);
                item.entry = entry.clone();
                items.push(item);
                continue;
            }
            let settings = self.folder.join(format!("{}.unplug", entry.id));
            let args = vec![entry.plugin.clone().into(), settings.into()];
            let predecessor = old
                .iter()
                .find(|i| i.entry.same(entry) && i.monitor.editor_requested())
                .map(|i| i.monitor.clone());
            let mut remote =
                Remote::open_after(self.program.clone(), args, entry.guard, predecessor)
                    .unwrap_or_else(|e| {
                        let reason = e.to_string();
                        failure = Some(e);
                        Remote::dead(reason, entry.guard)
                    });
            remote.wait_for_wet = crossed && previous.iter().any(|e| e.same(entry));
            items.push(Item {
                entry: entry.clone(),
                monitor: remote.monitor(),
                stage: Arc::new(Mutex::new(remote)),
            });
        }
        self.publish(&items, old);
        failure.map_or(Ok(()), Err)
    }

    /// Start a failed plug-in anew.
    pub fn retry(&self, id: u32) -> io::Result<()> {
        let entries: Vec<_> = lock(&self.items).iter().map(|i| i.entry.clone()).collect();
        self.renew(&entries, Some(id))
    }

    pub fn monitor(&self, id: u32) -> Option<Arc<Monitor>> {
        lock(&self.items)
            .iter()
            .find(|i| i.entry.id == id)
            .map(|i| i.monitor.clone())
    }

    fn publish(&self, items: &[Item], gone: Vec<Item>) {
        let list = Arc::new(
            items
                .iter()
                .map(|i| (i.stage.clone(), i.entry.guard))
                .collect::<Layout>(),
        );
        let before = std::mem::replace(&mut *lock(&self.shared.list), list);
        self.shared.generation.fetch_add(1, Release);
        // Ending a process takes time, and freeing memory has no place on the audio thread. Hold on
        // until that thread has moved to the new list, then clean up here.
        let gone: Vec<Stage> = gone.into_iter().map(|i| i.stage).collect();
        let clean = move || {
            for _ in 0..200 {
                if Arc::strong_count(&before) == 1 {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            drop(before);
            drop(gone);
        };
        // If no thread can be made, the closure is dropped right here, which is late but correct.
        let _ = thread::Builder::new().name("Clean up".into()).spawn(clean);
    }

    /// The whole chain as one stage, for one audio session.
    pub fn stage(&self) -> Box<dyn Effect> {
        let list = lock(&self.shared.list);
        Box::new(Chain {
            discard: protected_delay(&list),
            list: list.clone(),
            generation: self.shared.generation.load(Acquire),
            shared: self.shared.clone(),
            between: [0.; HOP],
            ramp: Ramp::default(),
        })
    }
}

impl Drop for Rack {
    fn drop(&mut self) {
        let gone = std::mem::take(&mut *lock(&self.items));
        *lock(&self.shared.list) = Arc::default();
        self.shared.generation.fetch_add(1, Release);
        // End all at the same time: each may take a moment to write its settings.
        thread::scope(|s| {
            for item in gone {
                s.spawn(move || drop(item));
            }
        });
    }
}

// When the guard moves upstream, later effects can still hold samples
// received before protection. Drain their combined reported latency.
fn protected_delay(list: &Layout) -> usize {
    list.iter()
        .skip_while(|(_, guard)| !guard)
        .map(|(stage, _)| lock(stage).latency() as usize)
        .sum()
}

struct Chain {
    discard: usize,
    list: Arc<Layout>,
    generation: u32,
    shared: Arc<Shared>,
    between: [f32; HOP],
    ramp: Ramp,
}

impl Effect for Chain {
    fn latency(&self) -> u32 {
        self.list.iter().map(|(s, _)| lock(s).latency()).sum()
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> io::Result<()> {
        let generation = self.shared.generation.load(Acquire);
        let mut switched = false;
        if generation != self.generation
            && let Ok(list) = self.shared.list.try_lock()
        {
            if list.iter().any(|(_, guard)| *guard) {
                // A previous unprotected sample must not seed the transition ramp,
                // even when all newly protected stages report zero latency.
                self.ramp = Ramp::default();
                // A replacement may still be starting and report zero. Retain the old drain bound too.
                self.discard = self
                    .discard
                    .max(self.latency() as usize)
                    .max(protected_delay(&list));
            }
            self.list = list.clone();
            self.generation = generation;
            switched = true;
        }
        output.copy_from_slice(input);
        for (stage, _) in self.list.iter() {
            self.between.copy_from_slice(output);
            lock(stage).process(&self.between, output)?;
        }
        if self.discard > 0 {
            let n = self.discard.min(output.len());
            output[..n].fill(0.);
            self.discard -= n;
            // A transition ramp must not add any old samples back.
            self.ramp = Ramp::default();
        }
        self.ramp.pass(output, switched);
        Ok(())
    }
}
