# 01 · 核心架构升级与 Rust 工程蓝图

> [返回 Agent 索引](./00-Agent阅读索引与实施约束.md) | 对应原源码：`cmd/server/`、`internal/livecfg/`、`internal/panel/{config,revision,retention,service_cpu*,service_memory*,update}`

---

## 一、从 Go 3.2.2 到 Rust 4.0 的架构跃迁总图

```mermaid
flowchart TB
    subgraph Clients["外部客户端（前端仍在迭代，后端严格解耦）"]
        API_CLI["模型客户端<br/>OpenAI Chat / Responses / Anthropic"]
        WEB_NEW["新 Web 管理前端<br/>纯 REST + SSE 消费"]
        APK["Android APK (3.2.2 兼容)<br/>TLS 1.3 + WBS2 SPAKE2"]
    end

    subgraph Ingress["接入与协议层 (Axum / Hyper 1.x)"]
        GW["wb-gateway<br/>Admission + Notify FIFO + Spool<br/>统一 IR 事件总线"]
        CTRL_API["wb-api<br/>纯 JSON 管理接口 + PBKDF2 鉴权"]
        MOB["wb-mobile<br/>独立 TLS 1.3 + P-256 SPAKE2 + 节流 SSE"]
    end

    subgraph Core["纯领域服务与单写者 Actor 层（消灭跨包锁与 httptest 环回）"]
        CTRL["wb-control<br/>12阶段删号 / Revision 乐观锁 / 聚合快照"]
        POOL["wb-pool<br/>状态机 / Water-Filling+SWRR / 积分估算"]
        SCH["wb-scheduler<br/>SchedulerActor / RefreshQueueActor / 6项任务"]
        TEL["wb-telemetry<br/>24h 用量 / 脱敏运维日志 / 错误归档"]
    end

    subgraph Egress["防风控出站与单进程代理层（共享单一 BoringSSL）"]
        UP["wb-upstream<br/>Payload 管线 / SSE 规范化 / 保护状态机"]
        FP["wb-fingerprint<br/>node_official (H1精确大小写头序)<br/>chrome_auto (Chrome133 H2/H1)<br/>+ EgressGuard 串行门禁"]
        EG["wb-egress (EgressDialer Trait)<br/>主推: 单进程内嵌 meow-proxy (ArcSwap无锁切换)<br/>兜底: 外部 Sidecar 驱动"]
    end

    subgraph Storage["存储与 Linux 底座"]
        ST["wb-storage (Repository Trait)<br/>方案A: SQLite WAL | 方案B: 多JSON原子写"]
        LIN["wb-infra (Linux Only)<br/>cgroup v2 CPU / /proc RSS / statfs 507 / mimalloc"]
    end

    API_CLI --> GW
    WEB_NEW --> CTRL_API
    APK --> MOB
    CTRL_API --> CTRL
    MOB --> CTRL
    GW --> POOL
    GW --> UP
    CTRL --> POOL
    CTRL --> SCH
    CTRL --> TEL
    CTRL --> EG
    SCH --> POOL
    SCH --> UP
    UP --> FP
    FP --> EG
    POOL --> ST
    SCH --> ST
    TEL --> ST
    CTRL --> ST
    CTRL --> LIN
```

---

## 二、Go 3.2.2 全仓深度体检与必须根治的 8 个真实隐患

全仓 213 个非测试 Go 文件审计确认，原 Go 架构经多轮热修后累积了 **8 项源码级结构隐患与真实 Bug**，Rust 4.0 必须在重构中根治：

| 编号 | 源码位置 | 真实问题（源码证据） | Rust 4.0 根治方案 |
| :---: | :--- | :--- | :--- |
| **D01** | `scheduler/` 8 把锁 + `tasks/queue.go` | `Scheduler` 持 8 把互斥锁，曾发生 `fatal error: concurrent map iteration and map write`；`tasks/queue.go` 存在 `taskMu -> q.mu` 嵌套锁 | 单写者 `SchedulerActor` + `RefreshQueueActor` + `GrowthTaskActor`，通过 `mpsc` 命令通道串行变更，零跨模块锁序依赖 |
| **D02** | `scheduler/daily_run.go:832` & `auto_gap.go:76` | `scheduledCheckin` 与 `planEventWillRequestUpstream` 仅判 `!a.IsEnterprise()`，**漏判 `IsGlobal()`**（与 `runCheckin` / `maintenance/upstream.go` 分叉） | 在 `wb-domain` 定义唯一真相表 `TaskKind::eligible(realm: AccountRealm) -> bool`，编译期穷举所有 `(TaskKind, AccountRealm)` 组合 |
| **D03** | `scheduler/travel.go` / `maintenance/upstream.go` | 猫猫旅行状态机存在 **3 份分化拷贝**；且多处硬编码 `pauseTravel(context.Background())`、`time.Sleep(45s)` 丢弃取消信号、直接调 `time.Now()` 破坏时钟注入 | 收敛为单一 `TravelEngine`；全仓强制注入 `Clock` Trait 与 `CancellationToken`，所有等待走 `sleep_cancellable` |
| **D04** | `upstream/spool_prepare.go` vs `session/session.go` | 大请求 `ExtractSpoolMeta` 派生粘性键前缀 `"derived-"` 且**未清洗日期/CWD/Git 状态**，而小请求用 `"d-"` 且有清洗，导致超过 256KB 后粘性键命名空间突变 | 统一抽象 `derive_session_key(system_prefix, user_prefix)`，大小请求共享完全一致的清洗与 `"d-"` 前缀算法 |
| **D05** | `server/chat.go:737-745` & `responses.go` & `messages.go` | ① 降级重试只改写内存 `body`，**未更新大请求 Spool 改写标志**；② `messages.go` 遗漏 `reasoning_content` 转发且 `stop_reason` 硬编码 `"end_turn"`；③ `PrecheckStream` 未实际解析首帧 JSON 检查 `error`；④ 多处 `os.CreateTemp("", ...)` 绕过私有 `tempDir` | ① `DispatchRequest` 携带统一 `PromptOverride` 生效于大小双轨；② 三协议共享统一 `CanonicalEvent` IR，完整映射 `thinking_delta` 与 `tool_use` 停止原因；③ 首帧预检解析 `error` 键；④ 所有临时文件由 `TempDirGuard` 统一落盘实例私有目录并用 RAII `Drop` 回收 |
| **D06** | `panel/mobile_backend.go` & `panel/snapshots.go` | 通过 `httptest.NewRequest` + `invokePanelHandler` **伪造 HTTP 请求内部自调用**再反序列化 JSON，制造大量无意义分配与隐式耦合 | 抽离纯 Rust `wb-control` 领域服务，Web API 与 Mobile API 直接调用返回强类型结构体 |
| **D07** | `server/admission.go` & `scheduler/daily_run.go` & `tasks/queue.go` | 存在 3 处忙轮询：慢路径预算等待 20ms Ticker、`waitSlot` 每 60s 全表深拷贝 `DailyPlan`、任务空闲等待 50ms 轮询 | 全面改用 `tokio::sync::Notify`、`tokio::sync::watch` 与 `DelayQueue`（O(log N) 事件驱动，零空转） |
| **D08** | 4 个独立调度 JSON + 10+ 状态文件 | `daily_plan.json` / `cooldown.json` / `maintenance.json` 每次单号变更全量 `fsync`，且跨文件无事务原子性；`panel` 包 30+ 文件混杂旧静态页面与 150MiB 音乐上传 | 领域边界彻底解耦；彻底砍掉 `music_store` / 旧前端静态资产 / `preload` / `demo`；持久化提供 SQLite WAL 事务升级方案（见文档 06） |

---

## 三、启动装配顺序与优雅停机协议（对齐 `cmd/server/`）

### 3.1 确定性启动装配流水线
1. **CLI 与全局初始化**：支持 `-config`、`--reset-password`、`--version`（不编译 `demo` 桩入生产包）；若配置文件不存在，使用 `OpenOptions::create_new(true)` + `mode(0o600)` 生成默认 `127.0.0.1:7863` 配置。
2. **Linux 运行环境基线检查**：
   - 创建并清理实例私有 `tmp/` 孤儿文件与 `spool/` 残留 `.json.tmp` / 非 `dispatch_intent` 垃圾。
   - 初始化 `DiskGuard`（Linux `statvfs`，1s 原子缓存，默认下限 `1.5 GiB`）与 `SystemMonitor`（cgroup v2 `cpu.stat` + `/proc/self/statm`）。
3. **存储与核心状态加载（严格拓扑序）**：
   - `LocalAuth`（PBKDF2-HMAC-SHA256, 600,000 次迭代） → `OpsLog`（挂密码防爆破告警回调）
   - `StorageBackend`（SQLite WAL 或多 JSON，加载账号凭证 `auths/`、账号池状态、模型策略、冷却库、日计划、维护快照、会话表、对话归档、24h 用量、删除黑名单并结合 `deleted-accounts/` 补种）
   - `EgressManager`（加载订阅目录与节点绑定，**严禁阻塞主服务启动失败**：若某节点缺失则该账号绑定置为 `Reject` 并告警）
4. **控制面恢复动作（对外监听前/并发后台）**：
   - 同步清理已超 7 天的隔离凭证（`prune_credential_quarantine`）与续跑未完成的 12 阶段删号日志（`resume_pending_deletions`）。
   - 启动 `RetentionManager`（1m 周期：滚动裁剪 24h 用量、24h 运维日志、24h 请求错误归档、48h 维护快照、14d 冷却条目）与精准定时清理 7d 隔离凭证任务。
   - 启动 `SchedulerActor`、`RefreshQueueActor`、订阅自动刷新循环与 `MobileServer`（独立 TLS 1.3 端口，若配置非空）。
5. **主 HTTP 服务监听**：Axum/Hyper 1.x，配置 `header_read_timeout = 15s`、`max_header_bytes = 1 MiB`、`keep_alive_timeout = 120s`（大请求流式传输不设过短写超时，改由逐帧写截止 30s 控制）。

### 3.2 优雅停机序与 Exit Code 75 契约
当收到 `SIGINT` / `SIGTERM` 或自更新触发重启（延迟 250ms 等待 HTTP 202 响应写完）时，触发根 `CancellationToken`：
1. **停止接新流 + 排空在途 HTTP**：上限 `30s`（`graceful_shutdown`）。
2. **等待在途 Token 刷新落盘**：`upstream.wait_refresh_idle(35s)`（防止一次性 Refresh Token 写盘中断引发 12153 永久掉线）。
3. **停止后台 Actor 并同步刷盘**：依次停 `MobileServer(5s)` → `SchedulerActor` + `RefreshQueueActor`（刷盘待刷新票据与日计划）→ `EgressManager(10s)` → `Telemetry`/`ReqLog`/`Usage`（排空异步通道）→ `SessionStore` → `PoolStore`（最终 WAL checkpoint / 原子刷盘）。
4. **退出码规范**：若是自更新重启请求，进程以 **`std::process::exit(75)`** 退出，由 Linux `systemd` 单元 `Restart=on-failure`（或 `RestartForceExitStatus=75`）零停机拉起新二进制。

---

## 四、配置热更新（`LiveCfg`）与乐观锁（`Revision`）规范

### 4.1 原子热配置与重启边界
* 使用 `ArcSwap<LiveConfig>` 替代 Go `atomic.Pointer`，无锁读取，单次更新全量校验后整体原子替换，并向 `Pool` / `SchedulerActor` / `EgressManager` / `MobileServer` 广播 `ConfigReloaded` 事件。
* **支持热生效**：`soft_cooldown`、`sanitize_fingerprints`、`record_client_info`、`max_body_bytes`、`max_concurrent`（实时唤醒 `StreamQueue` 等待者）、`min_disk_free_bytes`、`queue_timeout`、池熔断/并发/降权/探索/积分保底/权重参数、临期窗口、订阅刷新间隔、移动端公开端点。
* **必须重启才生效（API 保存时明确返回 `restart_required: true` 及字段清单）**：`listen`、`auth_dir`、`state_file`、`mobile.listen`、`upstream.*`、`global.*`、`prompt.*`、`session_sticky.*`、`memory.*`、`logging.enabled/retention_window`、`features.strict_context`、`update.*`。
* **Linux Docker bind-mount 落盘容错**：配置文件保存优先写 `.tmp` + `fsync` + `rename`；若收到 `libc::EBUSY`（单文件挂载点无法 rename），降级为原地 `O_WRONLY | O_TRUNC` + `fsync`，失败保留 `.tmp`。

### 4.2 跨端乐观锁 `Revision` 契约
* 覆盖域：`config_rev`（配置与移动设置共享）、`account_rev[uid]`（配单 UID `tokio::sync::Mutex`）、`model_policy_rev`、`schedule_rev`、`egress_rev`、`preferences_rev`。
* 写请求读取 JSON `expected_revision` 或 HTTP `If-Match`（兼容 `W/"N"` / `"N"`）；`expected > 0 && expected != current` 时拒绝写入，返回 **HTTP 409**：
  ```json
  {
    "ok": false,
    "code": "revision_conflict",
    "error": "数据已被其他设备更新，已自动同步最新状态",
    "revision": 42,
    "latest": { "...最新领域快照..." }
  }
  ```

---

## 五、深度优化 Linux 发行版专项工程配置

针对目标部署环境（深度优化的 Linux `x86_64` / `aarch64` VPS），编译与运行时按以下标准配置：

1. **内存分配器（关键）**：
   * Linux `musl` 静态构建默认 malloc 在多线程高并发 SSE 下存在严重锁竞争与碎片膨胀，**必须**在 `wb-app` 配置 `mimalloc`（体积更小、小对象吞吐极高）或 `tikv-jemallocator`（配 `MALLOC_CONF="background_thread:true,dirty_decay_ms:5000"` 及时归还空闲页给内核）。
2. **链接与 BoringSSL 符号治理（单进程架构核心约束）**：
   * 由于主服务拟态客户端（`wb-fingerprint`）与内嵌 Rust 代理内核（如 `meow-proxy`）均依赖 BoringSSL，**严禁**在依赖树中同时引入两套不同版本的 `boring-sys` 或混用 `openssl-sys`！
   * 解决方案详见 [03-双TLS指纹拟态与单进程内嵌代理内核评估 §三](./03-双TLS指纹拟态与单进程内嵌代理内核评估.md)，通过 Workspace 统一 `boring` 版本（`boring = "5.2"` 或对 `wreq` 启用 `prefix-symbols`），确保全二进制最多仅链接一份 BoringSSL，彻底杜绝链接符号冲突与包体翻倍。
   * 移动端 `wb-mobile` 使用纯 Rust `rustls` + `p256`（若 `rustls` 选 `ring` 后端则与 BoringSSL 完全零符号交集，注意避开 `aws-lc-rs` 与未加前缀 `boring-sys` 同时裸链的冲突）。
3. **Linux 专属监控与系统调用**：
   * CPU：优先解析 `/proc/self/cgroup` 定位 cgroup v2 `cpu.stat` (`usage_usec`)；兜底读 `/proc/self/stat`（单进程内嵌代理后无需再遍历子进程树；若开启 Sidecar 兜底模式则累加直系子进程）；采样器持 1s 节流窗防并发尖刺。
   * RSS：直接读 `/proc/self/statm` 第 2 列 × `sysconf(_SC_PAGESIZE)`（单进程即真实整机服务内存占用）。
   * 磁盘空间：直接调用 `nix::sys::statvfs::statvfs` 读取 `blocks_available * fragment_size`。
4. **Release 编译优化配置**：
   ```toml
   [profile.release]
   opt-level = 3          # 若极致追求体积可用 "z"，压测吞吐优先建议 3 或 "s"
   lto = "thin"           # 兼顾编译速度与跨 crate 内联去重；发版可用 "fat"
   codegen-units = 1
   strip = "symbols"
   panic = "unwind"       # ⚠️ 关键！单进程内嵌代理内核必须保留 unwind 配合 catch_unwind 防畸形包拖死整进程
   ```
   > **编译红线**：切勿在单进程内嵌代理模式下开启 `panic = "abort"`，必须保留 `panic = "unwind"` 并在代理协议解析与订阅解析边界做 `AssertUnwindSafe` 隔离！
