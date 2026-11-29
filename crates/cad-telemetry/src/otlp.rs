//! Thin OTLP/HTTP JSON exporter (`ExportMetricsServiceRequest`).
//!
//! Uses `reqwest` (`rustls-no-provider`, `json`), `rustls` (`ring`, `std`, `tls12`),
//! and `tokio` (`rt`, `time`). Redirects are disabled so intranet endpoints cannot
//! bounce to public hosts.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use cad_observe::sanitize_message;
use serde_json::{Value, json};

use crate::error::TelemetryError;
use crate::policy::EffectivePrivacyState;
use crate::schema::{ModelScaleBucket, SessionRollup, TelemetryRollupEnvelope};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Resolve and validate an OTLP/HTTP metrics endpoint URL.
///
/// Rejects non-HTTP(S), missing host, and embedded userinfo credentials. Appends
/// `/v1/metrics` only when the configured path is empty or `"/"`.
pub fn resolve_otlp_metrics_url(endpoint: &str) -> Result<url::Url, TelemetryError> {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return Err(TelemetryError::InvalidEndpoint(
            "endpoint must not be empty".to_owned(),
        ));
    }
    let mut parsed = url::Url::parse(trimmed)
        .map_err(|err| TelemetryError::InvalidEndpoint(format!("invalid URL: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(TelemetryError::InvalidEndpoint(format!(
            "unsupported scheme `{}` (expected http or https)",
            parsed.scheme()
        )));
    }
    if !parsed.has_host() || parsed.host_str().is_none_or(str::is_empty) {
        return Err(TelemetryError::InvalidEndpoint(
            "endpoint URL must include a host".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(TelemetryError::InvalidEndpoint(
            "endpoint URL must not contain embedded userinfo credentials".to_owned(),
        ));
    }
    if parsed.path().is_empty() || parsed.path() == "/" {
        parsed.set_path("/v1/metrics");
    }
    Ok(parsed)
}

fn str_attr(key: &str, value: &str) -> Value {
    json!({
        "key": key,
        "value": { "stringValue": value }
    })
}

fn int_attr(key: &str, value: i64) -> Value {
    json!({
        "key": key,
        "value": { "intValue": value.to_string() }
    })
}

fn bool_attr(key: &str, value: bool) -> Value {
    json!({
        "key": key,
        "value": { "boolValue": value }
    })
}

fn counter_map_datapoints(attr_key: &str, map: &BTreeMap<String, u64>) -> Vec<Value> {
    map.iter()
        .map(|(k, v)| {
            json!({
                "attributes": [str_attr(attr_key, k)],
                "asInt": v.to_string(),
            })
        })
        .collect()
}

fn sum_metric(name: &str, data_points: Vec<Value>) -> Value {
    json!({
        "name": name,
        "sum": {
            "aggregationTemporality": 1,
            "isMonotonic": true,
            "dataPoints": data_points,
        }
    })
}

fn scalar_datapoint(label: &str, value: u64) -> Value {
    json!({
        "attributes": [str_attr("kind", label)],
        "asInt": value.to_string(),
    })
}

/// Convert a validated [`TelemetryRollupEnvelope`] into an OTLP/HTTP JSON `ExportMetricsServiceRequest`.
///
/// Preserves strict privacy exclusions: zero timestamps, zero paths, zero prompts, zero raw args.
#[must_use]
pub fn build_otlp_metrics_payload(envelope: &TelemetryRollupEnvelope) -> Value {
    let service_name = envelope
        .otlp_scope
        .as_ref()
        .map(|s| s.service_name.as_str())
        .unwrap_or("ai-native-cad");
    let scope_name = envelope
        .otlp_scope
        .as_ref()
        .and_then(|s| s.instrumentation_scope.as_deref())
        .unwrap_or("cad-telemetry");

    let mut resource_attributes = vec![
        str_attr("service.name", service_name),
        str_attr("service.version", &envelope.app_version),
        str_attr("aicad.install_id", &envelope.install_id),
        str_attr("aicad.run_mode", envelope.run_mode.as_str()),
        int_attr("aicad.schema_version", i64::from(envelope.schema_version)),
        str_attr("os.type", envelope.environment.os.as_str()),
        str_attr("host.arch", envelope.environment.arch.as_str()),
        str_attr(
            "aicad.cpu_cores_bucket",
            envelope.environment.cpu_cores_bucket.as_str(),
        ),
        str_attr(
            "aicad.gpu_backend",
            envelope.environment.gpu_backend.as_str(),
        ),
        bool_attr("aicad.occt_available", envelope.environment.occt_available),
    ];
    if envelope.environment.model_scale_bucket != ModelScaleBucket::Empty {
        resource_attributes.push(str_attr(
            "aicad.model_scale_bucket",
            envelope.environment.model_scale_bucket.as_str(),
        ));
    }
    if envelope.session_rollup != SessionRollup::default() {
        resource_attributes.push(str_attr(
            "aicad.session_duration_bucket",
            envelope.session_rollup.session_duration_bucket.as_str(),
        ));
    }

    let mut metrics = Vec::new();
    let r = &envelope.session_rollup;
    metrics.push(sum_metric(
        "aicad.session.active_rhythm",
        vec![
            scalar_datapoint("active_buckets", r.active_rhythm.active_buckets),
            scalar_datapoint("idle_buckets", r.active_rhythm.idle_buckets),
            scalar_datapoint("edit_burst_count", r.active_rhythm.edit_burst_count),
        ],
    ));
    metrics.push(sum_metric(
        "aicad.commands.by_id",
        counter_map_datapoints("command_id", &r.commands.counts_by_id),
    ));
    metrics.push(sum_metric(
        "aicad.commands.by_source",
        counter_map_datapoints("source", &r.commands.source_counts),
    ));
    metrics.push(sum_metric(
        "aicad.commands.outcomes",
        vec![
            scalar_datapoint("disabled_hits", r.commands.disabled_hits),
            scalar_datapoint("undo_within_30s", r.commands.undo_within_30s_count),
        ],
    ));
    metrics.push(sum_metric(
        "aicad.ai.actions",
        vec![
            scalar_datapoint("generate", r.ai_mcp_habits.generate_count),
            scalar_datapoint("edit", r.ai_mcp_habits.edit_count),
            scalar_datapoint("point_select", r.ai_mcp_habits.point_select_count),
            scalar_datapoint("preview_accept", r.ai_mcp_habits.preview_accept_count),
            scalar_datapoint("preview_discard", r.ai_mcp_habits.preview_discard_count),
        ],
    ));
    metrics.push(sum_metric(
        "aicad.ai.repair_rounds",
        counter_map_datapoints("rounds", &r.ai_mcp_habits.repair_rounds_histogram),
    ));
    metrics.push(sum_metric(
        "aicad.verify.tri_verdict",
        counter_map_datapoints("verdict", &r.ai_mcp_habits.tri_verdict_counts),
    ));
    metrics.push(sum_metric(
        "aicad.mcp.tools",
        counter_map_datapoints("tool", &r.ai_mcp_habits.mcp_tool_counts),
    ));
    metrics.push(sum_metric(
        "aicad.interop.imports",
        counter_map_datapoints("format", &r.interop.import_counts_by_format),
    ));
    metrics.push(sum_metric(
        "aicad.interop.exports",
        counter_map_datapoints("format", &r.interop.export_counts_by_format),
    ));
    metrics.push(sum_metric(
        "aicad.interop.duration_buckets",
        counter_map_datapoints("bucket", &r.interop.duration_buckets),
    ));
    metrics.push(sum_metric(
        "aicad.interop.cancellations",
        counter_map_datapoints("format", &r.interop.cancel_counts),
    ));
    metrics.push(sum_metric(
        "aicad.diagnostics.counts",
        vec![
            scalar_datapoint("error_events", envelope.counts.error_events),
            scalar_datapoint("warn_events", envelope.counts.warn_events),
            scalar_datapoint("crash_summaries", envelope.counts.crash_summaries),
            scalar_datapoint("dropped_log_events", envelope.counts.dropped_log_events),
            scalar_datapoint("gpu_fallback_count", envelope.environment.gpu_fallback_count),
        ],
    ));

    json!({
        "resourceMetrics": [
            {
                "resource": {
                    "attributes": resource_attributes
                },
                "scopeMetrics": [
                    {
                        "scope": {
                            "name": scope_name,
                            "version": envelope.app_version
                        },
                        "metrics": metrics
                    }
                ]
            }
        ]
    })
}

const USAGE_SCALAR_METRIC_NAMES: [&str; 3] = [
    "aicad.session.active_rhythm",
    "aicad.commands.outcomes",
    "aicad.ai.actions",
];

const USAGE_MAP_METRIC_NAMES: [&str; 9] = [
    "aicad.commands.by_id",
    "aicad.commands.by_source",
    "aicad.ai.repair_rounds",
    "aicad.verify.tri_verdict",
    "aicad.mcp.tools",
    "aicad.interop.imports",
    "aicad.interop.exports",
    "aicad.interop.duration_buckets",
    "aicad.interop.cancellations",
];

const DIAGNOSTIC_METRIC_NAME: &str = "aicad.diagnostics.counts";

fn datapoint_as_u64(dp: &Value) -> u64 {
    dp.get("asInt")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| v.as_u64())
        })
        .unwrap_or(0)
}

/// Filter and re-tag a serialized OTLP JSON payload against the *current* [`EffectivePrivacyState`]
/// and `current_install_id`.
///
/// Returns `true` if at least one permitted non-zero metric remains; `false` if the entry
/// must be dropped (revoked consent, airgapped/disabled, or malformed/empty payload).
pub(crate) fn filter_otlp_payload_for_consent(
    payload: &mut Value,
    effective: &EffectivePrivacyState,
    current_install_id: &str,
) -> bool {
    if !effective.network_allowed || (!effective.usage_enabled && !effective.crash_report_enabled)
    {
        return false;
    }

    let Some(resource_metrics) = payload
        .get_mut("resourceMetrics")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    if resource_metrics.is_empty() {
        return false;
    }

    let mut has_permitted_nonzero = false;
    for rm in resource_metrics.iter_mut() {
        if let Some(attrs) = rm
            .get_mut("resource")
            .and_then(|r| r.get_mut("attributes"))
            .and_then(Value::as_array_mut)
        {
            if !effective.usage_enabled {
                attrs.retain(|attr| {
                    let key = attr.get("key").and_then(Value::as_str).unwrap_or("");
                    key != "aicad.model_scale_bucket" && key != "aicad.session_duration_bucket"
                });
            }
            for attr in attrs.iter_mut() {
                let Some(obj) = attr.as_object_mut() else {
                    continue;
                };
                match obj.get("key").and_then(Value::as_str) {
                    Some("aicad.install_id") => {
                        obj.insert(
                            "value".to_owned(),
                            json!({ "stringValue": current_install_id }),
                        );
                    }
                    Some("aicad.run_mode") => {
                        obj.insert(
                            "value".to_owned(),
                            json!({ "stringValue": effective.mode.as_str() }),
                        );
                    }
                    _ => {}
                }
            }
        }

        let Some(scope_metrics) = rm.get_mut("scopeMetrics").and_then(Value::as_array_mut) else {
            continue;
        };
        for sm in scope_metrics.iter_mut() {
            let Some(metrics) = sm.get_mut("metrics").and_then(Value::as_array_mut) else {
                continue;
            };
            for metric in metrics.iter_mut() {
                let name = metric
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let Some(data_points) = metric
                    .get_mut("sum")
                    .and_then(|s| s.get_mut("dataPoints"))
                    .and_then(Value::as_array_mut)
                else {
                    continue;
                };

                if USAGE_SCALAR_METRIC_NAMES.contains(&name.as_str()) {
                    if !effective.usage_enabled {
                        for dp in data_points.iter_mut() {
                            let Some(obj) = dp.as_object_mut() else {
                                return false;
                            };
                            obj.insert("asInt".to_owned(), Value::String("0".to_owned()));
                        }
                    } else if data_points.iter().any(|dp| datapoint_as_u64(dp) > 0) {
                        has_permitted_nonzero = true;
                    }
                } else if USAGE_MAP_METRIC_NAMES.contains(&name.as_str()) {
                    if !effective.usage_enabled {
                        data_points.clear();
                    } else if data_points.iter().any(|dp| datapoint_as_u64(dp) > 0) {
                        has_permitted_nonzero = true;
                    }
                } else if name == DIAGNOSTIC_METRIC_NAME {
                    if !effective.crash_report_enabled {
                        for dp in data_points.iter_mut() {
                            let Some(obj) = dp.as_object_mut() else {
                                return false;
                            };
                            obj.insert("asInt".to_owned(), Value::String("0".to_owned()));
                        }
                    } else if data_points.iter().any(|dp| datapoint_as_u64(dp) > 0) {
                        has_permitted_nonzero = true;
                    }
                }
            }
        }
    }

    has_permitted_nonzero
}

fn ensure_rustls_ring_provider() {
    static PROVIDER_INIT: OnceLock<()> = OnceLock::new();
    PROVIDER_INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Thin OTLP/HTTP JSON sender safe to invoke from both sync (`cad-cli`) and async (`tauri`) callers.
#[derive(Debug, Clone)]
pub struct OtlpHttpSender {
    client: reqwest::Client,
}

impl OtlpHttpSender {
    /// Construct a `reqwest::Client` using `rustls` (`ring`) with redirects disabled.
    pub fn new() -> Result<Self, TelemetryError> {
        ensure_rustls_ring_provider();
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| TelemetryError::Network(sanitize_message(&err.to_string())))?;
        Ok(Self { client })
    }

    /// Send an OTLP JSON payload asynchronously.
    pub async fn send_json_async(
        &self,
        url: &url::Url,
        payload: &Value,
    ) -> Result<(), TelemetryError> {
        let resp = self
            .client
            .post(url.clone())
            .header("content-type", "application/json")
            .json(payload)
            .send()
            .await
            .map_err(|err| TelemetryError::Network(sanitize_message(&err.to_string())))?;

        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        let preview = sanitize_message(&body.chars().take(160).collect::<String>());
        Err(TelemetryError::HttpStatus {
            status: status.as_u16(),
            body_preview: preview,
        })
    }

    /// Send an OTLP JSON payload synchronously on an isolated single-thread Tokio runtime.
    pub fn send_json_blocking(
        &self,
        url: &url::Url,
        payload: &Value,
    ) -> Result<(), TelemetryError> {
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|err| TelemetryError::Network(sanitize_message(&err.to_string())))?;
                rt.block_on(self.send_json_async(url, payload))
            });
            handle
                .join()
                .map_err(|_| TelemetryError::Network("OTLP sender thread panicked".to_owned()))?
        })
    }
}
