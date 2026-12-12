#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_LOG: usize = 4000;

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[repr(C)]
struct FileTime {
    low: u32,
    high: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(lp_system_time: *mut SystemTime);
    fn FileTimeToLocalFileTime(lp_file_time: *const FileTime, lp_local: *mut FileTime) -> i32;
    fn FileTimeToSystemTime(lp_file_time: *const FileTime, lp_system_time: *mut SystemTime) -> i32;
}

fn fmt_mtime(secs: u64) -> String {
    let ft = ((secs as u128 + 11_644_473_600u128) * 10_000_000u128) as u64;
    let src = FileTime {
        low: (ft & 0xFFFF_FFFF) as u32,
        high: (ft >> 32) as u32,
    };
    unsafe {
        let mut local = FileTime { low: 0, high: 0 };
        if FileTimeToLocalFileTime(&src, &mut local) == 0 {
            return format!("{}s", secs);
        }
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            ms: 0,
        };
        if FileTimeToSystemTime(&local, &mut st) == 0 {
            return format!("{}s", secs);
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        )
    }
}

fn file_sig(p: &Path) -> Option<(u64, u64)> {
    let md = std::fs::metadata(p).ok()?;
    let secs = md
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some((md.len(), secs))
}

fn sig_text(sig: Option<(u64, u64)>) -> String {
    match sig {
        Some((len, secs)) => format!("{} 字节 {}", len, fmt_mtime(secs)),
        None => "不存在".to_string(),
    }
}

fn local_time() -> SystemTime {
    unsafe {
        let mut t = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            ms: 0,
        };
        GetLocalTime(&mut t);
        t
    }
}

fn now_hms() -> String {
    let t = local_time();
    format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
}

fn now_stamp() -> String {
    let t = local_time();
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}
#[derive(Clone)]
struct ModelProfile {
    name: String,
    auto: bool,
    ctx: u32,
    batch: u32,
    ubatch: u32,
    ngl: u16,
    threads: u16,
    kv: String,
    split: String,
    groups: String,
    spec_type: String,
    spec_n_max: u16,
    use_mmproj: bool,
    reasoning: bool,
    note: String,
}

impl ModelProfile {
    fn new(name: &str) -> Self {
        ModelProfile {
            name: name.to_string(),
            auto: true,
            ctx: 32768,
            batch: 2048,
            ubatch: 2048,
            ngl: 999,
            threads: 20,
            kv: "q8_0".to_string(),
            split: "layer".to_string(),
            groups: String::new(),
            spec_type: String::new(),
            spec_n_max: 3,
            use_mmproj: false,
            reasoning: false,
            note: String::new(),
        }
    }

}

#[derive(Clone)]
struct Config {
    llama_dir: String,
    backend: String,
    model_dir: String,
    host: String,
    port: u16,
    port_mode: String,
    count: u16,
    vram_gb: u32,
    threads: u16,
    v100_count: u16,
    v100_vram_gb: u32,
    v100_threads: u16,
    metrics: bool,
    interval_secs: u64,
    log_dir: String,
    out_dir: String,
    win_x: Option<f32>,
    win_y: Option<f32>,
    win_w: Option<f32>,
    win_h: Option<f32>,
    profiles: Vec<ModelProfile>,
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_config() -> Config {
    Config {
        llama_dir: "C:\\AI\\llama-cuda".to_string(),
        backend: "auto".to_string(),
        model_dir: "C:\\AI\\model".to_string(),
        host: "127.0.0.1".to_string(),
        port: 18080,
        port_mode: "auto".to_string(),
        count: 1,
        vram_gb: 16,
        threads: 20,
        v100_count: 1,
        v100_vram_gb: 16,
        v100_threads: 20,
        metrics: true,
        interval_secs: 5,
        log_dir: "C:\\AI\\bin\\log".to_string(),
        out_dir: "C:\\AI\\bin".to_string(),
        win_x: None,
        win_y: None,
        win_w: None,
        win_h: None,
        profiles: Vec::new(),
    }
}

fn parse_bool(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "on" | "true" | "1" | "yes" | "enable" | "enabled"
    )
}

fn parse_coord(v: &str) -> Option<f32> {
    let f: f32 = v.trim().parse().ok()?;
    if f.is_finite() && (-10_000.0..=20_000.0).contains(&f) {
        Some(f)
    } else {
        None
    }
}

fn parse_size(v: &str) -> Option<f32> {
    let f: f32 = v.trim().parse().ok()?;
    if f.is_finite() && (320.0..=20_000.0).contains(&f) {
        Some(f)
    } else {
        None
    }
}

fn num_text(v: Option<f32>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{:.0}", x),
        _ => String::new(),
    }
}

fn load_config(base: &Path) -> Config {
    let mut cfg = default_config();
    let ini = base.join("config.ini");
    if let Ok(text) = std::fs::read_to_string(&ini) {
        let text = text.trim_start_matches('\u{feff}');
        let mut section = String::new();
        let mut cur: Option<ModelProfile> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                if let Some(p) = cur.take() {
                    if !p.name.is_empty() {
                        cfg.profiles.push(p);
                    }
                }
                let inner = line[1..line.len() - 1].trim();
                if let Some(n) = inner.strip_prefix("model:") {
                    let mut p = ModelProfile::new(n.trim());
                    p.auto = false;
                    cur = Some(p);
                    section = "model".to_string();
                } else {
                    section = inner.to_ascii_lowercase();
                }
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim().to_string();
                if let Some(p) = cur.as_mut() {
                    match key.as_str() {
                        "auto" => p.auto = parse_bool(&val),
                        "ctx" => p.ctx = val.parse().unwrap_or(p.ctx),
                        "batch" => p.batch = val.parse().unwrap_or(p.batch),
                        "ubatch" => p.ubatch = val.parse().unwrap_or(p.ubatch),
                        "ngl" => p.ngl = val.parse().unwrap_or(p.ngl),
                        "threads" => p.threads = val.parse().unwrap_or(p.threads),
                        "kv" => p.kv = val,
                        "split_mode" => p.split = val,
                        "device_groups" => p.groups = val,
                        "spec_type" => p.spec_type = val,
                        "spec_n_max" => p.spec_n_max = val.parse().unwrap_or(p.spec_n_max),
                        "use_mmproj" => p.use_mmproj = parse_bool(&val),
                        "reasoning" => p.reasoning = parse_bool(&val),
                        "note" => p.note = val,
                        _ => {}
                    }
                    continue;
                }
                match (section.as_str(), key.as_str()) {
                    ("paths", "llama_dir") => cfg.llama_dir = val,
                    ("paths", "backend") => cfg.backend = val,
                    ("paths", "model_dir") => cfg.model_dir = val,
                    ("server", "host") => cfg.host = val,
                    ("server", "port") => cfg.port = val.parse().unwrap_or(cfg.port),
                    ("server", "port_mode") => cfg.port_mode = val,
                    ("gpu", "count") => cfg.count = val.parse().unwrap_or(cfg.count),
                    ("gpu", "vram_gb") => cfg.vram_gb = val.parse().unwrap_or(cfg.vram_gb),
                    ("gpu", "threads") => cfg.threads = val.parse().unwrap_or(cfg.threads),
                    ("gpu", "v100_count") => cfg.v100_count = val.parse().unwrap_or(cfg.v100_count),
                    ("gpu", "v100_vram_gb") => cfg.v100_vram_gb = val.parse().unwrap_or(cfg.v100_vram_gb),
                    ("gpu", "v100_threads") => cfg.v100_threads = val.parse().unwrap_or(cfg.v100_threads),
                    ("advanced", "metrics") => cfg.metrics = parse_bool(&val),
                    ("monitor", "interval_secs") => {
                        cfg.interval_secs = val.parse().unwrap_or(cfg.interval_secs)
                    }
                    ("monitor", "log_dir") => cfg.log_dir = val,
                    ("build", "out_dir") => cfg.out_dir = val,
                    ("window", "x") => cfg.win_x = parse_coord(&val),
                    ("window", "y") => cfg.win_y = parse_coord(&val),
                    ("window", "w") => cfg.win_w = parse_size(&val),
                    ("window", "h") => cfg.win_h = parse_size(&val),
                    _ => {}
                }
            }
        }
        if let Some(p) = cur.take() {
            if !p.name.is_empty() {
                cfg.profiles.push(p);
            }
        }
    }
    if cfg.log_dir.trim().is_empty() {
        cfg.log_dir = format!("{}\\log", exe_dir().display());
    }
    if cfg.out_dir.trim().is_empty() {
        cfg.out_dir = exe_dir().display().to_string();
    }
    if cfg.port == 0 {
        cfg.port = 18080;
    }
    if cfg.port_mode.trim().is_empty() {
        cfg.port_mode = "auto".to_string();
    }
    if cfg.count == 0 {
        cfg.count = 1;
    }
    if cfg.v100_count == 0 {
        cfg.v100_count = cfg.count;
    }
    if cfg.v100_vram_gb == 0 {
        cfg.v100_vram_gb = 16;
    }
    if cfg.v100_threads == 0 {
        cfg.v100_threads = cfg.threads;
    }
    if cfg.threads == 0 {
        cfg.threads = 20;
    }
    cfg
}
fn onoff(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn config_to_ini(cfg: &Config) -> String {
    let mut s = String::new();
    s.push_str("# AI 推理服务平台 (llama.cpp-v100 多模型管理) 配置文件\n");
    s.push_str("# 本文件放在 exe 同目录下即可生效, 未配置项使用内置默认值\n");
    s.push_str("# 首次运行若文件缺失, 程序会自动生成一份默认配置\n");
    s.push_str("# 路径请使用反斜杠, 例如 C:\\AI\\llama\n\n");
    s.push_str("[paths]\n");
    s.push_str("# llama.cpp 运行目录 (通用构建: 同一套 llama-server.exe 同时支持 CUDA 与纯 CPU)\n");
    s.push_str(&format!("llama_dir={}\n", cfg.llama_dir));
    s.push_str("# 推理后端: auto=显卡支持 CUDA 则用 GPU, 否则纯 CPU / cuda=强制 GPU / cpu=强制纯 CPU\n");
    s.push_str(&format!("backend={}\n", cfg.backend));
    s.push_str("# 模型根目录, 程序会自动扫描该目录下所有 .gguf 大模型\n");
    s.push_str(&format!("model_dir={}\n\n", cfg.model_dir));
    s.push_str("[server]\n");
    s.push_str(&format!("host={}\n", cfg.host));
    s.push_str("# 基端口: auto 模式下从 port 起按顺序分配空闲端口; fixed 模式下全部使用 port\n");
    s.push_str(&format!("port={}\n", cfg.port));
    s.push_str("# 端口模式: auto=每个实例独立端口 / fixed=全部统一使用同一个端口\n");
    s.push_str(&format!("port_mode={}\n\n", cfg.port_mode));
    s.push_str("[gpu]\n");
    s.push_str("# 当前显卡推荐配置基准: 显卡数量 (1-200) 与单卡显存\n");
    s.push_str(&format!("count={}\n", cfg.count));
    s.push_str("# 单卡显存 (GB), 检测到 GPU 时自动取最小单卡实际值 (异构多卡按最小卡计算)\n");
    s.push_str(&format!("vram_gb={}\n", cfg.vram_gb));
    s.push_str("# CPU 线程数\n");
    s.push_str(&format!("threads={}\n", cfg.threads));
    s.push_str("# V100 默认配置基准: 显卡数量 / 单卡显存 (默认 16, 可改为 32) / 线程数\n");
    s.push_str(&format!("v100_count={}\n", cfg.v100_count));
    s.push_str(&format!("v100_vram_gb={}\n", cfg.v100_vram_gb));
    s.push_str(&format!("v100_threads={}\n\n", cfg.v100_threads));
    s.push_str("[advanced]\n");
    s.push_str("# 是否开启 /metrics 端点 (on/off)\n");
    s.push_str(&format!("metrics={}\n\n", onoff(cfg.metrics)));
    s.push_str("[monitor]\n");
    s.push_str("# 监控采样间隔 (秒)\n");
    s.push_str(&format!("interval_secs={}\n", cfg.interval_secs));
    s.push_str("# 日志目录 (留空则使用 exe 同目录 log)\n");
    s.push_str(&format!("log_dir={}\n\n", cfg.log_dir));
    s.push_str("[build]\n");
    s.push_str("# 打包输出目录 (exe + 配置 + 运行时依赖库)\n");
    s.push_str(&format!("out_dir={}\n", cfg.out_dir));
    s.push_str("[window]\n");
    s.push_str("# 主窗口上次关闭时的位置与尺寸 (逻辑点), 留空则由程序按屏幕自动决定\n");
    s.push_str(&format!("x={}\n", num_text(cfg.win_x)));
    s.push_str(&format!("y={}\n", num_text(cfg.win_y)));
    s.push_str(&format!("w={}\n", num_text(cfg.win_w)));
    s.push_str(&format!("h={}\n", num_text(cfg.win_h)));
    if !cfg.profiles.is_empty() {
        s.push_str("\n# ============================================================\n");
        s.push_str("# 以下为每个 AI 大模型独立配置, 由程序扫描后自动生成\n");
        s.push_str("# auto=on 表示参数由程序按 显卡数量 x 单卡显存 动态计算, 手动改值后请置 auto=off\n");
        s.push_str("# ============================================================\n");
        for p in &cfg.profiles {
            s.push_str(&format!("\n[model:{}]\n", p.name));
            s.push_str(&format!("auto={}\n", onoff(p.auto)));
            s.push_str(&format!("ctx={}\n", p.ctx));
            s.push_str(&format!("batch={}\n", p.batch));
            s.push_str(&format!("ubatch={}\n", p.ubatch));
            s.push_str(&format!("ngl={}\n", p.ngl));
            s.push_str(&format!("threads={}\n", p.threads));
            s.push_str(&format!("kv={}\n", p.kv));
            s.push_str(&format!("split_mode={}\n", p.split));
            s.push_str(&format!("device_groups={}\n", p.groups));
            s.push_str(&format!("spec_type={}\n", p.spec_type));
            s.push_str(&format!("spec_n_max={}\n", p.spec_n_max));
            s.push_str(&format!("use_mmproj={}\n", onoff(p.use_mmproj)));
            s.push_str(&format!("reasoning={}\n", onoff(p.reasoning)));
            if !p.note.is_empty() {
                s.push_str(&format!("note={}\n", p.note));
            }
        }
    }
    s
}

fn save_config(base: &Path, cfg: &Config) -> Result<(), String> {
    std::fs::create_dir_all(base).map_err(|e| format!("创建目录失败: {e}"))?;
    let ini = base.join("config.ini");
    std::fs::write(&ini, config_to_ini(cfg))
        .map_err(|e| format!("写入 {} 失败: {e}", ini.display()))
}
fn auto_port(cfg: &Config, slot: usize, taken: &[u16]) -> u16 {
    if cfg.port_mode.eq_ignore_ascii_case("fixed") {
        return cfg.port;
    }
    let base = cfg.port.max(1);
    let mut p = base.saturating_add((slot as u16).min(1024));
    loop {
        if !taken.contains(&p) {
            return p;
        }
        if p >= u16::MAX {
            return base;
        }
        p += 1;
    }
}

#[derive(Clone, PartialEq, Debug)]
enum ModelKind {
    Chat,
    Embed,
}

#[derive(Clone)]
struct ModelEntry {
    name: String,
    dir: String,
    path: PathBuf,
    size_mb: f64,
    shards: usize,
    mmproj: Option<PathBuf>,
    mmproj_mb: f64,
    params_b: f32,
    quant: String,
    kind: ModelKind,
}

fn human_mb(mb: f64) -> String {
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else {
        format!("{:.1} MB", mb)
    }
}

fn parse_params_b(name: &str) -> f32 {
    let chars: Vec<char> = name.to_ascii_lowercase().chars().collect();
    let mut best: f32 = 0.0;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == 'b' && i > 0 {
            let mut j = i;
            let mut digits = String::new();
            let mut dot = false;
            while j > 0 {
                let c = chars[j - 1];
                if c.is_ascii_digit() {
                    digits.insert(0, c);
                    j -= 1;
                } else if c == '.' && !dot {
                    dot = true;
                    digits.insert(0, c);
                    j -= 1;
                } else {
                    break;
                }
            }
            let prev = if j > 0 { chars[j - 1] } else { ' ' };
            if !digits.is_empty() && !digits.starts_with('.') {
                if let Ok(v) = digits.parse::<f32>() {
                    if (0.2..=500.0).contains(&v) && prev != 'a' && prev != 'x' && v > best {
                        best = v;
                    }
                }
            }
        }
        i += 1;
    }
    best
}

fn parse_quant(name: &str) -> String {
    let up = name.to_ascii_uppercase();
    for q in [
        "Q8_0", "Q6_K", "Q5_K_M", "Q5_K_S", "Q5_0", "Q5_1", "Q4_K_XL", "Q4_K_M", "Q4_K_S", "Q4_0",
        "Q4_1", "Q3_K_XL", "Q3_K_M", "Q3_K_S", "Q2_K", "IQ4_XS", "IQ3_XS", "IQ2_XS", "BF16", "F16",
        "F32",
    ] {
        if up.contains(q) {
            return q.to_string();
        }
    }
    String::new()
}



fn detect_kind(name: &str) -> ModelKind {
    let lower = name.to_ascii_lowercase();
    for k in ["bge", "embed", "rerank", "gte-", "e5-", "m3-", "jina"] {
        if lower.contains(k) {
            return ModelKind::Embed;
        }
    }
    ModelKind::Chat
}

fn is_moe(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let chars: Vec<char> = up.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == 'A' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && chars[j] == 'B' && j > i + 1 {
                return true;
            }
        }
    }
    false
}

fn is_mtp(name: &str) -> bool {
    name.to_ascii_lowercase().contains("mtp")
}

fn est_layers(params_b: f32, moe: bool) -> u32 {
    if params_b <= 0.0 {
        return 32;
    }
    if moe {
        return if params_b <= 5.0 {
            24
        } else if params_b <= 12.0 {
            32
        } else if params_b <= 20.0 {
            40
        } else if params_b <= 40.0 {
            48
        } else {
            64
        };
    }
    if params_b <= 1.0 {
        24
    } else if params_b <= 2.0 {
        26
    } else if params_b <= 4.5 {
        36
    } else if params_b <= 10.0 {
        40
    } else if params_b <= 16.0 {
        48
    } else if params_b <= 24.0 {
        56
    } else if params_b <= 34.0 {
        64
    } else if params_b <= 45.0 {
        72
    } else if params_b <= 80.0 {
        80
    } else {
        96
    }
}

fn kv_mb_per_1k(layers: u32, kv: &str) -> f64 {
    let bytes = if kv.eq_ignore_ascii_case("q8_0") {
        1.0625
    } else if kv.eq_ignore_ascii_case("q4_0") {
        0.5625
    } else {
        2.0
    };
    let kv_heads = 8.0;
    let head_dim = 128.0;
    2.0 * layers as f64 * kv_heads * head_dim * bytes * 1000.0 / 1_048_576.0
}

fn round_ctx(v: f64) -> u32 {
    let step = if v >= 8192.0 { 4096.0 } else { 2048.0 };
    let mut c = ((v / step).floor() * step) as u32;
    if c < 2048 {
        c = 2048;
    }
    if c > 262_144 {
        c = 262_144;
    }
    c
}

fn cpu_threads() -> u16 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u16)
        .unwrap_or(8)
        .max(1)
}

fn recommend_cpu(model: &ModelEntry, p: &mut ModelProfile) -> ModelProfile {
    p.ngl = 0;
    p.split = "none".to_string();
    p.groups.clear();
    p.spec_type = String::new();
    p.spec_n_max = 0;
    p.reasoning = false;

    let moe = is_moe(&model.name);
    let layers = est_layers(model.params_b, moe);
    let mm = if model.mmproj.is_some() { model.mmproj_mb } else { 0.0 };
    let weights = model.size_mb.max(1.0) + mm;

    if model.kind == ModelKind::Embed {
        p.kv = "f16".to_string();
        p.ctx = 2048;
        p.batch = 2048;
        p.ubatch = 1024;
        p.use_mmproj = model.mmproj.is_some();
        p.note = format!(
            "嵌入/重排模型 | 权重 {} | 纯 CPU (无可用 CUDA 显卡) | ngl=0 | ctx={} | 关闭投机解码",
            human_mb(weights),
            p.ctx
        );
        return p.clone();
    }

    p.kv = "q8_0".to_string();
    p.use_mmproj = model.mmproj.is_some();
    p.ctx = if model.params_b <= 10.0 {
        16384
    } else if model.params_b <= 24.0 {
        8192
    } else {
        4096
    };
    let (b, ub) = if p.ctx >= 16384 { (1024, 512) } else { (512, 256) };
    p.batch = b;
    p.ubatch = ub.min(b);

    let kvk = kv_mb_per_1k(layers, &p.kv);
    p.note = format!(
        "{} | {} 权重 {} | 纯 CPU (无可用 CUDA 显卡) | ngl=0 | ctx={} | kv={} | 预计 KV {:.2} GB",
        if moe { "MoE" } else { "Dense" },
        if model.quant.is_empty() { "未知量化".to_string() } else { model.quant.clone() },
        human_mb(weights),
        p.ctx,
        p.kv,
        kvk * p.ctx as f64 / 1000.0 / 1024.0
    );
    p.clone()
}

fn recommend_profile(model: &ModelEntry, count: u16, vram_gb: u32, threads: u16, cuda: bool) -> ModelProfile {
    let mut p = ModelProfile::new(&model.name);
    p.auto = true;
    let cores = cpu_threads();
    p.threads = if threads == 0 { cores } else { threads.max(1) };

    if !cuda {
        return recommend_cpu(model, &mut p);
    }

    let cards = count.clamp(1, 200) as f64;
    let vram = vram_gb.clamp(1, 141) as f64 * 1024.0;
    let overhead = (1000.0 + vram * 0.02).min(3072.0);
    let usable = (cards * (vram - overhead)).max(512.0);

    p.split = if count >= 4 {
        "group".to_string()
    } else {
        "layer".to_string()
    };
    if count >= 4 {
        let base = count / 2;
        p.groups = if count % 2 == 0 {
            format!("{},{}", base, base)
        } else {
            format!("{},{}", base + 1, base)
        };
    } else {
        p.groups.clear();
    }

    let moe = is_moe(&model.name);
    let layers = est_layers(model.params_b, moe);
    let mm = if model.mmproj.is_some() {
        model.mmproj_mb
    } else {
        0.0
    };

    if model.kind == ModelKind::Embed {
        let weights = model.size_mb.max(1.0) + mm;
        let fit = usable * 0.9;
        p.kv = "f16".to_string();
        p.ctx = 2048;
        p.batch = 2048;
        p.ubatch = 1024;
        p.use_mmproj = model.mmproj.is_some();
        p.spec_type = String::new();
        p.spec_n_max = 0;
        p.reasoning = false;
        p.ngl = if weights <= fit {
            999
        } else {
            ((layers as f64 * fit / weights).floor() as u16).max(1)
        };
        p.note = format!(
            "嵌入/重排模型 | 权重 {} | {}x{}GB 可用 {} | ngl={} | ctx={} | 关闭投机解码",
            human_mb(weights),
            count,
            vram_gb,
            human_mb(usable),
            if p.ngl >= 999 { "全部".to_string() } else { p.ngl.to_string() },
            p.ctx
        );
        return p;
    }

    p.kv = "q8_0".to_string();
    p.use_mmproj = model.mmproj.is_some();
    let weights = model.size_mb.max(1.0) + mm;
    let kvk = kv_mb_per_1k(layers, &p.kv);

    let cap_ctx: f64 = if model.params_b <= 0.0 {
        if count >= 6 { 65536.0 } else { 32768.0 }
    } else if model.params_b <= 10.0 {
        if count >= 12 {
            262144.0
        } else if count >= 3 {
            131072.0
        } else {
            65536.0
        }
    } else if moe {
        if count >= 12 {
            262144.0
        } else if count >= 6 {
            131072.0
        } else if count >= 3 {
            65536.0
        } else {
            32768.0
        }
    } else if model.params_b <= 24.0 {
        if count >= 6 {
            131072.0
        } else if count >= 3 {
            65536.0
        } else {
            32768.0
        }
    } else if count >= 6 {
        65536.0
    } else if count >= 3 {
        32768.0
    } else {
        16384.0
    };

    let fit_all = usable * 0.92;
    let free: f64;
    if weights <= fit_all {
        p.ngl = 999;
        let spare = (usable - weights * 1.03).max(256.0);
        p.ctx = round_ctx((spare / kvk * 1000.0).min(cap_ctx));
        free = (spare - kvk * p.ctx as f64 / 1000.0).max(128.0);
    } else {
        let layer_budget = usable * 0.85;
        let n = (layers as f64 * layer_budget / weights).floor() as u16;
        p.ngl = n.clamp(1, layers.saturating_sub(1) as u16);
        let kv_budget = ((usable - weights * (p.ngl as f64) / layers as f64) * 0.85).max(64.0);
        let kv_gpu = kvk * p.ngl as f64 / layers as f64;
        p.ctx = round_ctx((kv_budget / kv_gpu * 1000.0).min(cap_ctx));
        free = (kv_budget - kv_gpu * p.ctx as f64 / 1000.0).max(128.0);
    }

    let free_gb = free / 1024.0;
    let (b, ub) = if count >= 6 || free_gb >= 10.0 {
        (4096, 1024)
    } else if count >= 4 || free_gb >= 4.0 {
        (4096, 512)
    } else if free_gb >= 2.0 {
        (2048, 512)
    } else if free_gb >= 1.0 {
        (1024, 512)
    } else {
        (512, 256)
    };
    p.batch = b;
    p.ubatch = ub.min(b);

    p.spec_type = if (moe && model.params_b >= 20.0) || is_mtp(&model.name) {
        "draft-mtp".to_string()
    } else {
        String::new()
    };
    p.spec_n_max = if p.spec_type.is_empty() { 0 } else { 3 };
    p.reasoning = false;

    p.note = format!(
        "{} | {} 权重 {} | {}x{}GB 可用 {} | ngl={} | ctx={} | kv={} | 预计 KV {:.2} GB",
        if moe { "MoE" } else { "Dense" },
        if model.quant.is_empty() { "未知量化".to_string() } else { model.quant.clone() },
        human_mb(weights),
        count,
        vram_gb,
        human_mb(usable),
        if p.ngl >= 999 { "全部".to_string() } else { format!("{}/{}", p.ngl, layers) },
        p.ctx,
        p.kv,
        kvk * p.ctx as f64 / 1000.0 / 1024.0
    );
    p
}

fn profile_of(cfg: &Config, model: &ModelEntry, cuda: bool) -> ModelProfile {
    if let Some(p) = cfg.profiles.iter().find(|x| x.name == model.name) {
        if p.auto {
            let mut fresh = recommend_profile(model, cfg.count, cfg.vram_gb, cfg.threads, cuda);
            fresh.name = p.name.clone();
            fresh.use_mmproj = p.use_mmproj && model.mmproj.is_some();
            fresh.reasoning = p.reasoning;
            return fresh;
        }
        return p.clone();
    }
    recommend_profile(model, cfg.count, cfg.vram_gb, cfg.threads, cuda)
}

fn sync_profiles(cfg: &mut Config, models: &[ModelEntry], cuda: bool) -> usize {
    let mut added = 0usize;
    for m in models {
        match cfg.profiles.iter_mut().find(|p| p.name == m.name) {
            Some(p) => {
                if p.auto {
                    let fresh = recommend_profile(m, cfg.count, cfg.vram_gb, cfg.threads, cuda);
                    p.ctx = fresh.ctx;
                    p.batch = fresh.batch;
                    p.ubatch = fresh.ubatch;
                    p.ngl = fresh.ngl;
                    p.kv = fresh.kv;
                    p.split = fresh.split;
                    p.groups = fresh.groups;
                    p.spec_type = fresh.spec_type;
                    p.spec_n_max = fresh.spec_n_max;
                    p.use_mmproj = p.use_mmproj && m.mmproj.is_some();
                    p.note = fresh.note;
                    p.threads = fresh.threads;
                }
            }
            None => {
                cfg.profiles.push(recommend_profile(m, cfg.count, cfg.vram_gb, cfg.threads, cuda));
                added += 1;
            }
        }
    }
    if !models.is_empty() {
        cfg.profiles.retain(|p| models.iter().any(|m| m.name == p.name));
    }
    added
}


fn shard_info(name: &str) -> Option<(u32, u32)> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".gguf") {
        return None;
    }
    let stem = &name[..name.len() - 5];
    let i = stem.rfind("-of-")?;
    let total: u32 = stem[i + 4..].parse().ok()?;
    let before = &stem[..i];
    let j = before.rfind('-')?;
    let part: u32 = before[j + 1..].parse().ok()?;
    Some((part, total))
}

fn strip_shard(name: &str) -> String {
    if let Some((_, _)) = shard_info(name) {
        let stem = &name[..name.len() - 5];
        if let Some(i) = stem.rfind("-of-") {
            let before = &stem[..i];
            if let Some(j) = before.rfind('-') {
                return before[..j].to_string();
            }
        }
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".gguf") {
        name[..name.len() - 5].to_string()
    } else {
        name.to_string()
    }
}

fn collect_gguf(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 2 {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_gguf(&p, depth + 1, out);
        } else if let Some(ext) = p.extension() {
            if ext.to_string_lossy().eq_ignore_ascii_case("gguf") {
                out.push(p);
            }
        }
    }
}

fn gguf_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let v = buf.get(*pos..*pos + 4)?;
    *pos += 4;
    Some(u32::from_le_bytes(v.try_into().ok()?))
}

fn gguf_u64(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let v = buf.get(*pos..*pos + 8)?;
    *pos += 8;
    Some(u64::from_le_bytes(v.try_into().ok()?))
}

fn gguf_meta_u64(path: &Path, suffix: &str) -> Option<u64> {
    let fh = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    fh.take(16 * 1024 * 1024).read_to_end(&mut buf).ok()?;
    if buf.len() < 24 || &buf[0..4] != b"GGUF" {
        return None;
    }
    let ver = gguf_u32(&buf, &mut 4usize)?;
    if !(2..=3).contains(&ver) {
        return None;
    }
    let mut p = 8usize;
    let _n_tensors = gguf_u64(&buf, &mut p)?;
    let n_kv = gguf_u64(&buf, &mut p)?;
    for _ in 0..n_kv {
        let klen = gguf_u64(&buf, &mut p)? as usize;
        let key = buf.get(p..p + klen)?.to_vec();
        p += klen;
        let ty = gguf_u32(&buf, &mut p)?;
        let want = key.ends_with(suffix.as_bytes());
        if want {
            let val = match ty {
                0 | 1 | 7 => buf.get(p).map(|b| *b as u64),
                2 | 3 => buf
                    .get(p..p + 2)
                    .and_then(|b| b.try_into().ok())
                    .map(|b: [u8; 2]| u16::from_le_bytes(b) as u64),
                4 | 5 => buf
                    .get(p..p + 4)
                    .and_then(|b| b.try_into().ok())
                    .map(|b: [u8; 4]| u32::from_le_bytes(b) as u64),
                10 | 11 => buf
                    .get(p..p + 8)
                    .and_then(|b| b.try_into().ok())
                    .map(|b: [u8; 8]| u64::from_le_bytes(b)),
                _ => None,
            };
            if let Some(v) = val {
                return Some(v);
            }
        }
        match ty {
            0 | 1 | 7 => p += 1,
            2 | 3 => p += 2,
            4 | 5 | 6 => p += 4,
            10 | 11 | 12 => p += 8,
            8 => {
                let n = gguf_u64(&buf, &mut p)? as usize;
                p += n;
            }
            9 => {
                let et = gguf_u32(&buf, &mut p)?;
                let n = gguf_u64(&buf, &mut p)?;
                for _ in 0..n {
                    match et {
                        8 => {
                            let m = gguf_u64(&buf, &mut p)? as usize;
                            p += m;
                        }
                        0 | 1 | 7 => p += 1,
                        2 | 3 => p += 2,
                        4 | 5 | 6 => p += 4,
                        10 | 11 | 12 => p += 8,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
    }
    None
}

fn pick_mmproj(mmprojs: &[PathBuf], model: &Path, parent: &Path) -> Option<PathBuf> {
    let cands: Vec<&PathBuf> = mmprojs
        .iter()
        .filter(|m| m.parent().map(|p| p == parent).unwrap_or(false))
        .collect();
    if cands.is_empty() {
        return None;
    }
    let text_dim = gguf_meta_u64(model, "embedding_length");
    let Some(text_dim) = text_dim else {
        return Some(cands[0].clone());
    };
    if let Some(m) = cands
        .iter()
        .find(|m| gguf_meta_u64(m, "projection_dim") == Some(text_dim))
    {
        return Some((*m).clone());
    }
    let readable = cands.iter().all(|m| gguf_meta_u64(m, "projection_dim").is_some());
    if readable {
        None
    } else {
        Some(cands[0].clone())
    }
}

fn scan_models(dir: &Path) -> Vec<ModelEntry> {
    let mut files: Vec<PathBuf> = Vec::new();
    collect_gguf(dir, 0, &mut files);
    let mut mmprojs: Vec<PathBuf> = Vec::new();
    for f in &files {
        if let Some(n) = f.file_name() {
            if n.to_string_lossy().to_ascii_lowercase().starts_with("mmproj") {
                mmprojs.push(f.clone());
            }
        }
    }
    let mut out: Vec<ModelEntry> = Vec::new();
    for f in &files {
        let name = match f.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => continue,
        };
        if name.to_ascii_lowercase().starts_with("mmproj") {
            continue;
        }
        let parent = f.parent().unwrap_or(dir).to_path_buf();
        let mp = pick_mmproj(&mmprojs, f, &parent);
        let mmproj_mb = mp
            .as_ref()
            .and_then(|m| std::fs::metadata(m).ok())
            .map(|m| m.len() as f64 / 1_048_576.0)
            .unwrap_or(0.0);
        match shard_info(&name) {
            Some((part, total)) => {
                if part != 1 {
                    continue;
                }
                let base = strip_shard(&name);
                let mut size_mb = 0.0f64;
                let mut count = 0usize;
                for g in &files {
                    if let Some(gn) = g.file_name() {
                        let gn = gn.to_string_lossy();
                        if let Some((_, t2)) = shard_info(gn.as_ref()) {
                            if t2 == total && strip_shard(gn.as_ref()) == base {
                                if let Ok(md) = std::fs::metadata(g) {
                                    size_mb += md.len() as f64 / 1_048_576.0;
                                    count += 1;
                                }
                            }
                        }
                    }
                }
                out.push(ModelEntry {
                    name: base.clone(),
                    dir: parent.display().to_string(),
                    path: f.clone(),
                    size_mb,
                    shards: count.max(1),
                    mmproj: mp.clone(),
                    mmproj_mb,
                    params_b: parse_params_b(&base),
                    quant: parse_quant(&base),
                    kind: detect_kind(&base),
                });
            }
            None => {
                let size_mb = std::fs::metadata(f)
                    .map(|m| m.len() as f64 / 1_048_576.0)
                    .unwrap_or(0.0);
                let base = strip_shard(&name);
                out.push(ModelEntry {
                    name: base.clone(),
                    dir: parent.display().to_string(),
                    path: f.clone(),
                    size_mb,
                    shards: 1,
                    mmproj: mp.clone(),
                    mmproj_mb,
                    params_b: parse_params_b(&base),
                    quant: parse_quant(&base),
                    kind: detect_kind(&base),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

fn server_exe(cfg: &Config) -> PathBuf {
    PathBuf::from(cfg.llama_dir.trim()).join("llama-server.exe")
}

fn build_args_for(cfg: &Config, model: &ModelEntry, port: u16, cuda: bool) -> Vec<String> {
    let p = profile_of(cfg, model, cuda);
    let mut a: Vec<String> = Vec::new();
    a.push("-m".into());
    a.push(model.path.to_string_lossy().into_owned());
    a.push("--host".into());
    a.push(cfg.host.clone());
    a.push("--port".into());
    a.push(port.to_string());
    a.push("-t".into());
    a.push(p.threads.to_string());
    if cuda {
        a.push("-ngl".into());
        a.push(p.ngl.to_string());
    } else {
        a.push("-ngl".into());
        a.push("0".into());
        a.push("--device".into());
        a.push("none".into());
    }
    a.push("-c".into());
    a.push(p.ctx.to_string());
    a.push("-b".into());
    a.push(p.batch.to_string());
    a.push("-ub".into());
    a.push(p.ubatch.to_string());
    if cuda {
        a.push("--split-mode".into());
        a.push(p.split.clone());
        if !p.groups.is_empty() {
            a.push("--device-groups".into());
            a.push(p.groups.clone());
        }
    }
    if !p.kv.trim().is_empty() {
        a.push("-ctk".into());
        a.push(p.kv.clone());
        a.push("-ctv".into());
        a.push(p.kv.clone());
    }
    if p.use_mmproj {
        if let Some(mp) = &model.mmproj {
            a.push("--mmproj".into());
            a.push(mp.to_string_lossy().into_owned());
        }
    }
    if cfg.metrics {
        a.push("--metrics".into());
    }
    if model.kind == ModelKind::Embed {
        a.push("--embeddings".into());
        a.push("-np".into());
        a.push("1".into());
    } else {
        a.push("--jinja".into());
        if p.reasoning {
            a.push("--reasoning".into());
        }
        if !p.spec_type.trim().is_empty() {
            a.push("--spec-type".into());
            a.push(p.spec_type.clone());
            a.push("--spec-draft-n-max".into());
            a.push(p.spec_n_max.to_string());
        }
        a.push("-np".into());
        a.push("1".into());
    }
    a
}
fn args_text(cfg: &Config, model: &ModelEntry, port: u16, cuda: bool) -> String {
    let mut s = server_exe(cfg).display().to_string();
    for a in build_args_for(cfg, model, port, cuda) {
        if a.contains(' ') {
            s.push_str(&format!(" \"{}\"", a));
        } else {
            s.push_str(&format!(" {}", a));
        }
    }
    s
}
fn c_info() -> egui::Color32 {
    egui::Color32::from_rgb(120, 200, 230)
}
fn c_ok() -> egui::Color32 {
    egui::Color32::from_rgb(120, 220, 140)
}
fn c_warn() -> egui::Color32 {
    egui::Color32::from_rgb(220, 180, 80)
}
fn c_err() -> egui::Color32 {
    egui::Color32::from_rgb(220, 70, 70)
}

fn c_plain() -> egui::Color32 {
    egui::Color32::from_rgb(200, 200, 200)
}
fn c_mute() -> egui::Color32 {
    egui::Color32::from_rgb(130, 130, 130)
}
fn c_out() -> egui::Color32 {
    egui::Color32::from_rgb(170, 200, 230)
}
fn c_errline() -> egui::Color32 {
    egui::Color32::from_rgb(235, 85, 85)
}
fn c_log_warn() -> egui::Color32 {
    egui::Color32::from_rgb(255, 176, 64)
}

fn alpha_of(c: egui::Color32, a: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a.clamp(0.0, 255.0) as u8)
}

fn status_light(ui: &mut egui::Ui, color: egui::Color32, pulse: bool, tip: &str) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    let center = rect.center();
    let t = ui.input(|i| i.time) as f32;
    let k = if pulse { 0.5 + 0.5 * (t * 3.0).sin() } else { 0.0 };
    let halo_r = if pulse { 6.5 + 1.5 * k } else { 6.0 };
    let halo_a = if pulse { 45.0 + 70.0 * k } else { 30.0 };
    ui.painter().circle_filled(center, halo_r, alpha_of(color, halo_a));
    ui.painter().circle_filled(center, 4.5, alpha_of(color, if pulse { 90.0 + 60.0 * k } else { 70.0 }));
    ui.painter().circle_filled(center, 3.0, color);
    ui.painter().circle_filled(
        center + egui::vec2(-0.9, -0.9),
        1.1,
        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 190),
    );
    if pulse {
        ui.ctx().request_repaint_after(Duration::from_millis(120));
    }
    let _ = resp.on_hover_text(tip);
}

fn log_line_color(text: &str, err_stream: bool) -> egui::Color32 {
    let lower = text.trim_start().to_ascii_lowercase();
    let err_prefix = ["e ", "err", "error", "fatal", "panic", "exception", "assert"]
        .iter()
        .any(|p| lower.starts_with(p));
    let warn_prefix = ["w ", "wrn", "warn"]
        .iter()
        .any(|p| lower.starts_with(p));
    let err_kw = [
        "error", "failed", "failure", "fatal", "exception", "panic", "abort",
        "out of memory", "segfault", "denied", "invalid",
        "错误", "失败", "异常", "崩溃", "无法", "拒绝", "内存不足",
    ];
    let warn_kw = [
        "warn", "deprecat", "fallback", "out of vram", "slow",
        "警告", "注意", "降级", "回退", "未启用", "不满足", "超时",
    ];
    if err_prefix || err_kw.iter().any(|k| lower.contains(k)) {
        c_err()
    } else if warn_prefix || warn_kw.iter().any(|k| lower.contains(k)) {
        c_log_warn()
    } else if err_stream {
        c_errline()
    } else {
        c_out()
    }
}

fn capture(cmd: &str, args: &[&str]) -> (bool, String) {
    match Command::new(cmd)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            if !err.is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(&err);
            }
            (o.status.success(), s)
        }
        Err(e) => (false, format!("{e}")),
    }
}

fn pick_folder(title: &str, start: &str) -> Option<String> {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='{}'; if(Test-Path '{}'){{$d.SelectedPath='{}'}}; if($d.ShowDialog() -eq 'OK'){{[Console]::Out.Write($d.SelectedPath)}}",
        title.replace('\'', "''"),
        start.replace('\'', "''"),
        start.replace('\'', "''")
    );
    let (ok, out) = capture("powershell", &["-NoProfile", "-STA", "-Command", &script]);
    if ok && !out.trim().is_empty() {
        Some(out.trim().to_string())
    } else {
        None
    }
}

fn cfg_row(ui: &mut egui::Ui, label: &str, hint: &str, val: &mut String, browse: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new(label));
        let w = if browse { 380.0 } else { 500.0 };
        ui.add_sized([w, 22.0], egui::TextEdit::singleline(val).hint_text(hint));
        if browse && ui.button("浏览").clicked() {
            if let Some(p) = pick_folder("选择目录", val) {
                *val = p;
            }
        }
    });
}

fn cfg_port_row(ui: &mut egui::Ui, label: &str, val: &mut u16) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new(label));
        let mut s = val.to_string();
        if ui
            .add_sized([90.0, 22.0], egui::TextEdit::singleline(&mut s))
            .changed()
        {
            if let Ok(v) = s.trim().parse::<u16>() {
                *val = v;
            }
        }
    });
}

fn cfg_bool_row(ui: &mut egui::Ui, label: &str, val: &mut bool) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new(label));
        ui.checkbox(val, if *val { "开启" } else { "关闭" });
    });
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn port_up(host: &str, port: u16) -> bool {
    let addr: SocketAddr = match format!("{}:{}", host, port).parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(800)).is_ok()
}

fn wait_port(host: &str, port: u16, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if port_up(host, port) {
            return true;
        }
        sleep(500);
    }
    false
}

fn wait_port_down(host: &str, port: u16, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if !port_up(host, port) {
            return true;
        }
        sleep(400);
    }
    !port_up(host, port)
}

fn pid_by_port(port: u16) -> Option<u32> {
    let (ok, out) = capture("netstat", &["-ano"]);
    if !ok {
        return None;
    }
    for line in out.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        if !parts[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let local = parts[1];
        if let Some(colon) = local.rfind(':') {
            if let Ok(p) = local[colon + 1..].parse::<u16>() {
                if p == port {
                    if let Ok(pid) = parts[4].parse::<u32>() {
                        return Some(pid);
                    }
                }
            }
        }
    }
    None
}

fn probe_host(cfg: &Config) -> &str {
    let h = cfg.host.trim();
    if h.is_empty() || h == "0.0.0.0" || h == "::" || h == "*" {
        "127.0.0.1"
    } else {
        h
    }
}

fn http_get_raw(url: &str) -> Option<(u16, String)> {
    let url = url.trim();
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{}", p)),
        None => (rest, "/".to_string()),
    };
    let addr: SocketAddr = match hostport.to_socket_addrs().ok().and_then(|mut i| i.next()) {
        Some(a) => a,
        None => hostport.parse().ok()?,
    };
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        path, hostport
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).to_string();
    let code = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let body = match text.split_once("\r\n\r\n") {
        Some((_, b)) => b.to_string(),
        None => text,
    };
    Some((code, body))
}

fn http_get_text(url: &str) -> Option<String> {
    http_get_raw(url).map(|(_, body)| body)
}

fn probe_instance(host: &str, port: u16, id: usize, verbose: bool, want_pid: bool) -> ProbeReport {
    let up = port_up(host, port);
    let pid = if up && want_pid { pid_by_port(port) } else { None };
    let (code, body) = if up {
        let url = format!("http://{}:{}/health", host, port);
        match http_get_raw(&url) {
            Some((c, b)) => (Some(c), b),
            None => (None, String::new()),
        }
    } else {
        (None, String::new())
    };
    ProbeReport {
        id,
        up,
        pid,
        code,
        body,
        verbose,
    }
}


fn open_path(p: &str) {
    let _ = Command::new("explorer").arg(p).spawn();
}

fn stream_child(
    exe: &Path,
    args: &[String],
    id: usize,
    tx: Sender<Msg>,
    log_path: PathBuf,
) -> Option<u32> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(Msg::Log(id, LogLine { time: now_hms(), color: c_err(), text: format!("启动失败: {e}") }));
            return None;
        }
    };
    let pid = child.id();
    append_log(&log_path, &format!("===== 实例 {} 启动 {} =====", id, now_stamp()));
    if let Some(out) = child.stdout.take() {
        let tx2 = tx.clone();
        let lp = log_path.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                append_log(&lp, &line);
                let _ = tx2.send(Msg::Log(id, LogLine { time: now_hms(), color: log_line_color(&line, false), text: line }));
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let tx2 = tx.clone();
        let lp = log_path.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                append_log(&lp, &line);
                let _ = tx2.send(Msg::Log(id, LogLine { time: now_hms(), color: log_line_color(&line, true), text: line }));
            }
        });
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Some(pid)
}
#[derive(Clone, Default)]
struct GpuInfo {
    index: u32,
    name: String,
    cc: String,
    util: f32,
    mem_used: f32,
    mem_total: f32,
    temp: f32,
    power: f32,
}

fn gpu_query() -> Vec<GpuInfo> {
    let (ok, out) = capture(
        "nvidia-smi",
        &[
            "--query-gpu=index,name,compute_cap,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
            "--format=csv,noheader,nounits",
        ],
    );
    if !ok || out.trim().is_empty() {
        return Vec::new();
    }
    let mut list = Vec::new();
    for line in out.lines() {
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() < 8 {
            continue;
        }
        list.push(GpuInfo {
            index: parts[0].parse().unwrap_or(0),
            name: parts[1].to_string(),
            cc: parts[2].to_string(),
            util: parts[3].parse().unwrap_or(0.0),
            mem_used: parts[4].parse().unwrap_or(0.0),
            mem_total: parts[5].parse().unwrap_or(0.0),
            temp: parts[6].parse().unwrap_or(0.0),
            power: parts[7].parse().unwrap_or(0.0),
        });
    }
    list
}

fn cc_of(g: &GpuInfo) -> (u32, u32) {
    let s = g.cc.replace('.', " ");
    let mut it = s.split_whitespace();
    let maj = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let min = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    (maj, min)
}

fn cuda_cc_ok(cc: (u32, u32)) -> bool {
    // 通用构建内嵌 SM6.1~SM8.9 的 SASS 与 SM8.9 PTX, 可覆盖 6.1 起至 9.0 的显卡
    cc >= (6, 1) && cc <= (9, 0)
}

fn cuda_ok(gpu: &[GpuInfo]) -> bool {
    gpu.iter().any(|g| cuda_cc_ok(cc_of(g)))
}

fn backend_tag(b: &str) -> &'static str {
    let v = b.trim().to_ascii_lowercase();
    match v.as_str() {
        "cuda" | "gpu" => "强制 GPU",
        "cpu" => "强制 CPU",
        _ => "auto",
    }
}

fn backend_use_cuda(cfg: &Config, gpu: &[GpuInfo]) -> bool {
    let v = cfg.backend.trim().to_ascii_lowercase();
    match v.as_str() {
        "cuda" | "gpu" => true,
        "cpu" => false,
        _ => cuda_ok(gpu),
    }
}

fn gpu_cc_text(gpu: &[GpuInfo]) -> String {
    if gpu.is_empty() {
        return "无".to_string();
    }
    gpu.iter()
        .map(|g| {
            let (maj, min) = cc_of(g);
            format!("{}.{}", maj, min)
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

#[derive(Clone, Default)]
struct MonitorStat {
    port_up: bool,
    updated: String,
}

#[derive(Clone)]
struct LogLine {
    time: String,
    color: egui::Color32,
    text: String,
}

struct ProbeReport {
    id: usize,
    up: bool,
    pid: Option<u32>,
    code: Option<u16>,
    body: String,
    verbose: bool,
}

enum Msg {
    Log(usize, LogLine),
    Pid(usize, u32),
    Ready(usize),
    Failed(usize),
    PortStat(usize, bool),
    Probe(ProbeReport),
    Gpu(Vec<GpuInfo>),
    Models(Vec<ModelEntry>),
    RestartNow(usize),
}

enum Cmd {
    RefreshModels,
    OpenModel(usize),
    OpenAndStart(usize),
    OpenEditor,
    SaveConfig,
    ReloadConfig,
    Start(usize),
    Stop(usize),
    Restart(usize),
    CheckModel(usize),
    ShowArgs(usize),
    Status(usize),
    Live(usize),
    Close(usize),
    PortMode(bool),
    OpenLogDir,
    OpenModelDir,
    OpenLlamaDir,
}

struct Instance {
    id: usize,
    model: ModelEntry,
    port: u16,
    pid: Option<u32>,
    running: bool,
    ready: bool,
    miss: u8,
    log: Vec<LogLine>,
    monitor: MonitorStat,
    last_sample: Instant,
    auto_scroll: bool,
    started_at: String,
    live: bool,
}

struct App {
    cfg: Config,
    base: PathBuf,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    models: Vec<ModelEntry>,
    instances: Vec<Instance>,
    active: usize,
    next_id: usize,
    scanning: bool,
    scan_time: String,
    notice: String,
    show_editor: bool,
    draft: Config,
    edit_model: Option<usize>,
    edit_tab: usize,
    font_ready: bool,
    gpu: Vec<GpuInfo>,
    gpu_time: String,
    cuda: bool,
    cuda_state: Option<bool>,
    win_track: Option<(f32, f32, f32, f32)>,
    win_clamped: bool,
    win_save_at: Option<Instant>,
}
fn font_magic_ok(b: &[u8]) -> bool {
    if b.len() < 16 {
        return false;
    }
    let tag = &b[0..4];
    tag == b"ttcf" || tag == b"OTTO" || tag == b"true" || tag == [0u8, 1u8, 0u8, 0u8]
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for cand in [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "C:\\Windows\\Fonts\\Deng.ttf",
        "C:\\Windows\\Fonts\\msyhbd.ttc",
    ] {
        let p = Path::new(cand);
        if !p.exists() {
            continue;
        }
        let bytes = match std::fs::read(p) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if !font_magic_ok(&bytes) {
            continue;
        }
        fonts
            .font_data
            .insert("cn_font".to_owned(), egui::FontData::from_owned(bytes));
        let prop = fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default();
        if !prop.iter().any(|x| x == "cn_font") {
            prop.insert(0, "cn_font".to_owned());
        }
        let mono = fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default();
        if !mono.iter().any(|x| x == "cn_font") {
            mono.push("cn_font".to_owned());
        }
        write_log(&exe_dir(), &format!("已加载中文字体: {}", cand));
        break;
    }
    ctx.set_fonts(fonts);
}

impl App {
    fn new(base: PathBuf) -> Self {
        let (tx, rx) = channel();
        let cfg = load_config(&base);
        let models = scan_models(Path::new(&cfg.model_dir));
        let mut app = App {
            cfg,
            base,
            tx,
            rx,
            models,
            instances: Vec::new(),
            active: 0,
            next_id: 1,
            scanning: false,
            scan_time: now_hms(),
            notice: String::new(),
            show_editor: false,
            draft: default_config(),
            edit_model: None,
            edit_tab: 0,
            font_ready: false,
            gpu: Vec::new(),
            gpu_time: String::new(),
            cuda: true,
            cuda_state: None,
            win_track: None,
            win_clamped: false,
            win_save_at: None,
        };
        app.start_gpu_task();
        let added = sync_profiles(&mut app.cfg, &app.models, true);
        if added > 0 {
            let _ = save_config(&app.base, &app.cfg);
            app.notice = format!("首次扫描发现 {} 个新模型, 已自动生成推荐配置", added);
        }
        app
    }

    fn gpu_sampled(&self) -> bool {
        !self.gpu_time.is_empty()
    }

    fn sync_window(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
            return;
        }
        let (outer, inner, monitor) = ctx.input(|i| {
            (
                i.viewport().outer_rect,
                i.viewport().inner_rect,
                i.viewport().monitor_size,
            )
        });
        let o = match outer {
            Some(o) => o,
            None => return,
        };
        let cur = inner.unwrap_or(o);
        let chrome = (o.height() - cur.height()).max(0.0);
        if !self.win_clamped {
            if let Some(ms) = monitor {
                if ms.x > 100.0 && ms.y > 100.0 {
                    let max_w = (ms.x - 8.0).max(320.0);
                    let max_h = (ms.y - chrome - 56.0).max(240.0);
                    let w = cur.width().min(max_w);
                    let h = cur.height().min(max_h);
                    let mut x = o.min.x;
                    let mut y = o.min.y;
                    if x < 0.0 {
                        x = 0.0;
                    }
                    if y < 0.0 {
                        y = 0.0;
                    }
                    if x + w > ms.x {
                        x = (ms.x - w).max(0.0);
                    }
                    if y + h + chrome > ms.y - 56.0 {
                        y = (ms.y - 56.0 - h - chrome).max(0.0);
                    }
                    if (w - cur.width()).abs() > 1.0 || (h - cur.height()).abs() > 1.0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                    }
                    if (x - o.min.x).abs() > 1.0 || (y - o.min.y).abs() > 1.0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                            egui::pos2(x, y),
                        ));
                    }
                    self.win_clamped = true;
                }
            }
        }
        let now = (o.min.x, o.min.y, cur.width(), cur.height());
        let changed = match self.win_track {
            Some(p) => {
                (p.0 - now.0).abs() > 1.0
                    || (p.1 - now.1).abs() > 1.0
                    || (p.2 - now.2).abs() > 1.0
                    || (p.3 - now.3).abs() > 1.0
            }
            None => true,
        };
        if changed {
            self.win_track = Some(now);
            self.win_save_at = Some(Instant::now());
        }
    }

    fn flush_window(&mut self) {
        if let Some((x, y, w, h)) = self.win_track {
            self.cfg.win_x = Some(x);
            self.cfg.win_y = Some(y);
            self.cfg.win_w = Some(w);
            self.cfg.win_h = Some(h);
            let _ = save_config(&self.base, &self.cfg);
        }
        self.win_save_at = None;
    }

    fn cuda_mode(&self) -> bool {
        if self.gpu_sampled() {
            cuda_ok(&self.gpu)
        } else {
            self.cuda
        }
    }

    fn use_cuda(&self) -> bool {
        match self.cfg.backend.trim().to_ascii_lowercase().as_str() {
            "cuda" | "gpu" => true,
            "cpu" => false,
            _ => self.cuda_mode(),
        }
    }

    fn start_gpu_task(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || loop {
            let g = gpu_query();
            if tx.send(Msg::Gpu(g)).is_err() {
                break;
            }
            sleep(3000);
        });
    }

    fn start_scan(&mut self) {
        self.scanning = true;
        let tx = self.tx.clone();
        let dir = self.cfg.model_dir.clone();
        std::thread::spawn(move || {
            let list = scan_models(Path::new(&dir));
            let _ = tx.send(Msg::Models(list));
        });
    }

    fn log_dir(&self) -> PathBuf {
        PathBuf::from(&self.cfg.log_dir)
    }

    fn instance_log_path(&self, inst: &Instance) -> PathBuf {
        let dir = self.log_dir();
        let _ = std::fs::create_dir_all(&dir);
        dir.join(format!("model-{}-{}.log", inst.id, now_stamp()))
    }

    fn pump(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Log(id, line) => {
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == id) {
                        i.log.push(line);
                        if i.log.len() > MAX_LOG {
                            let drop = i.log.len() - MAX_LOG;
                            i.log.drain(0..drop);
                        }
                    }
                }
                Msg::Pid(id, pid) => {
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == id) {
                        i.pid = Some(pid);
                    }
                }
                Msg::Ready(id) => {
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == id) {
                        i.ready = true;
                        i.running = true;
                        i.log.push(LogLine {
                            time: now_hms(),
                            color: c_ok(),
                            text: format!("服务就绪, 端口 {} 已监听", i.port),
                        });
                    }
                }
                Msg::Failed(id) => {
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == id) {
                        if !i.ready {
                            i.log.push(LogLine {
                                time: now_hms(),
                                color: c_err(),
                                text: "服务启动失败或端口未就绪".to_string(),
                            });
                        }
                    }
                }
                Msg::PortStat(id, up) => {
                    let mut exited = false;
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == id) {
                        i.monitor.port_up = up;
                        i.monitor.updated = now_hms();
                        if i.running && i.ready && !up {
                            i.miss += 1;
                            if i.miss >= 3 {
                                exited = true;
                                i.running = false;
                                i.ready = false;
                                i.pid = None;
                                i.log.push(LogLine {
                                    time: now_hms(),
                                    color: c_err(),
                                    text: "端口连续离线, 判定服务已退出".to_string(),
                                });
                            }
                        } else if up {
                            i.miss = 0;
                        }
                    }
                    if exited {
                        self.notice = format!("实例 {} 已退出", id);
                    }
                }
                Msg::Probe(r) => {
                    let mut notice: Option<String> = None;
                    if let Some(i) = self.instances.iter_mut().find(|x| x.id == r.id) {
                        i.monitor.port_up = r.up;
                        i.monitor.updated = now_hms();
                        if r.up {
                            i.miss = 0;
                            if i.pid.is_none() {
                                i.pid = r.pid;
                            }
                            if !i.running {
                                i.running = true;
                                i.ready = r.code == Some(200);
                                if i.started_at.is_empty() {
                                    i.started_at = now_hms();
                                }
                                i.log.push(LogLine {
                                    time: now_hms(),
                                    color: c_ok(),
                                    text: format!(
                                        "检测到端口 {} 在线, 已恢复运行状态与实时监控{}",
                                        i.port,
                                        r.pid.map(|p| format!(" (PID {})", p)).unwrap_or_default()
                                    ),
                                });
                                notice = Some(format!("实例 {} 运行状态已恢复", r.id));
                            } else if r.code == Some(200) && !i.ready {
                                i.ready = true;
                            }
                            if r.verbose || !r.body.is_empty() {
                                let head = if r.code == Some(200) {
                                    "/health 200".to_string()
                                } else {
                                    format!(
                                        "/health {}",
                                        r.code.map(|c| c.to_string()).unwrap_or_else(|| "无响应".to_string())
                                    )
                                };
                                i.log.push(LogLine {
                                    time: now_hms(),
                                    color: c_ok(),
                                    text: format!("{}: {}", head, r.body.chars().take(200).collect::<String>()),
                                });
                            }
                        } else if i.running {
                            i.running = false;
                            i.ready = false;
                            i.pid = None;
                            i.miss = 0;
                            i.log.push(LogLine {
                                time: now_hms(),
                                color: c_err(),
                                text: format!("状态查询: 端口 {} 未监听, 已标记为停止", i.port),
                            });
                            notice = Some(format!("实例 {} 已停止", r.id));
                        } else if r.verbose {
                            i.log.push(LogLine {
                                time: now_hms(),
                                color: c_warn(),
                                text: format!("状态查询: 端口 {} 未监听", i.port),
                            });
                        }
                    }
                    if let Some(n) = notice {
                        self.notice = n;
                    }
                }
                Msg::Gpu(g) => {
                    let (dcards, dvram, det) = detected_gpu(&g, self.cfg.count, self.cfg.vram_gb);
                    let hw_changed = det && (self.cfg.count != dcards || self.cfg.vram_gb != dvram);
                    self.gpu = g;
                    self.gpu_time = now_hms();
                    let new_cuda = self.use_cuda();
                    if hw_changed {
                        self.cfg.count = dcards;
                        self.cfg.vram_gb = dvram;
                        sync_profiles(&mut self.cfg, &self.models, new_cuda);
                        if self.show_editor {
                            self.draft = self.cfg.clone();
                            sync_profiles(&mut self.draft, &self.models, new_cuda);
                        }
                        let _ = save_config(&self.base, &self.cfg);
                    }
                    if self.cuda_state != Some(new_cuda) {
                        self.cuda_state = Some(new_cuda);
                        self.cuda = new_cuda;
                        sync_profiles(&mut self.cfg, &self.models, new_cuda);
                        if self.show_editor {
                            self.draft = self.cfg.clone();
                            sync_profiles(&mut self.draft, &self.models, new_cuda);
                        }
                        let _ = save_config(&self.base, &self.cfg);
                        self.notice = if new_cuda {
                            format!("推理后端: CUDA ({}) , 参数已按 GPU 模式刷新", gpu_cc_text(&self.gpu))
                        } else {
                            format!(
                                "推理后端: 纯 CPU (显卡算力 {}), 参数已按 CPU 模式刷新",
                                gpu_cc_text(&self.gpu)
                            )
                        };
                    }
                }
                Msg::Models(list) => {
                    self.models = list;
                    self.scanning = false;
                    self.scan_time = now_hms();
                    let cuda = self.use_cuda();
                    let added = sync_profiles(&mut self.cfg, &self.models, cuda);
                    if self.show_editor {
                        self.draft = self.cfg.clone();
                        sync_profiles(&mut self.draft, &self.models, cuda);
                    }
                    let cfg_now = self.cfg.clone();
                    match save_config(&self.base, &cfg_now) {
                        Ok(_) => {
                            self.notice = if added > 0 {
                                format!("扫描完成: {} 个模型, 新增 {} 个自动推荐配置已写入 config.ini", self.models.len(), added)
                            } else {
                                format!("扫描完成: {} 个模型, 自动推荐配置已按当前显卡刷新", self.models.len())
                            };
                        }
                        Err(e) => self.notice = e,
                    }
                }
                Msg::RestartNow(id) => {
                    if let Some(i) = self.instances.iter().position(|x| x.id == id) {
                        self.start_instance(i);
                    }
                }
            }
        }
    }

    fn open_model(&mut self, idx: usize) -> Option<usize> {
        if idx >= self.models.len() {
            return None;
        }
        let model = self.models[idx].clone();
        if let Some(pos) = self.instances.iter().position(|x| x.model.path == model.path) {
            self.active = pos;
            self.notice = format!(
                "标签页已存在, 已切换到: {} (端口 {})",
                self.instances[pos].model.name, self.instances[pos].port
            );
            self.show_editor = false;
            return Some(pos);
        }
        let slot = self.instances.len();
        let taken: Vec<u16> = self.instances.iter().map(|x| x.port).collect();
        let port = auto_port(&self.cfg, slot, &taken);
        let id = self.next_id;
        self.next_id += 1;
        let name = model.name.clone();
        self.instances.push(Instance {
            id,
            model,
            port,
            pid: None,
            running: false,
            ready: false,
            miss: 0,
            log: Vec::new(),
            monitor: MonitorStat::default(),
            last_sample: Instant::now() - Duration::from_secs(60),
            auto_scroll: true,
            started_at: String::new(),
            live: false,
        });
        let pos = self.instances.len() - 1;
        self.active = pos;
        self.notice = format!("已打开标签页: {} (端口 {})", name, port);
        self.show_editor = false;
        Some(pos)
    }

    fn start_instance(&mut self, idx: usize) {
        if idx >= self.instances.len() {
            return;
        }
        if self.instances[idx].running {
            self.notice = "该实例已在运行".to_string();
            return;
        }
        if self.cfg.port_mode.eq_ignore_ascii_case("fixed") {
            if let Some(other) = self
                .instances
                .iter()
                .find(|x| x.running && x.port == self.instances[idx].port && x.id != self.instances[idx].id)
            {
                self.notice = format!("端口 {} 已被实例 {} 占用(fixed 模式需单实例运行)", self.instances[idx].port, other.id);
                return;
            }
        }
        if !self.gpu_sampled() {
            self.gpu = gpu_query();
            self.gpu_time = now_hms();
            self.cuda = cuda_ok(&self.gpu);
            self.cuda_state = Some(self.cuda);
        }
        let cuda = self.use_cuda();
        let exe = server_exe(&self.cfg);
        if !exe.exists() {
            self.notice = format!("未找到 llama-server: {}", exe.display());
            return;
        }
        let port = self.instances[idx].port;
        if port_up(probe_host(&self.cfg), port) {
            self.notice = format!("端口 {} 已被占用, 请修改端口或选择空闲端口", port);
            return;
        }
        let args = build_args_for(&self.cfg, &self.instances[idx].model, port, cuda);
        let id = self.instances[idx].id;
        let lp = self.instance_log_path(&self.instances[idx]);
        let tx = self.tx.clone();
        let host = probe_host(&self.cfg).to_string();
        self.instances[idx].running = true;
        self.instances[idx].ready = false;
        self.instances[idx].miss = 0;
        self.instances[idx].started_at = now_hms();
        self.instances[idx].log.push(LogLine {
            time: now_hms(),
            color: c_info(),
            text: format!("启动 llama-server, 端口 {} (日志: {})", port, lp.display()),
        });
        if !cuda {
            self.instances[idx].log.push(LogLine {
                time: now_hms(),
                color: c_warn(),
                text: format!(
                    "纯 CPU 运行 ({} 模式, 显卡算力 {}, 支持 SM6.1~SM9.0), 运行时: {}",
                    backend_tag(&self.cfg.backend),
                    gpu_cc_text(&self.gpu),
                    exe.display()
                ),
            });
        } else {
            self.instances[idx].log.push(LogLine {
                time: now_hms(),
                color: c_ok(),
                text: format!(
                    "CUDA GPU 运行 ({} 模式, 显卡算力 {}), 运行时: {}",
                    backend_tag(&self.cfg.backend),
                    gpu_cc_text(&self.gpu),
                    exe.display()
                ),
            });
        }
        let exe2 = exe.clone();
        std::thread::spawn(move || {
            let pid = stream_child(&exe2, &args, id, tx.clone(), lp);
            if let Some(p) = pid {
                let _ = tx.send(Msg::Pid(id, p));
                let _ = tx.send(Msg::Log(id, LogLine { time: now_hms(), color: c_info(), text: format!("进程 PID {}", p) }));
                let ok = wait_port(&host, port, 180);
                if ok {
                    let _ = tx.send(Msg::Ready(id));
                } else {
                    let _ = tx.send(Msg::Failed(id));
                }
            }
        });
    }

    fn stop_instance(&mut self, idx: usize) {
        if idx >= self.instances.len() {
            return;
        }
        let port = self.instances[idx].port;
        let id = self.instances[idx].id;
        let pid = self.instances[idx].pid;
        self.instances[idx].log.push(LogLine {
            time: now_hms(),
            color: c_warn(),
            text: format!("正在停止实例, 端口 {}", port),
        });
        let host = probe_host(&self.cfg).to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let target = pid.or_else(|| pid_by_port(port));
            let (ok, out) = match target {
                Some(p) => capture("taskkill", &["/F", "/T", "/PID", &p.to_string()]),
                None => (false, "未找到该端口的监听进程".to_string()),
            };
            let _ = tx.send(Msg::Log(id, LogLine {
                time: now_hms(),
                color: c_mute(),
                text: format!(
                    "taskkill {}: {}",
                    target.map(|p| p.to_string()).unwrap_or_else(|| "-".to_string()),
                    if ok { "ok".to_string() } else { out.clone() }
                ),
            }));
            let down = wait_port_down(&host, port, 10);
            let _ = tx.send(Msg::PortStat(id, false));
            let _ = tx.send(Msg::Log(id, LogLine {
                time: now_hms(),
                color: if down { c_ok() } else { c_warn() },
                text: if down { "端口已释放".to_string() } else { "端口仍在监听, 请手动检查进程".to_string() },
            }));
        });
        self.instances[idx].running = false;
        self.instances[idx].ready = false;
        self.instances[idx].pid = None;
        self.instances[idx].live = false;
    }

    fn live_monitor(&mut self, idx: usize) {
        if idx >= self.instances.len() {
            return;
        }
        let id = self.instances[idx].id;
        let port = self.instances[idx].port;
        self.instances[idx].live = true;
        self.instances[idx].auto_scroll = true;
        self.instances[idx].last_sample = Instant::now() - Duration::from_secs(60);
        self.instances[idx].log.push(LogLine {
            time: now_hms(),
            color: c_info(),
            text: format!(
                "实时监控: 端口 {} 探测已启动, 采样间隔 {} 秒, 日志自动滚动已开启",
                port,
                self.cfg.interval_secs.max(1)
            ),
        });
        let host = probe_host(&self.cfg).to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let report = probe_instance(&host, port, id, true, true);
            let _ = tx.send(Msg::Probe(report));
        });
        self.notice = format!("实例 {} 实时监控已恢复", id);
    }

    fn close_instance(&mut self, idx: usize) {
        if idx >= self.instances.len() {
            return;
        }
        if self.instances[idx].running {
            self.stop_instance(idx);
        }
        self.instances.remove(idx);
        if self.active >= self.instances.len() {
            self.active = self.instances.len().saturating_sub(1);
        }
        self.notice = "已关闭标签页".to_string();
    }
}
fn handle_cmd(app: &mut App, cmd: Cmd) {
    match cmd {
        Cmd::RefreshModels => app.start_scan(),
        Cmd::OpenModel(i) => {
            app.open_model(i);
        }
        Cmd::OpenAndStart(i) => {
            if let Some(idx) = app.open_model(i) {
                app.start_instance(idx);
            }
        }
        Cmd::OpenEditor => {
            app.draft = app.cfg.clone();
            app.show_editor = true;
        }
        Cmd::SaveConfig => match save_config(&app.base, &app.draft) {
            Ok(_) => {
                app.cfg = app.draft.clone();
                app.notice = "配置已保存到 config.ini".to_string();
                app.show_editor = false;
                app.start_scan();
            }
            Err(e) => app.notice = e,
        },
        Cmd::ReloadConfig => {
            app.cfg = load_config(&app.base);
            app.notice = "已重新载入 config.ini".to_string();
            app.start_scan();
        }
        Cmd::Start(i) => app.start_instance(i),
        Cmd::Stop(i) => app.stop_instance(i),
        Cmd::Restart(i) => {
            if i < app.instances.len() {
                let port = app.instances[i].port;
                let id = app.instances[i].id;
                app.stop_instance(i);
                let host = probe_host(&app.cfg).to_string();
                let tx = app.tx.clone();
                std::thread::spawn(move || {
                    let _ = wait_port_down(&host, port, 20);
                    let _ = tx.send(Msg::RestartNow(id));
                });
            }
        }
        Cmd::CheckModel(i) => {
            if i < app.instances.len() {
                let m = app.instances[i].model.clone();
                let sig = file_sig(&m.path);
                let txt = sig_text(sig);
                let size = human_mb(m.size_mb);
                let shards = m.shards;
                app.instances[i].log.push(LogLine {
                    time: now_hms(),
                    color: c_info(),
                    text: format!("模型校验: {} 分片 {} 大小 {} 主文件 {}", m.name, shards, size, txt),
                });
                app.notice = format!("模型 {} 校验完成", m.name);
            }
        }
        Cmd::ShowArgs(i) => {
            if i < app.instances.len() {
                let cuda = app.use_cuda();
                let text = args_text(&app.cfg, &app.instances[i].model, app.instances[i].port, cuda);
                app.instances[i].log.push(LogLine {
                    time: now_hms(),
                    color: c_plain(),
                    text: format!("参数预览: {}", text),
                });
            }
        }
        Cmd::Status(i) => {
            if i < app.instances.len() {
                let cuda = app.use_cuda();
                let p = profile_of(&app.cfg, &app.instances[i].model, cuda);
                let port = app.instances[i].port;
                let host = probe_host(&app.cfg).to_string();
                let tx = app.tx.clone();
                let id = app.instances[i].id;
                let mname = app.instances[i].model.name.clone();
                app.instances[i].log.push(LogLine {
                    time: now_hms(),
                    color: c_info(),
                    text: format!(
                        "状态查询: {} | 卡数 {} | ngl {} | ctx {} | batch {} | ubatch {} | split {} {}",
                        mname,
                        app.cfg.count, p.ngl, p.ctx, p.batch, p.ubatch, p.split, if p.groups.is_empty() { "-".to_string() } else { p.groups.clone() }
                    ),
                });
                std::thread::spawn(move || {
                    let report = probe_instance(&host, port, id, true, true);
                    let _ = tx.send(Msg::Probe(report));
                });
            }
        }
        Cmd::Live(i) => app.live_monitor(i),
        Cmd::Close(i) => app.close_instance(i),
        Cmd::PortMode(fixed) => {
            app.cfg.port_mode = if fixed { "fixed".to_string() } else { "auto".to_string() };
            app.draft.port_mode = app.cfg.port_mode.clone();
            let mode = app.cfg.port_mode.clone();
            let mut saved = true;
            if let Err(e) = save_config(&app.base, &app.cfg) {
                app.notice = e;
                saved = false;
            } else {
                app.notice = format!("端口模式已切换为 {}", mode);
            }
            let base = app.cfg.port;
            let running: usize = app.instances.iter().filter(|x| x.running).count();
            if fixed {
                for inst in app.instances.iter_mut() {
                    if !inst.running {
                        inst.port = base;
                    }
                }
            } else {
                let mut taken: Vec<u16> = app
                    .instances
                    .iter()
                    .filter(|x| x.running)
                    .map(|x| x.port)
                    .collect();
                let mut slot = 0usize;
                for inst in app.instances.iter_mut() {
                    if inst.running {
                        continue;
                    }
                    inst.port = auto_port(&app.cfg, slot, &taken);
                    taken.push(inst.port);
                    slot += 1;
                }
            }
            if running > 0 && saved {
                app.notice = format!(
                    "端口模式已切换为 {}, 运行中的 {} 个实例保持原端口",
                    mode, running
                );
            }
        }
        Cmd::OpenLogDir => open_path(&app.cfg.log_dir),
        Cmd::OpenModelDir => open_path(&app.cfg.model_dir),
        Cmd::OpenLlamaDir => open_path(&app.cfg.llama_dir),
    }
}

fn tick_monitor(app: &mut App) {
    let interval = Duration::from_secs(app.cfg.interval_secs.max(1));
    let host = probe_host(&app.cfg).to_string();
    for idx in 0..app.instances.len() {
        if !app.instances[idx].running && !app.instances[idx].live {
            continue;
        }
        if app.instances[idx].last_sample.elapsed() < interval {
            continue;
        }
        app.instances[idx].last_sample = Instant::now();
        let port = app.instances[idx].port;
        let id = app.instances[idx].id;
        let want_pid = !app.instances[idx].running;
        let tx = app.tx.clone();
        let h = host.clone();
        std::thread::spawn(move || {
            let report = probe_instance(&h, port, id, false, want_pid);
            let up = report.up;
            if up {
                let _ = tx.send(Msg::Probe(report));
                let metrics_url = format!("http://{}:{}/metrics", h, port);
                if let Some(body) = http_get_text(&metrics_url) {
                    let mut lines = Vec::new();
                    for l in body.lines().take(12) {
                        let t = l.trim();
                        if t.starts_with('#') || t.is_empty() {
                            continue;
                        }
                        lines.push(t.to_string());
                    }
                    if !lines.is_empty() {
                        let _ = tx.send(Msg::Log(id, LogLine {
                            time: now_hms(),
                            color: c_mute(),
                            text: format!("metrics: {}", lines.join(" | ")),
                        }));
                    }
                }
            } else {
                let _ = tx.send(Msg::PortStat(id, false));
            }
        });
    }
}
impl Drop for App {
    fn drop(&mut self) {
        if self.win_save_at.is_some() {
            self.flush_window();
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.font_ready {
            setup_fonts(ctx);
            self.font_ready = true;
        }
        self.pump();
        self.sync_window(ctx);
        if let Some(t) = self.win_save_at {
            if t.elapsed() >= Duration::from_secs(2) {
                self.flush_window();
            }
        }
        tick_monitor(self);
        let mut cmd: Option<Cmd> = None;

        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("文件", |ui| {
                    if ui.button("保存配置 (config.ini)").clicked() {
                        self.draft = self.cfg.clone();
                        cmd = Some(Cmd::SaveConfig);
                        ui.close_menu();
                    }
                    if ui.button("重新载入配置").clicked() {
                        cmd = Some(Cmd::ReloadConfig);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("打开日志目录").clicked() {
                        cmd = Some(Cmd::OpenLogDir);
                        ui.close_menu();
                    }
                    if ui.button("打开模型目录").clicked() {
                        cmd = Some(Cmd::OpenModelDir);
                        ui.close_menu();
                    }
                    if ui.button("打开 llama 目录").clicked() {
                        cmd = Some(Cmd::OpenLlamaDir);
                        ui.close_menu();
                    }
                });
                ui.menu_button("模型", |ui| {
                    if ui.button("刷新模型列表").clicked() {
                        cmd = Some(Cmd::RefreshModels);
                        ui.close_menu();
                    }
                });
                ui.menu_button("配置", |ui| {
                    if ui.button("参数配置面板").clicked() {
                        cmd = Some(Cmd::OpenEditor);
                        ui.close_menu();
                    }
                });
                ui.menu_button("端口模式", |ui| {
                    let fixed = self.cfg.port_mode.eq_ignore_ascii_case("fixed");
                    if ui.radio(!fixed, "auto: 每个实例独立端口").clicked() {
                        cmd = Some(Cmd::PortMode(false));
                        ui.close_menu();
                    }
                    if ui.radio(fixed, "fixed: 全部共用同一端口").clicked() {
                        cmd = Some(Cmd::PortMode(true));
                        ui.close_menu();
                    }
                });
                ui.separator();
                let fixed = self.cfg.port_mode.eq_ignore_ascii_case("fixed");
                ui.label(
                    egui::RichText::new(format!(
                        "基端口 {}  |  模式 {}  |  显卡 {} 张",
                        self.cfg.port,
                        if fixed { "fixed" } else { "auto" },
                        self.cfg.count
                    ))
                    .color(c_mute()),
                );
            });
        });

        egui::TopBottomPanel::bottom("notice").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(if self.notice.is_empty() { "就绪" } else { self.notice.as_str() }).color(c_info()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(format!("GPU 采样 {}", self.gpu_time)).color(c_mute()));
                });
            });
        });

        egui::SidePanel::left("models")
            .resizable(true)
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.heading("AI 大模型列表");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if self.scanning { "扫描中..." } else { "刷新列表" };
                        if ui.add_enabled(!self.scanning, egui::Button::new(label)).clicked() {
                            cmd = Some(Cmd::RefreshModels);
                        }
                    });
                });
                ui.label(
                    egui::RichText::new(format!(
                        "目录: {}  |  发现 {} 个模型  |  扫描时间 {}",
                        self.cfg.model_dir,
                        self.models.len(),
                        self.scan_time
                    ))
                    .color(c_mute()),
                );
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if self.models.is_empty() {
                        ui.label(egui::RichText::new("未发现模型, 请检查模型目录后点击刷新列表").color(c_warn()));
                    }
                    for (i, m) in self.models.iter().enumerate() {
                        let inst = self.instances.iter().find(|x| x.model.path == m.path);
                        let (run_dot, run_state) = match inst {
                            Some(x) if x.ready => (c_ok(), "运行中"),
                            Some(x) if x.running => (c_warn(), "启动中"),
                            Some(_) => (c_info(), "已打开"),
                            None => (c_mute(), "未打开"),
                        };
                        let (port_dot, port_state) = match inst {
                            Some(x) if x.monitor.port_up => (c_ok(), "在线"),
                            Some(x) if x.running => (c_err(), "离线"),
                            Some(_) => (c_mute(), "未监听"),
                            None => (c_mute(), "无端口"),
                        };
                        let run_pulse = matches!(inst, Some(x) if x.running);
                        let port_pulse = matches!(inst, Some(x) if x.running && x.monitor.port_up);
                        let port_tip = match inst {
                            Some(x) => format!("端口 {} 状态: {}", x.port, port_state),
                            None => "端口状态: 未打开标签页".to_string(),
                        };
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                status_light(ui, run_dot, run_pulse, &format!("运行状态: {}", run_state));
                                ui.label(egui::RichText::new("运行").small().color(run_dot));
                                ui.add_space(4.0);
                                status_light(ui, port_dot, port_pulse, &port_tip);
                                ui.label(egui::RichText::new("端口").small().color(port_dot));
                                ui.separator();
                                ui.label(egui::RichText::new(&m.name).strong().color(if inst.is_some() { c_ok() } else { c_plain() }));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let summary = match inst {
                                        Some(_) => format!("{} · 端口{}", run_state, port_state),
                                        None => run_state.to_string(),
                                    };
                                    ui.label(egui::RichText::new(summary).color(run_dot));
                                });
                            });
                            ui.label(egui::RichText::new(format!("大小 {}  |  分片 {}  |  {}", human_mb(m.size_mb), m.shards, m.dir)).color(c_mute()));
                            ui.horizontal(|ui| {
                                if ui.button("打开标签页").clicked() {
                                    cmd = Some(Cmd::OpenModel(i));
                                }
                                if ui.button("打开并启动").clicked() {
                                    cmd = Some(Cmd::OpenAndStart(i));
                                }
                            });
                        });
                        ui.add_space(2.0);
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.instances.is_empty() {
                ui.add_space(20.0);
                ui.label(egui::RichText::new("请从左侧模型列表选择模型并打开标签页").color(c_mute()));
                return;
            }
            ui.horizontal_wrapped(|ui| {
                let mut switch: Option<usize> = None;
                for (i, inst) in self.instances.iter().enumerate() {
                    let sel = i == self.active;
                    let mark = if inst.running { "●" } else { "○" };
                    let text = format!("{} {} :{}", mark, inst.model.name, inst.port);
                    if ui.selectable_label(sel, egui::RichText::new(text).color(if inst.running { c_ok() } else { c_plain() })).clicked() {
                        switch = Some(i);
                    }
                }
                if let Some(i) = switch {
                    self.active = i;
                }
            });
            ui.separator();
            if self.active < self.instances.len() {
                let idx = self.active;
                instance_panel(self, ui, idx, &mut cmd);
            }
        });

        editor_window(self, ctx, &mut cmd);

        if let Some(c) = cmd {
            handle_cmd(self, c);
        }
        if self.instances.iter().any(|x| x.running) {
            ctx.request_repaint_after(Duration::from_millis(1000));
        }
    }
}
fn instance_panel(app: &mut App, ui: &mut egui::Ui, idx: usize, cmd: &mut Option<Cmd>) {
    let running = app.instances[idx].running;
    let ready = app.instances[idx].ready;
    let name = app.instances[idx].model.name.clone();
    let path = app.instances[idx].model.path.display().to_string();
    let size = human_mb(app.instances[idx].model.size_mb);
    let shards = app.instances[idx].model.shards;
    let started = app.instances[idx].started_at.clone();
    let port_online = app.instances[idx].monitor.port_up;
    let upd = app.instances[idx].monitor.updated.clone();

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(&name).heading().color(c_info()));
        ui.label(egui::RichText::new(format!("{} 分片  {}", shards, size)).color(c_mute()));
    });
    ui.add_space(4.0);

    ui.horizontal(|ui| {
        if ui.add_enabled(!running, egui::Button::new("启动")).clicked() {
            *cmd = Some(Cmd::Start(idx));
        }
        if ui.add_enabled(running, egui::Button::new("停止")).clicked() {
            *cmd = Some(Cmd::Stop(idx));
        }
        if ui.add_enabled(running, egui::Button::new("重启")).clicked() {
            *cmd = Some(Cmd::Restart(idx));
        }
        if ui.button("模型校验").clicked() {
            *cmd = Some(Cmd::CheckModel(idx));
        }
        if ui.button("参数预览").clicked() {
            *cmd = Some(Cmd::ShowArgs(idx));
        }
        if ui.button("状态查询").clicked() {
            *cmd = Some(Cmd::Status(idx));
        }
        if ui.button("实时监控").clicked() {
            *cmd = Some(Cmd::Live(idx));
        }
        if ui.button("关闭标签页").clicked() {
            *cmd = Some(Cmd::Close(idx));
        }
    });
    ui.add_space(4.0);

    ui.horizontal(|ui| {
        ui.add_sized([70.0, 22.0], egui::Label::new("服务端口"));
        let mut p = app.instances[idx].port.to_string();
        let changed = ui
            .add_sized([90.0, 22.0], egui::TextEdit::singleline(&mut p))
            .changed();
        if changed {
            if let Ok(v) = p.trim().parse::<u16>() {
                if v > 0 {
                    app.instances[idx].port = v;
                }
            }
        }
        if ui.button("换空闲端口").clicked() {
            let mut v = app.cfg.port;
            let mut found = false;
            for _ in 0..200 {
                let used = app.instances.iter().enumerate().any(|(i, x)| i != idx && x.port == v);
                if !used && !port_up(probe_host(&app.cfg), v) {
                    found = true;
                    break;
                }
                v = v.saturating_add(1);
            }
            if found {
                app.instances[idx].port = v;
                app.notice = format!("已选择空闲端口 {}", v);
            } else {
                app.notice = "未找到空闲端口".to_string();
            }
        }
        let mode_fixed = app.cfg.port_mode.eq_ignore_ascii_case("fixed");
        ui.label(egui::RichText::new(if mode_fixed { "fixed 模式: 多实例共用同一端口" } else { "auto 模式: 每实例端口递增" }).color(c_mute()));
    });

    ui.add_space(6.0);
    egui::Grid::new("inst_info")
        .num_columns(4)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("运行状态").color(c_mute()));
            ui.label(egui::RichText::new(if ready { "就绪" } else if running { "启动中" } else { "已停止" }).color(if ready { c_ok() } else if running { c_warn() } else { c_mute() }));
            ui.label(egui::RichText::new("端口监听").color(c_mute()));
            ui.label(egui::RichText::new(if port_online { "在线" } else { "离线" }).color(if port_online { c_ok() } else { c_warn() }));
            ui.end_row();
            ui.label(egui::RichText::new("服务地址").color(c_mute()));
            ui.label(format!("http://{}:{}", app.cfg.host, app.instances[idx].port));
            ui.label(egui::RichText::new("启动时间").color(c_mute()));
            ui.label(if started.is_empty() { "-".to_string() } else { started });
            ui.end_row();
            ui.label(egui::RichText::new("模型路径").color(c_mute()));
            ui.label(egui::RichText::new(&path).color(c_plain()));
            ui.label(egui::RichText::new("采样时间").color(c_mute()));
            ui.label(if upd.is_empty() { "-".to_string() } else { upd });
            ui.end_row();
        });

    let cuda_now = app.use_cuda();
    let p = profile_of(&app.cfg, &app.instances[idx].model, cuda_now);
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(format!(
            "{} 推荐参数 ({}): ngl {} | ctx {} | batch {} | ubatch {} | split {} {} | threads {} | kv {}",
            if p.auto { "自动" } else { "手动" },
            if cuda_now {
                format!("{} 卡 x {}GB", app.cfg.count, app.cfg.vram_gb)
            } else {
                "纯 CPU".to_string()
            },
            p.ngl,
            p.ctx,
            p.batch,
            p.ubatch,
            p.split,
            if p.groups.is_empty() { "-".to_string() } else { p.groups.clone() },
            p.threads,
            if p.kv.trim().is_empty() { "-".to_string() } else { p.kv.clone() }
        ))
        .color(c_info()),
    );
    if !p.note.is_empty() {
        ui.label(egui::RichText::new(format!("分析: {}", p.note)).color(c_mute()));
    }

    ui.add_space(6.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("GPU 状态").strong());
        ui.label(egui::RichText::new(format!("(采样 {} )", app.gpu_time)).color(c_mute()));
    });
    if app.gpu.is_empty() {
        ui.label(egui::RichText::new("未检测到 nvidia-smi 或 GPU").color(c_warn()));
    } else {
        egui::Grid::new("gpu_grid")
            .num_columns(6)
            .spacing([16.0, 3.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("卡号").color(c_mute()));
                ui.label(egui::RichText::new("名称").color(c_mute()));
                ui.label(egui::RichText::new("算力").color(c_mute()));
                ui.label(egui::RichText::new("利用率").color(c_mute()));
                ui.label(egui::RichText::new("显存").color(c_mute()));
                ui.label(egui::RichText::new("温度 / 功耗").color(c_mute()));
                ui.end_row();
                for g in &app.gpu {
                    ui.label(format!("#{}", g.index));
                    ui.label(egui::RichText::new(&g.name).color(c_plain()));
                    ui.label(
                        egui::RichText::new(&g.cc)
                            .color(if cuda_cc_ok(cc_of(g)) { c_ok() } else { c_warn() }),
                    );
                    ui.label(format!("{:.0}%", g.util));
                    ui.label(format!("{:.0}/{:.0} MB", g.mem_used, g.mem_total));
                    ui.label(format!("{:.0}C / {:.0}W", g.temp, g.power));
                    ui.end_row();
                }
            });
    }
    let cuda_now = app.use_cuda();
    ui.label(
        egui::RichText::new(if cuda_now {
            format!(
                "推理后端: CUDA ({} 模式, 算力 {}) | 运行时 {}",
                backend_tag(&app.cfg.backend),
                gpu_cc_text(&app.gpu),
                server_exe(&app.cfg).display()
            )
        } else {
            format!(
                "推理后端: 纯 CPU ({} 模式, 算力 {}) | 运行时 {}",
                backend_tag(&app.cfg.backend),
                gpu_cc_text(&app.gpu),
                server_exe(&app.cfg).display()
            )
        })
        .color(if cuda_now { c_ok() } else { c_warn() }),
    );

    ui.add_space(6.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("运行日志").strong());
        let mut auto = app.instances[idx].auto_scroll;
        if ui.checkbox(&mut auto, "自动滚动").changed() {
            app.instances[idx].auto_scroll = auto;
        }
        if ui.button("清空日志").clicked() {
            app.instances[idx].log.clear();
        }
        if ui.button("打开日志目录").clicked() {
            *cmd = Some(Cmd::OpenLogDir);
        }
        ui.label(egui::RichText::new(format!("{} 行", app.instances[idx].log.len())).color(c_mute()));
    });
    let auto_scroll = app.instances[idx].auto_scroll;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .stick_to_bottom(auto_scroll)
        .max_height(ui.available_height() - 4.0)
        .show(ui, |ui| {
            for l in &app.instances[idx].log {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(&l.time).color(c_mute()).monospace());
                    ui.label(egui::RichText::new(&l.text).color(l.color).monospace());
                });
            }
        });
}
fn model_stub(name: &str) -> ModelEntry {
    ModelEntry {
        name: name.to_string(),
        dir: String::new(),
        path: PathBuf::new(),
        size_mb: 0.0,
        shards: 1,
        mmproj: None,
        mmproj_mb: 0.0,
        params_b: parse_params_b(name),
        quant: parse_quant(name),
        kind: detect_kind(name),
    }
}

fn detected_gpu(gpu: &[GpuInfo], fallback_cards: u16, fallback_vram: u32) -> (u16, u32, bool) {
    if gpu.is_empty() {
        return (fallback_cards.max(1), fallback_vram.max(1), false);
    }
    let vram = gpu
        .iter()
        .map(|g| (g.mem_total / 1024.0).round() as u32)
        .filter(|v| *v > 0)
        .min()
        .unwrap_or(fallback_vram.max(1));
    (gpu.len() as u16, vram.max(1), true)
}

fn profile_same(a: &ModelProfile, b: &ModelProfile) -> bool {
    a.ctx == b.ctx
        && a.batch == b.batch
        && a.ubatch == b.ubatch
        && a.ngl == b.ngl
        && a.threads == b.threads
        && a.kv == b.kv
        && a.split == b.split
        && a.groups == b.groups
        && a.spec_type == b.spec_type
        && a.spec_n_max == b.spec_n_max
        && a.use_mmproj == b.use_mmproj
        && a.reasoning == b.reasoning
}

fn rec_tab(ui: &mut egui::Ui, id: &str, desc: &str, rec: &ModelProfile, active: &ModelProfile) -> bool {
    let mut apply = false;
    ui.label(egui::RichText::new(desc).color(c_mute()));
    ui.add_space(2.0);
    egui::Grid::new(id)
        .num_columns(4)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            ui.label("ctx 上下文");
            ui.label(egui::RichText::new(rec.ctx.to_string()).color(c_plain()));
            ui.label("ngl 层数");
            ui.label(egui::RichText::new(if rec.ngl >= 999 { "全部 (999)".to_string() } else { rec.ngl.to_string() }).color(c_plain()));
            ui.end_row();
            ui.label("batch");
            ui.label(egui::RichText::new(rec.batch.to_string()).color(c_plain()));
            ui.label("ubatch");
            ui.label(egui::RichText::new(rec.ubatch.to_string()).color(c_plain()));
            ui.end_row();
            ui.label("线程数");
            ui.label(egui::RichText::new(rec.threads.to_string()).color(c_plain()));
            ui.label("KV 量化");
            ui.label(egui::RichText::new(if rec.kv.is_empty() { "f16".to_string() } else { rec.kv.clone() }).color(c_plain()));
            ui.end_row();
            ui.label("切分模式");
            ui.label(egui::RichText::new(rec.split.clone()).color(c_plain()));
            ui.label("设备分组");
            ui.label(egui::RichText::new(if rec.groups.is_empty() { "-".to_string() } else { rec.groups.clone() }).color(c_plain()));
            ui.end_row();
            ui.label("投机解码");
            ui.label(egui::RichText::new(if rec.spec_type.is_empty() { "关闭".to_string() } else { format!("{}/{}", rec.spec_type, rec.spec_n_max) }).color(c_plain()));
            ui.label("视觉模块");
            ui.label(egui::RichText::new(if rec.use_mmproj { "加载".to_string() } else { "不加载".to_string() }).color(c_plain()));
            ui.end_row();
            ui.label("思考输出");
            ui.label(egui::RichText::new(if rec.reasoning { "开启".to_string() } else { "关闭".to_string() }).color(c_plain()));
            ui.label("生效状态");
            ui.label(if profile_same(rec, active) {
                egui::RichText::new("当前生效").color(c_ok())
            } else {
                egui::RichText::new("未生效").color(c_mute())
            });
            ui.end_row();
        });
    if !rec.note.is_empty() {
        ui.label(egui::RichText::new(format!("分析: {}", rec.note)).color(c_info()));
    }
    ui.add_space(4.0);
    if ui.button("应用此配置为当前模型").clicked() {
        apply = true;
    }
    apply
}
fn hw_count_row(ui: &mut egui::Ui, count: &mut u16) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new("显卡数量"));
        let mut c = *count as i32;
        if ui
            .add_sized([80.0, 22.0], egui::DragValue::new(&mut c).range(1..=200).speed(1.0))
            .changed()
        {
            *count = c.clamp(1, 200) as u16;
        }
        ui.label(egui::RichText::new("张 (可配 1-200)").color(c_mute()));
        ui.label(egui::RichText::new("快捷").color(c_mute()));
        for v in [1u16, 2, 3, 4, 6, 8, 12, 16] {
            if ui.small_button(v.to_string()).clicked() {
                *count = v;
            }
        }
    });
}

fn hw_vram_row(ui: &mut egui::Ui, vram: &mut u32) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new("单卡显存(GB)"));
        let mut v = *vram as i32;
        if ui
            .add_sized([80.0, 22.0], egui::DragValue::new(&mut v).range(1..=141).speed(1.0))
            .changed()
        {
            *vram = v.clamp(1, 141) as u32;
        }
        ui.label(egui::RichText::new("GB").color(c_mute()));
        ui.label(egui::RichText::new("快捷").color(c_mute()));
        for g in [16u32, 24, 32, 40, 48, 80] {
            if ui.small_button(g.to_string()).clicked() {
                *vram = g;
            }
        }
    });
}

fn hw_thread_row(ui: &mut egui::Ui, threads: &mut u16, interval: &mut u64) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new("线程数"));
        let mut t = *threads as i32;
        if ui
            .add_sized([80.0, 22.0], egui::DragValue::new(&mut t).range(1..=256).speed(1.0))
            .changed()
        {
            *threads = t.clamp(1, 256) as u16;
        }
        let cores = cpu_threads();
        if ui.small_button(format!("CPU 核心 {}", cores)).clicked() {
            *threads = cores;
        }
        ui.add_sized([110.0, 22.0], egui::Label::new("采样间隔(秒)"));
        let mut iv = *interval as i64;
        if ui
            .add_sized([70.0, 22.0], egui::DragValue::new(&mut iv).range(1..=60))
            .changed()
        {
            *interval = iv.clamp(1, 60) as u64;
        }
    });
}

fn hw_block(ui: &mut egui::Ui, count: &mut u16, vram: &mut u32, threads: &mut u16, interval: &mut u64) {
    hw_count_row(ui, count);
    hw_vram_row(ui, vram);
    hw_thread_row(ui, threads, interval);
}

fn model_shard_detail(model: &ModelEntry) -> Vec<(String, f64)> {
    let mut v: Vec<(String, f64)> = Vec::new();
    let fname = model
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent = model.path.parent().unwrap_or(Path::new(".")).to_path_buf();
    match shard_info(&fname) {
        Some((_, total)) => {
            let stem = &fname[..fname.len() - 5];
            if let Some(idx) = stem.rfind("-of-") {
                let before = &stem[..idx];
                if let Some(j) = before.rfind('-') {
                    let prefix = &before[..j];
                    let suffix = &stem[idx..];
                    for n in 1..=total {
                        let name = format!("{}-{:05}{}.gguf", prefix, n, suffix);
                        let mb = std::fs::metadata(parent.join(&name))
                            .map(|m| m.len() as f64 / 1_048_576.0)
                            .unwrap_or(0.0);
                        v.push((name, mb));
                    }
                }
            }
        }
        None => {
            let mb = std::fs::metadata(&model.path)
                .map(|m| m.len() as f64 / 1_048_576.0)
                .unwrap_or(model.size_mb);
            v.push((fname, mb));
        }
    }
    v
}

fn shard_detail_rows(ui: &mut egui::Ui, model: Option<&ModelEntry>) {
    let Some(m) = model else {
        ui.label(egui::RichText::new("未选择模型, 请在下方 AI 大模型列表中选择").color(c_mute()));
        return;
    };
    let parts = model_shard_detail(m);
    for (i, (name, mb)) in parts.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_sized([110.0, 22.0], egui::Label::new(format!("分片 {}", i + 1)));
            ui.add_sized([420.0, 22.0], egui::Label::new(egui::RichText::new(name).color(c_plain())));
            ui.label(egui::RichText::new(format!("{:.1} MB", mb)).color(c_mute()));
        });
    }
    if parts.len() > 1 {
        ui.label(
            egui::RichText::new(format!(
                "共 {} 个分片, 合计 {}",
                parts.len(),
                human_mb(m.size_mb)
            ))
            .color(c_mute()),
        );
    }
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 22.0], egui::Label::new("视觉模块"));
        match &m.mmproj {
            Some(p) => {
                let n = p
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                ui.add_sized([420.0, 22.0], egui::Label::new(egui::RichText::new(n).color(c_plain())));
                ui.label(egui::RichText::new(human_mb(m.mmproj_mb)).color(c_mute()));
            }
            None => {
                ui.label(egui::RichText::new("无").color(c_mute()));
            }
        }
    });
}

fn editor_window(app: &mut App, ctx: &egui::Context, cmd: &mut Option<Cmd>) {
    if !app.show_editor {
        return;
    }
    let mut open = true;
    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 48.0).max(720.0);
    let max_h = (screen.height() - 48.0).max(480.0);
    egui::Window::new("参数配置 (保存后写入 config.ini)")
        .open(&mut open)
        .default_width(1100.0f32.min(max_w))
        .default_height(740.0f32.min(max_h))
        .max_width(max_w)
        .max_height(max_h)
        .resizable(true)
        .show(ctx, |ui| {
            egui::TopBottomPanel::bottom("editor_actions")
                .frame(egui::Frame::none())
                .show_inside(ui, |ui| {
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("保存并应用").clicked() {
                            *cmd = Some(Cmd::SaveConfig);
                        }
                        if ui.button("取消").clicked() {
                            app.show_editor = false;
                        }
                        ui.label(egui::RichText::new(&app.notice).color(c_info()));
                    });
                });
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("editor_body")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
            let sel_name = app
                .edit_model
                .and_then(|i| app.draft.profiles.get(i))
                .map(|p| p.name.clone());
            let sel_entry = sel_name
                .as_ref()
                .and_then(|n| app.models.iter().find(|m| &m.name == n).cloned());

            ui.collapsing("全局设置 (路径 / 端口 / 模型分片 / 监控)", |ui| {
                ui.label(egui::RichText::new("路径").strong().color(c_info()));
                cfg_row(ui, "llama 目录", "C:\\AI\\llama-cuda", &mut app.draft.llama_dir, true);
                ui.horizontal(|ui| {
                    ui.add_sized([110.0, 22.0], egui::Label::new("推理后端"));
                    let cur = app.draft.backend.trim().to_ascii_lowercase();
                    if ui
                        .radio(
                            matches!(cur.as_str(), "auto" | ""),
                            "auto 自动 (显卡支持 CUDA 时用 GPU, 否则纯 CPU)",
                        )
                        .clicked()
                    {
                        app.draft.backend = "auto".to_string();
                    }
                    if ui.radio(matches!(cur.as_str(), "cuda" | "gpu"), "cuda 强制 GPU").clicked() {
                        app.draft.backend = "cuda".to_string();
                    }
                    if ui.radio(cur == "cpu", "cpu 强制纯 CPU").clicked() {
                        app.draft.backend = "cpu".to_string();
                    }
                });
                ui.label(
                    egui::RichText::new(format!(
                        "当前生效: {} ({}), 切换后保存并重启实例生效",
                        if backend_use_cuda(&app.draft, &app.gpu) { "CUDA GPU 推理" } else { "纯 CPU 推理" },
                        backend_tag(&app.draft.backend)
                    ))
                    .color(c_mute()),
                );
                cfg_row(ui, "模型目录", "C:\\AI\\model", &mut app.draft.model_dir, true);

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("模型分片 / 视觉模块 (随当前选中模型自动生成)")
                        .strong()
                        .color(c_info()),
                );
                shard_detail_rows(ui, sel_entry.as_ref());

                ui.add_space(6.0);
                ui.label(egui::RichText::new("服务器 / 端口").strong().color(c_info()));
                cfg_row(ui, "监听地址", "127.0.0.1", &mut app.draft.host, false);
                cfg_port_row(ui, "基端口", &mut app.draft.port);
                ui.horizontal(|ui| {
                    ui.add_sized([110.0, 22.0], egui::Label::new("端口模式"));
                    let fixed = app.draft.port_mode.eq_ignore_ascii_case("fixed");
                    if ui.radio(!fixed, "auto 独立端口").clicked() {
                        app.draft.port_mode = "auto".to_string();
                    }
                    if ui.radio(fixed, "fixed 共用端口").clicked() {
                        app.draft.port_mode = "fixed".to_string();
                    }
                });

                ui.add_space(6.0);
                ui.label(egui::RichText::new("监控 / 输出").strong().color(c_info()));
                cfg_bool_row(ui, "metrics", &mut app.draft.metrics);
                cfg_row(ui, "日志目录", "log", &mut app.draft.log_dir, true);
                cfg_row(ui, "输出目录", "bin", &mut app.draft.out_dir, true);
            });

            ui.separator();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(280.0, 470.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label(
                            egui::RichText::new(format!("AI 大模型列表 ({})", app.draft.profiles.len()))
                                .strong()
                                .color(c_info()),
                        );
                        ui.horizontal(|ui| {
                            if ui.small_button("刷新列表").clicked() {
                                *cmd = Some(Cmd::RefreshModels);
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui.small_button("全部按当前显卡重算").clicked() {
                                let c = app.draft.count;
                                let vg = app.draft.vram_gb;
                                let th = app.draft.threads;
                                let cuda = backend_use_cuda(&app.draft, &app.gpu);
                                let ms = app.models.clone();
                                for pr in app.draft.profiles.iter_mut() {
                                    let m = ms
                                        .iter()
                                        .find(|m| m.name == pr.name)
                                        .cloned()
                                        .unwrap_or_else(|| model_stub(&pr.name));
                                    let name = pr.name.clone();
                                    let mut fresh = recommend_profile(&m, c, vg, th, cuda);
                                    fresh.name = name;
                                    fresh.auto = true;
                                    *pr = fresh;
                                }
                                app.notice = format!("已按当前显卡 {} 张 x {} GB 重算全部模型", c, vg);
                            }
                            if ui.small_button("全部按V100默认重算").clicked() {
                                let c = app.draft.v100_count;
                                let vg = app.draft.v100_vram_gb;
                                let th = app.draft.v100_threads;
                                let ms = app.models.clone();
                                for pr in app.draft.profiles.iter_mut() {
                                    let m = ms
                                        .iter()
                                        .find(|m| m.name == pr.name)
                                        .cloned()
                                        .unwrap_or_else(|| model_stub(&pr.name));
                                    let name = pr.name.clone();
                                    let mut fresh = recommend_profile(&m, c, vg, th, true);
                                    fresh.name = name;
                                    fresh.auto = false;
                                    *pr = fresh;
                                }
                                app.notice = format!("已按 V100 {} 张 x {} GB 重算全部模型", c, vg);
                            }
                        });
                        egui::ScrollArea::vertical()
                            .id_salt("profile_list")
                            .max_height(400.0)
                            .show(ui, |ui| {
                                for i in 0..app.draft.profiles.len() {
                                    let name = app.draft.profiles[i].name.clone();
                                    let auto = app.draft.profiles[i].auto;
                                    let tag = if auto { "自动" } else { "手动" };
                                    let sel = app.edit_model == Some(i);
                                    let txt = format!("[{}] {}", tag, name);
                                    if ui.selectable_label(sel, txt).clicked() {
                                        app.edit_model = Some(i);
                                    }
                                }
                            });
                    },
                );
                ui.separator();
                ui.vertical(|ui| {
                    let sel = app.edit_model.filter(|i| *i < app.draft.profiles.len());
                    let Some(i) = sel else {
                        ui.label(egui::RichText::new("请在左侧选择要配置的模型").color(c_mute()));
                        return;
                    };
                    let mname = app.draft.profiles[i].name.clone();
                    let mentry = app
                        .models
                        .iter()
                        .find(|m| m.name == mname)
                        .cloned()
                        .unwrap_or_else(|| model_stub(&mname));
                    let active = app.draft.profiles[i].clone();
                    let (dcards, dvram, det) = detected_gpu(&app.gpu, app.draft.count, app.draft.vram_gb);

                    ui.label(egui::RichText::new(&active.name).strong().size(16.0));
                    ui.label(
                        egui::RichText::new(format!(
                            "参数 {} | 量化 {} | 类型 {} | 权重 {} | 分片 {} | 视觉 {}",
                            if mentry.params_b > 0.0 { format!("{}B", mentry.params_b) } else { "未知".to_string() },
                            if mentry.quant.is_empty() { "未知".to_string() } else { mentry.quant.clone() },
                            if mentry.kind == ModelKind::Embed { "嵌入/重排" } else { "对话" },
                            human_mb(mentry.size_mb + mentry.mmproj_mb),
                            mentry.shards,
                            if mentry.mmproj.is_some() { "有" } else { "无" }
                        ))
                        .color(c_mute()),
                    );

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut app.edit_tab, 0, "当前显卡推荐配置");
                        ui.selectable_value(&mut app.edit_tab, 1, "V100默认配置");
                    });
                    ui.separator();

                    let mut apply: Option<(ModelProfile, bool)> = None;
                    if app.edit_tab == 0 {
                        ui.horizontal(|ui| {
                            if det {
                                let names = app.gpu.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(" / ");
                                let cc_ok = cuda_ok(&app.gpu);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "检测到 {} 张 GPU: {} (单卡约 {} GB, 算力 {})",
                                        dcards, names, dvram, gpu_cc_text(&app.gpu)
                                    ))
                                    .color(if cc_ok { c_ok() } else { c_warn() }),
                                );
                                if ui.small_button("用检测值").clicked() {
                                    app.draft.count = dcards;
                                    app.draft.vram_gb = dvram;
                                }
                            } else {
                                ui.label(
                                    egui::RichText::new("未检测到 GPU (nvidia-smi 不可用), 按下方配置值计算")
                                        .color(c_warn()),
                                );
                            }
                        });
                        hw_block(
                            ui,
                            &mut app.draft.count,
                            &mut app.draft.vram_gb,
                            &mut app.draft.threads,
                            &mut app.draft.interval_secs,
                        );
                        ui.add_space(4.0);
                        let cc_ok = backend_use_cuda(&app.draft, &app.gpu);
                        let rec = recommend_profile(
                            &mentry,
                            app.draft.count,
                            app.draft.vram_gb,
                            app.draft.threads,
                            cc_ok,
                        );
                        let desc = if cc_ok {
                            format!(
                                "按 {} 张显卡 x {} GB 显存 (可用 {}) 计算",
                                app.draft.count,
                                app.draft.vram_gb,
                                human_mb((app.draft.count as f64) * ((app.draft.vram_gb as f64) * 1024.0 - 1000.0 - (app.draft.vram_gb as f64) * 1024.0 * 0.02))
                            )
                        } else {
                            format!(
                                "当前为纯 CPU 后端 ({} 模式, 算力 {}), 按纯 CPU 推荐 (ngl=0, 关闭投机解码)",
                                backend_tag(&app.draft.backend),
                                gpu_cc_text(&app.gpu)
                            )
                        };
                        if rec_tab(ui, "rec_cur", &desc, &rec, &active) {
                            apply = Some((rec.clone(), true));
                        }
                    } else {
                        ui.label(
                            egui::RichText::new("V100 系统默认基准: 单卡显存默认 16 GB, 可按实际卡型改为 32 GB")
                                .color(c_mute()),
                        );
                        hw_block(
                            ui,
                            &mut app.draft.v100_count,
                            &mut app.draft.v100_vram_gb,
                            &mut app.draft.v100_threads,
                            &mut app.draft.interval_secs,
                        );
                        ui.add_space(4.0);
                        let rec = recommend_profile(
                            &mentry,
                            app.draft.v100_count,
                            app.draft.v100_vram_gb,
                            app.draft.v100_threads,
                            true,
                        );
                        let desc = format!(
                            "按 V100 {} 张显卡 x {} GB 显存计算",
                            app.draft.v100_count, app.draft.v100_vram_gb
                        );
                        if rec_tab(ui, "rec_v100", &desc, &rec, &active) {
                            apply = Some((rec.clone(), false));
                        }
                    }
                    if let Some((mut np, keep_auto)) = apply {
                        np.name = active.name.clone();
                        np.auto = keep_auto;
                        app.draft.profiles[i] = np;
                        app.notice = format!(
                            "已把{}应用到 {}",
                            if app.edit_tab == 0 { "当前显卡推荐配置" } else { "V100默认配置" },
                            active.name
                        );
                    }

                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        egui::RichText::new("当前生效配置 (保存后写入 config.ini)")
                            .strong()
                            .color(c_info()),
                    );
                    let c_cur = app.draft.count;
                    let v_cur = app.draft.vram_gb;
                    let t_cur = app.draft.threads;
                    let c_v = app.draft.v100_count;
                    let v_v = app.draft.v100_vram_gb;
                    let t_v = app.draft.v100_threads;
                    let cuda_cur = backend_use_cuda(&app.draft, &app.gpu);
                    let p = &mut app.draft.profiles[i];
                    ui.horizontal(|ui| {
                        let mut auto = p.auto;
                        if ui.checkbox(&mut auto, "auto 自动推荐").changed() {
                            p.auto = auto;
                            if auto {
                                let name = p.name.clone();
                                let mut fresh = recommend_profile(&mentry, c_cur, v_cur, t_cur, cuda_cur);
                                fresh.name = name;
                                *p = fresh;
                            }
                        }
                        if ui.small_button("按当前显卡重算").clicked() {
                            let name = p.name.clone();
                            let mut fresh = recommend_profile(&mentry, c_cur, v_cur, t_cur, cuda_cur);
                            fresh.name = name;
                            fresh.auto = true;
                            *p = fresh;
                        }
                        if ui.small_button("按V100默认重算").clicked() {
                            let name = p.name.clone();
                            let mut fresh = recommend_profile(&mentry, c_v, v_v, t_v, true);
                            fresh.name = name;
                            fresh.auto = false;
                            *p = fresh;
                        }
                    });
                    if !p.note.is_empty() {
                        ui.label(egui::RichText::new(format!("分析: {}", p.note)).color(c_info()));
                    }

                    ui.add_space(4.0);
                    egui::Grid::new("profile_grid")
                        .num_columns(4)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("ctx 上下文");
                            let mut v = p.ctx as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut v).range(512..=262144).speed(256.0)).changed() {
                                p.ctx = v as u32;
                            }
                            ui.label("ngl 层数");
                            let mut g = p.ngl as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut g).range(0..=999)).changed() {
                                p.ngl = g as u16;
                            }
                            ui.end_row();

                            ui.label("batch");
                            let mut b = p.batch as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut b).range(64..=8192).speed(64.0)).changed() {
                                p.batch = b as u32;
                            }
                            ui.label("ubatch");
                            let mut ub = p.ubatch as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut ub).range(64..=8192).speed(64.0)).changed() {
                                p.ubatch = ub as u32;
                            }
                            ui.end_row();

                            ui.label("线程数");
                            let mut t = p.threads as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut t).range(1..=256)).changed() {
                                p.threads = t as u16;
                            }
                            ui.label("KV 量化");
                            egui::ComboBox::from_id_salt("p_kv")
                                .selected_text(if p.kv.is_empty() { "f16".to_string() } else { p.kv.clone() })
                                .width(100.0)
                                .show_ui(ui, |ui| {
                                    for k in ["f16", "q8_0", "q4_0"] {
                                        ui.selectable_value(&mut p.kv, k.to_string(), k);
                                    }
                                });
                            ui.end_row();

                            ui.label("切分模式");
                            egui::ComboBox::from_id_salt("p_split")
                                .selected_text(p.split.clone())
                                .width(100.0)
                                .show_ui(ui, |ui| {
                                    for k in ["layer", "row", "group"] {
                                        ui.selectable_value(&mut p.split, k.to_string(), k);
                                    }
                                });
                            ui.label("设备分组");
                            let mut s = p.groups.clone();
                            if ui.add_sized([100.0, 22.0], egui::TextEdit::singleline(&mut s)).changed() {
                                p.groups = s;
                            }
                            ui.end_row();

                            ui.label("投机解码");
                            egui::ComboBox::from_id_salt("p_spec")
                                .selected_text(if p.spec_type.is_empty() { "关闭".to_string() } else { p.spec_type.clone() })
                                .width(100.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.spec_type, String::new(), "关闭");
                                    for k in ["draft-mtp", "draft-eagle3", "draft-simple"] {
                                        ui.selectable_value(&mut p.spec_type, k.to_string(), k);
                                    }
                                });
                            ui.label("n_max");
                            let mut n = p.spec_n_max as i32;
                            if ui.add_sized([100.0, 22.0], egui::DragValue::new(&mut n).range(0..=16)).changed() {
                                p.spec_n_max = n as u16;
                            }
                            ui.end_row();
                        });

                    ui.add_space(4.0);
                    if mentry.mmproj.is_none() {
                        p.use_mmproj = false;
                    }
                    let mut mm = p.use_mmproj;
                    if ui
                        .add_enabled(
                            mentry.mmproj.is_some(),
                            egui::Checkbox::new(&mut mm, "加载视觉模块 (mmproj)"),
                        )
                        .changed()
                    {
                        p.use_mmproj = mm;
                    }
                    let mut rs = p.reasoning;
                    if ui.checkbox(&mut rs, "输出思考内容 (reasoning)").changed() {
                        p.reasoning = rs;
                    }
                    let mut s = p.note.clone();
                    ui.horizontal(|ui| {
                        ui.add_sized([110.0, 22.0], egui::Label::new("备注"));
                        if ui.add_sized([ui.available_width().max(120.0), 22.0], egui::TextEdit::singleline(&mut s)).changed() {
                            p.note = s;
                        }
                    });
                });
            });
                    });
            });
        });
    if !open {
        app.show_editor = false;
    }
}
fn deploy_softgl(base: &Path) {
    let src = base.join("softgl");
    if !src.is_dir() {
        return;
    }
    for name in ["libgallium_wgl.dll", "opengl32.dll"] {
        let s = src.join(name);
        let d = base.join(name);
        if s.exists() && !d.exists() {
            let _ = std::fs::copy(&s, &d);
        }
    }
}

static LOG_LOCK: Mutex<()> = Mutex::new(());

fn append_log(path: &Path, text: &str) {
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", text);
    }
}

fn write_log(base: &Path, text: &str) {
    let dir = base.join("log");
    let _ = std::fs::create_dir_all(&dir);
    append_log(&dir.join("app.log"), &format!("[{}] {}", now_stamp(), text));
}

fn run_native(base: &Path, renderer: eframe::Renderer) -> Result<(), String> {
    let cfg = load_config(base);
    let mut vb = egui::ViewportBuilder::default()
        .with_min_inner_size([980.0, 620.0])
        .with_title("AI 推理服务平台 - llama.cpp 多模型管理");
    if let (Some(w), Some(h)) = (cfg.win_w, cfg.win_h) {
        vb = vb.with_inner_size([w, h]);
    } else {
        vb = vb.with_inner_size([1280.0, 820.0]);
    }
    if let (Some(x), Some(y)) = (cfg.win_x, cfg.win_y) {
        vb = vb.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        renderer,
        viewport: vb,
        ..Default::default()
    };
    eframe::run_native(
        "ai-platform",
        options,
        Box::new(move |cc| {
            let app = App::new(base.to_path_buf());
            setup_fonts(&cc.egui_ctx);
            Ok::<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>>(Box::new(app))
        }),
    )
    .map_err(|e| format!("{e}"))
}

fn main() {
    let base = exe_dir();
    let cfg = load_config(&base);
    let _ = std::fs::create_dir_all(&cfg.log_dir);
    write_log(&base, "程序启动");
    std::panic::set_hook(Box::new(|info| {
        let b = exe_dir();
        write_log(&b, &format!("panic: {}", info));
    }));
    deploy_softgl(&base);
    let mut errs: Vec<String> = Vec::new();
    for (r, name) in [
        (eframe::Renderer::Wgpu, "wgpu"),
        (eframe::Renderer::Glow, "glow"),
    ] {
        match run_native(&base, r) {
            Ok(_) => return,
            Err(e) => {
                errs.push(format!("{}: {}", name, e));
                write_log(&base, &format!("渲染后端 {} 失败: {}", name, e));
            }
        }
    }
    write_log(&base, &format!("全部渲染后端失败: {:?}", errs));
    std::process::exit(1);
}
#[cfg(test)]
mod tests {
    use super::*;

    fn mk(name: &str, size_mb: f64, mmproj_mb: f64) -> ModelEntry {
        ModelEntry {
            name: name.to_string(),
            dir: String::new(),
            path: PathBuf::from(format!("{}.gguf", name)),
            size_mb,
            shards: 1,
            mmproj: if mmproj_mb > 0.0 {
                Some(PathBuf::from("mmproj-F16.gguf"))
            } else {
                None
            },
            mmproj_mb,
            params_b: parse_params_b(name),
            quant: parse_quant(name),
            kind: detect_kind(name),
        }
    }

    #[test]
    fn gguf_meta_dims() {
        let dir = Path::new("C:\\AI\\model\\qwen4-35B-A3B");
        let mm = dir.join("mmproj-F16.gguf");
        let mdl = dir.join("Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf");
        if !mm.exists() || !mdl.exists() {
            return;
        }
        let text = gguf_meta_u64(&mdl, "embedding_length").expect("text embedding_length");
        let proj = gguf_meta_u64(&mm, "projection_dim").expect("mmproj projection_dim");
        println!("text n_embd = {text}, mmproj projection_dim = {proj}");
        assert!(text > 0 && proj > 0);
        assert_eq!(pick_mmproj(&[mm.clone()], &mdl, dir), Some(mm));
    }

    #[test]
    fn detect_gpu_values() {
        let one = |i: u32| GpuInfo {
            index: i,
            name: "Tesla V100-SXM2-16GB".to_string(),
            cc: "7.0".to_string(),
            util: 0.0,
            mem_used: 0.0,
            mem_total: 16384.0,
            temp: 0.0,
            power: 0.0,
        };
        assert_eq!(detected_gpu(&[one(0), one(1)], 1, 16), (2, 16, true));
        assert_eq!(detected_gpu(&[], 4, 24), (4, 24, false));
        assert!(cuda_ok(&[one(0)]));
        let mut old = one(0);
        old.cc = "6.1".to_string();
        old.name = "NVIDIA GeForce GTX 1050 Ti".to_string();
        assert!(cuda_ok(&[old.clone()]));
        assert_eq!(cc_of(&old), (6, 1));
        let mut bad = one(0);
        bad.cc = "6.0".to_string();
        assert!(!cuda_ok(&[bad.clone()]));
        let mut hopper = one(0);
        hopper.cc = "9.0".to_string();
        assert!(cuda_ok(&[hopper.clone()]));
        let mut blackwell = one(0);
        blackwell.cc = "12.0".to_string();
        assert!(!cuda_ok(&[blackwell]));
        let cfg = default_config();
        assert_eq!(cfg.backend, "auto");
        assert!(server_exe(&cfg).ends_with("llama-server.exe"));
        assert_eq!(cfg.llama_dir, "C:\\AI\\llama-cuda");
        assert!(backend_use_cuda(&cfg, &[one(0)]));
        assert!(!backend_use_cuda(&cfg, &[bad]));
        let mut cpu_cfg = cfg.clone();
        cpu_cfg.backend = "cpu".to_string();
        assert!(!backend_use_cuda(&cpu_cfg, &[one(0)]));
        cpu_cfg.backend = "cuda".to_string();
        assert!(backend_use_cuda(&cpu_cfg, &[]));
    }

    #[test]
    fn backend_switch_args() {
        let mut cfg = default_config();
        let m = mk("Qwen3.5-4B-Q4_K_M", 2614.0, 0.0);
        let gpu = build_args_for(&cfg, &m, 18080, true);
        assert!(gpu.iter().any(|a| a == "-ngl"));
        assert!(!gpu.iter().any(|a| a == "--device"));
        let cpu = build_args_for(&cfg, &m, 18080, false);
        let pos = cpu.iter().position(|a| a == "--device").expect("--device");
        assert_eq!(cpu[pos + 1], "none");
        let ngl = cpu.iter().position(|a| a == "-ngl").expect("-ngl");
        assert_eq!(cpu[ngl + 1], "0");
        cfg.backend = "cpu".to_string();
        assert!(!backend_use_cuda(&cfg, &[]));
    }

    #[test]
    fn cpu_fallback_profile() {
        let m = mk("Qwen3.5-4B-Q4_K_M", 2614.0, 0.0);
        let p = recommend_profile(&m, 1, 16, 20, false);
        assert_eq!(p.ngl, 0);
        assert_eq!(p.split, "none");
        assert!(p.groups.is_empty());
        assert_eq!(p.spec_type, "");
        assert!(p.ctx >= 2048);
        assert!(p.ctx <= 32768);
        println!("纯CPU 4B: ngl={} ctx={} b={} ub={} kv={} note={}", p.ngl, p.ctx, p.batch, p.ubatch, p.kv, p.note);
    }

    #[test]
    fn recommend_many_cards() {
        let m = mk("Qwen4-35B-A3B-UD-Q4_K_XL", 35419.0, 800.0);
        for n in [1u16, 2, 3, 4, 5, 6, 8, 12, 16, 32, 64, 200] {
            let p = recommend_profile(&m, n, 16, 20, true);
            assert!(p.ctx >= 2048);
            assert!(p.batch >= 512);
            assert!(p.ubatch <= p.batch);
            assert!(p.ngl >= 1);
            println!(
                "{}卡: ngl={} ctx={} b={} ub={} split={} groups={}",
                n, p.ngl, p.ctx, p.batch, p.ubatch, p.split, p.groups
            );
        }
        let p32 = recommend_profile(&m, 1, 32, 0, true);
        assert!(p32.threads >= 1);
        println!("1卡32GB: ngl={} ctx={} threads={}", p32.ngl, p32.ctx, p32.threads);
    }

    #[test]
    fn parse_shipped_ini() {
        let cfg = load_config(Path::new("."));
        assert_eq!(cfg.vram_gb, 16);
        assert_eq!(cfg.v100_vram_gb, 16);
        assert!(cfg.v100_count >= 1);
        assert!(cfg.v100_threads >= 1);
        assert_eq!(cfg.port, 18080);
        assert_eq!(cfg.profiles.len(), 4);
        for n in [
            "Qwen4-35B-A3B-UD-Q4_K_XL",
            "Qwen3.5-9B-C3SM-SDM-Agentic-Coder-Q5_K_M",
            "Qwen3.5-4B-Q4_K_M",
            "bge-m3-Q8_0",
        ] {
            let p = cfg
                .profiles
                .iter()
                .find(|x| x.name == n)
                .unwrap_or_else(|| panic!("缺少模型配置段: {n}"));
            println!("{}: auto={} ngl={} ctx={} kv={} spec={}", p.name, p.auto, p.ngl, p.ctx, p.kv, p.spec_type);
            assert!(p.ctx >= 2048);
        }
    }

    #[test]
    fn params_and_quant() {
        assert_eq!(parse_params_b("Qwen4-35B-A3B-UD-Q4_K_XL"), 35.0);
        assert_eq!(parse_params_b("Qwen3.5-9B-C3SM-SDM-Agentic-Coder-Q5_K_M"), 9.0);
        assert_eq!(parse_params_b("Qwen3.5-4B-Q4_K_M"), 4.0);
        assert_eq!(parse_params_b("bge-m3-Q8_0"), 0.0);
        assert_eq!(parse_quant("Qwen4-35B-A3B-UD-Q4_K_XL"), "Q4_K_XL");
        assert_eq!(parse_quant("Qwen3.5-9B-Q5_K_M"), "Q5_K_M");
        assert!(is_moe("Qwen4-35B-A3B"));
        assert!(!is_moe("Qwen3.5-9B"));
        assert_eq!(detect_kind("bge-m3-Q8_0"), ModelKind::Embed);
        assert_eq!(detect_kind("Qwen4-35B-A3B"), ModelKind::Chat);
    }

    #[test]
    fn recommend_all_cards() {
        let qwen4 = mk("Qwen4-35B-A3B-UD-Q4_K_XL", 34560.6, 857.6);
        for c in [1u16, 2, 3, 4, 6] {
            let p = recommend_profile(&qwen4, c, 16, 20, true);
            println!(
                "Qwen4-35B-A3B {}卡: ngl={} ctx={} batch={} ub={} split={} groups={} kv={} spec={}/{}",
                c, p.ngl, p.ctx, p.batch, p.ubatch, p.split, p.groups, p.kv, p.spec_type, p.spec_n_max
            );
            println!("  note: {}", p.note);
            assert!(p.ctx >= 2048 && p.ctx <= 262144);
            assert!(p.batch >= 512);
        }
        let coder = mk("Qwen3.5-9B-C3SM-SDM-Agentic-Coder-Q5_K_M", 6168.4, 0.0);
        let p = recommend_profile(&coder, 1, 16, 20, true);
        println!("Qwen3.5-9B 1卡: ngl={} ctx={} batch={} split={}", p.ngl, p.ctx, p.batch, p.split);
        let small = mk("Qwen3.5-4B-Q4_K_M", 2614.0, 0.0);
        let p2 = recommend_profile(&small, 1, 16, 20, true);
        println!("Qwen3.5-4B 1卡: ngl={} ctx={} batch={}", p2.ngl, p2.ctx, p2.batch);
        let emb = mk("bge-m3-Q8_0", 605.2, 0.0);
        let p3 = recommend_profile(&emb, 1, 16, 20, true);
        println!("bge-m3 1卡: ngl={} ctx={} batch={} spec={}", p3.ngl, p3.ctx, p3.batch, p3.spec_type);
        assert_eq!(p3.spec_type, "");
    }
}