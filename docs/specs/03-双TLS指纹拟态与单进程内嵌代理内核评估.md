# 03 · 双 TLS 指纹拟态与单进程内嵌代理内核评估

> [返回 Agent 索引](./00-Agent阅读索引与实施约束.md) | 对应原源码：`internal/upstream/{utls_transport,chrome133,node_official,header_order,proxy,egress_guard}`、`internal/metacore/`、`internal/egress/`

---

## 一、双 TLS/H2/Header-Order 拟态传输层线级规范（防风控红线）

原 Go 服务端 `go.mod` 仅 4 个直接依赖，其中 `bogdanfinn/fhttp` + `bogdanfinn/utls` 构成了防封号最底层的网络指纹护城河。Rust 重写**严禁**使用标准 `reqwest` + `rustls` 发往腾讯上游，必须严格复刻以下两套协议栈（每账号独占客户端实例、连接池与 TLS Session Ticket Cache，容量 `32`，**严禁跨账号共享**）：

### 1.1 `node_official`（默认 CLI/API 模式：Electron 37.10.3 / Node v22.21.1）
* **TLS ClientHello（BoringSSL 逐字段复刻）**：
  * 版本范围：`TLS 1.2` – `TLS 1.3`，**无 GREASE**。
  * Cipher Suites（严格 18 项顺序）：`0x1301, 0x1302, 0x1303, 0xc02f, 0xc02b, 0xc030, 0xc02c, 0xc027, 0xcca9, 0xcca8, 0xc009, 0xc013, 0xc00a, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035`。
  * 曲线：`[X25519, P256, P384]`；KeyShare：`[X25519]`；ALPN：**强制单值 `["http/1.1"]`**；签名算法 9 项（`ECDSA_P256_SHA256`、`PSS_SHA256`、`PKCS1_SHA256`、`ECDSA_P384_SHA384`、`PSS_SHA384`、`PKCS1_SHA384`、`PSS_SHA512`、`PKCS1_SHA512`、`PKCS1_SHA1`）；`ExtendedMasterSecret` + `RenegotiateOnceAsClient` + `SessionTicket` + `PSK(DHE)` + `BoringPaddingStyle`。
* **HTTP 协议强制约束**：
  * 强制 **HTTP/1.1**（禁用 H2）；当检测到浏览器特征（`X-Client-Platform: web` 或含 `Mozilla/5.0` + `Chrome/` UA）时，自动分流到同账号独立的 `web_fallback`（`chrome_auto` 连接池与会话缓存），防止 H1/H2 协议缓存串线。
  * 禁用自动压缩（`DisableCompression = true`），防止 SSE 攒块。
* **Header 原始大小写与 4 套按路径切换顺序（Rust 最大踩坑点）**：
  * 必须保留混合大小写拼写（`officialHeaderSpelling`）：如 `x-stainless-*`、`acp-connection-id`、`x-codebuddy-request`、`baggage`、`traceparent`、`b3` 为**全小写**；而 `X-Conversation-ID`、`X-Request-ID`、`X-IDE-Type`、`X-B3-TraceId`、`X-User-Id`、`X-API-Key`、`X-Real-IP` 为**精确驼峰/全大写**。
  * 按 URL Path 套用 4 套严格顺序表：`nodeChatHeaderOrder`（53 项，`/v2/chat/completions`）、`nodeDesktopReportHeaderOrder`（21 项，`/v2/report`）、`nodeAPIHeaderOrder`（47 项，`/v2/chat/busy` & `/v3/config`）、`nodeGeneralHeaderOrder`（25 项，刷新/计费等，严禁混入 `sec-ch-ua`/`priority`）；未列出的头按字典序稳定追加。
  * 无 `User-Agent` 时显式抑制默认库 UA。

### 1.2 `chrome_auto`（Web 浏览器模式：Chrome 133 Windows）
* **TLS**：Chrome 133 BoringSSL 指纹（完整 GREASE + ALPN `["h2", "http/1.1"]`）。
* **HTTP/2 帧指纹锁定**：
  * `SETTINGS` 与发送顺序严格固定：`HEADER_TABLE_SIZE=65536` → `ENABLE_PUSH=0` → `INITIAL_WINDOW_SIZE=6291456` → `MAX_HEADER_LIST_SIZE=262144`。
  * 连接级 `WINDOW_UPDATE` 增量：`ConnectionFlow = 15663105`。
  * 伪头顺序：`[:method, :authority, :scheme, :path]`（`m,a,s,p`）。
  * `HEADERS` Priority：`StreamDep=0, Exclusive=true, Weight=255`（线上编码对应 256）。
  * 普通头序：固定 45 项 `browserHeaderOrder`（小写匹配）。
* **连接与看门狗超时**：`dial=10s`、`tcp_keepalive=15s`、`tls_handshake=10s`、`idle_conn=30s`、`response_header=120s`（生产配置，仅覆盖响应头阶段，到达后移交 SSE 空闲看门狗）、`h2_read_idle=15s`、`h2_ping=10s`。

### 1.3 `wb-fingerprint` Rust 选型与实现方案
| 方案 | 实现方式 | 优点 | 风险 / 代价 |
| :--- | :--- | :--- | :--- |
| **方案 1（推荐主选）** | 基于 **`wreq`**（`0x676e67/wreq`，BoringSSL 驱动，支持 `orig_headers` HTTP/1.1 原始大小写+头序、自定义 TLS/H2 参数、自定义 Connector） | 开箱即用 Chrome 133 H2 帧指纹与 HTTP/1.1 大小写顺序保真；支持接入进程内 `EgressDialer` 替代 TCP 代理 | 需验证 `wreq` 的 `boring2` 与内嵌代理内核 `meow-proxy` 的 `boring ^5.2` 链接符号对齐（可用 `prefix-symbols` 或统一 fork 版本） |
| **方案 2（极致单 BoringSSL 控制）** | 直接基于 **`boring ^5.2` + `hyper 1.x` + `h2`**，对 `node_official` 封装 ~250 行保真 HTTP/1.1 请求头序列化器（`preserve_header_case` + 自定义写序） | 与 `meow-proxy` **100% 共享唯一一份 BoringSSL 静态库**，二进制最小、零重复符号风险，ClientHello 扩展与 cipher 顺序逐字节可控 | 需自行维护 Chrome 133 H2 `SETTINGS`/`WINDOW_UPDATE`/`PRIORITY` 参数封装（约 300 行）与抓包单测 |

---

## 二、防直连硬红线与 `EgressGuard` 并发门禁

1. **防直连 Fail-Closed 铁律**：
   * 账号请求**绝不回退**全局默认代理或本机直连；仅允许无账号上下文的系统请求（如 `models.dev`、OAuth 临时登录）走系统默认出口。
   * 未绑定出口节点的账号直接进入 `ImportCooldown`，且传输层对非回环（`127.0.0.1`/`::1`）与非 RFC 2606 域名（`.example`/`.invalid`/`.test`）直接返回 `ErrDirectDialProhibited`。
2. **`EgressGuard` 跨账号同出口串行门禁**：
   * **归一化出口键**：优先使用手工探测缓存的公网出口 IP `"ip:<canonical>"`（并监控出口 IP 漂移记 WARN），次之归一化代理键 `"proxy:<scheme>://<host>:<port>"`（或内嵌模式下的 `node_id`）。
   * **并发策略**：
     * **同出口 + 同 UID**：允许并发重入（`active_count += 1`），但每次发起前强制错峰 `250ms + rand(0..150ms)` 防瞬时齐发。
     * **同出口 + 不同 UID**：严格 FIFO 互斥串行，须等待前序账号 `active_count == 0` 且经过 `MinSwitchGap = 500ms` 静默间隔才放行。
     * **超时 Fail-Closed**：等待超过 `AcquireTimeout = 15s` 或请求取消直接返回 `ErrEgressGuardTimeout`，上层识别后**不罚号、不记连败**，记入本次请求的 `blocked_egress` 集合直接换不同出口账号。
   * **租约生命周期**：`EgressGuardPermit` 必须绑定到 SSE 输出流 `GuardedStream` 的 `Drop`，直到整个流彻底结束才释放。
3. **出口 IP 碰撞矩阵（`wb-api` 的出口探测实现，原 `wb-egress::matrix` 旧模块已清理）**：
   * 绝无后台自动探测，仅手工触发（并发上限 4，最大 8，请求 `https://api.ipify.org?format=json` 限 4KB、拒私网、期间若节点变动直接丢弃结果）。
   * 零网络消耗纯内存聚合，输出 `same_ip`（多号共 IP）与 `same_subnet`（IPv4 `/24`、IPv6 `/64` 同网段）风险预警。

---

## 三、核心评估：单进程内嵌 Rust 代理内核 vs 独立 Sidecar

### 3.1 原 Go `metacore`（Mihomo Sidecar）架构痛点复盘
原 Go 版为了做到“B 账号切换节点绝不断开 A 账号的 SSE 长流”，被迫绕了一套极重的架构：
* 预占 32 个 `127.0.0.1:{port}` 本地监听槽位（`slot-00..31`）与 48 位 Basic Auth 密码；
* 每次切节点执行 **7 步脆弱事务**：写新旧并集 `runtime/{provider}.yaml` → `PUT /providers/proxies/{id}` 热刷 → `PUT /proxies/{slot}` 切换 → 查接口 + 发两次本地 TCP `407/400` 双探针校验 → 落盘 `state.json` → 写账号文件 → 裁剪旧节点；
* 回滚任意一步失败只能 **`core.Stop()` 核爆强杀整个 Mihomo 进程**，波及所有在线账号；
* 每 2 秒全量轮询 `GET /connections` JSON 靠 `InboundName` 差分算流量，且测速时需 32 个一批动态挂/卸 `runtime/*.yaml`。

### 3.2 面向 Rust 单进程的最小内核抽象（`trait EgressDialer`）
剥离进程管理与 YAML 胶水后，业务层对代理内核的**全部真实依赖仅 6 个原子方法**：
```rust
#[async_trait]
pub trait EgressDialer: Send + Sync {
    /// 内存级增删/更新解析后的节点规格（无需写 runtime YAML）
    async fn upsert_nodes(&self, nodes: Vec<NodeSpec>) -> Result<()>;
    async fn remove_nodes(&self, ids: &[NodeId]) -> Result<()>;

    /// 原子绑定/解绑路由键（uid 或 system_default），解绑强制指向 RejectOutbound
    fn bind_route(&self, route_key: &RouteKey, node_id: NodeId) -> Result<()>;
    fn unbind_route(&self, route_key: &RouteKey);

    /// 核心数据面：按 route_key 直接拨出已穿透代理隧道的 AsyncRead+AsyncWrite 流
    /// 严禁回退直连：未命中绑定或节点缺失必须返回 Err(EgressError::RouteRejected)
    async fn dial_tcp(&self, route_key: &RouteKey, target: TargetAddr) -> Result<BoxedAsyncStream>;

    /// 单节点独立测速（直接用临时 NodeSpec 拨出，彻底取消挂/卸批测机制）
    async fn probe_node(&self, spec: &NodeSpec, probe_url: &str, timeout: Duration) -> Result<Duration>;

    /// 零轮询精确遥测：基于流封装层 AtomicU64 直接快照全局及逐账号上下行字节与活跃连接数
    fn snapshot_stats(&self) -> EgressStatsSnapshot;

    /// 紧急熔断：仅关闭指定 route_key 的连接或全局优雅关闭，不影响其他账号
    async fn close_route(&self, route_key: &RouteKey);
}
```

### 3.3 开源 Rust 代理内核单进程内嵌横向评估（截至 2026-12 一手调研）

| 评估维度 | **`meow-proxy` (meow-rs v0.32.0)** | **`clash-lib` (oxi-proxy/clash-rs v0.12.0)** | **`shoes` (shoes-rs)** | **独立 `meow-rs` Sidecar（对照兜底）** |
| :--- | :--- | :--- | :--- | :--- |
| **许可证** | MIT（商业/闭源极友好） | Apache-2.0 | MIT | MIT |
| **定位与 Crates 形态** | 17-crate workspace；`meow-proxy` / `meow-common` / `meow-transport` / `meow-dns` 均已发布 crates.io（2026-12 活跃更新） | 明确将 `clash-lib` 设计为嵌入式核心库，但重度依赖 `[patch.crates-io]` 私有 fork 的 `Watfaq/rustls` | 库形态完善（支持 FFI / 移动 VPN 嵌入） | 独立静态二进制（~6–8.5 MiB，空闲 ~9 MB RSS） |
| **TLS 加密底座** | **`boring ^5.2`（全栈唯一 BoringSSL，零 rustls）** | `rustls` + **`aws-lc-rs`**（2026-12 PR #1709 移除 `ring`） | `rustls` / 原生 | 进程隔离，零链接冲突 |
| **与 `wb-fingerprint` 符号兼容性** | **最高契合度！** 可与方案 2（`boring ^5.2` + `hyper`）**共享同一份 BoringSSL**；若用 `wreq` 需配 `prefix-symbols` | **高冲突预警！** `aws-lc-rs` 与 `boring-sys` 同时静态链接易发 C 符号冲突，需强启符号前缀并实测链接 | 同左（需防双 TLS 栈增大包体） | 无任何冲突 |
| **协议覆盖度（对比原 18 种白名单）** | **最全**：SS(AEAD/2022/SIP003)、Trojan、VLESS(Vision/REALITY)、VMess、Hysteria2、Snell v3-v6、AnyTLS、WireGuard、MASQUE、HTTP、SOCKS5（缺冷门 `ssr`/`mieru`/`ssh`/`tuic`） | SS、Trojan、VLESS、VMess、Hysteria2、TUIC、WireGuard、SSH、ShadowQUIC（部分需 git patch） | SS、Trojan、VLESS(REALITY/Vision)、VMess、Hysteria2、TUIC v5、Snell v3、AnyTLS、HTTP/SOCKS5 | 与 `meow-proxy` 一致，且开箱即用 |
| **单进程内存与无断流切节点** | **极优**：`ArcSwap<HashMap<RouteKey, Arc<dyn ProxyAdapter>>>` 纳秒切换，零回环端口、零双拷贝、零 32 槽位限制，旧 SSE 持旧 `Arc` 绝不断流 | 优：同可 `ArcSwap` 切换，但内嵌拉入整套 `clash-lib` router/DNS 体积偏重 | 优：可直连出站，但 Clash 订阅兼容性不如 Mihomo 系 | 需保留 127.0.0.1 监听与 REST API，双进程合算 RSS ~22–35 MB |
| **上游 API 稳定性与故障隔离** | ⚠️ `meow-rs#1027` 明确不对外部 embedder 承诺稳定 API（需锁精确版本 `=0.32.0`）；单进程下协议解析 bug 需 `panic="unwind"` + `catch_unwind` 防护 | 库边界相对清晰，但需跟随其 git fork patch | API 随开发分支变动较快 | **最强故障隔离**：内核崩不拖死主网关 |

### 3.4 架构拍板建议（单进程主推 + 双驱动解耦）
1. **终极主推架构（极致单文件单进程）**：
   * 以 **`EgressDialer` Trait** 为硬边界，默认编译内置 **`InProcessMeowDialer`**（直接依赖锁版本的 `meow-proxy` + `meow-common` + `meow-transport` + `meow-dns`，**只复用其出站协议适配器 `ProxyAdapter`，不启动它的 Listener/TUN/RuleEngine/Axum API**）。
   * 账号绑定表采用 `ArcSwap<HashMap<RouteKey, Arc<BoundOutbound>>>`：
     * **零本地端口**：`wb-fingerprint` 的自定义 `Connector` 直接调用 `egress.dial_tcp(&uid, target)`，跳过 loopback TCP + HTTP CONNECT 编解码，FD 减半、延迟下降、彻底突破 32 槽位硬顶！
     * **原子无断流切节点**：换节点只需原子替换该 UID 的 `Arc<BoundOutbound>`——在途 SSE 长流继续持有旧 `Arc` 平稳结束，新请求瞬间走新节点；若落盘失败则 CAS 滚回旧 `Arc`，**永不出现“回滚失败杀全核”的爆炸半径**！
     * **零轮询精确流量**：在 `dial_tcp` 返回的 `MeteredStream` 包装器中用 `AtomicU64` 在 `poll_read`/`poll_write` 直接累加字节与活跃连接数，消灭 2s 轮询与短连接漏计。
2. **必须落地的前置验证与安全兜底**：
   * **验证门禁（开工第 1 周 POC）**：验证 `boring ^5.2` 单一链接下 `meow-proxy`（VLESS REALITY / Trojan / SS / Hysteria2 / VMess / HTTP / SOCKS5）+ `wb-fingerprint`（Chrome133 + Node22 抓包比对）在目标 Linux `x86_64`/`aarch64` 上零符号冲突编译通过，并跑通 K01–K07 用例。
   * **协议白名单与订阅安全**：保留原 `subscriptions.go` 23 条私网禁令 + 3 跳重定向 + 4 MiB 限制 + Fake-IP (`198.18.0.0/15`) 自动 Cloudflare DoH 绕过 + 稳定节点 ID（`SHA256(provider_id + "\0" + provider_id + "/" + raw_name)[:12]`）+ 节点改名公共前缀（`>=4` rune 且 `>=60%` 唯一最优）自动迁移；对 `meow-proxy` 未涵盖的极冷门协议（如 `ssr`/`mieru`）明确标记 `unsupported_protocol` 并在目录高亮，**不静默直连**。
   * **Sidecar 驱动保留为可选 Cargo Feature (`egress-sidecar`)**：由于全部业务逻辑面向 `EgressDialer` 编程，若某特殊订阅强依赖冷门协议或遇紧急内核故障，可零改动业务代码平滑切至外部 `meow-rs` / `Mihomo` Sidecar 进程过渡。
