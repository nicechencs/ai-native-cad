//! Subprocess boundary for geometry operations. Each pipe message is one JSON line.

use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cad_kernel_occt::{GeometryKernel, default_brep_kernel};
use serde::{Deserialize, Serialize};

use crate::RuntimeError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRequestEnvelope {
    pub request_id: u64,
    pub request: GeomWorkerRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GeomWorkerRequest {
    Ping,
    MakeBoxCheck {
        width_mm: f64,
        depth_mm: f64,
        height_mm: f64,
    },
    SerializeBoxBin {
        width_mm: f64,
        depth_mm: f64,
        height_mm: f64,
    },
    PurgeMemory,
    Shutdown,
    CrashForTest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeomWorkerResponse {
    pub request_id: u64,
    pub worker_pid: u32,
    pub ok: bool,
    pub volume_mm3: Option<f64>,
    /// Binary B-Rep encoded as base64.
    pub brep_bytes_base64: Option<String>,
    pub note: Option<String>,
    pub error: Option<String>,
}

/// Run the worker in a process that reserves stdout for protocol responses.
pub fn run_geom_worker_stdio() -> io::Result<()> {
    let kernel = default_brep_kernel();
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let envelope: WorkerRequestEnvelope = serde_json::from_str(&line?)?;
        let shutdown = matches!(envelope.request, GeomWorkerRequest::Shutdown);
        let mut response = GeomWorkerResponse {
            request_id: envelope.request_id,
            worker_pid: std::process::id(),
            ok: true,
            volume_mm3: None,
            brep_bytes_base64: None,
            note: None,
            error: None,
        };
        if let Err(error) = run_request(kernel.as_ref(), envelope.request, &mut response) {
            response.ok = false;
            response.error = Some(error);
        }
        serde_json::to_writer(&mut stdout, &response)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
        if shutdown {
            break;
        }
    }
    Ok(())
}

fn run_request(
    kernel: &dyn GeometryKernel,
    request: GeomWorkerRequest,
    response: &mut GeomWorkerResponse,
) -> Result<(), String> {
    use GeomWorkerRequest::*;

    let serialize = matches!(request, SerializeBoxBin { .. });
    match request {
        Ping => response.note = Some(kernel.backend_name().to_owned()),
        PurgeMemory => kernel.purge_kernel_memory(),
        Shutdown => (),
        CrashForTest => std::process::exit(139),
        MakeBoxCheck {
            width_mm,
            depth_mm,
            height_mm,
        }
        | SerializeBoxBin {
            width_mm,
            depth_mm,
            height_mm,
        } => {
            let size = [width_mm, depth_mm, height_mm];
            if !size.iter().all(|value| value.is_finite() && *value > 0.0) {
                return Err("box dimensions must be finite and positive".into());
            }
            let solid = kernel.make_box(size, [0.0; 3], Default::default());
            let check = kernel.check_solid(&solid);
            if !check.watertight || !check.volume_mm3.is_finite() || check.volume_mm3 <= 0.0 {
                return Err(format!("invalid box geometry: {:?}", check.issues));
            }
            response.volume_mm3 = Some(check.volume_mm3);
            if serialize {
                let bytes = kernel
                    .serialize_solid_brep_bin(&solid)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "binary B-Rep requires a native OCCT solid".to_owned())?;
                response.brep_bytes_base64 = Some(encode_base64(&bytes));
            }
        }
    }
    Ok(())
}

fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        encoded.push(char::from(ALPHABET[(a >> 2) as usize]));
        encoded.push(char::from(ALPHABET[((a & 3) << 4 | b >> 4) as usize]));
        encoded.push(if chunk.len() >= 2 {
            char::from(ALPHABET[((b & 15) << 2 | c >> 6) as usize])
        } else {
            '='
        });
        encoded.push(if chunk.len() == 3 {
            char::from(ALPHABET[(c & 63) as usize])
        } else {
            '='
        });
    }
    encoded
}

#[derive(Debug, Clone)]
pub struct GeomWorkerLaunchConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub request_timeout: Duration,
}

pub struct GeomWorkerClient {
    config: GeomWorkerLaunchConfig,
    process: Option<WorkerProcess>,
    next_request_id: u64,
    respawn_count: u64,
    closed: bool,
}

impl GeomWorkerClient {
    pub fn spawn(config: GeomWorkerLaunchConfig) -> Result<Self, RuntimeError> {
        let process = WorkerProcess::spawn(&config).map_err(|err| {
            cad_observe::tracing::error!(
                component = "cad-runtime.geom_worker",
                operation = "geom_worker_spawn",
                code = cad_observe::codes::R011_IPC_FAILED,
                error_type = "SpawnFailed",
                path = %config.program.display(),
                "{}",
                cad_observe::sanitize_message(&err.to_string())
            );
            err
        })?;
        Ok(Self {
            config,
            process: Some(process),
            next_request_id: 0,
            respawn_count: 0,
            closed: false,
        })
    }

    pub fn request(&mut self, req: GeomWorkerRequest) -> Result<GeomWorkerResponse, RuntimeError> {
        if self.closed {
            return Err(RuntimeError::Invalid("geometry worker is shut down".into()));
        }
        let shutdown = matches!(req, GeomWorkerRequest::Shutdown);
        let retry = !matches!(
            req,
            GeomWorkerRequest::Shutdown | GeomWorkerRequest::CrashForTest
        );
        let mut frame = serde_json::to_vec(&WorkerRequestEnvelope {
            request_id: self.next_request_id,
            request: req,
        })
        .map_err(io::Error::from)?;
        frame.push(b'\n');
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);

        let started = Instant::now();
        let mut first_exit: Option<i32> = None;
        let mut result = self.exchange(&frame, request_id);
        if let Err(err) = &result {
            first_exit = self.collect_exit_code_short();
            let first_err_msg = cad_observe::sanitize_message(&err.to_string());
            let first_err_type = worker_io_error_type(err);
            self.process.take();
            if retry {
                if let Some(code) = first_exit {
                    cad_observe::tracing::warn!(
                        component = "cad-runtime.geom_worker",
                        operation = "geom_worker_retry",
                        code = cad_observe::codes::R015_DAEMON_RECONNECT,
                        error_type = first_err_type,
                        exit_code = code,
                        "{first_err_msg}"
                    );
                } else {
                    cad_observe::tracing::warn!(
                        component = "cad-runtime.geom_worker",
                        operation = "geom_worker_retry",
                        code = cad_observe::codes::R015_DAEMON_RECONNECT,
                        error_type = first_err_type,
                        "{first_err_msg}"
                    );
                }
                result = self.exchange(&frame, request_id);
            }
        }
        if shutdown
            && result.is_ok()
            && let Some(process) = &mut self.process
        {
            // Give the worker time to return from its entry point after acknowledging shutdown.
            while matches!(process.child.try_wait(), Ok(None)) {
                let remaining = self
                    .config
                    .request_timeout
                    .saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(5)));
            }
        }
        if let Err(err) = &result {
            let exit_code = if retry {
                self.collect_exit_code_short().or(first_exit)
            } else {
                first_exit
            };
            let duration_ms = started.elapsed().as_millis() as u64;
            let err_type = worker_io_error_type(err);
            let safe_msg = cad_observe::sanitize_message(&err.to_string());
            if let Some(code) = exit_code {
                cad_observe::tracing::error!(
                    component = "cad-runtime.geom_worker",
                    operation = "geom_worker_request",
                    code = cad_observe::codes::R011_IPC_FAILED,
                    error_type = err_type,
                    exit_code = code,
                    duration_ms,
                    "{safe_msg}"
                );
            } else {
                cad_observe::tracing::error!(
                    component = "cad-runtime.geom_worker",
                    operation = "geom_worker_request",
                    code = cad_observe::codes::R011_IPC_FAILED,
                    error_type = err_type,
                    duration_ms,
                    "{safe_msg}"
                );
            }
        }
        if result.is_err() || shutdown {
            self.process.take();
        }
        self.closed = shutdown;
        result.map_err(Into::into)
    }

    fn collect_exit_code_short(&mut self) -> Option<i32> {
        let process = self.process.as_mut()?;
        let deadline = Instant::now() + Duration::from_millis(150);
        loop {
            if let Ok(Some(status)) = process.child.try_wait() {
                return status.code();
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn exchange(&mut self, frame: &[u8], request_id: u64) -> io::Result<GeomWorkerResponse> {
        if self.process.is_none() {
            self.process = Some(WorkerProcess::spawn(&self.config)?);
            self.respawn_count += 1;
        }
        let process = self.process.as_mut().expect("worker process was spawned");
        if let Some(status) = process.child.try_wait()? {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("geometry worker exited: {status}"),
            ));
        }
        process
            .requests
            .as_ref()
            .expect("worker request sender")
            .send(frame.to_vec())
            .map_err(|_| worker_disconnected())?;
        let response = match process.responses.recv_timeout(self.config.request_timeout) {
            Ok(result) => result?,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "geometry worker request timed out",
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(worker_disconnected()),
        };
        if response.request_id != request_id || response.worker_pid != process.child.id() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "geometry worker response does not match the request",
            ));
        }
        Ok(response)
    }

    pub fn respawn_count(&self) -> u64 {
        self.respawn_count
    }

    pub fn worker_pid(&self) -> Option<u32> {
        self.process.as_ref().map(|process| process.child.id())
    }

    pub fn shutdown(&mut self) {
        if self.process.is_some() {
            let _ = self.request(GeomWorkerRequest::Shutdown);
        }
        self.closed = true;
    }
}

impl Drop for GeomWorkerClient {
    fn drop(&mut self) {
        self.process.take();
    }
}

struct WorkerProcess {
    child: Child,
    requests: Option<mpsc::Sender<Vec<u8>>>,
    responses: mpsc::Receiver<io::Result<GeomWorkerResponse>>,
    io_thread: Option<JoinHandle<()>>,
}

impl WorkerProcess {
    fn spawn(config: &GeomWorkerLaunchConfig) -> io::Result<Self> {
        let mut cmd = Command::new(&config.program);
        cmd.args(&config.args);
        if !config
            .env
            .iter()
            .any(|(key, _)| key == cad_observe::env::TRACE_ID)
            && let Some(trace_id) = cad_observe::current_trace_id()
                .map(str::to_owned)
                .or_else(cad_observe::env::trace_id)
        {
            cmd.env(cad_observe::env::TRACE_ID, trace_id);
        }
        cmd.envs(config.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let child = cmd.spawn()?;
        let (requests, outgoing) = mpsc::channel();
        let (incoming, responses) = mpsc::channel();
        let mut process = Self {
            child,
            requests: Some(requests),
            responses,
            io_thread: None,
        };
        let mut stdin = process.child.stdin.take().expect("piped stdin");
        let stdout = process.child.stdout.take().expect("piped stdout");
        process.io_thread = Some(thread::Builder::new().name("cad-geom-pipes".into()).spawn(
            move || {
                let mut lines = BufReader::new(stdout).lines();
                for frame in outgoing {
                    let response = stdin.write_all(&frame).and_then(|()| {
                        for line in lines.by_ref() {
                            let line = line?;
                            // A self-reexecuted libtest emits this banner before the entry point runs.
                            if line.is_empty() || line == "running 1 test" {
                                continue;
                            }
                            return serde_json::from_str(&line).map_err(io::Error::from);
                        }
                        Err(worker_disconnected())
                    });
                    let failed = response.is_err();
                    if incoming.send(response).is_err() || failed {
                        break;
                    }
                }
            },
        )?);
        Ok(process)
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // Release the sender before joining so an idle pipe thread can exit.
        self.requests.take();
        if let Some(thread) = self.io_thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker_disconnected() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "geometry worker disconnected")
}

fn worker_io_error_type(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::TimedOut => "Timeout",
        io::ErrorKind::BrokenPipe => "ProcessDisconnected",
        io::ErrorKind::InvalidData => "ProtocolMismatch",
        _ => "IpcIoError",
    }
}
