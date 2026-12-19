# 06 · 持久化双方案评估、移动端 SPAKE2 与验收矩阵

> [返回 Agent 索引](./00-Agent阅读索引与实施约束.md) | 对应原源码：`internal/mobile/`、`internal/panel/{mobile_*,retention,snapshots,opslog_hooks}`、`internal/usage/`、`internal/opslog/`、`internal/reqlog/`、`internal/localauth/`、`internal/redisstore/`

---

## 一、持久化层双方案深度对比评估（留待实现前拍板）

无论最终选定哪套方案，Rust 4.0 必须在 `wb-storage` 中抽象统一的 **`Repository` Trait**（业务层不感知底层存储形态），并且**必须满足 3 条共同硬约束**：
1. 保留 `schema_version`、一次性旧 3.2.2 JSON 数据只读试迁移器（生成差异报告、幂等重跑无重复、中断可回退，见 4.0 草案第 6 节）；
2. 关键凭据文件（`auths/workbuddy-<uid>.json` + `.bak`）与大流缓冲（`spool/*.body`、对话大归档 `.archive/*.json`）**始终保持文件系统独立存储**（避免数据库单文件被数百 MB 二进制大对象撑爆，且方便手工运维核查/恢复凭据）；
3. 严格执行 4 套差异化保留与清理周期（严禁一刀切）。

### 1.1 双方案多维对比表

| 评估维度 | 方案 A：**SQLite WAL 统一本地存储**（推荐架构升级方向） | 方案 B：**多 JSON / JSONL 原子落盘**（对齐 3.2.2 形态） |
| :--- | :--- | :--- |
| **适用数据集合** | `pool_state`、`daily_plan`、`scheduler_state`、`maintenance_cooldown`、`maintenance_status`、`daily_history`、`session_bindings`、`usage_buckets`、`ops_logs`、`req_error_logs`、`model_policy`、`egress_catalog_bindings`、`deletion_journal`、`deletion_blacklist`、`mobile_devices` | 沿用 3.2.2 约 18 个独立 JSON/JSONL 文件 + `.tmp`/`fsync`/`rename` 原子替换 |
| **跨模块原子一致性** | **极强（ACID 单事务）**：例如“消费日计划槽位 + 写冷却记录 + 记任务历史 + 排刷新票”一次提交，彻底消灭 Go 版断电跨文件不一致窗 | **弱**：4 个调度/维护文件分次落盘，断电瞬间可能“计划已标执行但冷却未落盘”，需额外启动自愈钩子兜底 |
| **写放大与磁盘寿命** | **极低**：WAL 增量追加页写（4KB 页），每分钟/每秒单账号状态变更无需重写整张大 JSON；后台定期 `PASSIVE` checkpoint | **较高**：`daily_plan.json`、`cooldown.json`、`maintenance-status.json`、`state.json` 每次变更全量序列化 + `fsync` + `rename` |
| **差异化清理与多维查询** | **极简高速**：24h 用量/运维/错误日志、48h 维护态、14d 冷却条目均为单条带索引 `DELETE WHERE expires_at < ?`；前端按模型/账号/时间筛查零全表反序列化 | 需手工维护按天分片 JSONL + 定时整文件流式重写（`.retention.tmp`）+ 内存环形缓存 |
| **二进制体积与依赖** | 引入 `rusqlite`（bundled SQLite3，增量约 +1.2~1.6 MiB），C 编译链（与 BoringSSL 共用同一套 gcc/clang） | 零额外 C 库依赖（纯 `serde_json`） |
| **人工可读性与紧急修复** | 需 `sqlite3` CLI 查看；可通过 `VACUUM INTO` 生成在线热备份副本 | 直接 `cat`/`jq` 肉眼可看可改（对极客手工排错友好） |
| **Docker 单文件挂载 / 故障恢复** | WAL 需目录挂载（`.db` + `-wal` + `-shm`）；损坏恢复依赖周期热备副本 | 需特殊处理 `EBUSY` 降级原地 `O_TRUNC`；单文件损毁影响面局部化 |

### 1.2 差异化保留与清理周期精确规范（WB-14-01 ~ WB-14-05）

| 数据类别 | 3.2.2 精确保留期 | 清理驱动器与边界规则 |
| :--- | :--- | :--- |
| **用量统计 (`usage`)** | `logging.retention_window`（默认 **24h**） | `RetentionManager` 每 1m 执行滚动聚合与过期桶删除（按 `last_seen`）；未知字段透传防破坏 |
| **运维审计日志 (`ops_logs`)** | **24h** | 每 1m 裁剪；内存留最近 500 条未过期项；强制凭证/URL 脱敏；单条 ≤32 KiB |
| **请求错误归档 (`req_logs`)** | **24h**（生产强制 `ErrorsOnly=true`，成功仅计汇总） | 1m 定时 + 最早到期精确定时器；硬顶 **1000 条 / 16 MiB 总量 / 8 KiB 单条**，读时先滤过期再删 |
| **维护运行快照 (`maintenance_status`)** | **48h**（`prevExecutionRetention`） | 启动与每 1m 检查，超 48h 归零重置；`daily_history` 保留最近 **3 天** |
| **中断续跑检查点 (`checkpoints`)** | **24h** | 存未完成 `(step, uid)` 列表，重启不自动重放，仅显式续跑 |
| **已删凭证隔离区 (`deleted-accounts/`)** | **7 天** | 启动清理 + 后台按最早到期时刻精准定时删除 |
| **已删账号黑名单 (`deletion_blacklist`)** | **永久墓碑** | 仅 `restore_deleted=true` 成功入池或 OAuth 全新登录完成后清除 |
| **维护冷却库 (`maintenance_cooldown`)** | **14 天**（`entries`/`schedule_skips`/`scans`） | 注意是“条目保留 14 天”而非冷却 14 天；进程内并发占坑 `reservation_ttl = 10m` |
| **日计划与刷新易失态 (`daily_plan`/`scheduler_state`)** | **CST 自然日** | 跨日滚动重置，保留 `carry_blackcat`/`carry_token` 与 `prev_day`；主文件损毁自愈读 `.bak` |
| **粘性会话 (`bindings`)** | 显式 **12h** / 派生 **10m**（上限 4096 条） | 每 5m GC |
| **对话历史 (`conversations`)** | 热缓存 **24h**（128 条 / 32 MiB）；磁盘归档上限 **4 GiB / 10 万条** | 内存淘汰不删归档；归档满时拒新写绝不静默删旧 |
| **移动设备 Token (`mobile_devices`)** | **90 天**（自签 TLS 证书 10 年） | 仅存 `SHA-256(token)`，支持热吊销立即掐断 SSE |

---

## 二、Android 移动端 WBS2 SPAKE2 协议精确规格（`wb-mobile`）

> **⚠️ 最高级别避坑警告**：**严禁直接使用标准 `spake2` crate 或 `ed25519-dalek`！** 标准 `spake2` crate 基于 Ed25519/Ristretto255，而现有 Android APK (`Spake2Math`) 与 Go 3.2.2 服务端采用的是**自定义 NIST P-256 + Try-and-Increment 盲化点 + 自定义 WBS2 Transcript**。必须用 `p256` crate 按下述字节级规范精确实现，确保现有 APK 零改动直连。

### 2.1 传输安全与热轮换证书
* **独立监听**：默认 `0.0.0.0:27864`，强制 **TLS 1.3**（`rustls::version::TLS13`，ALPN `["http/1.1"]`，1 MiB 请求体上限）。
* **自签证书**：`rcgen` 生成 **ECDSA P-256**（PKCS#8 PEM，10 年期，SAN 含 `localhost`/`127.0.0.1`/`::1`/`0.0.0.0`）。
* **SPKI 通道绑定**：`channel_binding = SHA256(leaf_cert.raw_subject_public_key_info)`（32 字节，以无填充 `base64url` 暴露为 `spki_sha256`）。
* **热轮换**：自定义 `rustls::server::ResolvesServerCert` 持有 `ArcSwap<CertifiedKey>`，调用 `rotate_identity()` 原子换盘并切换指针，下次 TLS 握手零停机生效。

### 2.2 WBS2 NIST P-256 SPAKE2 逐字节数学规范
1. **点编码**：NIST P-256 未压缩格式 **65 字节** `0x04 || X(32B BE) || Y(32B BE)`，网络传输使用无填充 `base64url`。
2. **Try-and-Increment 盲化点 `hash_to_curve(label)`**：
   * 固定标签：`M` 用 `"WorkBuddy-SPAKE2-M-v2"`，`N` 用 `"WorkBuddy-SPAKE2-N-v2"`。
   * 循环 `counter: u8 in 0..=255`：计算 `h = SHA256(label || 0x00 || counter)` → `x = uint256_be(h) mod p` → 解 $y^2 \equiv x^3 - 3x + b \pmod p$（利用 $p \equiv 3 \pmod 4$ 算 $y = \text{rhs}^{(p+1)/4} \bmod p$ 并验证 $y^2 \equiv \text{rhs}$）→ 若 $y$ 为奇数取 $p - y$（强制偶数 $y$），返回点 $(x, y)$。
3. **口令标量 $w$**：6 位数字配对码 `code`，`okm = HKDF-SHA256(ikm=code.as_bytes(), salt=pairing_id.as_bytes(), info="WorkBuddy-SPAKE2-v2-password", len=48)`，$w = (\text{uint384\_be}(okm) \bmod (n - 1)) + 1$。
4. **交换与共享点**：客户端发 $X = xG + wM$；服务端选随机 $y \in [1, n-1]$，算 $Y = yG + wN$，验证 $X$ 在曲线上且非无穷远点，计算 $K = y \cdot (X - wM)$。
5. **Transcript 哈希**：
   `tr = b"WBS2" || u16be(len(pairing_id)) || pairing_id || u16be(65) || X_bytes || u16be(65) || Y_bytes || u16be(32) || channel_binding`
   `th = SHA256(tr)`。
6. **确认密钥与常量时间比对（`subtle::ConstantTimeEq`）**：
   `okm64 = HKDF-SHA256(ikm=K_bytes(65B), salt=th, info="WorkBuddy-SPAKE2-v2-confirm", len=64)`，拆为 `client_key = okm64[0..32]`、`server_key = okm64[32..64]`；
   * `server_confirm = HMAC-SHA256(server_key, th || b"server")`
   * `client_confirm = HMAC-SHA256(client_key, th || b"client")`
7. **防爆破状态机**：配对码 60s 有效、成功即关窗；单 IP 连续失败 3 次触发 `[60s, 5m, 30m]` 阶梯冷却（429 + `Retry-After`）；60s 内 10 个不同 IP 失败自动关窗；挂起会话上限 256（单 IP 16）；`start`/`finish` 强校验同 IP；设备 Token 格式 `wbt_<32B base64url>`，ID `dev_<9B base64url>`，仅存 `SHA-256`。

### 2.3 移动端节流 SSE 与路由契约（剥离 `httptest` 环回）
* 历史环形缓冲 512 条，支持 `Last-Event-ID` 补发；**无活跃订阅者时完全不轮询后端**（WB-13-03）。
* `telemetry` 每 **5s** 推送（复用 1s 节流采样值防 CPU 尖刺）；`overview`/`accounts`/`usage(24H&6H)`/`proxies`/`packages` 首连 + 每 **60s** 推送并按规范 JSON SHA-256 摘要去重；`tasks`/`logs` 用 `revision` 跳过未变更扫描。
* 连接护栏：15s `: keepalive`、10s 写截止、单连接上限 **2 分钟**（到期发 `event: stream_end` + `reason: "max_duration"` 优雅断开）；设备吊销通过 `broadcast`/`CancellationToken` 毫秒级掐断该设备所有 SSE（WB-13-02）。
* **必须完整保留的全部 `/api/v2/*` 移动端路由**（直连 `wb-control` 领域 Service）：`ping`、`pair/{start,finish}`、`keepalive`、`overview`、`accounts`、`accounts/{uid}`、`accounts/{uid}/{rebind,disable,enable,force-enable,refresh}`、`maintenance/{status,run,pause}`、`tasks`、`tasks/{run,pause,toggle}`、`proxy/{providers,nodes,probe}`、`proxies`、`proxies/test`、`usage`、`packages`、`logs`、`logs/{id}`、`settings`（带 `expected_revision` 409 冲突检查）、`refresh`、`devices`、`events`、`stream`。

---

## 三、全量回归与上线验收门禁（映射 4.0 草案 + 3.2.2 基线 86 条规则）

Agent 完成任意阶段代码后，必须通过以下自动化验证集（全部基于 `MockClock` + 本地合成上游回显服务 + 合成订阅，**严禁在测试中触碰真实账号或公网腾讯上游**）：

| 验证组 | 覆盖编号 | 必须通过的自动化断言 |
| :--- | :--- | :--- |
| **G1 代理与指纹门禁** | K01–K07、WB-02-01..07 | ① 未绑账号零外拨、出口失效绝不直连；② 两订阅同名节点刷新不漂移；③ A 接收长流期间 B 换节点、A 再换节点，A 原流不断且后续新流走新节点；④ 并发争抢空闲节点返回 409 且保留原绑定；⑤ 抓包校验 `node_official`（18 ciphers / 无 GREASE / H1 精确混合大小写+4 套头序）与 `chrome_auto`（Chrome 133 H2 SETTINGS+伪头序）与 Go 基准逐字节一致 |
| **G2 流式与防 OOM 门禁** | T10、R11、R15、WB-04-01..05、WB-05-01..05 | ① 16MB~64MB 合成大请求走流式 Spool，进程 RSS 增量 `< 16 MiB`；② 首字节 5s 预检拦截首帧 error 并静默换号，首字节后客户端取消 100ms 内归还全部并发/预算/出口/连接租约；③ Spool 崩溃重启保留 `dispatch_intent` 为 `unknown` 绝不重放；④ 三协议（Chat/Responses/Anthropic）普通文本、thinking、工具调用、截断清理与 `previous_response_id` 归档全通过 |
| **G3 错峰与恢复门禁** | T06、T08、R06–R08、WB-06-01..06、WB-07-01..06、WB-08-01..06 | ① 模拟时钟跨日（23:15 → 00:01 → 06:30 → 07:50 → 08:00），校验 `CarryBlackcat`/`CarryToken` 与昨日/昨夜快照归属；② 24 排列连续两天无重复顺序；③ `auto_gap` 40–80s 与 `AccountGate` 15–30s 临近截止绝不压缩；④ 模拟断电容量充足/不足两场景，验证不集中惊群且落选标 `DowntimeMissed`；⑤ `Global` 账号不再误触发 `Checkin` |
| **G4 积分与极简刷新门禁** | T02、T07、R09、R10、WB-09-01..06、WB-10-01..06 | ① 连续刷新概览/账号池/切换已绑定节点，上游计费请求计数增量严格为 `0`；② `100` 基数 + `5` 显式奖励 + 校准 `105` 总增长仅 `5`；③ 未知余额不触发低额拦截，精确 `0` 触发拦截；④ 逐包最早到期扣尽后自动退出 3× 临期优先；⑤ 60s 成功窗命中零请求、重启过期票重排 20–40s |
| **G5 持久化、清理与移动端门禁** | T03、T04、T05、T09、T11、R01–R03、R12–R14、WB-01/11/12/13/14/15 | ① 24h / 48h / 7d / 14d 四套过期边界与恢复账号清墓碑（14 人分母不掉为 13）；② 试迁移幂等、写中断后从旧副本恢复零重复；③ 用 Go 3.2.2 与 Android `Spake2Math` 真实测试向量互验 Rust WBS2 P-256 SPAKE2 全握手 + 吊销立刻断 SSE + `expected_revision` 409 冲突；④ 同机 Linux cgroup 对比 3.2.2 测量冷启动、空闲 10m、14 号并发长流的整机 RSS/CPU/首帧延迟 |
