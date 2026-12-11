# AI 推理服务平台

<img src="assets/app-icon.png" alt="ai-platform" width="96" align="right" />

![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-2021-E43717?style=flat-square&logo=rust)
![UI](https://img.shields.io/badge/UI-egui%200.29-1f6feb?style=flat-square)
![Backend](https://img.shields.io/badge/backend-llama.cpp-3d7a3d?style=flat-square)

一个面向 Windows 的 **llama.cpp 多模型图形化管理平台**。程序自动扫描本地 GGUF 大模型，按实际显卡数量与单卡显存自动推算推理参数，一键拉起 `llama-server`，并提供多实例标签页、实时日志、端口探测、GPU 监控与 OpenAI 兼容服务。

> 单文件实现（`src/main.rs`，约 3900 行），无 Web 依赖、无后台服务，双击 exe 即可使用。

---

## 目录

- [项目特性](#项目特性)
- [系统架构](#系统架构)
- [运行环境](#运行环境)
- [快速开始](#快速开始)
- [操作手册（图文）](#操作手册图文)
- [配置文件说明](#配置文件说明)
- [自动参数推荐算法](#自动参数推荐算法)
- [llama-server 参数映射](#llama-server-参数映射)
- [服务调用示例](#服务调用示例)
- [日志与监控](#日志与监控)
- [常见问题](#常见问题)
- [开发与测试](#开发与测试)

---

## 项目特性

| 特性 | 说明 |
| --- | --- |
| 模型自动扫描 | 递归扫描 `model_dir` 下全部 `.gguf`，自动合并 `-00001-of-00002` 分片，自动关联同目录 `mmproj*.gguf` 视觉模块 |
| 模型信息解析 | 从文件名解析参数量（如 `35B`、`9B`）、量化类型（`Q4_K_XL`、`Q8_0` 等）、MoE 结构（如 `A3B`）、模型用途（对话 / 嵌入重排） |
| 参数自动推荐 | 按「显卡数量 × 单卡显存」推算可用显存，动态计算 `ngl`、`ctx`、`batch`、`ubatch`、KV 量化、切分模式，并给出分析备注 |
| 双套推荐基准 | 「当前显卡推荐配置」与「V100 默认配置」两个页签，可一键应用、按检测值重算、批量重算全部模型 |
| CUDA / CPU 自适应 | `auto` 模式自动识别显卡算力：支持（SM6.1~SM9.0）则 GPU 推理，否则回退纯 CPU（`ngl=0 --device none`） |
| 多实例管理 | 每个模型独立标签页，独立端口、独立进程、独立日志，支持启动 / 停止 / 重启 / 关闭 |
| 端口模式 | `auto` 每实例端口递增（`port + 序号`）；`fixed` 多实例共用同一端口（单实例运行） |
| 实时监控 | 每 3 秒采样 `nvidia-smi`（利用率 / 显存 / 温度 / 功耗 / 算力）；按 `interval_secs` 探测 `/health` 并抓取 `/metrics` |
| 进程守护 | 启动后最多等待 180 秒端口就绪；连续 3 次探测离线判定服务退出并自动更新状态 |
| 可视化日志 | stdout / stderr 实时流式输出并着色，自动滚动、可清空、落盘到独立日志文件 |
| 参数配置面板 | 全局路径 / 端口 / 监控设置 + 每个模型独立参数编辑，保存后写入 `config.ini` |
| 窗口状态记忆 | 自动保存窗口位置与尺寸，并做多显示器越界保护 |
| 中文字体自适配 | 自动加载系统 `msyh.ttc` / `simhei.ttf` / `simsun.ttc` 等字体 |
| 渲染后端回退 | 优先 `wgpu`，失败自动回退 `glow`；支持部署软件渲染 DLL（`softgl`） |

---

## 系统架构

```mermaid
flowchart LR
    subgraph UI["egui 主线程（单窗口）"]
        A["左侧：模型列表<br/>扫描 / 打开标签页"]
        B["中央：实例面板<br/>启动 / 停止 / 日志 / GPU"]
        C["弹出窗口：参数配置"]
    end

    A --> D["命令分发 handle_cmd"]
    C --> D
    B --> D

    D -->|"保存"| E["config.ini"]
    D -->|"spawn"| F["llama-server.exe<br/>每实例一个进程"]
    D -->|"taskkill"| F

    F -->|"stdout / stderr"| G["日志管线<br/>内存 + 落盘"]
    F -->|"/health /metrics"| H["HTTP 探测"]

    I["nvidia-smi<br/>每 3 秒采样"] --> J["GPU 信息"]
    H --> J
    G --> B
    J --> B
    E --> A
```

**线程模型**：UI 主线程只负责渲染；模型扫描、GPU 采样、进程启动与端口探测均通过 `std::thread` + `mpsc` 通道回传消息（`Msg`），界面侧统一在 `pump()` 中消费，避免阻塞。

**启动流程**：

```mermaid
flowchart TD
    S["双击 ai-platform.exe"] --> T["读取同目录 config.ini<br/>缺失则生成默认配置"]
    T --> U["部署 softgl 渲染 DLL（如存在）"]
    U --> V["递归扫描 model_dir 下 .gguf"]
    V --> W["为每个模型生成/刷新推荐参数"]
    W --> X["选择渲染后端 wgpu → glow"]
    X --> Y["进入主界面"]
```

---

## 运行环境

| 项目 | 要求 |
| --- | --- |
| 操作系统 | Windows 10 / 11（依赖 `nvidia-smi`、`taskkill`、`netstat`、`powershell`） |
| 显卡 | 可选。NVIDIA 算力 6.1 ~ 9.0 可启用 CUDA；否则自动纯 CPU 推理 |
| llama.cpp | 需准备 `llama-server.exe`（通用构建：同一套运行时同时支持 CUDA 与纯 CPU） |
| 模型 | `.gguf` 格式；分片模型按 `xxx-00001-of-00002.gguf` 命名即可自动合并 |
| 构建工具 | Rust 工具链（edition 2021）+ MSVC 目标；`build.bat` 依赖上级目录的 `toolchain-env.bat` |

**运行时目录布局**（默认，可在配置中修改）：

```text
C:\AI\
├─ bin\                     # 打包输出目录 out_dir
│  ├─ ai-platform.exe
│  ├─ config.ini
│  ├─ softgl\               # 软件渲染依赖（libgallium_wgl.dll / opengl32.dll）
│  └─ log\                  # app.log、model-<id>-<时间戳>.log
├─ llama-cuda\              # llama_dir
│  └─ llama-server.exe
└─ model\                   # model_dir
   ├─ Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf
   ├─ Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf
   └─ mmproj-F16.gguf
```

---

## 快速开始

### 1. 准备模型与推理运行时

将 `llama-server.exe` 放入 `C:\AI\llama-cuda\`（或改配置中的 `llama_dir`），把 GGUF 模型放入 `C:\AI\model\`（或改 `model_dir`）。

### 2. 构建

```powershell
# 在项目根目录执行（需先准备好上级目录的 toolchain-env.bat）
.\build.bat
```

`build.bat` 的六个步骤：

| 步骤 | 动作 |
| --- | --- |
| 1 | `cargo build --release --offline`，离线失败自动联网重试 |
| 2 | 复制 `ai-platform.exe` 到输出目录 `C:\AI\bin` |
| 3 | 同步 `config.ini`（**已存在则保留现场参数，不覆盖**） |
| 4 | 复制 `..\runtime\softgl\*.dll` 到 `softgl\`（可选软件渲染） |
| 5 | 检查 `llama-server.exe` 是否存在并提示 |
| 6 | 通过 `set-exe-icon.ps1` 把 `assets\app-icon.png` 注入为 exe 图标 |

也可以直接开发运行：

```powershell
cargo run --release
```

### 3. 首次启动

双击 `C:\AI\bin\ai-platform.exe`。程序会自动生成默认 `config.ini`、扫描模型目录、为每个模型写入推荐参数，并在底部状态栏提示「首次扫描发现 N 个新模型，已自动生成推荐配置」。

---

## 操作手册（图文）

### 主界面布局

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ 文件   模型   配置   端口模式          基端口 18080 | 模式 auto | 显卡 1 张                │
├─────────────────────────────┬────────────────────────────────────────────────────────────┤
│ AI 大模型列表    [刷新列表] │ ○ Qwen3.5-4B-Q4_K_M :18080   ● Qwen4-35B-A3B... :18081      │
│ 目录: C:\AI\model 发现4个模型│────────────────────────────────────────────────────────────│
│ ┌─────────────────────────┐ │ Qwen4-35B-A3B-UD-Q4_K_XL     2 分片   33.78 GB              │
│ │ ●运行 ●端口 Qwen4-35B…  │ │ [启动] [停止] [重启] [模型校验] [参数预览] [状态查询]        │
│ │ 大小33.78GB 分片2 目录…  │ │ [实时监控] [关闭标签页]                                     │
│ │ [打开标签页][打开并启动] │ │ 服务端口 [18080] [换空闲端口]  auto 模式: 每实例端口递增     │
│ └─────────────────────────┘ │ 运行状态 已停止 │ 端口监听 离线                                │
│ ┌─────────────────────────┐ │ 服务地址 http://127.0.0.1:18080 │ 启动时间 -                   │
│ │ ○运行 ○端口 Qwen3.5-4B… │ │ 自动 推荐参数 (1 卡 x 16GB): ngl 17 | ctx 32768 | …          │
│ │ 大小2.55GB 分片1 目录…   │ │ 分析: MoE | Q4_K_XL 权重 34.59 GB | 1x16GB 可用 14.83 GB …   │
│ │ [打开标签页][打开并启动] │ │ GPU 状态 (采样 12:00:05)   #0 Tesla V100-SXM2-16GB …        │
│ └─────────────────────────┘ │ 推理后端: CUDA (auto 模式, 算力 7.0) | 运行时 …              │
│                             │ 运行日志 [自动滚动] [清空日志] [打开日志目录]                │
│                             │ 12:00:01 启动 llama-server, 端口 18081 (日志: …)             │
├─────────────────────────────┴────────────────────────────────────────────────────────────┤
│ 就绪                                                           GPU 采样 12:00:05          │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

界面由三部分组成：**左侧模型列表**（全局视角）、**中央实例标签页**（单个模型的操作台）、**底部状态栏**（通知与 GPU 采样时间）。

### 步骤 1：设置路径与扫描模型

1. 打开菜单 **配置 → 参数配置面板**。
2. 在「全局设置」中填写 **llama 目录**、**模型目录**（可点「浏览」选择文件夹）。
3. 选择 **推理后端**：`auto`（推荐）/ `cuda`（强制 GPU）/ `cpu`（强制纯 CPU）。
4. 保存并应用后，程序自动重新扫描模型目录。

> 扫描会递归遍历子目录；分片模型只在 `part=1` 时生成一条记录，并把同组所有分片体积累加。

### 步骤 2：打开模型标签页

在左侧列表中选择模型，点击 **打开标签页**（仅打开）或 **打开并启动**（打开后立即拉起服务）。

- 同一模型重复点击不会新建标签页，而是切换到已有标签页。
- 标签页端口按 `基端口 + 标签页序号` 自动分配（`auto` 模式）。

### 步骤 3：查看与调整推荐参数

实例面板中的参数行显示当前生效配置，例如：

```text
自动 推荐参数 (1 卡 x 16GB): ngl 17 | ctx 32768 | batch 1024 | ubatch 1024 | split layer | threads 20 | kv q8_0
分析: MoE | Q4_K_XL 权重 34.59 GB | 1x16GB 可用 14.83 GB | ngl=17/48 | ctx=32768 | kv=q8_0
```

需要手工调整时，进入 **参数配置面板**：

1. 左侧选择目标模型（列表前缀 `[自动]` / `[手动]` 表示参数来源）。
2. 切到 **当前显卡推荐配置** 页签，可点「用检测值」把卡数/显存填入基准。
3. 点「应用此配置为当前模型」；或切到 **V100默认配置** 页签应用 V100 基准（单卡 16 GB，可改 32 GB）。
4. 在「当前生效配置」区直接编辑 `ctx / ngl / batch / ubatch / threads / kv / split / device_groups / 投机解码`，取消勾选 `auto 自动推荐` 后即为手动值。
5. 底部 **保存并应用** 写入 `config.ini`。

批量操作按钮：

| 按钮 | 作用 |
| --- | --- |
| 全部按当前显卡重算 | 所有模型参数按检测到的卡数 × 显存重算，并标记为 `自动` |
| 全部按V100默认重算 | 所有模型按 V100 基准重算，并标记为 `手动` |
| 按当前显卡重算 / 按V100默认重算 | 仅重算当前选中模型 |

### 步骤 4：启动与生命周期管理

| 按钮 | 行为 |
| --- | --- |
| 启动 | 校验端口占用 → 生成参数 → 后台拉起 `llama-server.exe`，等待端口监听（最长 180 秒） |
| 停止 | 通过 PID（或按端口反查 `netstat`）执行 `taskkill /F /T /PID`，并等待端口释放 |
| 重启 | 先停止，等待端口下线（最长 20 秒），再自动启动 |
| 关闭标签页 | 若在运行则先停止，再移除标签页 |

启动前会做保护性检查：`llama-server.exe` 不存在、端口已被占用、`fixed` 模式下同端口已有运行实例时，均会在底部状态栏给出提示而不会启动。

### 步骤 5：模型校验、参数预览与状态查询

- **模型校验**：输出分片数、总体积、主文件大小与修改时间。
- **参数预览**：把即将执行的完整命令行写入日志，便于核对。
- **状态查询**：请求 `/health`，显示状态码与响应体前 200 字符，并刷新端口/PID。

### 步骤 6：实时监控与日志

- **实时监控**：立即触发一次探测，并开启日志自动滚动；此后按 `interval_secs` 周期探测 `/health` 与 `/metrics`。
- 日志区支持 **自动滚动**、**清空日志**、**打开日志目录**，并对 WARN/ERROR 行自动着色。
- 每个实例的日志同时落盘为 `log_dir\model-<id>-<时间戳>.log`。

### 步骤 7：端口模式切换

菜单 **端口模式** 提供两种：

- `auto: 每个实例独立端口`：第 N 个标签页使用 `基端口 + N`，可同时运行多个实例。
- `fixed: 全部共用同一端口`：所有标签页使用同一端口，**同一时刻只能运行一个实例**（程序会拦截冲突）。

单实例内也可点 **换空闲端口**，从基端口起向后寻找未被占用且未被其他实例使用的端口。

---

## 配置文件说明

`config.ini` 与 exe 同目录，UTF-8 编码，`#` 或 `;` 开头为注释。文件缺失时程序自动生成默认值；保存时按固定模板整体重写。

| 段 | 键 | 说明 |
| --- | --- | --- |
| `[paths]` | `llama_dir` | llama.cpp 运行目录（内含 `llama-server.exe`） |
| | `backend` | `auto` / `cuda` / `cpu` |
| | `model_dir` | 模型根目录，递归扫描 `.gguf` |
| | `shard1` `shard2` | 默认模型分片名（保留字段，实际以扫描结果为准） |
| | `mmproj` | 默认视觉模块文件名（保留字段，实际取模型同目录 `mmproj*.gguf`） |
| | `need1_mb` `need2_mb` | 分片预期大小 MB（保留字段） |
| `[server]` | `host` | 监听地址，默认 `127.0.0.1`（`0.0.0.0` 探测时自动转 `127.0.0.1`） |
| | `port` | 基端口，默认 `18080` |
| | `port_mode` | `auto` / `fixed` |
| `[gpu]` | `count` `vram_gb` `threads` | 当前显卡推荐基准（检测到 GPU 时卡数与显存自动刷新） |
| | `v100_count` `v100_vram_gb` `v100_threads` | V100 默认推荐基准 |
| | `ngl` | 全局默认卸载层数（保留字段，实际按模型推荐） |
| `[spec]` | `type` `n_max` | 投机解码默认值（保留字段，实际按模型 `spec_type`） |
| `[advanced]` | `kv` | KV 缓存量化：`f16` / `q8_0` / `q4_0` |
| | `reasoning` | 是否输出思考内容（默认值） |
| | `metrics` | 是否开启 `/metrics` |
| | `use_mmproj` | 是否加载视觉模块（默认值） |
| | `ctx` `batch` `ubatch` `split_mode` `device_groups` | 全局覆盖值（保留字段，实际按模型配置） |
| `[monitor]` | `interval_secs` | 监控采样间隔（秒），默认 5 |
| | `log_dir` | 日志目录，留空则用 exe 同目录 `log` |
| `[build]` | `out_dir` | 打包输出目录 |
| `[window]` | `x` `y` `w` `h` | 上次窗口位置与尺寸（逻辑点） |
| `[model:模型名]` | 见下 | 每个模型独立参数，扫描后自动生成 |

`[model:...]` 段字段：`auto`、`ctx`、`batch`、`ubatch`、`ngl`、`threads`、`kv`、`split_mode`、`device_groups`、`spec_type`、`spec_n_max`、`use_mmproj`、`reasoning`、`note`。

> `auto=on` 表示该模型参数由程序按显卡动态计算；手工改值后应置为 `auto=off`，否则下次扫描会被自动推荐覆盖。

---

## 自动参数推荐算法

以 `C = 显卡数`、`V = 单卡显存(GB)` 为例（GPU 模式）：

1. **可用显存**：`overhead = min(1000MB + V*2%, 3072MB)`，`usable = C × (V*1024 - overhead)`（下限 512 MB）。
2. **切分模式**：`C ≥ 4` 用 `group` 并按 `base,base(+1)` 自动分组；否则 `layer`。
3. **权重体积**：主模型体积 + 视觉模块体积。
4. **全部放显存**（权重 ≤ 92% 可用显存）：`ngl = 999`，剩余显存按 KV 占用反推 `ctx`（按参数量与卡数限制上限，范围 2048 ~ 262144，2048/4096 对齐）。
5. **部分卸载**（权重过大）：`ngl` 按层预算比例截断，剩余显存再分配给 KV 与上下文。
6. **KV 量化**：对话模型默认 `q8_0`；嵌入/重排模型固定 `f16`、`ctx=2048`、`batch=2048`、`ubatch=1024`，并关闭投机解码。
7. **纯 CPU 模式**：`ngl=0`、`split=none`、关闭投机解码，按参数量取 `ctx`（16K / 8K / 4K）与 `batch`（1024/512）。

层数估算（`est_layers`）依据参数量与是否 MoE 查表（如 35B MoE → 48 层）；KV 占用按 `2 × 层数 × 8 KV头 × 128 头维 × 每元素字节` 计算。

**CUDA 可用性判定**：任一显卡算力落在 `[6.1, 9.0]` 即认为可用（通用构建内嵌 SM6.1~SM8.9 SASS 与 SM8.9 PTX）；例如算力 12.0 的新卡在 `auto` 模式下会回退纯 CPU。

---

## llama-server 参数映射

| 界面参数 | 命令行 | 说明 |
| --- | --- | --- |
| 模型路径 | `-m <path>` | 分片模型传首个分片，llama.cpp 自动加载其余分片 |
| 监听地址 / 端口 | `--host` / `--port` | 每实例独立端口 |
| 线程数 | `-t` | CPU 线程 |
| 层数 | `-ngl` | GPU 模式为推荐值；CPU 模式为 `0` 并附加 `--device none` |
| 上下文 | `-c` | `ctx` |
| 批大小 | `-b` / `-ub` | `batch` / `ubatch` |
| 切分 | `--split-mode` / `--device-groups` | 仅 GPU 模式 |
| KV 量化 | `-ctk` / `-ctv` | 同时作用于 K 与 V |
| 视觉模块 | `--mmproj` | 模型目录存在 `mmproj*.gguf` 且开启时附加 |
| 指标 | `--metrics` | `metrics=on` 时附加 |
| 对话模型 | `--jinja` | 启用 Jinja 聊天模板 |
| 思考输出 | `--reasoning` | 开启时附加 |
| 投机解码 | `--spec-type` / `--spec-draft-n-max` | `spec_type` 非空时附加 |
| 嵌入模型 | `--embeddings` | 自动识别为嵌入/重排模型时附加 |
| 并发 | `-np 1` | 固定单并发，避免多实例端口冲突 |

---

## 服务调用示例

实例启动并就绪后，`llama-server` 原生提供 HTTP 接口（OpenAI 兼容）：

```powershell
# 健康检查（程序内部也用此接口判断就绪）
curl.exe http://127.0.0.1:18080/health

# 指标（metrics=on 时可用）
curl.exe http://127.0.0.1:18080/metrics

# 对话补全（OpenAI 兼容路径，模型名可任意，服务端忽略）
curl.exe http://127.0.0.1:18080/v1/chat/completions `
  -H "Content-Type: application/json" `
  -d '{\"messages\":[{\"role\":\"user\",\"content\":\"你好\"}],\"stream\":false}'

# 文本嵌入（bge-m3 等嵌入模型）
curl.exe http://127.0.0.1:18080/v1/embeddings `
  -H "Content-Type: application/json" `
  -d '{\"input\":\"hello world\"}'
```

---

## 日志与监控

| 日志 | 位置 | 内容 |
| --- | --- | --- |
| 应用日志 | `log\app.log`（exe 同目录） | 启动、字体加载、渲染后端回退、panic 记录 |
| 实例日志 | `log_dir\model-<id>-<时间戳>.log` | llama-server 的 stdout / stderr 全量输出 |

监控行为：

- GPU：每 3 秒执行 `nvidia-smi`，展示卡号、名称、算力、利用率、显存、温度、功耗；检测到硬件变化会自动刷新推荐参数并保存配置。
- 端口：按 `interval_secs` 探测 `/health`；连续 3 次离线即判定实例退出；若实例未运行但端口在线，会自动恢复为运行状态并接管监控。
- 日志内存上限 4000 行，超出丢弃最早记录。

---

## 常见问题

**1. 左侧提示「未发现模型」**
检查 `model_dir` 是否指向包含 `.gguf` 的目录（支持子目录），然后点「刷新列表」。`mmproj*.gguf` 会被识别为视觉模块而非独立模型。

**2. 启动提示「未找到 llama-server」**
确认 `llama_dir` 下存在 `llama-server.exe`；菜单 **文件 → 打开 llama 目录** 可直接定位。

**3. 提示「端口已被占用」**
点「换空闲端口」，或在 **配置 → 参数配置面板** 修改基端口；`fixed` 模式下同端口只能跑一个实例。

**4. 显示「未检测到 nvidia-smi 或 GPU」**
未安装 NVIDIA 驱动或显卡不在 PATH 中，此时 `auto` 会走纯 CPU 推理；也可显式设置 `backend=cpu`。

**5. 界面中文显示为方块**
程序会自动加载 `C:\Windows\Fonts` 下的 `msyh.ttc` / `simhei.ttf` / `simsun.ttc` 等字体，若系统精简过请安装微软雅黑。

**6. 界面无法启动 / 黑屏**
程序按 `wgpu → glow` 顺序回退渲染后端；仍失败时可把 `runtime\softgl` 下的 `libgallium_wgl.dll`、`opengl32.dll` 放到 exe 同目录（`build.bat` 会自动部署），详情见 `log\app.log`。

**7. 修改参数后重启又变回推荐值**
该模型 `auto=on`，下次扫描会重算。请在参数面板取消「auto 自动推荐」或把 INI 中 `auto` 改为 `off`。

**8. 首次运行后 `config.ini` 被覆盖**
正常现象：程序保存配置时按固定模板整体重写（保留已有值，仅刷新推荐参数与窗口位置）。

---

## 开发与测试

```powershell
# 构建（release 已开启 lto / strip / opt-level=s / panic=abort）
cargo build --release

# 单元测试
cargo test
```

测试覆盖：GPU 检测与算力判定、CUDA/CPU 参数差异、多卡推荐（1~200 卡）、模型名解析（参数量 / 量化 / MoE / 嵌入）、以及内置 `config.ini` 解析。

> 注意：`parse_shipped_ini` 用例会读取当前目录下的 `config.ini`，请在项目根目录且存在 `config.ini` 时运行测试。

**核心代码索引**（均在 `src/main.rs`）：

| 功能 | 位置 |
| --- | --- |
| 配置读写 | `load_config` / `config_to_ini` / `save_config` |
| 模型扫描与解析 | `scan_models` / `parse_params_b` / `parse_quant` / `detect_kind` / `is_moe` |
| 参数推荐 | `recommend_profile` / `recommend_cpu` / `est_layers` / `kv_mb_per_1k` |
| 命令行生成 | `build_args_for` / `args_text` |
| 进程与端口 | `stream_child` / `start_instance` / `stop_instance` / `wait_port` / `pid_by_port` |
| GPU 检测 | `gpu_query` / `cuda_ok` / `cuda_cc_ok` |
| 界面 | `instance_panel` / `editor_window` / `App::update` |
| 启动入口 | `main` / `run_native` |

---

## 许可证

本项目暂未声明开源许可证，如需二次分发请联系作者。