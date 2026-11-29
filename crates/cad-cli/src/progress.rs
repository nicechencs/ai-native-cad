use cad_kernel_occt::OcctProgressEvent;
use clap::ValueEnum;
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProgressMode {
    Auto,
    Bar,
    Plain,
    Json,
    Off,
}

pub(crate) fn resolve_progress_mode(cli: Option<ProgressMode>) -> ProgressMode {
    if let Some(mode) = cli {
        return mode;
    }
    match std::env::var("CAD_CLI_PROGRESS")
        .ok()
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("bar") => ProgressMode::Bar,
        Some("plain") => ProgressMode::Plain,
        Some("json") => ProgressMode::Json,
        Some("off" | "0" | "false" | "none") => ProgressMode::Off,
        _ => ProgressMode::Auto,
    }
}

pub(crate) fn stage_label(stage: &str) -> &'static str {
    match stage {
        "parse_step" => "解析 STEP",
        "transfer_step" => "转换 STEP 几何",
        "parse_iges" => "解析 IGES",
        "transfer_iges" => "转换 IGES 几何",
        "load_brep" => "读取 BREP",
        "extract_components" => "提取装配组件",
        "inspect_solids" => "识别实体与面",
        "repair_solids" => "修复 B-Rep 实体",
        "repair_cross_component" => "跨组件共享面修复",
        "filter_watertight" => "过滤闭环水密体",
        "export_step_transfer" => "构建导出 STEP",
        "export_step_write" => "写入 STEP 文件",
        "verify_roundtrip" => "STEP 导回复检",
        "split_export" => "拆分导出单体 STEP",
        "verify_split" => "逐体复检 STEP",
        "save_aicad" => "保存 .aicad 容器",
        "export_3mf_mesh" => "网格化与流形焊接",
        "export_3mf_write" => "写入 3MF 归档",
        _ => "处理中",
    }
}

pub(crate) fn format_bytes(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn format_duration(secs: f64) -> String {
    let clamped = secs.max(0.0);
    if clamped < 60.0 {
        format!("{clamped:.1}s")
    } else if clamped < 3600.0 {
        let total = clamped.round() as u64;
        format!("{}m{:02}s", total / 60, total % 60)
    } else {
        let total = clamped.round() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        format!("{h}h{m:02}m")
    }
}

pub(crate) fn format_progress_metric(stage: &str, current: i64, total: i64) -> Option<String> {
    if total <= 0 {
        return None;
    }
    let clamped = current.clamp(0, total);
    if matches!(stage, "parse_step" | "parse_iges" | "load_brep") {
        Some(format!("{}/{}", format_bytes(clamped), format_bytes(total)))
    } else {
        Some(format!("{clamped}/{total}"))
    }
}

pub(crate) fn estimate_eta_secs(fraction: f64, elapsed_secs: f64) -> Option<f64> {
    if fraction.is_finite() && (0.02..0.999).contains(&fraction) && elapsed_secs >= 2.0 {
        Some((elapsed_secs * (1.0 - fraction) / fraction).max(0.0))
    } else {
        None
    }
}

pub(crate) fn format_bar_line(
    ev: OcctProgressEvent<'_>,
    elapsed: Duration,
    stage_elapsed: Duration,
    spinner_idx: usize,
) -> String {
    let label = stage_label(ev.stage);
    let mut extras = Vec::new();
    if !ev.detail.is_empty() {
        extras.push(ev.detail.to_owned());
    }
    if let Some(metric) = format_progress_metric(ev.stage, ev.current, ev.total) {
        extras.push(metric);
    }
    let detail_part = if extras.is_empty() {
        String::new()
    } else {
        format!(" ({})", extras.join(" | "))
    };
    let elapsed_s = format_duration(elapsed.as_secs_f64());
    if ev.fraction.is_finite() && ev.fraction >= 0.0 {
        let frac = ev.fraction.clamp(0.0, 1.0);
        let filled = (frac * 20.0).round() as usize;
        let bar_filled: String = std::iter::repeat_n('█', filled.min(20)).collect();
        let bar_empty: String = std::iter::repeat_n('░', 20usize.saturating_sub(filled)).collect();
        let eta_part = estimate_eta_secs(frac, stage_elapsed.as_secs_f64())
            .map(|eta| format!(" 剩余 ~{}", format_duration(eta)))
            .unwrap_or_default();
        format!(
            "[{bar_filled}{bar_empty}] {:>5.1}% {label}{detail_part} {elapsed_s}{eta_part}",
            frac * 100.0
        )
    } else {
        const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let spin = FRAMES[spinner_idx % FRAMES.len()];
        format!("{spin} {label}{detail_part} {elapsed_s}")
    }
}

pub(crate) fn format_plain_line(ev: OcctProgressEvent<'_>, elapsed: Duration) -> String {
    let label = stage_label(ev.stage);
    let pct = if ev.fraction.is_finite() && ev.fraction >= 0.0 {
        format!("{:.1}%", ev.fraction.clamp(0.0, 1.0) * 100.0)
    } else {
        "...".to_owned()
    };
    let mut parts = vec![format!("[progress] {} ({label}) {pct}", ev.stage)];
    if let Some(metric) = format_progress_metric(ev.stage, ev.current, ev.total) {
        parts.push(metric);
    }
    if !ev.detail.is_empty() {
        parts.push(ev.detail.to_owned());
    }
    parts.push(format!("elapsed={}", format_duration(elapsed.as_secs_f64())));
    parts.join(" | ")
}

pub(crate) fn format_json_line(ev: OcctProgressEvent<'_>, elapsed: Duration) -> String {
    let percent = if ev.fraction.is_finite() && ev.fraction >= 0.0 {
        Some((ev.fraction.clamp(0.0, 1.0) * 1000.0).round() / 10.0)
    } else {
        None
    };
    serde_json::json!({
        "event": "progress",
        "stage": ev.stage,
        "label": stage_label(ev.stage),
        "percent": percent,
        "current": (ev.total > 0).then_some(ev.current),
        "total": (ev.total > 0).then_some(ev.total),
        "detail": (!ev.detail.is_empty()).then_some(ev.detail),
        "elapsed_ms": elapsed.as_millis() as u64,
    })
    .to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderKind {
    BarTty,
    Plain,
    Json,
    Off,
}

impl RenderKind {
    fn from_mode(mode: ProgressMode, is_tty: bool) -> (Self, Duration, Duration) {
        match mode {
            ProgressMode::Off => (Self::Off, Duration::MAX, Duration::MAX),
            ProgressMode::Bar => (
                Self::BarTty,
                Duration::ZERO,
                Duration::from_millis(100),
            ),
            ProgressMode::Plain => (
                Self::Plain,
                Duration::ZERO,
                Duration::from_millis(500),
            ),
            ProgressMode::Json => (
                Self::Json,
                Duration::ZERO,
                Duration::from_millis(250),
            ),
            ProgressMode::Auto => {
                if is_tty {
                    (
                        Self::BarTty,
                        Duration::from_millis(250),
                        Duration::from_millis(100),
                    )
                } else {
                    (
                        Self::Plain,
                        Duration::from_millis(1500),
                        Duration::from_millis(2000),
                    )
                }
            }
        }
    }
}

pub(crate) struct ProgressReporter<W: Write> {
    kind: RenderKind,
    grace: Duration,
    min_interval: Duration,
    started_at: Instant,
    stage_started_at: Instant,
    last_emit_at: Instant,
    last_stage: String,
    last_bar_len: usize,
    spinner_idx: usize,
    emitted_any: bool,
    writer: W,
}

impl<W: Write> ProgressReporter<W> {
    pub(crate) fn with_writer(mode: ProgressMode, is_tty: bool, writer: W) -> Self {
        let (kind, grace, min_interval) = RenderKind::from_mode(mode, is_tty);
        let now = Instant::now();
        Self {
            kind,
            grace,
            min_interval,
            started_at: now,
            stage_started_at: now,
            last_emit_at: now.checked_sub(min_interval).unwrap_or(now),
            last_stage: String::new(),
            last_bar_len: 0,
            spinner_idx: 0,
            emitted_any: false,
            writer,
        }
    }

    pub(crate) fn on_event(&mut self, ev: OcctProgressEvent<'_>) {
        self.on_event_at(ev, Instant::now());
    }

    pub(crate) fn on_event_at(&mut self, ev: OcctProgressEvent<'_>, now: Instant) {
        if self.kind == RenderKind::Off {
            return;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        let stage_changed = ev.stage != self.last_stage;
        if stage_changed {
            self.last_stage = ev.stage.to_owned();
            self.stage_started_at = now;
        }
        if elapsed < self.grace {
            return;
        }
        let completed = ev.fraction.is_finite() && ev.fraction >= 0.999;
        let interval_ok = now.saturating_duration_since(self.last_emit_at) >= self.min_interval;
        if self.emitted_any && !stage_changed && !completed && !interval_ok {
            return;
        }
        self.last_emit_at = now;
        self.emitted_any = true;
        self.spinner_idx = self.spinner_idx.wrapping_add(1);
        let stage_elapsed = now.saturating_duration_since(self.stage_started_at);

        match self.kind {
            RenderKind::BarTty => {
                let line = format_bar_line(ev, elapsed, stage_elapsed, self.spinner_idx);
                let char_len = line.chars().count();
                let pad = self.last_bar_len.saturating_sub(char_len);
                self.last_bar_len = char_len;
                let _ = write!(self.writer, "\r{line}{}", " ".repeat(pad));
                let _ = self.writer.flush();
            }
            RenderKind::Plain => {
                let line = format_plain_line(ev, elapsed);
                let _ = writeln!(self.writer, "{line}");
                let _ = self.writer.flush();
            }
            RenderKind::Json => {
                let line = format_json_line(ev, elapsed);
                let _ = writeln!(self.writer, "{line}");
                let _ = self.writer.flush();
            }
            RenderKind::Off => {}
        }
    }

    pub(crate) fn finish(&mut self) {
        if self.kind == RenderKind::BarTty && self.emitted_any && self.last_bar_len > 0 {
            let _ = writeln!(self.writer);
            let _ = self.writer.flush();
            self.last_bar_len = 0;
        }
    }
}

pub(crate) fn run_with_progress<R, F: FnOnce() -> R>(mode: ProgressMode, f: F) -> R {
    if mode == ProgressMode::Off {
        return f();
    }
    let is_tty = std::io::stderr().is_terminal();
    let mut reporter = ProgressReporter::with_writer(mode, is_tty, std::io::stderr());
    let out = cad_kernel_occt::with_occt_progress(
        |ev| reporter.on_event(ev),
        f,
    );
    reporter.finish();
    out
}
