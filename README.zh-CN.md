# WireBench

[日本語](README.md) | [English](README.en.md) | 简体中文

基于 **Rust + GPUI** 构建的 Windows 高速原生 **Serial / TCP / VISA** 通信监控与仪器测试工作台。

在单个轻量级桌面应用中统一管理串口设备（COM 端口）、TCP 套接字以及 NI-VISA / Keysight IO Libraries 等仪器（SCPI / VISA），以最少的鼠标移动和键盘操作完成从命令发送到日志分析的整个流程。

![WireBench Dark Theme](docs/images/wirebench-dark.png)

<details>
<summary>浅色主题（Light Theme）截图</summary>

![WireBench Light Theme](docs/images/wirebench-light.png)

</details>

---

## 主要功能

### 1. Serial（串口通信）
- 通过 Windows SetupAPI（`SetupDiGetClassDevsW`）自动检测 COM 端口号与友好设备名称（例如：`COM3 — Silicon Labs CP210x...`），并按编号顺序排序显示。
- 支持配置波特率（`1200`–`921600` bps）、数据位（`5/6/7/8`）、校验位（`None/Odd/Even`）、停止位（`1/2`）和流控（`None` / `XON/XOFF` / `RTS/CTS`）。
- 连接状态下支持实时切换 **DTR / RTS** 控制线（启用硬件流控时自动保护 RTS）。

### 2. TCP 客户端
- 通过主机名/IP 地址与端口号进行带超时的异步连接（不阻塞 UI 线程）。
- 启用 `TCP_NODELAY` 实现低延迟收发，并配备后台接收循环。

### 3. VISA（与版本无关的动态原生 DLL 加载器 + 内置模拟器）
- **无需静态链接、与版本无关**：构建时不需要 VISA SDK 或 `.lib`；运行时通过 `libloading` 动态加载原生 `visa64.dll` 的 C API 符号（`viOpenDefaultRM` / `viFindRsrc` / `viOpen` / `viWrite` / `viRead` 等）。
- **DLL 搜索优先级**：
  1. 用户在 UI（`Select DLL...`）或配置中指定的自定义 DLL 路径
  2. `%SYSTEMROOT%\System32\visa64.dll`（IVI Shared Components 标准位置）
  3. Windows 注册表（`HKLM\SOFTWARE\IVI Foundation\VISA`、NI-VISA、Keysight / Agilent IO Libraries Suite）以及标准 IVI / 厂商路径（NI / Keysight / R&S 等）
  4. 操作系统默认 DLL 搜索路径（`visa64.dll`）
- **未安装驱动也能安全启动**：即使电脑未安装 VISA 驱动，也能无崩溃正常启动；可切换至内置的 **Mock VISA 模拟器（`Mock Sim`）**，测试 `*IDN?` / `*RST` / `*OPC?` / `SYST:ERR?` / `MEAS:VOLT:DC?` / `MEAS:CURR:DC?` 以及超时和错误响应。
- **安全的仪器会话控制**：连接后不自动读取；支持在发送查询（`?`）后切换自动读取、手动 `Read`、通过 `*IDN? Check` 识别设备型号以及调整超时时间（`500`–`10000 ms`）。

### 4. 高效工作台 UI、日志检查器与快捷键（v0.3.0）
- **连接配置文件（Profiles）**：将 Serial / TCP / VISA 连接参数、协议选项与自定义预设保存为命名配置，在顶部标题栏一键切换。
- **自定义命令预设与 `;;` 多命令序列**：在顶部 `Macros:` 栏中自由添加、编辑或删除快捷预设，支持使用 `;;` 分隔符与 `WAIT <ms>` 编写多步顺序命令（例如 `*CLS ;; WAIT 150 ;; MEAS:VOLT:DC?`）。
- **日志检查器与 `Δt` 相对时间戳**：点击任意日志行即可在底部打开检查器，查看完整负载与字节数，并支持 `Copy Payload`、`Copy Line`、`To Composer` 一键复用；工具栏支持切换 `Δt` 帧间耗时显示。
- **键盘快捷键**：
  - `Enter`（发送）、`↑` / `↓`（发送历史，最多 100 条）、`F5`（连接 / 断开）、`Space`（绘图暂停 / 恢复）
  - `Ctrl+1` / `Ctrl+2` / `Ctrl+3`（切换 `Log` / `Plot` / `Split`）、`Ctrl+B`（折叠侧边栏）、`Ctrl+F`（聚焦搜索框）、`Ctrl+L`（清空日志）、`Ctrl+S`（保存日志）、`Esc`（关闭弹窗、检查器或清除游标）
- **协议与显示功能**：
  - 字符编码：`UTF-8` / `ASCII` / `Shift-JIS`
  - 显示/发送模式：`Text` / `Hex`（支持混用 `[STX]`、`[0xFF]` 等控制码令牌发送）
  - RX 分隔符：`None` / `Auto` / `CR` / `LF` / `CRLF`（支持拆包重组、超时刷新以及 `[CRLF]` 等分隔符标签显示）
  - TX 分隔符：`None` / `CR` / `LF` / `CRLF`
- **高速日志查看器**：虚拟滚动（`uniform_list`）+ O(1) 环形缓冲区（上限 2,000 行 / 16 MiB）、`RX` / `TX` / `SYS` / `ERR` 过滤、增量搜索、自动滚动、异步保存文件（`Save`）以及收发字节计数器（点击重置）。
- **主题与配置持久化**：一键切换 Dark / Light 主题；连接设置、配置文件、自定义预设、布局偏好及窗口位置/大小自动保存至 `%APPDATA%\WireBench\settings.json`。

### 5. 示波器级实时波形绘图仪、流式 CSV 记录与 Auto-Query 自动轮询（v0.2.0–v0.3.0）
- **按需启用波形绘图仪（`Log` | `Plot` | `Split`）**：通过标题栏或 `Ctrl+1/2/3` 一键切换视图（默认 `Log` 模式且未开启 CSV 时零解析/零渲染开销）。支持最多 16 通道 × 2,000 点 O(1) 环形缓冲区、可点击切换显示/隐藏的通道图例（最新值 / 最小值 / 最大值）以及 `Pause` / `Clear`。
- **示波器级分析功能（v0.3.0）**：
  - **缩放模式（`Auto` / `Norm` / `Stack`）**：支持共享 Y 轴（`Auto`）、分通道归一化（`Norm`）以及独立分道显示的 **Stacked 堆叠模式（`Stack`）**。
  - **时间窗口（`All` / `10s` / `30s` / `60s`）**：一键聚焦近期波形数据。
  - **Cursor A/B 差值测量与日志联动**：点击波形放置 **Cursor A**（自动跳转并高亮对应时刻的日志行），`Shift+Click` 放置 **Cursor B**，实时显示 `Δt`、等效频率（Hz）及各通道 `ΔY` 差值浮层。
  - **悬停检测**：鼠标悬停波形时显示十字准星与各通道瞬时数值提示。
- **多格式数值解析器**：自动识别 Arduino Plotter 格式（`temp:25.4, v:3.31` / `key=value`）、扁平 JSON 行（`{"temp": 25.4, "v": 3.31}`）、纯数值 CSV 以及 VISA 科学计数法（`+3.3012E+00` → `CH1` 等），安全忽略非数值文本、`NaN` 和 `Inf`。
- **流式 CSV 记录器（`REC CSV`）**：通过 `BufWriter` 流式写入 ISO-8601 时间戳、经过秒数及动态通道列，在停止、断开连接或关闭应用时确保安全刷新并关闭文件。
- **Auto-Query 自动轮询**：连接状态下按所选间隔（`200ms` / `500ms` / `1s` / `2s`）周期性发送当前输入区命令（如 `MEAS:VOLT:DC?`），避免与进行中的 VISA 查询重叠，并在断开或出错时自动停止。

![WireBench 实时波形绘图仪](docs/images/wirebench-plot-dark.png)

---

## 运行环境

- **操作系统**：Windows 10 / 11 (x64)
- **连接 VISA 实机时**：需要 NI-VISA / Keysight IO Libraries Suite / R&S VISA 等提供的 64 位 `visa64.dll`（未安装时 Serial / TCP / Mock VISA 仍可正常运行）
- **构建环境**：Rust 工具链（支持 Edition 2024，MSVC 目标 `x86_64-pc-windows-msvc`）以及 Windows SDK（资源编译器 `rc.exe`）

---

## 下载（Windows x64）

可从 [Releases](https://github.com/dekunocode/WireBench/releases) 下载 `wirebench.exe` 直接运行（免安装单文件可执行程序）。

---

## 构建、测试与运行

```powershell
# 运行单元测试
cargo test

# 静态检查（零警告要求）
cargo clippy --all-targets -- -D warnings

# 发布构建（已嵌入图标和版本信息）
cargo build --release

# 运行
.\target\release\wirebench.exe
```

---

## 项目结构

```text
├── resources/            # Win32 应用图标与版本信息 (.rc / .ico)
├── docs/images/          # README 截图 (Dark / Light)
└── src/
    ├── main.rs           # 应用启动、窗口恢复、退出时保存
    ├── settings.rs       # JSON 配置读写与多显示器边界校验
    ├── win32.rs          # Win32 HWND 提取（原生对话框父窗口联动）
    ├── plot/             # 数值解析器、O(1) 环形缓冲区、流式 CSV 记录器与轮询控制
    ├── protocol/         # 分隔符重组、控制码/Hex 解析器、SCPI 判定、日志存储
    ├── transport/        # Serial / TCP / VISA（动态 DLL 加载器与 Mock 后端）
    └── ui/               # GPUI 主界面、波形绘图仪、自定义 TextInput、Dark/Light 主题
```

---

## 许可证

本项目基于 **MIT License** 开源 — Copyright (c) 2026 deku。详情请参阅 [LICENSE](LICENSE)。
