# ui_core 测试质量清单

> 本文件由 `cargo xtask test-inventory` 生成，请勿手工编辑。
> 复现比对：`cargo xtask test-inventory --check`（不一致时退出码为 1）；本阶段未接入 CI 阻断（PLAN M0 退出标准）。
> 清单反映生成时工作树的内容：`crates/ui_core` 改动后必须重新生成，否则 `--check` 会失败。
> 用途：PLAN M0-02 / Q-01 / D20 的测试质量清点——实现锁定测试、cfg 插桩与协议假设；本阶段只清点分类，不删除测试、不改行为。

## 生成规则

- 扫描范围：`crates/ui_core/src` 与（存在时）`crates/ui_core/examples` 下全部 `.rs` 文件，本次共 325 个（src 313、examples 12）。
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
| 1 | `cfg(feature = "test-support")` | 559 | 548 | 11 | 80 | 9 |
| 2 | `cfg(feature = "perf-probe")` | 479 | 471 | 8 | 46 | 10 |
| 3 | `cfg(feature = "automation")` | 10 | 10 | 0 | 3 | 0 |
| 4 | `cfg(feature = "hud")` | 74 | 68 | 6 | 18 | 0 |
| 5 | `include_str!` | 69 | 69 | 0 | 7 | 1 |
| 6 | `#[ignore]` | 1 | 1 | 0 | 1 | 0 |
| — | cfg 插桩合计（四个 feature） | 1122 | 1097 | 25 | 92 | 19 |
| — | 全部类别合计 | 1192 | 1167 | 25 | 98 | 20 |

## 重点文件

全部类别合计不低于 20 处的前 10 个文件（合计降序、路径升序）。

| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `crates/ui_core/src/app.rs` | 37 | 19 | 7 | 8 | 0 | 0 | 71 |
| `crates/ui_core/src/render/windows/renderer.rs` | 29 | 35 | 0 | 5 | 0 | 0 | 69 |
| `crates/ui_core/src/window.rs` | 33 | 22 | 0 | 12 | 0 | 0 | 67 |
| `crates/ui_core/src/render/macos/renderer.rs` | 29 | 30 | 0 | 6 | 0 | 0 | 65 |
| `crates/ui_core/src/render/linux/renderer.rs` | 24 | 28 | 0 | 5 | 0 | 0 | 57 |
| `crates/ui_core/src/render/shader_contract.rs` | 0 | 0 | 0 | 0 | 52 | 0 | 52 |
| `crates/ui_core/src/render/linux/compositor.rs` | 12 | 34 | 0 | 0 | 5 | 0 | 51 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 | 47 | 0 | 0 | 1 | 0 | 49 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 | 0 | 0 | 0 | 0 | 0 | 44 |
| `crates/ui_core/src/paint/pass.rs` | 36 | 8 | 0 | 0 | 0 | 0 | 44 |

## 1. `cfg(feature = "test-support")`

- 出现处：559（其中 src 548、examples 11）
- 涉及文件：80
- 高密度文件（单文件 ≥ 20 处）：9

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 |
| `crates/ui_core/src/app.rs` | 37 |
| `crates/ui_core/src/paint/pass.rs` | 36 |
| `crates/ui_core/src/popup/tests.rs` | 36 |
| `crates/ui_core/src/window.rs` | 33 |
| `crates/ui_core/src/render/macos/renderer.rs` | 29 |
| `crates/ui_core/src/render/windows/renderer.rs` | 29 |
| `crates/ui_core/src/window/paint.rs` | 26 |
| `crates/ui_core/src/render/linux/renderer.rs` | 24 |
| `crates/ui_core/src/render/windows/compositor.rs` | 16 |
| `crates/ui_core/src/window/frame.rs` | 16 |
| `crates/ui_core/src/app/frame.rs` | 14 |
| `crates/ui_core/src/app/text_pass.rs` | 13 |
| `crates/ui_core/src/node/tree.rs` | 13 |
| `crates/ui_core/src/window/record.rs` | 13 |
| `crates/ui_core/src/a11y/adapter.rs` | 12 |
| `crates/ui_core/src/render/linux/compositor.rs` | 12 |
| `crates/ui_core/src/render/macos/compositor.rs` | 11 |
| `crates/ui_core/src/app/virtual_list.rs` | 9 |
| `crates/ui_core/src/window/resources.rs` | 7 |
| `crates/ui_core/examples/demo/scene.rs` | 6 |
| `crates/ui_core/src/app/interaction_tests.rs` | 6 |
| `crates/ui_core/src/app/invalidate_tests.rs` | 6 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 6 |
| `crates/ui_core/src/paint/instance.rs` | 6 |
| `crates/ui_core/src/text/context.rs` | 5 |
| `crates/ui_core/src/app/animation.rs` | 4 |
| `crates/ui_core/src/node/tree/dirty.rs` | 4 |
| `crates/ui_core/src/node/tree/traverse.rs` | 4 |
| `crates/ui_core/src/render/damage.rs` | 4 |
| `crates/ui_core/src/render/macos/queue.rs` | 4 |
| `crates/ui_core/src/app/a11y.rs` | 3 |
| `crates/ui_core/src/app/signal_api.rs` | 3 |
| `crates/ui_core/src/node/signal.rs` | 3 |
| `crates/ui_core/src/node/tree/arena.rs` | 3 |
| `crates/ui_core/src/node/tree/content.rs` | 3 |
| `crates/ui_core/src/platform/macos/event_loop.rs` | 3 |
| `crates/ui_core/src/render/windows/device.rs` | 3 |
| `crates/ui_core/src/window/a11y.rs` | 3 |
| `crates/ui_core/src/a11y.rs` | 2 |
| `crates/ui_core/src/app/canvas_text.rs` | 2 |
| `crates/ui_core/src/app/style_pass.rs` | 2 |
| `crates/ui_core/src/app/window_set.rs` | 2 |
| `crates/ui_core/src/paint/style.rs` | 2 |
| `crates/ui_core/src/render/compositor_thread.rs` | 2 |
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
| `crates/ui_core/src/app/tests.rs` | 1 |
| `crates/ui_core/src/app/timer.rs` | 1 |
| `crates/ui_core/src/focus.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/node/dependency.rs` | 1 |
| `crates/ui_core/src/paint/geometry.rs` | 1 |
| `crates/ui_core/src/paint/scene.rs` | 1 |
| `crates/ui_core/src/popup/settle.rs` | 1 |
| `crates/ui_core/src/render/chain.rs` | 1 |
| `crates/ui_core/src/render/compose.rs` | 1 |
| `crates/ui_core/src/render/frame.rs` | 1 |
| `crates/ui_core/src/render/layer.rs` | 1 |
| `crates/ui_core/src/render/layer/plan.rs` | 1 |
| `crates/ui_core/src/render/linux.rs` | 1 |
| `crates/ui_core/src/render/linux/memory.rs` | 1 |
| `crates/ui_core/src/render/macos.rs` | 1 |
| `crates/ui_core/src/render/windows.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/timings.rs` | 1 |
| `crates/ui_core/src/render/windows/queue.rs` | 1 |
| `crates/ui_core/src/window/frame_budget.rs` | 1 |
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
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:582`
- `crates/ui_core/examples/demo/scene/swatch.rs:135`
- `crates/ui_core/src/a11y.rs:671`
- `crates/ui_core/src/a11y.rs:678`
- `crates/ui_core/src/a11y/adapter.rs:49`
- `crates/ui_core/src/a11y/adapter.rs:65`
- `crates/ui_core/src/a11y/adapter.rs:80`
- `crates/ui_core/src/a11y/adapter.rs:95`
- `crates/ui_core/src/a11y/adapter.rs:110`
- `crates/ui_core/src/a11y/adapter.rs:187`
- `crates/ui_core/src/a11y/adapter.rs:193`
- `crates/ui_core/src/a11y/adapter.rs:217`
- `crates/ui_core/src/a11y/adapter.rs:1234`
- `crates/ui_core/src/a11y/adapter.rs:1269`
- `crates/ui_core/src/a11y/adapter.rs:1330`
- `crates/ui_core/src/a11y/adapter.rs:1820`
- `crates/ui_core/src/app.rs:138`
- `crates/ui_core/src/app.rs:180`
- `crates/ui_core/src/app.rs:453`
- `crates/ui_core/src/app.rs:494`
- `crates/ui_core/src/app.rs:535`
- `crates/ui_core/src/app.rs:541`
- `crates/ui_core/src/app.rs:546`
- `crates/ui_core/src/app.rs:579`
- `crates/ui_core/src/app.rs:755`
- `crates/ui_core/src/app.rs:760`
- `crates/ui_core/src/app.rs:765`
- `crates/ui_core/src/app.rs:770`
- `crates/ui_core/src/app.rs:775`
- `crates/ui_core/src/app.rs:903`
- `crates/ui_core/src/app.rs:913`
- `crates/ui_core/src/app.rs:1038`
- `crates/ui_core/src/app.rs:1158`
- `crates/ui_core/src/app.rs:1164`
- `crates/ui_core/src/app.rs:1272`
- `crates/ui_core/src/app.rs:1478`
- `crates/ui_core/src/app.rs:1718`
- `crates/ui_core/src/app.rs:1893`
- `crates/ui_core/src/app.rs:1899`
- `crates/ui_core/src/app.rs:1904`
- `crates/ui_core/src/app.rs:1950`
- `crates/ui_core/src/app.rs:1955`
- `crates/ui_core/src/app.rs:1968`
- `crates/ui_core/src/app.rs:2260`
- `crates/ui_core/src/app.rs:2265`
- `crates/ui_core/src/app.rs:2502`
- `crates/ui_core/src/app.rs:2619`
- `crates/ui_core/src/app.rs:2622`
- `crates/ui_core/src/app.rs:2636`
- `crates/ui_core/src/app.rs:2644`
- `crates/ui_core/src/app.rs:2647`
- `crates/ui_core/src/app.rs:2650`
- `crates/ui_core/src/app.rs:2652`
- `crates/ui_core/src/app/a11y.rs:232`
- `crates/ui_core/src/app/a11y.rs:239`
- `crates/ui_core/src/app/a11y.rs:250`
- `crates/ui_core/src/app/animation.rs:1`
- `crates/ui_core/src/app/animation.rs:1263`
- `crates/ui_core/src/app/animation.rs:1268`
- `crates/ui_core/src/app/animation.rs:2141`
- `crates/ui_core/src/app/canvas_text.rs:260`
- `crates/ui_core/src/app/canvas_text.rs:269`
- `crates/ui_core/src/app/frame.rs:6`
- `crates/ui_core/src/app/frame.rs:8`
- `crates/ui_core/src/app/frame.rs:222`
- `crates/ui_core/src/app/frame.rs:416`
- `crates/ui_core/src/app/frame.rs:458`
- `crates/ui_core/src/app/frame.rs:625`
- `crates/ui_core/src/app/frame.rs:629`
- `crates/ui_core/src/app/frame.rs:634`
- `crates/ui_core/src/app/frame.rs:638`
- `crates/ui_core/src/app/frame.rs:643`
- `crates/ui_core/src/app/frame.rs:647`
- `crates/ui_core/src/app/frame.rs:656`
- `crates/ui_core/src/app/frame.rs:660`
- `crates/ui_core/src/app/frame.rs:664`
- `crates/ui_core/src/app/geometry.rs:128`
- `crates/ui_core/src/app/inherit.rs:37`
- `crates/ui_core/src/app/input.rs:106`
- `crates/ui_core/src/app/interaction_tests.rs:791`
- `crates/ui_core/src/app/interaction_tests.rs:1066`
- `crates/ui_core/src/app/interaction_tests.rs:1148`
- `crates/ui_core/src/app/interaction_tests.rs:1261`
- `crates/ui_core/src/app/interaction_tests.rs:1356`
- `crates/ui_core/src/app/interaction_tests.rs:1451`
- `crates/ui_core/src/app/invalidate_tests.rs:174`
- `crates/ui_core/src/app/invalidate_tests.rs:212`
- `crates/ui_core/src/app/invalidate_tests.rs:372`
- `crates/ui_core/src/app/invalidate_tests.rs:390`
- `crates/ui_core/src/app/invalidate_tests.rs:557`
- `crates/ui_core/src/app/invalidate_tests.rs:660`
- `crates/ui_core/src/app/multi_window_tests.rs:2`
- `crates/ui_core/src/app/multi_window_tests.rs:248`
- `crates/ui_core/src/app/multi_window_tests.rs:321`
- `crates/ui_core/src/app/multi_window_tests.rs:426`
- `crates/ui_core/src/app/multi_window_tests.rs:504`
- `crates/ui_core/src/app/multi_window_tests.rs:607`
- `crates/ui_core/src/app/resources_tests.rs:524`
- `crates/ui_core/src/app/signal_api.rs:4`
- `crates/ui_core/src/app/signal_api.rs:11`
- `crates/ui_core/src/app/signal_api.rs:77`
- `crates/ui_core/src/app/style_pass.rs:30`
- `crates/ui_core/src/app/style_pass.rs:35`
- `crates/ui_core/src/app/tests.rs:846`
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
- `crates/ui_core/src/app/text_pass.rs:493`
- `crates/ui_core/src/app/text_pass.rs:501`
- `crates/ui_core/src/app/text_pass.rs:513`
- `crates/ui_core/src/app/text_pass.rs:524`
- `crates/ui_core/src/app/text_pass.rs:539`
- `crates/ui_core/src/app/text_pass.rs:1521`
- `crates/ui_core/src/app/text_pass.rs:1819`
- `crates/ui_core/src/app/text_pass.rs:2078`
- `crates/ui_core/src/app/text_pass.rs:2140`
- `crates/ui_core/src/app/text_pass.rs:2179`
- `crates/ui_core/src/app/text_pass.rs:2206`
- `crates/ui_core/src/app/text_pass.rs:2422`
- `crates/ui_core/src/app/text_pass.rs:2495`
- `crates/ui_core/src/app/timer.rs:111`
- `crates/ui_core/src/app/virtual_list.rs:792`
- `crates/ui_core/src/app/virtual_list.rs:1114`
- `crates/ui_core/src/app/virtual_list.rs:1127`
- `crates/ui_core/src/app/virtual_list.rs:1229`
- `crates/ui_core/src/app/virtual_list.rs:1239`
- `crates/ui_core/src/app/virtual_list.rs:1248`
- `crates/ui_core/src/app/virtual_list.rs:1256`
- `crates/ui_core/src/app/virtual_list.rs:1372`
- `crates/ui_core/src/app/virtual_list.rs:1413`
- `crates/ui_core/src/app/window_set.rs:217`
- `crates/ui_core/src/app/window_set.rs:224`
- `crates/ui_core/src/focus.rs:6`
- `crates/ui_core/src/lib.rs:24`
- `crates/ui_core/src/node/dependency.rs:40`
- `crates/ui_core/src/node/signal.rs:769`
- `crates/ui_core/src/node/signal.rs:774`
- `crates/ui_core/src/node/signal.rs:779`
- `crates/ui_core/src/node/tree.rs:14`
- `crates/ui_core/src/node/tree.rs:802`
- `crates/ui_core/src/node/tree.rs:872`
- `crates/ui_core/src/node/tree.rs:898`
- `crates/ui_core/src/node/tree.rs:1175`
- `crates/ui_core/src/node/tree.rs:1180`
- `crates/ui_core/src/node/tree.rs:1840`
- `crates/ui_core/src/node/tree.rs:1962`
- `crates/ui_core/src/node/tree.rs:1966`
- `crates/ui_core/src/node/tree.rs:1971`
- `crates/ui_core/src/node/tree.rs:2413`
- `crates/ui_core/src/node/tree.rs:2503`
- `crates/ui_core/src/node/tree.rs:2508`
- `crates/ui_core/src/node/tree/arena.rs:72`
- `crates/ui_core/src/node/tree/arena.rs:142`
- `crates/ui_core/src/node/tree/arena.rs:721`
- `crates/ui_core/src/node/tree/content.rs:1686`
- `crates/ui_core/src/node/tree/content.rs:1689`
- `crates/ui_core/src/node/tree/content.rs:1924`
- `crates/ui_core/src/node/tree/dirty.rs:356`
- `crates/ui_core/src/node/tree/dirty.rs:371`
- `crates/ui_core/src/node/tree/dirty.rs:386`
- `crates/ui_core/src/node/tree/dirty.rs:401`
- `crates/ui_core/src/node/tree/traverse.rs:9`
- `crates/ui_core/src/node/tree/traverse.rs:20`
- `crates/ui_core/src/node/tree/traverse.rs:39`
- `crates/ui_core/src/node/tree/traverse.rs:50`
- `crates/ui_core/src/paint/geometry.rs:28`
- `crates/ui_core/src/paint/instance.rs:223`
- `crates/ui_core/src/paint/instance.rs:228`
- `crates/ui_core/src/paint/instance.rs:802`
- `crates/ui_core/src/paint/instance.rs:876`
- `crates/ui_core/src/paint/instance.rs:902`
- `crates/ui_core/src/paint/instance.rs:918`
- `crates/ui_core/src/paint/pass.rs:5`
- `crates/ui_core/src/paint/pass.rs:59`
- `crates/ui_core/src/paint/pass.rs:82`
- `crates/ui_core/src/paint/pass.rs:84`
- `crates/ui_core/src/paint/pass.rs:86`
- `crates/ui_core/src/paint/pass.rs:88`
- `crates/ui_core/src/paint/pass.rs:90`
- `crates/ui_core/src/paint/pass.rs:92`
- `crates/ui_core/src/paint/pass.rs:94`
- `crates/ui_core/src/paint/pass.rs:96`
- `crates/ui_core/src/paint/pass.rs:98`
- `crates/ui_core/src/paint/pass.rs:124`
- `crates/ui_core/src/paint/pass.rs:149`
- `crates/ui_core/src/paint/pass.rs:329`
- `crates/ui_core/src/paint/pass.rs:331`
- `crates/ui_core/src/paint/pass.rs:333`
- `crates/ui_core/src/paint/pass.rs:335`
- `crates/ui_core/src/paint/pass.rs:337`
- `crates/ui_core/src/paint/pass.rs:339`
- `crates/ui_core/src/paint/pass.rs:341`
- `crates/ui_core/src/paint/pass.rs:343`
- `crates/ui_core/src/paint/pass.rs:345`
- `crates/ui_core/src/paint/pass.rs:368`
- `crates/ui_core/src/paint/pass.rs:994`
- `crates/ui_core/src/paint/pass.rs:996`
- `crates/ui_core/src/paint/pass.rs:1432`
- `crates/ui_core/src/paint/pass.rs:2618`
- `crates/ui_core/src/paint/pass.rs:2683`
- `crates/ui_core/src/paint/pass.rs:3036`
- `crates/ui_core/src/paint/pass.rs:3162`
- `crates/ui_core/src/paint/pass.rs:3276`
- `crates/ui_core/src/paint/pass.rs:3417`
- `crates/ui_core/src/paint/pass.rs:4572`
- `crates/ui_core/src/paint/pass.rs:4608`
- `crates/ui_core/src/paint/pass.rs:7970`
- `crates/ui_core/src/paint/pass.rs:9397`
- `crates/ui_core/src/paint/scene.rs:612`
- `crates/ui_core/src/paint/style.rs:28`
- `crates/ui_core/src/paint/style.rs:34`
- `crates/ui_core/src/platform/macos/event_loop.rs:692`
- `crates/ui_core/src/platform/macos/event_loop.rs:696`
- `crates/ui_core/src/platform/macos/event_loop.rs:734`
- `crates/ui_core/src/popup/settle.rs:413`
- `crates/ui_core/src/popup/tests.rs:18`
- `crates/ui_core/src/popup/tests.rs:401`
- `crates/ui_core/src/popup/tests.rs:432`
- `crates/ui_core/src/popup/tests.rs:442`
- `crates/ui_core/src/popup/tests.rs:458`
- `crates/ui_core/src/popup/tests.rs:464`
- `crates/ui_core/src/popup/tests.rs:470`
- `crates/ui_core/src/popup/tests.rs:490`
- `crates/ui_core/src/popup/tests.rs:528`
- `crates/ui_core/src/popup/tests.rs:546`
- `crates/ui_core/src/popup/tests.rs:575`
- `crates/ui_core/src/popup/tests.rs:620`
- `crates/ui_core/src/popup/tests.rs:658`
- `crates/ui_core/src/popup/tests.rs:738`
- `crates/ui_core/src/popup/tests.rs:795`
- `crates/ui_core/src/popup/tests.rs:895`
- `crates/ui_core/src/popup/tests.rs:932`
- `crates/ui_core/src/popup/tests.rs:971`
- `crates/ui_core/src/popup/tests.rs:1052`
- `crates/ui_core/src/popup/tests.rs:1074`
- `crates/ui_core/src/popup/tests.rs:1099`
- `crates/ui_core/src/popup/tests.rs:1114`
- `crates/ui_core/src/popup/tests.rs:1127`
- `crates/ui_core/src/popup/tests.rs:1151`
- `crates/ui_core/src/popup/tests.rs:1173`
- `crates/ui_core/src/popup/tests.rs:1210`
- `crates/ui_core/src/popup/tests.rs:1268`
- `crates/ui_core/src/popup/tests.rs:1333`
- `crates/ui_core/src/popup/tests.rs:1367`
- `crates/ui_core/src/popup/tests.rs:1394`
- `crates/ui_core/src/popup/tests.rs:1431`
- `crates/ui_core/src/popup/tests.rs:1462`
- `crates/ui_core/src/popup/tests.rs:1474`
- `crates/ui_core/src/popup/tests.rs:1484`
- `crates/ui_core/src/popup/tests.rs:1520`
- `crates/ui_core/src/popup/tests.rs:1594`
- `crates/ui_core/src/render/chain.rs:1246`
- `crates/ui_core/src/render/compose.rs:549`
- `crates/ui_core/src/render/compositor_thread.rs:39`
- `crates/ui_core/src/render/compositor_thread.rs:483`
- `crates/ui_core/src/render/damage.rs:257`
- `crates/ui_core/src/render/damage.rs:334`
- `crates/ui_core/src/render/damage.rs:347`
- `crates/ui_core/src/render/damage.rs:403`
- `crates/ui_core/src/render/frame.rs:344`
- `crates/ui_core/src/render/layer.rs:329`
- `crates/ui_core/src/render/layer/plan.rs:232`
- `crates/ui_core/src/render/linux.rs:11`
- `crates/ui_core/src/render/linux/compositor.rs:11`
- `crates/ui_core/src/render/linux/compositor.rs:67`
- `crates/ui_core/src/render/linux/compositor.rs:288`
- `crates/ui_core/src/render/linux/compositor.rs:290`
- `crates/ui_core/src/render/linux/compositor.rs:411`
- `crates/ui_core/src/render/linux/compositor.rs:413`
- `crates/ui_core/src/render/linux/compositor.rs:428`
- `crates/ui_core/src/render/linux/compositor.rs:433`
- `crates/ui_core/src/render/linux/compositor.rs:638`
- `crates/ui_core/src/render/linux/compositor.rs:743`
- `crates/ui_core/src/render/linux/compositor.rs:800`
- `crates/ui_core/src/render/linux/compositor.rs:1184`
- `crates/ui_core/src/render/linux/layer.rs:94`
- `crates/ui_core/src/render/linux/layer.rs:290`
- `crates/ui_core/src/render/linux/memory.rs:19`
- `crates/ui_core/src/render/linux/renderer.rs:16`
- `crates/ui_core/src/render/linux/renderer.rs:18`
- `crates/ui_core/src/render/linux/renderer.rs:20`
- `crates/ui_core/src/render/linux/renderer.rs:22`
- `crates/ui_core/src/render/linux/renderer.rs:104`
- `crates/ui_core/src/render/linux/renderer.rs:112`
- `crates/ui_core/src/render/linux/renderer.rs:135`
- `crates/ui_core/src/render/linux/renderer.rs:247`
- `crates/ui_core/src/render/linux/renderer.rs:335`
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
- `crates/ui_core/src/render/linux/renderer.rs:832`
- `crates/ui_core/src/render/linux/renderer.rs:834`
- `crates/ui_core/src/render/macos.rs:11`
- `crates/ui_core/src/render/macos/compositor.rs:13`
- `crates/ui_core/src/render/macos/compositor.rs:15`
- `crates/ui_core/src/render/macos/compositor.rs:66`
- `crates/ui_core/src/render/macos/compositor.rs:114`
- `crates/ui_core/src/render/macos/compositor.rs:189`
- `crates/ui_core/src/render/macos/compositor.rs:218`
- `crates/ui_core/src/render/macos/compositor.rs:223`
- `crates/ui_core/src/render/macos/compositor.rs:262`
- `crates/ui_core/src/render/macos/compositor.rs:316`
- `crates/ui_core/src/render/macos/compositor.rs:421`
- `crates/ui_core/src/render/macos/compositor.rs:433`
- `crates/ui_core/src/render/macos/layer.rs:84`
- `crates/ui_core/src/render/macos/layer.rs:157`
- `crates/ui_core/src/render/macos/queue.rs:13`
- `crates/ui_core/src/render/macos/queue.rs:174`
- `crates/ui_core/src/render/macos/queue.rs:193`
- `crates/ui_core/src/render/macos/queue.rs:248`
- `crates/ui_core/src/render/macos/renderer.rs:27`
- `crates/ui_core/src/render/macos/renderer.rs:29`
- `crates/ui_core/src/render/macos/renderer.rs:31`
- `crates/ui_core/src/render/macos/renderer.rs:203`
- `crates/ui_core/src/render/macos/renderer.rs:211`
- `crates/ui_core/src/render/macos/renderer.rs:235`
- `crates/ui_core/src/render/macos/renderer.rs:365`
- `crates/ui_core/src/render/macos/renderer.rs:525`
- `crates/ui_core/src/render/macos/renderer.rs:583`
- `crates/ui_core/src/render/macos/renderer.rs:588`
- `crates/ui_core/src/render/macos/renderer.rs:593`
- `crates/ui_core/src/render/macos/renderer.rs:598`
- `crates/ui_core/src/render/macos/renderer.rs:712`
- `crates/ui_core/src/render/macos/renderer.rs:807`
- `crates/ui_core/src/render/macos/renderer.rs:809`
- `crates/ui_core/src/render/macos/renderer.rs:829`
- `crates/ui_core/src/render/macos/renderer.rs:831`
- `crates/ui_core/src/render/macos/renderer.rs:1013`
- `crates/ui_core/src/render/macos/renderer.rs:1018`
- `crates/ui_core/src/render/macos/renderer.rs:1023`
- `crates/ui_core/src/render/macos/renderer.rs:1028`
- `crates/ui_core/src/render/macos/renderer.rs:1311`
- `crates/ui_core/src/render/macos/renderer.rs:1316`
- `crates/ui_core/src/render/macos/renderer.rs:1332`
- `crates/ui_core/src/render/macos/renderer.rs:1354`
- `crates/ui_core/src/render/macos/renderer.rs:1356`
- `crates/ui_core/src/render/macos/renderer.rs:1374`
- `crates/ui_core/src/render/macos/renderer.rs:1376`
- `crates/ui_core/src/render/macos/renderer.rs:1404`
- `crates/ui_core/src/render/windows.rs:12`
- `crates/ui_core/src/render/windows/compositor.rs:13`
- `crates/ui_core/src/render/windows/compositor.rs:15`
- `crates/ui_core/src/render/windows/compositor.rs:19`
- `crates/ui_core/src/render/windows/compositor.rs:88`
- `crates/ui_core/src/render/windows/compositor.rs:111`
- `crates/ui_core/src/render/windows/compositor.rs:122`
- `crates/ui_core/src/render/windows/compositor.rs:247`
- `crates/ui_core/src/render/windows/compositor.rs:270`
- `crates/ui_core/src/render/windows/compositor.rs:283`
- `crates/ui_core/src/render/windows/compositor.rs:288`
- `crates/ui_core/src/render/windows/compositor.rs:417`
- `crates/ui_core/src/render/windows/compositor.rs:439`
- `crates/ui_core/src/render/windows/compositor.rs:462`
- `crates/ui_core/src/render/windows/compositor.rs:521`
- `crates/ui_core/src/render/windows/compositor.rs:606`
- `crates/ui_core/src/render/windows/compositor.rs:621`
- `crates/ui_core/src/render/windows/compositor/tests.rs:6453`
- `crates/ui_core/src/render/windows/compositor/timings.rs:40`
- `crates/ui_core/src/render/windows/device.rs:191`
- `crates/ui_core/src/render/windows/device.rs:409`
- `crates/ui_core/src/render/windows/device.rs:899`
- `crates/ui_core/src/render/windows/layer.rs:104`
- `crates/ui_core/src/render/windows/layer.rs:320`
- `crates/ui_core/src/render/windows/queue.rs:229`
- `crates/ui_core/src/render/windows/renderer.rs:27`
- `crates/ui_core/src/render/windows/renderer.rs:29`
- `crates/ui_core/src/render/windows/renderer.rs:31`
- `crates/ui_core/src/render/windows/renderer.rs:37`
- `crates/ui_core/src/render/windows/renderer.rs:87`
- `crates/ui_core/src/render/windows/renderer.rs:119`
- `crates/ui_core/src/render/windows/renderer.rs:127`
- `crates/ui_core/src/render/windows/renderer.rs:189`
- `crates/ui_core/src/render/windows/renderer.rs:335`
- `crates/ui_core/src/render/windows/renderer.rs:432`
- `crates/ui_core/src/render/windows/renderer.rs:468`
- `crates/ui_core/src/render/windows/renderer.rs:470`
- `crates/ui_core/src/render/windows/renderer.rs:508`
- `crates/ui_core/src/render/windows/renderer.rs:517`
- `crates/ui_core/src/render/windows/renderer.rs:522`
- `crates/ui_core/src/render/windows/renderer.rs:535`
- `crates/ui_core/src/render/windows/renderer.rs:601`
- `crates/ui_core/src/render/windows/renderer.rs:675`
- `crates/ui_core/src/render/windows/renderer.rs:677`
- `crates/ui_core/src/render/windows/renderer.rs:965`
- `crates/ui_core/src/render/windows/renderer.rs:970`
- `crates/ui_core/src/render/windows/renderer.rs:975`
- `crates/ui_core/src/render/windows/renderer.rs:982`
- `crates/ui_core/src/render/windows/renderer.rs:1286`
- `crates/ui_core/src/render/windows/renderer.rs:1288`
- `crates/ui_core/src/render/windows/renderer.rs:1431`
- `crates/ui_core/src/render/windows/renderer.rs:1433`
- `crates/ui_core/src/render/windows/renderer.rs:2029`
- `crates/ui_core/src/render/windows/renderer.rs:2031`
- `crates/ui_core/src/text/context.rs:38`
- `crates/ui_core/src/text/context.rs:59`
- `crates/ui_core/src/text/context.rs:202`
- `crates/ui_core/src/text/context.rs:219`
- `crates/ui_core/src/text/context.rs:224`
- `crates/ui_core/src/window.rs:24`
- `crates/ui_core/src/window.rs:32`
- `crates/ui_core/src/window.rs:36`
- `crates/ui_core/src/window.rs:195`
- `crates/ui_core/src/window.rs:326`
- `crates/ui_core/src/window.rs:328`
- `crates/ui_core/src/window.rs:434`
- `crates/ui_core/src/window.rs:436`
- `crates/ui_core/src/window.rs:679`
- `crates/ui_core/src/window.rs:683`
- `crates/ui_core/src/window.rs:688`
- `crates/ui_core/src/window.rs:738`
- `crates/ui_core/src/window.rs:857`
- `crates/ui_core/src/window.rs:906`
- `crates/ui_core/src/window.rs:915`
- `crates/ui_core/src/window.rs:920`
- `crates/ui_core/src/window.rs:929`
- `crates/ui_core/src/window.rs:1226`
- `crates/ui_core/src/window.rs:1236`
- `crates/ui_core/src/window.rs:1241`
- `crates/ui_core/src/window.rs:1276`
- `crates/ui_core/src/window.rs:1293`
- `crates/ui_core/src/window.rs:1298`
- `crates/ui_core/src/window.rs:1472`
- `crates/ui_core/src/window.rs:1476`
- `crates/ui_core/src/window.rs:1480`
- `crates/ui_core/src/window.rs:1484`
- `crates/ui_core/src/window.rs:1488`
- `crates/ui_core/src/window.rs:1492`
- `crates/ui_core/src/window.rs:1496`
- `crates/ui_core/src/window.rs:1503`
- `crates/ui_core/src/window.rs:1507`
- `crates/ui_core/src/window.rs:1520`
- `crates/ui_core/src/window/a11y.rs:136`
- `crates/ui_core/src/window/a11y.rs:141`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/frame.rs:4`
- `crates/ui_core/src/window/frame.rs:105`
- `crates/ui_core/src/window/frame.rs:219`
- `crates/ui_core/src/window/frame.rs:232`
- `crates/ui_core/src/window/frame.rs:238`
- `crates/ui_core/src/window/frame.rs:254`
- `crates/ui_core/src/window/frame.rs:329`
- `crates/ui_core/src/window/frame.rs:341`
- `crates/ui_core/src/window/frame.rs:345`
- `crates/ui_core/src/window/frame.rs:352`
- `crates/ui_core/src/window/frame.rs:360`
- `crates/ui_core/src/window/frame.rs:371`
- `crates/ui_core/src/window/frame.rs:425`
- `crates/ui_core/src/window/frame.rs:441`
- `crates/ui_core/src/window/frame.rs:515`
- `crates/ui_core/src/window/frame.rs:552`
- `crates/ui_core/src/window/frame_budget.rs:87`
- `crates/ui_core/src/window/paint.rs:4`
- `crates/ui_core/src/window/paint.rs:6`
- `crates/ui_core/src/window/paint.rs:66`
- `crates/ui_core/src/window/paint.rs:68`
- `crates/ui_core/src/window/paint.rs:70`
- `crates/ui_core/src/window/paint.rs:72`
- `crates/ui_core/src/window/paint.rs:74`
- `crates/ui_core/src/window/paint.rs:76`
- `crates/ui_core/src/window/paint.rs:78`
- `crates/ui_core/src/window/paint.rs:80`
- `crates/ui_core/src/window/paint.rs:82`
- `crates/ui_core/src/window/paint.rs:117`
- `crates/ui_core/src/window/paint.rs:119`
- `crates/ui_core/src/window/paint.rs:121`
- `crates/ui_core/src/window/paint.rs:123`
- `crates/ui_core/src/window/paint.rs:125`
- `crates/ui_core/src/window/paint.rs:127`
- `crates/ui_core/src/window/paint.rs:129`
- `crates/ui_core/src/window/paint.rs:131`
- `crates/ui_core/src/window/paint.rs:133`
- `crates/ui_core/src/window/paint.rs:163`
- `crates/ui_core/src/window/paint.rs:240`
- `crates/ui_core/src/window/paint.rs:282`
- `crates/ui_core/src/window/paint.rs:294`
- `crates/ui_core/src/window/paint.rs:511`
- `crates/ui_core/src/window/paint.rs:788`
- `crates/ui_core/src/window/record.rs:1`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:9`
- `crates/ui_core/src/window/record.rs:33`
- `crates/ui_core/src/window/record.rs:38`
- `crates/ui_core/src/window/record.rs:48`
- `crates/ui_core/src/window/record.rs:58`
- `crates/ui_core/src/window/record.rs:70`
- `crates/ui_core/src/window/record.rs:77`
- `crates/ui_core/src/window/record.rs:82`
- `crates/ui_core/src/window/record.rs:87`
- `crates/ui_core/src/window/record.rs:97`
- `crates/ui_core/src/window/record.rs:173`
- `crates/ui_core/src/window/resources.rs:175`
- `crates/ui_core/src/window/resources.rs:192`
- `crates/ui_core/src/window/resources.rs:199`
- `crates/ui_core/src/window/resources.rs:280`
- `crates/ui_core/src/window/resources.rs:348`
- `crates/ui_core/src/window/resources.rs:356`
- `crates/ui_core/src/window/resources.rs:365`
- `crates/ui_core/src/window/surface.rs:365`
- `crates/ui_core/src/window/tests.rs:149`

## 2. `cfg(feature = "perf-probe")`

- 出现处：479（其中 src 471、examples 8）
- 涉及文件：46
- 高密度文件（单文件 ≥ 20 处）：10

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 47 |
| `crates/ui_core/src/render/windows/renderer.rs` | 35 |
| `crates/ui_core/src/render/linux/compositor.rs` | 34 |
| `crates/ui_core/src/render/stats.rs` | 34 |
| `crates/ui_core/src/render/macos/compositor.rs` | 33 |
| `crates/ui_core/src/render/macos/renderer.rs` | 30 |
| `crates/ui_core/src/render/linux/renderer.rs` | 28 |
| `crates/ui_core/src/render/windows/compositor/record.rs` | 26 |
| `crates/ui_core/src/text/atlas.rs` | 24 |
| `crates/ui_core/src/window.rs` | 22 |
| `crates/ui_core/src/app.rs` | 19 |
| `crates/ui_core/src/render/windows/compositor.rs` | 18 |
| `crates/ui_core/src/perf_macros.rs` | 12 |
| `crates/ui_core/src/app/frame.rs` | 8 |
| `crates/ui_core/src/paint/pass.rs` | 8 |
| `crates/ui_core/src/render/timer.rs` | 8 |
| `crates/ui_core/src/render/windows/motion.rs` | 8 |
| `crates/ui_core/src/app/input.rs` | 7 |
| `crates/ui_core/src/window/record.rs` | 7 |
| `crates/ui_core/src/window/resources.rs` | 7 |
| `crates/ui_core/examples/demo/scene.rs` | 5 |
| `crates/ui_core/src/paint/instance.rs` | 5 |
| `crates/ui_core/src/render/windows/device.rs` | 5 |
| `crates/ui_core/src/render/windows/compositor/plan.rs` | 4 |
| `crates/ui_core/src/window/frame.rs` | 4 |
| `crates/ui_core/src/window/paint.rs` | 4 |
| `crates/ui_core/examples/demo/main.rs` | 3 |
| `crates/ui_core/src/a11y/adapter.rs` | 3 |
| `crates/ui_core/src/app/text_pass.rs` | 3 |
| `crates/ui_core/src/app/window_set.rs` | 3 |
| `crates/ui_core/src/render/macos/queue.rs` | 3 |
| `crates/ui_core/src/render/batch.rs` | 2 |
| `crates/ui_core/src/render/frame.rs` | 2 |
| `crates/ui_core/src/render/linux/layer.rs` | 2 |
| `crates/ui_core/src/render/macos/layer.rs` | 2 |
| `crates/ui_core/src/render/windows/compositor/upload.rs` | 2 |
| `crates/ui_core/src/render/windows/layer.rs` | 2 |
| `crates/ui_core/src/window/surface.rs` | 2 |
| `crates/ui_core/src/app/a11y.rs` | 1 |
| `crates/ui_core/src/app/cache_tests.rs` | 1 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/render/compositor_thread.rs` | 1 |
| `crates/ui_core/src/render/layer/plan.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/timings.rs` | 1 |
| `crates/ui_core/src/window/a11y.rs` | 1 |

### 出现位置

- `crates/ui_core/examples/demo/main.rs:7`
- `crates/ui_core/examples/demo/main.rs:9`
- `crates/ui_core/examples/demo/main.rs:15`
- `crates/ui_core/examples/demo/scene.rs:9`
- `crates/ui_core/examples/demo/scene.rs:21`
- `crates/ui_core/examples/demo/scene.rs:229`
- `crates/ui_core/examples/demo/scene.rs:345`
- `crates/ui_core/examples/demo/scene.rs:375`
- `crates/ui_core/src/a11y/adapter.rs:80`
- `crates/ui_core/src/a11y/adapter.rs:110`
- `crates/ui_core/src/a11y/adapter.rs:217`
- `crates/ui_core/src/app.rs:123`
- `crates/ui_core/src/app.rs:138`
- `crates/ui_core/src/app.rs:397`
- `crates/ui_core/src/app.rs:438`
- `crates/ui_core/src/app.rs:453`
- `crates/ui_core/src/app.rs:535`
- `crates/ui_core/src/app.rs:551`
- `crates/ui_core/src/app.rs:560`
- `crates/ui_core/src/app.rs:579`
- `crates/ui_core/src/app.rs:591`
- `crates/ui_core/src/app.rs:663`
- `crates/ui_core/src/app.rs:668`
- `crates/ui_core/src/app.rs:677`
- `crates/ui_core/src/app.rs:717`
- `crates/ui_core/src/app.rs:723`
- `crates/ui_core/src/app.rs:729`
- `crates/ui_core/src/app.rs:735`
- `crates/ui_core/src/app.rs:2017`
- `crates/ui_core/src/app.rs:2641`
- `crates/ui_core/src/app/a11y.rs:232`
- `crates/ui_core/src/app/cache_tests.rs:465`
- `crates/ui_core/src/app/frame.rs:44`
- `crates/ui_core/src/app/frame.rs:77`
- `crates/ui_core/src/app/frame.rs:178`
- `crates/ui_core/src/app/frame.rs:218`
- `crates/ui_core/src/app/frame.rs:356`
- `crates/ui_core/src/app/frame.rs:478`
- `crates/ui_core/src/app/frame.rs:563`
- `crates/ui_core/src/app/frame.rs:894`
- `crates/ui_core/src/app/input.rs:75`
- `crates/ui_core/src/app/input.rs:88`
- `crates/ui_core/src/app/input.rs:116`
- `crates/ui_core/src/app/input.rs:140`
- `crates/ui_core/src/app/input.rs:142`
- `crates/ui_core/src/app/input.rs:147`
- `crates/ui_core/src/app/input.rs:215`
- `crates/ui_core/src/app/multi_window_tests.rs:550`
- `crates/ui_core/src/app/text_pass.rs:1107`
- `crates/ui_core/src/app/text_pass.rs:1109`
- `crates/ui_core/src/app/text_pass.rs:1136`
- `crates/ui_core/src/app/window_set.rs:217`
- `crates/ui_core/src/app/window_set.rs:224`
- `crates/ui_core/src/app/window_set.rs:445`
- `crates/ui_core/src/lib.rs:21`
- `crates/ui_core/src/paint/instance.rs:425`
- `crates/ui_core/src/paint/instance.rs:429`
- `crates/ui_core/src/paint/instance.rs:436`
- `crates/ui_core/src/paint/instance.rs:440`
- `crates/ui_core/src/paint/instance.rs:849`
- `crates/ui_core/src/paint/pass.rs:296`
- `crates/ui_core/src/paint/pass.rs:301`
- `crates/ui_core/src/paint/pass.rs:305`
- `crates/ui_core/src/paint/pass.rs:307`
- `crates/ui_core/src/paint/pass.rs:309`
- `crates/ui_core/src/paint/pass.rs:311`
- `crates/ui_core/src/paint/pass.rs:318`
- `crates/ui_core/src/paint/pass.rs:320`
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
- `crates/ui_core/src/render/batch.rs:62`
- `crates/ui_core/src/render/batch.rs:73`
- `crates/ui_core/src/render/compositor_thread.rs:492`
- `crates/ui_core/src/render/frame.rs:647`
- `crates/ui_core/src/render/frame.rs:778`
- `crates/ui_core/src/render/layer/plan.rs:232`
- `crates/ui_core/src/render/linux/compositor.rs:30`
- `crates/ui_core/src/render/linux/compositor.rs:67`
- `crates/ui_core/src/render/linux/compositor.rs:284`
- `crates/ui_core/src/render/linux/compositor.rs:286`
- `crates/ui_core/src/render/linux/compositor.rs:407`
- `crates/ui_core/src/render/linux/compositor.rs:409`
- `crates/ui_core/src/render/linux/compositor.rs:428`
- `crates/ui_core/src/render/linux/compositor.rs:433`
- `crates/ui_core/src/render/linux/compositor.rs:638`
- `crates/ui_core/src/render/linux/compositor.rs:663`
- `crates/ui_core/src/render/linux/compositor.rs:672`
- `crates/ui_core/src/render/linux/compositor.rs:684`
- `crates/ui_core/src/render/linux/compositor.rs:689`
- `crates/ui_core/src/render/linux/compositor.rs:694`
- `crates/ui_core/src/render/linux/compositor.rs:945`
- `crates/ui_core/src/render/linux/compositor.rs:953`
- `crates/ui_core/src/render/linux/compositor.rs:967`
- `crates/ui_core/src/render/linux/compositor.rs:969`
- `crates/ui_core/src/render/linux/compositor.rs:971`
- `crates/ui_core/src/render/linux/compositor.rs:973`
- `crates/ui_core/src/render/linux/compositor.rs:975`
- `crates/ui_core/src/render/linux/compositor.rs:977`
- `crates/ui_core/src/render/linux/compositor.rs:979`
- `crates/ui_core/src/render/linux/compositor.rs:986`
- `crates/ui_core/src/render/linux/compositor.rs:988`
- `crates/ui_core/src/render/linux/compositor.rs:990`
- `crates/ui_core/src/render/linux/compositor.rs:992`
- `crates/ui_core/src/render/linux/compositor.rs:994`
- `crates/ui_core/src/render/linux/compositor.rs:996`
- `crates/ui_core/src/render/linux/compositor.rs:998`
- `crates/ui_core/src/render/linux/compositor.rs:1184`
- `crates/ui_core/src/render/linux/compositor.rs:2206`
- `crates/ui_core/src/render/linux/compositor.rs:2277`
- `crates/ui_core/src/render/linux/compositor.rs:3293`
- `crates/ui_core/src/render/linux/layer.rs:94`
- `crates/ui_core/src/render/linux/layer.rs:290`
- `crates/ui_core/src/render/linux/renderer.rs:18`
- `crates/ui_core/src/render/linux/renderer.rs:22`
- `crates/ui_core/src/render/linux/renderer.rs:24`
- `crates/ui_core/src/render/linux/renderer.rs:104`
- `crates/ui_core/src/render/linux/renderer.rs:112`
- `crates/ui_core/src/render/linux/renderer.rs:135`
- `crates/ui_core/src/render/linux/renderer.rs:231`
- `crates/ui_core/src/render/linux/renderer.rs:239`
- `crates/ui_core/src/render/linux/renderer.rs:333`
- `crates/ui_core/src/render/linux/renderer.rs:335`
- `crates/ui_core/src/render/linux/renderer.rs:366`
- `crates/ui_core/src/render/linux/renderer.rs:368`
- `crates/ui_core/src/render/linux/renderer.rs:373`
- `crates/ui_core/src/render/linux/renderer.rs:378`
- `crates/ui_core/src/render/linux/renderer.rs:383`
- `crates/ui_core/src/render/linux/renderer.rs:422`
- `crates/ui_core/src/render/linux/renderer.rs:429`
- `crates/ui_core/src/render/linux/renderer.rs:441`
- `crates/ui_core/src/render/linux/renderer.rs:516`
- `crates/ui_core/src/render/linux/renderer.rs:518`
- `crates/ui_core/src/render/linux/renderer.rs:532`
- `crates/ui_core/src/render/linux/renderer.rs:534`
- `crates/ui_core/src/render/linux/renderer.rs:627`
- `crates/ui_core/src/render/linux/renderer.rs:632`
- `crates/ui_core/src/render/linux/renderer.rs:637`
- `crates/ui_core/src/render/linux/renderer.rs:642`
- `crates/ui_core/src/render/linux/renderer.rs:832`
- `crates/ui_core/src/render/linux/renderer.rs:834`
- `crates/ui_core/src/render/macos/compositor.rs:17`
- `crates/ui_core/src/render/macos/compositor.rs:66`
- `crates/ui_core/src/render/macos/compositor.rs:110`
- `crates/ui_core/src/render/macos/compositor.rs:112`
- `crates/ui_core/src/render/macos/compositor.rs:185`
- `crates/ui_core/src/render/macos/compositor.rs:187`
- `crates/ui_core/src/render/macos/compositor.rs:218`
- `crates/ui_core/src/render/macos/compositor.rs:223`
- `crates/ui_core/src/render/macos/compositor.rs:262`
- `crates/ui_core/src/render/macos/compositor.rs:316`
- `crates/ui_core/src/render/macos/compositor.rs:349`
- `crates/ui_core/src/render/macos/compositor.rs:356`
- `crates/ui_core/src/render/macos/compositor.rs:366`
- `crates/ui_core/src/render/macos/compositor.rs:371`
- `crates/ui_core/src/render/macos/compositor.rs:376`
- `crates/ui_core/src/render/macos/compositor.rs:829`
- `crates/ui_core/src/render/macos/compositor.rs:851`
- `crates/ui_core/src/render/macos/compositor.rs:853`
- `crates/ui_core/src/render/macos/compositor.rs:855`
- `crates/ui_core/src/render/macos/compositor.rs:857`
- `crates/ui_core/src/render/macos/compositor.rs:859`
- `crates/ui_core/src/render/macos/compositor.rs:861`
- `crates/ui_core/src/render/macos/compositor.rs:863`
- `crates/ui_core/src/render/macos/compositor.rs:870`
- `crates/ui_core/src/render/macos/compositor.rs:872`
- `crates/ui_core/src/render/macos/compositor.rs:874`
- `crates/ui_core/src/render/macos/compositor.rs:876`
- `crates/ui_core/src/render/macos/compositor.rs:878`
- `crates/ui_core/src/render/macos/compositor.rs:880`
- `crates/ui_core/src/render/macos/compositor.rs:882`
- `crates/ui_core/src/render/macos/compositor.rs:1303`
- `crates/ui_core/src/render/macos/compositor.rs:1365`
- `crates/ui_core/src/render/macos/compositor.rs:2164`
- `crates/ui_core/src/render/macos/layer.rs:84`
- `crates/ui_core/src/render/macos/layer.rs:157`
- `crates/ui_core/src/render/macos/queue.rs:13`
- `crates/ui_core/src/render/macos/queue.rs:174`
- `crates/ui_core/src/render/macos/queue.rs:248`
- `crates/ui_core/src/render/macos/renderer.rs:27`
- `crates/ui_core/src/render/macos/renderer.rs:31`
- `crates/ui_core/src/render/macos/renderer.rs:35`
- `crates/ui_core/src/render/macos/renderer.rs:203`
- `crates/ui_core/src/render/macos/renderer.rs:211`
- `crates/ui_core/src/render/macos/renderer.rs:235`
- `crates/ui_core/src/render/macos/renderer.rs:349`
- `crates/ui_core/src/render/macos/renderer.rs:357`
- `crates/ui_core/src/render/macos/renderer.rs:523`
- `crates/ui_core/src/render/macos/renderer.rs:525`
- `crates/ui_core/src/render/macos/renderer.rs:581`
- `crates/ui_core/src/render/macos/renderer.rs:583`
- `crates/ui_core/src/render/macos/renderer.rs:588`
- `crates/ui_core/src/render/macos/renderer.rs:593`
- `crates/ui_core/src/render/macos/renderer.rs:598`
- `crates/ui_core/src/render/macos/renderer.rs:693`
- `crates/ui_core/src/render/macos/renderer.rs:700`
- `crates/ui_core/src/render/macos/renderer.rs:712`
- `crates/ui_core/src/render/macos/renderer.rs:807`
- `crates/ui_core/src/render/macos/renderer.rs:809`
- `crates/ui_core/src/render/macos/renderer.rs:829`
- `crates/ui_core/src/render/macos/renderer.rs:831`
- `crates/ui_core/src/render/macos/renderer.rs:1013`
- `crates/ui_core/src/render/macos/renderer.rs:1018`
- `crates/ui_core/src/render/macos/renderer.rs:1023`
- `crates/ui_core/src/render/macos/renderer.rs:1028`
- `crates/ui_core/src/render/macos/renderer.rs:1354`
- `crates/ui_core/src/render/macos/renderer.rs:1356`
- `crates/ui_core/src/render/macos/renderer.rs:1374`
- `crates/ui_core/src/render/macos/renderer.rs:1376`
- `crates/ui_core/src/render/stats.rs:1`
- `crates/ui_core/src/render/stats.rs:4`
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
- `crates/ui_core/src/render/stats.rs:123`
- `crates/ui_core/src/render/stats.rs:140`
- `crates/ui_core/src/render/stats.rs:150`
- `crates/ui_core/src/render/stats.rs:160`
- `crates/ui_core/src/render/stats.rs:184`
- `crates/ui_core/src/render/stats.rs:193`
- `crates/ui_core/src/render/stats.rs:206`
- `crates/ui_core/src/render/stats.rs:227`
- `crates/ui_core/src/render/stats.rs:239`
- `crates/ui_core/src/render/timer.rs:17`
- `crates/ui_core/src/render/timer.rs:26`
- `crates/ui_core/src/render/timer.rs:79`
- `crates/ui_core/src/render/timer.rs:143`
- `crates/ui_core/src/render/timer.rs:152`
- `crates/ui_core/src/render/timer.rs:160`
- `crates/ui_core/src/render/timer.rs:176`
- `crates/ui_core/src/render/timer.rs:190`
- `crates/ui_core/src/render/windows/compositor.rs:17`
- `crates/ui_core/src/render/windows/compositor.rs:107`
- `crates/ui_core/src/render/windows/compositor.rs:109`
- `crates/ui_core/src/render/windows/compositor.rs:122`
- `crates/ui_core/src/render/windows/compositor.rs:266`
- `crates/ui_core/src/render/windows/compositor.rs:268`
- `crates/ui_core/src/render/windows/compositor.rs:283`
- `crates/ui_core/src/render/windows/compositor.rs:288`
- `crates/ui_core/src/render/windows/compositor.rs:417`
- `crates/ui_core/src/render/windows/compositor.rs:439`
- `crates/ui_core/src/render/windows/compositor.rs:466`
- `crates/ui_core/src/render/windows/compositor.rs:473`
- `crates/ui_core/src/render/windows/compositor.rs:483`
- `crates/ui_core/src/render/windows/compositor.rs:488`
- `crates/ui_core/src/render/windows/compositor.rs:493`
- `crates/ui_core/src/render/windows/compositor.rs:498`
- `crates/ui_core/src/render/windows/compositor.rs:503`
- `crates/ui_core/src/render/windows/compositor.rs:521`
- `crates/ui_core/src/render/windows/compositor/plan.rs:87`
- `crates/ui_core/src/render/windows/compositor/plan.rs:95`
- `crates/ui_core/src/render/windows/compositor/plan.rs:103`
- `crates/ui_core/src/render/windows/compositor/plan.rs:109`
- `crates/ui_core/src/render/windows/compositor/record.rs:424`
- `crates/ui_core/src/render/windows/compositor/record.rs:426`
- `crates/ui_core/src/render/windows/compositor/record.rs:428`
- `crates/ui_core/src/render/windows/compositor/record.rs:430`
- `crates/ui_core/src/render/windows/compositor/record.rs:432`
- `crates/ui_core/src/render/windows/compositor/record.rs:434`
- `crates/ui_core/src/render/windows/compositor/record.rs:595`
- `crates/ui_core/src/render/windows/compositor/record.rs:660`
- `crates/ui_core/src/render/windows/compositor/record.rs:759`
- `crates/ui_core/src/render/windows/compositor/record.rs:771`
- `crates/ui_core/src/render/windows/compositor/record.rs:796`
- `crates/ui_core/src/render/windows/compositor/record.rs:810`
- `crates/ui_core/src/render/windows/compositor/record.rs:812`
- `crates/ui_core/src/render/windows/compositor/record.rs:814`
- `crates/ui_core/src/render/windows/compositor/record.rs:816`
- `crates/ui_core/src/render/windows/compositor/record.rs:818`
- `crates/ui_core/src/render/windows/compositor/record.rs:820`
- `crates/ui_core/src/render/windows/compositor/record.rs:822`
- `crates/ui_core/src/render/windows/compositor/record.rs:829`
- `crates/ui_core/src/render/windows/compositor/record.rs:831`
- `crates/ui_core/src/render/windows/compositor/record.rs:833`
- `crates/ui_core/src/render/windows/compositor/record.rs:835`
- `crates/ui_core/src/render/windows/compositor/record.rs:837`
- `crates/ui_core/src/render/windows/compositor/record.rs:839`
- `crates/ui_core/src/render/windows/compositor/record.rs:841`
- `crates/ui_core/src/render/windows/compositor/record.rs:923`
- `crates/ui_core/src/render/windows/compositor/tests.rs:98`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3651`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3841`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3844`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3847`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3855`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3858`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3865`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3885`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3905`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3917`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3932`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3950`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3971`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4013`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4024`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4035`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4067`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4070`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4073`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4082`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4097`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4103`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4172`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4180`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4198`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4216`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4236`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4256`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4277`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4297`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4323`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4373`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4407`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4428`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4457`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4503`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4506`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4515`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4531`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4540`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4568`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4583`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4594`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4605`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4622`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4717`
- `crates/ui_core/src/render/windows/compositor/timings.rs:40`
- `crates/ui_core/src/render/windows/compositor/upload.rs:368`
- `crates/ui_core/src/render/windows/compositor/upload.rs:386`
- `crates/ui_core/src/render/windows/device.rs:191`
- `crates/ui_core/src/render/windows/device.rs:409`
- `crates/ui_core/src/render/windows/device.rs:837`
- `crates/ui_core/src/render/windows/device.rs:842`
- `crates/ui_core/src/render/windows/device.rs:899`
- `crates/ui_core/src/render/windows/layer.rs:104`
- `crates/ui_core/src/render/windows/layer.rs:320`
- `crates/ui_core/src/render/windows/motion.rs:2`
- `crates/ui_core/src/render/windows/motion.rs:33`
- `crates/ui_core/src/render/windows/motion.rs:36`
- `crates/ui_core/src/render/windows/motion.rs:39`
- `crates/ui_core/src/render/windows/motion.rs:47`
- `crates/ui_core/src/render/windows/motion.rs:52`
- `crates/ui_core/src/render/windows/motion.rs:481`
- `crates/ui_core/src/render/windows/motion.rs:511`
- `crates/ui_core/src/render/windows/renderer.rs:29`
- `crates/ui_core/src/render/windows/renderer.rs:31`
- `crates/ui_core/src/render/windows/renderer.rs:33`
- `crates/ui_core/src/render/windows/renderer.rs:87`
- `crates/ui_core/src/render/windows/renderer.rs:119`
- `crates/ui_core/src/render/windows/renderer.rs:127`
- `crates/ui_core/src/render/windows/renderer.rs:189`
- `crates/ui_core/src/render/windows/renderer.rs:303`
- `crates/ui_core/src/render/windows/renderer.rs:311`
- `crates/ui_core/src/render/windows/renderer.rs:319`
- `crates/ui_core/src/render/windows/renderer.rs:327`
- `crates/ui_core/src/render/windows/renderer.rs:430`
- `crates/ui_core/src/render/windows/renderer.rs:432`
- `crates/ui_core/src/render/windows/renderer.rs:468`
- `crates/ui_core/src/render/windows/renderer.rs:470`
- `crates/ui_core/src/render/windows/renderer.rs:506`
- `crates/ui_core/src/render/windows/renderer.rs:508`
- `crates/ui_core/src/render/windows/renderer.rs:517`
- `crates/ui_core/src/render/windows/renderer.rs:522`
- `crates/ui_core/src/render/windows/renderer.rs:535`
- `crates/ui_core/src/render/windows/renderer.rs:582`
- `crates/ui_core/src/render/windows/renderer.rs:589`
- `crates/ui_core/src/render/windows/renderer.rs:601`
- `crates/ui_core/src/render/windows/renderer.rs:675`
- `crates/ui_core/src/render/windows/renderer.rs:677`
- `crates/ui_core/src/render/windows/renderer.rs:965`
- `crates/ui_core/src/render/windows/renderer.rs:970`
- `crates/ui_core/src/render/windows/renderer.rs:975`
- `crates/ui_core/src/render/windows/renderer.rs:982`
- `crates/ui_core/src/render/windows/renderer.rs:1286`
- `crates/ui_core/src/render/windows/renderer.rs:1288`
- `crates/ui_core/src/render/windows/renderer.rs:1431`
- `crates/ui_core/src/render/windows/renderer.rs:1433`
- `crates/ui_core/src/render/windows/renderer.rs:2029`
- `crates/ui_core/src/render/windows/renderer.rs:2031`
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
- `crates/ui_core/src/window.rs:24`
- `crates/ui_core/src/window.rs:324`
- `crates/ui_core/src/window.rs:352`
- `crates/ui_core/src/window.rs:432`
- `crates/ui_core/src/window.rs:460`
- `crates/ui_core/src/window.rs:688`
- `crates/ui_core/src/window.rs:787`
- `crates/ui_core/src/window.rs:792`
- `crates/ui_core/src/window.rs:797`
- `crates/ui_core/src/window.rs:807`
- `crates/ui_core/src/window.rs:812`
- `crates/ui_core/src/window.rs:816`
- `crates/ui_core/src/window.rs:825`
- `crates/ui_core/src/window.rs:838`
- `crates/ui_core/src/window.rs:1212`
- `crates/ui_core/src/window.rs:1216`
- `crates/ui_core/src/window.rs:1221`
- `crates/ui_core/src/window.rs:1226`
- `crates/ui_core/src/window.rs:1236`
- `crates/ui_core/src/window.rs:1241`
- `crates/ui_core/src/window.rs:1293`
- `crates/ui_core/src/window.rs:1298`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/frame.rs:4`
- `crates/ui_core/src/window/frame.rs:341`
- `crates/ui_core/src/window/frame.rs:345`
- `crates/ui_core/src/window/frame.rs:352`
- `crates/ui_core/src/window/paint.rs:29`
- `crates/ui_core/src/window/paint.rs:264`
- `crates/ui_core/src/window/paint.rs:266`
- `crates/ui_core/src/window/paint.rs:1351`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:7`
- `crates/ui_core/src/window/record.rs:12`
- `crates/ui_core/src/window/record.rs:20`
- `crates/ui_core/src/window/record.rs:25`
- `crates/ui_core/src/window/record.rs:254`
- `crates/ui_core/src/window/resources.rs:175`
- `crates/ui_core/src/window/resources.rs:192`
- `crates/ui_core/src/window/resources.rs:199`
- `crates/ui_core/src/window/resources.rs:280`
- `crates/ui_core/src/window/resources.rs:348`
- `crates/ui_core/src/window/resources.rs:356`
- `crates/ui_core/src/window/resources.rs:365`
- `crates/ui_core/src/window/surface.rs:379`
- `crates/ui_core/src/window/surface.rs:401`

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
- `crates/ui_core/src/app.rs:1272`
- `crates/ui_core/src/app.rs:2582`
- `crates/ui_core/src/app.rs:2591`
- `crates/ui_core/src/app.rs:2597`
- `crates/ui_core/src/app.rs:2603`
- `crates/ui_core/src/app.rs:2655`
- `crates/ui_core/src/app/input.rs:106`
- `crates/ui_core/src/node/tree.rs:2503`
- `crates/ui_core/src/node/tree.rs:2508`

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
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:579`
- `crates/ui_core/src/app.rs:8`
- `crates/ui_core/src/app.rs:38`
- `crates/ui_core/src/app.rs:172`
- `crates/ui_core/src/app.rs:484`
- `crates/ui_core/src/app.rs:2142`
- `crates/ui_core/src/app.rs:2147`
- `crates/ui_core/src/app.rs:2153`
- `crates/ui_core/src/app.rs:2158`
- `crates/ui_core/src/app/animation.rs:2077`
- `crates/ui_core/src/app/debug.rs:2`
- `crates/ui_core/src/app/debug.rs:4`
- `crates/ui_core/src/app/debug.rs:8`
- `crates/ui_core/src/app/debug.rs:45`
- `crates/ui_core/src/app/debug.rs:56`
- `crates/ui_core/src/app/debug.rs:68`
- `crates/ui_core/src/app/frame.rs:4`
- `crates/ui_core/src/app/frame.rs:135`
- `crates/ui_core/src/app/frame.rs:208`
- `crates/ui_core/src/app/frame.rs:480`
- `crates/ui_core/src/app/window_set.rs:448`
- `crates/ui_core/src/lib.rs:27`
- `crates/ui_core/src/node/tree.rs:1401`
- `crates/ui_core/src/render/linux/renderer.rs:26`
- `crates/ui_core/src/render/linux/renderer.rs:219`
- `crates/ui_core/src/render/linux/renderer.rs:331`
- `crates/ui_core/src/render/linux/renderer.rs:364`
- `crates/ui_core/src/render/linux/renderer.rs:457`
- `crates/ui_core/src/render/macos/renderer.rs:33`
- `crates/ui_core/src/render/macos/renderer.rs:37`
- `crates/ui_core/src/render/macos/renderer.rs:337`
- `crates/ui_core/src/render/macos/renderer.rs:521`
- `crates/ui_core/src/render/macos/renderer.rs:579`
- `crates/ui_core/src/render/macos/renderer.rs:727`
- `crates/ui_core/src/render/timer.rs:84`
- `crates/ui_core/src/render/timer.rs:122`
- `crates/ui_core/src/render/windows/renderer.rs:35`
- `crates/ui_core/src/render/windows/renderer.rs:291`
- `crates/ui_core/src/render/windows/renderer.rs:428`
- `crates/ui_core/src/render/windows/renderer.rs:504`
- `crates/ui_core/src/render/windows/renderer.rs:617`
- `crates/ui_core/src/window.rs:350`
- `crates/ui_core/src/window.rs:354`
- `crates/ui_core/src/window.rs:356`
- `crates/ui_core/src/window.rs:358`
- `crates/ui_core/src/window.rs:360`
- `crates/ui_core/src/window.rs:458`
- `crates/ui_core/src/window.rs:462`
- `crates/ui_core/src/window.rs:464`
- `crates/ui_core/src/window.rs:466`
- `crates/ui_core/src/window.rs:468`
- `crates/ui_core/src/window.rs:1512`
- `crates/ui_core/src/window.rs:1516`
- `crates/ui_core/src/window/frame.rs:107`
- `crates/ui_core/src/window/frame.rs:214`
- `crates/ui_core/src/window/frame.rs:227`
- `crates/ui_core/src/window/frame.rs:245`
- `crates/ui_core/src/window/frame.rs:247`
- `crates/ui_core/src/window/frame.rs:392`
- `crates/ui_core/src/window/frame.rs:420`
- `crates/ui_core/src/window/frame.rs:643`
- `crates/ui_core/src/window/paint.rs:275`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:102`
- `crates/ui_core/src/window/record.rs:111`
- `crates/ui_core/src/window/record.rs:118`
- `crates/ui_core/src/window/record.rs:179`
- `crates/ui_core/src/window/surface.rs:377`

## 5. `include_str!`

- 出现处：69（其中 src 69、examples 0）
- 涉及文件：7
- 高密度文件（单文件 ≥ 20 处）：1

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/shader_contract.rs` | 52 |
| `crates/ui_core/src/render/colorspace.rs` | 7 |
| `crates/ui_core/src/render/linux/compositor.rs` | 5 |
| `crates/ui_core/src/platform/windows/event_loop/pump.rs` | 2 |
| `crates/ui_core/src/platform/macos_pump.rs` | 1 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 |
| `crates/ui_core/src/render/windows/swapchain.rs` | 1 |

### 出现位置

- `crates/ui_core/src/platform/macos_pump.rs:200`
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:1008`
- `crates/ui_core/src/platform/windows/event_loop/pump.rs:1027`
- `crates/ui_core/src/render/colorspace.rs:54`
- `crates/ui_core/src/render/colorspace.rs:58`
- `crates/ui_core/src/render/colorspace.rs:62`
- `crates/ui_core/src/render/colorspace.rs:96`
- `crates/ui_core/src/render/colorspace.rs:105`
- `crates/ui_core/src/render/colorspace.rs:106`
- `crates/ui_core/src/render/colorspace.rs:118`
- `crates/ui_core/src/render/linux/compositor.rs:3377`
- `crates/ui_core/src/render/linux/compositor.rs:3390`
- `crates/ui_core/src/render/linux/compositor.rs:3391`
- `crates/ui_core/src/render/linux/compositor.rs:3466`
- `crates/ui_core/src/render/linux/compositor.rs:3523`
- `crates/ui_core/src/render/shader_contract.rs:1820`
- `crates/ui_core/src/render/shader_contract.rs:1824`
- `crates/ui_core/src/render/shader_contract.rs:1833`
- `crates/ui_core/src/render/shader_contract.rs:1837`
- `crates/ui_core/src/render/shader_contract.rs:1846`
- `crates/ui_core/src/render/shader_contract.rs:1850`
- `crates/ui_core/src/render/shader_contract.rs:1854`
- `crates/ui_core/src/render/shader_contract.rs:1960`
- `crates/ui_core/src/render/shader_contract.rs:1964`
- `crates/ui_core/src/render/shader_contract.rs:2133`
- `crates/ui_core/src/render/shader_contract.rs:2270`
- `crates/ui_core/src/render/shader_contract.rs:2271`
- `crates/ui_core/src/render/shader_contract.rs:2272`
- `crates/ui_core/src/render/shader_contract.rs:2273`
- `crates/ui_core/src/render/shader_contract.rs:2274`
- `crates/ui_core/src/render/shader_contract.rs:2282`
- `crates/ui_core/src/render/shader_contract.rs:2286`
- `crates/ui_core/src/render/shader_contract.rs:2437`
- `crates/ui_core/src/render/shader_contract.rs:2444`
- `crates/ui_core/src/render/shader_contract.rs:2453`
- `crates/ui_core/src/render/shader_contract.rs:2481`
- `crates/ui_core/src/render/shader_contract.rs:2488`
- `crates/ui_core/src/render/shader_contract.rs:2497`
- `crates/ui_core/src/render/shader_contract.rs:2606`
- `crates/ui_core/src/render/shader_contract.rs:2610`
- `crates/ui_core/src/render/shader_contract.rs:2636`
- `crates/ui_core/src/render/shader_contract.rs:2643`
- `crates/ui_core/src/render/shader_contract.rs:2652`
- `crates/ui_core/src/render/shader_contract.rs:2717`
- `crates/ui_core/src/render/shader_contract.rs:2724`
- `crates/ui_core/src/render/shader_contract.rs:2733`
- `crates/ui_core/src/render/shader_contract.rs:2764`
- `crates/ui_core/src/render/shader_contract.rs:2771`
- `crates/ui_core/src/render/shader_contract.rs:2780`
- `crates/ui_core/src/render/shader_contract.rs:2804`
- `crates/ui_core/src/render/shader_contract.rs:2811`
- `crates/ui_core/src/render/shader_contract.rs:2820`
- `crates/ui_core/src/render/shader_contract.rs:2861`
- `crates/ui_core/src/render/shader_contract.rs:2873`
- `crates/ui_core/src/render/shader_contract.rs:2888`
- `crates/ui_core/src/render/shader_contract.rs:2898`
- `crates/ui_core/src/render/shader_contract.rs:2913`
- `crates/ui_core/src/render/shader_contract.rs:2925`
- `crates/ui_core/src/render/shader_contract.rs:2935`
- `crates/ui_core/src/render/shader_contract.rs:2945`
- `crates/ui_core/src/render/shader_contract.rs:2955`
- `crates/ui_core/src/render/shader_contract.rs:2963`
- `crates/ui_core/src/render/shader_contract.rs:2976`
- `crates/ui_core/src/render/shader_contract.rs:3083`
- `crates/ui_core/src/render/shader_contract.rs:3090`
- `crates/ui_core/src/render/shader_contract.rs:3117`
- `crates/ui_core/src/render/shader_contract.rs:3124`
- `crates/ui_core/src/render/windows/compositor/tests.rs:307`
- `crates/ui_core/src/render/windows/swapchain.rs:369`

## 6. `#[ignore]`

- 出现处：1（其中 src 1、examples 0）
- 涉及文件：1
- 高密度文件（单文件 ≥ 20 处）：0

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/platform/windows/dark_mode.rs` | 1 |

### 出现位置

- `crates/ui_core/src/platform/windows/dark_mode.rs:138`

