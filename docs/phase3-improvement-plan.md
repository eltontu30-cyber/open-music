# Open Music 综合改善与 Phase 3 演进方案（Agent 执行规格书）

> **适用对象**：Open Music 开发与自动化编码 Agent（Flutter + Rust / `flutter_rust_bridge` v2）  
> **基准状态**：基于 `main` 分支 Phase 2 完成态（纯 Rust Scheme A 音频核、256 KiB Range 缓存、FTS5 曲库、多云盘 OAuth PKCE、隔离式 YouTube 插件及基础移动端锁屏控制）  
> **核心目标**：对标 YouTube Music / Spotify / Apple Music / Flacbox 等成熟手机流媒体播放器，重点落地**音量均衡、10 段 EQ（含声道平衡）、倍速不变调、自适应码率**四大音频与流媒体能力，同时补齐 P0/P1 移动端日常体验短板（含播放来源上下文记忆、WebDAV 配置备份、歌词时间偏移微调）与现有代码工程隐患。

## 0. 架构约束与不可违背原则

在实施本方案任何子任务时，必须遵守以下仓库既有红线：

1. **Scheme A 实时回调纯净化**：`crates/audio-engine/src/lib.rs` 中 `cpal` 音频输出回调**严禁**出现锁、内存分配、磁盘/网络 I/O 或重度 DSP 计算。所有新增 DSP（倍速、ReplayGain、EQ、声道平衡、软限幅、重采样）必须串联在**解码工作线程**中（位于 `Symphonia` 解码之后、无锁 `ringbuf` 之前）。
2. **零 OpenSSL / 无硬编码密钥**：全工作区 `reqwest` 保持 `rustls-tls`，不得引入 `native-tls` 或 `openssl`；新增音源认证不得在代码中硬编码 `client_secret`。
3. **MIT 协议纯净性**：仓库保持 MIT 开源协议，新增任何第三方 crate 或 Flutter 包必须为 MIT / Apache-2.0 / BSD 等宽松兼容协议，严禁引入 GPL / AGPL 组件。
4. **YouTube 模块隔离**：`crates/source-youtube` 保持在 Cargo feature `youtube-source` 之后，不反向耦合核心 crate。
5. **模型与迁移向后兼容**：SQLite 迁移必须幂等（支持从 Phase 2 旧库无损升级，避免清空用户已有音源与歌单）。

---

## 1. 升级后的 Scheme A 音频管线设计

解码工作线程内的标准处理链路顺序如下：

1. **流缓存读取与自适应码率路由**（`stream-cache` + 网络/音源策略层）
2. **Symphonia 解码** → 统一转换为交错 `f32` PCM 帧
3. **倍速不变调（Time-Stretching）** → `1.0x` 时零开销旁路（Bypass）
4. **音量均衡（ReplayGain / Loudness Normalization）** → 应用线性增益与防削波上限
5. **10 段参数均衡器（Biquad EQ）+ 声道平衡（L/R Balance）+ 后级软限幅（Soft Limiter）** → 原子/无锁系数热更新，防多频段拉升破音
6. **高质量重采样（`rubato` Sinc）** → 对齐目标输出设备采样率（原生匹配时旁路）
7. **无锁 `RingBuffer` → `cpal` 实时回调输出**

---

## 2. 核心重点能力设计（音质 DSP 与自适应码率）

### 2.1 音量均衡（ReplayGain / Loudness Normalization）

**解决痛点**：用户混合播放不同年代的无损 FLAC 专辑与 YouTube 音轨时响度差异显著，切歌易“炸耳”。

- **元数据扫描与存储（`crates/metadata-scanner`、`crates/storage-db`）**：
  - 扩展 `lofty` 扫描器，解析并归一化以下标签：
    - `REPLAYGAIN_TRACK_GAIN` / `REPLAYGAIN_TRACK_PEAK`
    - `REPLAYGAIN_ALBUM_GAIN` / `REPLAYGAIN_ALBUM_PEAK`
    - Opus 头部 `R128_TRACK_GAIN` / `R128_ALBUM_GAIN`（Q7.8 格式换算为 dB，参考基准统一对齐 `-14 LUFS`）
    - MP4/M4A `iTunNORM`
  - 在 `storage-db` 的 `tracks` 表新增字段：`rg_track_gain_db REAL`、`rg_track_peak REAL`、`rg_album_gain_db REAL`、`rg_album_peak REAL`。
- **无标签音源与 YouTube 兜底**：
  - `crates/source-youtube` 在解析视频/音频元数据时提取 `loudnessDb`，折算为对齐 `-14 LUFS` 的 `rg_track_gain_db` 写入曲目记录。
  - 对无任何响度标签的曲目，应用全局配置中的「无标签默认前置增益（Fallback Preamp，默认 `-4.0 dB`）」，后续支持后台可选 EBU R128 离线扫描回填。
- **增益计算与防削波（`crates/audio-engine`）**：
  - 支持三种模式：`Off` / `Track`（随机或歌单播放推荐）/ `Album`（按专辑顺序播放时保留曲目间动态对比）。
  - 线性增益公式：`gain_linear = 10f32.powf((gain_db + preamp_db) / 20.0)`。
  - 开启防削波（`prevent_clipping = true`）且存在有效 `peak > 0.0` 时，强制 `gain_linear = gain_linear.min(1.0 / peak)`。

### 2.2 10 段参数均衡器（Parametric EQ + 声道平衡 + Soft Limiter）

**解决痛点**：不同耳机/音箱频响及左右耳听感差异大，成熟流媒体与发烧播放器均提供多段 EQ、声道平衡与预设管理。

- **DSP 实现（`crates/audio-engine/src/dsp/eq.rs`）**：
  - 10 段标准 ISO 中心频点：`32 Hz`、`64 Hz`、`125 Hz`、`250 Hz`、`500 Hz`、`1 kHz`、`2 kHz`、`4 kHz`、`8 kHz`、`16 kHz`，单段增益范围 `-12.0 dB` 至 `+12.0 dB`。
  - 采用纯 Rust 双二阶 IIR 滤波器（Biquad Filter）级联：`32 Hz` 使用 Low-Shelf，`16 kHz` 使用 High-Shelf，中间 8 段使用 Peaking EQ（默认 Q 值 `1.41`），每个声道独立维护延迟状态 `(z1, z2)`，零 C 依赖。
  - **声道平衡（L/R Balance）**：支持 `balance: f32`（范围 `-1.0` 全左至 `+1.0` 全右，默认 `0.0` 居中），对立体声双通道平滑衰减另一声道电平（单声道音频自动旁路），解决耳机轻微偏音或单耳听力补偿需求。
  - **无爆音热更新**：在 `SharedControl` 中通过原子版本号（`AtomicU64`）与受保护的配置快照（或 `ArcSwap`）下发 EQ 与声道平衡参数；解码线程每帧检查版本号并平滑更新系数，拖动滑块无咔哒声。
  - **后级软限幅（Soft Limiter）**：在 EQ 与声道平衡之后执行 `preamp_db` 补偿与软削波限幅（对超过 `0.95` 的采样做平滑 `tanh` 压缩），避免多频段大幅提升导致数字破音。
- **预设与 UI（`crates/ffi-bridge`、`app/lib/`）**：
  - 内置预设：平坦（Flat）、低音增强、人声突出、流行、摇滚、古典、深夜模式，并支持自定义预设增删改查（持久化至 SQLite `app_settings` 表）。
  - 在 `NowPlayingPage` 顶部操作条与全局设置页提供 EQ 面板入口（含开关、总前置增益、10 段竖向滑块、**实时频响曲线预览**与**左右声道平衡滑块**）。

### 2.3 倍速播放（Playback Speed 0.5x – 2.0x，变速不变调）

**解决痛点**：满足乐器扒谱/练耳、长音频、Live 访谈与播客场景，且不能因改变采样率导致变调。

- **算法选型（`crates/audio-engine/src/dsp/tempo.rs`）**：
  - 禁止通过修改重采样比率实现倍速（会导致明显变调）。
  - 接入纯 Rust 变速不变调算法：优先采用轻量 **WSOLA / SOLA**（低 CPU、低功耗，适合移动端长期运行）或 `signalsmith-stretch`（更高音乐保真度）。
  - **无损直通旁路**：当 `(speed - 1.0).abs() < 1e-4` 时完全跳过 Time-Stretching 节点，确保标准播放零额外音质损耗与电量开销。
- **时间轴与锁屏同步（关键）**：
  - `PlaybackEvent::PositionUpdated.position_ms` 必须继续按**解码器消费的原始音频时间戳**上报，确保 1.5x / 2.0x 下进度条显示和 Seek 跳转完全准确。
  - 在 `app/lib/services/audio_handler.dart` 中将 `PlaybackState.speed` 与当前倍速实时同步，保证 iOS 锁屏与 Android 通知栏进度条按实际倍速推进。
- **交互入口**：在 `NowPlayingPage` 提供快捷倍速胶囊（`0.5x`、`0.75x`、`1.0x`、`1.25x`、`1.5x`、`2.0x` 及微调步进 `0.05x`），设置中可选「仅本曲生效」或「全局保持」。

### 2.4 自适应码率与移动流量治理（Adaptive Bitrate）

**核心原则**：不同音源的服务端能力不同，必须在路由层按音源类型分流实现，不能强行套用单一逻辑：

| 音源类型 | 服务端转码/多码率能力 | 自适应码率与弱网落地策略 |
| :--- | :--- | :--- |
| **YouTube（`source-youtube`）** | 原生提供多条不同码率音频流 | 按当前网络类型与实测吞吐率（EWMA）自动选档：Wi-Fi 选最高 Opus/M4A（~160–256 kbps），蜂窝标准选 ~128 kbps，弱网自动降档至 ~48–64 kbps Opus；播放中若连续缓冲超时，触发重新解析低码率流并自动 Seek 至当前 `position_ms` 无缝续播。 |
| **自托管服务（规划接入 OpenSubsonic / Navidrome / Jellyfin）** | 支持服务端实时转码 | 根据网络档位动态拼接转码参数（如 Wi-Fi 直通原片 FLAC；蜂窝标准传 `maxBitRate=256&format=opus`；省流模式传 `maxBitRate=128&format=opus`），彻底解决无损曲库在蜂窝网络下的流量与卡顿问题。 |
| **静态云盘（WebDAV / GDrive / OneDrive / Dropbox / S3）** | 仅支持原文件 Range 拉取，无转码 | 采用**网络感知 + 弹性缓冲治理**：监测 Range 下载吞吐率，弱网下调低预取并发、提高起播缓冲水位；支持「优先播放本地离线缓存」、「蜂窝网络下跳过或提醒大体积 Hi-Res（如 >50 MB）」、「仅 Wi-Fi 预取下一首与扫描元数据」。 |

- **网络状态桥接**：Flutter 侧引入网络状态监听（Wi-Fi / Cellular / Offline），通过 FFI 同步至 Rust `NetworkPolicy` 状态机，驱动上述自动选档与预取策略。

---

## 3. P0 级高优功能缺失（手机云端串流日常刚需）

### 3.1 离线缓存管理与显式“离线下载（Pin）”

- **现状缺口**：`crates/storage-db` 已有 `cache_entries` 表，`crates/stream-cache` 已有分块缓存，但 `crates/ffi-bridge/src/api.rs` 与 Flutter 前端均未暴露缓存容量上限、LRU 淘汰触发、空间统计及显式离线固定（Pin）能力。
- **改造方案**：
  - `cache_entries` 表新增 `is_pinned INTEGER NOT NULL DEFAULT 0` 与 `pinned_at TEXT`。
  - 实现 `CacheManager`（位于 `stream-cache` 或 `ffi-bridge`）：
    - 支持设置非固定缓存上限（默认 `2 GiB`，用户可在 `512 MiB` – `20 GiB` 间配置），写入新分块或切歌时异步执行 **LRU 淘汰**，淘汰时严格跳过 `is_pinned = 1` 及当前正在播放的曲目。
    - 提供单曲、专辑、歌单级别的「下载离线（Pin）」与「取消离线（Unpin）」队列任务，复用 `ChunkedStreamCache` 顺序拉满全部分块并标记 `is_complete = 1, is_pinned = 1`，通过进度流回调 UI。
    - 暴露 `get_cache_stats()`、`clear_unpinned_cache()`、`pin_track(track_id)`、`unpin_track(track_id)` FFI 接口。

### 3.2 队列快捷操作与播放上下文记忆（断点续播持久化）

- **现状缺口**：`app/lib/widgets/ag_components.dart` 的 `showTrackActionSheet` 只有“立即播放”和“添加到歌单”，缺少“下一首播放”与“添加到队列”；且 App 被系统杀后台重启后队列、来源上下文与播放进度全部丢失。
- **改造方案**：
  - 在 `crates/ffi-bridge` 的 `PlaybackQueue` 与 `api.rs` 新增：`play_next(track_id)`（插入到 `current_index + 1`）、`enqueue_track(track_id)` / `enqueue_tracks(track_ids)`（追加到队尾）、`remove_from_queue(index)`、`clear_queue()`。
  - 在 `app/lib/widgets/ag_components.dart` 的单曲菜单补齐「下一首播放」与「添加到播放队列」入口。
  - 在 `storage-db` 新增 `playback_session`（单行持久化 `current_track_id`、`current_index`、`position_ms`、`shuffle`、`repeat_mode`、`speed`、**`context_type`（`album`/`playlist`/`artist`/`folder`/`library`）、`context_id`、`context_label`**、`updated_at`）与 `playback_queue_items`（`position`、`track_id`）。
  - 队列变更时立即落盘，播放进度每 5 秒以及在 `Pause` / `Stop` / App 进入后台生命周期时防抖落盘；冷启动 `init_app` 后自动恢复队列与停顿位置（保持暂停态），并支持从播放页或首页一键跳回当初发起播放的歌单、专辑或文件夹。

### 3.3 全局设置页（Settings）、流量保护与配置备份到 WebDAV

- **现状缺口**：`app/lib/main.dart` 路由表仅包含 `/home`、`/library`、`/sources`、`/search`、`/playlists`、`/now-playing`，缺少统一设置入口与跨设备配置同步/备份手段。
- **改造方案**：
  - 新增 `app/lib/views/settings_view.dart` 与 `/settings` 路由（在首页右上角或底部/侧边栏提供入口），并在 `storage-db` 新增通用键值表 `app_settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at TEXT NOT NULL)`。
  - 设置页分组：
    1. **音频与音效**：ReplayGain 模式与前置增益、10 段 EQ 与声道平衡入口、倍速默认策略、重采样质量（Sinc 高质量 / 省电模式）、无缝播放开关。
    2. **网络与自适应码率**：Wi-Fi 音质档位、蜂窝网络音质档位、仅 Wi-Fi 扫描远程元数据、仅 Wi-Fi 预取下一首、蜂窝播放大体积 Hi-Res 提示。
    3. **存储与离线缓存**：已用缓存 / 离线固定空间可视化进度条、缓存上限滑块、一键清理非固定缓存、已离线曲目管理入口。
    4. **配置备份与恢复（本地文件 / WebDAV）**：支持将 `app_settings`（EQ 预设、音质/流量偏好）、自定义歌单与非敏感音源结构导出为 JSON 文件或一键备份/恢复到已配置的 WebDAV（**默认不导出明文 OAuth/S3 密钥**，防止云端泄露），解决 iOS / Android / Windows / macOS 四端换机重配痛点。

### 3.4 无缝播放（Gapless Playback）与下一首预热

- **现状缺口**：`crates/audio-engine` 每次切歌均在曲终后才打开新流、探测封装与初始化解码器，导致古典、Live 与概念专辑曲目间存在明显静默停顿。
- **改造方案**：
  - 当当前曲目剩余时长 `<= 15s` 且队列存在下一首曲目时，后台提前创建下一首的 `ChunkedStreamCache` 并预取前 `2–3` 个分块（512–768 KiB），同时预探测格式并实例化下一首的 `Symphonia` 解码器。
  - 若下一首采样率与声道数一致（或经 `rubato` 对齐到同一输出流格式），在当前曲目 EOF 后**不销毁 `cpal` 输出流**，直接将下一首解码后的 PCM 帧无缝写入同一个 `RingBuffer`，并触发 `TrackChanged` 事件。

---

## 4. P1 级成熟流媒体体验补齐

### 4.1 同步歌词系统（内嵌标签 + `.lrc` + 时间偏移微调）

- **扫描与解析**：在 `metadata-scanner` 读取音频内嵌 `USLT` / `LYRICS` 标签；对 `FileSystemSource` 支持按需检查同目录同名 `.lrc` 文件并解析 `[mm:ss.xx]` 时间轴（支持同时间戳双语/翻译行识别），结果缓存在 `storage-db` 新增的 `track_lyrics (track_id PRIMARY KEY, is_synced, content, source, offset_ms, updated_at)` 表中。
- **交互展示与微调**：在 `NowPlayingPage` 底部面板（现有「接下来播放 / 无损链路」旁）新增「歌词」Tab，支持随 `position_ms` 与倍速自动高亮滚动、点击任意歌词行 Seek 跳转、**歌词时间偏移微调（`±0.5s` 步进，按曲目持久化至 `offset_ms`）**以及双语翻译行独立开关。

### 4.2 “我喜欢（收藏）”与播放历史/统计体系

- **数据层（`storage-db`）**：
  - `tracks` 表新增 `is_favorite INTEGER NOT NULL DEFAULT 0`、`play_count INTEGER NOT NULL DEFAULT 0`、`last_played_at TEXT`。
  - 新增 `play_history (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id TEXT NOT NULL, played_at TEXT NOT NULL, duration_listened_ms INTEGER)`，在单曲播放超过 30 秒（或超过总时长 50%）时记录一次有效播放。
- **首页动态化（`app/lib/views/home_view.dart`）**：
  - 在 `HomeView` 顶部新增「继续收听（含来源上下文跳转的断点续播卡片）」、「最近播放」、「我喜欢的音乐」和「最常收听」模块，取代目前纯静态的曲库陈列；在 `NowPlayingPage` 和单曲行增加红心收藏按钮。

### 4.3 睡眠定时（Sleep Timer）与淡入淡出（Crossfade）

- **睡眠定时**：在 `NowPlayingPage` 与设置页提供 `15 / 30 / 45 / 60 分钟`、「当前曲目播完后停止」和自定义分钟数；最后 5 秒自动线性淡出音量后触发 `Pause`。
- **淡入淡出（Crossfade，可选开关）**：复用无缝播放的双解码器预热机制，提供 `0s（关闭）~ 12s` 淡入淡出滑块（开启 Gapless 专辑连播时自动退让，避免破坏无缝专辑）。

### 4.4 投屏与车载生态

- **Android 投屏**：补齐 Android 端 `supportsRoutePicker` 能力，优先支持系统 MediaRouter 蓝牙/外设路由切换，并规划接入 **Chromecast / DLNA**（向局域网接收端推送本地 HTTP 代理流或已签名的 Range 流）。
- **车载集成**：基于现有 `audio_service` 媒体浏览器树（`getChildren` / `getMediaItem`），按「最近播放 / 我喜欢 / 歌单 / 专辑」暴露标准目录结构，分别适配 **Android Auto** 与 **iOS CarPlay**。

---

## 5. 针对现有代码的具体工程改善建议（可独立立项修复）

以下 4 项均直接对应当前代码库已定位的具体实现缺陷，建议高优修复：

### 5.1 调优弱网 Range 重试退避窗口（`crates/stream-cache/src/lib.rs`）

- **现状问题**：当前 `MAX_RANGE_RETRIES = 3`、`RETRY_BASE_DELAY_MS = 20`，退避序列为 `20ms -> 40ms -> 80ms`，总重试窗口仅约 **140 ms**。在真实移动网络（切 5G/Wi-Fi、进电梯、过隧道）中，1–5 秒的网络闪断会瞬间耗尽重试并报播放失败。
- **修改方案**：
  - 将生产环境默认重试配置调整为 `MAX_RANGE_RETRIES = 5`，采用带随机抖动（Jitter ±20%）的指数退避：`250ms -> 600ms -> 1.5s -> 3.0s -> 5.0s`（总窗口 ~10 秒），单元测试通过注入可配置 `RetryPolicy` 保持毫秒级快速执行。
  - 当因 `Offline` 暂停拉流后，监听网络恢复事件自动重新触发当前 chunk 拉取并从 `Buffering` 恢复 `Playing`。

### 5.2 升级音频引擎重采样算法（`crates/audio-engine/src/lib.rs`）

- **现状问题**：`crates/audio-engine/src/lib.rs` 约第 660 行仍使用 Phase 1 基线的**线性重采样（linear resampling）**。在将 96 kHz / 192 kHz Hi-Res 音频重采样到 48 kHz 手机声卡或蓝牙耳机时，线性插值会产生明显的频谱混叠失真，削弱“无损核心”定位。
- **修改方案**：
  - 引入 `rubato`（Sinc 高质量异步/同步重采样，纯 Rust）替代线性插值，并在配置中提供「高质量 Sinc（默认）」与「低功耗快速重采样」两档。
  - 当音频采样率与硬件默认流采样率一致时直接旁路重采样；桌面端/外接 USB DAC 场景下优先尝试按曲目原生采样率打开 `cpal` 输出流。

### 5.3 补全 Android 音频焦点与闪避（`app/lib/services/system_audio_bridge.dart` & `MainActivity.kt`）

- **现状问题**：`system_audio_bridge.dart` 第 265–277 行中，iOS 已完整注册 `onInterruptionBegan`、`onInterruptionEnded`、`onRouteUnavailable`、`onMediaServicesReset` 四个生命周期回调，但 **Android 仅注册了 `onRouteUnavailable`（拔耳机暂停）**，缺少系统级音频焦点管理。
- **修改方案**：
  - 在 Android 原生 `MainActivity.kt`（通道 `dev.openmusic.openMusic/android_native`）接入 `AudioManager.requestAudioFocus`（Android 8.0+ 使用 `AudioFocusRequest`）。
  - 映射标准焦点事件至 Flutter：
    - `AUDIOFOCUS_LOSS` → 触发暂停且不自动恢复；
    - `AUDIOFOCUS_LOSS_TRANSIENT`（来电/语音消息）→ 触发 `onInterruptionBegan` 暂停，焦点回归时 `onInterruptionEnded(true)` 自动续播；
    - `AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK`（导航播报）→ 触发临时音量闪避（如压低至 25%），播报结束后平滑恢复。

### 5.4 优先扩展自托管媒体服务音源（OpenSubsonic / Navidrome / Jellyfin）

- **战略原因**：相比公有云盘（GDrive / OneDrive / Dropbox / S3），OpenSubsonic / Navidrome / Jellyfin 不仅覆盖大量私有音乐库用户，还能原生支持**服务端实时转码（自适应码率）、服务端歌词、服务端红心同步与歌单双向同步**，是本 App 区别于 YouTube Music 的核心护城河。
- **架构落地**：新增 `crates/source-subsonic`（复用 `CatalogSource` 或扩展 `StreamingCatalogSource` trait），通过 `rest/stream` 端点配合 `maxBitRate` + `format=opus` 参数无缝接入 2.4 节的自适应码率路由。

---

## 6. 数据库迁移与 FFI 契约扩展清单

### 6.1 SQLite 增量迁移草案（`crates/storage-db/src/lib.rs`）

```sql
-- 1. tracks 表新增 ReplayGain、收藏与播放统计列（迁移时按 PRAGMA table_info 幂等补列）
ALTER TABLE tracks ADD COLUMN rg_track_gain_db REAL;
ALTER TABLE tracks ADD COLUMN rg_track_peak REAL;
ALTER TABLE tracks ADD COLUMN rg_album_gain_db REAL;
ALTER TABLE tracks ADD COLUMN rg_album_peak REAL;
ALTER TABLE tracks ADD COLUMN is_favorite INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tracks ADD COLUMN play_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tracks ADD COLUMN last_played_at TEXT;

-- 2. cache_entries 表新增离线固定标记
ALTER TABLE cache_entries ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE cache_entries ADD COLUMN pinned_at TEXT;

-- 3. 全局配置表（EQ、声道平衡、ReplayGain、倍速、码率策略、缓存上限）
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 4. 播放状态、来源上下文记忆与队列断点续播表
CREATE TABLE IF NOT EXISTS playback_session (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    current_track_id TEXT,
    current_index INTEGER,
    position_ms INTEGER NOT NULL DEFAULT 0,
    shuffle INTEGER NOT NULL DEFAULT 0,
    repeat_mode TEXT NOT NULL DEFAULT 'off',
    speed REAL NOT NULL DEFAULT 1.0,
    context_type TEXT,
    context_id TEXT,
    context_label TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS playback_queue_items (
    position INTEGER PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE
);

-- 5. 播放历史与歌词缓存表（含每曲时间偏移微调）
CREATE TABLE IF NOT EXISTS play_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    played_at TEXT NOT NULL,
    duration_listened_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_play_history_played_at ON play_history(played_at DESC);

CREATE TABLE IF NOT EXISTS track_lyrics (
    track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    is_synced INTEGER NOT NULL DEFAULT 0,
    content TEXT NOT NULL,
    source TEXT NOT NULL,
    offset_ms INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
```

### 6.2 新增 FFI 接口清单（`crates/ffi-bridge/src/api.rs`）

- **音频 DSP 控制**：
  - `set_replay_gain_config(mode: ReplayGainModeDto, preamp_db: f32, fallback_preamp_db: f32, prevent_clipping: bool)`
  - `set_equalizer_config(enabled: bool, preamp_db: f32, bands_db: Vec<f32>, balance: f32)`
  - `set_playback_speed(speed: f32)`
  - `set_audio_dsp_options(gapless: bool, crossfade_ms: u32, high_quality_resampler: bool)`
- **网络与自适应码率**：
  - `update_network_state(state: NetworkStateDto)`（`Wifi` / `Cellular` / `Offline`）
  - `set_streaming_quality_policy(wifi_quality: QualityTierDto, cellular_quality: QualityTierDto, wifi_only_prefetch: bool)`
- **队列与上下文续播**：
  - `play_next(track_id: String)`、`enqueue_tracks(track_ids: Vec<String>)`、`remove_queue_item(index: u32)`、`clear_queue()`、`set_playback_context(context_type: String, context_id: String, context_label: String)`、`restore_playback_session()`
- **缓存、离线下载与配置备份**：
  - `get_cache_stats()`、`set_cache_quota_bytes(bytes: u64)`、`clear_unpinned_cache()`、`pin_track(track_id: String)`、`unpin_track(track_id: String)`
  - `export_app_backup_json()`、`import_app_backup_json(payload: String)`、`backup_config_to_webdav(source_id: String, remote_path: String)`、`restore_config_from_webdav(source_id: String, remote_path: String)`
- **互动与歌词**：
  - `toggle_favorite(track_id: String)`、`list_favorites(limit: u32, offset: u32)`、`list_recent_history(limit: u32)`、`get_track_lyrics(track_id: String)`、`set_track_lyrics_offset(track_id: String, offset_ms: i32)`

---

## 7. 分阶段实施路线与验收标准

| 阶段 | 目标与交付内容 | 核心验收标准（QA Pass Line） |
| :--- | :--- | :--- |
| **Phase 3A：DSP 内核与播放基础补齐** | 1. ReplayGain 扫描与增益/防削波<br>2. 10 段 Biquad EQ + 声道平衡 + 软限幅 + 预设与频响曲线<br>3. 倍速不变调（`1.0x` 旁路）与锁屏倍速同步<br>4. `rubato` Sinc 重采样替换线性重采样<br>5. 下一首播放 / 加入队尾 + 队列与来源上下文断点续播 | - `audio-engine` 单测覆盖 EQ 频响、声道平衡、防削波极限（无 `|sample| > 1.0`）、倍速时间轴一致性与 `1.0x` 零修改直通<br>- 拖动 EQ / 声道平衡与切倍速过程 0 爆音、0 死锁<br>- 强杀 App 重启后完整恢复队列、来源上下文与播放进度 |
| **Phase 3B：自适应码率、弱网与设置中心** | 1. 升级 `stream-cache` 长退避重试 + 断网恢复自动续播<br>2. YouTube 多码率自适应切换 + 静态云盘网络策略<br>3. 离线下载（Pin）与缓存配额 LRU 淘汰<br>4. 全局设置页（`settings_view.dart`）与配置备份（本地 JSON / WebDAV）<br>5. 补全 Android `AudioFocus` 焦点与闪避 | - 弱网压测模拟 3 秒完全断网后恢复，自动续播成功且缓存零损坏<br>- 切换蜂窝网络时 YouTube 自动降档且不触发非预期 Hi-Res 预取<br>- 超出缓存上限自动淘汰最旧非固定缓存且保留所有 `is_pinned = 1` 曲目<br>- 配置备份导出不含明文敏感密钥，恢复后 EQ 预设与歌单完整还原<br>- Android 导航播报正常 Ducking、来电自动暂停与恢复 |
| **Phase 3C：无缝播放、生态与高阶体验** | 1. Gapless 无缝播放 + 下一首预热 + 可选 Crossfade<br>2. 接入 `source-subsonic`（OpenSubsonic / Navidrome / Jellyfin 服务端转码）<br>3. 同步歌词（内嵌 + `.lrc` + 时间偏移微调 + 双语开关）、红心收藏、播放历史与动态首页、睡眠定时<br>4. Android 投屏与 CarPlay / Android Auto 媒体目录 | - 连续专辑曲目切换无缝隙（`cpal` 流不重建）<br>- Subsonic/Navidrome 蜂窝网络下成功拉取 Opus 转码流<br>- `.lrc` 歌词随倍速、Seek 与 `offset_ms` 微调精准同步<br>- `cargo test --workspace` 与 `flutter test` 全量通过 |
