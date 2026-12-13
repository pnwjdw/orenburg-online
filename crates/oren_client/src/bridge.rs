//! Single-owner loopback bridge and separately scheduled embedded simulation worker.

use crate::{
    replication::Admission,
    startup_trace::{ControlMilestones, SessionTrace},
};
use oren_net::{
    ClientEndpoint, DEFAULT_LOOPBACK_CAPACITY, Transport, TransportError, create_loopback,
};
use oren_shared::{
    ClientMessage, CommandRequest, ProtocolError, ServerMessage, Validate, WorldSnapshot,
};
use oren_sim::{FixedStepPacer, Simulation, SimulationData, VerifiedMap};
use std::{
    collections::VecDeque,
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
};

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct WorkerReport {
    pub ticks: u64,
    pub controls: Option<oren_sim::ControlDiagnostics>,
}

type WorkerResult = Result<WorkerReport, String>;

pub(crate) struct EmbeddedBridge {
    endpoint: ClientEndpoint,
    worker: Option<JoinHandle<WorkerResult>>,
    running: Arc<AtomicBool>,
    pending: VecDeque<ClientMessage>,
    deferred_snapshot: Option<WorldSnapshot>,
    next_request: Option<u64>,
    joined: Option<WorkerResult>,
    completion: Option<Sender<WorkerResult>>,
    closed: bool,
}

impl EmbeddedBridge {
    /// Start the embedded server with optional character and world persistence.
    pub fn start_with_looks(
        data: SimulationData,
        looks: Option<std::path::PathBuf>,
        startup: Option<SessionTrace>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_world(data, looks, None, startup)
    }

    /// Start the embedded worker from the same pinned index as the map renderer.
    pub fn start_on_map(
        data: SimulationData,
        looks: Option<std::path::PathBuf>,
        map: VerifiedMap,
        startup: Option<SessionTrace>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::start_world(data, looks, Some(map), startup)
    }

    fn start_world(
        data: SimulationData,
        looks: Option<std::path::PathBuf>,
        map: Option<VerifiedMap>,
        startup: Option<SessionTrace>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut pair = create_loopback(DEFAULT_LOOPBACK_CAPACITY)?;
        let endpoint = pair.take_client()?;
        let server = pair.take_server()?;
        let running = Arc::new(AtomicBool::new(true));
        let worker_running = Arc::clone(&running);
        let worker = thread::Builder::new()
            .name("oren-simulation".into())
            .spawn(move || {
                // App is constructed here: no Bevy world crosses the thread boundary.
                let mut simulation = match map {
                    Some(map) => Simulation::new_on_verified_map(server, data, map),
                    None => Simulation::new(server, data),
                }
                .map_err(|error| error.to_string())?;
                if let Some(root) = &looks {
                    simulation.restore_looks(oren_sim::looks::load(root));
                    // Ordinary play keeps world saves beside the looks.
                    simulation.enable_world_saves(root.clone());
                }
                let mut pacer = FixedStepPacer::new();
                let mut milestones = ControlMilestones::default();
                while worker_running.load(Ordering::Relaxed) && !simulation.is_closed() {
                    simulation.step().map_err(|error| error.to_string())?;
                    if let Some(startup) = startup
                        && !milestones.complete()
                        && let Ok(Some(diagnostics)) = simulation.control_diagnostics()
                    {
                        milestones.report(startup, simulation.tick(), diagnostics);
                    }
                    if let (Some(root), Some(changed)) = (&looks, simulation.take_changed_looks())
                        && let Err(error) = oren_sim::looks::save(root, &changed)
                    {
                        tracing::warn!("Внешность не сохранена: {error}");
                    }
                    pacer.wait_after_step().map_err(|error| error.to_string())?;
                }
                // Save on exit (§5); a failure must not lose the session report.
                if looks.is_some()
                    && let Err(error) = simulation.save_world()
                {
                    tracing::warn!("Мир не сохранён при выходе: {error}");
                }
                simulation.close();
                Ok(WorkerReport {
                    ticks: simulation.tick(),
                    controls: simulation
                        .control_diagnostics()
                        .map_err(|error| error.to_string())?,
                })
            })?;
        Ok(Self {
            endpoint,
            worker: Some(worker),
            running,
            pending: VecDeque::with_capacity(64),
            deferred_snapshot: None,
            next_request: Some(1),
            joined: None,
            completion: None,
            closed: false,
        })
    }

    pub fn send(&mut self, message: &ClientMessage) -> Result<(), String> {
        if self.closed {
            return Err("Симуляция отключена".into());
        }
        message.validate().map_err(|error| error.to_string())?;
        if self.pending.len() >= 64 {
            return Err("Очередь намерений клиента заполнена".into());
        }
        if self.pending.is_empty() {
            match self.endpoint.try_send(message) {
                Ok(()) => return Ok(()),
                Err(TransportError::QueueFull) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        self.pending.push_back(message.clone());
        Ok(())
    }

    pub fn command(&mut self, text: &str) -> Result<u64, String> {
        let request_id = self.next_request.ok_or("Исчерпаны номера команд")?;
        self.send(&ClientMessage::Command(CommandRequest {
            request_id,
            text: text.into(),
        }))?;
        self.next_request = request_id.checked_add(1);
        Ok(request_id)
    }

    pub fn poll(
        &mut self,
        mut apply: impl FnMut(ServerMessage) -> Result<Admission, ProtocolError>,
    ) -> Result<(), String> {
        // Input progresses independently of the presentation history.
        while let Some(message) = self.pending.front() {
            match self.endpoint.try_send(message) {
                Ok(()) => {
                    self.pending.pop_front();
                }
                Err(TransportError::QueueFull) => break,
                Err(TransportError::Closed) => {
                    // The peer cannot receive more inputs. Finish consuming its
                    // incoming FIFO before reporting the connection closed.
                    self.pending.clear();
                    break;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        for _ in 0..512 {
            let message = if let Some(snapshot) = self.deferred_snapshot.take() {
                ServerMessage::Snapshot(snapshot)
            } else {
                match self.endpoint.try_recv() {
                    Ok(Some(message)) => message,
                    Ok(None) => break,
                    Err(TransportError::Closed) => {
                        self.closed = true;
                        self.finish_worker()?;
                        break;
                    }
                    Err(error) => return Err(error.to_string()),
                }
            };
            if let Admission::Deferred(snapshot) =
                apply(message).map_err(|error| error.to_string())?
            {
                // A single unaccepted head is enough. Remaining packets stay
                // in Transport and cannot overtake it while the clock catches up.
                self.deferred_snapshot = Some(*snapshot);
                break;
            }
        }
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn completion(&mut self) -> Result<Receiver<WorkerResult>, String> {
        if self.completion.is_some() {
            return Err("Канал завершения уже создан".into());
        }
        let (sender, receiver) = channel();
        self.completion = Some(sender);
        Ok(receiver)
    }

    fn finish_worker(&mut self) -> WorkerResult {
        if let Some(worker) = self.worker.take() {
            self.joined = Some(
                worker
                    .join()
                    .map_err(|_| "Поток симуляции аварийно завершился".to_owned())
                    .and_then(|result| result),
            );
        }
        self.joined
            .clone()
            .ok_or_else(|| "Нет результата потока симуляции".to_owned())?
    }

    pub fn shutdown(&mut self) -> WorkerResult {
        self.running.store(false, Ordering::Relaxed);
        self.endpoint.close();
        self.closed = true;
        self.pending.clear();
        self.deferred_snapshot = None;
        self.finish_worker()
    }
}

impl Drop for EmbeddedBridge {
    fn drop(&mut self) {
        if self.worker.is_some() || self.completion.is_some() {
            let result = self.shutdown();
            if let Err(error) = &result {
                bevy::log::error!("Симуляция: {error}");
                eprintln!("Симуляция: {error}");
            }
            if let Some(completion) = self.completion.take() {
                // The receiver may be gone during an earlier startup error.
                let _ = completion.send(result);
            }
        }
    }
}
