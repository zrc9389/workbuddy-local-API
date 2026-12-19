# 02 · WorkBuddy 4.0 (workbuddy-rs) 稳健全面升级架构规格

> **目标平台**：深度优化的 Linux 发行版（`x86_64` / `aarch64`），本地开发与本地 VM（Ubuntu 24.04）实测验证，严禁部署云端。  
> **内存目标**：同机对比旧 Go 3.2.2 实测静态基线 **61.4 MB**（`wb2api` 19.9 MB + `mihomo` 41.5 MB），Rust 4.0 目标静态空闲 RSS **< 25 MB**（理想 **10–18 MB**）。  
> **工程红线**：禁止任何“写死导致无法二次开发”的设计；所有策略、指纹模板、任务门控、存储后端、出口引擎与前端模块均采用清晰接口与数据驱动架构。

---

## 一、7-Crate 高内聚 Workspace 架构（稳健不过度拆分）

```text
workbuddy-rs/
├── Cargo.toml                  # edition = "2024", release panic = "unwind" (防单进程代理异常拖死整服务)
├── docs/                       # 架构规格、Bug溯源、前端第21版差异暂置台账
├── crates/
│   ├── wb-domain/              # 纯领域类型(ADT)、配置结构体、18种ErrKind、积分估算与逐包扣减、AccountRealm×TaskKind唯一门控表
│   ├── wb-storage/             # Repository Trait + SQLite WAL(单写者通道+并发只读池) + 独立凭据/Spool/大归档文件 + 3.2.2迁移器 + 4档Retention
│   ├── wb-egress/              # EgressDialer Trait + 单进程内嵌代理引擎(ArcSwap无锁切换+AtomicU64实时流量) + Sidecar驱动 + 订阅解析(防SSRF/FakeIP) + EgressGuard + 出口矩阵
│   ├── wb-upstream/            # 模板化双指纹传输(node_official H1 大小写+4套头序 / chrome_auto H2) + Payload改写 + jsonscan(32KB) + 64KB+4KB清洗 + 4态Spool + ResponseSpool + CanonicalEvent SSE
│   ├── wb-engine/              # 账号池(Water-Filling+成本分层+Peak-EWMA灰度降权+轻请求探价+临期3x+SWRR+12h粘性溢出) + 5大保护状态机(含11140/WAF半开探路) + SchedulerActor + RefreshQueueActor(含Bug修复+退避重试+偏差安全阀) + 12步安全删号
│   ├── wb-api/                 # Axum推理入口(Chat/Responses/Messages统一IR) + 控制面REST API(/api/v4/*与/panel/api/*) + 模块化前端托管 + PBKDF2鉴权 + Android TLS1.3 & WBS2 NIST P-256 SPAKE2 + Linux cgroup/proc监控
│   └── wb-app/                 # CLI入口、装配、热更新(ArcSwap LiveCfg)、优雅停机(exit 75)、Linux mimalloc
└── web/                        # 按第21次迭代风格打造的模块化前端（严禁单文件硬编码死数据；拆分为 styles/ + api/ + state/ + views/ + components/）
```

---

## 二、8 大核心机制稳健升级清单（保防风控底线 + 治脆弱实现）

1. **双指纹模板化（`wb-upstream::fingerprint`）**：
   * 禁用 `reqwest + rustls` 发上游；保留 `node_official`（Electron 37.10.3 / Node v22.21.1，18 Ciphers 无 GREASE，强制 HTTP/1.1，精确混合大小写与 4 套按路径头序）与 `chrome_auto`（Chrome 133 H2 SETTINGS/ConnectionFlow=15663105/m,a,s,p/Priority 256）双配置化模板；端点显式声明 `EndpointClass::NodeCliApi | BrowserWeb`。
2. **单进程内嵌代理 + Sidecar 双驱动（`wb-egress`）**：
   * 抽象 `EgressDialer` Trait：默认支持单进程内存直拨（`ArcSwap<HashMap<RouteKey, Arc<BoundOutbound>>>` 纳秒无断流切换、零 32 端口上限、流级 `AtomicU64` 零轮询精确流量、测速零 YAML 挂卸）；同时保留 `SidecarDialer`（兼容外部 `meow-rs`/`mihomo`）作为配置可切换后端；保留 23 条私网 SSRF 防护、Fake-IP DoH 绕过与稳定节点 ID。
3. **统一流式 IR + RAII 零泄漏（`wb-upstream` + `wb-api`）**：
   * Chat / Responses / Anthropic 三协议共享 `CanonicalEvent` 内部流，彻底废除假 `http.Request` 递归；修复 Anthropic `thinking_delta` 与 `stop_reason: "tool_use"`、大请求 `derive_session_key` 统一清洗与 `"d-"` 前缀、大请求降级同步、首帧预检解析 `error` 键；`Notify` FIFO 队列取代 20ms 轮询；`GuardedStream` `Drop` 强制释放 6 类资源。
4. **选号升级：Peak-EWMA 灰度降权 + 轻请求优先探索（`wb-engine::pool`）**：
   * 保留 Water-Filling → 成本分层 → 100ms 防撞 → 临期 3× → Nginx SWRR → 12h 粘性溢出；叠加被动 Peak-EWMA 延迟灰度系数（`0.3–1.0`，零额外探测）与“30m 免费探价优先挑 ≤256KB 小请求”。显式拆分 `RoutingStatus` 与 `DisplayStatus`（`NodeTimeout` 仅展示不拦截）。
5. **全局熔断升级：11140 / WAF 半开试探恢复（`wb-engine::guards`）**：
   * `RestrictGate`（15m 内 2 号受限/封号 → 暂停 30m）与 `WafIpGate`（60s 内 2 号 WAF → 拦截 60s）到期后进入 `HalfOpenProbe`，先放 1 笔请求探路成功再全开，防冷启动二次连坐；严格区分链路故障与账号业务故障。
6. **单写者 `SchedulerActor` + 内部子步微抖动（`wb-engine::scheduler`）**：
   * 消灭 8 把裸锁与全表扫描；统一 `TaskKind::eligible(AccountRealm)` 修复 `Global` 签到漏判；合并 3 份重复 `travel` 为单一 `TravelEngine`；全仓注入 `Clock` Trait 与 `CancellationToken`；严格保持 24 排列、30m、40–80s、15–30s 不压缩红线与断电容量抽签，仅把内部固定死等待改为 ±25% 可取消微抖动。
7. **积分估算升级 + 刷新队列 Bug 彻底根治（`wb-engine::refresh_queue`）**：
   * 完整落地《01-任务后未拉取余额Bug根因与修复方案》：统一 `RefreshPolicy::decide`、仅成功后写当日去重键、瞬时失败 3 次有界退避重试；无 credit 返回优先按模型 6h 单价 EMA 折算；为长期无任务账号增加保守“偏差安全阀”（估算消耗 >50% 且逼近低额线且超 12h 未校准才排单号合并票）。
8. **冷热分离 SQLite WAL + 持久化 Revision + 保留 Android SPAKE2（`wb-storage` + `wb-api`）**：
   * 凭据（`auths/`）与大请求/大归档保留文件系统；结构化运行态与日志合进 SQLite WAL（单写者 `mpsc` + 并发只读池，`PRAGMA journal_mode=WAL; synchronous=NORMAL; busy_timeout=5000`），保留多 JSON 后端 Trait 扩展点与 3.2.2 只读试迁移器；严格维持 24h / 48h / 7d / 14d 四档清理；`Revision` 持久化不重启归 1；完整保留 Android WBS2 NIST P-256 SPAKE2（独立 TLS 1.3 + 热换证书 + 节流 SSE）；彻底剥离音乐上传、旧内嵌网页、空转 `preload`、生产 `demo` 与冗余 `redisstore`。
