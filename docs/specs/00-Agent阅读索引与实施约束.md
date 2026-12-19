# 00 · Agent 阅读索引与实施约束

> [返回总览](../00-总览与阅读索引.md) | 读者对象：负责 Rust 4.0 后端架构设计与编码落地的 AI Coding Agent

---

## 一、阅读顺序与职责切分

Agent 在进入任意模块编码前，**必须按依赖顺序**先读本索引，再读对应规格文档：

| 序号 | 文档 | 核心覆盖范围（对应 Go 3.2.2 源码） | 强制约束级别 |
| :---: | :--- | :--- | :---: |
| 01 | [01-核心架构升级与Rust工程蓝图](./01-核心架构升级与Rust工程蓝图.md) | `cmd/server/`、`internal/livecfg/`、`internal/panel/{config,revision,retention,service_cpu*,service_memory*,update}`、Cargo Workspace、Linux 深度优化 | 架构基线 |
| 02 | [02-流式传输、协议兼容与防OOM引擎规格](./02-流式传输、协议兼容与防OOM引擎规格.md) | `internal/server/`、`internal/upstream/`(业务/SSE/清洗)、`internal/spool/`、`internal/jsonscan/`、`internal/conversation/`、`internal/resource/`、`internal/diskguard/`、`internal/modelpolicy/`、`internal/prompt/` | 硬红线 |
| 03 | [03-双TLS指纹拟态与单进程内嵌代理内核评估](./03-双TLS指纹拟态与单进程内嵌代理内核评估.md) | `internal/upstream/{utls_transport,chrome133,node_official,header_order,proxy,egress_guard}`、`internal/metacore/`、`internal/egress/` | 防封号硬红线 |
| 04 | [04-任务错峰、断电恢复与极简低频刷新规格](./04-任务错峰、断电恢复与极简低频刷新规格.md) | `internal/scheduler/`、`internal/maintenance/`、`internal/tasks/`、`internal/upstream/{tasks,blackcat,travel,streak,school,trial,resource_packages}` | 防封号硬红线 |
| 05 | [05-账号池、选号算法与积分估算数学规格](./05-账号池、选号算法与积分估算数学规格.md) | `internal/pool/`、`internal/auth/`、`internal/session/`、`internal/panel/{deletion_journal,deletion_tombstone,credential_recovery,accounts_io}` | 数学与状态硬红线 |
| 06 | [06-持久化双方案评估、移动端SPAKE2与验收矩阵](./06-持久化双方案评估、移动端SPAKE2与验收矩阵.md) | `internal/mobile/`、`internal/panel/{mobile_*,snapshots,opslog_hooks}`、`internal/localauth/`、`internal/usage/`、`internal/opslog/`、`internal/reqlog/`、`internal/logservice/`、`internal/telemetry/`、`internal/redisstore/` | 兼容与验收门禁 |

---

## 二、Agent 不可违背的 10 条全局铁律

1. **严禁直连上游（Fail-Closed）**：任何带账号上下文的出站请求必须走该账号绑定的独立出口；未绑定账号必须拦截为 `ImportCooldown` 并在传输层强制拒绝非回环/非 RFC 2606 目标，绝不回退系统直连或全局默认代理。
2. **严禁使用标准 `reqwest` + `rustls` 发往腾讯上游**：标准 `http::HeaderName` 强转小写且 `rustls` JA3/JA4 与官方客户端不符；出站业务请求必须走 BoringSSL 拟态栈，完整保留 `node_official`（HTTP/1.1 精确混合大小写 + 4 套路径头序）与 `chrome_auto`（Chrome 133 H2 帧指纹 + 浏览器头序）双栈，且每账号独占 TLS Session Ticket Cache。
3. **零上游拉取红线（Zero-Upstream Panel Reads）**：前端/移动端任何读取概览、账号列表、模型目录、节点目录、用量、日志或切换已绑定节点的动作，**严禁**触发额外上游余额刷新或业务请求；刷新仅由任务完成（20–40s 合并去重）、首次绑定、或超过 60s 成功窗口的显式单账号手动刷新触发。
4. **首字节前/后重试硬边界**：SSE 流写出首个响应字节前允许有限轮转换号（5s 预检）；一旦进入流输出或压力队列（`Spool`）已标记 `dispatch_intent` 且结果不确定，**严禁自动重放**，防止重复扣费或破坏协议流。
5. **错峰间隔绝不压缩**：跨账号自动任务 40–80s、同账号协调器 15–30s、停机恢复重排 40s 下限——当剩余时间放不下完整间隔时，必须按过期/停机错过处理，**严禁压缩间隔抢跑**。
6. **状态双口径严禁混淆**：`node_timeout` 仅属于展示层主标签，绝不参与健康过滤与选号；`credits_known == false`（未知余额）绝不等价于 `0`，绝不触发低额保护拦截；`DowntimeMissed` 记为 `skipped` 绝不污染失败率。
7. **禁止跨模块字符串子串判定**：废除 Go 遗留的中文文案匹配（如查 `"今日已完成"` 或正则刮 `"(+N)"`），所有业务状态、跳过原因、错误类型、旅行结果、账号域必须用强类型 Rust `enum`（ADT）表达，文案只在 API DTO/Presenter 边缘渲染。
8. **消灭 `httptest` 内部环回自调用**：Web 控制面与 Android Mobile 控制面共享纯 Rust 领域 Service 层，禁止通过伪造 HTTP Request 互调 Handler。
9. **Linux 专属深度优化约束**：目标运行环境仅为 Linux（`x86_64` / `aarch64`），禁止引入 Windows/macOS 兼容垫片；进程内存/CPU 监控直接消费 Linux cgroup v2 与 `/proc`；若采用 `musl` 静态构建，必须配置 `mimalloc` 或 `tikv-jemallocator` 替代 musl 默认 malloc。
10. **修复本次审计发现的 8 个 Go 3.2.2 真实隐患**：详见 [01-核心架构升级与Rust工程蓝图 §二](./01-核心架构升级与Rust工程蓝图.md#二go-322-全仓深度体检与必须根治的-8-个真实隐患)，不得盲目“连 Bug 一起 1:1 抄写”。

---

## 三、Go 3.2.2 全仓 29 个 `internal/` 子包 + `cmd/server` 处置总矩阵

| Go 子包 | 文件数(非测) | 真实职责 | 4.0 处置结论 | 目标 Rust Crate |
| :--- | :---: | :--- | :---: | :--- |
| `cmd/server` | 5 | CLI、配置加载/合并、装配、硬硬化 HTTP、优雅停机(退出码 75) | **重构** | `wb-app` |
| `internal/server` | 18 | 推理路由、准入/FIFO 排队、3 协议适配、错误/WAF/降级/熔断/Starved | **核心升级重构** | `wb-gateway` |
| `internal/upstream` | 48 | 双 TLS/H2/头序拟态、SSE 帧引擎、Payload/大请求流式清洗、任务/计费 RPC | **拆分重构** | `wb-fingerprint` + `wb-upstream` |
| `internal/spool` | 1 | 压力排队磁盘暂存与 4 态收据防重放状态机 | **升级重构** | `wb-spool` |
| `internal/jsonscan` | 3 | 32KB 流式 RFC8259 JSON 偏移扫描与零解析搬运 | **高保真重写** | `wb-jsonscan` |
| `internal/conversation` | 1 | `/v1/responses` 多轮热缓存 + 代际磁盘归档 | **升级重构** | `wb-storage` |
| `internal/resource` | 1 | 无锁 CAS `bodyBudget`/`workBudget` + 32MiB 响应截断 | **升级重构(Notify)** | `wb-gateway` |
| `internal/diskguard` | 3 | Linux `statfs` 1s 缓存磁盘余量 507 护栏（删 Win/Other） | **精简重写(Linux only)** | `wb-infra` |
| `internal/modelpolicy` | 1 | 模型停用/上下文覆写与乐观锁持久化 | **保留重构** | `wb-domain` + `wb-storage` |
| `internal/prompt` | 1 | System Prompt 改写/追加/降级模板 | **保留重构** | `wb-upstream` |
| `internal/pool` | 12 | 账号运行态、Water-Filling+SWRR 选号、冷却/熔断、积分估算与逐包扣减 | **核心升级重构** | `wb-pool` |
| `internal/auth` | 4 | 凭证模型、CN/Global/Enterprise 域判定、防碰撞设备画像、代理校验 | **保留重构** | `wb-domain` |
| `internal/session` | 4 | 粘性会话路由表、派生键清洗、HarnessStep 追踪 | **保留重构** | `wb-pool` |
| `internal/metacore` | 15 | Mihomo 32 槽位管理、订阅解析、两阶段热切换、测速与流量统计 | **架构跃迁重写** | `wb-egress`（单进程内嵌优先 + Sidecar 适配） |
| `internal/egress` | 1 | 手动出口 IP 探测与 `/24`、`/64` 同网段碰撞矩阵 | **保留重构** | `wb-egress` |
| `internal/scheduler` | 13 | 每日 24 排列计划、错峰间隔、断电容量抽签、跨日结转、20–40s 合并刷新 | **Actor 化升级** | `wb-scheduler` |
| `internal/maintenance` | 17 | 六项任务业务编排、手动增量、协调器 15–30s 闸、14 天冷却、日历史与奖励去重 | **强类型化升级** | `wb-scheduler` |
| `internal/tasks` | 8 | 25 项成长子任务依赖执行器与单号串行队列 | **合并重构** | `wb-scheduler` |
| `internal/panel` | 30+ | 混杂核心控制面 API、12 阶段删号、乐观锁、Linux 监控 + **旧前端/音乐上传** | **拆解瘦身** | 核心拆入 `wb-control` / `wb-api`；**砍掉** `music_store`/`index`/`assets`/`api_compat` 冗余路由 |
| `internal/mobile` | 7 | Android 独立 TLS 1.3 服务、WBS2 NIST P-256 SPAKE2、设备管理与 SSE 推送 | **保留重写** | `wb-mobile` |
| `internal/localauth` | 2 | PBKDF2-SHA256 管理员鉴权 + `preload.go` 占位接口 | **精简保留** | `wb-api`（**砍掉** `preload.go`） |
| `internal/livecfg` | 1 | 无锁原子热配置快照 | **保留(`ArcSwap`)** | `wb-infra` |
| `internal/usage` | 2 | 24h 滚动 Token/积分/缓存命中多维聚合 | **保留重构** | `wb-telemetry` |
| `internal/opslog` | 1 | 24h 脱敏运维审计日志 | **保留重构** | `wb-telemetry` |
| `internal/reqlog` | 1 | 24h 错误请求归档（1000 条/16MiB 硬顶） | **保留重构** | `wb-telemetry` |
| `internal/logservice` | 3 | 生产 `ErrorsOnly` 日志硬化包装 | **合并精简** | `wb-telemetry` |
| `internal/logfmt` | 1 | 日志格式化与 UA 缩略 | **合并精简** | `wb-telemetry` |
| `internal/telemetry` | 1 | 瞬时遥测指标采样与汇总 | **保留重构** | `wb-telemetry` |
| `internal/redisstore` | 1 | 仅做 `state.json` 与 `bindings.json` 的启动兜底异步镜像 | **建议砍掉（或可选 Feature）** | 默认移除 |
| `internal/demo` | 2 | 646 行硬编码演示桩与假审计 | **砍出生产二进制** | 仅移至 `tests/fixtures/` |

---

## 四、推荐 Cargo Workspace 分层与核心技术栈

```text
workbuddy-rs/
├── Cargo.toml                  # Workspace root, edition = "2024", MSRV >= 1.91
└── crates/
    ├── wb-domain/              # 纯领域模型、强类型枚举(ADT)、误差定义、账号/积分/模型策略（零 IO）
    ├── wb-jsonscan/            # 无全量解码流式 JSON 偏移扫描器 & 64KB+4KB 流式清洗器
    ├── wb-spool/               # 磁盘缓冲队列、4 态收据与大响应溢出 ResponseSpool
    ├── wb-storage/             # 持久化抽象 Trait（双后端：SqliteWalStore / AtomicJsonStore）与 3.2.2 迁移器
    ├── wb-infra/               # Linux cgroup v2 /proc 监控、statfs 磁盘护栏、ArcSwap LiveCfg、Clock Trait
    ├── wb-egress/              # EgressDialer Trait、订阅解析、出口矩阵、内嵌 meow-proxy 引擎 + Sidecar 适配
    ├── wb-fingerprint/         # 单一 BoringSSL 双拟态 HTTP 客户端（node_official H1 + chrome_auto H2/H1）+ EgressGuard
    ├── wb-upstream/            # 腾讯上游 RPC、Payload 改写管线、ToolPairing、Thinking/Effort、SSE 规范化引擎
    ├── wb-pool/                # 账号池状态机、Water-Filling+SWRR 选号、本地积分估算与逐包扣减、Session 粘性表
    ├── wb-scheduler/           # SchedulerActor、DailyPlan 24 排列、断电抽签、RefreshQueueActor、六项任务与成长引擎
    ├── wb-telemetry/           # 24h 用量聚合、缓存命中率、运维脱敏日志、错误归档与 1m RetentionManager
    ├── wb-gateway/             # 推理入口(Chat/Responses/Messages 统一 IR)、Admission/Notify FIFO 排队、保护状态机
    ├── wb-control/             # 领域编排层（12 阶段安全删除、乐观锁 Revision、聚合快照、任务展示态、OAuth 登录）
    ├── wb-api/                 # Axum 控制面 REST API（纯 JSON，无内嵌旧网页/音乐，供新前端消费）+ 管理员鉴权
    ├── wb-mobile/              # Android 独立 TLS 1.3 平面、WBS2 NIST P-256 SPAKE2 配对与节流 SSE 推送
    └── wb-app/                 # 二进制入口、装配、systemd 优雅停机（含退出码 75）、全局 Allocator 配置
```
