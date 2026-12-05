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
| 1 | `cfg(feature = "test-support")` | 491 | 480 | 11 | 83 | 8 |
| 2 | `cfg(feature = "perf-probe")` | 391 | 383 | 8 | 41 | 6 |
| 3 | `cfg(feature = "automation")` | 10 | 10 | 0 | 3 | 0 |
| 4 | `cfg(feature = "hud")` | 74 | 68 | 6 | 18 | 0 |
| 5 | `include_str!` | 64 | 64 | 0 | 7 | 1 |
| 6 | `#[ignore]` | 3 | 3 | 0 | 2 | 0 |
| — | cfg 插桩合计（四个 feature） | 966 | 941 | 25 | 93 | 18 |
| — | 全部类别合计 | 1033 | 1008 | 25 | 99 | 19 |

## 重点文件

全部类别合计不低于 20 处的前 10 个文件（合计降序、路径升序）。

| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `crates/ui_core/src/app.rs` | 33 | 17 | 7 | 8 | 0 | 0 | 65 |
| `crates/ui_core/src/window.rs` | 34 | 16 | 0 | 12 | 0 | 0 | 62 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 | 19 | 0 | 5 | 0 | 0 | 50 |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 1 | 47 | 0 | 0 | 1 | 0 | 49 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 | 15 | 0 | 6 | 0 | 0 | 48 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 | 32 | 0 | 0 | 5 | 0 | 47 |
| `crates/ui_core/src/render/shader_contract.rs` | 0 | 0 | 0 | 0 | 47 | 0 | 47 |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 | 0 | 0 | 0 | 0 | 0 | 44 |
| `crates/ui_core/src/render/macos/compositor.rs` | 10 | 31 | 0 | 0 | 0 | 0 | 41 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 | 14 | 0 | 5 | 0 | 0 | 40 |

## 1. `cfg(feature = "test-support")`

- 出现处：491（其中 src 480、examples 11）
- 涉及文件：83
- 高密度文件（单文件 ≥ 20 处）：8

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/app/text_edit_tests.rs` | 44 |
| `crates/ui_core/src/popup/tests.rs` | 36 |
| `crates/ui_core/src/window.rs` | 34 |
| `crates/ui_core/src/app.rs` | 33 |
| `crates/ui_core/src/render/macos/renderer.rs` | 27 |
| `crates/ui_core/src/render/windows/renderer.rs` | 26 |
| `crates/ui_core/src/render/linux/renderer.rs` | 21 |
| `crates/ui_core/src/paint/pass.rs` | 20 |
| `crates/ui_core/src/window/frame.rs` | 14 |
| `crates/ui_core/src/node/tree.rs` | 13 |
| `crates/ui_core/src/a11y/adapter.rs` | 12 |
| `crates/ui_core/src/window/record.rs` | 12 |
| `crates/ui_core/src/render/windows/compositor.rs` | 11 |
| `crates/ui_core/src/app/frame.rs` | 10 |
| `crates/ui_core/src/app/text_pass.rs` | 10 |
| `crates/ui_core/src/render/linux/compositor.rs` | 10 |
| `crates/ui_core/src/render/macos/compositor.rs` | 10 |
| `crates/ui_core/src/app/virtual_list.rs` | 9 |
| `crates/ui_core/src/window/resources.rs` | 8 |
| `crates/ui_core/examples/demo/scene.rs` | 6 |
| `crates/ui_core/src/app/invalidate_tests.rs` | 6 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 6 |
| `crates/ui_core/src/window/paint.rs` | 6 |
| `crates/ui_core/src/text/context.rs` | 5 |
| `crates/ui_core/src/node/tree/dirty.rs` | 4 |
| `crates/ui_core/src/node/tree/traverse.rs` | 4 |
| `crates/ui_core/src/render/damage.rs` | 4 |
| `crates/ui_core/src/render/macos/queue.rs` | 4 |
| `crates/ui_core/src/app/a11y.rs` | 3 |
| `crates/ui_core/src/app/animation.rs` | 3 |
| `crates/ui_core/src/app/signal_api.rs` | 3 |
| `crates/ui_core/src/node/signal.rs` | 3 |
| `crates/ui_core/src/node/tree/arena.rs` | 3 |
| `crates/ui_core/src/node/tree/content.rs` | 3 |
| `crates/ui_core/src/paint/instance.rs` | 3 |
| `crates/ui_core/src/platform/macos/event_loop.rs` | 3 |
| `crates/ui_core/src/render/compose.rs` | 3 |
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
| `crates/ui_core/src/app/scroll_motion.rs` | 1 |
| `crates/ui_core/src/app/tests.rs` | 1 |
| `crates/ui_core/src/app/timer.rs` | 1 |
| `crates/ui_core/src/focus.rs` | 1 |
| `crates/ui_core/src/lib.rs` | 1 |
| `crates/ui_core/src/node/dependency.rs` | 1 |
| `crates/ui_core/src/paint/geometry.rs` | 1 |
| `crates/ui_core/src/paint/scene.rs` | 1 |
| `crates/ui_core/src/perf/probe.rs` | 1 |
| `crates/ui_core/src/perf/profile.rs` | 1 |
| `crates/ui_core/src/popup/settle.rs` | 1 |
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
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:581`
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
- `crates/ui_core/src/app.rs:178`
- `crates/ui_core/src/app.rs:439`
- `crates/ui_core/src/app.rs:478`
- `crates/ui_core/src/app.rs:514`
- `crates/ui_core/src/app.rs:520`
- `crates/ui_core/src/app.rs:525`
- `crates/ui_core/src/app.rs:558`
- `crates/ui_core/src/app.rs:739`
- `crates/ui_core/src/app.rs:744`
- `crates/ui_core/src/app.rs:749`
- `crates/ui_core/src/app.rs:877`
- `crates/ui_core/src/app.rs:887`
- `crates/ui_core/src/app.rs:1012`
- `crates/ui_core/src/app.rs:1132`
- `crates/ui_core/src/app.rs:1138`
- `crates/ui_core/src/app.rs:1246`
- `crates/ui_core/src/app.rs:1452`
- `crates/ui_core/src/app.rs:1692`
- `crates/ui_core/src/app.rs:1861`
- `crates/ui_core/src/app.rs:1867`
- `crates/ui_core/src/app.rs:1872`
- `crates/ui_core/src/app.rs:1914`
- `crates/ui_core/src/app.rs:1919`
- `crates/ui_core/src/app.rs:2200`
- `crates/ui_core/src/app.rs:2205`
- `crates/ui_core/src/app.rs:2428`
- `crates/ui_core/src/app.rs:2545`
- `crates/ui_core/src/app.rs:2548`
- `crates/ui_core/src/app.rs:2562`
- `crates/ui_core/src/app.rs:2570`
- `crates/ui_core/src/app.rs:2573`
- `crates/ui_core/src/app.rs:2576`
- `crates/ui_core/src/app/a11y.rs:232`
- `crates/ui_core/src/app/a11y.rs:239`
- `crates/ui_core/src/app/a11y.rs:250`
- `crates/ui_core/src/app/animation.rs:1234`
- `crates/ui_core/src/app/animation.rs:1239`
- `crates/ui_core/src/app/animation.rs:2112`
- `crates/ui_core/src/app/canvas_text.rs:260`
- `crates/ui_core/src/app/canvas_text.rs:269`
- `crates/ui_core/src/app/frame.rs:6`
- `crates/ui_core/src/app/frame.rs:163`
- `crates/ui_core/src/app/frame.rs:357`
- `crates/ui_core/src/app/frame.rs:384`
- `crates/ui_core/src/app/frame.rs:551`
- `crates/ui_core/src/app/frame.rs:555`
- `crates/ui_core/src/app/frame.rs:560`
- `crates/ui_core/src/app/frame.rs:564`
- `crates/ui_core/src/app/frame.rs:573`
- `crates/ui_core/src/app/frame.rs:577`
- `crates/ui_core/src/app/geometry.rs:128`
- `crates/ui_core/src/app/inherit.rs:37`
- `crates/ui_core/src/app/input.rs:106`
- `crates/ui_core/src/app/interaction_tests.rs:798`
- `crates/ui_core/src/app/interaction_tests.rs:1069`
- `crates/ui_core/src/app/invalidate_tests.rs:174`
- `crates/ui_core/src/app/invalidate_tests.rs:212`
- `crates/ui_core/src/app/invalidate_tests.rs:372`
- `crates/ui_core/src/app/invalidate_tests.rs:390`
- `crates/ui_core/src/app/invalidate_tests.rs:557`
- `crates/ui_core/src/app/invalidate_tests.rs:655`
- `crates/ui_core/src/app/multi_window_tests.rs:2`
- `crates/ui_core/src/app/multi_window_tests.rs:248`
- `crates/ui_core/src/app/multi_window_tests.rs:321`
- `crates/ui_core/src/app/multi_window_tests.rs:426`
- `crates/ui_core/src/app/multi_window_tests.rs:504`
- `crates/ui_core/src/app/multi_window_tests.rs:607`
- `crates/ui_core/src/app/resources_tests.rs:524`
- `crates/ui_core/src/app/scroll_motion.rs:269`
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
- `crates/ui_core/src/app/virtual_list.rs:792`
- `crates/ui_core/src/app/virtual_list.rs:1114`
- `crates/ui_core/src/app/virtual_list.rs:1127`
- `crates/ui_core/src/app/virtual_list.rs:1229`
- `crates/ui_core/src/app/virtual_list.rs:1239`
- `crates/ui_core/src/app/virtual_list.rs:1248`
- `crates/ui_core/src/app/virtual_list.rs:1256`
- `crates/ui_core/src/app/virtual_list.rs:1372`
- `crates/ui_core/src/app/virtual_list.rs:1413`
- `crates/ui_core/src/app/window_set.rs:220`
- `crates/ui_core/src/app/window_set.rs:227`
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
- `crates/ui_core/src/paint/instance.rs:207`
- `crates/ui_core/src/paint/instance.rs:216`
- `crates/ui_core/src/paint/instance.rs:221`
- `crates/ui_core/src/paint/pass.rs:5`
- `crates/ui_core/src/paint/pass.rs:59`
- `crates/ui_core/src/paint/pass.rs:82`
- `crates/ui_core/src/paint/pass.rs:108`
- `crates/ui_core/src/paint/pass.rs:133`
- `crates/ui_core/src/paint/pass.rs:313`
- `crates/ui_core/src/paint/pass.rs:336`
- `crates/ui_core/src/paint/pass.rs:962`
- `crates/ui_core/src/paint/pass.rs:964`
- `crates/ui_core/src/paint/pass.rs:1400`
- `crates/ui_core/src/paint/pass.rs:2586`
- `crates/ui_core/src/paint/pass.rs:2651`
- `crates/ui_core/src/paint/pass.rs:3004`
- `crates/ui_core/src/paint/pass.rs:3130`
- `crates/ui_core/src/paint/pass.rs:3244`
- `crates/ui_core/src/paint/pass.rs:3385`
- `crates/ui_core/src/paint/pass.rs:4540`
- `crates/ui_core/src/paint/pass.rs:4576`
- `crates/ui_core/src/paint/pass.rs:7938`
- `crates/ui_core/src/paint/pass.rs:9365`
- `crates/ui_core/src/paint/scene.rs:534`
- `crates/ui_core/src/paint/style.rs:28`
- `crates/ui_core/src/paint/style.rs:34`
- `crates/ui_core/src/perf/probe.rs:228`
- `crates/ui_core/src/perf/profile.rs:177`
- `crates/ui_core/src/platform/macos/event_loop.rs:683`
- `crates/ui_core/src/platform/macos/event_loop.rs:687`
- `crates/ui_core/src/platform/macos/event_loop.rs:725`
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
- `crates/ui_core/src/render/chain.rs:1214`
- `crates/ui_core/src/render/compose.rs:539`
- `crates/ui_core/src/render/compose.rs:780`
- `crates/ui_core/src/render/compose.rs:1289`
- `crates/ui_core/src/render/damage.rs:257`
- `crates/ui_core/src/render/damage.rs:334`
- `crates/ui_core/src/render/damage.rs:347`
- `crates/ui_core/src/render/damage.rs:403`
- `crates/ui_core/src/render/frame.rs:215`
- `crates/ui_core/src/render/layer.rs:276`
- `crates/ui_core/src/render/layer/plan.rs:232`
- `crates/ui_core/src/render/linux.rs:10`
- `crates/ui_core/src/render/linux/compositor.rs:11`
- `crates/ui_core/src/render/linux/compositor.rs:66`
- `crates/ui_core/src/render/linux/compositor.rs:288`
- `crates/ui_core/src/render/linux/compositor.rs:407`
- `crates/ui_core/src/render/linux/compositor.rs:420`
- `crates/ui_core/src/render/linux/compositor.rs:425`
- `crates/ui_core/src/render/linux/compositor.rs:630`
- `crates/ui_core/src/render/linux/compositor.rs:681`
- `crates/ui_core/src/render/linux/compositor.rs:730`
- `crates/ui_core/src/render/linux/compositor.rs:1081`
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
- `crates/ui_core/src/render/macos/compositor.rs:65`
- `crates/ui_core/src/render/macos/compositor.rs:112`
- `crates/ui_core/src/render/macos/compositor.rs:183`
- `crates/ui_core/src/render/macos/compositor.rs:210`
- `crates/ui_core/src/render/macos/compositor.rs:215`
- `crates/ui_core/src/render/macos/compositor.rs:254`
- `crates/ui_core/src/render/macos/compositor.rs:308`
- `crates/ui_core/src/render/macos/compositor.rs:363`
- `crates/ui_core/src/render/macos/compositor.rs:387`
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
- `crates/ui_core/src/render/windows/compositor.rs:108`
- `crates/ui_core/src/render/windows/compositor.rs:119`
- `crates/ui_core/src/render/windows/compositor.rs:264`
- `crates/ui_core/src/render/windows/compositor.rs:277`
- `crates/ui_core/src/render/windows/compositor.rs:282`
- `crates/ui_core/src/render/windows/compositor.rs:411`
- `crates/ui_core/src/render/windows/compositor.rs:433`
- `crates/ui_core/src/render/windows/compositor.rs:493`
- `crates/ui_core/src/render/windows/compositor.rs:511`
- `crates/ui_core/src/render/windows/compositor.rs:577`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4855`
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
- `crates/ui_core/src/window.rs:295`
- `crates/ui_core/src/window.rs:298`
- `crates/ui_core/src/window.rs:325`
- `crates/ui_core/src/window.rs:327`
- `crates/ui_core/src/window.rs:406`
- `crates/ui_core/src/window.rs:409`
- `crates/ui_core/src/window.rs:438`
- `crates/ui_core/src/window.rs:440`
- `crates/ui_core/src/window.rs:683`
- `crates/ui_core/src/window.rs:687`
- `crates/ui_core/src/window.rs:692`
- `crates/ui_core/src/window.rs:876`
- `crates/ui_core/src/window.rs:880`
- `crates/ui_core/src/window.rs:891`
- `crates/ui_core/src/window.rs:899`
- `crates/ui_core/src/window.rs:941`
- `crates/ui_core/src/window.rs:1225`
- `crates/ui_core/src/window.rs:1235`
- `crates/ui_core/src/window.rs:1240`
- `crates/ui_core/src/window.rs:1268`
- `crates/ui_core/src/window.rs:1285`
- `crates/ui_core/src/window.rs:1290`
- `crates/ui_core/src/window.rs:1464`
- `crates/ui_core/src/window.rs:1468`
- `crates/ui_core/src/window.rs:1472`
- `crates/ui_core/src/window.rs:1476`
- `crates/ui_core/src/window.rs:1480`
- `crates/ui_core/src/window.rs:1484`
- `crates/ui_core/src/window.rs:1491`
- `crates/ui_core/src/window.rs:1495`
- `crates/ui_core/src/window.rs:1508`
- `crates/ui_core/src/window/a11y.rs:136`
- `crates/ui_core/src/window/a11y.rs:141`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/frame.rs:103`
- `crates/ui_core/src/window/frame.rs:197`
- `crates/ui_core/src/window/frame.rs:209`
- `crates/ui_core/src/window/frame.rs:215`
- `crates/ui_core/src/window/frame.rs:229`
- `crates/ui_core/src/window/frame.rs:275`
- `crates/ui_core/src/window/frame.rs:277`
- `crates/ui_core/src/window/frame.rs:286`
- `crates/ui_core/src/window/frame.rs:290`
- `crates/ui_core/src/window/frame.rs:358`
- `crates/ui_core/src/window/frame.rs:374`
- `crates/ui_core/src/window/frame.rs:448`
- `crates/ui_core/src/window/frame.rs:484`
- `crates/ui_core/src/window/frame.rs:611`
- `crates/ui_core/src/window/paint.rs:4`
- `crates/ui_core/src/window/paint.rs:60`
- `crates/ui_core/src/window/paint.rs:95`
- `crates/ui_core/src/window/paint.rs:125`
- `crates/ui_core/src/window/paint.rs:703`
- `crates/ui_core/src/window/paint.rs:1497`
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
- `crates/ui_core/src/window/record.rs:86`
- `crates/ui_core/src/window/record.rs:162`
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

- 出现处：391（其中 src 383、examples 8）
- 涉及文件：41
- 高密度文件（单文件 ≥ 20 处）：6

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/windows/compositor/tests.rs` | 47 |
| `crates/ui_core/src/render/stats.rs` | 34 |
| `crates/ui_core/src/render/linux/compositor.rs` | 32 |
| `crates/ui_core/src/render/macos/compositor.rs` | 31 |
| `crates/ui_core/src/render/windows/compositor/record.rs` | 26 |
| `crates/ui_core/src/text/atlas.rs` | 24 |
| `crates/ui_core/src/render/windows/renderer.rs` | 19 |
| `crates/ui_core/src/app.rs` | 17 |
| `crates/ui_core/src/window.rs` | 16 |
| `crates/ui_core/src/render/macos/renderer.rs` | 15 |
| `crates/ui_core/src/render/linux/renderer.rs` | 14 |
| `crates/ui_core/src/render/windows/compositor.rs` | 14 |
| `crates/ui_core/src/perf_macros.rs` | 12 |
| `crates/ui_core/src/paint/pass.rs` | 8 |
| `crates/ui_core/src/render/timer.rs` | 8 |
| `crates/ui_core/src/app/frame.rs` | 7 |
| `crates/ui_core/src/app/input.rs` | 7 |
| `crates/ui_core/src/window/record.rs` | 7 |
| `crates/ui_core/examples/demo/scene.rs` | 5 |
| `crates/ui_core/src/paint/instance.rs` | 5 |
| `crates/ui_core/src/render/windows/device.rs` | 5 |
| `crates/ui_core/src/render/windows/compositor/plan.rs` | 4 |
| `crates/ui_core/examples/demo/main.rs` | 3 |
| `crates/ui_core/src/a11y/adapter.rs` | 3 |
| `crates/ui_core/src/app/text_pass.rs` | 3 |
| `crates/ui_core/src/app/window_set.rs` | 3 |
| `crates/ui_core/src/render/frame.rs` | 3 |
| `crates/ui_core/src/render/windows/compositor/upload.rs` | 3 |
| `crates/ui_core/src/render/batch.rs` | 2 |
| `crates/ui_core/src/window/paint.rs` | 2 |
| `crates/ui_core/src/window/surface.rs` | 2 |
| `crates/ui_core/src/app/a11y.rs` | 1 |
| `crates/ui_core/src/app/cache_tests.rs` | 1 |
| `crates/ui_core/src/app/multi_window_tests.rs` | 1 |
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
- `crates/ui_core/src/a11y/adapter.rs:80`
- `crates/ui_core/src/a11y/adapter.rs:110`
- `crates/ui_core/src/a11y/adapter.rs:217`
- `crates/ui_core/src/app.rs:123`
- `crates/ui_core/src/app.rs:138`
- `crates/ui_core/src/app.rs:424`
- `crates/ui_core/src/app.rs:439`
- `crates/ui_core/src/app.rs:514`
- `crates/ui_core/src/app.rs:530`
- `crates/ui_core/src/app.rs:539`
- `crates/ui_core/src/app.rs:558`
- `crates/ui_core/src/app.rs:570`
- `crates/ui_core/src/app.rs:642`
- `crates/ui_core/src/app.rs:647`
- `crates/ui_core/src/app.rs:656`
- `crates/ui_core/src/app.rs:696`
- `crates/ui_core/src/app.rs:702`
- `crates/ui_core/src/app.rs:708`
- `crates/ui_core/src/app.rs:714`
- `crates/ui_core/src/app.rs:2567`
- `crates/ui_core/src/app/a11y.rs:232`
- `crates/ui_core/src/app/cache_tests.rs:465`
- `crates/ui_core/src/app/frame.rs:47`
- `crates/ui_core/src/app/frame.rs:76`
- `crates/ui_core/src/app/frame.rs:159`
- `crates/ui_core/src/app/frame.rs:297`
- `crates/ui_core/src/app/frame.rs:404`
- `crates/ui_core/src/app/frame.rs:489`
- `crates/ui_core/src/app/frame.rs:581`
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
- `crates/ui_core/src/app/window_set.rs:220`
- `crates/ui_core/src/app/window_set.rs:227`
- `crates/ui_core/src/app/window_set.rs:479`
- `crates/ui_core/src/lib.rs:21`
- `crates/ui_core/src/paint/instance.rs:418`
- `crates/ui_core/src/paint/instance.rs:422`
- `crates/ui_core/src/paint/instance.rs:429`
- `crates/ui_core/src/paint/instance.rs:433`
- `crates/ui_core/src/paint/instance.rs:761`
- `crates/ui_core/src/paint/pass.rs:280`
- `crates/ui_core/src/paint/pass.rs:285`
- `crates/ui_core/src/paint/pass.rs:289`
- `crates/ui_core/src/paint/pass.rs:291`
- `crates/ui_core/src/paint/pass.rs:293`
- `crates/ui_core/src/paint/pass.rs:295`
- `crates/ui_core/src/paint/pass.rs:302`
- `crates/ui_core/src/paint/pass.rs:304`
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
- `crates/ui_core/src/render/compose.rs:780`
- `crates/ui_core/src/render/frame.rs:252`
- `crates/ui_core/src/render/frame.rs:530`
- `crates/ui_core/src/render/frame.rs:661`
- `crates/ui_core/src/render/linux/compositor.rs:29`
- `crates/ui_core/src/render/linux/compositor.rs:66`
- `crates/ui_core/src/render/linux/compositor.rs:282`
- `crates/ui_core/src/render/linux/compositor.rs:284`
- `crates/ui_core/src/render/linux/compositor.rs:401`
- `crates/ui_core/src/render/linux/compositor.rs:403`
- `crates/ui_core/src/render/linux/compositor.rs:425`
- `crates/ui_core/src/render/linux/compositor.rs:650`
- `crates/ui_core/src/render/linux/compositor.rs:659`
- `crates/ui_core/src/render/linux/compositor.rs:671`
- `crates/ui_core/src/render/linux/compositor.rs:676`
- `crates/ui_core/src/render/linux/compositor.rs:681`
- `crates/ui_core/src/render/linux/compositor.rs:886`
- `crates/ui_core/src/render/linux/compositor.rs:894`
- `crates/ui_core/src/render/linux/compositor.rs:908`
- `crates/ui_core/src/render/linux/compositor.rs:910`
- `crates/ui_core/src/render/linux/compositor.rs:912`
- `crates/ui_core/src/render/linux/compositor.rs:914`
- `crates/ui_core/src/render/linux/compositor.rs:916`
- `crates/ui_core/src/render/linux/compositor.rs:918`
- `crates/ui_core/src/render/linux/compositor.rs:920`
- `crates/ui_core/src/render/linux/compositor.rs:927`
- `crates/ui_core/src/render/linux/compositor.rs:929`
- `crates/ui_core/src/render/linux/compositor.rs:931`
- `crates/ui_core/src/render/linux/compositor.rs:933`
- `crates/ui_core/src/render/linux/compositor.rs:935`
- `crates/ui_core/src/render/linux/compositor.rs:937`
- `crates/ui_core/src/render/linux/compositor.rs:939`
- `crates/ui_core/src/render/linux/compositor.rs:2112`
- `crates/ui_core/src/render/linux/compositor.rs:2116`
- `crates/ui_core/src/render/linux/compositor.rs:2193`
- `crates/ui_core/src/render/linux/compositor.rs:3210`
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
- `crates/ui_core/src/render/macos/compositor.rs:65`
- `crates/ui_core/src/render/macos/compositor.rs:108`
- `crates/ui_core/src/render/macos/compositor.rs:110`
- `crates/ui_core/src/render/macos/compositor.rs:179`
- `crates/ui_core/src/render/macos/compositor.rs:181`
- `crates/ui_core/src/render/macos/compositor.rs:215`
- `crates/ui_core/src/render/macos/compositor.rs:336`
- `crates/ui_core/src/render/macos/compositor.rs:343`
- `crates/ui_core/src/render/macos/compositor.rs:353`
- `crates/ui_core/src/render/macos/compositor.rs:358`
- `crates/ui_core/src/render/macos/compositor.rs:363`
- `crates/ui_core/src/render/macos/compositor.rs:725`
- `crates/ui_core/src/render/macos/compositor.rs:747`
- `crates/ui_core/src/render/macos/compositor.rs:749`
- `crates/ui_core/src/render/macos/compositor.rs:751`
- `crates/ui_core/src/render/macos/compositor.rs:753`
- `crates/ui_core/src/render/macos/compositor.rs:755`
- `crates/ui_core/src/render/macos/compositor.rs:757`
- `crates/ui_core/src/render/macos/compositor.rs:759`
- `crates/ui_core/src/render/macos/compositor.rs:766`
- `crates/ui_core/src/render/macos/compositor.rs:768`
- `crates/ui_core/src/render/macos/compositor.rs:770`
- `crates/ui_core/src/render/macos/compositor.rs:772`
- `crates/ui_core/src/render/macos/compositor.rs:774`
- `crates/ui_core/src/render/macos/compositor.rs:776`
- `crates/ui_core/src/render/macos/compositor.rs:778`
- `crates/ui_core/src/render/macos/compositor.rs:1212`
- `crates/ui_core/src/render/macos/compositor.rs:1216`
- `crates/ui_core/src/render/macos/compositor.rs:1282`
- `crates/ui_core/src/render/macos/compositor.rs:2081`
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
- `crates/ui_core/src/render/windows/compositor.rs:104`
- `crates/ui_core/src/render/windows/compositor.rs:106`
- `crates/ui_core/src/render/windows/compositor.rs:119`
- `crates/ui_core/src/render/windows/compositor.rs:260`
- `crates/ui_core/src/render/windows/compositor.rs:262`
- `crates/ui_core/src/render/windows/compositor.rs:282`
- `crates/ui_core/src/render/windows/compositor.rs:456`
- `crates/ui_core/src/render/windows/compositor.rs:463`
- `crates/ui_core/src/render/windows/compositor.rs:473`
- `crates/ui_core/src/render/windows/compositor.rs:478`
- `crates/ui_core/src/render/windows/compositor.rs:483`
- `crates/ui_core/src/render/windows/compositor.rs:488`
- `crates/ui_core/src/render/windows/compositor.rs:493`
- `crates/ui_core/src/render/windows/compositor/plan.rs:87`
- `crates/ui_core/src/render/windows/compositor/plan.rs:95`
- `crates/ui_core/src/render/windows/compositor/plan.rs:103`
- `crates/ui_core/src/render/windows/compositor/plan.rs:109`
- `crates/ui_core/src/render/windows/compositor/record.rs:421`
- `crates/ui_core/src/render/windows/compositor/record.rs:423`
- `crates/ui_core/src/render/windows/compositor/record.rs:425`
- `crates/ui_core/src/render/windows/compositor/record.rs:427`
- `crates/ui_core/src/render/windows/compositor/record.rs:429`
- `crates/ui_core/src/render/windows/compositor/record.rs:431`
- `crates/ui_core/src/render/windows/compositor/record.rs:547`
- `crates/ui_core/src/render/windows/compositor/record.rs:612`
- `crates/ui_core/src/render/windows/compositor/record.rs:711`
- `crates/ui_core/src/render/windows/compositor/record.rs:723`
- `crates/ui_core/src/render/windows/compositor/record.rs:745`
- `crates/ui_core/src/render/windows/compositor/record.rs:759`
- `crates/ui_core/src/render/windows/compositor/record.rs:761`
- `crates/ui_core/src/render/windows/compositor/record.rs:763`
- `crates/ui_core/src/render/windows/compositor/record.rs:765`
- `crates/ui_core/src/render/windows/compositor/record.rs:767`
- `crates/ui_core/src/render/windows/compositor/record.rs:769`
- `crates/ui_core/src/render/windows/compositor/record.rs:771`
- `crates/ui_core/src/render/windows/compositor/record.rs:778`
- `crates/ui_core/src/render/windows/compositor/record.rs:780`
- `crates/ui_core/src/render/windows/compositor/record.rs:782`
- `crates/ui_core/src/render/windows/compositor/record.rs:784`
- `crates/ui_core/src/render/windows/compositor/record.rs:786`
- `crates/ui_core/src/render/windows/compositor/record.rs:788`
- `crates/ui_core/src/render/windows/compositor/record.rs:790`
- `crates/ui_core/src/render/windows/compositor/record.rs:866`
- `crates/ui_core/src/render/windows/compositor/tests.rs:98`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3554`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3744`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3747`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3750`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3758`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3761`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3768`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3788`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3808`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3820`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3835`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3853`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3874`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3916`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3927`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3938`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3970`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3973`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3976`
- `crates/ui_core/src/render/windows/compositor/tests.rs:3985`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4000`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4006`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4075`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4083`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4101`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4119`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4139`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4159`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4180`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4200`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4226`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4276`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4310`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4331`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4360`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4406`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4409`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4418`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4434`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4443`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4471`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4486`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4497`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4508`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4525`
- `crates/ui_core/src/render/windows/compositor/tests.rs:4620`
- `crates/ui_core/src/render/windows/compositor/upload.rs:378`
- `crates/ui_core/src/render/windows/compositor/upload.rs:382`
- `crates/ui_core/src/render/windows/compositor/upload.rs:402`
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
- `crates/ui_core/src/window.rs:323`
- `crates/ui_core/src/window.rs:351`
- `crates/ui_core/src/window.rs:436`
- `crates/ui_core/src/window.rs:464`
- `crates/ui_core/src/window.rs:692`
- `crates/ui_core/src/window.rs:795`
- `crates/ui_core/src/window.rs:800`
- `crates/ui_core/src/window.rs:805`
- `crates/ui_core/src/window.rs:815`
- `crates/ui_core/src/window.rs:820`
- `crates/ui_core/src/window.rs:824`
- `crates/ui_core/src/window.rs:833`
- `crates/ui_core/src/window.rs:846`
- `crates/ui_core/src/window.rs:1211`
- `crates/ui_core/src/window.rs:1215`
- `crates/ui_core/src/window.rs:1220`
- `crates/ui_core/src/window/a11y.rs:146`
- `crates/ui_core/src/window/paint.rs:23`
- `crates/ui_core/src/window/paint.rs:1262`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:7`
- `crates/ui_core/src/window/record.rs:12`
- `crates/ui_core/src/window/record.rs:20`
- `crates/ui_core/src/window/record.rs:25`
- `crates/ui_core/src/window/record.rs:243`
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
- `crates/ui_core/src/app.rs:1246`
- `crates/ui_core/src/app.rs:2508`
- `crates/ui_core/src/app.rs:2517`
- `crates/ui_core/src/app.rs:2523`
- `crates/ui_core/src/app.rs:2529`
- `crates/ui_core/src/app.rs:2579`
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
- `crates/ui_core/examples/demo/scene/perf_baseline.rs:578`
- `crates/ui_core/src/app.rs:8`
- `crates/ui_core/src/app.rs:38`
- `crates/ui_core/src/app.rs:170`
- `crates/ui_core/src/app.rs:468`
- `crates/ui_core/src/app.rs:2082`
- `crates/ui_core/src/app.rs:2087`
- `crates/ui_core/src/app.rs:2093`
- `crates/ui_core/src/app.rs:2098`
- `crates/ui_core/src/app/animation.rs:2048`
- `crates/ui_core/src/app/debug.rs:2`
- `crates/ui_core/src/app/debug.rs:4`
- `crates/ui_core/src/app/debug.rs:8`
- `crates/ui_core/src/app/debug.rs:45`
- `crates/ui_core/src/app/debug.rs:56`
- `crates/ui_core/src/app/debug.rs:68`
- `crates/ui_core/src/app/frame.rs:4`
- `crates/ui_core/src/app/frame.rs:94`
- `crates/ui_core/src/app/frame.rs:149`
- `crates/ui_core/src/app/frame.rs:406`
- `crates/ui_core/src/app/window_set.rs:482`
- `crates/ui_core/src/lib.rs:27`
- `crates/ui_core/src/node/tree.rs:1401`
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
- `crates/ui_core/src/window.rs:349`
- `crates/ui_core/src/window.rs:353`
- `crates/ui_core/src/window.rs:355`
- `crates/ui_core/src/window.rs:357`
- `crates/ui_core/src/window.rs:359`
- `crates/ui_core/src/window.rs:462`
- `crates/ui_core/src/window.rs:466`
- `crates/ui_core/src/window.rs:468`
- `crates/ui_core/src/window.rs:470`
- `crates/ui_core/src/window.rs:472`
- `crates/ui_core/src/window.rs:1500`
- `crates/ui_core/src/window.rs:1504`
- `crates/ui_core/src/window/frame.rs:105`
- `crates/ui_core/src/window/frame.rs:192`
- `crates/ui_core/src/window/frame.rs:204`
- `crates/ui_core/src/window/frame.rs:222`
- `crates/ui_core/src/window/frame.rs:224`
- `crates/ui_core/src/window/frame.rs:344`
- `crates/ui_core/src/window/frame.rs:353`
- `crates/ui_core/src/window/frame.rs:571`
- `crates/ui_core/src/window/paint.rs:234`
- `crates/ui_core/src/window/record.rs:3`
- `crates/ui_core/src/window/record.rs:5`
- `crates/ui_core/src/window/record.rs:91`
- `crates/ui_core/src/window/record.rs:100`
- `crates/ui_core/src/window/record.rs:107`
- `crates/ui_core/src/window/record.rs:168`
- `crates/ui_core/src/window/surface.rs:374`

## 5. `include_str!`

- 出现处：64（其中 src 64、examples 0）
- 涉及文件：7
- 高密度文件（单文件 ≥ 20 处）：1

### 分文件计数

| 文件 | 出现处 |
| --- | ---: |
| `crates/ui_core/src/render/shader_contract.rs` | 47 |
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
- `crates/ui_core/src/render/linux/compositor.rs:3294`
- `crates/ui_core/src/render/linux/compositor.rs:3307`
- `crates/ui_core/src/render/linux/compositor.rs:3308`
- `crates/ui_core/src/render/linux/compositor.rs:3383`
- `crates/ui_core/src/render/linux/compositor.rs:3440`
- `crates/ui_core/src/render/shader_contract.rs:1800`
- `crates/ui_core/src/render/shader_contract.rs:1804`
- `crates/ui_core/src/render/shader_contract.rs:1813`
- `crates/ui_core/src/render/shader_contract.rs:1817`
- `crates/ui_core/src/render/shader_contract.rs:1826`
- `crates/ui_core/src/render/shader_contract.rs:1830`
- `crates/ui_core/src/render/shader_contract.rs:1834`
- `crates/ui_core/src/render/shader_contract.rs:1939`
- `crates/ui_core/src/render/shader_contract.rs:1943`
- `crates/ui_core/src/render/shader_contract.rs:2112`
- `crates/ui_core/src/render/shader_contract.rs:2249`
- `crates/ui_core/src/render/shader_contract.rs:2250`
- `crates/ui_core/src/render/shader_contract.rs:2251`
- `crates/ui_core/src/render/shader_contract.rs:2252`
- `crates/ui_core/src/render/shader_contract.rs:2253`
- `crates/ui_core/src/render/shader_contract.rs:2261`
- `crates/ui_core/src/render/shader_contract.rs:2265`
- `crates/ui_core/src/render/shader_contract.rs:2416`
- `crates/ui_core/src/render/shader_contract.rs:2423`
- `crates/ui_core/src/render/shader_contract.rs:2432`
- `crates/ui_core/src/render/shader_contract.rs:2460`
- `crates/ui_core/src/render/shader_contract.rs:2467`
- `crates/ui_core/src/render/shader_contract.rs:2476`
- `crates/ui_core/src/render/shader_contract.rs:2585`
- `crates/ui_core/src/render/shader_contract.rs:2589`
- `crates/ui_core/src/render/shader_contract.rs:2615`
- `crates/ui_core/src/render/shader_contract.rs:2622`
- `crates/ui_core/src/render/shader_contract.rs:2631`
- `crates/ui_core/src/render/shader_contract.rs:2696`
- `crates/ui_core/src/render/shader_contract.rs:2703`
- `crates/ui_core/src/render/shader_contract.rs:2712`
- `crates/ui_core/src/render/shader_contract.rs:2743`
- `crates/ui_core/src/render/shader_contract.rs:2750`
- `crates/ui_core/src/render/shader_contract.rs:2759`
- `crates/ui_core/src/render/shader_contract.rs:2783`
- `crates/ui_core/src/render/shader_contract.rs:2790`
- `crates/ui_core/src/render/shader_contract.rs:2799`
- `crates/ui_core/src/render/shader_contract.rs:2840`
- `crates/ui_core/src/render/shader_contract.rs:2852`
- `crates/ui_core/src/render/shader_contract.rs:2867`
- `crates/ui_core/src/render/shader_contract.rs:2877`
- `crates/ui_core/src/render/shader_contract.rs:2892`
- `crates/ui_core/src/render/shader_contract.rs:2904`
- `crates/ui_core/src/render/shader_contract.rs:2914`
- `crates/ui_core/src/render/shader_contract.rs:2924`
- `crates/ui_core/src/render/shader_contract.rs:2934`
- `crates/ui_core/src/render/shader_contract.rs:2942`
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
- `crates/ui_core/src/render/compose.rs:1153`
- `crates/ui_core/src/render/compose.rs:1239`

