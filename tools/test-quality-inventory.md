# ui_core 测试质量清单

> 本文件由 `cargo xtask test-inventory` 生成，请勿手工编辑。
> 复现比对：`cargo xtask test-inventory --check`（不一致时退出码为 1）；本阶段未接入 CI 阻断（PLAN M0 退出标准）。
> 清单反映生成时工作树的内容：`crates/ui_core` 改动后必须重新生成，否则 `--check` 会失败。
> 用途：PLAN M0-02 / Q-01 / D20 的测试质量清点——实现锁定测试、cfg 插桩与协议假设；本阶段只清点分类，不删除测试、不改行为。

## 生成规则

- 扫描范围：`crates/ui_core/src` 与（存在时）`crates/ui_core/examples` 下全部 `.rs` 文件，本次共 322 个（src 310、examples 12）。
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
| 1 | `cfg(feature = "test-support")` | 559 | 548 | 11 | 87 | 9 |
| 2 | `cfg(feature = "perf-probe")` | 374 | 366 | 8 | 44 | 5 |
| 3 | `cfg(feature = "automation")` | 11 | 11 | 0 | 4 | 0 |
| 4 | `cfg(feature = "hud")` | 75 | 69 | 6 | 18 | 0 |
| 5 | `include_str!` | 17 | 17 | 0 | 6 | 0 |
| 6 | `#[ignore]` | 3 | 3 | 0 | 2 | 0 |
| — | cfg 插桩合计（四个 feature） | 1019 | 994 | 25 | 97 | 19 |
| — | 全部类别合计 | 1039 | 1014 | 25 | 102 | 19 |

## 重点文件

全部类别合计不低于 20 处的前 10 个文件（合计降序、路径升序）。

| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `crates/ui_core/src/popup/tests.rs` | 63 | 0 | 0 | 0 | 0 | 0 | 63 |
| `crates/ui_core/src/window.rs` | 34 | 16 | 0 | 12 | 0 | 0 | 62 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 | 36 | 0 | 0 | 5 | 0 | 51 |
| `crates/ui_core/src/render/macos/compositor.rs` | 15 | 35 | 0 | 0 | 0 | 0 | 50 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 | 19 | 0 | 5 | 0 | 0 | 50 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 | 15 | 0 | 6 | 0 | 0 | 48 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 | 1 | 0 | 0 | 0 | 0 | 45 |
| `crates/ui_core/src/app.rs` | 27 | 4 | 4 | 7 | 0 | 0 | 42 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 | 14 | 0 | 5 | 0 | 0 | 40 |
| `crates/ui_core/src/render/stats.rs` | 0 | 35 | 0 | 0 | 0 | 0 | 35 |

## 1. `cfg(feature = "test-support")`

- 出现处：559（其中 src 548、examples 11）
- 涉及文件：87
- 高密度文件（单文件 ≥ 20 处）：9

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/popup/tests.rs` | 63 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 |
| `crates/ui_core/src/window.rs` | 34 |
| `crates/ui_core/src/app.rs` | 27 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 |
| `crates/ui_core/src/app/invalidate_tests.rs` | 23 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 |
| `crates/ui_core/src/paint/pass.rs` | 20 |
| `crates/ui_core/src/node/tree.rs` | 16 |
| `crates/ui_core/src/render/macos/compositor.rs` | 15 |
| `crates/ui_core/src/window/frame.rs` | 14 |
| `crates/ui_core/src/app/virtual_list.rs` | 13 |
| `crates/ui_core/src/a11y/adapter.rs` | 12 |
| `crates/ui_core/src/app/probe.rs` | 11 |
| `crates/ui_core/src/render/windows/compositor.rs` | 11 |
| `crates/ui_core/src/window/record.rs` | 11 |
| `crates/ui_core/src/app/frame.rs` | 10 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 |
| `crates/ui_core/src/app/text_pass.rs` | 9 |
| `crates/ui_core/src/window/resources.rs` | 8 |
| `crates/ui_core/examples/demo/scene.rs` | 6 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 6 |
| `crates/ui_core/src/window/paint.rs` | 6 |
| `crates/ui_core/src/error.rs` | 5 |
| `crates/ui_core/src/render/compose.rs` | 5 |
| `crates/ui_core/src/text/context.rs` | 5 |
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
| `crates/ui_core/src/app/window_set.rs` | 2 |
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
- `crates/ui_core/examples/demo/scene.rs:531`
- `crates/ui_core/examples/demo/scene.rs:536`
- `crates/ui_core/examples/demo/scene.rs:541`
- `crates/ui_core/examples/demo/scene.rs:547`
- `crates/ui_core/examples/demo/scene/a11y.rs:384`
- `crates/ui_core/examples/demo/scene/cjk.rs:85`
- `crates/ui_core/examples/demo/scene/ime.rs:570`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:799`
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
- `crates/ui_core/src/app.rs:117`
- `crates/ui_core/src/app.rs:130`
- `crates/ui_core/src/app.rs:371`
- `crates/ui_core/src/app.rs:384`
- `crates/ui_core/src/app.rs:429`
- `crates/ui_core/src/app.rs:544`
- `crates/ui_core/src/app.rs:549`
- `crates/ui_core/src/app.rs:554`
- `crates/ui_core/src/app.rs:682`
- `crates/ui_core/src/app.rs:692`
- `crates/ui_core/src/app.rs:976`
- `crates/ui_core/src/app.rs:1103`
- `crates/ui_core/src/app.rs:1709`
- `crates/ui_core/src/app.rs:1715`
- `crates/ui_core/src/app.rs:1720`
- `crates/ui_core/src/app.rs:1762`
- `crates/ui_core/src/app.rs:1767`
- `crates/ui_core/src/app.rs:1780`
- `crates/ui_core/src/app.rs:2031`
- `crates/ui_core/src/app.rs:2036`
- `crates/ui_core/src/app.rs:2073`
- `crates/ui_core/src/app.rs:2142`
- `crates/ui_core/src/app.rs:2145`
- `crates/ui_core/src/app.rs:2159`
- `crates/ui_core/src/app.rs:2167`
- `crates/ui_core/src/app.rs:2170`
- `crates/ui_core/src/app.rs:2173`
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
- `crates/ui_core/src/app/interaction_tests.rs:1074`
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
- `crates/ui_core/src/app/resources_tests.rs:801`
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
- `crates/ui_core/src/app/text_pass.rs:521`
- `crates/ui_core/src/app/text_pass.rs:550`
- `crates/ui_core/src/app/text_pass.rs:567`
- `crates/ui_core/src/app/text_pass.rs:2630`
- `crates/ui_core/src/app/text_pass.rs:2892`
- `crates/ui_core/src/app/text_pass.rs:2959`
- `crates/ui_core/src/app/text_pass.rs:3001`
- `crates/ui_core/src/app/text_pass.rs:3028`
- `crates/ui_core/src/app/text_pass.rs:3318`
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
- `crates/ui_core/src/error.rs:371`
- `crates/ui_core/src/error.rs:426`
- `crates/ui_core/src/error.rs:450`
- `crates/ui_core/src/error.rs:510`
- `crates/ui_core/src/error.rs:519`
- `crates/ui_core/src/focus.rs:6`
- `crates/ui_core/src/interaction.rs:1049`
- `crates/ui_core/src/lib.rs:24`
- `crates/ui_core/src/node/dependency.rs:63`
- `crates/ui_core/src/node/signal.rs:516`
- `crates/ui_core/src/node/signal.rs:521`
- `crates/ui_core/src/node/signal.rs:526`
- `crates/ui_core/src/node/tree.rs:15`
- `crates/ui_core/src/node/tree.rs:890`
- `crates/ui_core/src/node/tree.rs:907`
- `crates/ui_core/src/node/tree.rs:932`
- `crates/ui_core/src/node/tree.rs:957`
- `crates/ui_core/src/node/tree.rs:1227`
- `crates/ui_core/src/node/tree.rs:1232`
- `crates/ui_core/src/node/tree.rs:1470`
- `crates/ui_core/src/node/tree.rs:1929`
- `crates/ui_core/src/node/tree.rs:2055`
- `crates/ui_core/src/node/tree.rs:2059`
- `crates/ui_core/src/node/tree.rs:2064`
- `crates/ui_core/src/node/tree.rs:2598`
- `crates/ui_core/src/node/tree.rs:2735`
- `crates/ui_core/src/node/tree.rs:2770`
- `crates/ui_core/src/node/tree.rs:2775`
- `crates/ui_core/src/node/tree/arena.rs:72`
- `crates/ui_core/src/node/tree/arena.rs:89`
- `crates/ui_core/src/node/tree/arena.rs:114`
- `crates/ui_core/src/node/tree/arena.rs:711`
- `crates/ui_core/src/node/tree/content.rs:2023`
- `crates/ui_core/src/node/tree/content.rs:2026`
- `crates/ui_core/src/node/tree/content.rs:2265`
- `crates/ui_core/src/node/tree/dirty.rs:443`
- `crates/ui_core/src/node/tree/dirty.rs:454`
- `crates/ui_core/src/node/tree/dirty.rs:463`
- `crates/ui_core/src/node/tree/traverse.rs:9`
- `crates/ui_core/src/node/tree/traverse.rs:20`
- `crates/ui_core/src/node/tree/traverse.rs:39`
- `crates/ui_core/src/node/tree/traverse.rs:50`
- `crates/ui_core/src/paint/geometry.rs:28`
- `crates/ui_core/src/paint/geometry_builder.rs:576`
- `crates/ui_core/src/paint/instance.rs:205`
- `crates/ui_core/src/paint/instance.rs:214`
- `crates/ui_core/src/paint/instance.rs:219`
- `crates/ui_core/src/paint/pass.rs:5`
- `crates/ui_core/src/paint/pass.rs:59`
- `crates/ui_core/src/paint/pass.rs:82`
- `crates/ui_core/src/paint/pass.rs:108`
- `crates/ui_core/src/paint/pass.rs:133`
- `crates/ui_core/src/paint/pass.rs:306`
- `crates/ui_core/src/paint/pass.rs:329`
- `crates/ui_core/src/paint/pass.rs:953`
- `crates/ui_core/src/paint/pass.rs:955`
- `crates/ui_core/src/paint/pass.rs:1398`
- `crates/ui_core/src/paint/pass.rs:2582`
- `crates/ui_core/src/paint/pass.rs:2647`
- `crates/ui_core/src/paint/pass.rs:3000`
- `crates/ui_core/src/paint/pass.rs:3126`
- `crates/ui_core/src/paint/pass.rs:3240`
- `crates/ui_core/src/paint/pass.rs:3381`
- `crates/ui_core/src/paint/pass.rs:4636`
- `crates/ui_core/src/paint/pass.rs:4672`
- `crates/ui_core/src/paint/pass.rs:8032`
- `crates/ui_core/src/paint/pass.rs:9453`
- `crates/ui_core/src/paint/scene.rs:522`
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
- `crates/ui_core/src/render/chain.rs:1214`
- `crates/ui_core/src/render/compose.rs:524`
- `crates/ui_core/src/render/compose.rs:765`
- `crates/ui_core/src/render/compose.rs:1274`
- `crates/ui_core/src/render/compose.rs:1931`
- `crates/ui_core/src/render/compose.rs:2088`
- `crates/ui_core/src/render/damage.rs:257`
- `crates/ui_core/src/render/damage.rs:334`
- `crates/ui_core/src/render/damage.rs:347`
- `crates/ui_core/src/render/damage.rs:403`
- `crates/ui_core/src/render/frame.rs:179`
- `crates/ui_core/src/render/layer.rs:276`
- `crates/ui_core/src/render/layer/plan.rs:232`
- `crates/ui_core/src/render/linux.rs:10`
- `crates/ui_core/src/render/linux/compositor.rs:11`
- `crates/ui_core/src/render/linux/compositor.rs:67`
- `crates/ui_core/src/render/linux/compositor.rs:288`
- `crates/ui_core/src/render/linux/compositor.rs:405`
- `crates/ui_core/src/render/linux/compositor.rs:418`
- `crates/ui_core/src/render/linux/compositor.rs:423`
- `crates/ui_core/src/render/linux/compositor.rs:628`
- `crates/ui_core/src/render/linux/compositor.rs:679`
- `crates/ui_core/src/render/linux/compositor.rs:728`
- `crates/ui_core/src/render/linux/compositor.rs:1078`
- `crates/ui_core/src/render/linux/layer.rs:94`
- `crates/ui_core/src/render/linux/layer.rs:290`
- `crates/ui_core/src/render/linux/memory.rs:19`
- `crates/ui_core/src/render/linux/renderer.rs:16`
- `crates/ui_core/src/render/linux/renderer.rs:18`
- `crates/ui_core/src/render/linux/renderer.rs:110`
- `crates/ui_core/src/render/linux/renderer.rs:118`
- `crates/ui_core/src/render/linux/renderer.rs:142`
- `crates/ui_core/src/render/linux/renderer.rs:333`
- `crates/ui_core/src/render/linux/renderer.rs:368`
- `crates/ui_core/src/render/linux/renderer.rs:373`
- `crates/ui_core/src/render/linux/renderer.rs:378`
- `crates/ui_core/src/render/linux/renderer.rs:383`
- `crates/ui_core/src/render/linux/renderer.rs:441`
- `crates/ui_core/src/render/linux/renderer.rs:516`
- `crates/ui_core/src/render/linux/renderer.rs:518`
- `crates/ui_core/src/render/linux/renderer.rs:532`
- `crates/ui_core/src/render/linux/renderer.rs:534`
- `crates/ui_core/src/render/linux/renderer.rs:627`
- `crates/ui_core/src/render/linux/renderer.rs:632`
- `crates/ui_core/src/render/linux/renderer.rs:637`
- `crates/ui_core/src/render/linux/renderer.rs:642`
- `crates/ui_core/src/render/linux/renderer.rs:828`
- `crates/ui_core/src/render/linux/renderer.rs:830`
- `crates/ui_core/src/render/macos.rs:10`
- `crates/ui_core/src/render/macos/compositor.rs:15`
- `crates/ui_core/src/render/macos/compositor.rs:64`
- `crates/ui_core/src/render/macos/compositor.rs:112`
- `crates/ui_core/src/render/macos/compositor.rs:181`
- `crates/ui_core/src/render/macos/compositor.rs:208`
- `crates/ui_core/src/render/macos/compositor.rs:213`
- `crates/ui_core/src/render/macos/compositor.rs:252`
- `crates/ui_core/src/render/macos/compositor.rs:306`
- `crates/ui_core/src/render/macos/compositor.rs:361`
- `crates/ui_core/src/render/macos/compositor.rs:385`
- `crates/ui_core/src/render/macos/compositor.rs:2707`
- `crates/ui_core/src/render/macos/compositor.rs:2712`
- `crates/ui_core/src/render/macos/compositor.rs:2745`
- `crates/ui_core/src/render/macos/compositor.rs:2760`
- `crates/ui_core/src/render/macos/compositor.rs:2782`
- `crates/ui_core/src/render/macos/layer.rs:84`
- `crates/ui_core/src/render/macos/layer.rs:157`
- `crates/ui_core/src/render/macos/queue.rs:13`
- `crates/ui_core/src/render/macos/queue.rs:174`
- `crates/ui_core/src/render/macos/queue.rs:193`
- `crates/ui_core/src/render/macos/queue.rs:248`
- `crates/ui_core/src/render/macos/renderer.rs:27`
- `crates/ui_core/src/render/macos/renderer.rs:31`
- `crates/ui_core/src/render/macos/renderer.rs:205`
- `crates/ui_core/src/render/macos/renderer.rs:213`
- `crates/ui_core/src/render/macos/renderer.rs:255`
- `crates/ui_core/src/render/macos/renderer.rs:563`
- `crates/ui_core/src/render/macos/renderer.rs:622`
- `crates/ui_core/src/render/macos/renderer.rs:627`
- `crates/ui_core/src/render/macos/renderer.rs:632`
- `crates/ui_core/src/render/macos/renderer.rs:637`
- `crates/ui_core/src/render/macos/renderer.rs:767`
- `crates/ui_core/src/render/macos/renderer.rs:864`
- `crates/ui_core/src/render/macos/renderer.rs:866`
- `crates/ui_core/src/render/macos/renderer.rs:886`
- `crates/ui_core/src/render/macos/renderer.rs:888`
- `crates/ui_core/src/render/macos/renderer.rs:1112`
- `crates/ui_core/src/render/macos/renderer.rs:1117`
- `crates/ui_core/src/render/macos/renderer.rs:1122`
- `crates/ui_core/src/render/macos/renderer.rs:1127`
- `crates/ui_core/src/render/macos/renderer.rs:1405`
- `crates/ui_core/src/render/macos/renderer.rs:1410`
- `crates/ui_core/src/render/macos/renderer.rs:1426`
- `crates/ui_core/src/render/macos/renderer.rs:1448`
- `crates/ui_core/src/render/macos/renderer.rs:1450`
- `crates/ui_core/src/render/macos/renderer.rs:1468`
- `crates/ui_core/src/render/macos/renderer.rs:1470`
- `crates/ui_core/src/render/macos/renderer.rs:1498`
- `crates/ui_core/src/render/timer.rs:79`
- `crates/ui_core/src/render/windows.rs:11`
- `crates/ui_core/src/render/windows/compositor.rs:19`
- `crates/ui_core/src/render/windows/compositor.rs:107`
- `crates/ui_core/src/render/windows/compositor.rs:118`
- `crates/ui_core/src/render/windows/compositor.rs:261`
- `crates/ui_core/src/render/windows/compositor.rs:274`
- `crates/ui_core/src/render/windows/compositor.rs:279`
- `crates/ui_core/src/render/windows/compositor.rs:408`
- `crates/ui_core/src/render/windows/compositor.rs:430`
- `crates/ui_core/src/render/windows/compositor.rs:490`
- `crates/ui_core/src/render/windows/compositor.rs:508`
- `crates/ui_core/src/render/windows/compositor.rs:574`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4160`
- `crates/ui_core/src/render/windows/compositor/timings.rs:40`
- `crates/ui_core/src/render/windows/device.rs:191`
- `crates/ui_core/src/render/windows/device.rs:409`
- `crates/ui_core/src/render/windows/device.rs:899`
- `crates/ui_core/src/render/windows/layer.rs:104`
- `crates/ui_core/src/render/windows/layer.rs:320`
- `crates/ui_core/src/render/windows/queue.rs:229`
- `crates/ui_core/src/render/windows/renderer.rs:27`
- `crates/ui_core/src/render/windows/renderer.rs:29`
- `crates/ui_core/src/render/windows/renderer.rs:83`
- `crates/ui_core/src/render/windows/renderer.rs:115`
- `crates/ui_core/src/render/windows/renderer.rs:123`
- `crates/ui_core/src/render/windows/renderer.rs:203`
- `crates/ui_core/src/render/windows/renderer.rs:431`
- `crates/ui_core/src/render/windows/renderer.rs:467`
- `crates/ui_core/src/render/windows/renderer.rs:469`
- `crates/ui_core/src/render/windows/renderer.rs:509`
- `crates/ui_core/src/render/windows/renderer.rs:530`
- `crates/ui_core/src/render/windows/renderer.rs:535`
- `crates/ui_core/src/render/windows/renderer.rs:548`
- `crates/ui_core/src/render/windows/renderer.rs:614`
- `crates/ui_core/src/render/windows/renderer.rs:688`
- `crates/ui_core/src/render/windows/renderer.rs:690`
- `crates/ui_core/src/render/windows/renderer.rs:1012`
- `crates/ui_core/src/render/windows/renderer.rs:1017`
- `crates/ui_core/src/render/windows/renderer.rs:1022`
- `crates/ui_core/src/render/windows/renderer.rs:1029`
- `crates/ui_core/src/render/windows/renderer.rs:1328`
- `crates/ui_core/src/render/windows/renderer.rs:1330`
- `crates/ui_core/src/render/windows/renderer.rs:1473`
- `crates/ui_core/src/render/windows/renderer.rs:1475`
- `crates/ui_core/src/render/windows/renderer.rs:2079`
- `crates/ui_core/src/render/windows/renderer.rs:2081`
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
- `crates/ui_core/src/window.rs:858`
- `crates/ui_core/src/window.rs:862`
- `crates/ui_core/src/window.rs:873`
- `crates/ui_core/src/window.rs:881`
- `crates/ui_core/src/window.rs:923`
- `crates/ui_core/src/window.rs:1195`
- `crates/ui_core/src/window.rs:1205`
- `crates/ui_core/src/window.rs:1210`
- `crates/ui_core/src/window.rs:1238`
- `crates/ui_core/src/window.rs:1255`
- `crates/ui_core/src/window.rs:1260`
- `crates/ui_core/src/window.rs:1434`
- `crates/ui_core/src/window.rs:1438`
- `crates/ui_core/src/window.rs:1442`
- `crates/ui_core/src/window.rs:1446`
- `crates/ui_core/src/window.rs:1450`
- `crates/ui_core/src/window.rs:1454`
- `crates/ui_core/src/window.rs:1461`
- `crates/ui_core/src/window.rs:1462`
- `crates/ui_core/src/window.rs:1475`
- `crates/ui_core/src/window/a11y.rs:141`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/a11y.rs:151`
- `crates/ui_core/src/window/frame.rs:103`
- `crates/ui_core/src/window/frame.rs:192`
- `crates/ui_core/src/window/frame.rs:204`
- `crates/ui_core/src/window/frame.rs:210`
- `crates/ui_core/src/window/frame.rs:224`
- `crates/ui_core/src/window/frame.rs:270`
- `crates/ui_core/src/window/frame.rs:272`
- `crates/ui_core/src/window/frame.rs:281`
- `crates/ui_core/src/window/frame.rs:285`
- `crates/ui_core/src/window/frame.rs:352`
- `crates/ui_core/src/window/frame.rs:368`
- `crates/ui_core/src/window/frame.rs:441`
- `crates/ui_core/src/window/frame.rs:477`
- `crates/ui_core/src/window/frame.rs:604`
- `crates/ui_core/src/window/paint.rs:4`
- `crates/ui_core/src/window/paint.rs:56`
- `crates/ui_core/src/window/paint.rs:89`
- `crates/ui_core/src/window/paint.rs:119`
- `crates/ui_core/src/window/paint.rs:652`
- `crates/ui_core/src/window/paint.rs:1467`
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
- `crates/ui_core/src/window/resources.rs:178`
- `crates/ui_core/src/window/resources.rs:195`
- `crates/ui_core/src/window/resources.rs:202`
- `crates/ui_core/src/window/resources.rs:204`
- `crates/ui_core/src/window/resources.rs:284`
- `crates/ui_core/src/window/resources.rs:352`
- `crates/ui_core/src/window/resources.rs:360`
- `crates/ui_core/src/window/resources.rs:369`
- `crates/ui_core/src/window/surface.rs:353`
- `crates/ui_core/src/window/tests.rs:149`

## 2. `cfg(feature = "perf-probe")`

- 出现处：374（其中 src 366、examples 8）
- 涉及文件：44
- 高密度文件（单文件 ≥ 20 处）：5

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/linux/compositor.rs` | 36 |
| `crates/ui_core/src/render/macos/compositor.rs` | 35 |
| `crates/ui_core/src/render/stats.rs` | 35 |
| `crates/ui_core/src/render/windows/compositor/record.rs` | 31 |
| `crates/ui_core/src/text/atlas.rs` | 23 |
| `crates/ui_core/src/render/windows/renderer.rs` | 19 |
| `crates/ui_core/src/window.rs` | 16 |
| `crates/ui_core/src/render/macos/renderer.rs` | 15 |
| `crates/ui_core/src/render/linux/renderer.rs` | 14 |
| `crates/ui_core/src/render/windows/compositor.rs` | 14 |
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
| `crates/ui_core/src/render/windows/device.rs` | 5 |
| `crates/ui_core/src/app.rs` | 4 |
| `crates/ui_core/src/render/windows/compositor/plan.rs` | 4 |
| `crates/ui_core/examples/demo/main.rs` | 3 |
| `crates/ui_core/src/a11y/adapter.rs` | 3 |
| `crates/ui_core/src/app/window_set.rs` | 3 |
| `crates/ui_core/src/render/windows/compositor/upload.rs` | 3 |
| `crates/ui_core/src/paint/instance.rs` | 2 |
| `crates/ui_core/src/window/paint.rs` | 2 |
| `crates/ui_core/src/window/surface.rs` | 2 |
| `crates/ui_core/src/app/a11y.rs` | 1 |
| `crates/ui_core/src/app/cache_tests.rs` | 1 |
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
- `crates/ui_core/examples/demo/scene.rs:344`
- `crates/ui_core/examples/demo/scene.rs:373`
- `crates/ui_core/src/a11y/adapter.rs:83`
- `crates/ui_core/src/a11y/adapter.rs:116`
- `crates/ui_core/src/a11y/adapter.rs:214`
- `crates/ui_core/src/app.rs:117`
- `crates/ui_core/src/app.rs:371`
- `crates/ui_core/src/app.rs:429`
- `crates/ui_core/src/app.rs:2164`
- `crates/ui_core/src/app/a11y.rs:189`
- `crates/ui_core/src/app/cache_tests.rs:465`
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
- `crates/ui_core/src/app/text_pass.rs:33`
- `crates/ui_core/src/app/text_pass.rs:58`
- `crates/ui_core/src/app/text_pass.rs:1891`
- `crates/ui_core/src/app/text_pass.rs:1893`
- `crates/ui_core/src/app/text_pass.rs:1923`
- `crates/ui_core/src/app/window_set.rs:292`
- `crates/ui_core/src/app/window_set.rs:300`
- `crates/ui_core/src/app/window_set.rs:579`
- `crates/ui_core/src/lib.rs:21`
- `crates/ui_core/src/paint/instance.rs:395`
- `crates/ui_core/src/paint/instance.rs:399`
- `crates/ui_core/src/paint/pass.rs:273`
- `crates/ui_core/src/paint/pass.rs:278`
- `crates/ui_core/src/paint/pass.rs:282`
- `crates/ui_core/src/paint/pass.rs:284`
- `crates/ui_core/src/paint/pass.rs:286`
- `crates/ui_core/src/paint/pass.rs:288`
- `crates/ui_core/src/paint/pass.rs:295`
- `crates/ui_core/src/paint/pass.rs:297`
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
- `crates/ui_core/src/render/compose.rs:765`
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
- `crates/ui_core/src/render/linux/compositor.rs:282`
- `crates/ui_core/src/render/linux/compositor.rs:284`
- `crates/ui_core/src/render/linux/compositor.rs:399`
- `crates/ui_core/src/render/linux/compositor.rs:401`
- `crates/ui_core/src/render/linux/compositor.rs:423`
- `crates/ui_core/src/render/linux/compositor.rs:648`
- `crates/ui_core/src/render/linux/compositor.rs:657`
- `crates/ui_core/src/render/linux/compositor.rs:669`
- `crates/ui_core/src/render/linux/compositor.rs:674`
- `crates/ui_core/src/render/linux/compositor.rs:679`
- `crates/ui_core/src/render/linux/compositor.rs:882`
- `crates/ui_core/src/render/linux/compositor.rs:890`
- `crates/ui_core/src/render/linux/compositor.rs:899`
- `crates/ui_core/src/render/linux/compositor.rs:901`
- `crates/ui_core/src/render/linux/compositor.rs:903`
- `crates/ui_core/src/render/linux/compositor.rs:905`
- `crates/ui_core/src/render/linux/compositor.rs:907`
- `crates/ui_core/src/render/linux/compositor.rs:909`
- `crates/ui_core/src/render/linux/compositor.rs:911`
- `crates/ui_core/src/render/linux/compositor.rs:913`
- `crates/ui_core/src/render/linux/compositor.rs:915`
- `crates/ui_core/src/render/linux/compositor.rs:917`
- `crates/ui_core/src/render/linux/compositor.rs:919`
- `crates/ui_core/src/render/linux/compositor.rs:926`
- `crates/ui_core/src/render/linux/compositor.rs:928`
- `crates/ui_core/src/render/linux/compositor.rs:930`
- `crates/ui_core/src/render/linux/compositor.rs:932`
- `crates/ui_core/src/render/linux/compositor.rs:934`
- `crates/ui_core/src/render/linux/compositor.rs:936`
- `crates/ui_core/src/render/linux/compositor.rs:938`
- `crates/ui_core/src/render/linux/compositor.rs:2097`
- `crates/ui_core/src/render/linux/compositor.rs:2105`
- `crates/ui_core/src/render/linux/compositor.rs:2196`
- `crates/ui_core/src/render/linux/compositor.rs:3203`
- `crates/ui_core/src/render/linux/layer.rs:290`
- `crates/ui_core/src/render/linux/renderer.rs:20`
- `crates/ui_core/src/render/linux/renderer.rs:110`
- `crates/ui_core/src/render/linux/renderer.rs:248`
- `crates/ui_core/src/render/linux/renderer.rs:256`
- `crates/ui_core/src/render/linux/renderer.rs:331`
- `crates/ui_core/src/render/linux/renderer.rs:366`
- `crates/ui_core/src/render/linux/renderer.rs:373`
- `crates/ui_core/src/render/linux/renderer.rs:422`
- `crates/ui_core/src/render/linux/renderer.rs:429`
- `crates/ui_core/src/render/linux/renderer.rs:516`
- `crates/ui_core/src/render/linux/renderer.rs:532`
- `crates/ui_core/src/render/linux/renderer.rs:627`
- `crates/ui_core/src/render/linux/renderer.rs:632`
- `crates/ui_core/src/render/linux/renderer.rs:828`
- `crates/ui_core/src/render/macos/compositor.rs:17`
- `crates/ui_core/src/render/macos/compositor.rs:64`
- `crates/ui_core/src/render/macos/compositor.rs:108`
- `crates/ui_core/src/render/macos/compositor.rs:110`
- `crates/ui_core/src/render/macos/compositor.rs:177`
- `crates/ui_core/src/render/macos/compositor.rs:179`
- `crates/ui_core/src/render/macos/compositor.rs:213`
- `crates/ui_core/src/render/macos/compositor.rs:334`
- `crates/ui_core/src/render/macos/compositor.rs:341`
- `crates/ui_core/src/render/macos/compositor.rs:351`
- `crates/ui_core/src/render/macos/compositor.rs:356`
- `crates/ui_core/src/render/macos/compositor.rs:361`
- `crates/ui_core/src/render/macos/compositor.rs:728`
- `crates/ui_core/src/render/macos/compositor.rs:745`
- `crates/ui_core/src/render/macos/compositor.rs:747`
- `crates/ui_core/src/render/macos/compositor.rs:749`
- `crates/ui_core/src/render/macos/compositor.rs:751`
- `crates/ui_core/src/render/macos/compositor.rs:753`
- `crates/ui_core/src/render/macos/compositor.rs:755`
- `crates/ui_core/src/render/macos/compositor.rs:757`
- `crates/ui_core/src/render/macos/compositor.rs:759`
- `crates/ui_core/src/render/macos/compositor.rs:761`
- `crates/ui_core/src/render/macos/compositor.rs:763`
- `crates/ui_core/src/render/macos/compositor.rs:765`
- `crates/ui_core/src/render/macos/compositor.rs:772`
- `crates/ui_core/src/render/macos/compositor.rs:774`
- `crates/ui_core/src/render/macos/compositor.rs:776`
- `crates/ui_core/src/render/macos/compositor.rs:778`
- `crates/ui_core/src/render/macos/compositor.rs:780`
- `crates/ui_core/src/render/macos/compositor.rs:782`
- `crates/ui_core/src/render/macos/compositor.rs:784`
- `crates/ui_core/src/render/macos/compositor.rs:1256`
- `crates/ui_core/src/render/macos/compositor.rs:1262`
- `crates/ui_core/src/render/macos/compositor.rs:1331`
- `crates/ui_core/src/render/macos/compositor.rs:2111`
- `crates/ui_core/src/render/macos/layer.rs:157`
- `crates/ui_core/src/render/macos/renderer.rs:35`
- `crates/ui_core/src/render/macos/renderer.rs:205`
- `crates/ui_core/src/render/macos/renderer.rs:379`
- `crates/ui_core/src/render/macos/renderer.rs:387`
- `crates/ui_core/src/render/macos/renderer.rs:561`
- `crates/ui_core/src/render/macos/renderer.rs:620`
- `crates/ui_core/src/render/macos/renderer.rs:627`
- `crates/ui_core/src/render/macos/renderer.rs:748`
- `crates/ui_core/src/render/macos/renderer.rs:755`
- `crates/ui_core/src/render/macos/renderer.rs:864`
- `crates/ui_core/src/render/macos/renderer.rs:886`
- `crates/ui_core/src/render/macos/renderer.rs:1112`
- `crates/ui_core/src/render/macos/renderer.rs:1117`
- `crates/ui_core/src/render/macos/renderer.rs:1448`
- `crates/ui_core/src/render/macos/renderer.rs:1468`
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
- `crates/ui_core/src/render/windows/compositor.rs:257`
- `crates/ui_core/src/render/windows/compositor.rs:259`
- `crates/ui_core/src/render/windows/compositor.rs:279`
- `crates/ui_core/src/render/windows/compositor.rs:453`
- `crates/ui_core/src/render/windows/compositor.rs:460`
- `crates/ui_core/src/render/windows/compositor.rs:470`
- `crates/ui_core/src/render/windows/compositor.rs:475`
- `crates/ui_core/src/render/windows/compositor.rs:480`
- `crates/ui_core/src/render/windows/compositor.rs:485`
- `crates/ui_core/src/render/windows/compositor.rs:490`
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
- `crates/ui_core/src/render/windows/compositor/tests.rs:98`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3717`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3723`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3785`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3793`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3813`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3834`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3858`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3861`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3868`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3889`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3918`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4424`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4438`
- `crates/ui_core/src/render/windows/compositor/upload.rs:378`
- `crates/ui_core/src/render/windows/compositor/upload.rs:385`
- `crates/ui_core/src/render/windows/compositor/upload.rs:422`
- `crates/ui_core/src/render/windows/device.rs:191`
- `crates/ui_core/src/render/windows/device.rs:409`
- `crates/ui_core/src/render/windows/device.rs:837`
- `crates/ui_core/src/render/windows/device.rs:842`
- `crates/ui_core/src/render/windows/device.rs:899`
- `crates/ui_core/src/render/windows/layer.rs:320`
- `crates/ui_core/src/render/windows/renderer.rs:31`
- `crates/ui_core/src/render/windows/renderer.rs:83`
- `crates/ui_core/src/render/windows/renderer.rs:115`
- `crates/ui_core/src/render/windows/renderer.rs:327`
- `crates/ui_core/src/render/windows/renderer.rs:335`
- `crates/ui_core/src/render/windows/renderer.rs:343`
- `crates/ui_core/src/render/windows/renderer.rs:351`
- `crates/ui_core/src/render/windows/renderer.rs:429`
- `crates/ui_core/src/render/windows/renderer.rs:467`
- `crates/ui_core/src/render/windows/renderer.rs:507`
- `crates/ui_core/src/render/windows/renderer.rs:530`
- `crates/ui_core/src/render/windows/renderer.rs:595`
- `crates/ui_core/src/render/windows/renderer.rs:602`
- `crates/ui_core/src/render/windows/renderer.rs:688`
- `crates/ui_core/src/render/windows/renderer.rs:1012`
- `crates/ui_core/src/render/windows/renderer.rs:1017`
- `crates/ui_core/src/render/windows/renderer.rs:1328`
- `crates/ui_core/src/render/windows/renderer.rs:1473`
- `crates/ui_core/src/render/windows/renderer.rs:2079`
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
- `crates/ui_core/src/window.rs:777`
- `crates/ui_core/src/window.rs:782`
- `crates/ui_core/src/window.rs:787`
- `crates/ui_core/src/window.rs:797`
- `crates/ui_core/src/window.rs:802`
- `crates/ui_core/src/window.rs:806`
- `crates/ui_core/src/window.rs:815`
- `crates/ui_core/src/window.rs:828`
- `crates/ui_core/src/window.rs:1181`
- `crates/ui_core/src/window.rs:1185`
- `crates/ui_core/src/window.rs:1190`
- `crates/ui_core/src/window/a11y.rs:151`
- `crates/ui_core/src/window/paint.rs:23`
- `crates/ui_core/src/window/paint.rs:1232`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:7`
- `crates/ui_core/src/window/record.rs:12`
- `crates/ui_core/src/window/record.rs:20`
- `crates/ui_core/src/window/record.rs:25`
- `crates/ui_core/src/window/record.rs:238`
- `crates/ui_core/src/window/resources.rs:352`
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
- `crates/ui_core/src/app.rs:1103`
- `crates/ui_core/src/app.rs:2126`
- `crates/ui_core/src/app.rs:2176`
- `crates/ui_core/src/app/automation.rs:43`
- `crates/ui_core/src/app/automation.rs:49`
- `crates/ui_core/src/app/automation.rs:55`
- `crates/ui_core/src/app/automation.rs:60`
- `crates/ui_core/src/app/input.rs:293`
- `crates/ui_core/src/node/tree.rs:2770`
- `crates/ui_core/src/node/tree.rs:2775`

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
- `crates/ui_core/examples/demo/scene.rs:382`
- `crates/ui_core/examples/demo/scene.rs:453`
- `crates/ui_core/examples/demo/scene.rs:726`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:796`
- `crates/ui_core/src/app.rs:8`
- `crates/ui_core/src/app.rs:40`
- `crates/ui_core/src/app.rs:125`
- `crates/ui_core/src/app.rs:379`
- `crates/ui_core/src/app.rs:1931`
- `crates/ui_core/src/app.rs:1936`
- `crates/ui_core/src/app.rs:2123`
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
- `crates/ui_core/src/app/window_set.rs:582`
- `crates/ui_core/src/lib.rs:27`
- `crates/ui_core/src/node/tree.rs:1480`
- `crates/ui_core/src/render/linux/renderer.rs:22`
- `crates/ui_core/src/render/linux/renderer.rs:236`
- `crates/ui_core/src/render/linux/renderer.rs:329`
- `crates/ui_core/src/render/linux/renderer.rs:364`
- `crates/ui_core/src/render/linux/renderer.rs:457`
- `crates/ui_core/src/render/macos/renderer.rs:33`
- `crates/ui_core/src/render/macos/renderer.rs:37`
- `crates/ui_core/src/render/macos/renderer.rs:367`
- `crates/ui_core/src/render/macos/renderer.rs:559`
- `crates/ui_core/src/render/macos/renderer.rs:618`
- `crates/ui_core/src/render/macos/renderer.rs:782`
- `crates/ui_core/src/render/timer.rs:84`
- `crates/ui_core/src/render/timer.rs:122`
- `crates/ui_core/src/render/windows/renderer.rs:33`
- `crates/ui_core/src/render/windows/renderer.rs:315`
- `crates/ui_core/src/render/windows/renderer.rs:427`
- `crates/ui_core/src/render/windows/renderer.rs:505`
- `crates/ui_core/src/render/windows/renderer.rs:630`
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
- `crates/ui_core/src/window.rs:1467`
- `crates/ui_core/src/window.rs:1471`
- `crates/ui_core/src/window/frame.rs:105`
- `crates/ui_core/src/window/frame.rs:187`
- `crates/ui_core/src/window/frame.rs:199`
- `crates/ui_core/src/window/frame.rs:217`
- `crates/ui_core/src/window/frame.rs:219`
- `crates/ui_core/src/window/frame.rs:338`
- `crates/ui_core/src/window/frame.rs:347`
- `crates/ui_core/src/window/frame.rs:564`
- `crates/ui_core/src/window/paint.rs:218`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:86`
- `crates/ui_core/src/window/record.rs:95`
- `crates/ui_core/src/window/record.rs:102`
- `crates/ui_core/src/window/record.rs:163`
- `crates/ui_core/src/window/surface.rs:365`

## 5. `include_str!`

- 出现处：17（其中 src 17、examples 0）
- 涉及文件：6
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/colorspace.rs` | 7 |
| `crates/ui_core/src/render/linux/compositor.rs` | 5 |
| `crates/ui_core/src/platform/windows/event_loop/pump.rs` | 2 |
| `crates/ui_core/src/platform/macos_pump.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 |
| `crates/ui_core/src/render/windows/swapchain.rs` | 1 |

### 出现位置

- `crates/ui_core/src/platform/macos_pump.rs:175`
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:820`
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:839`
- `crates/ui_core/src/render/colorspace.rs:54`
- `crates/ui_core/src/render/colorspace.rs:58`
- `crates/ui_core/src/render/colorspace.rs:62`
- `crates/ui_core/src/render/colorspace.rs:96`
- `crates/ui_core/src/render/colorspace.rs:105`
- `crates/ui_core/src/render/colorspace.rs:106`
- `crates/ui_core/src/render/colorspace.rs:118`
- `crates/ui_core/src/render/linux/compositor.rs:3287`
- `crates/ui_core/src/render/linux/compositor.rs:3300`
- `crates/ui_core/src/render/linux/compositor.rs:3301`
- `crates/ui_core/src/render/linux/compositor.rs:3376`
- `crates/ui_core/src/render/linux/compositor.rs:3433`
- `crates/ui_core/src/render/windows/compositor/tests.rs:307`
- `crates/ui_core/src/render/windows/swapchain.rs:369`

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
- `crates/ui_core/src/render/compose.rs:1138`
- `crates/ui_core/src/render/compose.rs:1224`

