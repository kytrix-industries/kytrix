# ui_core 测试质量清单

> 本文件由 `cargo xtask test-inventory` 生成，请勿手工编辑。
> 复现比对：`cargo xtask test-inventory --check`（不一致时退出码为 1）；本阶段未接入 CI 阻断（PLAN M0 退出标准）。
> 清单反映生成时工作树的内容：`crates/ui_core` 改动后必须重新生成，否则 `--check` 会失败。
> 用途：PLAN M0-02 / Q-01 / D20 的测试质量清点——实现锁定测试、cfg 插桩与协议假设；本阶段只清点分类，不删除测试、不改行为。

## 生成规则

- 扫描范围：`crates/ui_core/src` 与（存在时）`crates/ui_core/examples` 下全部 `.rs` 文件，本次共 319 个（src 307、examples 12）。
- 匹配方式：逐行文本匹配，不解析语法；每个匹配记一处，位置为仓库相对路径与 1 起行号。
- 确定性：文件按相对路径字典序、行号升序；路径统一使用 `/`；输出无时间戳、无绝对路径、无主机信息。
- `cfg(feature = "X")`：统计 `feature = "X"` 的出现处，覆盖 `cfg`、`cfg!`、`cfg_attr` 以及 `all`/`any`/`not` 组合，等价空白写法也计入。
- `include_str!`：统计全部出现处（PLAN 将其视为实现锁定与协议假设的候选来源）。
- `#[ignore]`：统计 `#[ignore` 的出现处，含 `#[ignore = "..."]`。
- 阈值：单文件同一类别出现 20 处及以上标记为高密度文件（用于优先审查，不改变统计口径）；重点文件表取全部类别合计不低于阈值的前 10 个文件。

## 口径与限制

- 计数口径：汇总、分文件计数与出现位置默认同时包含 `crates/ui_core/src` 与 `crates/ui_core/examples`；汇总表的 `其中 src`/`其中 examples` 两列给出拆分，examples 归属按路径前缀 `crates/ui_core/examples/` 判定。高密度阈值按合计计；与两份审查报告对齐时使用 `其中 src` 列。
- `cfg(feature = "X")` 限制：`feature` 必须是独立标识符且后接 `=` 与精确引号名（容忍空白差异）；feature 别名或宏间接生成的配置不会被识别，`cfg` 之外的 feature 名单文本也不计入。
- `include_str!` 限制：只匹配连续字面文本 `include_str!`；`include_str !(...)`（token 间有空白）、宏别名或宏转发等写法会漏计。
- `#[ignore]` 限制：只匹配连续字面文本 `#[ignore`；`# [ ignore ]`、`#[cfg_attr(..., ignore)]` 或第三方测试框架的忽略机制会漏计。
- 上述变体若将来被引入，本清单会漏计；应在同一提交内更新匹配规则并重新生成（`--check` 会因文件过期而失败）。

## 汇总

| 编号 | 类别 | 出现处 | 其中 src | 其中 examples | 涉及文件 | 高密度文件（单文件 ≥ 20 处） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | `cfg(feature = "test-support")` | 587 | 576 | 11 | 87 | 9 |
| 2 | `cfg(feature = "perf-probe")` | 403 | 395 | 8 | 43 | 8 |
| 3 | `cfg(feature = "automation")` | 11 | 11 | 0 | 4 | 0 |
| 4 | `cfg(feature = "hud")` | 75 | 69 | 6 | 18 | 0 |
| 5 | `include_str!` | 0 | 0 | 0 | 0 | 0 |
| 6 | `#[ignore]` | 3 | 3 | 0 | 2 | 0 |
| — | cfg 插桩合计（四个 feature） | 1076 | 1051 | 25 | 96 | 19 |
| — | 全部类别合计 | 1079 | 1054 | 25 | 97 | 19 |

## 重点文件

全部类别合计不低于 20 处的前 10 个文件（合计降序、路径升序）。

| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `crates/ui_core/src/render/windows/renderer.rs` | 35 | 28 | 0 | 5 | 0 | 0 | 68 |
| `crates/ui_core/src/render/macos/renderer.rs` | 35 | 23 | 0 | 6 | 0 | 0 | 64 |
| `crates/ui_core/src/popup/tests.rs` | 63 | 0 | 0 | 0 | 0 | 0 | 63 |
| `crates/ui_core/src/window.rs` | 34 | 17 | 0 | 12 | 0 | 0 | 63 |
| `crates/ui_core/src/render/linux/renderer.rs` | 28 | 21 | 0 | 5 | 0 | 0 | 54 |
| `crates/ui_core/src/render/macos/compositor.rs` | 16 | 36 | 0 | 0 | 0 | 0 | 52 |
| `crates/ui_core/src/render/linux/compositor.rs` | 12 | 37 | 0 | 0 | 0 | 0 | 49 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 | 1 | 0 | 0 | 0 | 0 | 45 |
| `crates/ui_core/src/app.rs` | 27 | 4 | 4 | 7 | 0 | 0 | 42 |
| `crates/ui_core/src/render/stats.rs` | 0 | 35 | 0 | 0 | 0 | 0 | 35 |

## 1. `cfg(feature = "test-support")`

- 出现处：587（其中 src 576、examples 11）
- 涉及文件：87
- 高密度文件（单文件 ≥ 20 处）：9

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/popup/tests.rs` | 63 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 |
| `crates/ui_core/src/render/macos/renderer.rs` | 35 |
| `crates/ui_core/src/render/windows/renderer.rs` | 35 |
| `crates/ui_core/src/window.rs` | 34 |
| `crates/ui_core/src/render/linux/renderer.rs` | 28 |
| `crates/ui_core/src/app.rs` | 27 |
| `crates/ui_core/src/app/invalidate_tests.rs` | 23 |
| `crates/ui_core/src/paint/pass.rs` | 20 |
| `crates/ui_core/src/node/tree.rs` | 16 |
| `crates/ui_core/src/render/macos/compositor.rs` | 16 |
| `crates/ui_core/src/app/virtual_list.rs` | 13 |
| `crates/ui_core/src/a11y/adapter.rs` | 12 |
| `crates/ui_core/src/render/linux/compositor.rs` | 12 |
| `crates/ui_core/src/render/windows/compositor.rs` | 12 |
| `crates/ui_core/src/window/frame.rs` | 12 |
| `crates/ui_core/src/app/probe.rs` | 11 |
| `crates/ui_core/src/window/record.rs` | 11 |
| `crates/ui_core/src/app/frame.rs` | 10 |
| `crates/ui_core/src/app/text_pass.rs` | 9 |
| `crates/ui_core/src/window/resources.rs` | 8 |
| `crates/ui_core/examples/demo/scene.rs` | 6 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 6 |
| `crates/ui_core/src/window/paint.rs` | 6 |
| `crates/ui_core/src/error.rs` | 5 |
| `crates/ui_core/src/render/compose.rs` | 5 |
| `crates/ui_core/src/text/context.rs` | 5 |
| `crates/ui_core/src/app/window_set.rs` | 4 |
| `crates/ui_core/src/node/tree/arena.rs` | 4 |
| `crates/ui_core/src/node/tree/traverse.rs` | 4 |
| `crates/ui_core/src/render/damage.rs` | 4 |
| `crates/ui_core/src/render/macos/queue.rs` | 4 |
| `crates/ui_core/src/app/a11y.rs` | 3 |
| `crates/ui_core/src/app/animation.rs` | 3 |
| `crates/ui_core/src/app/signal_api.rs` | 3 |
| `crates/ui_core/src/node/signal.rs` | 3 |
| `crates/ui_core/src/node/tree/content.rs` | 3 |
| `crates/ui_core/src/node/tree/dirty.rs` | 3 |
| `crates/ui_core/src/paint/instance.rs` | 3 |
| `crates/ui_core/src/platform/macos/event_loop.rs` | 3 |
| `crates/ui_core/src/render/windows/device.rs` | 3 |
| `crates/ui_core/src/window/a11y.rs` | 3 |
| `crates/ui_core/src/a11y.rs` | 2 |
| `crates/ui_core/src/app/canvas_text.rs` | 2 |
| `crates/ui_core/src/app/interaction_tests.rs` | 2 |
| `crates/ui_core/src/app/tests.rs` | 2 |
| `crates/ui_core/src/paint/style.rs` | 2 |
| `crates/ui_core/src/render/linux/layer.rs` | 2 |
| `crates/ui_core/src/render/macos/layer.rs` | 2 |
| `crates/ui_core/src/render/windows/layer.rs` | 2 |
| `crates/ui_core/examples/demo/scene/a11y.rs` | 1 |
| `crates/ui_core/examples/demo/scene/cjk.rs` | 1 |
| `crates/ui_core/examples/demo/scene/ime.rs` | 1 |
| `crates/ui_core/examples/demo/scene/perf_baseline.rs` | 1 |
| `crates/ui_core/examples/demo/scene/swatch.rs` | 1 |
| `crates/ui_core/src/app/geometry.rs` | 1 |
| `crates/ui_core/src/app/inherit.rs` | 1 |
| `crates/ui_core/src/app/input.rs` | 1 |
| `crates/ui_core/src/app/resources_tests.rs` | 1 |
| `crates/ui_core/src/app/scroll.rs` | 1 |
| `crates/ui_core/src/app/style_pass.rs` | 1 |
| `crates/ui_core/src/app/timer.rs` | 1 |
| `crates/ui_core/src/focus.rs` | 1 |
| `crates/ui_core/src/interaction.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/node/dependency.rs` | 1 |
| `crates/ui_core/src/paint/geometry.rs` | 1 |
| `crates/ui_core/src/paint/geometry_builder.rs` | 1 |
| `crates/ui_core/src/paint/scene.rs` | 1 |
| `crates/ui_core/src/perf/probe.rs` | 1 |
| `crates/ui_core/src/perf/profile.rs` | 1 |
| `crates/ui_core/src/platform/windows/event_loop/tests.rs` | 1 |
| `crates/ui_core/src/render/chain.rs` | 1 |
| `crates/ui_core/src/render/frame.rs` | 1 |
| `crates/ui_core/src/render/layer.rs` | 1 |
| `crates/ui_core/src/render/layer/plan.rs` | 1 |
| `crates/ui_core/src/render/linux.rs` | 1 |
| `crates/ui_core/src/render/linux/memory.rs` | 1 |
| `crates/ui_core/src/render/macos.rs` | 1 |
| `crates/ui_core/src/render/timer.rs` | 1 |
| `crates/ui_core/src/render/windows.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/timings.rs` | 1 |
| `crates/ui_core/src/render/windows/queue.rs` | 1 |
| `crates/ui_core/src/test_support/pixels.rs` | 1 |
| `crates/ui_core/src/window/surface.rs` | 1 |
| `crates/ui_core/src/window/tests.rs` | 1 |

### 出现位置

- `crates/ui_core/examples/demo/scene.rs:13`
- `crates/ui_core/examples/demo/scene.rs:19`
- `crates/ui_core/examples/demo/scene.rs:535`
- `crates/ui_core/examples/demo/scene.rs:540`
- `crates/ui_core/examples/demo/scene.rs:545`
- `crates/ui_core/examples/demo/scene.rs:551`
- `crates/ui_core/examples/demo/scene/a11y.rs:384`
- `crates/ui_core/examples/demo/scene/cjk.rs:85`
- `crates/ui_core/examples/demo/scene/ime.rs:570`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:822`
- `crates/ui_core/examples/demo/scene/swatch.rs:127`
- `crates/ui_core/src/a11y.rs:671`
- `crates/ui_core/src/a11y.rs:678`
- `crates/ui_core/src/a11y/adapter.rs:49`
- `crates/ui_core/src/a11y/adapter.rs:63`
- `crates/ui_core/src/a11y/adapter.rs:83`
- `crates/ui_core/src/a11y/adapter.rs:96`
- `crates/ui_core/src/a11y/adapter.rs:116`
- `crates/ui_core/src/a11y/adapter.rs:184`
- `crates/ui_core/src/a11y/adapter.rs:190`
- `crates/ui_core/src/a11y/adapter.rs:214`
- `crates/ui_core/src/a11y/adapter.rs:1249`
- `crates/ui_core/src/a11y/adapter.rs:1284`
- `crates/ui_core/src/a11y/adapter.rs:1345`
- `crates/ui_core/src/a11y/adapter.rs:1823`
- `crates/ui_core/src/app.rs:115`
- `crates/ui_core/src/app.rs:128`
- `crates/ui_core/src/app.rs:369`
- `crates/ui_core/src/app.rs:382`
- `crates/ui_core/src/app.rs:427`
- `crates/ui_core/src/app.rs:542`
- `crates/ui_core/src/app.rs:547`
- `crates/ui_core/src/app.rs:552`
- `crates/ui_core/src/app.rs:680`
- `crates/ui_core/src/app.rs:690`
- `crates/ui_core/src/app.rs:913`
- `crates/ui_core/src/app.rs:1040`
- `crates/ui_core/src/app.rs:1646`
- `crates/ui_core/src/app.rs:1652`
- `crates/ui_core/src/app.rs:1657`
- `crates/ui_core/src/app.rs:1699`
- `crates/ui_core/src/app.rs:1704`
- `crates/ui_core/src/app.rs:1717`
- `crates/ui_core/src/app.rs:1968`
- `crates/ui_core/src/app.rs:1973`
- `crates/ui_core/src/app.rs:2010`
- `crates/ui_core/src/app.rs:2079`
- `crates/ui_core/src/app.rs:2082`
- `crates/ui_core/src/app.rs:2096`
- `crates/ui_core/src/app.rs:2104`
- `crates/ui_core/src/app.rs:2107`
- `crates/ui_core/src/app.rs:2110`
- `crates/ui_core/src/app/a11y.rs:189`
- `crates/ui_core/src/app/a11y.rs:196`
- `crates/ui_core/src/app/a11y.rs:207`
- `crates/ui_core/src/app/animation.rs:1271`
- `crates/ui_core/src/app/animation.rs:1276`
- `crates/ui_core/src/app/animation.rs:2131`
- `crates/ui_core/src/app/canvas_text.rs:220`
- `crates/ui_core/src/app/canvas_text.rs:229`
- `crates/ui_core/src/app/frame.rs:6`
- `crates/ui_core/src/app/frame.rs:194`
- `crates/ui_core/src/app/frame.rs:356`
- `crates/ui_core/src/app/frame.rs:381`
- `crates/ui_core/src/app/frame.rs:590`
- `crates/ui_core/src/app/frame.rs:594`
- `crates/ui_core/src/app/frame.rs:599`
- `crates/ui_core/src/app/frame.rs:603`
- `crates/ui_core/src/app/frame.rs:612`
- `crates/ui_core/src/app/frame.rs:616`
- `crates/ui_core/src/app/geometry.rs:131`
- `crates/ui_core/src/app/inherit.rs:21`
- `crates/ui_core/src/app/input.rs:293`
- `crates/ui_core/src/app/interaction_tests.rs:803`
- `crates/ui_core/src/app/interaction_tests.rs:1078`
- `crates/ui_core/src/app/invalidate_tests.rs:183`
- `crates/ui_core/src/app/invalidate_tests.rs:221`
- `crates/ui_core/src/app/invalidate_tests.rs:385`
- `crates/ui_core/src/app/invalidate_tests.rs:407`
- `crates/ui_core/src/app/invalidate_tests.rs:442`
- `crates/ui_core/src/app/invalidate_tests.rs:487`
- `crates/ui_core/src/app/invalidate_tests.rs:522`
- `crates/ui_core/src/app/invalidate_tests.rs:532`
- `crates/ui_core/src/app/invalidate_tests.rs:540`
- `crates/ui_core/src/app/invalidate_tests.rs:710`
- `crates/ui_core/src/app/invalidate_tests.rs:814`
- `crates/ui_core/src/app/invalidate_tests.rs:851`
- `crates/ui_core/src/app/invalidate_tests.rs:907`
- `crates/ui_core/src/app/invalidate_tests.rs:980`
- `crates/ui_core/src/app/invalidate_tests.rs:1038`
- `crates/ui_core/src/app/invalidate_tests.rs:1101`
- `crates/ui_core/src/app/invalidate_tests.rs:1157`
- `crates/ui_core/src/app/invalidate_tests.rs:1213`
- `crates/ui_core/src/app/invalidate_tests.rs:1275`
- `crates/ui_core/src/app/invalidate_tests.rs:1326`
- `crates/ui_core/src/app/invalidate_tests.rs:1374`
- `crates/ui_core/src/app/invalidate_tests.rs:1456`
- `crates/ui_core/src/app/invalidate_tests.rs:1510`
- `crates/ui_core/src/app/multi_window_tests.rs:2`
- `crates/ui_core/src/app/multi_window_tests.rs:248`
- `crates/ui_core/src/app/multi_window_tests.rs:321`
- `crates/ui_core/src/app/multi_window_tests.rs:426`
- `crates/ui_core/src/app/multi_window_tests.rs:504`
- `crates/ui_core/src/app/multi_window_tests.rs:610`
- `crates/ui_core/src/app/probe.rs:3`
- `crates/ui_core/src/app/probe.rs:9`
- `crates/ui_core/src/app/probe.rs:14`
- `crates/ui_core/src/app/probe.rs:19`
- `crates/ui_core/src/app/probe.rs:78`
- `crates/ui_core/src/app/probe.rs:84`
- `crates/ui_core/src/app/probe.rs:90`
- `crates/ui_core/src/app/probe.rs:112`
- `crates/ui_core/src/app/probe.rs:150`
- `crates/ui_core/src/app/probe.rs:165`
- `crates/ui_core/src/app/probe.rs:177`
- `crates/ui_core/src/app/resources_tests.rs:793`
- `crates/ui_core/src/app/scroll.rs:469`
- `crates/ui_core/src/app/signal_api.rs:2`
- `crates/ui_core/src/app/signal_api.rs:6`
- `crates/ui_core/src/app/signal_api.rs:62`
- `crates/ui_core/src/app/style_pass.rs:19`
- `crates/ui_core/src/app/tests.rs:868`
- `crates/ui_core/src/app/tests.rs:2310`
- `crates/ui_core/src/app/text_edit_tests.rs:1090`
- `crates/ui_core/src/app/text_edit_tests.rs:1140`
- `crates/ui_core/src/app/text_edit_tests.rs:2971`
- `crates/ui_core/src/app/text_edit_tests.rs:4737`
- `crates/ui_core/src/app/text_edit_tests.rs:4759`
- `crates/ui_core/src/app/text_edit_tests.rs:4781`
- `crates/ui_core/src/app/text_edit_tests.rs:4795`
- `crates/ui_core/src/app/text_edit_tests.rs:4805`
- `crates/ui_core/src/app/text_edit_tests.rs:4860`
- `crates/ui_core/src/app/text_edit_tests.rs:4907`
- `crates/ui_core/src/app/text_edit_tests.rs:4987`
- `crates/ui_core/src/app/text_edit_tests.rs:5035`
- `crates/ui_core/src/app/text_edit_tests.rs:5077`
- `crates/ui_core/src/app/text_edit_tests.rs:5147`
- `crates/ui_core/src/app/text_edit_tests.rs:5203`
- `crates/ui_core/src/app/text_edit_tests.rs:5246`
- `crates/ui_core/src/app/text_edit_tests.rs:5270`
- `crates/ui_core/src/app/text_edit_tests.rs:5280`
- `crates/ui_core/src/app/text_edit_tests.rs:5309`
- `crates/ui_core/src/app/text_edit_tests.rs:5321`
- `crates/ui_core/src/app/text_edit_tests.rs:5335`
- `crates/ui_core/src/app/text_edit_tests.rs:5400`
- `crates/ui_core/src/app/text_edit_tests.rs:5434`
- `crates/ui_core/src/app/text_edit_tests.rs:5505`
- `crates/ui_core/src/app/text_edit_tests.rs:5536`
- `crates/ui_core/src/app/text_edit_tests.rs:5576`
- `crates/ui_core/src/app/text_edit_tests.rs:5649`
- `crates/ui_core/src/app/text_edit_tests.rs:5697`
- `crates/ui_core/src/app/text_edit_tests.rs:5780`
- `crates/ui_core/src/app/text_edit_tests.rs:5816`
- `crates/ui_core/src/app/text_edit_tests.rs:5872`
- `crates/ui_core/src/app/text_edit_tests.rs:5894`
- `crates/ui_core/src/app/text_edit_tests.rs:5910`
- `crates/ui_core/src/app/text_edit_tests.rs:5939`
- `crates/ui_core/src/app/text_edit_tests.rs:5951`
- `crates/ui_core/src/app/text_edit_tests.rs:5971`
- `crates/ui_core/src/app/text_edit_tests.rs:6032`
- `crates/ui_core/src/app/text_edit_tests.rs:6075`
- `crates/ui_core/src/app/text_edit_tests.rs:6120`
- `crates/ui_core/src/app/text_edit_tests.rs:6157`
- `crates/ui_core/src/app/text_edit_tests.rs:6236`
- `crates/ui_core/src/app/text_edit_tests.rs:6285`
- `crates/ui_core/src/app/text_edit_tests.rs:7554`
- `crates/ui_core/src/app/text_edit_tests.rs:8783`
- `crates/ui_core/src/app/text_pass.rs:490`
- `crates/ui_core/src/app/text_pass.rs:519`
- `crates/ui_core/src/app/text_pass.rs:536`
- `crates/ui_core/src/app/text_pass.rs:2599`
- `crates/ui_core/src/app/text_pass.rs:2861`
- `crates/ui_core/src/app/text_pass.rs:2928`
- `crates/ui_core/src/app/text_pass.rs:2970`
- `crates/ui_core/src/app/text_pass.rs:2997`
- `crates/ui_core/src/app/text_pass.rs:3287`
- `crates/ui_core/src/app/timer.rs:125`
- `crates/ui_core/src/app/virtual_list.rs:391`
- `crates/ui_core/src/app/virtual_list.rs:981`
- `crates/ui_core/src/app/virtual_list.rs:1303`
- `crates/ui_core/src/app/virtual_list.rs:1316`
- `crates/ui_core/src/app/virtual_list.rs:1418`
- `crates/ui_core/src/app/virtual_list.rs:1428`
- `crates/ui_core/src/app/virtual_list.rs:1437`
- `crates/ui_core/src/app/virtual_list.rs:1445`
- `crates/ui_core/src/app/virtual_list.rs:1561`
- `crates/ui_core/src/app/virtual_list.rs:1602`
- `crates/ui_core/src/app/virtual_list.rs:1954`
- `crates/ui_core/src/app/virtual_list.rs:2034`
- `crates/ui_core/src/app/virtual_list.rs:2231`
- `crates/ui_core/src/app/window_set.rs:292`
- `crates/ui_core/src/app/window_set.rs:300`
- `crates/ui_core/src/app/window_set.rs:302`
- `crates/ui_core/src/app/window_set.rs:315`
- `crates/ui_core/src/error.rs:369`
- `crates/ui_core/src/error.rs:423`
- `crates/ui_core/src/error.rs:447`
- `crates/ui_core/src/error.rs:506`
- `crates/ui_core/src/error.rs:515`
- `crates/ui_core/src/focus.rs:6`
- `crates/ui_core/src/interaction.rs:1049`
- `crates/ui_core/src/lib.rs:24`
- `crates/ui_core/src/node/dependency.rs:63`
- `crates/ui_core/src/node/signal.rs:516`
- `crates/ui_core/src/node/signal.rs:521`
- `crates/ui_core/src/node/signal.rs:526`
- `crates/ui_core/src/node/tree.rs:15`
- `crates/ui_core/src/node/tree.rs:888`
- `crates/ui_core/src/node/tree.rs:905`
- `crates/ui_core/src/node/tree.rs:928`
- `crates/ui_core/src/node/tree.rs:953`
- `crates/ui_core/src/node/tree.rs:1096`
- `crates/ui_core/src/node/tree.rs:1101`
- `crates/ui_core/src/node/tree.rs:1339`
- `crates/ui_core/src/node/tree.rs:1764`
- `crates/ui_core/src/node/tree.rs:1890`
- `crates/ui_core/src/node/tree.rs:1894`
- `crates/ui_core/src/node/tree.rs:1899`
- `crates/ui_core/src/node/tree.rs:2430`
- `crates/ui_core/src/node/tree.rs:2567`
- `crates/ui_core/src/node/tree.rs:2602`
- `crates/ui_core/src/node/tree.rs:2607`
- `crates/ui_core/src/node/tree/arena.rs:71`
- `crates/ui_core/src/node/tree/arena.rs:88`
- `crates/ui_core/src/node/tree/arena.rs:111`
- `crates/ui_core/src/node/tree/arena.rs:702`
- `crates/ui_core/src/node/tree/content.rs:1859`
- `crates/ui_core/src/node/tree/content.rs:1862`
- `crates/ui_core/src/node/tree/content.rs:2084`
- `crates/ui_core/src/node/tree/dirty.rs:418`
- `crates/ui_core/src/node/tree/dirty.rs:429`
- `crates/ui_core/src/node/tree/dirty.rs:438`
- `crates/ui_core/src/node/tree/traverse.rs:9`
- `crates/ui_core/src/node/tree/traverse.rs:20`
- `crates/ui_core/src/node/tree/traverse.rs:39`
- `crates/ui_core/src/node/tree/traverse.rs:50`
- `crates/ui_core/src/paint/geometry.rs:28`
- `crates/ui_core/src/paint/geometry_builder.rs:632`
- `crates/ui_core/src/paint/instance.rs:205`
- `crates/ui_core/src/paint/instance.rs:214`
- `crates/ui_core/src/paint/instance.rs:219`
- `crates/ui_core/src/paint/pass.rs:5`
- `crates/ui_core/src/paint/pass.rs:57`
- `crates/ui_core/src/paint/pass.rs:80`
- `crates/ui_core/src/paint/pass.rs:106`
- `crates/ui_core/src/paint/pass.rs:131`
- `crates/ui_core/src/paint/pass.rs:284`
- `crates/ui_core/src/paint/pass.rs:307`
- `crates/ui_core/src/paint/pass.rs:923`
- `crates/ui_core/src/paint/pass.rs:925`
- `crates/ui_core/src/paint/pass.rs:1239`
- `crates/ui_core/src/paint/pass.rs:2269`
- `crates/ui_core/src/paint/pass.rs:2331`
- `crates/ui_core/src/paint/pass.rs:2675`
- `crates/ui_core/src/paint/pass.rs:2801`
- `crates/ui_core/src/paint/pass.rs:2915`
- `crates/ui_core/src/paint/pass.rs:3053`
- `crates/ui_core/src/paint/pass.rs:4308`
- `crates/ui_core/src/paint/pass.rs:4344`
- `crates/ui_core/src/paint/pass.rs:7680`
- `crates/ui_core/src/paint/pass.rs:9101`
- `crates/ui_core/src/paint/scene.rs:521`
- `crates/ui_core/src/paint/style.rs:28`
- `crates/ui_core/src/paint/style.rs:34`
- `crates/ui_core/src/perf/probe.rs:228`
- `crates/ui_core/src/perf/profile.rs:175`
- `crates/ui_core/src/platform/macos/event_loop.rs:683`
- `crates/ui_core/src/platform/macos/event_loop.rs:687`
- `crates/ui_core/src/platform/macos/event_loop.rs:725`
- `crates/ui_core/src/platform/windows/event_loop/tests.rs:3`
- `crates/ui_core/src/popup/tests.rs:18`
- `crates/ui_core/src/popup/tests.rs:406`
- `crates/ui_core/src/popup/tests.rs:437`
- `crates/ui_core/src/popup/tests.rs:447`
- `crates/ui_core/src/popup/tests.rs:463`
- `crates/ui_core/src/popup/tests.rs:469`
- `crates/ui_core/src/popup/tests.rs:475`
- `crates/ui_core/src/popup/tests.rs:495`
- `crates/ui_core/src/popup/tests.rs:533`
- `crates/ui_core/src/popup/tests.rs:551`
- `crates/ui_core/src/popup/tests.rs:580`
- `crates/ui_core/src/popup/tests.rs:625`
- `crates/ui_core/src/popup/tests.rs:663`
- `crates/ui_core/src/popup/tests.rs:743`
- `crates/ui_core/src/popup/tests.rs:800`
- `crates/ui_core/src/popup/tests.rs:900`
- `crates/ui_core/src/popup/tests.rs:937`
- `crates/ui_core/src/popup/tests.rs:976`
- `crates/ui_core/src/popup/tests.rs:1057`
- `crates/ui_core/src/popup/tests.rs:1079`
- `crates/ui_core/src/popup/tests.rs:1104`
- `crates/ui_core/src/popup/tests.rs:1119`
- `crates/ui_core/src/popup/tests.rs:1146`
- `crates/ui_core/src/popup/tests.rs:1160`
- `crates/ui_core/src/popup/tests.rs:1173`
- `crates/ui_core/src/popup/tests.rs:1197`
- `crates/ui_core/src/popup/tests.rs:1219`
- `crates/ui_core/src/popup/tests.rs:1256`
- `crates/ui_core/src/popup/tests.rs:1314`
- `crates/ui_core/src/popup/tests.rs:1379`
- `crates/ui_core/src/popup/tests.rs:1413`
- `crates/ui_core/src/popup/tests.rs:1440`
- `crates/ui_core/src/popup/tests.rs:1477`
- `crates/ui_core/src/popup/tests.rs:1508`
- `crates/ui_core/src/popup/tests.rs:1520`
- `crates/ui_core/src/popup/tests.rs:1530`
- `crates/ui_core/src/popup/tests.rs:1566`
- `crates/ui_core/src/popup/tests.rs:1640`
- `crates/ui_core/src/popup/tests.rs:1721`
- `crates/ui_core/src/popup/tests.rs:1757`
- `crates/ui_core/src/popup/tests.rs:1771`
- `crates/ui_core/src/popup/tests.rs:1794`
- `crates/ui_core/src/popup/tests.rs:1823`
- `crates/ui_core/src/popup/tests.rs:1851`
- `crates/ui_core/src/popup/tests.rs:1896`
- `crates/ui_core/src/popup/tests.rs:1928`
- `crates/ui_core/src/popup/tests.rs:1978`
- `crates/ui_core/src/popup/tests.rs:2007`
- `crates/ui_core/src/popup/tests.rs:2033`
- `crates/ui_core/src/popup/tests.rs:2071`
- `crates/ui_core/src/popup/tests.rs:2095`
- `crates/ui_core/src/popup/tests.rs:2110`
- `crates/ui_core/src/popup/tests.rs:2127`
- `crates/ui_core/src/popup/tests.rs:2154`
- `crates/ui_core/src/popup/tests.rs:2202`
- `crates/ui_core/src/popup/tests.rs:2246`
- `crates/ui_core/src/popup/tests.rs:2294`
- `crates/ui_core/src/popup/tests.rs:2336`
- `crates/ui_core/src/popup/tests.rs:2363`
- `crates/ui_core/src/popup/tests.rs:2401`
- `crates/ui_core/src/popup/tests.rs:2437`
- `crates/ui_core/src/popup/tests.rs:2462`
- `crates/ui_core/src/popup/tests.rs:2484`
- `crates/ui_core/src/render/chain.rs:1158`
- `crates/ui_core/src/render/compose.rs:498`
- `crates/ui_core/src/render/compose.rs:739`
- `crates/ui_core/src/render/compose.rs:1248`
- `crates/ui_core/src/render/compose.rs:1887`
- `crates/ui_core/src/render/compose.rs:2044`
- `crates/ui_core/src/render/damage.rs:257`
- `crates/ui_core/src/render/damage.rs:334`
- `crates/ui_core/src/render/damage.rs:347`
- `crates/ui_core/src/render/damage.rs:403`
- `crates/ui_core/src/render/frame.rs:179`
- `crates/ui_core/src/render/layer.rs:286`
- `crates/ui_core/src/render/layer/plan.rs:149`
- `crates/ui_core/src/render/linux.rs:10`
- `crates/ui_core/src/render/linux/compositor.rs:11`
- `crates/ui_core/src/render/linux/compositor.rs:67`
- `crates/ui_core/src/render/linux/compositor.rs:302`
- `crates/ui_core/src/render/linux/compositor.rs:419`
- `crates/ui_core/src/render/linux/compositor.rs:432`
- `crates/ui_core/src/render/linux/compositor.rs:437`
- `crates/ui_core/src/render/linux/compositor.rs:442`
- `crates/ui_core/src/render/linux/compositor.rs:456`
- `crates/ui_core/src/render/linux/compositor.rs:652`
- `crates/ui_core/src/render/linux/compositor.rs:703`
- `crates/ui_core/src/render/linux/compositor.rs:752`
- `crates/ui_core/src/render/linux/compositor.rs:1102`
- `crates/ui_core/src/render/linux/layer.rs:78`
- `crates/ui_core/src/render/linux/layer.rs:277`
- `crates/ui_core/src/render/linux/memory.rs:19`
- `crates/ui_core/src/render/linux/renderer.rs:16`
- `crates/ui_core/src/render/linux/renderer.rs:18`
- `crates/ui_core/src/render/linux/renderer.rs:110`
- `crates/ui_core/src/render/linux/renderer.rs:118`
- `crates/ui_core/src/render/linux/renderer.rs:126`
- `crates/ui_core/src/render/linux/renderer.rs:150`
- `crates/ui_core/src/render/linux/renderer.rs:341`
- `crates/ui_core/src/render/linux/renderer.rs:376`
- `crates/ui_core/src/render/linux/renderer.rs:381`
- `crates/ui_core/src/render/linux/renderer.rs:386`
- `crates/ui_core/src/render/linux/renderer.rs:391`
- `crates/ui_core/src/render/linux/renderer.rs:396`
- `crates/ui_core/src/render/linux/renderer.rs:454`
- `crates/ui_core/src/render/linux/renderer.rs:529`
- `crates/ui_core/src/render/linux/renderer.rs:531`
- `crates/ui_core/src/render/linux/renderer.rs:533`
- `crates/ui_core/src/render/linux/renderer.rs:547`
- `crates/ui_core/src/render/linux/renderer.rs:549`
- `crates/ui_core/src/render/linux/renderer.rs:551`
- `crates/ui_core/src/render/linux/renderer.rs:644`
- `crates/ui_core/src/render/linux/renderer.rs:649`
- `crates/ui_core/src/render/linux/renderer.rs:654`
- `crates/ui_core/src/render/linux/renderer.rs:659`
- `crates/ui_core/src/render/linux/renderer.rs:664`
- `crates/ui_core/src/render/linux/renderer.rs:669`
- `crates/ui_core/src/render/linux/renderer.rs:855`
- `crates/ui_core/src/render/linux/renderer.rs:857`
- `crates/ui_core/src/render/linux/renderer.rs:859`
- `crates/ui_core/src/render/macos.rs:10`
- `crates/ui_core/src/render/macos/compositor.rs:15`
- `crates/ui_core/src/render/macos/compositor.rs:64`
- `crates/ui_core/src/render/macos/compositor.rs:119`
- `crates/ui_core/src/render/macos/compositor.rs:188`
- `crates/ui_core/src/render/macos/compositor.rs:215`
- `crates/ui_core/src/render/macos/compositor.rs:220`
- `crates/ui_core/src/render/macos/compositor.rs:229`
- `crates/ui_core/src/render/macos/compositor.rs:264`
- `crates/ui_core/src/render/macos/compositor.rs:318`
- `crates/ui_core/src/render/macos/compositor.rs:373`
- `crates/ui_core/src/render/macos/compositor.rs:397`
- `crates/ui_core/src/render/macos/compositor.rs:2702`
- `crates/ui_core/src/render/macos/compositor.rs:2707`
- `crates/ui_core/src/render/macos/compositor.rs:2740`
- `crates/ui_core/src/render/macos/compositor.rs:2755`
- `crates/ui_core/src/render/macos/compositor.rs:2777`
- `crates/ui_core/src/render/macos/layer.rs:68`
- `crates/ui_core/src/render/macos/layer.rs:147`
- `crates/ui_core/src/render/macos/queue.rs:13`
- `crates/ui_core/src/render/macos/queue.rs:174`
- `crates/ui_core/src/render/macos/queue.rs:193`
- `crates/ui_core/src/render/macos/queue.rs:248`
- `crates/ui_core/src/render/macos/renderer.rs:27`
- `crates/ui_core/src/render/macos/renderer.rs:31`
- `crates/ui_core/src/render/macos/renderer.rs:205`
- `crates/ui_core/src/render/macos/renderer.rs:213`
- `crates/ui_core/src/render/macos/renderer.rs:221`
- `crates/ui_core/src/render/macos/renderer.rs:263`
- `crates/ui_core/src/render/macos/renderer.rs:571`
- `crates/ui_core/src/render/macos/renderer.rs:630`
- `crates/ui_core/src/render/macos/renderer.rs:635`
- `crates/ui_core/src/render/macos/renderer.rs:640`
- `crates/ui_core/src/render/macos/renderer.rs:645`
- `crates/ui_core/src/render/macos/renderer.rs:650`
- `crates/ui_core/src/render/macos/renderer.rs:780`
- `crates/ui_core/src/render/macos/renderer.rs:877`
- `crates/ui_core/src/render/macos/renderer.rs:879`
- `crates/ui_core/src/render/macos/renderer.rs:881`
- `crates/ui_core/src/render/macos/renderer.rs:901`
- `crates/ui_core/src/render/macos/renderer.rs:903`
- `crates/ui_core/src/render/macos/renderer.rs:905`
- `crates/ui_core/src/render/macos/renderer.rs:1129`
- `crates/ui_core/src/render/macos/renderer.rs:1134`
- `crates/ui_core/src/render/macos/renderer.rs:1139`
- `crates/ui_core/src/render/macos/renderer.rs:1144`
- `crates/ui_core/src/render/macos/renderer.rs:1149`
- `crates/ui_core/src/render/macos/renderer.rs:1154`
- `crates/ui_core/src/render/macos/renderer.rs:1432`
- `crates/ui_core/src/render/macos/renderer.rs:1437`
- `crates/ui_core/src/render/macos/renderer.rs:1453`
- `crates/ui_core/src/render/macos/renderer.rs:1475`
- `crates/ui_core/src/render/macos/renderer.rs:1477`
- `crates/ui_core/src/render/macos/renderer.rs:1479`
- `crates/ui_core/src/render/macos/renderer.rs:1497`
- `crates/ui_core/src/render/macos/renderer.rs:1499`
- `crates/ui_core/src/render/macos/renderer.rs:1501`
- `crates/ui_core/src/render/macos/renderer.rs:1529`
- `crates/ui_core/src/render/timer.rs:79`
- `crates/ui_core/src/render/windows.rs:11`
- `crates/ui_core/src/render/windows/compositor.rs:19`
- `crates/ui_core/src/render/windows/compositor.rs:107`
- `crates/ui_core/src/render/windows/compositor.rs:118`
- `crates/ui_core/src/render/windows/compositor.rs:266`
- `crates/ui_core/src/render/windows/compositor.rs:279`
- `crates/ui_core/src/render/windows/compositor.rs:284`
- `crates/ui_core/src/render/windows/compositor.rs:308`
- `crates/ui_core/src/render/windows/compositor.rs:423`
- `crates/ui_core/src/render/windows/compositor.rs:445`
- `crates/ui_core/src/render/windows/compositor.rs:505`
- `crates/ui_core/src/render/windows/compositor.rs:523`
- `crates/ui_core/src/render/windows/compositor.rs:589`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4230`
- `crates/ui_core/src/render/windows/compositor/timings.rs:40`
- `crates/ui_core/src/render/windows/device.rs:184`
- `crates/ui_core/src/render/windows/device.rs:402`
- `crates/ui_core/src/render/windows/device.rs:751`
- `crates/ui_core/src/render/windows/layer.rs:88`
- `crates/ui_core/src/render/windows/layer.rs:307`
- `crates/ui_core/src/render/windows/queue.rs:229`
- `crates/ui_core/src/render/windows/renderer.rs:27`
- `crates/ui_core/src/render/windows/renderer.rs:29`
- `crates/ui_core/src/render/windows/renderer.rs:83`
- `crates/ui_core/src/render/windows/renderer.rs:115`
- `crates/ui_core/src/render/windows/renderer.rs:123`
- `crates/ui_core/src/render/windows/renderer.rs:131`
- `crates/ui_core/src/render/windows/renderer.rs:211`
- `crates/ui_core/src/render/windows/renderer.rs:439`
- `crates/ui_core/src/render/windows/renderer.rs:475`
- `crates/ui_core/src/render/windows/renderer.rs:477`
- `crates/ui_core/src/render/windows/renderer.rs:479`
- `crates/ui_core/src/render/windows/renderer.rs:519`
- `crates/ui_core/src/render/windows/renderer.rs:540`
- `crates/ui_core/src/render/windows/renderer.rs:545`
- `crates/ui_core/src/render/windows/renderer.rs:550`
- `crates/ui_core/src/render/windows/renderer.rs:563`
- `crates/ui_core/src/render/windows/renderer.rs:629`
- `crates/ui_core/src/render/windows/renderer.rs:703`
- `crates/ui_core/src/render/windows/renderer.rs:705`
- `crates/ui_core/src/render/windows/renderer.rs:707`
- `crates/ui_core/src/render/windows/renderer.rs:1051`
- `crates/ui_core/src/render/windows/renderer.rs:1056`
- `crates/ui_core/src/render/windows/renderer.rs:1063`
- `crates/ui_core/src/render/windows/renderer.rs:1071`
- `crates/ui_core/src/render/windows/renderer.rs:1076`
- `crates/ui_core/src/render/windows/renderer.rs:1083`
- `crates/ui_core/src/render/windows/renderer.rs:1404`
- `crates/ui_core/src/render/windows/renderer.rs:1406`
- `crates/ui_core/src/render/windows/renderer.rs:1408`
- `crates/ui_core/src/render/windows/renderer.rs:1546`
- `crates/ui_core/src/render/windows/renderer.rs:1548`
- `crates/ui_core/src/render/windows/renderer.rs:1550`
- `crates/ui_core/src/render/windows/renderer.rs:2294`
- `crates/ui_core/src/render/windows/renderer.rs:2296`
- `crates/ui_core/src/render/windows/renderer.rs:2298`
- `crates/ui_core/src/test_support/pixels.rs:32`
- `crates/ui_core/src/text/context.rs:36`
- `crates/ui_core/src/text/context.rs:56`
- `crates/ui_core/src/text/context.rs:137`
- `crates/ui_core/src/text/context.rs:154`
- `crates/ui_core/src/text/context.rs:159`
- `crates/ui_core/src/window.rs:25`
- `crates/ui_core/src/window.rs:33`
- `crates/ui_core/src/window.rs:37`
- `crates/ui_core/src/window.rs:292`
- `crates/ui_core/src/window.rs:295`
- `crates/ui_core/src/window.rs:320`
- `crates/ui_core/src/window.rs:322`
- `crates/ui_core/src/window.rs:398`
- `crates/ui_core/src/window.rs:401`
- `crates/ui_core/src/window.rs:428`
- `crates/ui_core/src/window.rs:430`
- `crates/ui_core/src/window.rs:665`
- `crates/ui_core/src/window.rs:669`
- `crates/ui_core/src/window.rs:674`
- `crates/ui_core/src/window.rs:859`
- `crates/ui_core/src/window.rs:863`
- `crates/ui_core/src/window.rs:874`
- `crates/ui_core/src/window.rs:916`
- `crates/ui_core/src/window.rs:1196`
- `crates/ui_core/src/window.rs:1206`
- `crates/ui_core/src/window.rs:1211`
- `crates/ui_core/src/window.rs:1227`
- `crates/ui_core/src/window.rs:1246`
- `crates/ui_core/src/window.rs:1263`
- `crates/ui_core/src/window.rs:1268`
- `crates/ui_core/src/window.rs:1442`
- `crates/ui_core/src/window.rs:1446`
- `crates/ui_core/src/window.rs:1450`
- `crates/ui_core/src/window.rs:1454`
- `crates/ui_core/src/window.rs:1458`
- `crates/ui_core/src/window.rs:1462`
- `crates/ui_core/src/window.rs:1469`
- `crates/ui_core/src/window.rs:1470`
- `crates/ui_core/src/window.rs:1483`
- `crates/ui_core/src/window/a11y.rs:141`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/a11y.rs:151`
- `crates/ui_core/src/window/frame.rs:103`
- `crates/ui_core/src/window/frame.rs:193`
- `crates/ui_core/src/window/frame.rs:205`
- `crates/ui_core/src/window/frame.rs:211`
- `crates/ui_core/src/window/frame.rs:226`
- `crates/ui_core/src/window/frame.rs:280`
- `crates/ui_core/src/window/frame.rs:284`
- `crates/ui_core/src/window/frame.rs:351`
- `crates/ui_core/src/window/frame.rs:367`
- `crates/ui_core/src/window/frame.rs:440`
- `crates/ui_core/src/window/frame.rs:476`
- `crates/ui_core/src/window/frame.rs:603`
- `crates/ui_core/src/window/paint.rs:4`
- `crates/ui_core/src/window/paint.rs:56`
- `crates/ui_core/src/window/paint.rs:89`
- `crates/ui_core/src/window/paint.rs:119`
- `crates/ui_core/src/window/paint.rs:645`
- `crates/ui_core/src/window/paint.rs:1460`
- `crates/ui_core/src/window/record.rs:1`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:9`
- `crates/ui_core/src/window/record.rs:33`
- `crates/ui_core/src/window/record.rs:38`
- `crates/ui_core/src/window/record.rs:47`
- `crates/ui_core/src/window/record.rs:59`
- `crates/ui_core/src/window/record.rs:66`
- `crates/ui_core/src/window/record.rs:71`
- `crates/ui_core/src/window/record.rs:76`
- `crates/ui_core/src/window/record.rs:157`
- `crates/ui_core/src/window/resources.rs:233`
- `crates/ui_core/src/window/resources.rs:250`
- `crates/ui_core/src/window/resources.rs:257`
- `crates/ui_core/src/window/resources.rs:259`
- `crates/ui_core/src/window/resources.rs:339`
- `crates/ui_core/src/window/resources.rs:407`
- `crates/ui_core/src/window/resources.rs:415`
- `crates/ui_core/src/window/resources.rs:424`
- `crates/ui_core/src/window/surface.rs:353`
- `crates/ui_core/src/window/tests.rs:149`

## 2. `cfg(feature = "perf-probe")`

- 出现处：403（其中 src 395、examples 8）
- 涉及文件：43
- 高密度文件（单文件 ≥ 20 处）：8

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/linux/compositor.rs` | 37 |
| `crates/ui_core/src/render/macos/compositor.rs` | 36 |
| `crates/ui_core/src/render/stats.rs` | 35 |
| `crates/ui_core/src/render/windows/compositor/record.rs` | 31 |
| `crates/ui_core/src/render/windows/renderer.rs` | 28 |
| `crates/ui_core/src/render/macos/renderer.rs` | 23 |
| `crates/ui_core/src/text/atlas.rs` | 23 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 |
| `crates/ui_core/src/window.rs` | 17 |
| `crates/ui_core/src/render/windows/compositor.rs` | 15 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 14 |
| `crates/ui_core/src/perf_macros.rs` | 12 |
| `crates/ui_core/src/app/probe.rs` | 11 |
| `crates/ui_core/src/paint/pass.rs` | 8 |
| `crates/ui_core/src/render/frame.rs` | 8 |
| `crates/ui_core/src/render/timer.rs` | 8 |
| `crates/ui_core/src/app/frame.rs` | 7 |
| `crates/ui_core/src/app/input.rs` | 7 |
| `crates/ui_core/src/window/record.rs` | 7 |
| `crates/ui_core/examples/demo/scene.rs` | 5 |
| `crates/ui_core/src/app/text_pass.rs` | 5 |
| `crates/ui_core/src/app/window_set.rs` | 5 |
| `crates/ui_core/src/render/windows/device.rs` | 5 |
| `crates/ui_core/src/app.rs` | 4 |
| `crates/ui_core/src/render/windows/compositor/plan.rs` | 4 |
| `crates/ui_core/examples/demo/main.rs` | 3 |
| `crates/ui_core/src/a11y/adapter.rs` | 3 |
| `crates/ui_core/src/render/windows/compositor/upload.rs` | 3 |
| `crates/ui_core/src/paint/instance.rs` | 2 |
| `crates/ui_core/src/window/paint.rs` | 2 |
| `crates/ui_core/src/window/surface.rs` | 2 |
| `crates/ui_core/src/app/a11y.rs` | 1 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 1 |
| `crates/ui_core/src/app/scroll.rs` | 1 |
| `crates/ui_core/src/app/tests.rs` | 1 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/render/compose.rs` | 1 |
| `crates/ui_core/src/render/linux/layer.rs` | 1 |
| `crates/ui_core/src/render/macos/layer.rs` | 1 |
| `crates/ui_core/src/render/windows/layer.rs` | 1 |
| `crates/ui_core/src/window/a11y.rs` | 1 |
| `crates/ui_core/src/window/resources.rs` | 1 |

### 出现位置

- `crates/ui_core/examples/demo/main.rs:7`
- `crates/ui_core/examples/demo/main.rs:9`
- `crates/ui_core/examples/demo/main.rs:15`
- `crates/ui_core/examples/demo/scene.rs:9`
- `crates/ui_core/examples/demo/scene.rs:21`
- `crates/ui_core/examples/demo/scene.rs:228`
- `crates/ui_core/examples/demo/scene.rs:348`
- `crates/ui_core/examples/demo/scene.rs:377`
- `crates/ui_core/src/a11y/adapter.rs:83`
- `crates/ui_core/src/a11y/adapter.rs:116`
- `crates/ui_core/src/a11y/adapter.rs:214`
- `crates/ui_core/src/app.rs:115`
- `crates/ui_core/src/app.rs:369`
- `crates/ui_core/src/app.rs:427`
- `crates/ui_core/src/app.rs:2101`
- `crates/ui_core/src/app/a11y.rs:189`
- `crates/ui_core/src/app/frame.rs:61`
- `crates/ui_core/src/app/frame.rs:92`
- `crates/ui_core/src/app/frame.rs:190`
- `crates/ui_core/src/app/frame.rs:301`
- `crates/ui_core/src/app/frame.rs:401`
- `crates/ui_core/src/app/frame.rs:528`
- `crates/ui_core/src/app/frame.rs:620`
- `crates/ui_core/src/app/input.rs:265`
- `crates/ui_core/src/app/input.rs:283`
- `crates/ui_core/src/app/input.rs:303`
- `crates/ui_core/src/app/input.rs:327`
- `crates/ui_core/src/app/input.rs:329`
- `crates/ui_core/src/app/input.rs:333`
- `crates/ui_core/src/app/input.rs:401`
- `crates/ui_core/src/app/multi_window_tests.rs:550`
- `crates/ui_core/src/app/probe.rs:3`
- `crates/ui_core/src/app/probe.rs:25`
- `crates/ui_core/src/app/probe.rs:30`
- `crates/ui_core/src/app/probe.rs:35`
- `crates/ui_core/src/app/probe.rs:40`
- `crates/ui_core/src/app/probe.rs:46`
- `crates/ui_core/src/app/probe.rs:52`
- `crates/ui_core/src/app/probe.rs:58`
- `crates/ui_core/src/app/probe.rs:122`
- `crates/ui_core/src/app/probe.rs:131`
- `crates/ui_core/src/app/probe.rs:140`
- `crates/ui_core/src/app/scroll.rs:828`
- `crates/ui_core/src/app/tests.rs:2310`
- `crates/ui_core/src/app/text_edit_tests.rs:7780`
- `crates/ui_core/src/app/text_pass.rs:31`
- `crates/ui_core/src/app/text_pass.rs:54`
- `crates/ui_core/src/app/text_pass.rs:1860`
- `crates/ui_core/src/app/text_pass.rs:1862`
- `crates/ui_core/src/app/text_pass.rs:1892`
- `crates/ui_core/src/app/window_set.rs:292`
- `crates/ui_core/src/app/window_set.rs:300`
- `crates/ui_core/src/app/window_set.rs:302`
- `crates/ui_core/src/app/window_set.rs:315`
- `crates/ui_core/src/app/window_set.rs:598`
- `crates/ui_core/src/lib.rs:21`
- `crates/ui_core/src/paint/instance.rs:395`
- `crates/ui_core/src/paint/instance.rs:399`
- `crates/ui_core/src/paint/pass.rs:252`
- `crates/ui_core/src/paint/pass.rs:257`
- `crates/ui_core/src/paint/pass.rs:260`
- `crates/ui_core/src/paint/pass.rs:262`
- `crates/ui_core/src/paint/pass.rs:264`
- `crates/ui_core/src/paint/pass.rs:266`
- `crates/ui_core/src/paint/pass.rs:273`
- `crates/ui_core/src/paint/pass.rs:275`
- `crates/ui_core/src/perf_macros.rs:1`
- `crates/ui_core/src/perf_macros.rs:8`
- `crates/ui_core/src/perf_macros.rs:13`
- `crates/ui_core/src/perf_macros.rs:25`
- `crates/ui_core/src/perf_macros.rs:30`
- `crates/ui_core/src/perf_macros.rs:40`
- `crates/ui_core/src/perf_macros.rs:47`
- `crates/ui_core/src/perf_macros.rs:54`
- `crates/ui_core/src/perf_macros.rs:59`
- `crates/ui_core/src/perf_macros.rs:66`
- `crates/ui_core/src/perf_macros.rs:71`
- `crates/ui_core/src/perf_macros.rs:78`
- `crates/ui_core/src/render/compose.rs:739`
- `crates/ui_core/src/render/frame.rs:74`
- `crates/ui_core/src/render/frame.rs:123`
- `crates/ui_core/src/render/frame.rs:251`
- `crates/ui_core/src/render/frame.rs:354`
- `crates/ui_core/src/render/frame.rs:359`
- `crates/ui_core/src/render/frame.rs:441`
- `crates/ui_core/src/render/frame.rs:554`
- `crates/ui_core/src/render/frame.rs:558`
- `crates/ui_core/src/render/linux/compositor.rs:29`
- `crates/ui_core/src/render/linux/compositor.rs:67`
- `crates/ui_core/src/render/linux/compositor.rs:296`
- `crates/ui_core/src/render/linux/compositor.rs:298`
- `crates/ui_core/src/render/linux/compositor.rs:413`
- `crates/ui_core/src/render/linux/compositor.rs:415`
- `crates/ui_core/src/render/linux/compositor.rs:442`
- `crates/ui_core/src/render/linux/compositor.rs:456`
- `crates/ui_core/src/render/linux/compositor.rs:672`
- `crates/ui_core/src/render/linux/compositor.rs:681`
- `crates/ui_core/src/render/linux/compositor.rs:693`
- `crates/ui_core/src/render/linux/compositor.rs:698`
- `crates/ui_core/src/render/linux/compositor.rs:703`
- `crates/ui_core/src/render/linux/compositor.rs:906`
- `crates/ui_core/src/render/linux/compositor.rs:914`
- `crates/ui_core/src/render/linux/compositor.rs:923`
- `crates/ui_core/src/render/linux/compositor.rs:925`
- `crates/ui_core/src/render/linux/compositor.rs:927`
- `crates/ui_core/src/render/linux/compositor.rs:929`
- `crates/ui_core/src/render/linux/compositor.rs:931`
- `crates/ui_core/src/render/linux/compositor.rs:933`
- `crates/ui_core/src/render/linux/compositor.rs:935`
- `crates/ui_core/src/render/linux/compositor.rs:937`
- `crates/ui_core/src/render/linux/compositor.rs:939`
- `crates/ui_core/src/render/linux/compositor.rs:941`
- `crates/ui_core/src/render/linux/compositor.rs:943`
- `crates/ui_core/src/render/linux/compositor.rs:950`
- `crates/ui_core/src/render/linux/compositor.rs:952`
- `crates/ui_core/src/render/linux/compositor.rs:954`
- `crates/ui_core/src/render/linux/compositor.rs:956`
- `crates/ui_core/src/render/linux/compositor.rs:958`
- `crates/ui_core/src/render/linux/compositor.rs:960`
- `crates/ui_core/src/render/linux/compositor.rs:962`
- `crates/ui_core/src/render/linux/compositor.rs:2121`
- `crates/ui_core/src/render/linux/compositor.rs:2129`
- `crates/ui_core/src/render/linux/compositor.rs:2220`
- `crates/ui_core/src/render/linux/compositor.rs:3212`
- `crates/ui_core/src/render/linux/layer.rs:277`
- `crates/ui_core/src/render/linux/renderer.rs:20`
- `crates/ui_core/src/render/linux/renderer.rs:110`
- `crates/ui_core/src/render/linux/renderer.rs:118`
- `crates/ui_core/src/render/linux/renderer.rs:256`
- `crates/ui_core/src/render/linux/renderer.rs:264`
- `crates/ui_core/src/render/linux/renderer.rs:339`
- `crates/ui_core/src/render/linux/renderer.rs:374`
- `crates/ui_core/src/render/linux/renderer.rs:381`
- `crates/ui_core/src/render/linux/renderer.rs:386`
- `crates/ui_core/src/render/linux/renderer.rs:435`
- `crates/ui_core/src/render/linux/renderer.rs:442`
- `crates/ui_core/src/render/linux/renderer.rs:529`
- `crates/ui_core/src/render/linux/renderer.rs:531`
- `crates/ui_core/src/render/linux/renderer.rs:547`
- `crates/ui_core/src/render/linux/renderer.rs:549`
- `crates/ui_core/src/render/linux/renderer.rs:644`
- `crates/ui_core/src/render/linux/renderer.rs:649`
- `crates/ui_core/src/render/linux/renderer.rs:654`
- `crates/ui_core/src/render/linux/renderer.rs:659`
- `crates/ui_core/src/render/linux/renderer.rs:855`
- `crates/ui_core/src/render/linux/renderer.rs:857`
- `crates/ui_core/src/render/macos/compositor.rs:17`
- `crates/ui_core/src/render/macos/compositor.rs:64`
- `crates/ui_core/src/render/macos/compositor.rs:115`
- `crates/ui_core/src/render/macos/compositor.rs:117`
- `crates/ui_core/src/render/macos/compositor.rs:184`
- `crates/ui_core/src/render/macos/compositor.rs:186`
- `crates/ui_core/src/render/macos/compositor.rs:220`
- `crates/ui_core/src/render/macos/compositor.rs:229`
- `crates/ui_core/src/render/macos/compositor.rs:346`
- `crates/ui_core/src/render/macos/compositor.rs:353`
- `crates/ui_core/src/render/macos/compositor.rs:363`
- `crates/ui_core/src/render/macos/compositor.rs:368`
- `crates/ui_core/src/render/macos/compositor.rs:373`
- `crates/ui_core/src/render/macos/compositor.rs:740`
- `crates/ui_core/src/render/macos/compositor.rs:757`
- `crates/ui_core/src/render/macos/compositor.rs:759`
- `crates/ui_core/src/render/macos/compositor.rs:761`
- `crates/ui_core/src/render/macos/compositor.rs:763`
- `crates/ui_core/src/render/macos/compositor.rs:765`
- `crates/ui_core/src/render/macos/compositor.rs:767`
- `crates/ui_core/src/render/macos/compositor.rs:769`
- `crates/ui_core/src/render/macos/compositor.rs:771`
- `crates/ui_core/src/render/macos/compositor.rs:773`
- `crates/ui_core/src/render/macos/compositor.rs:775`
- `crates/ui_core/src/render/macos/compositor.rs:777`
- `crates/ui_core/src/render/macos/compositor.rs:784`
- `crates/ui_core/src/render/macos/compositor.rs:786`
- `crates/ui_core/src/render/macos/compositor.rs:788`
- `crates/ui_core/src/render/macos/compositor.rs:790`
- `crates/ui_core/src/render/macos/compositor.rs:792`
- `crates/ui_core/src/render/macos/compositor.rs:794`
- `crates/ui_core/src/render/macos/compositor.rs:796`
- `crates/ui_core/src/render/macos/compositor.rs:1268`
- `crates/ui_core/src/render/macos/compositor.rs:1274`
- `crates/ui_core/src/render/macos/compositor.rs:1343`
- `crates/ui_core/src/render/macos/compositor.rs:2097`
- `crates/ui_core/src/render/macos/layer.rs:147`
- `crates/ui_core/src/render/macos/renderer.rs:35`
- `crates/ui_core/src/render/macos/renderer.rs:205`
- `crates/ui_core/src/render/macos/renderer.rs:213`
- `crates/ui_core/src/render/macos/renderer.rs:387`
- `crates/ui_core/src/render/macos/renderer.rs:395`
- `crates/ui_core/src/render/macos/renderer.rs:569`
- `crates/ui_core/src/render/macos/renderer.rs:628`
- `crates/ui_core/src/render/macos/renderer.rs:635`
- `crates/ui_core/src/render/macos/renderer.rs:640`
- `crates/ui_core/src/render/macos/renderer.rs:761`
- `crates/ui_core/src/render/macos/renderer.rs:768`
- `crates/ui_core/src/render/macos/renderer.rs:877`
- `crates/ui_core/src/render/macos/renderer.rs:879`
- `crates/ui_core/src/render/macos/renderer.rs:901`
- `crates/ui_core/src/render/macos/renderer.rs:903`
- `crates/ui_core/src/render/macos/renderer.rs:1129`
- `crates/ui_core/src/render/macos/renderer.rs:1134`
- `crates/ui_core/src/render/macos/renderer.rs:1139`
- `crates/ui_core/src/render/macos/renderer.rs:1144`
- `crates/ui_core/src/render/macos/renderer.rs:1475`
- `crates/ui_core/src/render/macos/renderer.rs:1477`
- `crates/ui_core/src/render/macos/renderer.rs:1497`
- `crates/ui_core/src/render/macos/renderer.rs:1499`
- `crates/ui_core/src/render/stats.rs:1`
- `crates/ui_core/src/render/stats.rs:20`
- `crates/ui_core/src/render/stats.rs:22`
- `crates/ui_core/src/render/stats.rs:24`
- `crates/ui_core/src/render/stats.rs:26`
- `crates/ui_core/src/render/stats.rs:28`
- `crates/ui_core/src/render/stats.rs:30`
- `crates/ui_core/src/render/stats.rs:32`
- `crates/ui_core/src/render/stats.rs:34`
- `crates/ui_core/src/render/stats.rs:36`
- `crates/ui_core/src/render/stats.rs:38`
- `crates/ui_core/src/render/stats.rs:40`
- `crates/ui_core/src/render/stats.rs:47`
- `crates/ui_core/src/render/stats.rs:49`
- `crates/ui_core/src/render/stats.rs:51`
- `crates/ui_core/src/render/stats.rs:53`
- `crates/ui_core/src/render/stats.rs:55`
- `crates/ui_core/src/render/stats.rs:57`
- `crates/ui_core/src/render/stats.rs:59`
- `crates/ui_core/src/render/stats.rs:70`
- `crates/ui_core/src/render/stats.rs:72`
- `crates/ui_core/src/render/stats.rs:74`
- `crates/ui_core/src/render/stats.rs:86`
- `crates/ui_core/src/render/stats.rs:88`
- `crates/ui_core/src/render/stats.rs:90`
- `crates/ui_core/src/render/stats.rs:95`
- `crates/ui_core/src/render/stats.rs:106`
- `crates/ui_core/src/render/stats.rs:114`
- `crates/ui_core/src/render/stats.rs:127`
- `crates/ui_core/src/render/stats.rs:137`
- `crates/ui_core/src/render/stats.rs:147`
- `crates/ui_core/src/render/stats.rs:170`
- `crates/ui_core/src/render/stats.rs:179`
- `crates/ui_core/src/render/stats.rs:201`
- `crates/ui_core/src/render/stats.rs:213`
- `crates/ui_core/src/render/timer.rs:17`
- `crates/ui_core/src/render/timer.rs:26`
- `crates/ui_core/src/render/timer.rs:79`
- `crates/ui_core/src/render/timer.rs:143`
- `crates/ui_core/src/render/timer.rs:152`
- `crates/ui_core/src/render/timer.rs:160`
- `crates/ui_core/src/render/timer.rs:176`
- `crates/ui_core/src/render/timer.rs:190`
- `crates/ui_core/src/render/windows/compositor.rs:17`
- `crates/ui_core/src/render/windows/compositor.rs:103`
- `crates/ui_core/src/render/windows/compositor.rs:105`
- `crates/ui_core/src/render/windows/compositor.rs:118`
- `crates/ui_core/src/render/windows/compositor.rs:262`
- `crates/ui_core/src/render/windows/compositor.rs:264`
- `crates/ui_core/src/render/windows/compositor.rs:284`
- `crates/ui_core/src/render/windows/compositor.rs:308`
- `crates/ui_core/src/render/windows/compositor.rs:468`
- `crates/ui_core/src/render/windows/compositor.rs:475`
- `crates/ui_core/src/render/windows/compositor.rs:485`
- `crates/ui_core/src/render/windows/compositor.rs:490`
- `crates/ui_core/src/render/windows/compositor.rs:495`
- `crates/ui_core/src/render/windows/compositor.rs:500`
- `crates/ui_core/src/render/windows/compositor.rs:505`
- `crates/ui_core/src/render/windows/compositor/plan.rs:87`
- `crates/ui_core/src/render/windows/compositor/plan.rs:95`
- `crates/ui_core/src/render/windows/compositor/plan.rs:103`
- `crates/ui_core/src/render/windows/compositor/plan.rs:109`
- `crates/ui_core/src/render/windows/compositor/record.rs:408`
- `crates/ui_core/src/render/windows/compositor/record.rs:414`
- `crates/ui_core/src/render/windows/compositor/record.rs:416`
- `crates/ui_core/src/render/windows/compositor/record.rs:418`
- `crates/ui_core/src/render/windows/compositor/record.rs:420`
- `crates/ui_core/src/render/windows/compositor/record.rs:422`
- `crates/ui_core/src/render/windows/compositor/record.rs:424`
- `crates/ui_core/src/render/windows/compositor/record.rs:534`
- `crates/ui_core/src/render/windows/compositor/record.rs:596`
- `crates/ui_core/src/render/windows/compositor/record.rs:692`
- `crates/ui_core/src/render/windows/compositor/record.rs:704`
- `crates/ui_core/src/render/windows/compositor/record.rs:725`
- `crates/ui_core/src/render/windows/compositor/record.rs:734`
- `crates/ui_core/src/render/windows/compositor/record.rs:736`
- `crates/ui_core/src/render/windows/compositor/record.rs:738`
- `crates/ui_core/src/render/windows/compositor/record.rs:740`
- `crates/ui_core/src/render/windows/compositor/record.rs:742`
- `crates/ui_core/src/render/windows/compositor/record.rs:744`
- `crates/ui_core/src/render/windows/compositor/record.rs:746`
- `crates/ui_core/src/render/windows/compositor/record.rs:748`
- `crates/ui_core/src/render/windows/compositor/record.rs:750`
- `crates/ui_core/src/render/windows/compositor/record.rs:752`
- `crates/ui_core/src/render/windows/compositor/record.rs:754`
- `crates/ui_core/src/render/windows/compositor/record.rs:761`
- `crates/ui_core/src/render/windows/compositor/record.rs:763`
- `crates/ui_core/src/render/windows/compositor/record.rs:765`
- `crates/ui_core/src/render/windows/compositor/record.rs:767`
- `crates/ui_core/src/render/windows/compositor/record.rs:769`
- `crates/ui_core/src/render/windows/compositor/record.rs:771`
- `crates/ui_core/src/render/windows/compositor/record.rs:773`
- `crates/ui_core/src/render/windows/compositor/record.rs:827`
- `crates/ui_core/src/render/windows/compositor/tests.rs:108`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3787`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3793`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3855`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3863`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3883`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3904`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3928`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3931`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3938`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3959`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3988`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4517`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4531`
- `crates/ui_core/src/render/windows/compositor/upload.rs:378`
- `crates/ui_core/src/render/windows/compositor/upload.rs:385`
- `crates/ui_core/src/render/windows/compositor/upload.rs:422`
- `crates/ui_core/src/render/windows/device.rs:184`
- `crates/ui_core/src/render/windows/device.rs:402`
- `crates/ui_core/src/render/windows/device.rs:689`
- `crates/ui_core/src/render/windows/device.rs:694`
- `crates/ui_core/src/render/windows/device.rs:751`
- `crates/ui_core/src/render/windows/layer.rs:307`
- `crates/ui_core/src/render/windows/renderer.rs:31`
- `crates/ui_core/src/render/windows/renderer.rs:83`
- `crates/ui_core/src/render/windows/renderer.rs:115`
- `crates/ui_core/src/render/windows/renderer.rs:123`
- `crates/ui_core/src/render/windows/renderer.rs:335`
- `crates/ui_core/src/render/windows/renderer.rs:343`
- `crates/ui_core/src/render/windows/renderer.rs:351`
- `crates/ui_core/src/render/windows/renderer.rs:359`
- `crates/ui_core/src/render/windows/renderer.rs:437`
- `crates/ui_core/src/render/windows/renderer.rs:475`
- `crates/ui_core/src/render/windows/renderer.rs:477`
- `crates/ui_core/src/render/windows/renderer.rs:517`
- `crates/ui_core/src/render/windows/renderer.rs:540`
- `crates/ui_core/src/render/windows/renderer.rs:545`
- `crates/ui_core/src/render/windows/renderer.rs:610`
- `crates/ui_core/src/render/windows/renderer.rs:617`
- `crates/ui_core/src/render/windows/renderer.rs:703`
- `crates/ui_core/src/render/windows/renderer.rs:705`
- `crates/ui_core/src/render/windows/renderer.rs:1051`
- `crates/ui_core/src/render/windows/renderer.rs:1056`
- `crates/ui_core/src/render/windows/renderer.rs:1063`
- `crates/ui_core/src/render/windows/renderer.rs:1071`
- `crates/ui_core/src/render/windows/renderer.rs:1404`
- `crates/ui_core/src/render/windows/renderer.rs:1406`
- `crates/ui_core/src/render/windows/renderer.rs:1546`
- `crates/ui_core/src/render/windows/renderer.rs:1548`
- `crates/ui_core/src/render/windows/renderer.rs:2294`
- `crates/ui_core/src/render/windows/renderer.rs:2296`
- `crates/ui_core/src/text/atlas.rs:2`
- `crates/ui_core/src/text/atlas.rs:64`
- `crates/ui_core/src/text/atlas.rs:154`
- `crates/ui_core/src/text/atlas.rs:182`
- `crates/ui_core/src/text/atlas.rs:251`
- `crates/ui_core/src/text/atlas.rs:253`
- `crates/ui_core/src/text/atlas.rs:255`
- `crates/ui_core/src/text/atlas.rs:287`
- `crates/ui_core/src/text/atlas.rs:289`
- `crates/ui_core/src/text/atlas.rs:291`
- `crates/ui_core/src/text/atlas.rs:434`
- `crates/ui_core/src/text/atlas.rs:611`
- `crates/ui_core/src/text/atlas.rs:641`
- `crates/ui_core/src/text/atlas.rs:669`
- `crates/ui_core/src/text/atlas.rs:815`
- `crates/ui_core/src/text/atlas.rs:841`
- `crates/ui_core/src/text/atlas.rs:946`
- `crates/ui_core/src/text/atlas.rs:991`
- `crates/ui_core/src/text/atlas.rs:1003`
- `crates/ui_core/src/text/atlas.rs:1018`
- `crates/ui_core/src/text/atlas.rs:1137`
- `crates/ui_core/src/text/atlas.rs:1155`
- `crates/ui_core/src/text/atlas.rs:1520`
- `crates/ui_core/src/window.rs:318`
- `crates/ui_core/src/window.rs:346`
- `crates/ui_core/src/window.rs:426`
- `crates/ui_core/src/window.rs:454`
- `crates/ui_core/src/window.rs:674`
- `crates/ui_core/src/window.rs:778`
- `crates/ui_core/src/window.rs:783`
- `crates/ui_core/src/window.rs:788`
- `crates/ui_core/src/window.rs:798`
- `crates/ui_core/src/window.rs:803`
- `crates/ui_core/src/window.rs:807`
- `crates/ui_core/src/window.rs:816`
- `crates/ui_core/src/window.rs:829`
- `crates/ui_core/src/window.rs:1182`
- `crates/ui_core/src/window.rs:1186`
- `crates/ui_core/src/window.rs:1191`
- `crates/ui_core/src/window.rs:1227`
- `crates/ui_core/src/window/a11y.rs:151`
- `crates/ui_core/src/window/paint.rs:23`
- `crates/ui_core/src/window/paint.rs:1225`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:7`
- `crates/ui_core/src/window/record.rs:12`
- `crates/ui_core/src/window/record.rs:20`
- `crates/ui_core/src/window/record.rs:25`
- `crates/ui_core/src/window/record.rs:238`
- `crates/ui_core/src/window/resources.rs:407`
- `crates/ui_core/src/window/surface.rs:367`
- `crates/ui_core/src/window/surface.rs:389`

## 3. `cfg(feature = "automation")`

- 出现处：11（其中 src 11、examples 0）
- 涉及文件：4
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/app.rs` | 4 |
| `crates/ui_core/src/app/automation.rs` | 4 |
| `crates/ui_core/src/node/tree.rs` | 2 |
| `crates/ui_core/src/app/input.rs` | 1 |

### 出现位置

- `crates/ui_core/src/app.rs:3`
- `crates/ui_core/src/app.rs:1040`
- `crates/ui_core/src/app.rs:2063`
- `crates/ui_core/src/app.rs:2113`
- `crates/ui_core/src/app/automation.rs:43`
- `crates/ui_core/src/app/automation.rs:49`
- `crates/ui_core/src/app/automation.rs:55`
- `crates/ui_core/src/app/automation.rs:60`
- `crates/ui_core/src/app/input.rs:293`
- `crates/ui_core/src/node/tree.rs:2602`
- `crates/ui_core/src/node/tree.rs:2607`

## 4. `cfg(feature = "hud")`

- 出现处：75（其中 src 69、examples 6）
- 涉及文件：18
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/window.rs` | 12 |
| `crates/ui_core/src/app/debug.rs` | 8 |
| `crates/ui_core/src/window/frame.rs` | 8 |
| `crates/ui_core/src/app.rs` | 7 |
| `crates/ui_core/src/render/macos/renderer.rs` | 6 |
| `crates/ui_core/src/window/record.rs` | 6 |
| `crates/ui_core/examples/demo/scene.rs` | 5 |
| `crates/ui_core/src/render/linux/renderer.rs` | 5 |
| `crates/ui_core/src/render/windows/renderer.rs` | 5 |
| `crates/ui_core/src/app/frame.rs` | 4 |
| `crates/ui_core/src/render/timer.rs` | 2 |
| `crates/ui_core/examples/demo/scene/perf_baseline.rs` | 1 |
| `crates/ui_core/src/app/animation.rs` | 1 |
| `crates/ui_core/src/app/window_set.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/node/tree.rs` | 1 |
| `crates/ui_core/src/window/paint.rs` | 1 |
| `crates/ui_core/src/window/surface.rs` | 1 |

### 出现位置

- `crates/ui_core/examples/demo/scene.rs:89`
- `crates/ui_core/examples/demo/scene.rs:91`
- `crates/ui_core/examples/demo/scene.rs:386`
- `crates/ui_core/examples/demo/scene.rs:457`
- `crates/ui_core/examples/demo/scene.rs:730`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:819`
- `crates/ui_core/src/app.rs:6`
- `crates/ui_core/src/app.rs:38`
- `crates/ui_core/src/app.rs:123`
- `crates/ui_core/src/app.rs:377`
- `crates/ui_core/src/app.rs:1868`
- `crates/ui_core/src/app.rs:1873`
- `crates/ui_core/src/app.rs:2060`
- `crates/ui_core/src/app/animation.rs:2067`
- `crates/ui_core/src/app/debug.rs:2`
- `crates/ui_core/src/app/debug.rs:4`
- `crates/ui_core/src/app/debug.rs:8`
- `crates/ui_core/src/app/debug.rs:46`
- `crates/ui_core/src/app/debug.rs:58`
- `crates/ui_core/src/app/debug.rs:70`
- `crates/ui_core/src/app/debug.rs:82`
- `crates/ui_core/src/app/debug.rs:91`
- `crates/ui_core/src/app/frame.rs:4`
- `crates/ui_core/src/app/frame.rs:113`
- `crates/ui_core/src/app/frame.rs:179`
- `crates/ui_core/src/app/frame.rs:403`
- `crates/ui_core/src/app/window_set.rs:601`
- `crates/ui_core/src/lib.rs:27`
- `crates/ui_core/src/node/tree.rs:1349`
- `crates/ui_core/src/render/linux/renderer.rs:22`
- `crates/ui_core/src/render/linux/renderer.rs:244`
- `crates/ui_core/src/render/linux/renderer.rs:337`
- `crates/ui_core/src/render/linux/renderer.rs:372`
- `crates/ui_core/src/render/linux/renderer.rs:470`
- `crates/ui_core/src/render/macos/renderer.rs:33`
- `crates/ui_core/src/render/macos/renderer.rs:37`
- `crates/ui_core/src/render/macos/renderer.rs:375`
- `crates/ui_core/src/render/macos/renderer.rs:567`
- `crates/ui_core/src/render/macos/renderer.rs:626`
- `crates/ui_core/src/render/macos/renderer.rs:795`
- `crates/ui_core/src/render/timer.rs:84`
- `crates/ui_core/src/render/timer.rs:122`
- `crates/ui_core/src/render/windows/renderer.rs:33`
- `crates/ui_core/src/render/windows/renderer.rs:323`
- `crates/ui_core/src/render/windows/renderer.rs:435`
- `crates/ui_core/src/render/windows/renderer.rs:515`
- `crates/ui_core/src/render/windows/renderer.rs:645`
- `crates/ui_core/src/window.rs:344`
- `crates/ui_core/src/window.rs:348`
- `crates/ui_core/src/window.rs:350`
- `crates/ui_core/src/window.rs:352`
- `crates/ui_core/src/window.rs:354`
- `crates/ui_core/src/window.rs:452`
- `crates/ui_core/src/window.rs:456`
- `crates/ui_core/src/window.rs:458`
- `crates/ui_core/src/window.rs:460`
- `crates/ui_core/src/window.rs:462`
- `crates/ui_core/src/window.rs:1475`
- `crates/ui_core/src/window.rs:1479`
- `crates/ui_core/src/window/frame.rs:105`
- `crates/ui_core/src/window/frame.rs:188`
- `crates/ui_core/src/window/frame.rs:200`
- `crates/ui_core/src/window/frame.rs:219`
- `crates/ui_core/src/window/frame.rs:221`
- `crates/ui_core/src/window/frame.rs:337`
- `crates/ui_core/src/window/frame.rs:346`
- `crates/ui_core/src/window/frame.rs:563`
- `crates/ui_core/src/window/paint.rs:218`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:86`
- `crates/ui_core/src/window/record.rs:95`
- `crates/ui_core/src/window/record.rs:102`
- `crates/ui_core/src/window/record.rs:163`
- `crates/ui_core/src/window/surface.rs:365`

## 5. `include_str!`

- 出现处：0（其中 src 0、examples 0）
- 涉及文件：0
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

（无）

### 出现位置

（无）

## 6. `#[ignore]`

- 出现处：3（其中 src 3、examples 0）
- 涉及文件：2
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/compose.rs` | 2 |
| `crates/ui_core/src/platform/windows/dark_mode.rs` | 1 |

### 出现位置

- `crates/ui_core/src/platform/windows/dark_mode.rs:138`
- `crates/ui_core/src/render/compose.rs:1112`
- `crates/ui_core/src/render/compose.rs:1198`

