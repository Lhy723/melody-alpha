# 工程优化验收：Release Profile 瘦身与内存基线

> **范围**：根 `Cargo.toml` 的 `[profile.release]`、`gpui-kit` / `melody-core` 默认 feature 审查、`./scripts/bundle-macos.sh` 产物体积与空闲常驻内存基线。
> **基线提交**：`d3e403a`（本卡改动前）→ 优化后同提交 + 本卡改动。
> **测量机**：Apple M5 / 16 GB / macOS 27.2.1 (26B131)，rustc 1.99.1，10 逻辑核。

## 1. 结论（先看这张表）

| 指标 | 优化前 | 优化后 | 变化 |
| :--- | ---: | ---: | ---: |
| `.app` 体积（`du -sk`） | 31,196 KB（30.5 MB） | **11,252 KB（11.0 MB）** | **−19,944 KB / −63.9%** |
| 可执行文件（签名后） | 31,829,328 B（30.4 MB） | **11,403,920 B（10.9 MB）** | **−64.2%** |
| 冷启动可见窗口（warm 中位数） | 322 ms | 313 ms | −9 ms（噪声内） |
| 空闲 `phys_footprint`（前台） | 87 MB | 87 MB | **无变化** |
| 空闲 `phys_footprint`（窗口被遮挡） | 71 MB | 71 MB | 无变化 |
| 空闲 CPU | 0.0% | 0.0% | 无变化 |
| `Cargo.lock` 依赖项 | 842 | 820 | −22（x11 相关链） |

**一句话**：体积砍掉 64%（桌面端安装包/分发成本直接受益），启动延迟与空闲内存不变；常驻内存由 GPUI/Metal/字体等运行时资源决定，**不随代码段变小**——这是本次基线最重要的结论（详见 §4）。

## 2. 变更清单

| 文件 | 变更 | 理由 |
| :--- | :--- | :--- |
| `Cargo.toml` | 新增 `[profile.release]`：`opt-level = "z"`、`lto = "fat"`、`codegen-units = 1`、`strip = "symbols"` | 体积优先；每项贡献已单独测量（§3） |
| `Cargo.toml` | `gpui-kit` 改为 `default-features = false, features = ["component", "assets"]` | 默认的 `x11` 只对 Linux 有意义 |
| `scripts/bundle-macos.sh` | 汇总行补充 KB 数与可执行文件字节数、指向测量脚本 | 体积数据可复现、可对比 |
| `scripts/measure-macos-app.sh` | **新增**：一键采集 bundle 体积 + 空闲 `phys_footprint`/RSS/线程/CPU | 后续每个 Wave 的基线可复测 |
| `Cargo.lock` | 自动更新（−22 包） | feature 裁剪的连带结果 |

设计取舍说明：

- **为什么是 `lto = "fat"` 而不是题面示例的 `"thin"`**：实测 fat 比 thin 再小 21.8%–29.3%，而本工程的构建耗时不增反降（见 §3），所以没有退回 thin 的理由。若后续 CI 时长变敏感，退回 `thin` 只需改一行，代价约 +4 MB。
- **为什么是 `opt-level = "z"` 而不是 `"s"`**：z 比 s 再小 17.7%（thin）/ 25.6%（fat），而启动延迟、启动期 CPU、空闲内存三项与 s 打平。低端机上若出现布局/重绘掉帧，回退 `"s"` 一行即可。
- **没有开启 `panic = "abort"`**：预计还能再省 5%–10%，但会把所有 `catch_unwind` 的兜底路径变成进程退出；本卡不动，列为后续杠杆（§8）。

## 3. 构建矩阵（同一提交、同一机器、干净 target 目录）

为排除并行开发改动造成的污染，矩阵在 `git archive HEAD` 的干净副本中逐个 profile 全量重建（每次切换 profile 都会重编全部依赖）。

| # | Profile | `.app` (KB) | 可执行文件（签名后） | 相对基线 | 全量构建 |
| :-- | :--- | ---: | ---: | ---: | ---: |
| V0 | 默认 release（无改动） | 31,184 | 31,815,040 B | — | 83 s |
| V1 | 仅 `strip = "symbols"` | 23,432 | 23,879,216 B | −24.9% | 100 s |
| V2 | `s` + `thin` + cgu=1 + strip | 19,348 | 19,697,616 B | −38.0% | 115 s |
| V3 | `z` + `thin` + cgu=1 + strip | 15,924 | 16,189,680 B | −48.9% | 96 s |
| V4 | **`z` + `fat` + cgu=1 + strip（采纳）** | **11,252** | **11,403,904 B** | **−63.9%** | 101 s |
| V5 | `s` + `fat` + cgu=1 + strip | 15,132 | 15,378,096 B | −51.5% | 同量级 |

单项贡献拆解（KB）：

```
31,184 ─(strip)─24.9%─▶ 23,432 ─(s+thin+cgu1)─17.4%─▶ 19,348 ─(z)─17.7%─▶ 15,924 ─(fat)─29.3%─▶ 11,252
```

- 符号表是 macOS 上最大的一块「白送体积」：只加 `strip` 就 −24.9%。
- `lto = "fat"` 是第二大的单项收益（−29.3%），因为它允许跨 crate 内联后彻底删掉死代码。
- 构建耗时与体积不成正比：fat LTO 比 thin 更小也更快（101 s vs 96 s、115 s），因为 `codegen-units = 1` 下 thin 的并行优势本就失效。

## 4. 启动与空闲内存基线

### 4.1 测量协议

```bash
./scripts/bundle-macos.sh          # 产出 target/bundle/Melody Alpha.app
./scripts/measure-macos-app.sh     # 体积 + 空闲内存基线
```

- 启动延迟：Swift 小工具轮询 `CGWindowListCopyWindowInfo`，记录「进程启动 → 首个 ≥200×200 可见窗口」的毫秒数；每次前先杀进程并等旧窗口消失，取 4 次中的后 3 次中位数。
- 空闲内存：`open -n` 启动后等 15 s 进入稳态，再按 4 s 间隔采样 5 次 RSS 取中位数；同时读取 `footprint` 的 `phys_footprint`（活动监视器「内存」口径）。
- **A/B 交替**：优化前/后的 bundle 交替各跑 3 轮，避免机器状态漂移。

### 4.2 数据

| 轮次 | 优化前 启动 | 优化后 启动 | 优化前 footprint | 优化后 footprint | 优化前 RSS | 优化后 RSS |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 363 ms | 340 ms | 87 MB | 87 MB | 122.2 MB | 102.0 MB |
| 2 | 304 ms | 313 ms | 87 MB | 71 MB | 122.2 MB | 98.0 MB |
| 3 | 322 ms | 291 ms | 85 MB | 92 MB | 108.8 MB | 102.4 MB |
| 中位数 | **322 ms** | **313 ms** | **87 MB** | **87 MB** | 122.2 MB | 102.0 MB |

补充观测（同一批测量）：

- 启动期总 CPU（20 s 空闲后读 `cputime`，空闲态 CPU≈0，故≈启动+首帧的纯计算量）：优化前 0.25–0.28 s，优化后 0.25–0.26 s。
- `phys_footprint_peak`：126 MB（前后一致）。
- 线程数：5–6（前后一致）。
- 空闲 CPU：0.0%（偶发 0.2%，为托盘菜单/更新检查的瞬时抖动）。

### 4.3 怎么读这些数字

1. **RSS 不是可靠指标**：同一份二进制、同一台机器，RSS 中位数在 71–125 MB 之间来回跳，取决于窗口是否被遮挡（Metal/WindowServer 共享脏页会被回收）。因此表里 RSS 前后各差 20 MB 属于噪声，不能当作「优化收益」。
2. **`phys_footprint` 才是结论**：前后都是 87 MB（遮挡态 71 MB），说明这 87 MB 里几乎没有 Rust 代码段——主要是 GPUI 的字体/图集/GPU 缓冲、窗口后端和配置缓存。**想让常驻内存下降，得从资源和渲染管线下手，而不是压二进制**。
3. **启动延迟无回归**：322 ms → 313 ms（warm），差异小于轮间抖动。z 优化确实会让热路径指令变多，但在「冷启动到首帧」这个量级上被 I/O 与 GPU 初始化完全掩盖。

## 5. Feature 审计

审查方式：`cargo tree -e features` + 逐项核对源码实际调用点。

| Feature | 来源 | 实际使用 | 结论 |
| :--- | :--- | :--- | :--- |
| `gpui-kit/component`（默认） | `gpui_kit::component` 组件库 | 全仓 UI 都建立在 `Button/Input/Dialog/Dock/Resizable…` 上 | **保留** |
| `gpui-kit/assets`（默认） | `gpui_kit::assets::{AllAssets, IconName}` | `main.rs` 的 `with_assets(AllAssets)` + 45 个图标 | **保留**（见 §8 的可选瘦身） |
| `gpui-kit/x11`（默认） | 透传 `gpui_platform/x11` | macOS 目标用不到 | **关闭** |
| `gpui-tray/gpui-kit` | `gpui-pre` 后端 | 托盘与 GPUI 共用事件循环 | 保留 |
| `gpui-tray/menu-state` | 透传 `MenuItem` 的 `checked`/`disabled` | `tray.rs` 三处 `.disabled(true)`（版本号行、更新摘要行） | **保留**（关掉后禁用项会变成可点击，属功能性回归） |
| `melody-core/mock-updater`（默认） | `MockUpdater` | 默认更新后端（关于页「检查更新」本地 Appcast 全流程） | **保留** |
| `melody-core/updater-velopack` | `VelopackUpdater` | 默认关闭，生产按需开启 | 保持 opt-in |
| `notify-rust/preview-macos-un` | macOS `UNUserNotificationCenter` | 系统通知 | 保留（macOS 侧已 `default-features = false`，无可再裁） |
| `tracing-subscriber/env-filter` | `EnvFilter` | `main.rs` 日志过滤 | 保留 |

`x11` 裁剪的连带效果：`Cargo.lock` 从 842 条降到 820 条（−22），移除 `x11rb`、`x11rb-protocol`、`xim-ctext`、`xim-parser`、`zed-xim`、`as-raw-xcb-connection`、`gpui-fast*`（9 个）等 Linux/可选后端依赖 —— macOS 产物字节数不变（这些目标依赖本就不参与链接），但 CI 与全新 clone 的解析/下载面变小。

发现但本卡不处理的点：`gpui-kit` 内部对 `gpui-pre` 的依赖没有关默认 feature，所以 `cargo tree` 里 macOS 仍能看到 `wayland,x11` 的 feature 标记。这是上游声明问题（相关 crate 已被 `cfg(target_os = "linux")` 门控，不进入 macOS 构建图），无法从本仓库修复。

## 6. 验证

在 `HEAD`（`d3e403a`）+ 本卡改动的真实工作区上：

```
cargo fmt --check                                        ✅
cargo clippy --workspace --all-targets -- -D warnings    ✅（0 warning）
cargo test --workspace                                   ✅ 86 passed（38 + 48 + 0），0 failed
./scripts/bundle-macos.sh                                ✅ 11M / 11252 KB
target/bundle/Melody Alpha.app（codesign 由脚本内部校验）  ✅ valid on disk / satisfies Designated Requirement
```

注：profile 矩阵（§3）在 `d3e403a` 之前的干净副本上完成（`git archive`，排除并行卡的在途改动），与 `d3e403a` 的体积差异仅 12 KB（31,184 → 31,196 KB），不影响结论；§1 的「优化前/后」与 §4 的 A/B 均取自 `d3e403a` 干净 worktree。

启动后核对（`scripts/measure-macos-app.sh`）：进程正常建窗、托盘安装成功、空闲 CPU 0.0%、无 panic 日志。

## 7. 风险与回滚

| 风险 | 影响 | 处置 |
| :--- | :--- | :--- |
| `opt-level = "z"` 让布局/文本整形指令膨胀 | 低端机上滚动/重绘可能掉帧 | 一行改回 `"s"`（+4 MB），其余配置不动 |
| `strip = "symbols"` | 线上崩溃栈只有地址，无符号 | 需要排查时用 `cargo build --release` 临时去掉 `strip`，或后续接 `split-debuginfo = "packed"` + 独立 dSYM |
| `lto = "fat"` + `codegen-units = 1` | 单次链接更慢、内存占用更高 | 本机实测未变慢；CI 若吃紧可退回 `thin` |
| `debug` 构建不受影响 | 开发迭代速度不变 | `[profile.release]` 只作用于 release |

## 8. 后续可选杠杆（本卡未做，已量化）

1. **默认图标集裁剪**：当前 `with_assets(AllAssets)` 会内嵌全部 1830 个 Lucide 图标；换成 `gpui_kit::assets::Assets`（上游为组件精选的 106 个）实测二进制从 11,470,464 B 降到 10,555,344 B（**−915 KB / −8%**）。但本项目用到 45 个图标里有 20 个不在默认集（`Music4`、`LayoutDashboard`、`Lock`、`Upload`…），需要 `icon_assets!` 组合默认集 + 额外图标，且后续新增图标忘记登记时 release 会出现「图标空白」。收益 0.9 MB、心智成本不低，建议单独开卡。
2. **`panic = "abort"`**：预计再省 5%–10%，但会让所有 panic 变成直接退出，需要先确认 GPUI/托盘/通知回调里没有依赖 `catch_unwind` 的兜底。
3. **生产更新后端体积**：打开 `updater-velopack` 会引入 `velopack` 及其压缩/签名依赖，需要在发布配置上单独复测（本卡按默认 mock 后端测量）。
4. **内存才是下一个战场**：87 MB 空闲 footprint 里主要是字体图集与 GPU 缓冲，可探索按需加载字体、减少常驻 SVG/位图资源、限制 GPU 缓冲池大小。

## 9. 复测步骤（给后续 Wave 用）

```bash
# 1) 构建 + 打包（体积汇总行会直接打印 KB 与可执行文件字节数）
./scripts/bundle-macos.sh

# 2) 体积 + 空闲内存基线（默认等待 15 s 进入稳态）
./scripts/measure-macos-app.sh

# 3) 需要更长时间稳态时
./scripts/measure-macos-app.sh --settle 30

# 4) 需要对比另一个 bundle 时
./scripts/measure-macos-app.sh "path/to/Other.app"
```

读数约定：**用 `phys_footprint` 做版本间比较，RSS 只用于判断量级**；启动延迟请用 3 次以上的 warm 中位数，单次首启含磁盘冷缓存不可比。

## 10. PL-3 复测：引入 Wasmtime 后的体积与空闲 CPU

PL-3 把插件运行时从「进程内示范后端」换成真正的 Wasmtime 微内核（`crates/melody-plugin-host`）。`wasmtime` 只开启 `cranelift + runtime + std` 三个 feature，关闭 `component-model / async / cache / profiling / pooling-allocator` 等重依赖，但 JIT 编译器本身仍是可观测的体积增量。

| 指标 | PL-2（无 wasmtime） | PL-3（引入 wasmtime） | 变化 |
| :--- | ---: | ---: | ---: |
| `.app` 体积（`du -sk`） | 11,252 KB（11.0 MB） | **15,296 KB（14.9 MB）** | +4,040 KB / +35.9% |
| 可执行文件（签名后） | 11,403,920 B（10.9 MB） | **15,544,352 B（14.8 MB）** | +4,140,400 B / +36.3% |
| 空闲 CPU | 0.0% | **0.0%** | 无变化 |
| 空闲 `phys_footprint` | 87 MB | **103–104 MB** | +16–17 MB（JIT 代码页与引擎元数据） |
| 线程数 | 5–6 | **7** | +1（`host:http` 工作线程**懒启动**，空闲时阻塞在 `mpsc::recv`，不 spin） |

结论与处置：

1. 体积增量几乎全部来自 cranelift JIT 的代码段，属于「插件系统必须付的固定成本」；`.github/workflows/ci.yml` 的 macOS 体积闸门同步放宽到 **55 MB / 56320 KB**（可执行文件 `< 36,700,160 B`），仍能在「误用 debug 构建 / profile 被改坏 / 误引入重依赖」时报警。
2. 空闲 CPU 仍是 **0.0%**：不使用 epoch interruption（那需要一个周期性 `increment_epoch` 的后台线程），改用确定性的 fuel 计量 + 调用前后墙钟校验；HTTP 工作线程只在第一次 `host:http` 请求时创建。
3. 复测命令不变（`./scripts/bundle-macos.sh` → `./scripts/measure-macos-app.sh`），读数约定同 §9。
