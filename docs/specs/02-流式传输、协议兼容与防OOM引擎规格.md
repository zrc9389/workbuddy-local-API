# 02 · 流式传输、协议兼容与防 OOM 引擎规格

> [返回 Agent 索引](./00-Agent阅读索引与实施约束.md) | 对应原源码：`internal/server/`、`internal/upstream/`、`internal/spool/`、`internal/jsonscan/`、`internal/conversation/`、`internal/resource/`、`internal/diskguard/`、`internal/modelpolicy/`、`internal/prompt/`

---

## 一、端到端请求主链路状态机

```mermaid
flowchart TD
    REQ["HTTP 请求进入<br/>/v1/chat/completions | /v1/responses | /responses | /v1/messages"] --> SEC["安全响应头注入<br/>nosniff / no-store / X-Request-Id"]
    SEC --> ADM["1. Admission 准入控制<br/>体长检查413 -> 预算估算(流式>256KB特权折算256KB/512KB)"]
    ADM -->|快路径直入成功| PAY["3. 载荷分流<br/>≤256KB留内存 | >256KB零拷贝落私有Spool"]
    ADM -->|高负载/并发满| SLOW["2. 慢路径落盘排队<br/>DiskGuard(507) -> Spool.Stage(receiving->queued)<br/>-> Notify FIFO Queue(不插队) -> 等Budget -> dispatch_intent"]
    SLOW --> PAY
    PAY --> META["4. 元信息提取 & 校验<br/>大请求走 jsonscan 流式提取<br/>StrictContext 校验(400) / ModelPolicy(403) / 11140全池闸(503)"]
    META --> ROUTE["5. 粘性路由 & 选号轮转 (MaxRotate=3)<br/>Session亲和(Sticky Busy Spillover不解绑)<br/>Water-Filling + SWRR + 10m单飞Token刷新"]
    ROUTE --> PREP["6. 上游载荷改写<br/>小请求内存改写 | 大请求流式PrepareSpoolFile(64KB+4KB窗口)<br/>ToolPairing / Thinking&Effort / 脱敏 / PromptCacheKey"]
    PREP --> SEND["7. 双指纹出站传输<br/>AccountLease + EgressGuard + BoringSSL(node_official/chrome_auto)"]
    SEND -->|401非SessionDead| R401["单次Refresh + 同号Replay"]
    SEND -->|Spool请求遇传输错| E502["502 upstream_result_unknown<br/>严禁重放!"]
    SEND -->|业务错误| ERR["18种ErrKind分类 + 退避/换号/WAF门禁/11140全池闸/内容降级"]
    SEND -->|200 OK| STREAM{"stream=true ?"}
    STREAM -->|是| PRE["首字节5s预检 Precheck<br/>解析校验首帧非error; 5s内空流/错可静默换号<br/>超5s下发 : ping 并锁死流"]
    PRE --> SSE["统一 IR 流式引擎<br/>30s逐帧写截止 / 5s+15s双保活 / Drop确定性释放全资源"]
    STREAM -->|否| AGG["ResponseSpool 聚合 (>256KB单字段溢盘)<br/>空结果触发 Starved 关思考抢救一次"]
```

---

## 二、准入控制、资源预算与零轮询 FIFO 排队规格

### 2.1 核心预算常量与大请求直通特权（解限 16MB+ 的底层机理）
| 参数 | 3.2.2 基线默认值 | 精确行为规则 |
| :--- | :--- | :--- |
| `DEFAULT_MEMORY_BUFFER_THRESHOLD` | `256 KiB` | 超过该体积自动切换至磁盘流式管线，不把完整请求拉入堆内存 |
| `MAX_WORKING_BYTES` (`work_limit`) | `256 MiB` | 默认内存工作预算；普通请求 `work_cost = max(n, 64 KiB) * 4`（饱和乘法） |
| `body_budget` | `max(2 * max_body_bytes, work_limit)` | 请求体内存总预算 |
| **流式落盘折算特权** | `body_cost = 256 KiB`, `work_cost = 512 KiB` | 4 条推理路由且 `Content-Length > 256 KiB` 时触发：先查 `DiskGuard`（不足即 `507` + 300s 节流告警），通过后只扣固定 256KB/512KB 预算，**使 16MB~数百MB 超大上下文永不撞 `256 MiB` 工作预算墙** |
| `MAX_CONCURRENT` | 默认 `8`（最低兜底 `4`，支持 `livecfg` 热改） | 严格 FIFO 不可插队（队列非空时新请求即使有空闲也不得插队） |
| `QUEUE_TIMEOUT` | `60s`（支持热改） | 排队超时或客户端断连立即退队并返回 `503 queue_timeout`，标记 Spool `cancelled` |
| `RESPONSE_LIMIT_BYTES` | `32 MiB` | 上游响应体硬上限，防上游异常无限灌包 OOM |
| `MIN_DISK_FREE_BYTES` | `1.5 GiB` | `DiskGuard`（1s 原子缓存 `statvfs`）底线，不足返回 `507 insufficient_storage` |

### 2.2 Rust 升级点：零轮询与 RAII 全链路守卫
* **淘汰 Go 版 20ms Ticker 轮询**：使用 `VecDeque<oneshot::Sender<Permit>>` + `tokio::sync::Notify` 实现 `StreamQueue` 与 `MemoryBudget` 的纯事件驱动唤醒。热扩 `max_concurrent` 时立即 `drain_waiters()`。
* **RAII `GuardedStream<S>`**：将 `StreamSlotPermit`、`BodyBudgetPermit`、`WorkBudgetPermit`、`PoolInFlightGuard`、`EgressGuardPermit`、`SpoolJobGuard` 统一封装进输出流结构体。无论流正常结束、客户端断开导致 Axum Drop Future、还是空闲超时取消，`Drop` 均保证 **100% 确定性零泄漏归还**。

---

## 三、三协议统一 IR 引擎（消除假 `http.Request` 递归与 Bug）

### 3.1 统一内部流式事件总线（`CanonicalEvent`）
Rust 4.0 **彻底废除** Go 版 `responses.go`/`messages.go` 构造假 `http.Request` + `httptest.NewRecorder` + `io.Pipe` 递归调用 `chatCompletions` 的反模式，改为：
```rust
pub enum CanonicalEvent {
    Created { id: String, model: String },
    ReasoningDelta { text: String },
    TextDelta { text: String },
    ToolCallDelta { index: usize, id: Option<String>, name: Option<String>, arguments_delta: String },
    Usage { prompt_tokens: u64, completion_tokens: u64, total_tokens: u64, cache_read: u64, cache_miss: u64, credit: Option<f64> },
    ErrorFrame { kind: ErrKind, raw_json: Bytes, gateway_hint: Option<String> },
    Finish { reason: FinishReason }, // Stop | Length | ToolCalls | ContentFilter
    Ping,       // 首字节前每 5s 下发 `: ping\n\n`
    Keepalive,  // 首字节后每 15s 下发 `: keepalive\n\n`
}
```
三大协议仅作为无额外管道拷贝的薄适配层：
1. **`POST /v1/chat/completions`**：直接消费 `CanonicalEvent`，执行 `strip_tool_call_names`（每个 `index` 仅首片保留 `name`）、`first_id` 续传与白名单字段规范化（`ErrorFrame` 绕过白名单并附 `gateway_hint`）。
2. **`POST /v1/responses` & `/responses`**：
   * 入站：`instructions`→`system`；`input` 展开（`function_call`/`custom_tool_call`→assistant `tool_calls`，`function_call_output`/`custom_tool_call_output`→`role:tool`，`input_text`/`output_text`→`text`，`input_image`→`image_url`）；`max_output_tokens`→`max_tokens`；`reasoning.effort`→`reasoning_effort`；`custom` freeform 工具包装为单字段 `{input: string}` schema，出站还原为 `custom_tool_call`。
   * 历史衔接：通过 `ConversationStore` 管理 `previous_response_id`（热缓存默认 128 条 / 32MiB / 24h LRU；磁盘归档单条 ≤260MiB、总量 ≤4GiB / 100,000 条、代际 manifest 隔离；写入与读取均走 `jsonscan` 流式校验 SHA-256；满时拒绝新写绝不静默删旧，WB-05-05）。
   * 出站：单趟实时状态机同时向客户端推 `response.created` / `reasoning_summary_text.delta` / `output_text.delta` / `function_call_arguments.delta`，待历史落盘成功后再发 `response.completed`。
3. **`POST /v1/messages`（Anthropic 协议）**：
   * 入站：`system`→`system`；`thinking`/`document(text)`→文本；`image(base64/url)`→`image_url`；`tool_use`→`assistant.tool_calls`；`tool_result`→`role:tool`；`tool_choice`(`any`→`required`)；`stop_sequences`→`stop`；`thinking: false` 归一 `disabled`。
   * 出站（**顺带修复 Go 版两处缺陷**）：
     * 正确把 `CanonicalEvent::ReasoningDelta` 映射为 Anthropic `thinking_delta` 内容块；
     * 正确根据 `FinishReason::ToolCalls` 输出 `stop_reason: "tool_use"`、`Length` 输出 `"max_tokens"`，不再硬编码 `"end_turn"`。

---

## 四、出站 Payload 改写管线（必须严格保持执行序）

1. **基础参数规范化**：剥 `cn:`/`global:` 前缀 → 强制 `stream: true` → `max_completion_tokens` 翻译 → GPT 系 `<16` 抬升至 `16` → 缺 `max_tokens` 用目录 `max_out` 补齐 → 注入 `stream_options: { include_usage: true }`。
2. **工具与角色规范化**：`tool_choice: "none"` 时一并删 `tools`/`functions`；对象式 `tool_choice.function` 扁平化；修复 schema `pattern`/`patternProperties` 中 `\_`→`_`，为缺 `type` 的 `enum` 推断类型；`role: "developer"`→`"system"`；字符串 `image_url` 包装为 `{"url": ...}`。
3. **Tool Pairing 三步防 11148**（非 `StrictContext` 模式）：
   * **相邻合并**：合并连续无正文 `assistant(tool_calls)`，以及「无正文 `assistant(tool_calls)` + 紧邻纯字符串 `assistant`」（换行拼接 `reasoning_content`）。
   * **结果重排**：把插入在 `assistant(tool_calls)` 与同批 `role:tool` 之间的非 tool 消息整体移至该批 tool 结果后（遇下一组 `assistant(tool_calls)` 立即停止）。
   * **对称孤儿清理**：取 `call_ids ∩ result_ids`，无结果的 call 从 `tool_calls` 剔除，无主的 `role:tool` 整条删除。
   * （`StrictContext` 开启时禁用静默修复，改走 `validate_strict_history` 严格校验，不合法直接回 `400 history_integrity`。）
4. **Thinking / Effort 强类型状态机**：
   * 档位序：`None(0) < Minimal(1) < Low(2) < Medium(3) < High(4) < XHigh(5) < Max(6)`；别名表 `ultra/ultrathink/extreme/maximum→Max`、`extra_high/x-high→XHigh`、`light→Low`、`off/disabled/disable/false→None`。
   * 关闭意图判定：`enable_thinking=true` 最高优先级覆写关闭；否则 `thinking.type=disabled` / `thinking=false` / `budget_tokens=0` / `enable_thinking=false` / `reasoning_effort=none|0|false` 均判关闭。
   * DeepSeek 系：关闭时强写 `thinking: { type: "disabled" }` 删双 effort 键；开启时保 `thinking.type = "enabled"`（保留 `adaptive`）并补默认 effort（回落 `high`），且为每条 `assistant` 回填 `reasoning_content` + 非空 `reasoning`（空时单空格 `" "` 过长度校验）。
   * 非 DeepSeek（`kimi/glm/minimax/mimo/step/space-bunny`）：`reasoning` 缺失而 `reasoning_content` 非空时镜像写入 `reasoning`（不造占位符）。
   * 能力表三级合并（远端探测 > 分 realm 静态表 > 未知模型 `["low","high","max"]`）：不支持档位**向上取最近支持档**，超顶封顶。
   * 输出预算抬升：开启思考且客户端显式 `max_tokens >= 16` 时，下限抬升为 `Minimal/Low: 4096, Medium: 6144, High: 8192, XHigh: 12288, Max: 16384`（受目录 `max_out` 封顶）。
5. **脱敏、空段修补、缓存键与官方字段**：
   * 脱敏：使用 `aho-corasick` 自动机替代 Go 多次字符串遍历/正则，替换竞品 CLI 身份句与 `11128→11-128`，剥除 `x-anthropic-billing-header`、`cc_*=`、`<model_identity>`、`metadata.user_id`/`userId`。
   * 空文本段防 11151：空 `type:"text"` 补单空格 `" "`。
   * 前缀缓存键：`conv-<uid_first8>-<sha256[:16]>`（上游缓存命中降费 ~17×）。
   * 官方字段补齐：`cache_retention: "long"`、`reasoning_summary: "auto"`、`extra_vars.harnessMetadata`（固定键序）、末条为 `user` 时补 `extra_vars.initiator: "user"`；JSON 序列化禁 HTML 转义（`<`/`>`/`&` 原样输出）。
   * 截断工具清理：非流式聚合遇 `length` 或未见 `[DONE]` 时，剔除 `arguments` 非空且非合法 JSON 的 `tool_call`。

---

## 五、大请求（>256KB）防 OOM 流式管线与 `Spool` 崩溃不变量

1. **`wb-jsonscan`（RFC 8259 流式偏移扫描）**：
   * `32 KiB` 缓冲单遍扫描返回 `Span { key, start, end }`，硬顶 `max_items = 65536`、`max_depth = 10000`、`max_key_bytes = 64 KiB`；文件间搬运直接按偏移段流式拷贝。
2. **大请求流式改写（`PrepareSpoolFile`）**：
   * 单条消息/工具 `<= 2 MiB` 局部反序列化改写；`> 2 MiB` 走巨型字段流式写回，字符串字段采用 **64 KiB 窗口 + 4 KiB Overlap** 状态机流式脱敏（正确处理 `\uXXXX` UTF-16 代理对与 UTF-8 字符边界），16 KiB 分块转义写回私有临时文件。
   * **修复 Go 遗留隐患**：大请求派生粘性键复用统一 `sanitize_system_for_derive_key` + `"d-"` 前缀；内容误报降级重试同步更新大请求 Prompt 改写标志；所有临时文件统一落实例私有 `tmp/`。
3. **压力排队持久化 `wb-spool`**：
   * 默认配额 `MaxBytes = 1 GiB`、`MaxJobs = 32`；收据状态机：`Receiving → Queued → DispatchIntent → (Committed | Cancelled | Unknown)`。
   * **崩溃恢复铁律**：启动 `open()` 清理所有 `.json.tmp`、孤儿 `.body` 和 `DispatchIntent` 之前状态；仅保留 `DispatchIntent`/`Unknown` 并统一转 `Unknown`（**永不自动重放不确定是否已达上游的请求**）。
   * **首读 SHA-256 缓存**：`verified: bool` 避免轮转换号时重复扫盘校验。
4. **大响应溢出 `ResponseSpool`**：
   * 聚合路径中 `content` / `reasoning` / 单个 `tool_call.arguments` 超过 `256 KiB` 自动溢出至私有临时文件 `0600`，回包时以 16 KiB UTF-8 安全分块流式转义写出。

---

## 六、18 种错误分类优先级与 5 大保护状态机

### 6.1 `ErrKind` 严格判定优先级（自上而下，严禁颠倒）
| 优先级 | `ErrKind` | 触发特征 | 账号池动作 | 轮转/响应行为 |
| :---: | :--- | :--- | :--- | :--- |
| 1 | `ModelBlocked` | 400/404 含 `11102`/`service info not found`，或非 429 含 `11158` | 账号+模型负缓存（`2m×2^n`，顶 `10m`） | 换号重试 |
| 2 | `UpstreamBusy` | `6020`/`6021`/`11134` 或 `queue.waiting/full`/`overloaded` | **不罚号、不解绑粘性** | 有 `Retry-After` 直接 `429`，否则退避换号 |
| 3 | `HardCredit` | HTTP `402`、`429+14018`、或非 429 含硬余额耗尽标记 | 清零或硬冷却至次日 CST `04:00`（`CoolHard`） | 换号重试 |
| 4 | `SessionDead` | `12153` / `Offline user session not found`（先于 429 判） | `note_session_dead`（连续 3 次永久 `locked`） | 换号重试 |
| 5 | `AccountFault` | 显式封号 / `11140 request illegal` / `unusual activity` / `14017` | 封号或禁用（`11140` 喂全池暂停闸）；`14017` 软冷却 | 换号或全池暂停 |
| 6 | `SoftRate` | HTTP `429` 或软限流标记（`14003` 模型繁忙；`6004` 模型级限流） | 模型级或账号级软冷却（对齐 `resetAt` 上限 2h，无则指数退避） | 换号重试 |
| 7 | **确定性请求错误(6类)** | `PromptTooLong`(11115) / `ToolMismatch`(11148) / `ImageInvalid`(11135) / `ModelParamInvalid`(11133/11150) / `EmptyContent`(11151) / `BadParams`(11101) | **零惩罚** | **不轮转**，立即 `400` 透传 + `gateway_hint` |
| 8 | `NotFound` | HTTP `404` | 固定短冷却 `60s` | 换号重试 |
| 9 | `ServerError` | HTTP `5xx` | `note_error`（喂熔断器） | 退避换号 |
| 10 | `WafBlock` | HTTP `403` 且无 `"code":`/`"msg":` 业务信封 | **不禁用**，`Retry-After` 或 `60s ± 25%` 软冷却 + 喂 `WafIpGate` | 触发 IP 闸则立即止损 |
| 11 | `ContentBlocked` | HTTP `400` + 审核拦截文案 | **不罚号** | 首遇触发降级重试，二次仍拦回 `400` |
| 12 | `ClientOther` | 其余 `4xx` | `note_failures` 累计连败 | 换号重试 |

### 6.2 五大保护状态机参数红线
1. **轮转退避与传输止损**：`backoff(i) = min(500ms × 2^i, 8s) × uniform(0.75, 1.25)`；上游超时（客户端未断但响应头/空闲看门狗超时）**立即止损不换号不罚号**；跨 `>= 2` 账号全传输失败且 0 成功时跳过 `note_failures` 防网络抖动连坐全池（WB-03-06）。
2. **`WafIpGate`**：`60s` 滑窗内 `>= 2` 个不同 UID 撞 WAF 403 → 激活 `60s` IP 级拦截（不续期），立即终止轮转回 `waf_ip_blocked`。
3. **`RestrictGate`（11140 防连坐）**：`15m` 滑窗内 `>= 2` 个不同 UID 触发受限/封号 → 全池暂停派发 `30m`（可配，不续期），新请求直接 `503 account_restricted_hold` + `Retry-After`。
4. **`DegradeGate`（内容误报降级）**：`passthrough`/`append` 首遇 `ContentBlocked` → 激活降级至**次日 CST `00:00`**，用 `prompt.degraded` 替换 system 同请求重试（含大请求路径）。
5. **`StarvedRescue`（思考饥饿抢救）**：非流式聚合结果 `content` 与 `tool_calls` 均空且（`finish_reason == Length` 或含非空思考正文），且预算 `>= 16`、支持关思考（DeepSeek）、未开流 → 自动写 `thinking: disabled` 删 effort 同号重试一次。
