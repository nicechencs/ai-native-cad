//! Loopback HTTP service for CAD compilation and resumable asset uploads.
//!
//! Upload sessions can be resumed for the lifetime of the server. Completed
//! assets remain in the configured upload directory after shutdown.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cad_evaluator::{
    EvaluatedScene, GraphEvaluator, MerkleEvalCache, graph_report_to_evaluation_output,
    select_terminal_solid_ids,
};
use cad_kernel_occt::{SolidShape, default_brep_kernel};
use cad_render::{CompactScene, SceneInstance};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    CanonicalGraph, ComputeScheduler, Priority, RuntimeError, sha256_file_streaming, sha256_hex,
    write_file_atomic,
};

const CHUNK_SIZE: usize = 1_048_576;
const MAX_BODY: usize = 8 * CHUNK_SIZE;
const MAX_HEADERS: u64 = 16 * 1024;
const MAX_CONNECTIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct CadLocalServer {
    scheduler: &'static ComputeScheduler,
    cache: Arc<RwLock<MerkleEvalCache>>,
    upload_root: PathBuf,
    uploads: Mutex<HashMap<String, Arc<Mutex<Upload>>>>,
    stopping: AtomicBool,
}

pub struct CadLocalServerHandle {
    addr: SocketAddr,
    server: Arc<CadLocalServer>,
    listener_thread: Mutex<Option<JoinHandle<()>>>,
}

impl CadLocalServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Stop accepting requests, close active connections, and join their handlers.
    pub fn shutdown(&self) {
        self.server.stopping.store(true, Ordering::Release);
        let mut task = self
            .listener_thread
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(listener_thread) = task.take() {
            listener_thread.thread().unpark();
            let _ = listener_thread.join();
        }
    }
}

impl Drop for CadLocalServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl CadLocalServer {
    /// Start a loopback-only server. Pass port `0` to let the OS assign a port.
    pub fn bind(addr: &str, upload_root: PathBuf) -> Result<CadLocalServerHandle, RuntimeError> {
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        if !addr.ip().is_loopback() {
            return Err(RuntimeError::Invalid(
                "the local server requires a loopback address".into(),
            ));
        }
        listener.set_nonblocking(true)?;
        let upload_root = std::path::absolute(upload_root)?;
        if upload_root.to_str().is_none() {
            return Err(RuntimeError::Invalid(
                "upload root must be a Unicode path".into(),
            ));
        }
        fs::create_dir_all(&upload_root)?;
        let server = Arc::new(Self {
            scheduler: ComputeScheduler::global(),
            cache: Arc::new(RwLock::new(MerkleEvalCache::new())),
            upload_root,
            uploads: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
        });
        let listener_thread = thread::Builder::new()
            .name("cad-local-http".into())
            .spawn({
                let server = Arc::clone(&server);
                move || server.serve(listener)
            })?;
        Ok(CadLocalServerHandle {
            addr,
            server,
            listener_thread: Mutex::new(Some(listener_thread)),
        })
    }

    fn serve(self: &Arc<Self>, listener: TcpListener) {
        let mut active: Vec<(TcpStream, JoinHandle<()>)> = Vec::new();
        while !self.stopping.load(Ordering::Acquire) {
            active.retain_mut(|(_, task)| !task.is_finished());
            if active.len() >= MAX_CONNECTIONS {
                thread::park_timeout(Duration::from_millis(10));
                continue;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    let Ok(socket) = stream.try_clone() else {
                        continue;
                    };
                    let server = Arc::clone(self);
                    if let Ok(task) =
                        thread::Builder::new().spawn(move || server.serve_connection(stream))
                    {
                        active.push((socket, task));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::park_timeout(Duration::from_millis(10));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        for (socket, _) in &active {
            let _ = socket.shutdown(Shutdown::Both);
        }
        for (_, task) in active {
            let _ = task.join();
        }
    }

    fn serve_connection(&self, mut stream: TcpStream) {
        if stream.set_nonblocking(false).is_ok()
            && stream.set_read_timeout(Some(IO_TIMEOUT)).is_ok()
            && stream.set_write_timeout(Some(IO_TIMEOUT)).is_ok()
        {
            let started = std::time::Instant::now();
            let response = match Request::read(&mut stream) {
                Ok(request) => {
                    let trace_id = cad_observe::resolve_trace_id(
                        request.headers.get("x-trace-id").map(String::as_str),
                    );
                    let route_label = format!("{} {}", request.method, request.path);
                    let _span = cad_observe::tracing::info_span!(
                        parent: None,
                        "local_http",
                        trace_id = %trace_id,
                        component = "cad-runtime.local_server",
                        operation = %route_label
                    )
                    .entered();
                    match self.route(request) {
                        Ok(resp) => resp,
                        Err(err) => {
                            log_http_error(
                                &route_label,
                                started.elapsed().as_millis() as u64,
                                &err,
                            );
                            err.into_response()
                        }
                    }
                }
                Err(err) => {
                    log_http_error(
                        "read_http_request",
                        started.elapsed().as_millis() as u64,
                        &err,
                    );
                    err.into_response()
                }
            };
            let _ = response.write(&mut stream);
        }
        let _ = stream.shutdown(Shutdown::Both);
    }

    fn route(&self, request: Request) -> HttpResult<Response> {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/health") => {
                let stats = self.scheduler.stats();
                let entries = self.cache.read().map_err(|_| HttpError::internal())?.len();
                Ok(Response::json(json!({
                    "status": "ok",
                    "cache_entries": entries,
                    "scheduler": {
                        "interactive_completed": stats.interactive_completed,
                        "background_completed": stats.background_completed,
                    },
                })))
            }
            ("POST", "/api/compile") => {
                let version = request.cms2_version()?;
                let source = std::str::from_utf8(&request.body)
                    .map_err(|_| HttpError::bad_request("KCL source must be UTF-8"))?;
                let graph = cad_kcl_bridge::parse_any_kcl_to_graph(source)
                    .map_err(|error| HttpError::bad_request(error.to_string()))?;
                self.compile(graph, version)
            }
            ("POST", "/api/compile-graph") => {
                let version = request.cms2_version()?;
                self.compile(request.json()?, version)
            }
            ("POST", "/api/assets/upload/init") => self.init_upload(if request.body.is_empty() {
                UploadInit::default()
            } else {
                request.json()?
            }),
            _ => {
                let Some(route) = request.path.strip_prefix("/api/assets/upload/") else {
                    return Err(HttpError::not_found());
                };
                let (id, operation) = route.split_once('/').ok_or_else(HttpError::not_found)?;
                if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                    return Err(HttpError::bad_request("invalid upload ID"));
                }
                match (request.method.as_str(), operation) {
                    ("PUT", "chunk") => self.put_chunk(id, &request),
                    ("POST", "complete") => self.complete_upload(id),
                    _ => Err(HttpError::not_found()),
                }
            }
        }
    }

    fn compile(&self, graph: CanonicalGraph, version: u32) -> HttpResult<Response> {
        let cache = Arc::clone(&self.cache);
        self.scheduler
            .execute_batch(
                Priority::Interactive,
                None,
                vec![move || {
                    let kernel = default_brep_kernel();
                    let started = std::time::Instant::now();
                    let mut evaluator = GraphEvaluator::new(kernel.as_ref());
                    // The public evaluator owns its cache. Swap it back before meshing the report.
                    let report = {
                        let mut shared = cache.write().map_err(|_| HttpError::internal())?;
                        std::mem::swap(&mut *shared, evaluator.merkle_cache_mut());
                        let report = evaluator.evaluate(&graph);
                        std::mem::swap(&mut *shared, evaluator.merkle_cache_mut());
                        report.map_err(|error| HttpError::bad_request(error.to_string()))?
                    };
                    let hit = report.cache_hits > 0;
                    let has_instanced_patterns = !report.output_instanced_patterns.is_empty();
                    let evaluated = report.to_evaluated_scene(&graph, kernel.as_ref());
                    // Part outputs can resolve to different downstream solids or
                    // be grouped as multiple finished solids by the conversion.
                    let use_prototypes = if has_instanced_patterns && !evaluated.instances.is_empty()
                    {
                        true
                    } else if evaluated.is_assembly {
                        evaluated.instances.len() == graph.outputs.len()
                    } else if let [instance] = evaluated.instances.as_slice() {
                        let terminal_ids = select_terminal_solid_ids(&graph, &report.output_solids);
                        matches!(terminal_ids.as_slice(), [id] if id.0 == instance.instance_id)
                    } else {
                        false
                    };
                    let output = graph_report_to_evaluation_output(
                        &graph,
                        report,
                        kernel.as_ref(),
                        started.elapsed().as_secs_f64() * 1000.0,
                    );
                    if !output.status_ok || output.solid.faces.is_empty() {
                        return Err(HttpError::bad_request(
                            "graph did not evaluate to a valid solid",
                        ));
                    }
                    let scene = use_prototypes
                        .then(|| compact_prototype_scene(&evaluated, &output.solid))
                        .flatten()
                        .unwrap_or_else(|| CompactScene::from_solid(&output.solid));
                    Ok(Response {
                        status: "200 OK",
                        content_type: "application/octet-stream",
                        cache_hit: Some(hit),
                        cms2_version: Some(version),
                        body: if version == 2 {
                            scene.to_cms2_v2()
                        } else {
                            scene.to_cms2()
                        },
                    })
                }],
            )
            .pop()
            .expect("one scheduled compile")
            .map_err(|_| HttpError::internal())?
    }

    fn init_upload(&self, init: UploadInit) -> HttpResult<Response> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| HttpError::internal())?;
        let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        fs::create_dir(self.upload_root.join(&id))?;
        self.uploads
            .lock()
            .map_err(|_| HttpError::internal())?
            .insert(
                id.clone(),
                Arc::new(Mutex::new(Upload {
                    total_bytes: init.total_bytes,
                    ..Upload::default()
                })),
            );
        Ok(Response::json(
            json!({ "upload_id": id, "chunk_size_bytes": CHUNK_SIZE }),
        ))
    }

    fn upload(&self, id: &str) -> HttpResult<Arc<Mutex<Upload>>> {
        self.uploads
            .lock()
            .map_err(|_| HttpError::internal())?
            .get(id)
            .cloned()
            .ok_or_else(HttpError::not_found)
    }

    fn put_chunk(&self, id: &str, request: &Request) -> HttpResult<Response> {
        let index = request.chunk_index()?;
        if request.body.len() > CHUNK_SIZE {
            return Err(HttpError(
                "413 Content Too Large",
                "chunk exceeds the advertised size".into(),
            ));
        }
        if request
            .headers
            .get("x-chunk-sha256")
            .is_some_and(|expected| !expected.eq_ignore_ascii_case(&sha256_hex(&request.body)))
        {
            return Err(HttpError::bad_request("chunk SHA-256 does not match"));
        }
        let session = self.upload(id)?;
        let mut upload = session.lock().map_err(|_| HttpError::internal())?;
        if upload.completed.is_some() {
            return Err(HttpError(
                "409 Conflict",
                "upload is already complete".into(),
            ));
        }
        write_file_atomic(
            &chunk_path(&self.upload_root.join(id), index),
            &request.body,
        )?;
        upload.chunks.insert(index);
        Ok(Response::json(json!({ "upload_id": id, "index": index })))
    }

    fn complete_upload(&self, id: &str) -> HttpResult<Response> {
        let session = self.upload(id)?;
        let mut upload = session.lock().map_err(|_| HttpError::internal())?;
        if let Some(completed) = &upload.completed {
            return Ok(Response::json(json!(completed)));
        }
        if upload.chunks.iter().copied().ne(0..upload.chunks.len())
            || upload.chunks.is_empty() && upload.total_bytes != Some(0)
        {
            return Err(HttpError::bad_request("upload is missing chunks"));
        }
        let directory = self.upload_root.join(id);
        let staging = directory.join("asset.partial");
        let path = directory.join("asset.bin");
        let assembled = (|| -> HttpResult<CompletedUpload> {
            let mut output = File::create(&staging)?;
            for &index in &upload.chunks {
                let mut chunk = File::open(chunk_path(&directory, index)).map_err(|error| {
                    if error.kind() == io::ErrorKind::NotFound {
                        HttpError::bad_request("upload is missing chunks")
                    } else {
                        error.into()
                    }
                })?;
                io::copy(&mut chunk, &mut output)?;
            }
            output.sync_all()?;
            drop(output);
            let (total_bytes, sha256) = sha256_file_streaming(&staging)?;
            if upload
                .total_bytes
                .is_some_and(|expected| expected != total_bytes)
            {
                return Err(HttpError::bad_request(
                    "assembled length does not match total_bytes",
                ));
            }
            fs::rename(&staging, &path)?;
            Ok(CompletedUpload {
                upload_id: id.to_owned(),
                total_bytes,
                sha256,
                path,
            })
        })();
        if assembled.is_err() {
            let _ = fs::remove_file(&staging);
        }
        let completed = assembled?;
        let response = Response::json(json!(completed));
        upload.completed = Some(completed);
        for index in std::mem::take(&mut upload.chunks) {
            let _ = fs::remove_file(chunk_path(&directory, index));
        }
        Ok(response)
    }
}

fn chunk_path(directory: &Path, index: usize) -> PathBuf {
    directory.join(format!("chunk-{index}"))
}

#[derive(Default, Deserialize)]
struct UploadInit {
    // The client filename is metadata. Server paths use only generated IDs.
    #[serde(rename = "filename")]
    _filename: Option<String>,
    total_bytes: Option<u64>,
}

#[derive(Default)]
struct Upload {
    total_bytes: Option<u64>,
    chunks: BTreeSet<usize>,
    completed: Option<CompletedUpload>,
}

#[derive(Serialize)]
struct CompletedUpload {
    upload_id: String,
    total_bytes: u64,
    sha256: String,
    path: PathBuf,
}

fn compact_prototype_scene(scene: &EvaluatedScene, solid: &SolidShape) -> Option<CompactScene> {
    if scene.prototypes.is_empty()
        || scene.instances.is_empty()
        || (scene.is_assembly
            && !solid.components.is_empty()
            && solid.components.len() != scene.instances.len())
        || (!scene.is_assembly && !solid.components.is_empty())
        || scene.prototypes.values().any(|prototype| {
            prototype.solid.faces.is_empty() || !prototype.solid.components.is_empty()
        })
    {
        return None;
    }
    let mut indices = HashMap::with_capacity(scene.prototypes.len());
    let mut prototypes = Vec::with_capacity(scene.prototypes.len());
    for (hash, prototype) in &scene.prototypes {
        indices.insert(*hash, u32::try_from(prototypes.len()).ok()?);
        let name = if scene.is_assembly {
            prototype.part_name.as_str()
        } else {
            solid.part_name.as_str()
        };
        prototypes.push((hash.0, name, prototype.solid.as_ref()));
    }
    let instances = scene
        .instances
        .iter()
        .enumerate()
        .map(|(index, instance)| {
            Some(SceneInstance {
                prototype_index: *indices.get(&instance.prototype_hash)?,
                // Keep the existing HTTP component IDs for consumers of the assembled scene.
                component_id: solid
                    .components
                    .get(index)
                    .map(|component| component.component_id.clone())
                    .or_else(|| instance.component_id.clone()),
                origin_mm: instance.origin_mm,
                rotation_deg: instance.rotation_deg,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CompactScene::from_prototypes(
        &solid.part_name,
        scene.is_assembly,
        &prototypes,
        instances,
    ))
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &mut TcpStream) -> HttpResult<Self> {
        let addr = stream.local_addr()?;
        let mut reader = BufReader::new(stream);
        let mut headers_input = reader.by_ref().take(MAX_HEADERS);
        let mut line = String::new();
        read_header_line(&mut headers_input, &mut line)?;
        let mut parts = line.split(' ');
        let (Some(method), Some(target), Some("HTTP/1.1"), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(HttpError::bad_request("expected an HTTP/1.1 request line"));
        };
        if method.is_empty() || !target.starts_with('/') || target.contains('#') {
            return Err(HttpError::bad_request("invalid HTTP request target"));
        }
        let method = method.to_owned();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let (path, query) = (path.to_owned(), query.to_owned());
        let mut headers = HashMap::new();
        loop {
            read_header_line(&mut headers_input, &mut line)?;
            if line.is_empty() {
                break;
            }
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| HttpError::bad_request("invalid HTTP header"))?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            {
                return Err(HttpError::bad_request("invalid HTTP header name"));
            }
            if headers
                .insert(name.to_ascii_lowercase(), value.trim().to_owned())
                .is_some()
            {
                return Err(HttpError::bad_request("duplicate HTTP header"));
            }
        }
        validate_local_origin(&headers, addr)?;
        if headers.contains_key("transfer-encoding")
            || method == "PUT" && !headers.contains_key("content-length")
        {
            return Err(HttpError::bad_request(
                "request bodies require Content-Length",
            ));
        }
        let length = headers.get("content-length").map_or(Ok(0), |value| {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(HttpError::bad_request("invalid Content-Length"));
            }
            value
                .parse::<usize>()
                .map_err(|_| HttpError::bad_request("invalid Content-Length"))
        })?;
        if length > MAX_BODY {
            return Err(HttpError(
                "413 Content Too Large",
                "request body is too large".into(),
            ));
        }
        let mut body = vec![0; length];
        reader
            .read_exact(&mut body)
            .map_err(|_| HttpError::bad_request("incomplete HTTP body"))?;
        Ok(Self {
            method,
            path,
            query,
            headers,
            body,
        })
    }

    fn json<T: serde::de::DeserializeOwned>(&self) -> HttpResult<T> {
        serde_json::from_slice(&self.body)
            .map_err(|error| HttpError::bad_request(error.to_string()))
    }

    fn cms2_version(&self) -> HttpResult<u32> {
        match self.headers.get("x-cms2-version").map(String::as_str) {
            None | Some("1") => Ok(1),
            Some("2") => Ok(2),
            _ => Err(HttpError::bad_request("X-Cms2-Version must be 1 or 2")),
        }
    }

    fn chunk_index(&self) -> HttpResult<usize> {
        let mut indices = self.query.split('&').filter_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == "index").then_some(value)
        });
        let invalid = || HttpError::bad_request("expected one nonnegative chunk index");
        let index = indices.next().ok_or_else(invalid)?;
        if indices.next().is_some()
            || index.is_empty()
            || !index.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(invalid());
        }
        index.parse().map_err(|_| invalid())
    }
}

fn validate_local_origin(headers: &HashMap<String, String>, addr: SocketAddr) -> HttpResult<()> {
    let endpoint = addr.to_string();
    let localhost = format!("localhost:{}", addr.port());
    let ip = match addr.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    };
    let host = headers.get("host").map(String::as_str).unwrap_or(&endpoint);
    if ![
        endpoint.as_str(),
        localhost.as_str(),
        ip.as_str(),
        "localhost",
    ]
    .into_iter()
    .any(|allowed| host.eq_ignore_ascii_case(allowed))
        || headers
            .get("origin")
            .is_some_and(|origin| !origin.eq_ignore_ascii_case(&format!("http://{host}")))
    {
        return Err(HttpError(
            "403 Forbidden",
            "request must target the local server origin".into(),
        ));
    }
    Ok(())
}

fn read_header_line(reader: &mut impl BufRead, line: &mut String) -> HttpResult<()> {
    line.clear();
    reader
        .read_line(line)
        .map_err(|_| HttpError::bad_request("unreadable HTTP headers"))?;
    if !line.ends_with("\r\n") {
        return Err(HttpError::bad_request(
            "incomplete or oversized HTTP headers",
        ));
    }
    line.truncate(line.len() - 2);
    Ok(())
}

type HttpResult<T> = Result<T, HttpError>;

struct HttpError(&'static str, String);

fn log_http_error(operation: &str, duration_ms: u64, err: &HttpError) {
    let safe_msg = cad_observe::sanitize_message(&err.1);
    if err.0.starts_with("5") {
        cad_observe::tracing::error!(
            component = "cad-runtime.local_server",
            operation,
            code = cad_observe::codes::R016_IO_ERROR,
            diagnostic_code = err.0,
            error_type = "HttpError",
            duration_ms,
            "{safe_msg}"
        );
    } else {
        cad_observe::tracing::warn!(
            component = "cad-runtime.local_server",
            operation,
            diagnostic_code = err.0,
            error_type = "HttpError",
            duration_ms,
            "{safe_msg}"
        );
    }
}

impl HttpError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self("400 Bad Request", message.into())
    }

    fn not_found() -> Self {
        Self("404 Not Found", "route or upload not found".into())
    }

    fn internal() -> Self {
        Self(
            "500 Internal Server Error",
            "local server operation failed".into(),
        )
    }

    fn into_response(self) -> Response {
        Response {
            status: self.0,
            ..Response::json(json!({ "error": self.1 }))
        }
    }
}

impl From<io::Error> for HttpError {
    fn from(_: io::Error) -> Self {
        Self::internal()
    }
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    cache_hit: Option<bool>,
    cms2_version: Option<u32>,
    body: Vec<u8>,
}

impl Response {
    fn json(value: serde_json::Value) -> Self {
        Self {
            status: "200 OK",
            content_type: "application/json",
            cache_hit: None,
            cms2_version: None,
            body: value.to_string().into_bytes(),
        }
    }

    fn write(self, stream: &mut TcpStream) -> io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            self.content_type,
            self.body.len()
        )?;
        if let Some(hit) = self.cache_hit {
            write!(stream, "X-Cache-Hit: {hit}\r\n")?;
        }
        if let Some(version) = self.cms2_version {
            write!(stream, "X-Cms2-Version: {version}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(&self.body)
    }
}
