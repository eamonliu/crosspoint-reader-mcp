use super::*;
use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Publisher(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    snapshot: Snapshot,
    pending: bool,
    urgent: bool,
}

impl Publisher {
    pub fn start(root: PathBuf, version: &str) -> io::Result<(Self, JoinHandle<()>)> {
        let this = Self(Arc::new(Shared {
            state: Mutex::new(State {
                snapshot: Snapshot {
                    schema_version: SCHEMA_VERSION,
                    session_id: Uuid::new_v4(),
                    seq: 0,
                    updated_at: 0,
                    lifecycle: Lifecycle::Starting,
                    client_label: None,
                    server_version: version.to_owned(),
                    device: None,
                    jobs: Vec::new(),
                    last_result: None,
                },
                pending: true,
                urgent: true,
            }),
            changed: Condvar::new(),
        }));
        let worker = this.clone();
        let thread = thread::Builder::new()
            .name("desktop-status".to_owned())
            .spawn(move || worker.write_loop(&root))?;
        Ok((this, thread))
    }

    fn write_loop(&self, root: &Path) {
        let directory = root.join(SESSION_DIR);
        let id = self.0.state.lock().unwrap().snapshot.session_id;
        let path = directory.join(format!("{id}.json"));
        let heartbeat = Duration::from_millis(HEARTBEAT_MS as u64);
        let mut last = Instant::now();
        loop {
            let mut state = self.0.state.lock().unwrap();
            while !state.urgent {
                let interval = if state.pending {
                    Duration::from_secs(1)
                } else {
                    heartbeat
                };
                let wait = interval.saturating_sub(last.elapsed());
                if wait.is_zero() {
                    break;
                }
                state = self.0.changed.wait_timeout(state, wait).unwrap().0;
            }
            state.pending = false;
            state.urgent = false;
            state.snapshot.seq += 1;
            state.snapshot.updated_at = now();
            let snapshot = state.snapshot.clone();
            drop(state);
            let _ = private_dir(root)
                .and_then(|()| private_dir(&directory))
                .and_then(|()| write_json(&path, &snapshot));
            last = Instant::now();
            if snapshot.lifecycle == Lifecycle::Closed {
                break;
            }
        }
    }

    fn change(&self, update: impl FnOnce(&mut Snapshot) -> Option<bool>) {
        let mut state = self.0.state.lock().unwrap();
        if state.snapshot.lifecycle != Lifecycle::Closed
            && let Some(urgent) = update(&mut state.snapshot)
        {
            state.pending = true;
            state.urgent |= urgent;
            self.0.changed.notify_one();
        }
    }

    pub fn initialized(&self, client: Option<String>) {
        self.change(|snapshot| {
            snapshot.lifecycle = Lifecycle::Initialized;
            snapshot.client_label = client;
            Some(true)
        });
    }

    pub fn close(&self) {
        self.change(|snapshot| {
            snapshot.lifecycle = Lifecycle::Closed;
            snapshot.jobs.clear();
            Some(true)
        });
    }

    pub fn device(&self, device: Device) {
        self.change(|snapshot| {
            snapshot.device = Some(device);
            Some(true)
        });
    }

    pub fn queue(&self, tool: Tool) -> Uuid {
        let job_id = Uuid::new_v4();
        self.change(|snapshot| {
            if snapshot.jobs.len() == MAX_JOBS {
                return None;
            }
            snapshot.jobs.push(Job {
                job_id,
                tool,
                phase: Phase::Queued,
                bytes_done: None,
                bytes_total: None,
            });
            Some(true)
        });
        job_id
    }

    pub fn phase(&self, id: Uuid, phase: Phase, bytes: Option<(usize, usize)>) {
        self.change(|snapshot| {
            let job = snapshot.jobs.iter_mut().find(|job| job.job_id == id)?;
            let urgent = job.phase != phase;
            job.phase = phase;
            job.bytes_done = bytes.map(|(done, _)| done as u64);
            job.bytes_total = bytes.map(|(_, total)| total as u64);
            Some(urgent)
        });
    }

    pub fn finish(&self, id: Uuid, result: Option<Receipt>) {
        self.change(|snapshot| {
            snapshot.jobs.retain(|job| job.job_id != id);
            if let Some(result) = result {
                snapshot.last_result = Some(result);
            }
            Some(true)
        });
    }
}
