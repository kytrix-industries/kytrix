# ui_core 测试质量清单

> 本文件由 `cargo xtask test-inventory` 生成，请勿手工编辑。
> 复现比对：`cargo xtask test-inventory --check`（不一致时退出码为 1）；本阶段未接入 CI 阻断（PLAN M0 退出标准）。
> 清单反映生成时工作树的内容：`crates/ui_core` 改动后必须重新生成，否则 `--check` 会失败。
> 用途：PLAN M0-02 / Q-01 / D20 的测试质量清点——实现锁定测试、cfg 插桩与协议假设；本阶段只清点分类，不删除测试、不改行为。

## 生成规则

- 扫描范围：`crates/ui_core/src` 与（存在时）`crates/ui_core/examples` 下全部 `.rs` 文件，本次共 318 个（src 306、examples 12）。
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
| 1 | `cfg(feature = "test-support")` | 545 | 534 | 11 | 82 | 9 |
| 2 | `cfg(feature = "perf-probe")` | 372 | 364 | 8 | 41 | 5 |
| 3 | `cfg(feature = "automation")` | 10 | 10 | 0 | 3 | 0 |
| 4 | `cfg(feature = "hud")` | 74 | 68 | 6 | 18 | 0 |
| 5 | `include_str!` | 17 | 17 | 0 | 6 | 0 |
| 6 | `#[ignore]` | 3 | 3 | 0 | 2 | 0 |
| — | cfg 插桩合计（四个 feature） | 1001 | 976 | 25 | 91 | 18 |
| — | 全部类别合计 | 1021 | 996 | 25 | 96 | 18 |

## 重点文件

全部类别合计不低于 20 处的前 10 个文件（合计降序、路径升序）。

| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `crates/ui_core/src/app.rs` | 34 | 17 | 7 | 8 | 0 | 0 | 66 |
| `crates/ui_core/src/window.rs` | 34 | 16 | 0 | 12 | 0 | 0 | 62 |
| `crates/ui_core/src/popup/tests.rs` | 61 | 0 | 0 | 0 | 0 | 0 | 61 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 | 36 | 0 | 0 | 5 | 0 | 51 |
| `crates/ui_core/src/render/macos/compositor.rs` | 15 | 35 | 0 | 0 | 0 | 0 | 50 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 | 19 | 0 | 5 | 0 | 0 | 50 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 | 15 | 0 | 6 | 0 | 0 | 48 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 | 0 | 0 | 0 | 0 | 0 | 44 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 | 14 | 0 | 5 | 0 | 0 | 40 |
| `crates/ui_core/src/render/stats.rs` | 0 | 35 | 0 | 0 | 0 | 0 | 35 |

## 1. `cfg(feature = "test-support")`

- 出现处：545（其中 src 534、examples 11）
- 涉及文件：82
- 高密度文件（单文件 ≥ 20 处）：9

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/popup/tests.rs` | 61 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 |
| `crates/ui_core/src/app.rs` | 34 |
| `crates/ui_core/src/window.rs` | 34 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 |
| `crates/ui_core/src/app/invalidate_tests.rs` | 23 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 |
| `crates/ui_core/src/paint/pass.rs` | 20 |
| `crates/ui_core/src/node/tree.rs` | 15 |
| `crates/ui_core/src/render/macos/compositor.rs` | 15 |
| `crates/ui_core/src/window/frame.rs` | 14 |
| `crates/ui_core/src/app/virtual_list.rs` | 13 |
| `crates/ui_core/src/a11y/adapter.rs` | 12 |
| `crates/ui_core/src/render/windows/compositor.rs` | 11 |
| `crates/ui_core/src/window/record.rs` | 11 |
| `crates/ui_core/src/app/frame.rs` | 10 |
| `crates/ui_core/src/app/text_pass.rs` | 10 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 |
| `crates/ui_core/src/window/resources.rs` | 8 |
| `crates/ui_core/examples/demo/scene.rs` | 6 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 6 |
| `crates/ui_core/src/window/paint.rs` | 6 |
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
| `crates/ui_core/src/app/style_pass.rs` | 2 |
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
| `crates/ui_core/src/app/tests.rs` | 1 |
| `crates/ui_core/src/app/timer.rs` | 1 |
| `crates/ui_core/src/focus.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/node/dependency.rs` | 1 |
| `crates/ui_core/src/paint/geometry.rs` | 1 |
| `crates/ui_core/src/paint/scene.rs` | 1 |
| `crates/ui_core/src/perf/probe.rs` | 1 |
| `crates/ui_core/src/perf/profile.rs` | 1 |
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
- `crates/ui_core/examples/demo/scene.rs:536`
- `crates/ui_core/examples/demo/scene.rs:541`
- `crates/ui_core/examples/demo/scene.rs:546`
- `crates/ui_core/examples/demo/scene.rs:552`
- `crates/ui_core/examples/demo/scene/a11y.rs:372`
- `crates/ui_core/examples/demo/scene/cjk.rs:85`
- `crates/ui_core/examples/demo/scene/ime.rs:570`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:672`
- `crates/ui_core/examples/demo/scene/swatch.rs:135`
- `crates/ui_core/src/a11y.rs:671`
- `crates/ui_core/src/a11y.rs:678`
- `crates/ui_core/src/a11y/adapter.rs:49`
- `crates/ui_core/src/a11y/adapter.rs:63`
- `crates/ui_core/src/a11y/adapter.rs:78`
- `crates/ui_core/src/a11y/adapter.rs:91`
- `crates/ui_core/src/a11y/adapter.rs:106`
- `crates/ui_core/src/a11y/adapter.rs:160`
- `crates/ui_core/src/a11y/adapter.rs:166`
- `crates/ui_core/src/a11y/adapter.rs:190`
- `crates/ui_core/src/a11y/adapter.rs:1207`
- `crates/ui_core/src/a11y/adapter.rs:1242`
- `crates/ui_core/src/a11y/adapter.rs:1303`
- `crates/ui_core/src/a11y/adapter.rs:1793`
- `crates/ui_core/src/app.rs:136`
- `crates/ui_core/src/app.rs:176`
- `crates/ui_core/src/app.rs:436`
- `crates/ui_core/src/app.rs:475`
- `crates/ui_core/src/app.rs:506`
- `crates/ui_core/src/app.rs:512`
- `crates/ui_core/src/app.rs:517`
- `crates/ui_core/src/app.rs:550`
- `crates/ui_core/src/app.rs:731`
- `crates/ui_core/src/app.rs:736`
- `crates/ui_core/src/app.rs:741`
- `crates/ui_core/src/app.rs:869`
- `crates/ui_core/src/app.rs:879`
- `crates/ui_core/src/app.rs:997`
- `crates/ui_core/src/app.rs:1117`
- `crates/ui_core/src/app.rs:1123`
- `crates/ui_core/src/app.rs:1231`
- `crates/ui_core/src/app.rs:1437`
- `crates/ui_core/src/app.rs:1687`
- `crates/ui_core/src/app.rs:1856`
- `crates/ui_core/src/app.rs:1862`
- `crates/ui_core/src/app.rs:1867`
- `crates/ui_core/src/app.rs:1909`
- `crates/ui_core/src/app.rs:1914`
- `crates/ui_core/src/app.rs:1927`
- `crates/ui_core/src/app.rs:2189`
- `crates/ui_core/src/app.rs:2194`
- `crates/ui_core/src/app.rs:2417`
- `crates/ui_core/src/app.rs:2529`
- `crates/ui_core/src/app.rs:2532`
- `crates/ui_core/src/app.rs:2546`
- `crates/ui_core/src/app.rs:2554`
- `crates/ui_core/src/app.rs:2557`
- `crates/ui_core/src/app.rs:2560`
- `crates/ui_core/src/app/a11y.rs:141`
- `crates/ui_core/src/app/a11y.rs:148`
- `crates/ui_core/src/app/a11y.rs:159`
- `crates/ui_core/src/app/animation.rs:1212`
- `crates/ui_core/src/app/animation.rs:1217`
- `crates/ui_core/src/app/animation.rs:2072`
- `crates/ui_core/src/app/canvas_text.rs:260`
- `crates/ui_core/src/app/canvas_text.rs:269`
- `crates/ui_core/src/app/frame.rs:6`
- `crates/ui_core/src/app/frame.rs:162`
- `crates/ui_core/src/app/frame.rs:347`
- `crates/ui_core/src/app/frame.rs:372`
- `crates/ui_core/src/app/frame.rs:539`
- `crates/ui_core/src/app/frame.rs:543`
- `crates/ui_core/src/app/frame.rs:548`
- `crates/ui_core/src/app/frame.rs:552`
- `crates/ui_core/src/app/frame.rs:561`
- `crates/ui_core/src/app/frame.rs:565`
- `crates/ui_core/src/app/geometry.rs:128`
- `crates/ui_core/src/app/inherit.rs:20`
- `crates/ui_core/src/app/input.rs:249`
- `crates/ui_core/src/app/interaction_tests.rs:801`
- `crates/ui_core/src/app/interaction_tests.rs:1072`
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
- `crates/ui_core/src/app/multi_window_tests.rs:607`
- `crates/ui_core/src/app/resources_tests.rs:532`
- `crates/ui_core/src/app/scroll.rs:465`
- `crates/ui_core/src/app/signal_api.rs:2`
- `crates/ui_core/src/app/signal_api.rs:6`
- `crates/ui_core/src/app/signal_api.rs:62`
- `crates/ui_core/src/app/style_pass.rs:31`
- `crates/ui_core/src/app/style_pass.rs:36`
- `crates/ui_core/src/app/tests.rs:898`
- `crates/ui_core/src/app/text_edit_tests.rs:1112`
- `crates/ui_core/src/app/text_edit_tests.rs:1162`
- `crates/ui_core/src/app/text_edit_tests.rs:2760`
- `crates/ui_core/src/app/text_edit_tests.rs:2763`
- `crates/ui_core/src/app/text_edit_tests.rs:3068`
- `crates/ui_core/src/app/text_edit_tests.rs:4841`
- `crates/ui_core/src/app/text_edit_tests.rs:4863`
- `crates/ui_core/src/app/text_edit_tests.rs:4885`
- `crates/ui_core/src/app/text_edit_tests.rs:4899`
- `crates/ui_core/src/app/text_edit_tests.rs:4909`
- `crates/ui_core/src/app/text_edit_tests.rs:4964`
- `crates/ui_core/src/app/text_edit_tests.rs:5011`
- `crates/ui_core/src/app/text_edit_tests.rs:5091`
- `crates/ui_core/src/app/text_edit_tests.rs:5139`
- `crates/ui_core/src/app/text_edit_tests.rs:5181`
- `crates/ui_core/src/app/text_edit_tests.rs:5251`
- `crates/ui_core/src/app/text_edit_tests.rs:5307`
- `crates/ui_core/src/app/text_edit_tests.rs:5350`
- `crates/ui_core/src/app/text_edit_tests.rs:5374`
- `crates/ui_core/src/app/text_edit_tests.rs:5384`
- `crates/ui_core/src/app/text_edit_tests.rs:5413`
- `crates/ui_core/src/app/text_edit_tests.rs:5425`
- `crates/ui_core/src/app/text_edit_tests.rs:5439`
- `crates/ui_core/src/app/text_edit_tests.rs:5504`
- `crates/ui_core/src/app/text_edit_tests.rs:5538`
- `crates/ui_core/src/app/text_edit_tests.rs:5609`
- `crates/ui_core/src/app/text_edit_tests.rs:5640`
- `crates/ui_core/src/app/text_edit_tests.rs:5680`
- `crates/ui_core/src/app/text_edit_tests.rs:5753`
- `crates/ui_core/src/app/text_edit_tests.rs:5801`
- `crates/ui_core/src/app/text_edit_tests.rs:5884`
- `crates/ui_core/src/app/text_edit_tests.rs:5920`
- `crates/ui_core/src/app/text_edit_tests.rs:5976`
- `crates/ui_core/src/app/text_edit_tests.rs:5998`
- `crates/ui_core/src/app/text_edit_tests.rs:6014`
- `crates/ui_core/src/app/text_edit_tests.rs:6043`
- `crates/ui_core/src/app/text_edit_tests.rs:6055`
- `crates/ui_core/src/app/text_edit_tests.rs:6075`
- `crates/ui_core/src/app/text_edit_tests.rs:6136`
- `crates/ui_core/src/app/text_edit_tests.rs:6179`
- `crates/ui_core/src/app/text_edit_tests.rs:6224`
- `crates/ui_core/src/app/text_edit_tests.rs:6261`
- `crates/ui_core/src/app/text_edit_tests.rs:6340`
- `crates/ui_core/src/app/text_edit_tests.rs:6389`
- `crates/ui_core/src/app/text_pass.rs:501`
- `crates/ui_core/src/app/text_pass.rs:524`
- `crates/ui_core/src/app/text_pass.rs:539`
- `crates/ui_core/src/app/text_pass.rs:1801`
- `crates/ui_core/src/app/text_pass.rs:2060`
- `crates/ui_core/src/app/text_pass.rs:2122`
- `crates/ui_core/src/app/text_pass.rs:2161`
- `crates/ui_core/src/app/text_pass.rs:2188`
- `crates/ui_core/src/app/text_pass.rs:2404`
- `crates/ui_core/src/app/text_pass.rs:2477`
- `crates/ui_core/src/app/timer.rs:111`
- `crates/ui_core/src/app/virtual_list.rs:354`
- `crates/ui_core/src/app/virtual_list.rs:983`
- `crates/ui_core/src/app/virtual_list.rs:1305`
- `crates/ui_core/src/app/virtual_list.rs:1318`
- `crates/ui_core/src/app/virtual_list.rs:1420`
- `crates/ui_core/src/app/virtual_list.rs:1430`
- `crates/ui_core/src/app/virtual_list.rs:1439`
- `crates/ui_core/src/app/virtual_list.rs:1447`
- `crates/ui_core/src/app/virtual_list.rs:1563`
- `crates/ui_core/src/app/virtual_list.rs:1604`
- `crates/ui_core/src/app/virtual_list.rs:1956`
- `crates/ui_core/src/app/virtual_list.rs:2036`
- `crates/ui_core/src/app/virtual_list.rs:2233`
- `crates/ui_core/src/app/window_set.rs:221`
- `crates/ui_core/src/app/window_set.rs:228`
- `crates/ui_core/src/focus.rs:6`
- `crates/ui_core/src/lib.rs:24`
- `crates/ui_core/src/node/dependency.rs:63`
- `crates/ui_core/src/node/signal.rs:516`
- `crates/ui_core/src/node/signal.rs:521`
- `crates/ui_core/src/node/signal.rs:526`
- `crates/ui_core/src/node/tree.rs:14`
- `crates/ui_core/src/node/tree.rs:887`
- `crates/ui_core/src/node/tree.rs:910`
- `crates/ui_core/src/node/tree.rs:960`
- `crates/ui_core/src/node/tree.rs:986`
- `crates/ui_core/src/node/tree.rs:1256`
- `crates/ui_core/src/node/tree.rs:1261`
- `crates/ui_core/src/node/tree.rs:1499`
- `crates/ui_core/src/node/tree.rs:1962`
- `crates/ui_core/src/node/tree.rs:2086`
- `crates/ui_core/src/node/tree.rs:2090`
- `crates/ui_core/src/node/tree.rs:2095`
- `crates/ui_core/src/node/tree.rs:2537`
- `crates/ui_core/src/node/tree.rs:2685`
- `crates/ui_core/src/node/tree.rs:2690`
- `crates/ui_core/src/node/tree/arena.rs:73`
- `crates/ui_core/src/node/tree/arena.rs:96`
- `crates/ui_core/src/node/tree/arena.rs:146`
- `crates/ui_core/src/node/tree/arena.rs:738`
- `crates/ui_core/src/node/tree/content.rs:1684`
- `crates/ui_core/src/node/tree/content.rs:1687`
- `crates/ui_core/src/node/tree/content.rs:1926`
- `crates/ui_core/src/node/tree/dirty.rs:432`
- `crates/ui_core/src/node/tree/dirty.rs:447`
- `crates/ui_core/src/node/tree/dirty.rs:456`
- `crates/ui_core/src/node/tree/traverse.rs:9`
- `crates/ui_core/src/node/tree/traverse.rs:20`
- `crates/ui_core/src/node/tree/traverse.rs:39`
- `crates/ui_core/src/node/tree/traverse.rs:50`
- `crates/ui_core/src/paint/geometry.rs:28`
- `crates/ui_core/src/paint/instance.rs:209`
- `crates/ui_core/src/paint/instance.rs:218`
- `crates/ui_core/src/paint/instance.rs:223`
- `crates/ui_core/src/paint/pass.rs:5`
- `crates/ui_core/src/paint/pass.rs:59`
- `crates/ui_core/src/paint/pass.rs:82`
- `crates/ui_core/src/paint/pass.rs:108`
- `crates/ui_core/src/paint/pass.rs:133`
- `crates/ui_core/src/paint/pass.rs:306`
- `crates/ui_core/src/paint/pass.rs:329`
- `crates/ui_core/src/paint/pass.rs:955`
- `crates/ui_core/src/paint/pass.rs:957`
- `crates/ui_core/src/paint/pass.rs:1400`
- `crates/ui_core/src/paint/pass.rs:2584`
- `crates/ui_core/src/paint/pass.rs:2649`
- `crates/ui_core/src/paint/pass.rs:3002`
- `crates/ui_core/src/paint/pass.rs:3128`
- `crates/ui_core/src/paint/pass.rs:3242`
- `crates/ui_core/src/paint/pass.rs:3383`
- `crates/ui_core/src/paint/pass.rs:4538`
- `crates/ui_core/src/paint/pass.rs:4574`
- `crates/ui_core/src/paint/pass.rs:7904`
- `crates/ui_core/src/paint/pass.rs:9325`
- `crates/ui_core/src/paint/scene.rs:522`
- `crates/ui_core/src/paint/style.rs:28`
- `crates/ui_core/src/paint/style.rs:34`
- `crates/ui_core/src/perf/probe.rs:228`
- `crates/ui_core/src/perf/profile.rs:178`
- `crates/ui_core/src/platform/macos/event_loop.rs:683`
- `crates/ui_core/src/platform/macos/event_loop.rs:687`
- `crates/ui_core/src/platform/macos/event_loop.rs:725`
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
- `crates/ui_core/src/popup/tests.rs:1132`
- `crates/ui_core/src/popup/tests.rs:1156`
- `crates/ui_core/src/popup/tests.rs:1178`
- `crates/ui_core/src/popup/tests.rs:1215`
- `crates/ui_core/src/popup/tests.rs:1273`
- `crates/ui_core/src/popup/tests.rs:1338`
- `crates/ui_core/src/popup/tests.rs:1372`
- `crates/ui_core/src/popup/tests.rs:1399`
- `crates/ui_core/src/popup/tests.rs:1436`
- `crates/ui_core/src/popup/tests.rs:1467`
- `crates/ui_core/src/popup/tests.rs:1479`
- `crates/ui_core/src/popup/tests.rs:1489`
- `crates/ui_core/src/popup/tests.rs:1525`
- `crates/ui_core/src/popup/tests.rs:1599`
- `crates/ui_core/src/popup/tests.rs:1680`
- `crates/ui_core/src/popup/tests.rs:1716`
- `crates/ui_core/src/popup/tests.rs:1730`
- `crates/ui_core/src/popup/tests.rs:1753`
- `crates/ui_core/src/popup/tests.rs:1785`
- `crates/ui_core/src/popup/tests.rs:1813`
- `crates/ui_core/src/popup/tests.rs:1858`
- `crates/ui_core/src/popup/tests.rs:1890`
- `crates/ui_core/src/popup/tests.rs:1940`
- `crates/ui_core/src/popup/tests.rs:1969`
- `crates/ui_core/src/popup/tests.rs:1998`
- `crates/ui_core/src/popup/tests.rs:2042`
- `crates/ui_core/src/popup/tests.rs:2066`
- `crates/ui_core/src/popup/tests.rs:2081`
- `crates/ui_core/src/popup/tests.rs:2098`
- `crates/ui_core/src/popup/tests.rs:2125`
- `crates/ui_core/src/popup/tests.rs:2173`
- `crates/ui_core/src/popup/tests.rs:2217`
- `crates/ui_core/src/popup/tests.rs:2265`
- `crates/ui_core/src/popup/tests.rs:2307`
- `crates/ui_core/src/popup/tests.rs:2334`
- `crates/ui_core/src/popup/tests.rs:2375`
- `crates/ui_core/src/popup/tests.rs:2413`
- `crates/ui_core/src/popup/tests.rs:2441`
- `crates/ui_core/src/popup/tests.rs:2463`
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
- `crates/ui_core/src/render/linux/compositor.rs:1080`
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
- `crates/ui_core/src/render/macos/compositor.rs:2703`
- `crates/ui_core/src/render/macos/compositor.rs:2708`
- `crates/ui_core/src/render/macos/compositor.rs:2741`
- `crates/ui_core/src/render/macos/compositor.rs:2756`
- `crates/ui_core/src/render/macos/compositor.rs:2778`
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
- `crates/ui_core/src/text/context.rs:38`
- `crates/ui_core/src/text/context.rs:59`
- `crates/ui_core/src/text/context.rs:202`
- `crates/ui_core/src/text/context.rs:219`
- `crates/ui_core/src/text/context.rs:224`
- `crates/ui_core/src/window.rs:25`
- `crates/ui_core/src/window.rs:33`
- `crates/ui_core/src/window.rs:37`
- `crates/ui_core/src/window.rs:292`
- `crates/ui_core/src/window.rs:295`
- `crates/ui_core/src/window.rs:323`
- `crates/ui_core/src/window.rs:325`
- `crates/ui_core/src/window.rs:401`
- `crates/ui_core/src/window.rs:404`
- `crates/ui_core/src/window.rs:434`
- `crates/ui_core/src/window.rs:436`
- `crates/ui_core/src/window.rs:666`
- `crates/ui_core/src/window.rs:670`
- `crates/ui_core/src/window.rs:675`
- `crates/ui_core/src/window.rs:859`
- `crates/ui_core/src/window.rs:863`
- `crates/ui_core/src/window.rs:874`
- `crates/ui_core/src/window.rs:882`
- `crates/ui_core/src/window.rs:924`
- `crates/ui_core/src/window.rs:1174`
- `crates/ui_core/src/window.rs:1184`
- `crates/ui_core/src/window.rs:1189`
- `crates/ui_core/src/window.rs:1217`
- `crates/ui_core/src/window.rs:1234`
- `crates/ui_core/src/window.rs:1239`
- `crates/ui_core/src/window.rs:1413`
- `crates/ui_core/src/window.rs:1417`
- `crates/ui_core/src/window.rs:1421`
- `crates/ui_core/src/window.rs:1425`
- `crates/ui_core/src/window.rs:1429`
- `crates/ui_core/src/window.rs:1433`
- `crates/ui_core/src/window.rs:1440`
- `crates/ui_core/src/window.rs:1441`
- `crates/ui_core/src/window.rs:1454`
- `crates/ui_core/src/window/a11y.rs:119`
- `crates/ui_core/src/window/a11y.rs:124`
- `crates/ui_core/src/window/a11y.rs:129`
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
- `crates/ui_core/src/window/resources.rs:175`
- `crates/ui_core/src/window/resources.rs:192`
- `crates/ui_core/src/window/resources.rs:199`
- `crates/ui_core/src/window/resources.rs:201`
- `crates/ui_core/src/window/resources.rs:281`
- `crates/ui_core/src/window/resources.rs:349`
- `crates/ui_core/src/window/resources.rs:357`
- `crates/ui_core/src/window/resources.rs:366`
- `crates/ui_core/src/window/surface.rs:362`
- `crates/ui_core/src/window/tests.rs:149`

## 2. `cfg(feature = "perf-probe")`

- 出现处：372（其中 src 364、examples 8）
- 涉及文件：41
- 高密度文件（单文件 ≥ 20 处）：5

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/linux/compositor.rs` | 36 |
| `crates/ui_core/src/render/macos/compositor.rs` | 35 |
| `crates/ui_core/src/render/stats.rs` | 35 |
| `crates/ui_core/src/render/windows/compositor/record.rs` | 31 |
| `crates/ui_core/src/text/atlas.rs` | 24 |
| `crates/ui_core/src/render/windows/renderer.rs` | 19 |
| `crates/ui_core/src/app.rs` | 17 |
| `crates/ui_core/src/window.rs` | 16 |
| `crates/ui_core/src/render/macos/renderer.rs` | 15 |
| `crates/ui_core/src/render/linux/renderer.rs` | 14 |
| `crates/ui_core/src/render/windows/compositor.rs` | 14 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 13 |
| `crates/ui_core/src/perf_macros.rs` | 12 |
| `crates/ui_core/src/paint/pass.rs` | 8 |
| `crates/ui_core/src/render/frame.rs` | 8 |
| `crates/ui_core/src/render/timer.rs` | 8 |
| `crates/ui_core/src/app/frame.rs` | 7 |
| `crates/ui_core/src/app/input.rs` | 7 |
| `crates/ui_core/src/window/record.rs` | 7 |
| `crates/ui_core/examples/demo/scene.rs` | 5 |
| `crates/ui_core/src/render/windows/device.rs` | 5 |
| `crates/ui_core/src/render/windows/compositor/plan.rs` | 4 |
| `crates/ui_core/examples/demo/main.rs` | 3 |
| `crates/ui_core/src/a11y/adapter.rs` | 3 |
| `crates/ui_core/src/app/text_pass.rs` | 3 |
| `crates/ui_core/src/app/window_set.rs` | 3 |
| `crates/ui_core/src/render/windows/compositor/upload.rs` | 3 |
| `crates/ui_core/src/paint/instance.rs` | 2 |
| `crates/ui_core/src/window/paint.rs` | 2 |
| `crates/ui_core/src/window/surface.rs` | 2 |
| `crates/ui_core/src/app/a11y.rs` | 1 |
| `crates/ui_core/src/app/cache_tests.rs` | 1 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 1 |
| `crates/ui_core/src/app/scroll.rs` | 1 |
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
- `crates/ui_core/examples/demo/scene.rs:229`
- `crates/ui_core/examples/demo/scene.rs:345`
- `crates/ui_core/examples/demo/scene.rs:375`
- `crates/ui_core/src/a11y/adapter.rs:78`
- `crates/ui_core/src/a11y/adapter.rs:106`
- `crates/ui_core/src/a11y/adapter.rs:190`
- `crates/ui_core/src/app.rs:121`
- `crates/ui_core/src/app.rs:136`
- `crates/ui_core/src/app.rs:421`
- `crates/ui_core/src/app.rs:436`
- `crates/ui_core/src/app.rs:506`
- `crates/ui_core/src/app.rs:522`
- `crates/ui_core/src/app.rs:531`
- `crates/ui_core/src/app.rs:550`
- `crates/ui_core/src/app.rs:562`
- `crates/ui_core/src/app.rs:634`
- `crates/ui_core/src/app.rs:639`
- `crates/ui_core/src/app.rs:648`
- `crates/ui_core/src/app.rs:688`
- `crates/ui_core/src/app.rs:694`
- `crates/ui_core/src/app.rs:700`
- `crates/ui_core/src/app.rs:706`
- `crates/ui_core/src/app.rs:2551`
- `crates/ui_core/src/app/a11y.rs:141`
- `crates/ui_core/src/app/cache_tests.rs:465`
- `crates/ui_core/src/app/frame.rs:47`
- `crates/ui_core/src/app/frame.rs:76`
- `crates/ui_core/src/app/frame.rs:158`
- `crates/ui_core/src/app/frame.rs:294`
- `crates/ui_core/src/app/frame.rs:392`
- `crates/ui_core/src/app/frame.rs:477`
- `crates/ui_core/src/app/frame.rs:569`
- `crates/ui_core/src/app/input.rs:218`
- `crates/ui_core/src/app/input.rs:231`
- `crates/ui_core/src/app/input.rs:259`
- `crates/ui_core/src/app/input.rs:283`
- `crates/ui_core/src/app/input.rs:285`
- `crates/ui_core/src/app/input.rs:289`
- `crates/ui_core/src/app/input.rs:357`
- `crates/ui_core/src/app/multi_window_tests.rs:550`
- `crates/ui_core/src/app/scroll.rs:823`
- `crates/ui_core/src/app/text_pass.rs:1107`
- `crates/ui_core/src/app/text_pass.rs:1109`
- `crates/ui_core/src/app/text_pass.rs:1136`
- `crates/ui_core/src/app/window_set.rs:221`
- `crates/ui_core/src/app/window_set.rs:228`
- `crates/ui_core/src/app/window_set.rs:482`
- `crates/ui_core/src/lib.rs:21`
- `crates/ui_core/src/paint/instance.rs:413`
- `crates/ui_core/src/paint/instance.rs:417`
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
- `crates/ui_core/src/render/linux/compositor.rs:2101`
- `crates/ui_core/src/render/linux/compositor.rs:2109`
- `crates/ui_core/src/render/linux/compositor.rs:2200`
- `crates/ui_core/src/render/linux/compositor.rs:3200`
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
- `crates/ui_core/src/render/macos/compositor.rs:729`
- `crates/ui_core/src/render/macos/compositor.rs:746`
- `crates/ui_core/src/render/macos/compositor.rs:748`
- `crates/ui_core/src/render/macos/compositor.rs:750`
- `crates/ui_core/src/render/macos/compositor.rs:752`
- `crates/ui_core/src/render/macos/compositor.rs:754`
- `crates/ui_core/src/render/macos/compositor.rs:756`
- `crates/ui_core/src/render/macos/compositor.rs:758`
- `crates/ui_core/src/render/macos/compositor.rs:760`
- `crates/ui_core/src/render/macos/compositor.rs:762`
- `crates/ui_core/src/render/macos/compositor.rs:764`
- `crates/ui_core/src/render/macos/compositor.rs:766`
- `crates/ui_core/src/render/macos/compositor.rs:773`
- `crates/ui_core/src/render/macos/compositor.rs:775`
- `crates/ui_core/src/render/macos/compositor.rs:777`
- `crates/ui_core/src/render/macos/compositor.rs:779`
- `crates/ui_core/src/render/macos/compositor.rs:781`
- `crates/ui_core/src/render/macos/compositor.rs:783`
- `crates/ui_core/src/render/macos/compositor.rs:785`
- `crates/ui_core/src/render/macos/compositor.rs:1257`
- `crates/ui_core/src/render/macos/compositor.rs:1263`
- `crates/ui_core/src/render/macos/compositor.rs:1332`
- `crates/ui_core/src/render/macos/compositor.rs:2107`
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
- `crates/ui_core/src/render/windows/compositor/record.rs:726`
- `crates/ui_core/src/render/windows/compositor/record.rs:735`
- `crates/ui_core/src/render/windows/compositor/record.rs:737`
- `crates/ui_core/src/render/windows/compositor/record.rs:739`
- `crates/ui_core/src/render/windows/compositor/record.rs:741`
- `crates/ui_core/src/render/windows/compositor/record.rs:743`
- `crates/ui_core/src/render/windows/compositor/record.rs:745`
- `crates/ui_core/src/render/windows/compositor/record.rs:747`
- `crates/ui_core/src/render/windows/compositor/record.rs:749`
- `crates/ui_core/src/render/windows/compositor/record.rs:751`
- `crates/ui_core/src/render/windows/compositor/record.rs:753`
- `crates/ui_core/src/render/windows/compositor/record.rs:755`
- `crates/ui_core/src/render/windows/compositor/record.rs:762`
- `crates/ui_core/src/render/windows/compositor/record.rs:764`
- `crates/ui_core/src/render/windows/compositor/record.rs:766`
- `crates/ui_core/src/render/windows/compositor/record.rs:768`
- `crates/ui_core/src/render/windows/compositor/record.rs:770`
- `crates/ui_core/src/render/windows/compositor/record.rs:772`
- `crates/ui_core/src/render/windows/compositor/record.rs:774`
- `crates/ui_core/src/render/windows/compositor/record.rs:828`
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
- `crates/ui_core/src/render/windows/compositor/tests.rs:4436`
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
- `crates/ui_core/src/text/atlas.rs:63`
- `crates/ui_core/src/text/atlas.rs:151`
- `crates/ui_core/src/text/atlas.rs:180`
- `crates/ui_core/src/text/atlas.rs:225`
- `crates/ui_core/src/text/atlas.rs:227`
- `crates/ui_core/src/text/atlas.rs:229`
- `crates/ui_core/src/text/atlas.rs:260`
- `crates/ui_core/src/text/atlas.rs:262`
- `crates/ui_core/src/text/atlas.rs:264`
- `crates/ui_core/src/text/atlas.rs:281`
- `crates/ui_core/src/text/atlas.rs:524`
- `crates/ui_core/src/text/atlas.rs:553`
- `crates/ui_core/src/text/atlas.rs:580`
- `crates/ui_core/src/text/atlas.rs:735`
- `crates/ui_core/src/text/atlas.rs:756`
- `crates/ui_core/src/text/atlas.rs:854`
- `crates/ui_core/src/text/atlas.rs:905`
- `crates/ui_core/src/text/atlas.rs:920`
- `crates/ui_core/src/text/atlas.rs:932`
- `crates/ui_core/src/text/atlas.rs:947`
- `crates/ui_core/src/text/atlas.rs:1067`
- `crates/ui_core/src/text/atlas.rs:1085`
- `crates/ui_core/src/text/atlas.rs:1481`
- `crates/ui_core/src/window.rs:321`
- `crates/ui_core/src/window.rs:349`
- `crates/ui_core/src/window.rs:432`
- `crates/ui_core/src/window.rs:460`
- `crates/ui_core/src/window.rs:675`
- `crates/ui_core/src/window.rs:778`
- `crates/ui_core/src/window.rs:783`
- `crates/ui_core/src/window.rs:788`
- `crates/ui_core/src/window.rs:798`
- `crates/ui_core/src/window.rs:803`
- `crates/ui_core/src/window.rs:807`
- `crates/ui_core/src/window.rs:816`
- `crates/ui_core/src/window.rs:829`
- `crates/ui_core/src/window.rs:1160`
- `crates/ui_core/src/window.rs:1164`
- `crates/ui_core/src/window.rs:1169`
- `crates/ui_core/src/window/a11y.rs:129`
- `crates/ui_core/src/window/paint.rs:23`
- `crates/ui_core/src/window/paint.rs:1232`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:7`
- `crates/ui_core/src/window/record.rs:12`
- `crates/ui_core/src/window/record.rs:20`
- `crates/ui_core/src/window/record.rs:25`
- `crates/ui_core/src/window/record.rs:238`
- `crates/ui_core/src/window/resources.rs:349`
- `crates/ui_core/src/window/surface.rs:376`
- `crates/ui_core/src/window/surface.rs:398`

## 3. `cfg(feature = "automation")`

- 出现处：10（其中 src 10、examples 0）
- 涉及文件：3
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/app.rs` | 7 |
| `crates/ui_core/src/node/tree.rs` | 2 |
| `crates/ui_core/src/app/input.rs` | 1 |

### 出现位置

- `crates/ui_core/src/app.rs:3`
- `crates/ui_core/src/app.rs:1231`
- `crates/ui_core/src/app.rs:2492`
- `crates/ui_core/src/app.rs:2501`
- `crates/ui_core/src/app.rs:2507`
- `crates/ui_core/src/app.rs:2513`
- `crates/ui_core/src/app.rs:2563`
- `crates/ui_core/src/app/input.rs:249`
- `crates/ui_core/src/node/tree.rs:2685`
- `crates/ui_core/src/node/tree.rs:2690`

## 4. `cfg(feature = "hud")`

- 出现处：74（其中 src 68、examples 6）
- 涉及文件：18
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/window.rs` | 12 |
| `crates/ui_core/src/app.rs` | 8 |
| `crates/ui_core/src/window/frame.rs` | 8 |
| `crates/ui_core/src/app/debug.rs` | 6 |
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
- `crates/ui_core/examples/demo/scene.rs:384`
- `crates/ui_core/examples/demo/scene.rs:458`
- `crates/ui_core/examples/demo/scene.rs:731`
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:669`
- `crates/ui_core/src/app.rs:8`
- `crates/ui_core/src/app.rs:37`
- `crates/ui_core/src/app.rs:168`
- `crates/ui_core/src/app.rs:465`
- `crates/ui_core/src/app.rs:2078`
- `crates/ui_core/src/app.rs:2083`
- `crates/ui_core/src/app.rs:2089`
- `crates/ui_core/src/app.rs:2094`
- `crates/ui_core/src/app/animation.rs:2008`
- `crates/ui_core/src/app/debug.rs:2`
- `crates/ui_core/src/app/debug.rs:4`
- `crates/ui_core/src/app/debug.rs:8`
- `crates/ui_core/src/app/debug.rs:45`
- `crates/ui_core/src/app/debug.rs:56`
- `crates/ui_core/src/app/debug.rs:68`
- `crates/ui_core/src/app/frame.rs:4`
- `crates/ui_core/src/app/frame.rs:93`
- `crates/ui_core/src/app/frame.rs:148`
- `crates/ui_core/src/app/frame.rs:394`
- `crates/ui_core/src/app/window_set.rs:485`
- `crates/ui_core/src/lib.rs:27`
- `crates/ui_core/src/node/tree.rs:1509`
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
- `crates/ui_core/src/window.rs:347`
- `crates/ui_core/src/window.rs:351`
- `crates/ui_core/src/window.rs:353`
- `crates/ui_core/src/window.rs:355`
- `crates/ui_core/src/window.rs:357`
- `crates/ui_core/src/window.rs:458`
- `crates/ui_core/src/window.rs:462`
- `crates/ui_core/src/window.rs:464`
- `crates/ui_core/src/window.rs:466`
- `crates/ui_core/src/window.rs:468`
- `crates/ui_core/src/window.rs:1446`
- `crates/ui_core/src/window.rs:1450`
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
- `crates/ui_core/src/window/surface.rs:374`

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
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:821`
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:840`
- `crates/ui_core/src/render/colorspace.rs:54`
- `crates/ui_core/src/render/colorspace.rs:58`
- `crates/ui_core/src/render/colorspace.rs:62`
- `crates/ui_core/src/render/colorspace.rs:96`
- `crates/ui_core/src/render/colorspace.rs:105`
- `crates/ui_core/src/render/colorspace.rs:106`
- `crates/ui_core/src/render/colorspace.rs:118`
- `crates/ui_core/src/render/linux/compositor.rs:3284`
- `crates/ui_core/src/render/linux/compositor.rs:3297`
- `crates/ui_core/src/render/linux/compositor.rs:3298`
- `crates/ui_core/src/render/linux/compositor.rs:3373`
- `crates/ui_core/src/render/linux/compositor.rs:3430`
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

