# ASR Timeout And Recording Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `executing-plans` to implement this plan task by task. Steps use checkbox syntax for tracking. This document authorizes planning only; implementation starts after the user requests execution.

**Goal:** 修复识别阶段的后端自锁；发生超时或 Engine 不可用时，松开 Option 仍能停止采集；恢复完成后下一轮录音可正常识别。

**Architecture:** 保留现有 Tauri + core + backend 分层。后端共享状态通过短锁取快照；停止采集先于获取 Engine；后台探测和后端恢复在 Engine 锁外执行。恢复未完成时拒绝开始新录音，使用会话 epoch 防止旧任务修改新会话。

**Tech Stack:** Rust 2021、标准库 Mutex/Arc/原子变量、cpal、whisper-rs、Tauri 2、现有 Rust 单元测试及 WAV 集成测试。

**Spec:** 本文“修复目标与约束”和“验收矩阵”；依据本轮代码诊断与临时调试程序的复现结果。

## 执行状态（2026-10-22）

- [x] Task 1：修复模型路径绑定自锁，补充 500ms 回归；排查并修正同类嵌套锁。
- [x] Task 3 / Task 2：epoch 条件转换、输入先关闭、200ms Engine 预算、恢复期间拒绝 Begin；旧回调与 UI 事件隔离。
- [x] Task 4：Engine 锁外探测与恢复；配置代次阻止旧端点探测污染新后端；本地 final 固定适配器，恢复时替换并退役旧适配器。
- [x] Task 5 自动回归：Engine 忙时停止及恢复后下一轮 Release、旧结果和 watchdog、真实 manager 两轮 WAV、CI 集成与流程文档。
- [x] Task 6 现状测试：固定累计 320ms / 连续 80ms 的碎片输入行为；生产 VAD 保持不变。
- [ ] Task 5 macOS 实机验收：热键、系统麦克风指示及各配置连续录音。自动运行中的既有真实麦克风启动测试发生阻塞，后续自动测试显式跳过该单项。
- [ ] Task 6 声学验证：缺少真实、来源明确的咳嗽和短句样本，未修改过滤策略。

以下任务明细保留原验收清单，自动结果见本文末尾执行记录；未验证的实机项目不视为完成。

## 基线与证据

- 分支：`cursor/streaming-m1-5-rolling-whisper-cf2e`。
- 基线提交：`9e8cdd2e50e43754d66d3688b4fca366d1843718`。
- `crates/backend/src/manager.rs:548–549`：Rust 2021 的 `if let` 临时锁仍有效，分支体再次获取同一把 Mutex，自锁发生在 Whisper 推理之前。
- `apps/desktop/src-tauri/src/lib.rs:1409–1412`：后台轮询持有 Engine，再等待已卡住的 BackendManager，扩大阻塞范围。
- `apps/desktop/src-tauri/src/lib.rs:257,444`：开始可以绕过 Engine，停止却无限等待 Engine；第二次停止的 watchdog 还未启动。
- 合成碎片声音累计有声 320ms、最长连续 80ms，被判定为 `saw_speech=true`，进入最终识别。
- 调试程序在 CPU 路径设置真实 20 秒预算后，最终任务等待 26 秒仍未返回；超时复位后下一次开始成功、停止不返回，最终 `Recording / capture_running=true`。
- 没有用户原始咳嗽 WAV；以上不是对真人咳嗽声学特征的复现。PR #15 的来源判断依据本地 Git 记录，未读取 private PR 的线上讨论。

## 修复目标与约束

- [ ] 正常语音经真实 BackendManager 进入 Whisper 并返回，不在模型路径绑定阶段卡住。
- [ ] 识别卡住时，Release 和界面停止命令都不无限等待 Engine。
- [ ] Release 先关闭采集入口，之后再准备最终识别；异常结束不粘贴、不记录为成功。
- [ ] 恢复完成后允许下一次开始；恢复未完成时明确提示“识别服务正在恢复，请稍后再试”，不开启麦克风。
- [ ] 保持按住说话模式的 Press/Release 语义，以及切换模式的再次 Press 停止语义。
- [ ] 保留 20 秒推理预算和约 25 秒的外层兜底，分别标明覆盖范围；不承诺线程或原生推理能被强制终止。
- [ ] Engine 获取预算沿用 200ms；锁竞争测试允许 500ms 调度余量。该预算不等于整个 OS 音频设备调用的硬实时保证。
- [ ] 每个失效会话最多一个恢复任务；恢复未完成时不重复创建录音、识别或恢复线程。
- [ ] 第一阶段保持现有 VAD 配置值；VAD 策略调整单独评估、单独提交。
- [ ] 不新增依赖、不改变设置文件格式；保持 Rust 2021 / 项目声明的 Rust 1.85 最低版本。

## 方案选择

| 方案 | 收益 | 局限 | 决策 |
| --- | --- | --- | --- |
| 仅修复 `fetch_model` 重复加锁 | 改动最小，消除已证实的首个死锁 | 其他阻塞仍可能使停止操作不可用 | 作为任务 1，不能单独作为完整修复验收 |
| 修锁、停止先行、恢复期间拒绝新开始 | 保留现有分层，明确录音与恢复边界，避免采集无法处理的音频 | Engine 持续不可用时只能停止并提示繁忙 | **推荐，第一阶段交付** |
| 推理迁移到独立进程 | 可重启进程以回收永久卡住的推理和资源 | 涉及 IPC、模型生命周期和部署结构 | 本次不实施，只有原生推理仍反复永久阻塞时再立项 |

## Review Focus

1. 真实本地后端的路径绑定不能被 scripted backend 测试绕过：任务 1、5 验证。
2. 第二次录音必须覆盖完整 Press → Release，且旧任务尚未解阻：任务 2、5 验证。
3. 旧 watchdog、进度回调和迟到结果不能重置、显示或提交到新会话：任务 3、5 验证。
4. 远程后端探测慢或 BackendManager 锁被占用时，停止录音仍可执行，恢复音频仍只写历史：任务 4、5 验证。
5. 咳嗽、碎片声音与正常短句必须分别评估；不能靠删除短句解决咳嗽问题：任务 6 验证。

## 文件职责

| 文件 | 计划修改 |
| --- | --- |
| `crates/backend/src/manager.rs` | 模型路径绑定改为显式快照；真实路径绑定的回归测试 |
| `crates/audio/src/lib.rs` | 在现有 CaptureView 增加关闭采集入口的方法，供停止路径使用；音频测试 |
| `crates/core/src/lib.rs` | 带 epoch 条件的会话转换；停止失败的结束结果；拆出后台探测任务和恢复的 Engine 元数据清理；核心回归测试 |
| `apps/desktop/src-tauri/src/lib.rs` | 先停采集再限时取 Engine；移除延迟启动；watchdog 按会话工作；锁外探测及恢复 |
| `crates/backend/tests/manager_transcribe_wav.rs`（新建） | 经真实 BackendManager 的模型获取与 WAV 识别集成测试 |
| `.github/workflows/ci.yml` | 复用现有 tiny 模型下载，将 manager 集成测试加入现有 whisper job |
| `docs/streaming/CURRENT_PIPELINE.md` | 记录恢复期间的行为、停止预算和超时边界 |
| `crates/audio/src/pcm.rs` | 仅任务 6 经声学评估后修改 VAD 决策 |
| `eval/fixtures/`、`eval/fixtures/README.md` | 后续有来源明确的真实咳嗽、短句样本时加入，并注明用途 |

## Task 1: 消除 BackendManager 自锁

**Files:** `crates/backend/src/manager.rs` 内 `fetch_model` 和 `mod tests`。

**接口与实现：** 将已经验证的模型路径写入提取为私有 `bind_whisper_path(&self, path: &Path)`，由 `fetch_model` 调用。测试这个生产辅助方法，避免单元测试下载大模型。

- [ ] 先提取现有路径绑定逻辑，保持其行为，增加通道超时测试 `bind_whisper_path_returns_without_relocking_manager`。在线程中调用，接收端 `recv_timeout(Duration::from_millis(500))`，原实现应失败；失败不得无期限 join 该线程。
- [ ] 将辅助方法改为一次获取快照，退出锁作用域后再处理路径槽：

```rust
fn bind_whisper_path(&self, path: &Path) {
    let (cell, live) = {
        let guard = self.lock();
        (guard.whisper_path.clone(), guard.dictation_live)
    };
    if let Some(cell) = cell {
        let mut slot = cell.lock().unwrap_or_else(|err| err.into_inner());
        let frozen = live && slot.as_ref().is_some_and(|current| current != path);
        if !frozen {
            *slot = Some(path.to_path_buf());
        }
    }
}
```

- [ ] `fetch_model` 用 `self.bind_whisper_path(&path)` 替换原 548–555 行，保持模型校验和错误传播。
- [ ] 覆盖四种状态：未绑定可绑定；会话中相同路径可复用；会话中不同路径保持旧值；会话结束后允许更新。完成后确认 `manager.statuses(None)` 仍可返回。
- [ ] 搜索该文件中同一表达式、`if let`、`match` 内多次 `self.lock()`；对实际同时持锁的位置逐一验证并采用相同短锁模式，避免仅凭文本匹配做批量替换。
- [ ] 执行 `cargo test -p smartvoice-backend manager::tests -- --nocapture`，保留失败先于修复的结果。

**交付：** `fix(backend): release manager guard before binding whisper path`。

## Task 2: 停止采集先行，Engine 不可用时明确结束

**Files:** `crates/audio/src/lib.rs`、`crates/core/src/lib.rs`、`apps/desktop/src-tauri/src/lib.rs`。

**接口与行为：**

- 本任务依赖任务 3 的会话认领和恢复标记，执行时先完成任务 3。
- 在现有 `CaptureView` 增加 `pub fn release_input(&self)`，仅对共享的 `running` 执行 `store(false, Ordering::SeqCst)`；AppState 保存该 view。它停止接收 PCM，不代表已经完成 OS stream 的销毁。
- core 提供 `pub fn stop_without_engine_lock(control: &SessionControl, capture: &Mutex<AudioCapture>, expected_epoch: u64) -> Result<DictationOutcome, CoreError>`。它只处理本会话的失败结束，不调用 BackendManager；返回空文本、`injected=false` 和繁忙提示，不插入成功历史。
- 正常停止调用任务 3 的 `begin_release_for` / 现有 `draft_joined`。拿不到 Engine 的失败分支调用上述结束函数，失效本轮 epoch，清理 stream、清空本轮 PCM 并回到 Idle；保留恢复标记，直到任务 4 的后端恢复和元数据清理完成，不允许新 Begin。

- [ ] 先写失败测试：另一线程持有 Engine，当前会话正在录音；触发停止，500ms 内必须观察到 `capture.is_running()==false`，停止操作不能等待持锁线程解阻。
- [ ] 在 `finish_locked` 获取 Engine 之前调用任务 3 的 `claim_release`，原子认领 Recording 会话、转为 Transcribing 并关闭采集入口；未认领成功的重复 Release 直接返回，不得关闭其他 epoch 的输入。
- [ ] 用 `try_lock_for("finish-release", Duration::from_millis(200))` 替换无限 `lock_traced`。成功走正常流程；失败走 `stop_without_engine_lock` 并发布结束结果。
- [ ] 同步修改 `begin_locked`：恢复中或等待 Engine 超过 200ms 时，返回繁忙提示，不调用 `begin_without_engine_lock`，不打开采集。
- [ ] 移除桌面端 `spawn_begin_retry` 及调用。更新依赖旧行为的测试：Engine 持续不可用时期待繁忙且采集关闭；恢复完成后期待下一轮开始成功。
- [ ] 检查 `stop_detailed` 对 capture 内部锁的等待：关闭入口始终先执行；OS stream 继续沿用当前异步 drop。若 capture 清理也延迟，状态保持不可开始，不能报告“设备已释放”或启动新采集。
- [ ] 对 `push_f32` 在获得 pipe 锁后再次检查 `running`，确保已排队的回调在关闭入口后不继续追加样本；检查 CoreAudio 回调与下一次 start 的 stream/pipe 归属。
- [ ] 同时覆盖 UI `finish_dictation` 和热键 Finish，两者必须调用相同生产停止路径。
- [ ] 执行 `cargo test -p smartvoice-audio`、`cargo test -p smartvoice-core`、`cargo check -p smartvoice-desktop --lib`。

**交付：** `fix(dictation): stop capture before waiting for engine`。

## Task 3: watchdog 与结果提交绑定到同一会话

**Files:** `crates/core/src/lib.rs` 的 `SessionControl`、`reset_abandoned_session`、`begin_final`；桌面端 `spawn_final_watch`、`finish_locked` 和下载回调。

**接口与不变量：** epoch 在成功开始一轮录音时分配，Release、final、watchdog、进度回调、提交都使用该值；进入 final 不重新分配。超时或异常结束使该值失效。phase、live、epoch 以及内部恢复标记的条件转换由同一个短锁保护，避免“检查后再修改”的竞争。对外保留现有 DictationPhase 枚举，不增加设置项。

建议核心接口：

```rust
// 仅当前 Recording 可认领。在同一控制临界区转 Transcribing，并将输入标记关闭。
pub fn claim_release(&self, capture: &smartvoice_audio::CaptureView) -> Option<u64>;

pub fn reset_abandoned_session_for(
    control: &SessionControl,
    expected_epoch: u64,
) -> Option<AbandonedSession>;

// 接受已认领的 Transcribing 会话，执行现有门控/快照逻辑。
pub fn begin_release_for(&mut self, expected_epoch: u64) -> Result<ReleaseStep, CoreError>;
```

仅当前 epoch 的 Transcribing/Downloading 会话可被该函数重置；已经完成、正在录制新会话或 epoch 不匹配时返回 None。

- [ ] 先增加测试：A 的 watchdog 在 B 开始后触发，返回 None，B 的 phase/live/epoch/采集状态全部保持。
- [ ] 增加 `SessionControl` 条件转换操作，把 epoch、phase、live 的检查与更新放在一个临界区；`claim_release` 只允许额外关闭输入的原子标记，不在该临界区调用音频设备、BackendManager、事件 listener 或磁盘操作。
- [ ] 在本任务定义 `CaptureView::release_input`，其函数体与现有 `AudioCapture::release_input` 一致。由任务 2 接入桌面停止路径，不在共享 view 上发起未经 epoch 认领的延迟停止。
- [ ] 将现有 `begin_release` 保留为同步调用方的包装；桌面使用 `begin_release_for`，接受已认领的 Transcribing，并在工作前验证 expected_epoch。测试覆盖“认领后超时、准备步骤晚到”，过期准备不能访问新会话采集数据。
- [ ] 在 Release 已认领会话、关闭采集入口之后启动外层 watchdog，覆盖后续 Engine 获取和 final 准备阶段；当前会话不是 Recording 时不启动。
- [ ] watchdog 捕获不可变 `expected_epoch`。超时时先条件失效本会话并标记恢复中，再发 UI；恢复完成前 Begin 必须被拒绝。
- [ ] 所有结束分支都只终结自己的 epoch。现有 `finished` 原子值可继续去重，但不能替代 epoch 校验。
- [ ] 迟到的 `job.execute` 结果在取 Engine 之前先检查失效状态；提交前再次检查。旧任务不得清理新任务的 deadline、更新历史、粘贴或调用 `fail_idle`。
- [ ] 下载进度、最终错误及 overlay 事件携带 epoch，发出前验证当前归属；过期消息不得把新会话显示为 Downloading 或 Idle。
- [ ] 增加重复 Release、双停止、正常完成恰好撞 watchdog 的测试；每轮最多一个最终任务、一次终结、一次恢复。
- [ ] 执行 `cargo test -p smartvoice-core` 和 `cargo check -p smartvoice-desktop --lib`。

**交付：** `fix(session): scope timeout and completion to recording epoch`。

## Task 4: 后台探测与后端恢复不持有 Engine

**Files:** `crates/core/src/lib.rs`、`apps/desktop/src-tauri/src/lib.rs`；必要的 backend 锁边界修正留在 `crates/backend/src/manager.rs`。

**接口与边界：**

- core 增加 `BackendPollJob`、`BackendPollResult` 两个封装类型。`Engine::backend_poll_job(&self) -> BackendPollJob` 只复制 BackendManager Arc 和 ModelSearch；`BackendPollJob::execute(self) -> BackendPollResult` 执行现有后端检查；`Engine::apply_backend_poll(&mut self, result: &BackendPollResult)` 复用 `apply_recovered`，不粘贴。
- 增加 `Engine::backend_handle(&self) -> Arc<BackendManager>`，在启动时供 AppState 保存。watchdog 可在 Engine 锁外执行 `abandon_stuck_asr` 等后端恢复。
- 将 `finish_abandon` 拆分为后端恢复工作与 Engine 内的元数据收尾。持有 Engine 时不能等待 manager/runtime/inference 锁；延迟配置应用和 warmup 留到恢复完成后的正常开始路径。

- [ ] 先写失败测试：用通道/屏障占用 manager 的内部 Mutex，启动后台探测，同时获取 Engine 和触发停止。旧实现应无法完成，修改后 Engine 及停止仍可在预算内响应。测试结束释放屏障并 join 工作线程。
- [ ] 轮询只在 Engine 内创建快照，立即释放 Engine，再执行 job。BackendManager 被阻塞时，最多阻塞这一条轮询线程。
- [ ] `BackendPollResult` 在短暂取得 Engine 后应用；暂时无法获取时由同一个轮询线程保留待处理结果，下次先应用，不得静默丢弃已从待处理队列取出的 recovered audio，也不启动重叠探测。
- [ ] watchdog 先独立停止输入并失效本轮，再使用 AppState 的 backend handle 做恢复。无论后端是否返回，均不得持有 Engine 等待它。
- [ ] 恢复成功且本 epoch 的 Engine 元数据收尾完成后，才清除恢复标记。epoch 已失效或已完成的恢复结果不得修改新会话。
- [ ] 恢复持续不返回时只保留一个任务：UI 明确恢复未完成，新 Begin 失败且不开麦；提供重启应用的错误说明。标准库 Mutex 和进程内原生调用不能被 watchdog 强制解锁。
- [ ] 测试 manager 锁占用、远程探测 800ms 延迟、迟到恢复结果；验证历史恢复不粘贴、不重复写入。
- [ ] 执行 `cargo test -p smartvoice-backend -p smartvoice-core` 和 `cargo check -p smartvoice-desktop --lib`。

**交付：** `fix(recovery): keep backend work outside engine lock`。

## Task 5: 完整回归与真实后端集成

**Files:** core/hotkey 现有测试、`crates/backend/tests/manager_transcribe_wav.rs`（新建）、`.github/workflows/ci.yml`、`docs/streaming/CURRENT_PIPELINE.md`。

- [ ] 改写 `hotkey_pump_reaches_begin_while_the_final_never_returns`：Engine 持续被占用时期待第二次 Begin 明确失败且不开麦，不能再以进入 Recording 作为成功条件。
- [ ] 新增完整场景：第一轮 final 被屏障阻塞 → watchdog 失效第一轮 → 后端恢复完成 → 第二轮 Press → 注入音频 → 第二轮 Release → 识别成功、Idle、采集关闭。第二轮完成后才释放第一轮屏障，再确认没有迟到粘贴或 phase 改动。
- [ ] 新增独立场景：录音期间 Engine 被屏障占用 → Release → 输入关闭且明确失败 → 仍未解除屏障时再次 Begin 失败且不开麦 → 解阻并完成恢复后第三轮可成功结束。
- [ ] 核心/桌面测试必须复用生产的停止和恢复协调函数；不在测试闭包里重写另一套流程。使用通道/屏障控制阻塞，不使用无限睡眠模拟；失败也通过 RAII 释放屏障。
- [ ] 新增真实 BackendManager 集成测试：从现有模型搜索路径读取 tiny/base、加载 `eval/fixtures/hello_smartvoice.wav`，依次调用 `fetch_model` 和 `transcribe_capture`；完成后读取 statuses，并重复一轮确认可重用。
- [ ] 真实测试沿用 `SMARTVOICE_REQUIRE_WHISPER=1` 的缺模型即失败约定。CI 使用现有 tiny 缓存和 `SMARTVOICE_MODELS_DIR` 指向目录；不在普通单元测试中下载模型。
- [ ] 为集成测试子进程设置外部退出预算，例如 CI step `timeout-minutes: 3`，并对 manager 路径绑定保持独立 500ms 单元测试；避免死锁导致整个 CI 永远等待。
- [ ] 更新流程文档：恢复中拒绝新开始；输入关闭与 OS stream 释放的区别；20 秒推理预算与外层 25 秒兜底的覆盖范围；异常丢弃音频的提示。
- [ ] 依次执行：

```bash
cargo fmt --all -- --check
cargo test -p smartvoice-audio -p smartvoice-backend -p smartvoice-core -p smartvoice-hotkey
cargo check -p smartvoice-desktop --lib
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
SMARTVOICE_MODELS_DIR=/Users/payne/.cache/smartvoice/models SMARTVOICE_REQUIRE_WHISPER=1 cargo test -p smartvoice-backend --test manager_transcribe_wav -- --nocapture
```

- [ ] macOS 实机验收按下表执行，日志至少包含 epoch、Engine holder、release、input-disabled、final、watchdog、recovery、late-result 等步骤。不记录原始音频或识别文本到新增诊断日志。

**交付：** `test(dictation): cover timeout recovery through the next release`。

## 第一阶段验收矩阵

| 条件 | 操作 | 期望 |
| --- | --- | --- |
| 正常语音，本地 base，CPU | 按住 Option 讲话后松开 | final 返回、正常粘贴、Idle、采集关闭 |
| 相同配置，warmup 开/关，streaming 开/关 | 分别连续录音 3 轮 | 都能结束，manager statuses 可读取 |
| 无声、白噪声、现有合成咳嗽 | 松开 Option | 现有门控拒绝的输入快速结束，通常低于 300ms，无成功历史 |
| 累计 320ms、最长连续 80ms 的碎片输入 | 松开 Option | 即使进入 final，也不能发生模型绑定自锁；结束后可再录音 |
| Engine 被占用，已有录音 | 松开 Option / UI 停止 | 输入立即关闭；Engine 等待不超过 200ms；随后明确结束或显示恢复中 |
| 恢复未完成 | 再按 Option | 提示恢复中，不进入 Recording，不开麦 |
| 第一轮推理尚未返回，恢复成功 | 第二轮完整 Press → Release | 第二轮正常完成，旧结果不得粘贴或改状态 |
| 切换录音模式 | 首次 Press，再次 Press | 第二次 Press 能停止，无无限等待 |
| 旧 watchdog/下载回调晚到 | 此时另一轮已开始 | 不能重置新会话或覆盖 overlay |
| manager 被占用或远程健康检查慢 | 录音、停止、查看 UI | 后台任务不占 Engine；恢复任务数有界 |
| macOS CoreAudio | 停止后检查系统麦克风指示 | 采集停止；stream 释放后指示消失；若释放异常明确记录并阻止新开始 |

## Task 6: VAD 策略单独评估与交付

**Files:** `crates/audio/src/pcm.rs`、`crates/audio/src/lib.rs`、core 的音频门控测试、`eval/fixtures/` 和说明文件。

这一阶段减少非语音进入 final；第一阶段的“任何输入都不能锁死录音”不依赖它。现有设计文档写连续达到 280ms，当前实现使用累计值；恢复连续策略可能漏掉正常短句，必须同时评估。

- [ ] 先增加可重复的碎片输入测试：200ms 静音 + 4 ×（80ms 音调 + 20ms 静音），断言累计 320ms、连续 80ms。第一阶段仅固定其现状，不提前更改期待值。
- [ ] 选用有来源、可再分发的真实咳嗽 WAV，加入不同长度咳嗽、连续咳嗽、咳嗽夹讲话、正常中文短句、低声和断续讲话。仅合成音调不能用于宣称真人咳嗽已过滤。
- [ ] 首选评估恢复连续门槛：在线 `saw_speech` 和 release 重算统一使用最长连续段，不能只修改 `reevaluate`。保留 `voiced_ms` 用于日志，不作为总时长放行依据。
- [ ] 候选实现规则：`ever_speech = peak_run_ms >= min_speech_ms`；在线首次置位同样使用已累计的最长连续段。280ms 默认值不变，更新对应注释与测试。
- [ ] 用上述语音和噪声样本比较现有策略与连续策略。验收要求：碎片输入不进入 final；已确认可识别的正常短句不新增丢弃；咳嗽夹讲话保留讲话；任何未过滤咳嗽仍能正常结束及继续录音。
- [ ] 若连续策略新增短句误拒绝，保持第一阶段的生产 VAD 行为，记录差异后再决定是否引入更合适的 VAD；不继续盲目提高时长或能量阈值。
- [ ] 执行 `cargo test -p smartvoice-audio -p smartvoice-core` 并记录样本级结果。没有真实样本时，此任务标记为“待声学验证”，不能阻塞第一阶段交付，也不能标记“咳嗽过滤完成”。

**交付：** 通过评估后单独提交 `fix(audio): align live and release speech gating`；未通过则仅保留评估和样本测试。

## 执行顺序与完成定义

依赖顺序：任务 1 → 任务 3 → 任务 2 → 任务 4 → 任务 5；任务 3 先建立会话接口，任务 2 再接入停止路径。任务 6 在第一阶段完整验收后单独进行。每项提交前先验证对应失败场景，再运行针对性测试；实现时核对当前文件位置和用户变更，不按本文旧行号机械替换。

第一阶段完成必须同时满足：真实 BackendManager 模型路径可返回；Engine 持续不可用时停止仍有效；恢复成功后第二轮能完整结束；旧任务不会影响新会话；CI 和实机验证有结果。仅重置 overlay、下一次按下能变成 Recording 或测试使用 scripted backend，均不构成完整验收。

第一阶段代码及自动回归已实施，实机和声学验收尚待完成。进程内永久挂起的线程无法强制终止，现有 abandoned runtime 的资源回收仍受该限制；若实测在修锁后仍反复出现原生推理永久挂起，再评估独立进程隔离。

## 自动验证结果（2026-10-22）

- `cargo test --workspace -- --test-threads=1 --skip start_without_mic_is_ok_or_no_device`：244 通过、0 失败；跳过 1 项先前发生 CoreAudio 阻塞的真实麦克风启动测试。
- 独立真实模型集成：兼容 `transcribe_capture` 两轮、桌面使用的 `LocalCaptureJob` 两轮，均识别出预期英文；`SMARTVOICE_REQUIRE_WHISPER=1` 确保缺模型不会跳过。
- `cargo check -p smartvoice-desktop --lib`、`cargo fmt --all -- --check`、`git diff --check` 通过。
- audio/backend/core/desktop 范围 Clippy 在允许既有 `clippy::needless_return` 后通过。全仓严格 Clippy 仍失败于本次未修改的 `crates/inject/src/lib.rs:79`。
- 最终复核补充修正：无语音清理期间保持 Transcribing；旧 remote 任务原子校验配置代次与后端类型；待恢复历史由后台轮询独立处理，避免随当前录音失败丢失。
- 曾将真实模型目录导出到整套测试，触发既有模型目录隔离断言及后台 Metal 初始化崩溃；随后按原环境完整重跑通过，真实模型测试单独执行通过。详细日志保留在 `.superpowers/sdd/2026-10-22-asr-timeout-recording-recovery/`。
- 未做 macOS 热键/麦克风实机验收，未声称真实咳嗽已过滤；未创建提交或推送。
