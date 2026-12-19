# WorkBuddy Rust 4.0 本地 Linux 编译验证与内存基准报告

> 测试日期：2026-12-18  
> 测试环境：本地 VMware Ubuntu 24.04 LTS 虚拟机（`ubuntu-local` / `192.168.189.128`，Linux `6.8.0-155-generic`，4 vCPU，8 GB RAM）  
> 严格遵守本地执行原则：**未触碰、未部署任何云端 VPS**。

---

## 1. 静态与负载内存基准对比（同机实测）

在同一台本地 Ubuntu 24.04 虚拟机上，于清理旧环境前实测原 Go 3.2.2 生产运行态（`wb2api` + `mihomo` Sidecar），随后在同一虚拟机编译并运行 Rust 4.0 单进程优化 Release 二进制（`wb-app`）：

| 指标 | Go 3.2.2 原版（`wb2api` + `mihomo`） | Rust 4.0（`wb-app` 单进程） | 变化幅度 |
| :--- | :---: | :---: | :---: |
| 进程架构 | 双进程（`wb2api` + `mihomo` Sidecar） | **单进程**（内置 `InProcessEgress` + SQLite WAL + TLS 1.3） | 消除 Sidecar IPC |
| Release 二进制体积 | Go + Mihomo 双二进制 | **`7.94 MB`**（`8,323,096 B`，`lto=thin` + `strip=symbols`） | 单文件交付 |
| 冷启动静置 `VmRSS` | `62,904 KB`（**`61.4 MB`**，其中 `wb2api` 19.9 MB + `mihomo` 41.5 MB） | **`9,176 KB`（`8.96 MB`）** | **`-85.4%`** |
| 处理 **16 MB** 大请求后 `VmRSS` | — | **`11,640 KB`（`11.37 MB`）** | 稳定可控 |
| 全程峰值 `VmHWM`（含 16 MB 请求） | — | **`11,740 KB`（`11.46 MB`）** | **峰值增量仅 2.5 MB** |

> 关键结论：当客户端发送 **16 MB** Anthropic 请求体时，`wb-api` 超过 `256 KB` 阈值后自动流式落盘至 `tmp/req-*.spool`（响应头 `X-WorkBuddy-Spool-Spilled: 1`），全程峰值内存 `VmHWM` 仅从 `8.96 MB` 上升至 `11.46 MB`（增量仅 `2.5 MB`），请求结束后通过 RAII `Drop` 自动清理落盘临时文件（残留 `0` 个）。

---

## 2. 7-Crate 单元测试与集成测试结果（实测全绿）

在本地 Ubuntu 24.04 虚拟机执行 `cargo test --workspace`，**0 编译错误、0 编译警告、64/64 测试全部通过**：

| Crate | 测试数 | 状态 | 核心验证点 |
| :--- | :---: | :---: | :--- |
| `wb-domain` | 15 | PASS | `RefreshIntent::decide`（5 类漏拉取修复与 Realm 隔离）、额度 EMA/过期包/奖赏去重、`DeviceProfile` 无碰撞、CST 时区边界、`LiveConfig` 重启字段校验 |
| `wb-storage` | 5 | PASS | SQLite WAL 单写线程 + 并发读 + 持久化 `Revision`、4 级保留策略（24h/48h/3d/14d + 1000 条/16 MB 硬上限）、凭证原子 `.tmp`/`.bak` 与 7 天隔离区、v3.2.2 只读幂等迁移 |
| `wb-egress` | 2 | PASS | `InProcessEgress` 路由解析、Fake-IP 过滤、公网出口冲突矩阵 |
| `wb-upstream` | 23 | PASS | 流式 JSON 边界扫描、`DispatchSpool`/`ResponseSpool`、脱敏规则、端点指纹分类、HTTP/1.1 原始头序保留、SSE 统一解析与 `GuardedStream` |
| `wb-engine` | 12 | PASS | `RefreshQueue`（成功后才提交 + 45-90s/180-300s 有界重试）、`DailyPlan` 24 张去昨日化牌组、`AutoGapGate`、`WafIpGate`/`RestrictGate` 半开探针、Peak EWMA 账号池、12 阶段可恢复注销 |
| `wb-api` | 7 | PASS | PBKDF2-600k + HttpOnly + CSRF + 5 次锁定、WBS2 NIST P-256 SPAKE2 完整握手与分级锁定、TLS 1.3 ECDSA P-256 SPKI 热轮换、Anthropic `thinking_delta` + `stop_reason: "tool_use"`、控制面 401/403/409/12 阶段删除、512 KB 流式落盘集成测试 |
| `wb-app` | — | PASS | `clap` CLI、孤儿 `tmp/` 清理、1 分钟保留协程、HTTP + Mobile TLS 1.3 双监听与优雅退出 |
| **合计** | **64** | **100% PASS** | **0 failed / 0 ignored / 0 warnings** |

---

## 3. 本地 Linux 9 项端到端实测验收（Release 二进制）

执行脚本 `work/scripts/e2e_verify_linux.py`，直接驱动 `/opt/workbuddy-v4/src/target/release/wb-app`：

1. **`--version` 与体积检查**：输出 `workbuddy 4.0.0`，体积 `7.94 MB`。
2. **`--migrate-from` 只读幂等迁移**：首次扫描 2 份旧版 JSON 导入 2 份；二次执行幂等跳过 2 份，不改动源目录。
3. **静置内存基线**：冷启动稳定后 `VmRSS = 9,176 KB (8.96 MB)`，较原 Go 3.2.2（`61.4 MB`）降低 **85.4%**。
4. **第 21 版模块化前端托管与安全响应头**：`GET /`、`/js/main.js`、`/styles/tokens.css`、`/styles/pages.css`、`/js/api/live-provider.js` 均返回 `200`，并附带严格 `Content-Security-Policy`、`X-Frame-Options: DENY`、`X-Content-Type-Options: nosniff`。前端全部 **31 个 ES Module JS 文件**通过 `node --check` 零语法错误验证。
5. **鉴权、CSRF 与零上游面板刷新**：未登录返回 `401`；首次登录签发 `HttpOnly` Cookie 与 `csrf_token`；缺 CSRF 写操作返回 `403`；`POST /panel/api/refresh` 返回 `upstream_calls_triggered: 0`。
6. **控制面完整链路**：
   - 批量导入 2 个账号（`cn_personal` + `global`）与出口节点 `node-hk-03`；
   - 账号绑定 `node-hk-03` 成功（`200`），第二账号无 `force` 抢占同一节点返回 `409 Conflict`（1:1 独占保护）；
   - `GET /panel/api/maintenance/status` 返回真实 `schedule_slots[]`；
   - 手动触发 `token` 任务返回 `403 Forbidden`；触发 `activity` 任务仅对 `cn_personal` 账号入队刷新工单（`enqueued_refreshes: 1`，Global 账号不浪费上游查询，彻底验证 Bug #1 与 Realm 隔离）；
   - `POST /panel/api/models/refresh` 首次 `200`，2 分钟内二次调用返回 `429` 冷却保护；
   - `PATCH /panel/api/settings` 携带过期 `expected_revision` 返回 `409` 且附带 `latest` 最新状态，携带正确版本返回 `200`；
   - `DELETE /panel/api/accounts/uid_cn_01` 返回全部 12 阶段 `done`，凭证原子移入 `deleted-accounts/` 7 天隔离区。
7. **推理网关与 16 MB 流式落盘**：`/v1/chat/completions`（SSE `[DONE]`）、`/v1/responses`（SSE `response.completed`）、`/v1/messages`（**16 MB** 负载自动落盘 `X-WorkBuddy-Spool-Spilled: 1`，返回 `thinking` 块与 `stop_reason: "tool_use"`，落盘文件自动清理）。
8. **移动端独立 TLS 1.3 + WBS2 + SPKI 热轮换**：`https://127.0.0.1:27864/api/v2/ping` 协商 `TLSv1.3` 并返回 `protocol: "wbs2"`；经 `/panel/api/pairing/tls/rotate` 热轮换后，**不重启进程**，新连接立即返回新 `spki_sha256`。
9. **优雅退出与密码重置**：`SIGTERM` 返回退出码 `0` 且落盘完整；`--reset-password` 正常清理 `password.json`。

---

## 4. 可扩展性与二次开发说明（非写死设计）

- **后端可扩展边界**：
  - 持久化：`Repository` Trait（当前实现 `SqliteWalStore` + 独立 `CredentialFileStore`）。
  - 代理内核：`EgressDialer` + `OutboundFactory` / `ProxyAdapter` Trait（默认单进程 `InProcessEgress`，可通过 `register_factory(scheme, ...)` 动态注册新协议，亦可启用 `--features egress-sidecar` 回退 `RestSidecar`）。
  - 上游协议与事件流：`CanonicalEvent` 统一中间表示，扩展新兼容协议只需新增渲染器，无需改写调度与流式限流逻辑。
  - 配置与演进：启动加载 JSON 配置 + SQLite 持久化 `Revision` 乐观锁 + `LiveConfig::validate_restart_fields` 明确区分热生效与需重启字段。
- **前端可扩展边界**：
  - `web/` 采用原生 ES Modules（零构建依赖），通过 `DataProvider` 接口与 `capabilities` 能力门控解耦。
  - 与第 21 版演示 HTML 的全部暂置差异均已记录在 [`03-第21版前端机制对照与暂置差异台账.md`](./03-第21版前端机制对照与暂置差异台账.md) 中，后续补充新机制时可直接按能力开关渐进开启，无需重写已有页面或路由框架。
