# Widget 像素 golden

widget crate 的像素基线按**渲染设备**分目录，与 `crates/ui_core/tests/golden/` 同一口径：

```text
crates/widgets/<crate>/tests/golden/<device>/<case>.rgba
```

设备目录由 `ui_core::test_support::snapshot::device_dir()` 决定：Windows `warp`（D3D12 WARP）、Linux `lavapipe`（Mesa llvmpipe）、macOS `metal-real`（实机 Metal）。`.rgba` 是离屏读回的原始预乘 sRGB RGBA8（物理像素），测试**逐字节比较**（0 容差）。

| crate | warp | lavapipe | metal-real |
|---|---|---|---|
| `candlestick` | 3 | 3 | 3 |
| `volume_heatmap` | 3 | 3 | 3 |
| `cryptocurrency_etf` | 2 | 2 | 2 |
| `perpetual_statistics` | 5 | 5 | 5 |
| `prediction_market` | 1 | 1 | 1 |
| `order_book` | 1 | 1 | 1 |
| `hyperliquid_wallet` | 1 | 1 | 1 |
| `coin_market_cap_fear_and_greed_index` | 2 | 2 | 2 |
| `global_shipping_chokepoint` | 3 | 3 | 3 |

合计 **21 份 / 设备**。

## 生成

```bash
KYTRIX_CAPTURE_GOLDEN=1 cargo test -p <crate> --lib reference -- --nocapture
```

`KYTRIX_CAPTURE_GOLDEN` 存在即重生成（不看值），只写**当前平台**目录；同一次运行随后立即读回比较。三端基线不可互换：换设备 / 驱动 / 系统字体属于「有意变更」，必须重出**受影响设备目录的全部基线**，不得跨端拷贝或只补单张。
`coin_market_cap_fear_and_greed_index` 与 `global_shipping_chokepoint` 额外允许「只在完全透明像素里」的原始字节差（合成到不透明背景后 0 差），其余 crate 是逐字节 0 差。

## 缺失设备目录即硬失败

本设备目录里缺少某个 case 的 `.rgba` 时，测试 panic 并在消息里给出设备名、期望路径与生成方式（`no golden for device ...`）。不静默跳过、不回退读别的设备目录。

`warp/` 的字节与迁移前 `tests/golden/` 直下的基线逐字节相同（Windows 基线未重录）。
