# Kytrix UI 引擎调研：BUI / Rune / Winc(CPUI) 三个新参考项目

> 状态：调研文档（**只读**；未改动任何生产代码，未提交 git；仓库深拷贝只在 `%TEMP%\ui-lib-research`）
> 基线：Kytrix `9e74dc0c`，数字口径见 `baseline.md`（1280×800 / DPR 1.0 / release+lto / 9800X3D + RTX 5080 / Windows 11）
> 输入：`.docs/perf-redesign/{baseline,design-options,research-*}.md`、Kytrix `crates/`（只读）、三个参考项目的源码/文档/基准（一手）
> 约束（所有者已定）：保留自研引擎并重写内部架构；应用层 API 允许破坏式重写；三端原生后端保留；60fps@4K 集显 + 120fps@1440p 独显；输入延迟 ≤16 ms；UI 首帧 ≤10 ms；不写注释、无兼容层

---

## 0. 结论先行（TL;DR）

**一句话**：这三个项目**没有任何一个在 Kytrix 最痛的指标上明显更好**，它们都比 Kytrix"更慢或一样慢"，但**各自握着 Kytrix 缺的一两块拼图**。Kytrix 缺的不是吞吐，是"**把失效约束到损伤区**"和"**共享文本排版**"。因此结论是**借鉴机制、采用极少数解耦组件、整体替换不成立**。

七条具体结论：

1. **整体替换全部不成立，且不是因为性能**：BUI 是 C 核心 + FFI + 无 Metal/Vulkan + a11y/IME 仅 Windows；Winc 是编辑器（无 a11y、无 parley 级文本栈）；Rune 是 pre-release（无 release、pin dev rev、需 patch 8 个 crate 含 `parley_engine`，会替换 Kytrix 自己的 parley 0.12）。
2. **Kytrix 的每节点吞吐其实领先**：Kytrix 全量重绘 10k 节点 = 1.51 ms（151 ns/节点，`baseline.md` §2.1）；Rune 自己的实测里"**什么都没变的 view 重跑**"5,283 节点 = 9.9 ms（**1.9 µs/节点**，`research/31`）。后者是前者的 12.6 倍。
3. **Kytrix 的内存也更省**：Kytrix 3.3–3.8 KB/节点（`baseline.md` §5.1）；Rune 实测 taffy 2.1 + 扁平节点 2.4 + `rune_motion` 3.3–3.5 ⇒ **≈8 KB/节点**（`research/31` §Heap）。
4. **Kytrix 已经有 damage，但 damage 只约束"呈现"、不约束"遍历"**：`render/damage.rs` 有 16 矩形 + 覆盖式合并 + 512 累积上限（`MAX_DAMAGE_RECTS=16`），但 paint 仍是 `rebuild_order_only` 全树 DFS + 每个被访问节点遍历全部子节点 ⇒ B1 的 O(Σ兄弟)。**真正缺的是 BUI 的 `reach` 子树几何裁剪**。
5. **最值得采用的三个机制**（§7.2 详述，按收益/成本排序）：
   - **M1** CPUI 式「逐节点 paint-entry 哈希 diff 生成 damage」+ BUI 式「`reach` 子树裁剪」⇒ 直接打 B1（单点修改帧 67–79% 是 paint walk）。
   - **M2** BUI 式「glyph-run / 排版对象按宽度×DPR×样式共享」+ 字形 quad 缓存 ⇒ 直接打 B2（5k 文本 92 ms/帧、82 MiB 分配/帧）。
   - **M3** Rune 式「isolated opacity：64 px 桶池化离屏 target + opaque 快路径 + α=0 不发射」⇒ 直接打 B5（组 α 必须离屏、Canvas 例外）。
6. **唯一"拿来即用"的组件只有两个**：`procwatch`（MIT，仅依赖 libc，计数分配器 + 每线程 CPU + footprint + 回环 JSON，正好补 B8 可观测性缺口）与 **`rune-taffy` 的 `LayoutStore` 思路**（MIT，且**上游 taffy 版本与 Kytrix 完全一致：0.15**）。两者都**未发布到 crates.io**（`procwatch` `publish = false`），只能 git rev 或 vendor。
7. **许可证不是障碍**：Kytrix 的 `LICENSE` 是 **GPL-3.0 全文**（`LICENSE:1`），因此 BUI（GPL-3.0-or-later）、Winc（GPL-3.0-or-later）、CPUI（Apache-2.0）、Rune（MIT）**全部兼容**。唯一要所有者确认的是 Kytrix 到底是 "GPL-3.0 only" 还是 "or later"（`Cargo.toml` 无 `license` 字段，见 §8 / Q1）。

---

## 1. 方法与证据等级

| 标记 | 含义 |
|---|---|
| 【一手】 | 直接读仓库源码/文档（`%TEMP%\ui-lib-research\{bui,rune,winc,cpui}`，`git clone --depth 1 --filter=blob:none` + sparse checkout） |
| 【官方声明】 | 项目 README/docs 自述的数字，**未独立复核** |
| 【官方实测】 | 项目自己仓库里的基准/研究报告，含方法、机器、脚本（比声明强，仍是自测） |
| 【第三方】 | 项目间互相比较的数字（如 CPUI 与 iced/GPUI 对比，脚本不在仓库里） |
| 【Kytrix 实测】 | `baseline.md` 在本机的数字 |
| 【算术】 | 由已核实常数推算，正文给算式 |
| 【推断】 | 工程判断，无直接数据；只用于排序 |

**三条纪律**：① 不跨机器直接比绝对毫秒；② 区分"整进程 CPU"、"单帧线程 CPU"、"离屏无 GPU"、"含呈现"；③ 单帧数字必须带场景规模与视口。

**本次抓取方式**：`web_fetch` 读被 fetch 代理挡掉了 `raw.githubusercontent.com`（404），改为 `git clone --depth 1 --filter=blob:none --no-checkout` + `git sparse-checkout` 只落盘需要的目录（三个 UI 仓库 + CPUI，均在 `%TEMP%`，未进主工作树）。所有引用均给出 GitHub `blob` URL（可带行号锚点）。

---

## 2. 三项目对比表

### 2.1 架构

| 维度 | **BUI**（Blender UI 解耦） | **Rune**（Anomaly） | **Winc + CPUI** |
|---|---|---|---|
| 语言/核心 | **C11 kit**（Blender `interface_widgets.cc`/`interface_handlers.cc` 的 C 移植）+ 多语言绑定（Rust/Py/JS/C#/Go/Lua/Ruby/D/ImGui） | 纯 Rust（`forbid(unsafe_code)` 于纯 Rust crate） | 纯 Rust（`unsafe_code = "deny"`，`winc-app` 有受控 unsafe） |
| 模式 | **retained 节点树 + 每帧按 damage 重发绘制**（"retained tree, immediate draw"） | **retained 扁平节点数组**（`El` 树 → flatten → `apply(Measured)`）+ 每帧重建实例流 | CPUI = **immediate mode**（`ui.button(..).clicked()`）；Winc 是自绘 app（直接用 `cpui-render::Frame`） |
| 树结构 | `BKNode`（`cls` vtable：`measure`/`arrange`/`draw`/`draw_tree`）+ `kids` 数组；几何管理器（Tk pack/grid/place、Blender uiLayout） | `El`（描述）→ flatten 成 `Node` 数组 + `Keyed`/`node_path`；`TreeState`（`hit`/`paint`/`motion`/`scroll`/`commit`/`pointer`/`kbd`/`edit`/`host` 能力结构） | CPUI：`tree.nodes` + `elements`/`clips`/`opacities` 平行数组 + `styles`；Winc：自己的 view/layout 层 |
| 布局 | Blender int 像素布局 + **HTML/CSS 路径走 taffy**（Rust 绑定） | **taffy** 经 `rune-taffy`：`CompactStyle` + `LayoutStore`（自研保留存储） | CPUI 自研（row/column/flow/grid 子集）；Winc 自研（`winc-app/src/layout.rs`） |
| 文本 | FreeType 2.13.3（Blender BLF 语义：轻 hinting、gamma 1.43、光学尺寸）+ stb_truetype；**无 OTF 特性、RTL 只重排不整形** | **parley 0.12**（+ Fontique/HarfRust/Swash/ICU，被 `parley_engine` patch）+ 自研 Windfoil 轮廓覆盖率 + LCD 双源混合 | **swash 自研整形**（`cpui-render/text/`：swash + unicode-bidi + unicode-segmentation + 各平台字体发现） |
| 绘制 | CPU SDF 软件光栅（行带并行）**或** GPU：每图元 1 个 128 B 实例 + 单 uber shader（D3D11/D3D12/GL 3.3） | 单一 instanced uber-quad 管线，128 B `#[repr(C)] Pod` `Instance`；变体：`Classic`/`Windfoil`/`Lcd`；预编译 metallib/DXBC | **纯 CPU 逐像素合成**；macOS 直接写 **IOSurface** → CALayer，其它平台 `softbuffer`，wasm → canvas |
| 合成/图层 | 持久 target + damage 矩形；Windows flip-model swap chain + dirty rects | 隔离图层（`begin_layer`/`end_layer` + `LayerSpec{opacity}`）、backdrop blur、layer blur、原生 video surface | CPUI：`base rects`（不透明背景直填）+ `cover`（全屏不透明覆盖时跳过铺底）；Winc：`Capture` 缓存静态区域 |
| 动画 | **闭式解 spring**（三阻尼情形解析式）+ tween/timeline + 一个时钟；GSAP/Motion 全 API | `rune-motion`：解析 spring、可重定向 tracks、presence、layout/matched-geometry；**可选 GPU 端解析 spring**（`rune-gpu/src/springs.rs`） | CPUI 无 spring 引擎（由 app 侧做）；Winc 有 `app/animation.rs` 时钟 |
| 线程 | **UI 线程**；GPU device 在 worker 线程建；图像解码 worker pool；音频在输出线程 | **单线程帧模型**（`ARCHITECTURE.md`：无独立渲染线程；`PLAN.md` §3 计划两线程）；`task::spawn` worker 池、`Latest` 丢弃过期结果、GPU prewarm 后台线程 | Winc：**UI 线程** + 后台（文件/搜索/PTY/git）；CPUI：像素行带最多 4 线程 |
| GPU vs CPU | 二者皆有，**CPU 为默认** | **GPU**（wgpu：D3D12/Vulkan/Metal/WebGPU；macOS 默认自研 Metal 后端走 wgpu custom backend） | **纯 CPU**（无 GPU 依赖） |

### 2.2 性能（区分口径）

| 指标 | BUI | Rune | Winc / CPUI | Kytrix（对照） |
|---|---|---|---|---|
| 空闲帧 | 【官方声明】"idle UI costs 0% CPU"；`bench/results.json` idle CPU **0 ms/min**（Rust CPU 路径） | 【官方声明】"At rest: zero animation ticks and zero GPU submissions"（`PLAN.md` §8 目标） | CPUI【官方实测】idle 800×600 p95 **0.005 ms**，5 s 内 **0 帧**、CPU 0–20 ms | 【Kytrix 实测】**500 ns**（1k）/0.2 µs（10k），**与节点数无关** |
| 单点修改帧 | 【官方声明】component demo 520×900 hover/number-scrub（仅 damage）**≈0.05 ms** | 无对应数字（Rune **没有 damage 渲染**，见 §4.5） | Winc【官方声明】keystroke→frame **1.0 ms**、scroll frame **0.6 ms**（macOS） | 【Kytrix 实测】**10.9 µs@1k / 95 µs@10k / 776 µs@50k** |
| 全量/满屏帧 | 【官方声明】完整帧（520×900，全重画）**≈0.7 ms**；ImGui demo 27k 三角 1280×800 CPU 全重画 5–8 ms | 【官方实测】settings 示例 174 实例：frame CPU **mean 0.13 ms / p95 0.29 ms** | CPUI【官方实测】800×600 **0.098 ms**、Arabic 0.235 ms、6K 全屏列表 **0.545 ms** | 【Kytrix 实测】全重绘 10k = **1.51 ms**（151 ns/节点）；2k resize 304 µs |
| 重负载场景 | 【官方声明】3000 动画格：BUI GPU **59.9 fps / 11.6 ms CPU/帧 / 40 MB**；gpui-fast 31.5 fps / 31.9 ms；gpui 19.9 fps / 50.5 ms（同一 session，D3D11） | 【官方实测】真实应用 4 个：scroll p50 0.56–1.93 ms、**resize p50 最高 18.4 ms**、open cards p95 25.5 ms | CPUI 对比表【第三方】800×600 CPU/帧：CPUI **0.33–0.49 ms**、iced+tiny-skia 4.7–5.0 ms、GPUI(Metal) 0.61–0.70 ms | 【Kytrix 实测】文本 320 全变 **1.48 ms**、表格 1600 单元格 **2.94 ms** |
| 文本 | glyph-run cache；CJK 断行有 UAX#14 + `text-autospace`（HTML 路径） | parley 线断；**每次滚动重发所有可见字形**（占滚动帧 21–37%） | 自研整形；等宽编辑器优化（cell 对齐、ligature） | 320 文本节点换文本 **1.83 ms**；5k 文本 **92 ms**、82 MiB 分配 |
| 启动/首帧 | 【官方声明】Rust HTML+CSS：启动 **38 ms**、首帧 **~5 ms**、13 MB；`bench/results.json` 中位数 37.7 ms / 最好 27.8 ms | 【官方实测】settings 首帧 CPU 1.4 ms + GPU init ~11 ms；【官方声明】`PLAN.md` 目标 "fresh process → first presented frame p50 ≤150 ms" | Winc【官方声明】冷启动到首帧 **95 ms**；CPUI【官方实测】run→窗口出现 **56–90 ms** | 【Kytrix 实测】冷整形 ≈1.7 ms 固定 + 首帧模型 6–8 ms（10k） |
| 内存 | 13 MB（Rust HTML+CSS）/ 27 MB（Python Qt 语法） | 【官方实测】每节点 ≈8 KB（taffy 2.1 + node 2.4 + motion 3.3–3.5）；100 MB 文本 peak ≤2.5×（目标） | Winc【官方声明】100 MB 文件占用 **35 MB**；CPUI idle 800×600 **27 MB**（其中 7.5 MB 是呈现缓冲） | 【Kytrix 实测】**3.3–3.8 KB/节点**；10k = 37 MB；纯文本 5k = 15.1 KB/节点 |
| 基准可复现性 | `bench/run.py` + `bench/results.json` + `docs/effects-performance.md`；**一台 Ryzen 7 5800U 笔记本**，README 自述"数字早于最新特性" | `perf/launch.bench.ts` + `perf/strobe.json`（strobe）+ `research/*` 研究报告（含方法/机器/脚本）+ `RUNE_FRAME_LOG` | Winc `xtask bench`（**预算式**：startup ≤200 ms、scroll p95 ≤2.0 ms、key p95 ≤4.0 ms、idle ≤50 MB）+ CPUI `tools/cpui-bench`（**预算=最差 p95×2**） | `crates/ui_core/benches/{perf,layout_postpass}.rs`（criterion）+ `%TEMP%` 插桩副本 |

### 2.3 功能完备性

| 能力 | BUI | Rune | Winc / CPUI | Kytrix（现状） |
|---|---|---|---|---|
| 无障碍 | **仅 Windows**（AccessKit → UIA，`platform/a11y` = `bui-a11y`，accesskit 0.25 / accesskit_windows 0.35）；**无 AT-SPI/NSAccessibility**；grid/menubar/pie 的项未暴露；字段内无 text-range 导航 | **三端齐全**：UIA/NSAccessibility/AT-SPI + web DOM mirror；"free until asked"；`El::role/label/...` + `on_a11y_action`；`--tree` 可导出 | **无**（`Winc` 无 accesskit 依赖；唯一命中是 macOS `accessibilityDisplayShouldReduceMotion`）；CPUI 有 AccessKit + `accesskit_winit` | accesskit 0.25.2 + 三端适配器（windows/macos/unix）在 workspace 里 |
| IME | **仅 Windows**（`kit_ime_win32.c`） | 三端（`platform/ime/`）+ web `<textarea>` 桥 | winit 0.30 IME（间接）；CPUI 自述"input methods use the OS's own interfaces" | 有（`app/frame.rs` 第 19 步 IME 同步、`ime.c`） |
| 文本（CJK/emoji/RTL/OTF） | CJK 断行有（UAX#14 + `text-autospace` + `line-break: strict/loose`）；**RTL 只重排不整形（无 Arabic joining）**；**无 OpenType 特性** | parley 全套（复杂脚本、bidi、OTF）+ Windfoil/LCD 亚像素 + DirectWrite/CoreGraphics 一致化 | swash 整形（复杂脚本能力弱于 parley）；Thai/Lao/Khmer/Myanmar 用 `icu_segmenter` 词界 | parley 0.12 `complex-scripts` + fontique/skrifa/swash + `unicode-linebreak`/`unicode-segmentation` |
| 多窗口 | 有（Win32/X11/Wayland/Cocoa/Android host，Blender screen 布局） | 有（winit + 多窗口 + overlay + 原生菜单/托盘/全局快捷键） | CPUI 有（`examples/windows`）；Winc 单主窗 + split panes | 有（64 窗口场景在 bench 里） |
| 弹层 | 有（menus/pie/popover/dialog/filebrowser） | 有（popup/dialog/overlay presence 状态机） | CPUI 有（Popover/Dialog/Sheet/Drawer/Dropdown/Context/Toast/Tooltip） | 有（`popup/` 含 settle/animation/trap） |
| Canvas/自定义绘制 | 有（`canvas` display list + `BK_ITEM_EFFECT` 自定义 GLSL 像素着色器 + GPU render target） | 有（`El::effect` + `Compositor` 钩子 + canvas handlers） | CPUI 有（Canvas/Custom）；Winc 自绘一切 | 有（`paint/canvas.rs`、`Canvas` 图元、`canvas_text.rs`） |
| 主题 | Blender Dark/Light + 用户 JSON 主题 | `tok::theme(true)` + `rune-kit` 主题 + 系统材质 | CPUI：主题 + 5 档灰度 + accent；Winc：16 主题 | 有（light/dark 系统主题） |
| 三平台后端 | Win32 / X11（Wayland 实验）/ Cocoa（**CPU only，无 Metal**）/ Android | winit + wgpu（D3D12/Vulkan/Metal/WebGPU）+ 自研 Metal + iOS/嵌入 layer | CPU：macOS(IOSurface)/Win(softbuffer)/Linux(softbuffer, fontconfig)/wasm | **D3D12（windows crate）+ Metal（objc2-metal）+ Vulkan（ash）** 三端原生 |
| 版本/发布 | 0.6.0（2026-11-26），**C API 1.0 前不稳定但版本化**；crates.io/PyPI/npm/NuGet/LuaRocks 均有发布 | **pre-release，无 release**：pin `dev` rev；`0.0.0-dev.N` 快照在 `rune-ui` | Winc 有正式版本（winget/Scoop/deb/rpm/Arch/NSIS/MSI）；CPUI 0.1.0 首发 | 0.0.3，`publish = false` |

### 2.4 许可证与成熟度

| | BUI | Rune | Winc | CPUI |
|---|---|---|---|---|
| 许可证 | **GPL-3.0-or-later**（Blender 派生文件 `GPL-2.0-or-later`） | **MIT** | **GPL-3.0-or-later**（0.2.0 前是 Apache-2.0） | **Apache-2.0**（渲染器从 Winc 拆出，见 `NOTICE`） |
| 与 Kytrix(GPL-3.0) 兼容 | ✅ 兼容（or-later 可选 v3） | ✅ 兼容（MIT 可并入 GPL） | ✅ 兼容 | ✅ 兼容（Apache-2.0 与 GPLv3 兼容） |
| 版本/节奏 | 0.6.0，2026-11-26；CHANGELOG 极详细（每周级） | 无版本；`dev` 分支日更（`changelog/unreleased`） | 有 VERSION、正式发版 | 0.1.0 |
| 测试 | `ctest` + `tests/damage_test.c` + **WPT 4,860/7,135（68.1%）** + 各语言绑定套件 + C#/Go/Ruby/Lua 绑定测试 | 测试面极大（`crates/rune` 一个 Cargo.toml 里 **36 个 `[[test]]`**：[accessibility_macos/windows](https://github.com/anomalyco/rune/blob/dev/crates/rune/Cargo.toml)、wayland、popup、video…）+ `rune-ref` 差分 | `cargo xtask test`（仅测改动 crate）+ 预算式 bench + 各 crate 单测 | `cargo` 单测（`*_tests.rs` 遍布）+ `cpui-bench` 预算门禁 |
| 维护模式 | 接受 PR/CONTRIBUTING/CoC | **明确"不接受 PR"**（README：Have your agent open an issue） | 接受 PR（需签 CLA） | 接受 PR |
| 主要已知限制 | a11y/IME 仅 Win；RTL 不整形；无 OTF；无 Metal/Vulkan/WebGPU；Qt 语法 57%；CSS 261/745；性能数字来自一台旧笔记本 | 单线程帧；**paint 每帧重发所有可见字形**；真实 app resize p50 18.4 ms（超 8.3 ms 预算）；每节点 8 KB；需 patch 8 crate | macOS 为主开发；无 a11y；文本整形能力弱于 parley；CPU 逐像素受分辨率限制 | immediate mode（不适合 Kytrix 的 retained + 应用层 API）；文本/复杂脚本弱；0.1.0 |
| `[patch.crates-io]` 风险 | 无（C 库 + 少量 Rust crate） | **8 个**：`wgpu-hal`、`naga`、`winit`、`sctk-adwaita`、**`parley_engine`**、`accesskit_windows`、`accesskit_macos`、`accesskit_atspi_common` | 无 | 无 |

---

## 3. BUI

> 仓库：<https://github.com/ppmpreetham/BUI>（`main`，commit 2026-11-28 前后；版本 0.6.0）
> 定位：把 Blender 的 UI 引擎（`interface_widgets.cc` 绘制 + `interface_handlers.cc` 交互）解耦成独立 C kit，并在其上做十余种语言/框架绑定（Python 的 tkinter 与 Qt 语法、Rust、JS/React/Svelte/Vue、C/C++、C#、Go、Lua、Ruby、D、Dear ImGui）。

### 3.1 架构事实【一手】

三层：`kit/`（C 运行时：节点树、几何管理器、输入、Blender 控件绘制、菜单、编辑器、undo、动画、主题、触摸、a11y、桌面 shell、原生窗口 host）→ `gpu/`（软件光栅 or GPU：D3D11/D3D12/GL 3.3 + 文本引擎）→ `core/`（blenlib 子集：listbase/ghash/mempool/math/string）。

- 节点：`struct BKNode` 带 `const BKClass *cls` vtable。每类提供 `measure`（自然尺寸缓存于 `nat_w/nat_h/nat_gen`，按 `g_epoch` 失效）、`arrange`、`draw`、可选 `draw_tree`（自带绘制遍历 ⇒ **裁剪边界**，scroll/panel/frame 用）。见 [kit_intern.h#L443-L530](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_intern.h#L443)。
- 布局：`bk_arrange` 有**坐标未变则不下钻**的早退（`if (!g_arrange_all && !(n->flags & NF_ARRANGE) && n->x == x && ...) return;`），见 [kit_core.c#L625](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L625)。HTML/CSS 路径（Rust 绑定）用 taffy；Blender 控件用 int 像素布局。
- 绘制：**retained 树 + 立即重发**。没有 Kytrix 式的 `Scene`/`Lane` 保留图元表，没有 `Arc<[Primitive]>` 图元副本，没有任何跨帧图元缓存 ⇒ 内存与"三份副本"问题在 BUI 里根本不存在。
- 线程：UI 线程跑一切；GPU device 在 worker 线程创建；图像解码 worker pool；音频在系统输出线程。GPU 前几帧先走 CPU。

### 3.2 性能机制（每个机制都指向源码）

**(1) damage 由"布局差分"产生，不靠业务代码标脏。**
`damage_moved()` 在布局后走一遍树，逐节点比较新矩形与 `n->shown`（"上次布局把它放在屏幕哪里"），**只有位置/尺寸/显示状态变化的节点**才产生 damage，且**新旧两个矩形都打**；没变就什么都不打。见 [kit_core.c#L528-L556](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L528)：

```c
if (memcmp(&now, &n->shown, sizeof(now)) != 0) {
  const int m = damage_margin(n, in_popup);
  damage_grown(ctx, n->shown, m);   /* 旧位置 */
  damage_grown(ctx, now, m);        /* 新位置 */
  n->shown = now;
}
```

**(2) `reach`：每节点一个 int，概括"它和它的后代画到自己矩形外多远"。**
同一遍遍历自底向上算：`reach = max(自身 margin, 各子 (子矩形 ± 子 reach) 溢出自身矩形的距离)`；遇到 `cls->draw_tree`（scroll/panel/frame，即裁剪边界）**不向外传播**。见 [kit_core.c#L546-L556](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L546)。

**(3) 绘制时按 `rect + reach` 与当前 clip 求交，整棵子树跳过。**
`draw_tree_in()` 第一件事就是算 `r = rect(n->x-m, ..., n->w+2m, n->h+2m)`（`m = max(class_margin, reach)`），`bk_clip_visible(&r)` 为假直接 return ⇒ **不看子节点、不递归**。见 [kit_core.c#L628-L660](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L628)。

> 这就是 Kytrix 缺的那一块：Kytrix 的 paint 对**每个被访问节点**都遍历**全部**子节点（`paint/pass.rs:651-669`，7.4 ns/子节点），没有"整棵子树按几何跳过"的闸门。damage 只用来决定 present 什么，不用来剪遍历。

**(4) damage 集合是小容量固定数组，满了并成 union。**
`BK_MAX_DIRTY 24`，`ctx->dirty[BK_MAX_DIRTY]`；满了把 1..n 全部并进 `dirty[0]`。见 [kit_intern.h#L599](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_intern.h#L599) 与 [kit_core.c#L1969-L1980](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L1969)。对比 Kytrix：`MAX_DAMAGE_RECTS 16` + 覆盖式合并 + `MAX_ACCUMULATED_DAMAGE_RECTS 512`（`render/damage.rs`）——**Kytrix 这块本来就不弱**。

**(5) GPU 批处理 = Blender 的 widget-instance 方案：每图元 1 个 128 B 实例、单 uber shader、少量 instanced draw。**
`BUI_raster_*` 在 GPU 模式记录 128 B 实例（同样做 clip 测试），一个 uber shader 复算软件光栅的覆盖率公式；**CPU/GPU 像素一致性由 `gpu/tests/test_gpu_parity.c` 校验**（172,800 像素中 10 个差异 >3/255）。见 [ARCHITECTURE.md#L150-L161](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L150)。

**(6) 持久 target + damage 矩形 + flip-model dirty rects：GPU 帧也只重画损伤区。**
"Frames render into a persistent target, so damage rectangles still limit redraws. On Windows, presentation uses a flip-model swap chain with dirty rects."（同上）Kytrix 也是持久 target，但 present 之前已经把全部 lane 重编码了。

**(7) 文本：glyph-run cache + 图集；GPU 默认 Slug 轮廓覆盖率。**
"Text is a glyph-run cache with Inter embedded"；GPU 端 Slug：轮廓按 quadratic 曲线 + 水平/垂直带上传一次，像素着色器积分精确覆盖率；`BUI_SLUG=0` 退回 mask 图集。见 [ARCHITECTURE.md#L96-L107](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L96)。

**(8) 图像：按绘制尺寸解码 + 头信息定尺寸 + 预算缓存 + 请求取消。**
JPEG DCT 缩放到目标尺寸（4K→256 px 约 12 ms）、先从文件头拿尺寸使页面不跳动、可见图优先、滚出视口取消、只有图片矩形重绘、单一 256 MiB 预算缓存。自述："Scrolling 1,000 photo thumbnails: 2.9 ms p99 frames and 100 MB, against 96 ms and 2.5 GB when decoding on the UI thread"（README §5 Images）。**该数字是【官方声明】**，脚本在 `bench/images/`。

**(9) 闭式解 spring（解析式，非数值积分）。**
`BK_spring_eval` 按 ζ<1 / =1 / >1 三式直接算位置与速度（`exp`/`cos`/`sin`），因此**帧率无关、任意时刻可求值（可 seek）**；`BK_spring_duration` 用 Newton 迭代由 (duration, bounce, velocity, mass) 反解 stiffness/damping（Motion 的 findSpring）。见 [kit/intern/anim/spring.c](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/anim/spring.c)。

**(10) 启动：GPU 在 worker 线程建、首帧先 CPU、丢设备回退软件。**
"the device starts on a worker thread, and the first frames draw on the CPU"，且"a lost device falls back to software"（[ARCHITECTURE.md#L160](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L160)）。

### 3.3 官方数字与可验证性

【官方声明】Ryzen 7 5800U 笔记本、Windows 11、AC 供电，**"measured before the latest features landed"**（Dear ImGui、Linux GPU 渲染器、light theme 之后未重测）——README 自己写明了这个限制，值得肯定。

| 场景 | 数字 | 来源 |
|---|---|---|
| Rust HTML+CSS 启动（中位 10 次，进程启动→首帧上屏） | **38 ms** / 启动 CPU 27 ms / 13 MB / idle 0 ms/min | README Part V §32 + `bench/results.json`（37.7 / 27.8 / 12.0 MB） |
| 同一份 gpui 源码三引擎 | blenderui **40 ms** / gpui **231 ms** / gpui-fast **226 ms**（内存 15 / 29 / 31 MB；gpui idle 743 ms/min） | 同上 |
| 3000 动画格（同 session，GPU 走 D3D11） | **59.9 fps / 11.6 ms CPU/帧 / 40 MB**；CPU 版 57.6 fps / 22.0 ms / 30 MB；gpui-fast 31.5 fps / 31.9 ms / 65 MB；gpui 19.9 fps / 50.5 ms / 77 MB | README Part V §33 |
| 1000 动画格 | BUI GPU **60 fps / 4.7 ms**；CPU 60 fps / 10.2 ms；gpui-fast 49.2 fps / 20.5 ms | 同上 |
| Uncapped fps（100/1000/3000 格） | GPU **1491 / 309 / 94**；CPU 649 / 202 / 76 | 同上 |
| 完整帧（520×900 组件 demo） | **≈0.7 ms**；damage-only hover **≈0.05 ms**；输入→上屏 **≈0.06 ms** | 同上 |
| 首帧（Rust bench app） | **~5 ms**（RAM 3.5 MB） | README Part V §34 |

**可验证性评估**：有 `bench/run.py` + 提交进仓库的 `results.json` + `docs/effects-performance.md`（14.6 KB，讲清楚怎么复现和成本模型）+ `BUI_PROFILE=1` 每 60 帧打印 layout/paint/raster/present 分段。**但**：① 只有一台 5800U 笔记本；② 数字早于若干特性；③ "2–4× less CPU per frame than gpui-fast" 是**跨引擎比较**，gpui-fast 在同一台笔记本上 30–60 fps 抖动（README 自己承认），所以只能**同 session 内**比较。

### 3.4 功能完备性（对 Kytrix 的要害）

| 要害项 | BUI 现状 | 对 Kytrix 的影响 |
|---|---|---|
| RTL/Arabic 整形 | ❌ "right-to-left text is reordered but not shaped" | Kytrix 用 parley，已有 |
| OpenType 特性 | ❌ "no OpenType features" | Kytrix 需要（连字/数值特性） |
| IME | ⚠️ 仅 Windows | Kytrix 三端都要 |
| a11y | ⚠️ 仅 Windows（UIA），无 AT-SPI/NSAccessibility | Kytrix 已有三端 accesskit |
| macOS GPU | ❌ 无 Metal，macOS 一律 CPU | Kytrix 有 Metal 后端 |
| Vulkan/WebGPU | ❌ 计划中 | Kytrix 有 Vulkan（ash） |
| CJK 断行 | ✅ UAX#14 + `line-break` + `text-autospace` + 行内布局（4,860/7,135 WPT 通过） | 可参考其 inline/linebreak 设计 |
| Canvas/自定义着色器 | ✅ display list + `BK_ITEM_EFFECT` 自定义 GLSL + render target | Kytrix 已有 Canvas |

### 3.5 成熟度/风险

- **活跃且工程质量高**：0.6.0（2026-11-26）、CHANGELOG 逐条带源码路径、WPT 基线（1,978→4,860 通过）作为回归门禁、`features.json` 一处驱动 CMake/cargo/`bui build` 三种构建。
- **风险**：C 核心 + 12 语言绑定 ⇒ 集成面巨大；`BUI_kit.h` C API **1.0 前不稳定**（文档明说"Pin a release number, not a commit"）；macOS 的 Cocoa host "CI 通过 + 三台 Mac 手测"但 JS 在 macOS 上是 headless。
- **许可证**：GPL-3.0-or-later（= Blender 的许可策略），派生文件 `GPL-2.0-or-later`。**对 Kytrix（GPL-3.0）完全兼容**。

### 3.6 BUI 可借鉴机制（按对 Kytrix 的收益排序）

| # | 机制 | 证据（URL） | 对 Kytrix 的落点 | 成本 |
|---|---|---|---|---|
| **B1** | **`reach` + `(rect+reach)∩clip` 子树裁剪** | [kit_core.c#L628](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L628)、[#L546](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L546) | `paint/pass.rs` 的 paint walk：在 `paint_node` 入口加"子树几何包围盒 vs 当前 damage/clip"闸门；`reach` 在布局后一遍自底向上算（有 `draw_tree`/clip 边界处截断）。目标：单点色变帧 10k 从 95 µs → ≤10 µs | 小（~200 行 + 一处布局后遍历） |
| **B2** | **damage 由布局差分产生（`shown` 旧 vs 新）** | [kit_core.c#L528](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L528) | Kytrix 已有 damage，但依赖 `mark_paint`/`mark_bind` 等**标脏路径齐全**；补一层"位置/尺寸差分"能兜住漏标脏导致的残影，且滚动场景免去业务标脏 | 小 |
| **B3** | **glyph-run cache + 图集（文本跨节点共享）** | [ARCHITECTURE.md#L96](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L96)、[README §5](https://github.com/ppmpreetham/BUI#5-features-at-a-glance) | Kytrix 的 `ShapeCache` 已有 16 MiB/1024 条，但**每节点独占 `ShapedLine`**、宽度级布局不共享；BUI 是"一整段 run 共用一次光栅" | 中 |
| **B4** | **持久 target + dirty rects present（GPU 帧也只重画损伤区）** | [ARCHITECTURE.md#L157](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L157) | Kytrix 已持久 target；差在"重编码"而非"重画"。与 M1 配套 | 小 |
| **B5** | **闭式解 spring** | [anim/spring.c](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/anim/spring.c) | Kytrix `app/animation.rs` 的 `AnimationSlot`；换解析式后帧率无关、可 seek、可中断移交（与 Rune `rune-motion` 同思路，但 **Rune 是 MIT Rust，优先看 Rune**） | 小 |
| **B6** | **图像按绘制尺寸解码 + 头信息定尺寸 + 取消** | [README §5 Images](https://github.com/ppmpreetham/BUI#5-features-at-a-glance) | Kytrix 图片管线（`image` crate + 图集）；金融终端大量小图/头像 | 中 |
| **B7** | **GPU 侧并行编译/pipeline 预热 + 首帧回退 CPU** | [ARCHITECTURE.md#L160](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L160) | Kytrix 首帧 ≤10 ms 目标；与 Rune 的 prewarm 同思路 | 中 |
| **B8** | **一处 `features.json` 驱动全部构建系统 + `BUI_PROFILE` 分段** | [ARCHITECTURE.md#L137](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L137) | 只是工程范式，收益有限；Kytrix 的 B8 缺口用 `procwatch` 更直接 | 小 |

**不建议借鉴的部分**：C 核心 + FFI 的进程内绑定模型；int 像素布局（Kytrix 需要 DPR/分数像素）；无保留图元表（Kytrix 的 `Scene`/`Lane` 是给 GPU 实例化与合成线程用的，BUI 的 CPU 光栅不需要）。

---

## 4. Rune

> 仓库：<https://github.com/anomalyco/rune>（`dev` 分支，2026-11-29；pre-release，**MIT**）
> 定位：Anomaly 自研的 native GPU UI 框架，自有 renderer/text/layout/springs，wgpu + 自研 Metal，三端 + iOS + web，**headless 优先（agent-native）**。

### 4.1 架构事实【一手】

帧流水（[ARCHITECTURE.md](https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md)）：
`frame_split`/`frame_step` → 时钟与 catch-up → 唤醒/定时器/`poll`/输入 → **commit**（`measure`：跑 view、flatten `El`→节点数组、整形+测量文本、按目标态跑 taffy ⇒ 产出 `Measured`）→ **apply**（只接受 `Measured`，reconcile `rune_motion::Scene`、growth stacks、reveals、scroll viewport、live bindings、exiting nodes）→ **step_motion + build**（推进 Scene/scroll/reveal，然后 `build()` 发**扁平 `Vec<Instance>`** + 命中测试列表）→ **GPU render/present**。

- **单一 instanced uber-quad 管线**：每图元 128 B `#[repr(C)] Pod` `Instance`（设备像素），涵盖圆角矩形/边框/解析高斯阴影/渐变/虚线/矢量段/图像/字形图集或轮廓文字/layer 合成。见 `crates/rune/src/render/instance.rs`。
- **shader 变体是显式状态机**：`Classic`（R8 字形图集）/`Windfoil`（带通 quadratic 轮廓直接算覆盖率）/`Lcd`（双源混合亚像素），并**预编译字节码**（`uber.metallib`、DXBC）。
- **单线程帧模型**（今天）：输入派发、`poll`、view、taffy、动画采样、实例绘制**全在调用者线程**；`PLAN.md` §3 计划两线程但**未实现**。慢活通过 `task::spawn`、`Latest`（丢过期）、`prewarm_gpu`（后台建 device/编译 pipeline）离开 UI 线程。
- **动画不重跑 view**："Views still never run just to animate. A view returns target styles and structure on commits; between commits, retained tracks, scroll physics, growth stacks, live bindings, and reveals advance without calling the view function."

### 4.2 性能机制

**(1) `El` 只描述、`apply` 只收 `Measured`**：view → flatten → 文本整形/测量 → taffy（目标态）→ `Measured` → apply 才动运行时。这层"测量能力结构"在类型上禁止了"apply 时再读 view"。见 ARCHITECTURE.md §One frame。

**(2) retained tracks 让"动画帧零视图成本"**：`rune_motion::Scene` 持有 track（spring/tween/decay/presence/layout），每帧只推进 track，不跑 view、不 diff、不排版（目标："App-side work while one value animates = zero"）。

**(3) 单一 uber-quad + 128 B 实例 + 少量 instanced draw**：与 Kytrix 的图元/实例分层不同，Rune **没有"图元→实例"二次转换**，也没有 lane 段概念，实例流每帧整体重建。

**(4) `rune-taffy` 的紧凑保留布局存储**：`CompactStyle` + `LayoutStore` 驱动 taffy 0.15；带 `baseline-taffy` 特性可切回上游 `taffy::TaffyTree` 做 **A/B 对比与一致性检查**（[Cargo.toml](https://github.com/anomalyco/rune/blob/dev/crates/rune-taffy/Cargo.toml)）。

**(5) isolated opacity（组透明度）**：见 §4.6 机制 R4，直接对应 Kytrix B5。

**(6) GPU 预热 + 启动分阶段**：
- `crates/rune/src/render/prewarm.rs`、`warm.rs`：`prewarm_gpu` **在后台线程建 GPU device 并编译 pipeline**，同时 OS 窗口循环启动；Windows 提交信息 "a window hands over to the GPU about 290 ms sooner"。
- **launch marks 分阶段**（[perf/launch.bench.ts](https://github.com/anomalyco/rune/blob/dev/perf/launch.bench.ts)）：`main.entered` → `loop.built` → `window.native` → `window.created` → `frame.first.layout` → `frame.first.painted` → `frame.first.presented` → `input.ready`，另有 `gpu.device`/`gpu.window.warmed`/`gpu.window.handed`。**"CPU 先出首帧、GPU 就绪后接管"**是明确的一等设计。
- `perf/strobe.json`：把 launch floor app 的构建/环境/输入（`LAUNCH_FLOOR=bare|shell`）固化成可复现配置。

**(7) 无头工具链**：`--snap`（PNG）、`--tree`（元素/a11y 树）、`--script`（脚本化输入）、`--trace`、`--video`、`--html`；固定虚拟时钟、同一 `Renderer`、release 里靠 `tooling` feature 开启。`rune-ref` 是**标量 CPU 参考渲染器**，用于与 GPU 后端差分测试。

**(8) 窗口 Windows 化的一处细节**：vendored `winit` patch 去掉"新窗口重复加入已在其上的 taskbar"（`CoInitializeEx` + TaskbarList COM，约 **7,800 µs** 与 9 个 shell DLL，在每个窗口首帧之前）——见 [Cargo.toml patch 注释](https://github.com/anomalyco/rune/blob/dev/Cargo.toml)。这是"启动路径"里最具体的一条可验证优化（Kytrix 自己写 Win32 host，不受益，但提醒：**首帧前不要碰 shell COM**）。

### 4.3 官方实测：Rune 自己的研究报告（最有价值的负面证据）

Rune 把**真实应用**的瓶颈写进了仓库，这是三个项目里唯一做到的：

**(a) `research/33-real-bottlenecks.md`**（4 个真实 app：1200 条消息的 agent client、895 任务的 task board、团队聊天、601 篇笔记）
- 单帧线程 CPU p50：scroll 0.56–1.93 ms、type 0.51–3.44 ms、**resize 4.87–18.4 ms**（Team chat resize p50 **18.4**、p95 39.7、**336 帧里 241 帧超 8.3 ms**）。
- **主线程份额**（"超预算的帧来自重建太多，不是 taffy 或 parley"）：shaping 0–3.5%、taffy 0–7.4%；**paint（每帧 draw-list walk）8.2–21.8%、glyphs 0.9–26.1%**、view 6.7–21.6%、flatten 0.4–12.8%、alloc 2.2–14.6%。
- **第 7 大成本**：**"Paint re-emits every visible glyph every frame"** —— 滚动帧的 **21%–37%** 是 Parley 字形迭代 + `push_glyph`，另有 13%–22% 是每节点遍历；"**Onscreen text has no cached quads**"。
- 排第 1 的是"一个按键/一次 resize 重建每一行消息"（view 12.3 ms / 14.8 ms commit）。

**(b) `research/31-layout-text-cost.md`**（M4 Pro，`--profile perf`，逐帧 CPU/分配/堆归因）
- 每帧 CPU：`stack`(5,283 节点/2,040 文本) **10.2 ms**，`stack-same`（**什么都没变**）**9.9 ms**；`md-same`（无变化）1.98 ms；`edit`（50 KB 笔记敲一个字符）**15.5 ms**，其中 Parley **97.8%**。
- 每帧分配：`stack` **45,657 次 / 30 MB**（Rune 自身 86%），来源 `flatten::node_path` **每节点每帧 4 次分配**、`El::child` 的 `Vec` 增长（16 MB/帧）。
- 堆：**taffy 节点 2.1–2.2 KB**、Rune 扁平节点 2.4–2.5 KB、`rune_motion` store+scene 3.3–3.5 KB；Parley 每条文本 2.6–6.3 KB，50 KB 字段占 **13.8 MB（约 270 B/字符）**。

**(c) `research/35-wgpu-vulkan-dx12-cost.md`**（软件驱动，指令级）
- 自研 Vulkan/DX12 后端相对 wgpu：**省约 7 万条指令、0.06–0.09 ms CPU/窗口帧，"不到 120 Hz 帧的 1.1%"** ⇒ 结论是**继续用 wgpu + 把 present-skip patch 上游**，不做 15–20 kLOC 的原生后端。
- 拆分：`wgpu` 侧 53.7 K 指令（`wgpu-core` 36.8 / `wgpu-hal` 14.5 / `wgpu` 2.4）；`Queue::present` 27.2 K（打了 patch 后 8.2 K）。

**(d) `research/29-scroll-frame-cpu.md`**：滚动帧 CPU 0.187–0.473 ms（1,000 行纯文本 0.306 ms），并提出"retain scroll-subtree geometry + conservatively cull branches"——**Rune 自己也在走向 BUI 的 reach 裁剪**。

### 4.4 官方声明 vs 实测：目标与现实的差距

`PLAN.md` §8 目标：event→presented frame p50 ≤8.3 ms / p95 ≤16.7 ms；1M 行列表 CPU p95 ≤1 ms；idle 内存 Mac ≤50 MiB。

对照 `research/33` 的实测：resize p50 最高 18.4 ms、p95 39.7 ms；board 50–100 MB live heap。**Rune 目前达不到自己的 120 Hz 目标**，且它自己在 PLAN §9 风险 3 里承认"这是人类团队数年的工作量"。

而 `crates/rune/README.md` 的 "Measured" 一节（settings 示例，174 实例）**mean 0.13 ms / p95 0.29 ms、首帧 CPU 1.4 ms、GPU init ~11 ms、二进制 10.9 MB** —— 这是**小场景**数字，不能外推。

### 4.5 关键判定：Rune 没有 damage 渲染

Rune 的 paint 每帧从节点数组重建**全部可见**实例（有 offscreen 子树裁剪，但**没有损伤矩形**，`Instance` 流是整帧的）。这与 Kytrix 的 damage + delta + lane 段增量是**不同路线**，而且 Rune 自己测出这条路的代价（滚动帧 21–37% 在重发字形）。

⇒ **Rune 不是一个"更快"的目标，而是一个"更干净的 element/commit 模型 + 更完整的 GPU 合成能力 + 更好的启动/工具链"的参考。**

### 4.6 Rune 可借鉴机制（按对 Kytrix 的收益排序）

| # | 机制 | 证据（URL） | 对 Kytrix 的落点 | 成本 |
|---|---|---|---|---|
| **R1** | **isolated opacity**：淡出容器把子树渲染进**有界池化 target**（**64 px 桶**、可复用、≤2× 所需面积、有最小桶下限、两端释放），只施加一次 α；**不透明容器与单叶走直连实例**；**α=0 子树不发绘制**；`live_opacity` 不改 view/layout；另有 `El::dim(alpha)` 把固定 α 分摊到各元素自身绘制（**不建 layer**，用于 disabled 样式）；`disabled_controls_gpu_cost` 基准量化 | [crates/rune/README.md#L3676](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md#L3676)（Isolated opacity） | **直接打 B5**：`design-options.md` §3.4 的 `EffectNode` 平表 + layer pass 正缺"target 池化策略与面积下限"；"含 Canvas 强制离屏"与 §3.4.5 一致 | 中（Kytrix 已有 `LayerPass` 计划） |
| **R2** | **`rune-taffy` 的 `CompactStyle` + `LayoutStore`**（保留布局存储，含 `baseline-taffy` A/B 特性），**上游 taffy 0.15 = Kytrix 的 pin** | [crates/rune-taffy](https://github.com/anomalyco/rune/tree/dev/crates/rune-taffy)、[Cargo.toml](https://github.com/anomalyco/rune/blob/dev/crates/rune-taffy/Cargo.toml) | **直接打 B3 的 taffy 项**：Kytrix 现是 `ahash::HashMap<NodeId, taffy::Cache>`（≈250–480 B/节点）+ `Box<Style>`（≈620 B）；`LayoutStore` 把这两项压成稠密索引。**注意**：Rune 实测 taffy 项仍是 **2.1–2.2 KB/节点**，所以收益主要是"去掉哈希查找 + 去掉每节点 Box"，不是"taffy 变便宜" | 中（移植 ~2–3 kLOC 非测试代码） |
| **R3** | **启动分阶段 + GPU 后台预热后接管**（launch marks 八阶段 + `prewarm_gpu` + strobe 可复现配置） | [perf/launch.bench.ts](https://github.com/anomalyco/rune/blob/dev/perf/launch.bench.ts)、[perf/strobe.json](https://github.com/anomalyco/rune/blob/dev/perf/strobe.json)、ARCHITECTURE.md §Single-thread frame model | **打首帧 ≤10 ms**：Kytrix 现在"整体初始化 → 首帧一次做完"；应改成"字体/图集/管线并行起，首帧用 CPU 快路径出图，GPU 就绪后接管" | 中 |
| **R4** | **无头工具链 + CPU 参考渲染器做差分**（`--tree/--snap/--script`、`rune-ref`） | ARCHITECTURE.md §Hosts、§Headless tooling | Kytrix 有 `test-support`/oracle/golden，但**带 `test-support` 每帧多出 `FrameRecord` 捕获，实测失真 53×**（`baseline.md` §3.3）。Rune 的做法（独立 feature + 固定虚拟时钟 + 独立 ref renderer）是解药 | 中 |
| **R5** | **视图永不为动画重跑**（targets vs current，retained tracks） | ARCHITECTURE.md §Single-thread frame model | Kytrix 每帧 `tick_animations` 写值 → `mark_bind`/`mark_paint` 再跑样式 pass；可把动画值做成"只改层属性/实例字节"，不进样式求值 | 中 |
| **R6** | **a11y "free until asked" + 从上一帧重建 + 只发变化节点** | [crates/rune/README.md#L4033](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md#L4033) | Kytrix 已有 accesskit 三端；可借鉴"没人请求就零成本"的门控与"只发 diff" | 小 |
| **R7** | **`procwatch`**（MIT，仅 `libc`）：计数分配器 + 每线程 CPU（含已退出线程）+ footprint + 原生缓冲 byte gauge + 回环 JSON | [crates/procwatch/Cargo.toml](https://github.com/anomalyco/rune/blob/dev/crates/procwatch/Cargo.toml) | **直接打 B8**（Kytrix 没有 release 可见分段、GPU 时间被丢弃）。**未发布**（`publish = false`） | 小（git rev / vendor） |
| **R8** | **`rune-motion`**（MIT、仅可选 serde）：解析 spring、可重定向 track、presence、layout/matched-geometry | [crates/rune-motion](https://github.com/anomalyco/rune/tree/dev/crates/rune-motion) | Kytrix `AnimationSlot` 换代参考；比 BUI 的 C 实现更适合直接读（同语言、MIT） | 中（14 kLOC，建议**读**不**用**） |

**明确不借鉴**：无 damage 的整帧实例重建（Rune 自测代价 21–37%）；`[patch.crates-io]` 化关键依赖（`parley_engine` 会替换 Kytrix 自己的 parley 0.12）；`node_path` 每节点每帧 4 次分配（Rune 自己列为最大分配源）；单线程帧模型（Kytrix 已有合成线程，且要 `120fps@1440p`）。

### 4.7 成熟度/风险（对 Kytrix 最致命的三条）

1. **pre-release 且不接受 PR**：无 release、`dev` 日更、`CHANGELOG` 只记录"可能改变输出"的变更、消费者必须 pin rev 并**自己维护 `[patch.crates-io]` 表**（8 个 crate，含 `parley_engine`/`winit`/`accesskit_*`）。Kytrix 是产品仓库，不能把 parley 换成上游 fork。
2. **集成冲突**：Kytrix 直接用 `parley 0.12`、`accesskit 0.25.2`/`accesskit_windows 0.35.2`/`accesskit_macos 0.27.2`/`accesskit_unix 0.24.1`、自研 Win32/Wayland/Cocoa host（**不用 winit**）。采用任何 Rune crate 都会把整张 patch 表拖进 workspace（`cargo` 的 patch 是全局的）。
3. **实际性能未达标**：Rune 自己的真实 app 数据（resize p50 18.4 ms）说明它还没到可以当"性能标杆"的阶段。

---

## 5. Winc + CPUI

> Winc：<https://github.com/DEEIX-AI/Winc>（GPL-3.0-or-later）—— 一个 Rust 桌面编辑器，**纯 CPU 渲染**
> CPUI：<https://github.com/DEEIX-AI/cpui>（Apache-2.0）—— 从 Winc 拆出的可复用 UI 框架，`cpui-render` 是独立 crate
> 说明：Winc 的渲染层不是自研于 Winc 内部，而是**发布到 crates.io 的 `cpui-render = "0.1"`**（`Winc/Cargo.toml:32`）。

### 5.1 架构事实【一手】

- **Winc**：17 个 crate 按职责切（`winc-core` 文本/编辑/undo/diff、`winc-syntax` 词法、`winc-editor` 文档/文件树/搜索/git、`winc-vim`、`winc-backend`/`winc-server`/`winc-watch` 远程、`winc-preview`/`winc-typeset` 预览、`winc-pty` 终端、`winc-app` 窗口/事件/视图）。窗口来自 winit 0.30，**渲染全部在 CPU**，macOS 帧直接写 **IOSurface**。
- **不依赖**：无 taffy、无 parley、无 accesskit、无 wgpu。文本用 `swash`，行存储用 `ropey`（`simd` + 只认 LF/CR/CRLF）。
- **构建 profile 有明显调优痕迹**（`Winc/Cargo.toml:109-175`）：`release` 用 `opt-level=2 + lto="fat" + codegen-units=1 + panic="abort" + strip`；**依赖统一 `opt-level="s"`（按体积）**，但对 `cpui-render`/`memchr`/`ropey`/`regex`/`png`/`zune-jpeg` 等热路径单独提到 `opt-level=2`；`winc-app` 用 `"s"` 减 0.7 MB。注释说：整体按体积优化会让"滚动慢约 80%、查找慢约 50%"，LTO 会按整体级别重优化 ⇒ **不能只调 crate 级**。这是很实用的构建经验。
- **CPUI**：immediate mode（`if ui.button("Save").clicked()`），`Context` + 平行数组（`tree.nodes` / `elements` / `clips` / `opacities` / `styles`），40+ 控件，自研布局与整形，AccessKit（`accesskit 0.25` + `accesskit_winit 0.34` + `accesskit_consumer 0.39`）。

### 5.2 性能机制

**(1) damage 由"逐节点 paint entry 哈希 diff"产生（最值得抄的一条）。**
`context/damage.rs` 每帧对每个节点算 `paint_entry(i) = (ink rect, u64 content hash)`：ink rect 含 `style.outset() + 2px`（阴影/焦点环/文字抗锯齿）并与 clip 求交；hash 覆盖几何位模式、padding、背景色、border/ring、shadow、`opacities[i]`、`based[i]`，以及**按内容类型**的字段（文本内容/字体/颜色/对齐/行断点/选择；Input 的 preedit/caret/selection/scroll/placeholder/…）。然后**帧间比较**：

```rust
if let (Some(a), Some(b)) = (now, before) && a.1 == b.1 { continue; }      // hash 相同 ⇒ 跳过
let moved = before.filter(|b| now.is_none_or(|a| a.0 != b.0));            // 搬走了：旧矩形也要打
for &(rect, _) in now.into_iter().chain(moved) { renderer.damage_next_frame(rect); }
if area == 0.0 { renderer.damage_next_frame(Rect::new(0,0,0,0)); }        // 什么都没变
```

见 [crates/cpui/src/context/damage.rs#L73-L98](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs#L73)。

> **为什么这条对 Kytrix 重要**：它把"damage 是否正确"从"**所有变更路径都要正确标脏**"变成"**每帧每节点一次哈希 + 一次比较**"。Kytrix 现在是前者（`mark_bind`/`mark_paint`/`mark_subtree_paint`…散在 14+ 处），漏标就残影、多标就白干。代价是每帧 O(节点) 的常数成本（哈希几十字节 ⇒ 几 ns/节点，与 Kytrix 的 7.4 ns/子节点 walk 同量级但**不随兄弟数放大**，且可直接用来裁剪）。

**(2) damage 区域 = 最多 3 个矩形的定长数组，无分配，按"面积增长最小"合并。**
`Region { rects: [IRect; 3], count }`：重叠即合并（保证不重画同一像素）、超额时选"并进去面积增长最小"的那个、`merge` 支持累积。见 [crates/cpui-render/src/region.rs](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/region.rs)。BUI 是 24 个 + union 兜底；Kytrix 是 16 个 + 覆盖式合并 + 512 累积。**三者同一族，Kytrix 不落后。**

**(3) 绘制按损伤矩形逐个重画，并做两类"跳过铺底"优化。**
`Renderer::draw`：有 `damage_next_frame` 时**只在每个损伤矩形内、裁剪后跑 paint**；`base_next_frame(&[(Rect, Color)])` 声明"这些不透明背景矩形我用填充直接铺"，省掉逐像素混合；`cover_next_frame(rect)` 声明"这个矩形被我完全覆盖"，省掉铺底。三者配合 ⇒ **满屏重画时大部分像素是 memset/memcpy 而非逐像素合成**。见 [renderer.rs#L700-L734](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/renderer.rs#L700)、[context/damage.rs#L13-L66](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs#L13)（`declare_hints` 挑 base rect、超过 256 个就放弃、有更大的不透明覆盖矩形则改用 `cover`）。

**(4) 行带并行：最多 4 线程（含调用者）、最小 1 MiB 像素/带、256 KiB 栈。**
`parallel.rs`：懒创建 helper 线程、一次只跑一个 job、期间提交的 job 在提交者上串行执行、helper 的 panic 由提交者 rethrow。见 [crates/cpui-render/src/parallel.rs](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/parallel.rs)。

**(5) 呈现路径：macOS 直写 IOSurface（注释："less resident memory than a GPU path"），其它平台 softbuffer，wasm canvas `putImageData`。** 见 [cpui-render/Cargo.toml](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/Cargo.toml) 的 target 依赖与 `src/present/`。

**(6) Winc 的静态区域缓存（`Capture`）**：把不常变的部分（设置页 `base`/`card`/`scroll_base`、动画的 `shot`/`base`/`turning`）渲染成 `Capture` 反复复用，而不是每帧重画 ⇒ 这是"手工 layer 化"。见 [winc-app/src/app/animation.rs](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/app/animation.rs)、`app/settings.rs`。（`Capture` 是 `cpui_render::Capture`，见 `crates/cpui-render/src/draw/frame.rs`。）

**(7) 预算式端到端门禁（`cargo xtask bench`）**：
```rust
const BUDGET_STARTUP_MS: f64 = 200.0;   // 实测启动中位数向上整
const BUDGET_IDLE_MB: f64 = 50.0;       // 实测 40–48 MB
const BUDGET_SCROLL_P95_MS: f64 = 2.0;  // 8.3 ms 的四分之一
const BUDGET_KEY_P95_MS: f64 = 4.0;     // 8.3 ms 的一半
const BUDGET_PREVIEW_P95_MS: f64 = 3.0;
```
从**外部启进程**、在真 app 里用 `WINC_BENCH` 环境变量开测量钩子、跑 `startup|scroll|vim|typing|live-typing|live-moves|preview` 多模式，p50/p95 对预算，超预算即失败。见 [xtask/src/bench.rs#L14-L34](https://github.com/DEEIX-AI/Winc/blob/dev/xtask/src/bench.rs#L14)。**这是三个项目里最接近"可进门禁"的形态**（不需要测试专用构建，因此没有 Kytrix 那个 `test-support` 失真 53× 的坑）。

**(8) 内存：100 MB 文件 35 MB。** 组合：`memmap2` 映射 + `ropey`（SIMD、只认 LF/CR/CRLF）+ 只保留可视区 + `Capture` 复用 + 依赖按体积优化。这是**产品级路径**，不是基准假设。见 [Winc/Cargo.toml](https://github.com/DEEIX-AI/Winc/blob/dev/Cargo.toml) 与 README。

**(9) 启动路径：预留窗口 → 同步备好真实字体度量 → 再出示；字体家族枚举异步。**
`lib.rs` 的顺序是：事件循环 + 平台 watcher（Linux 经门户读外观、macOS 注册 open-files 回调，都在建窗口之前）→ 配置/状态路径 → `Winc::new` + **`winc.reserve()` 先占一个窗口槽** → **`cpui_render::FontSystem::new()` 在建窗口之前同步完成**（源码注释："字体在建窗口之前加载，界面状态一开始就按真实的字体度量排版"）→ `App::new` → 设置首窗的激活令牌 → 恢复上次的分组/文本位置。而"枚举已安装字体家族"（设置页字体选择器用）是 `std::thread::spawn(cpui_render::installed_fonts)` **异步**做的。见 [crates/winc-app/src/lib.rs#L270-L300](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/lib.rs#L270)、[src/app/settings.rs#L234](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/app/settings.rs#L234)。

> **必须诚实的一点**：Winc 的 95 ms 里有一大块是"**启动路径上根本没有 GPU 初始化**"——没有 device 创建、没有 pipeline 编译、没有 swapchain、没有 present 同步。Kytrix 走 GPU 就必须付这笔钱（Rune 实测 GPU init ≈11 ms 只是 device 起来，还没算 pipeline 编译）。所以 Winc 的 95 ms **不能整体当作目标**，能抄的是**顺序**：预留窗口 → 备好度量 → 出示；把"与首帧无关的枚举/扫描"全部异步。

### 5.3 官方数字与可验证性

Winc README（**measured on macOS，results vary**）：

| 指标 | 值 | 对应预算（`xtask/src/bench.rs`） |
|---|---|---|
| 冷启动到首帧 | **95 ms** | ≤200 ms |
| 100 MB 文件内存 | **35 MB** | idle ≤50 MB |
| 打开 3.9 GB / 4100 万行 | **154 ms** | — |
| 按键到出帧 | **1.0 ms** | key p95 ≤4.0 ms |
| 滚动帧 | **0.6 ms** | scroll p95 ≤2.0 ms（实测 1.0–1.6 ms，README 预览 1.6–1.9 ms） |

CPUI（[cpui.io/guides/performance](https://cpui.io/guides/performance/)，**M4 Pro / 24 GB / release / scale 2 / 离屏无窗口**，"预算 = 最差 p95 × 2 向上取整"）：

| 项 | Typical | Worst | 预算 |
|---|---|---|---|
| idle 800×600 | **0.005 ms** | 0.008 | 0.02 |
| hover 800×600 | **0.015 ms** | 0.024 | 0.05 |
| typing 800×600 | **0.077 ms** | 0.094 | 0.20 |
| 完整帧 800×600 | **0.098 ms** | 0.122 | 0.25 |
| Arabic 文本完整帧 | **0.235 ms** | 0.255 | 0.55 |
| 滚动 10 万行列表 | **0.192 ms** | 0.235 | 0.50 |
| 滚动列表 6K 全屏 | **0.516 ms** | 0.617 | 1.25 |
| 列表完整帧 6K 全屏 | **0.545 ms** | 0.652 | 1.35 |
| 窗口内存（idle 800×600） | **27 MB** | — | ≤30 MB |
| run → 窗口出现 | **56–90 ms** | — | ≤100 ms |
| hello 可执行文件 | **2.0 MB** | — | ≤2.5 MB |

**第三方对比**（同页，800×600，每帧改一处文本）：CPUI CPU **0.33–0.49 ms/帧**；iced 0.14 + tiny-skia **4.7–5.0 ms**（单核打满）；GPUI 0.2.2 (Metal) 0.61–0.70 ms；iced+wgpu 0.70–0.80；Slint+femtovg 0.7–1.2；egui+wgpu 0.92–1.13。CPUI 自己声明"**measurement scripts 与其它框架的程序不在本仓库，所以这个对比无法从仓库复现**"——态度诚实，但仍是**不可复现的第三方对比**。

**批判性读法（必须写在报告里）**：
1. "完整帧 6K"= `renderer.invalidate()` 后画一帧、离屏、不含呈现，且 `base`/`cover` 会跳过大量铺底 ⇒ **不能等价于"逐像素合成 2764×1660@2x"**。用它论证"CPU 也能 4K/6K 60fps"是**不严谨**的，必须先按 Kytrix 的场景（全屏 `Canvas` 图表 + 密集文本 + 半透明浮层）实测。
2. CPUI 的 damage 优势建立在"程序每帧只改一处文本"的对比程序上（页面自己承认"这偏向只重画变化部分的框架"）。
3. 所有 CPUI 数字来自 M4 Pro，Kytrix 的验收机器是 9800X3D + RTX 5080 与 WARP/Iris 代理，**不可直接比**。
4. Winc 的 95 ms / 35 MB 是**官方声明**，仓库内有预算与钩子（可信度较高），但无第三方复现。

### 5.4 功能完备性（要害差距）

| 要害项 | Winc | CPUI | 对 Kytrix 的影响 |
|---|---|---|---|
| 无障碍 | ❌ **完全没有**（无 accesskit，全仓库唯一 a11y 相关是 macOS "reduce motion"） | ✅ AccessKit 0.25 + `accesskit_winit` | Kytrix 需要 a11y → **Winc 路线不可取** |
| 文本整形 | swash 自研（复杂脚本弱于 parley） | 同左 | Kytrix 用 parley `complex-scripts` |
| IME | winit 0.30 间接 | 系统接口 | Kytrix 有自研三端 IME |
| 多窗口 | 单主窗 + split panes | 有多窗口示例 | 相当 |
| 弹层/菜单 | 有（自绘菜单/dialog） | 齐全（40+ 控件） | 相当 |
| Canvas | 自绘一切（无"Canvas 图元"概念） | ✅ Canvas/Custom | Kytrix 需要（`Primitive::Canvas` + 组 α 联动） |
| 主题 | 16 主题 | 主题 + 灰度档 + accent | 相当 |
| 平台 | macOS/Win/Linux（**CPU 渲染，无 GPU**） | 同 + iOS/Android 实验 | Kytrix 保留 GPU 三端后端 |

### 5.5 Winc/CPUI 可借鉴机制

| # | 机制 | 证据（URL） | 对 Kytrix 的落点 | 成本 |
|---|---|---|---|---|
| **C1** | **paint-entry 哈希 diff → damage**（替代/兜底 dirty 位传播） | [context/damage.rs#L73](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs#L73)、#L99 `paint_entry` | **M1 的另一半**：与 BUI 的 `reach` 合起来，既拿到 damage 又拿到"哪些子树可跳" | 中（要对齐 `Primitive`/样式/文本的哈希口径，避免哈希比原图元还贵） |
| **C2** | **base rects / cover：跳过铺底** | [renderer.rs#L700-L714](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/renderer.rs#L700)、[damage.rs#L13](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs#L13) | Kytrix 的 GPU 路径等价物是"全屏不透明矩形免 clear/scissor"；直接收益在 4K 填充率（B7） | 中 |
| **C3** | **`Region`：≤3 矩形、无分配、面积最小增长合并** | [region.rs](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/region.rs) | Kytrix 已有 16 矩形 + 覆盖式合并；**若要降分配**可参考"定长 + `copy_within`" | 小 |
| **C4** | **预算式端到端门禁（外部启进程、真 app、`WINC_BENCH` 钩子、p50/p95 对预算）** | [xtask/src/bench.rs](https://github.com/DEEIX-AI/Winc/blob/dev/xtask/src/bench.rs) | **打 B8**：Kytrix 门禁现在带 `test-support` 会失真 53×（`baseline.md` §3.3）；这套形态不需要测试构建 | 小 |
| **C5** | **静态区域 `Capture` 复用（手工 layer 化的极简形态）** | [app/animation.rs](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/app/animation.rs) | 对 Kytrix 的"静态图表 + 动态报价"混合面板有用；但 P4 的 effect/layer 表更通用 ⇒ 仅作为 layer 缓存缺失时的兜底 | 小 |
| **C6** | **构建 profile 分 crate 调优（依赖按体积、热路径提 opt-level）** | [Winc/Cargo.toml#L109-L175](https://github.com/DEEIX-AI/Winc/blob/dev/Cargo.toml#L109) | Kytrix 现在是 `release: lto=fat + codegen-units=1`，热 crate 未单独提级；可直接照抄方法论 | 极小 |
| **C7** | **行带并行的小线程池（≤4 线程、1 MiB 最小带）** | [parallel.rs](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/parallel.rs) | 只在 Kytrix 引入 CPU 光栅化后端时有用（见 Q4） | 中 |
| **C8** | **macOS 直写 IOSurface 呈现** | [cpui-render/Cargo.toml](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/Cargo.toml)、`src/present/apple.rs` | Kytrix macOS 走 `CAMetalLayer`；若加 CPU 后端可参考 | 小 |
| **C9** | **启动顺序：预留窗口 → 同步备好真实字体度量 → 出示；家族枚举异步** | [winc-app/src/lib.rs#L270](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/lib.rs#L270)（注释："字体在建窗口之前加载，界面状态一开始就按真实的字体度量排版"）、[app/settings.rs#L234](https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/app/settings.rs#L234) | Kytrix 首帧：现在"整体初始化后一次做首帧"。可改成 reserve surface → 同步字体/度量 → 出示首帧，把字体家族枚举/图片解码/网络预热全异步。**注意 Winc 的 95 ms 含"无 GPU 初始化"的优势，不可整体对标** | 小 |

---

## 6. 与 Kytrix 现状的逐项对照（重要：Kytrix 不落后的部分）

| 指标 | Kytrix【实测】 | BUI | Rune | Winc/CPUI | 判定 |
|---|---|---|---|---|---|
| 空闲帧 | 500 ns，**与节点数无关** | 0 帧/0% CPU | 目标"零 tick" | CPUI 5 µs | **Kytrix 最好或同档** |
| 每节点全量成本 | **151 ns**（10k 全重绘 1.51 ms） | 未公布节点数（520×900 组件 demo 整帧 ≈0.7 ms）⇒ **不可折算** | **1.9 µs**（无变化重跑 9.9 ms / 5,283 节点，`research/31`） | — | **Kytrix 领先于 Rune；BUI 无数据** |
| 每节点内存 | **3.3–3.8 KB** | 未公布 | **≈8 KB** | Winc 35 MB/100 MB 文件（不可比） | **Kytrix 领先** |
| damage 模型 | 16 矩形 + 覆盖合并 + 512 累积 | 24 矩形 + union | **无** | CPUI 3 矩形 / BUI 24 | **同档（Kytrix/CPUI 更细）** |
| damage→遍历的约束 | ❌ **无**（O(Σ兄弟) walk） | ✅ `reach` 子树裁剪 | ❌ | ✅ 只画损伤矩形 | **Kytrix 落后（这是 B1 的根因）** |
| 文本共享/字形缓存 | ⚠️ `ShapeCache` 有，但每节点独占 `ShapedLine`、宽度级布局不共享 | ✅ glyph-run cache | ❌ 自己承认无 quad 缓存 | ✅ 自研 cell/run | **Kytrix 落后于 BUI** |
| 组透明度离屏 | ❌ 逐图元 α（数学不等价） | 无组概念 | ✅ 池化 target（64 px 桶） | 无组概念 | **Kytrix 落后（B5）** |
| 可观测性 | ⚠️ GPU 时间被丢弃；无 release 分段 | ✅ `BUI_PROFILE` 分段 | ✅ frame log（wall/CPU 分列）+ launch marks | ✅ 预算门禁 | **Kytrix 落后（B8）** |
| 首帧 | 模型 6–8 ms@10k + 冷字体 1.7 ms | **5 ms** | 1.4 ms（小场景） | **95 ms / 56–90 ms**（整进程） | 口径不同；**BUI/Rune 的"分阶段+预热"值得抄** |
| 三端 GPU 后端 | ✅ D3D12 + Metal + Vulkan | ❌ 仅 D3D11/12 + GL | ✅ wgpu + Metal | ❌ 纯 CPU | **Kytrix 最强** |
| a11y/IME | ✅ accesskit 三端 + 三端 IME | ⚠️ 仅 Windows | ✅ 三端 | ❌（Winc 完全没有） | **Kytrix/Rune 领先** |

**结论**：Kytrix 的引擎在"吞吐、内存、后端完整度、a11y/IME"上**已经领先或同档**；差距集中在**三处**：① 失效不约束遍历（B1），② 文本无跨节点共享（B2），③ 组 α 无离屏（B5），外加 ④ 可观测性（B8）。这三个项目的价值恰好在这四处各有答案。

---

## 7. 对 Kytrix 的建议

### 7.0 所有者点名的六个要件：逐项裁决

| 点名要件 | 裁决 | 拿什么 | 丢什么 |
|---|---|---|---|
| **BUI 的 damage 渲染** | ✅ **借鉴（P0，M1 的一半）** | ① damage 由**布局差分**（`shown` 旧 vs 新矩形）产生，新旧都打；② damage 集合是**定长数组 + union 兜底**（24 个）；③ GPU 侧持久 target + flip-model **dirty rects** 让 GPU 也只重画损伤区 | BUI 的"每次 damage 就立即重发绘制"数据模型（Kytrix 需要 `Scene`/`Lane` 给合成线程） |
| **BUI 的 retained kit** | 🟡 **部分借鉴，整体不采用** | ✅ 借鉴：`reach` 子树几何裁剪、`arrange` 的"坐标未变则不下钻"早退、`draw_tree` 作为裁剪边界的显式标记。<br>❌ 不采用：C11 核心 + 十余种语言的绑定层；int 像素布局（无 DPR 分数像素）；无保留图元表（无法做"UI 线程产图元、合成线程重编码"）；无 Metal/Vulkan | — |
| **Rune 的 GPU renderer** | 🟡 **借鉴合成的"能力层"，不采用其数据模型** | ✅ 借鉴：**isolated opacity**（64 px 桶池化 target + opaque 快路径 + α=0 不发射 + `dim()` 不分层）、单 uber-quad + 128 B 实例的组织方式、`begin_layer/end_layer` 的实例级图层边界。<br>❌ 不采用：**每帧重建全部可见实例**（Rune 自测滚动帧 21–37% 花在重发字形，`research/33`）；wgpu 主链路（Kytrix 已有更强原生后端，且 Rune 自测自研后端只值 <0.1 ms/帧） | 放弃"实例流整帧重建"的简单性，保留 Kytrix 的 delta/段复用 |
| **Rune 的 El 树** | 🟡 **只借鉴分层，不采用其运行时** | ✅ 借鉴：`El`（描述）→ flatten → `Measured` → `apply` 的**能力边界**（apply 拿不到原始 `El`，"测量"与"提交"在类型上分开）；`memo`/`keyed` 的复用思路；无头 `--tree` 让 a11y 树同时成为检查树。<br>❌ 不采用：`node_path` 每节点每帧 4 次分配（Rune 自己列为最大分配源）、45,657 次分配/帧、每节点 ≈8 KB、"无变化也重跑 view"（`stack-same` 9.9 ms） | — |
| **Rune 的 springs** | 🟡 **只读参考（MIT，优先于 BUI 的 GPL C 实现）** | ✅ 借鉴：解析式 spring 三阻尼情形 + 由 (duration, bounce, velocity, mass) 反解 stiffness/damping + 可中断移交（把位置与速度交给下一个 motion）。<br>❌ 不依赖 `rune-motion`（14 kLOC、未发布、`Scene` 绑 Rune 的 track 模型） | — |
| **Winc 的 CPU renderer** | ❌ **不采用为生产主路径；🟡 作为"确定性填充率基线"的候选（见 Q4）** | ✅ 借鉴：`Region`（≤3 矩形、无分配、面积最小增长合并）、`base`/`cover` 跳过铺底、行带并行小池、**paint-entry 哈希 diff**（这条其实来自 CPUI，是 Winc 的渲染层）。<br>❌ 不采用：CPU 逐像素合成为主（Kytrix 三端 GPU 后端是硬约束，且 4K 填充率风险未知）、immediate-mode `Frame` API、swash 自研整形（Kytrix 需要 parley 的复杂脚本能力） | — |
| **Winc 的启动路径** | 🟡 **借鉴顺序，不对标绝对数字** | ✅ 借鉴：预留窗口 → **同步备好真实字体度量** → 再出示首帧；与首帧无关的枚举/扫描（字体家族、目录、颜色外观 watcher）全部异步或提前；依赖按体积 + 热路径单独提 `opt-level`。<br>⚠️ **不可对标 95 ms**：其启动路径上**没有任何 GPU 初始化**（无 device/pipeline/swapchain），Kytrix 走 GPU 必须付这笔钱。真正可比的是 Rune 的"CPU 首帧 + GPU 后台预热后接管" | — |

### 7.1 可直接采用的 crate / 组件（明确到 crate 与许可证）

| 组件 | 许可证 | 可用性 | 是否建议采用 | 理由 |
|---|---|---|---|---|
| **`procwatch`**（Rune） | MIT | **未发布**（`publish = false`）；仅依赖 `libc` | ✅ **建议**（git rev 或 vendor 2 个文件级移植） | 正好补 B8：计数分配器、每线程 CPU（含已退出线程）、footprint、原生缓冲 byte gauge、回环 JSON。与 Kytrix 引擎零耦合。**注意 AGENTS.md §5 要求依赖在根 `Cargo.toml` 统一声明**；Kytrix 已有 `kytrix_proto` git 依赖先例 |
| **`rune-taffy` 的 `LayoutStore`/`CompactStyle`** | MIT | **未发布**；`taffy 0.15` 与 Kytrix **完全同版** | 🟡 **建议"移植"不建议"依赖"** | 依赖需 git rev + vendor，且它假设 Rune 的 per-element 样式应用模型。移植 `store.rs`(564) + `style/mod.rs`(506) + `cache.rs`(464) ≈ 1.5 kLOC 即得"稠密索引替代 `ahash::HashMap` + 去掉每节点 `Box<Style>`" |
| **`rune-motion`** | MIT | 未发布；14 kLOC | 🟡 **只读参考，不依赖** | 体积远大于所需；Kytrix 只需要"解析 spring + 可重定向 track"两个公式族 |
| **`cpui-render`** | Apache-2.0 | ✅ 已发布（`cpui-render = "0.1"`，Winc 以**纯版本依赖**引用；其 Cargo.toml `publish = true`，workspace 级 `publish = false` 被覆盖） | ❌ **不采用整套**；🟡 可选参考 `present/apple.rs`、`region.rs`、`parallel.rs` | 它是 immediate-mode 的 `Frame` 绘制 API + 自研 swash 整形 + 自研布局。Kytrix 的 `Scene`/`Lane`/parley/taffy 与之正交，接入等于换掉文本与图元模型 |
| **`cpui-icons`** | Apache-2.0 | ✅ 已发布（同为 Winc 的纯版本依赖） | ❌ 不需要 | Kytrix 用 resvg + Phosphor SVG 模板 |
| **`bui-a11y`**（BUI） | GPL-3.0-or-later | 未发布 | ❌ | 它是"把 kit 的扁平节点树喂给 AccessKit"的桥，绑死在 C kit 的节点布局与 `WM_GETOBJECT` 上；Kytrix 已有 accesskit 三端 |
| **BUI / Winc / Rune 的源码文件** | GPL-3.0-or-later / GPL-3.0-or-later / MIT | — | 🟡 **只做"机制借鉴"**，不复制文件 | 许可证都允许复制（§8），但复制会引入"这份代码不属于 Kytrix 架构"的长期负担，见 Q3 |

**结论**：**没有可以"直接 drop-in"的引擎组件**。真正可落地的只有一个可观测性 crate（`procwatch`）和一处可移植的布局存储（`rune-taffy`）。

### 7.2 最值得借鉴的机制（按收益/成本排序）

> 目标值一律用 `design-options.md` 的标定常数推算，形式为「模型值 = 常数 × 数量」，并注明必须由门禁证伪。

#### P0（先做，收益最大且能独立验收）

**M1 · 「paint-entry 哈希 diff（damage 生成）」+「`reach` 子树裁剪（遍历剪枝）」= 让单点修改帧 O(dirty)**
- 现状：单点色变帧 67–79% 是 paint walk，且 walk 对每个被访问节点遍历全部子节点（7.4 ns/子节点）；`rebuild_order_only` 是 O(N) DFS。⇒ 10k 单点 **95 µs**、50k **776 µs**。
- 借鉴：CPUI `paint_entry` = (ink rect, content hash) 帧间 diff ⇒ damage（[damage.rs#L73](https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs#L73)）；BUI `reach` + `(rect+reach) ∩ clip` 整棵子树跳过（[kit_core.c#L628](https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L628)）。
- Kytrix 落点：`paint/pass.rs` 的 `paint_node` 入口加包围盒闸门；`reach` 在布局后一遍自底向上、在 clip 边界截断；damage 由 chunk 层的 (rect, hash) diff 产生，dirty 位保留为"加速提示"。
- 模型收益【算术】：paint walk 从 `c_walk_child × Σ兄弟`（7.4 ns × 10k = 74 µs）变成 `c_walk_child × 相交子树节点数`；单点修改帧 95 µs → **≈10 µs**（其余项：compose 1.3 + delta 0.4 + stats 0.5 + 固定底噪）。1k 从 10.9 µs → ≈4–5 µs。
- 成本：中（一处布局后遍历 + 一处 draw 闸门 + 一处 damage 生成）。**风险**：哈希口径必须覆盖所有影响像素的字段，否则残影——用现有 golden/`FrameRecord` 全量截图做回归。

**M2 · 文本：跨节点/跨帧共享排版对象 + 字形 quad（run）缓存**
- 现状：`layout_text` 每次变更逐节点 `rasterize` + `Rc::new(ShapedLine)`，320 节点 634 µs（43%）、5k 文本 92 ms、82 MiB 分配/帧；`ShapeCache` 的 LRU 是 `VecDeque` 线性扫描（命中即 O(≤1024)）。
- 借鉴：BUI 的 glyph-run cache（一段 run 共用一次光栅）；Rune 明确列为自身缺失项（"Onscreen text has no cached quads"，滚动帧 21–37%）⇒ **这是两家共同的痛点，谁先做谁省**。
- Kytrix 落点：`design-options.md` §3.5 已规划"共享 `Rc<ShapedLayout>`（键含宽度/DPR/语言）+ 16–24 B/字形 run 数据"；补一条"字形 quad 缓存（键：drawn run + 缩放 + 颜色），节点移动时只改平移"。
- 模型收益【算术】：`c_text_layout` 2.0 µs/节点 → 命中共享时 ≈0.2 µs/节点（只做变换），320 节点文本帧 1482 µs → **≈400–500 µs**；分配从 82 MiB/帧降到 run 级复用后的个位数 MiB。
- 成本：中偏大；建议与 P2 文本 pass 重构合并做。

**M3 · 组不透明度：池化离屏 target（带面积下限与桶大小）+ opaque 快路径 + α=0 不发射**
- 现状：逐图元 α 数学不等价（重叠处 `1-(1-a)^n`）、`Primitive::Canvas` 完全不随组淡出（R-22）、无隔离组（R-23）。
- 借鉴：Rune 的 `LayerSpec{opacity}` + **64 px 桶池化 target**（≤2× 所需面积、最小桶下限、两端释放、只覆盖 used rect）+ "不透明容器/单叶走直连实例" + "α=0 不发绘制" + `El::dim(alpha)`（不建 layer 的静态分摊）。见 [README#L3676](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md#L3676)。
- Kytrix 落点：`design-options.md` §3.4 的 `EffectNode` 平表 + `LayerPass`；判据"含 Canvas 的组**强制**离屏"保持；把"桶化 + 面积下限 + 池上限"写进 target 分配器。
- 模型收益：不是帧时收益，而是**语义正确性 + 弹层动画帧的 GPU 成本可控**（一个 40 行 ColorPicker 淡入现在 45 µs，离屏后预计 ≈1 个额外 pass + 1 张 ≤1/16 屏 target）。
- 成本：中偏大（P4 已规划）。

#### P1（紧随其后）

**M4 · 启动路径：分阶段 launch marks + GPU 后台预热后接管 + 首帧 CPU 快路径**
- 借鉴：Rune 的八阶段 launch marks + `prewarm_gpu`（后台建 device/编译 pipeline，"窗口早约 290 ms 交给 GPU"）+ BUI"device on worker thread、首帧走 CPU、丢设备回退"。见 [perf/launch.bench.ts](https://github.com/anomalyco/rune/blob/dev/perf/launch.bench.ts)、[ARCHITECTURE.md#L160](https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md#L160)。
- Kytrix 落点：`App::new` 的字体集/TextContext 冷初始化 ≈1.7 ms 移出首帧路径（并行预热）；首帧先 CPU/最小 pipeline 出图；GPU pipeline 编译与窗口创建并行。目标：**首帧 ≤10 ms 可达且可测**（现在连"首帧"口径都没定，见 Q5）。
- 收益【算术】：现有模型 10k 首帧 6–8 ms，加 1.7 ms 冷字体 ⇒ 8–10 ms，无余量；把冷字体移出 ⇒ 6–8 ms，留 2× 余量。

**M5 · 可观测性：采用 `procwatch` 的形态 + 分段率（先做 P0 度量）**
- 借鉴：`procwatch`（计数分配器/per-thread CPU/footprint/byte gauge/回环 JSON）+ Winc 的"真 app + 环境变量钩子 + 预算"门禁形态 + Rune 的 frame log（wall 与 CPU **分列**，正是它发现"阻塞读"的原因）。
- Kytrix 落点：把 GPU 时间从 `render/windows/compositor.rs:381-404` 接出来；加 `Section::{Build,Layout,Shape,Paint,Encode,Upload,Gpu,Present}`；门禁**不带 `test-support`**。
- 收益：让后面每个阶段可验收（现在"改了不知快没快"）。

**M6 · 布局存储：`Vec` 稠密索引替代 `ahash::HashMap<NodeId, taffy::Cache>` + 去 `Box<Style>`**
- 借鉴：`rune-taffy` `LayoutStore`/`CompactStyle`（taffy 0.15 同版）。
- 收益【算术】：每节点省 ≈250–480 B（hash map 摊销）+ ≈620 B（`Box<Style>` 是 `Node` 的间接层，需与 `NodeHot/NodeCold` 拆分方案合并评估）⇒ 10k 节点从 37 MB 降到 ≈25–28 MB；且布局热路径不再每节点一次哈希查找。

#### P2（可选/后置）

**M7 · 图像：按绘制尺寸解码 + 头信息定尺寸 + 取消**（BUI，[README §5](https://github.com/ppmpreetham/BUI#5-features-at-a-glance)）。金融终端大量头像/小图，收益取决于实际 profile。
**M8 · 无头工具链与参考渲染器**（Rune `--tree/--snap/--script` + `rune-ref` 差分）。Kytrix 有 `test-support`/oracle，但"带 test-support 失真 53×"必须解决；Rune 的"独立 feature + 固定虚拟时钟 + 独立 ref renderer"是解药。
**M9 · 构建 profile 分 crate 调优**（Winc，[Cargo.toml#L109](https://github.com/DEEIX-AI/Winc/blob/dev/Cargo.toml#L109)）。零风险、可立刻做：给 `parley`/`taffy`/`swash`/`skrifa`/`fontique`/`etagere` 单独提 `opt-level`，其余按体积。
**M10 · 解析 spring**（Rune `rune-motion` 或 BUI `spring.c` 的公式）替换 `AnimationSlot` 的数值积分 ⇒ 帧率无关 + 可 seek + 可中断移交。

### 7.3 明确不采用的东西

| 不采用 | 理由 |
|---|---|
| **BUI 整体** | C 核心 + FFI（Kytrix 是纯 Rust workspace）；**无 Metal / 无 Vulkan / 无 WebGPU**（Kytrix 三端原生后端是硬约束）；a11y/IME 仅 Windows；RTL 不整形、无 OTF（Kytrix 需要 CJK+emoji+数值特性）；布局是 int 像素（Kytrix 需要 DPR/分数像素）；外观是 Blender 风格而非金融终端 |
| **Rune 整体** | pre-release 无 release、pin `dev` rev、**不接受 PR**；`[patch.crates-io]` 8 个 crate，其中 **`parley_engine` 会替换 Kytrix 自己的 parley 0.12**；其真实 app 实测 p50 最高 18.4 ms（超自己 8.3 ms 目标 2×）；每节点 ≈8 KB（Kytrix 3.3–3.8 KB）；**无 damage 渲染**（每帧重发全部可见字形，Rune 自测占滚动帧 21–37%） |
| **Winc 整体 / CPUI 整体** | 纯 CPU、immediate-mode（Kytrix 是 retained + 已定应用层 API）；**Winc 无任何无障碍**；CPUI 文本/复杂脚本弱于 parley；Kytrix 已有更强的三端 GPU 后端 |
| **`cpui-render` 作为主渲染器** | 它绑定 swash 整形与 immediate `Frame` API；接入 = 换掉 Kytrix 的 parley + `Scene`/`Lane` + 合成线程，收益不可证 |
| **`wgpu` 替换三端原生后端** | Rune 自己测出"自研后端只省 0.06–0.09 ms/帧（<1.1%）"，但那是**反向**论证：Kytrix 已经拥有原生后端，换 wgpu 是**倒退**（失去 WARP/软件回退控制、失去 present-skip、失去 Vulkan/Metal 精细控制），且 `design-options.md` §1.4 已列"不做 wgpu/Skia/Vello 替换主链路" |
| **BUI/Rune 的"每帧重发全部图元"数据模型** | Kytrix 的 `Scene`/`Lane`/`SceneDelta`/合成线程是为"UI 线程永不 wait GPU + 120fps@1440p"服务的；退回到整帧重发会把 8.33 ms 预算烧在编码上 |

### 7.4 整体替换可行性（在"保留自研引擎 + 应用层重写"前提下）

**结论：不应整体替换。** 三个方案逐一评估（这里的"替换"= 用该项目替代 Kytrix 的 `ui_core`+`ui_kit`，应用层重写，保留窗口/平台/业务层）：

| 方案 | 可行性 | 决定性障碍 | 若强行替换的代价 |
|---|---|---|---|
| **A. 换成 Rune** | 技术上最接近（El/commit 模型 + GPU uber-quad + 三端 a11y + springs + headless 工具） | ① pre-release、pin `dev` rev、**不接受 PR** ⇒ 无上游修复承诺；② `[patch.crates-io]` 8 crate，`parley_engine` 与 Kytrix 自己的 parley 直接冲突；③ **无 damage 渲染**，Kytrix 的"报价密集刷新"场景（大量文本节点高频变更）会落在 Rune 最弱的一条路上（其自测滚动帧 21–37% 在重发字形）；④ 真实 app 未达 120 Hz 目标 | 重写全部应用层 widget（40+ 控件）+ 放弃自研合成线程/三端后端 + 接受"每节点 8 KB、每帧 45k 分配"的内存/分配形态。**净收益为负** |
| **B. 换成 BUI** | 技术上不可行 | ① C 核心 + FFI 边界（Kytrix 是纯 Rust，`forbid(unsafe_code)` 风格）；② **无 Metal/Vulkan**；③ a11y/IME 仅 Windows、RTL 不整形、无 OTF；④ int 像素布局 | 放弃"三端原生后端"这一所有者已定约束 |
| **C. 换成 Winc/CPUI** | 技术上不可行 | ① immediate-mode 与应用层 API 冲突；② **Winc 无 a11y**；③ 纯 CPU，与 Kytrix 的 GPU 后端路线相反；④ 编辑器（等宽文本 + 少图形）≠ 金融终端（密集文本 + 表格 + Canvas 图表 + 浮层） | 放弃 GPU 后端与 a11y，且要重写全部控件 |

**唯一值得重新评估的情形**（留给所有者裁决，见 Q7）：如果**允许放弃三端原生后端 + 接受 pre-release 上游**，Rune 是唯一"架构完整度"接近的方案，且能直接拿到 Element/commit 模型、isolated opacity、launch marks、headless 工具链。但那是**产品级重赌**，不是性能重构。

---

## 8. 许可证结论

### 8.1 事实

| 项目 | 许可证 | 依据 |
|---|---|---|
| **Kytrix** | **GPL-3.0**（`LICENSE` 是 GNU GPL v3 全文；`crates/*/Cargo.toml` **无 `license` 字段**；README 只有 shields.io badge） | `LICENSE:1-2`；`Cargo.toml` 无 license 键 |
| BUI | **GPL-3.0-or-later**；Blender 派生文件 `SPDX: GPL-2.0-or-later` | [README §45](https://github.com/ppmpreetham/BUI#45-license-and-credits)、`LICENSE` |
| Rune | **MIT**（`LICENSE` 首行 "MIT License"，`[workspace.package] license = "MIT"`） | `LICENSE`、[Cargo.toml#L192](https://github.com/anomalyco/rune/blob/dev/Cargo.toml) |
| Winc | **GPL-3.0-or-later**（0.2.0 前为 Apache-2.0） | [README §License](https://github.com/DEEIX-AI/Winc#license)、`NOTICE` |
| CPUI | **Apache-2.0**（渲染器从 Winc 拆出） | [README §License](https://github.com/DEEIX-AI/cpui#license)、`NOTICE` |

### 8.2 结论

1. **GPL 不构成采用障碍**。Kytrix 自身是 GPL-3.0，因此：
   - **BUI / Winc（GPL-3.0-or-later）**：可直接复制/派生。or-later 允许按 v3 使用，与 Kytrix 的 v3 组合无冲突；BUI 的 Blender 派生文件是 `GPL-2.0-or-later`，同样可与 v3 组合（**只有 `GPL-2.0-only` 才与 v3 不兼容**，BUI 明确不是）。
   - **CPUI（Apache-2.0）**：与 GPLv3 兼容（Apache-2.0 与 GPLv2 不兼容，与 **v3 兼容**）。
   - **Rune（MIT）**：可并入任何 GPL 作品，只需保留版权与许可声明。
2. **"BUI 是 GPL 所以我们不能用"这个常见担心在 Kytrix 这里不成立**——反过来说：Kytrix 也**不能**闭源分发（这已是既成事实，不是本次调研带来的新风险）。
3. **真正需要注意的三点**（不是许可证，是工程/合规细节）：
   - **复制代码要保留版权头与 SPDX**（BUI 每个文件都有 `SPDX-License-Identifier`；Rune 是 MIT 需保留 `Copyright (c) 2026 Anomaly`）。建议**只借鉴机制、自己实现**（Q3），避免"文件来源混乱"。
   - **BUI 的第三方组件是混合许可**：Dear ImGui(MIT)、Inter(OFL-1.1)、FreeType(FTL/GPLv2 双许可)、Slug(MIT)、Wuffs(MIT/Apache-2)、libjxl/OpenEXR/AVIF(BSD 系)。若只借鉴思想不受影响；若复制某个具体文件，要看该文件头。
   - **`rune-taffy` / `rune-motion` / `procwatch` 不在 crates.io**（`publish = false` 或不发布）：走 git rev 时，**AGENTS.md §5「所有依赖必须在 workspace 根 `Cargo.toml` 声明」仍然可以满足**（Kytrix 已有 `kytrix_proto` 的 git 依赖先例），但需要一个"版本钉住 + 可离线构建"的策略（Rune 自己写了 `scripts/check_rune_pins.py` 与 `cargo vendor` 方案，可照抄思路）。

---

## 9. 与 Kytrix 约束的冲突清单

| Kytrix 约束（所有者已定） | BUI | Rune | Winc/CPUI | 冲突判定 |
|---|---|---|---|---|
| **三端原生后端保留**（D3D12/Metal/Vulkan） | ❌ 仅 D3D11/12 + GL3.3，无 Metal/Vulkan | ✅ wgpu + 自研 Metal（但以 wgpu 为主） | ❌ 纯 CPU | **BUI/Winc 直接冲突**；Rune 架构满足但需接 patch 表 |
| **accesskit 三端 a11y** | ⚠️ 仅 Windows | ✅ 三端 + web mirror | ❌ 无（Winc）/✅（CPUI 有但绑 immediate mode） | **Winc 直接冲突** |
| **parley 文本栈**（复杂脚本/CJK/emoji） | ❌ FreeType+stb，无 OTF、RTL 不整形 | ✅ parley 0.12（但被 `parley_engine` patch —— **与 Kytrix 的 parley 0.12 冲突**） | ❌ swash 自研 | **Rune 的 patch 表与 Kytrix 直接冲突** |
| **Canvas / 自定义绘制 + 组 α 联动** | ✅ 有 Canvas + effect shader，但无组概念 | ✅ `El::effect` + `Primitive` 级 layer | ✅ 有 Canvas | 相当 |
| **retained + 应用层可破坏重写** | ✅ retained | ✅ retained（Element/commit） | ❌ immediate mode | **Winc/CPUI 冲突** |
| **不写注释 / 无兼容层 / 过时设计直接删** | — | — | — | 引用外部代码若带注释，需重写（与 AGENTS.md §1.6 冲突）⇒ **支持"只借鉴机制"** |
| **GPL-3.0** | ✅ 兼容 | ✅ 兼容 | ✅ 兼容 | **无冲突** |

---

## 10. 待所有者裁决的问题（不自行决定）

> 以下每一条都会改变本次重构的取舍，请逐条给结论；未裁决前，本报告的建议按"最小假设"给出。

**Q1 · Kytrix 的确切许可证表述是什么？**
`LICENSE` 是 GPLv3 全文，但 `Cargo.toml`/`README` 没有 `license` 字段，也没有写明 "only" 还是 "or later"。这不影响本次结论（三种来源都兼容），但影响：① 是否需要补 `license = "GPL-3.0-only"` 或 `"GPL-3.0-or-later"`；② 是否允许未来闭源分发（若不允许，则与今天一致；若允许，则**连 Kytrix 现有代码本身**都要重做许可安排——这不是本次调研的范围，但必须提前知道）。

**Q2 · 是否允许引入「非 crates.io」依赖（git rev / vendor）？**
`procwatch`、`rune-taffy`、`rune-motion` 都未发布。Kytrix 已有 `kytrix_proto` 的 git 依赖先例，但那是自家仓库；引入第三方 git 依赖需要"钉住 + 离线可构建 + 升级流程"的策略。选项：(a) 允许 git rev；(b) 允许 vendor 少量源文件进 `tools/`；(c) 一律只借鉴不依赖（则 `procwatch` 的收益要用自研替代）。

**Q3 · 「借鉴机制」与「复制代码」的边界？**
三项目许可证都允许复制（§8）。工程上建议"读源码 → 按 Kytrix 架构重写"（避免注释/风格/所有权混乱，也避免 AGENTS.md §1.6 冲突），但成本更高。请明确：是否接受**逐文件复制 + 保留 SPDX/版权 + 重写注释**？还是**只允许机制借鉴**？

**Q4 · 是否引入「CPU 光栅化后端」作为 WARP/集显验收代理的替代？**
`design-options.md` §4.6 的悬置问题：WARP 比硬件慢 190–575×（4–11 ms/帧）且与负载不相关，不能当填充率代理。CPUI 自述 6K 全屏 0.545 ms（**但含 base/cover 跳过铺底，且离屏无呈现，不可直接等价**）；BUI 自述 520×900 完整帧 0.7 ms。选项：(a) 保持"GPU + WARP 代理"并接受口径不确定性；(b) 新增 CPU 后端作为**可确定的**填充率基线（工作量≈一个 `cpui-render` 级别的光栅器）；(c) 改用 Iris/真机集显做代理。**这是验收口径问题，必须所有者定。**

**Q5 · "UI 首帧 ≤10 ms"的口径？**
起点是 `App::new` 还是进程启动？终点是"CPU 提交首帧"还是"首帧上屏（含 GPU 第一帧）"？是否含首帧字形光栅（CJK 数百字形 1–2 ms）与字体集初始化（≈1.7 ms）？口径不同，可达性结论差 2 倍（`design-options.md` §1.4 已把这条列为待定）。

**Q6 · 是否接受「paint-entry 哈希 diff」取代/并存于 dirty 位？**
这是**架构级**选择：diff 是每帧 O(节点) 常数成本（几 ns/节点）但**不依赖调用方正确标脏**；dirty 位是 O(1) 但要求所有变更路径都标脏（Kytrix 现在 14+ 处 `mark_*`，且 B5 的继承/组效果会继续踩这条）。选项：(a) 纯 dirty 位 + 严格审计；(b) dirty 位为主 + diff 作 debug/兜底（`debug_assert` 期跑）；(c) diff 为主 + dirty 位作加速提示。**建议 (c)**，但需要所有者确认可以接受"每帧每节点一次哈希"。

**Q7 · 是否要重新评估"整体换成 Rune"？**
本报告结论是**不换**（§7.4）。但若所有者愿意放弃三端原生后端、接受 pre-release 上游（无 PR 通道、pin `dev` rev、8 个 patch crate），Rune 是唯一架构完整度接近的方案。**这是产品级决策，不由调研方决定。**

**Q8 · 门禁的机器与口径谁定？**
Winc 的预算式门禁（startup 200 ms / scroll p95 2.0 ms / key p95 4.0 ms）是**按一台机器标定**的；Rune 明确写"Reference devices get pinned before any number becomes a gate（120 Hz Apple-silicon Mac 与 ProMotion iPhone，绝不是开发者的桌面显示器）"。Kytrix 需要同样一条明文：**哪台机器、什么分辨率/DPR、哪几个场景、哪个分位数**。否则 B8 之后的所有门禁都不可复现。

---

## 11. 参考链接（一手）

### BUI
- 仓库与 README（Part V 性能）：<https://github.com/ppmpreetham/BUI>
- 架构：<https://github.com/ppmpreetham/BUI/blob/main/ARCHITECTURE.md>
- damage / `reach` / `shown` 实现：<https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L484-L560>、<https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_core.c#L628-L665>
- 节点结构（`shown`/`reach`/vtable）：<https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_intern.h#L443-L530>、`BK_MAX_DIRTY`：<https://github.com/ppmpreetham/BUI/blob/main/kit/intern/kit_intern.h#L599>
- 闭式 spring：<https://github.com/ppmpreetham/BUI/blob/main/kit/intern/anim/spring.c>
- 动画 API 文档：<https://github.com/ppmpreetham/BUI/blob/main/docs/animation-api.md>、效果成本：<https://github.com/ppmpreetham/BUI/blob/main/docs/effects-performance.md>
- 基准与原始数据：<https://github.com/ppmpreetham/BUI/blob/main/bench/run.py>、<https://github.com/ppmpreetham/BUI/blob/main/bench/results.json>
- GPU/CPU 像素一致性测试：<https://github.com/ppmpreetham/BUI/blob/main/gpu/tests/test_gpu_parity.c>
- a11y crate：<https://github.com/ppmpreetham/BUI/tree/main/platform/a11y>
- 许可证：<https://github.com/ppmpreetham/BUI/blob/main/LICENSE>、<https://github.com/ppmpreetham/BUI/blob/main/THIRD_PARTY_NOTICES.md>

### Rune
- 仓库与 README：<https://github.com/anomalyco/rune>
- 架构：<https://github.com/anomalyco/rune/blob/dev/ARCHITECTURE.md>
- 计划与目标：<https://github.com/anomalyco/rune/blob/dev/PLAN.md>
- 真实应用瓶颈：<https://github.com/anomalyco/rune/blob/dev/research/33-real-bottlenecks.md>
- Taffy/Parley/Rune 成本归因：<https://github.com/anomalyco/rune/blob/dev/research/31-layout-text-cost.md>
- 滚动帧 CPU：<https://github.com/anomalyco/rune/blob/dev/research/29-scroll-frame-cpu.md>
- wgpu vs 原生后端成本：<https://github.com/anomalyco/rune/blob/dev/research/35-wgpu-vulkan-dx12-cost.md>
- 启动基准（launch marks / strobe）：<https://github.com/anomalyco/rune/blob/dev/perf/launch.bench.ts>、<https://github.com/anomalyco/rune/blob/dev/perf/strobe.json>
- crate 文档（isolated opacity / a11y / measured / depending on Rune）：<https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md>
- 紧凑布局存储：<https://github.com/anomalyco/rune/tree/dev/crates/rune-taffy>
- 动画运行时：<https://github.com/anomalyco/rune/tree/dev/crates/rune-motion>
- 进程/内存观测：<https://github.com/anomalyco/rune/blob/dev/crates/procwatch/Cargo.toml>
- 许可证与 patch 表：<https://github.com/anomalyco/rune/blob/dev/LICENSE>、<https://github.com/anomalyco/rune/blob/dev/Cargo.toml#L115>

### Winc / CPUI
- Winc 仓库与 README（性能表）：<https://github.com/DEEIX-AI/Winc>
- Winc 基准与预算：<https://github.com/DEEIX-AI/Winc/blob/dev/xtask/src/bench.rs>
- Winc 依赖与构建 profile：<https://github.com/DEEIX-AI/Winc/blob/dev/Cargo.toml>
- Winc 静态区域缓存：<https://github.com/DEEIX-AI/Winc/blob/dev/crates/winc-app/src/app/animation.rs>
- CPUI 仓库与 README：<https://github.com/DEEIX-AI/cpui>
- CPUI 性能与预算：<https://cpui.io/guides/performance/>
- CPUI damage（paint-entry diff）：<https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui/src/context/damage.rs>
- CPUI `Region`（≤3 矩形）：<https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/region.rs>
- CPUI 行带并行：<https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/parallel.rs>
- CPUI 渲染器 damage/base/cover API：<https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/src/renderer.rs>
- CPUI 基准程序：<https://github.com/DEEIX-AI/cpui/blob/dev/tools/cpui-bench/src/main.rs>
- CPUI 依赖与呈现路径：<https://github.com/DEEIX-AI/cpui/blob/dev/crates/cpui-render/Cargo.toml>

---

## 附：本次调研对 `design-options.md` 的影响（一句话每条）

1. §1.1 的 B1（增量不是 O(dirty)）**得到外部佐证与解法**：BUI 用 `reach` 几何裁剪解决了同一问题；CPUI 用 paint-entry diff 解决了"damage 从哪来"。
2. §1.1 的 B2（文本超线性）**被 Rune 独立复现**（其自测滚动帧 21–37% 在重发字形、50 KB 字段 parley 97.8%），说明这不是 Kytrix 独有的实现问题，而是"每节点独占排版对象"的形态问题。
3. §1.1 的 B5（组 α）**有了可抄的实现**（Rune isolated opacity 的 64 px 桶 + opaque 快路径 + α=0 不发射）。
4. §1.1 的 B8（可观测性）**有了可用的现成组件**（`procwatch`）与两种门禁形态（Winc 预算式、Rune launch marks + frame log）。
5. §1.4 的"不做清单"（wgpu/Skia/Vello 替换主链路、ECS、三树、独立布局树）**维持不变**，且被 Rune 自己的 wgpu 成本研究反向支持（自研后端只值 <0.1 ms/帧，Kytrix 已有原生后端）。
6. §7-Q5（WARP 代理口径）**新增一条候选**：CPU 光栅化后端（CPUI 路线）作为"可确定的填充率基线"，但必须先按 Kytrix 场景实测，不能引用 CPUI 的 6K 数字。
