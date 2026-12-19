# 01 · 任务完成后部分任务未触发余额拉取 Bug 根因溯源与彻底修复方案

> **溯源源码基线**：`F:\computer\Gemini\WorkBuddy-3.2.2\服务端\源码`  
> **修复目标**：在 Rust 4.0（`workbuddy-rs`）的 `wb-engine::refresh_queue` 与 `wb-engine::scheduler` 中从机制层面彻底根除，并写入自动化回归测试门禁。

---

## 一、实证定位到的 5 处真实根因（源码逐行证据）

原 Go 3.2.2 在“任务完成后通过 20–40 秒延迟队列拉取一次余额”的设计方向是正确的，但在多轮迭代中出现了 **5 处分散在自动调度、手动执行、补漏跳过与刷新队列中的遗漏与竞态漏洞**：

### 根因 1：`activity`（活跃上报 + 连登奖励链）全路径漏排刷新
* **自动路径**：`internal/scheduler/daily_run.go:853-866`（`scheduledActivity`）调用 `maintenance.RunActivityAccount` 执行新手礼包、活动补偿、7d/14d/28d 连登兑换与抽奖并调用 `Pool.AddCredits` 后，**完全没有调用 `ScheduleTaskRefreshAfterSuccess("activity", st.UID)`**。
* **手动路径**：`internal/maintenance/upstream.go:101-124`（`upstreamResultActionAt` 处理 `activity`）构造的 `StepResult` **未设置 `RefreshAfterSuccess: true`**，导致 `cmd/server/main.go:132`（`scheduleMaintenanceRefresh`）不会排票。
* **补漏路径**：`internal/scheduler/daily_run.go:688-696`（`scheduleDonePeriodRefresh`）的 `switch step` 仅包含 `checkin` / `travel` / `blackcat` / `growth`，**完全漏掉了 `activity`**。
* **后果**：活跃链中实际领取了连登/抽奖/礼包积分时，虽然本地 `AddCredits` 临时加上去了，但不会触发上游校准拉取，导致余额与逐包明细长期停留在估算/旧快照状态。

### 根因 2：`travel`（猫猫旅行）手动路径出发、领养（+300c）及“今日已用完”漏设刷新标志
* `internal/maintenance/upstream.go:262`：手动 `idle` 派出旅行返回 `OutcomeDeparted`，**漏设 `RefreshAfterSuccess: true`**。
* `internal/maintenance/upstream.go:303, 316, 319`：新手猫领养成功拿到 **+300 积分**（`OutcomeAdoptSubmitted` / 领养并派出），**全都没设 `RefreshAfterSuccess: true`**。
* `internal/maintenance/upstream.go:243-249` + `cmd/server/main.go:129`：手动触发旅行遇到上游返回 `DailyLimitReached` 时，返回 `State: "skipped", Outcome: OutcomeDailyExhausted`；而 `scheduleMaintenanceRefresh` 首行 `if result.State != "done" { return }` 直接拦截返回（而自动路径 `daily_run.go:891` 明确为 `OutcomeDailyExhausted` 排了刷），导致手/自动行为分裂。

### 根因 3：`blackcat`（夜间对话）当 `need <= 0`（已达标）时漏排刷新
* `internal/scheduler/daily_run.go:977-980`（`scheduledBlackcat`）：当账号在外部客户端或自然对话中已完成 3 次夜间对话、上游返回 `need <= 0` 时，直接 `rt.recordSuccess(st, "夜间对话已达标", true)` 返回，**未调用 `ScheduleTaskRefreshAfterSuccess("blackcat", st.UID)`**，错失该账号当夜唯一一次夜间奖励余额校准机会。

### 根因 4：`growth`（成长任务）空待办跳过与强耦合回调漏刷
* `internal/tasks/growth.go:108-115`：无待办返回 `State: "skipped", SkipReason: "already_executed", Outcome: "growth_empty", Message: "当前无待办成长任务..."`。因 `Message` 不是 `"今日已完成"` 开头，`scheduleDonePeriodRefresh` 的中文前缀匹配 `IsDonePeriodSkip` 匹配失败，若外部已完成成长领奖则当日不再校准。
* `internal/tasks/growth.go:178`：仅在 `success > 0` 时通过内部 hook 排刷，若出现 `credits > 0`（或 `daily_run.go` 走统一收口）缺乏调度层统一兜底判定。

### 根因 5（最隐蔽的致命竞态）：排票时提前写死当日去重键 + 刷新失败直接丢票且永不重试
* **提前写死去重键**：`internal/scheduler/daily_run.go:704-724`（`ScheduleTaskRefreshAfterSuccess`）在**刚刚排票**（尚未真正拉取成功）时就立刻写入 `taskRefreshDay[step+"|"+uid] = today`。
* **失败即丢票**：`internal/scheduler/refresh_queue.go:164-170`（`runRefreshQueue`）先 `takeDueRefreshTicket` 把票删除，再调用 `refreshAccount(uid)`。**一旦本次拉取遇瞬时网络抖动、节点超时、5xx 或 429 软限流，仅打印一行日志便彻底丢弃该票！**
* **双锁死后果**：票已丢弃不会退避重试，同时 `taskRefreshDay[step+"|"+uid]` 已标为今天，导致当天同步骤任何重试/补漏入口都再也排不进刷新队列——这就是线上最常看到的“明明任务成功了、日志也过了 40 秒，但账号余额死活没拉取”的根本原因！

---

## 二、Rust 4.0 彻底机制级修复方案（`wb-engine` 统一收口）

废除 Go 版在 7 个不同文件里散落手动调 `ScheduleTaskRefreshAfterSuccess` 的做法，改为**「单一权威策略函数 + 仅成功后提交去重键 + 有界退避重试」**：

1. **单一权威判定函数 `RefreshPolicy::decide(task, realm, outcome) -> RefreshIntent`**：
   * 由 `TaskExecutionResult`（强类型枚举，绝不猜中文字符串）统一经过 `RefreshPolicy::decide` 判定：
     * `None`：不刷新（如 `Token`、企业号签到/活跃、国际版不适用项、账号停用/未绑/真实失败/普通冷却）。
     * `OncePerDay(TaskKind)`（带当日去重）：
       * `Checkin`（CN 个人成功 / 已签到 / `AlreadyDoneInPeriod`）
       * `Activity`（CN 个人上报成功且 `verified || credits_delta > 0 || AlreadyDoneInPeriod`）
       * `Travel`（`Claimed` / `DailyExhausted` / `ClaimedAndDeparted` / `AlreadyDoneInPeriod`）
       * `Growth`（`Done` / `credits_delta > 0` / `GrowthEmpty` 若当日未校准）
       * `Blackcat`（`Completed` / `AlreadyMet(need <= 0)` / `AlreadyDoneInPeriod`）
     * `UncappedAfterTask`（不占用当日领奖去重键，保证“出发/领养一次 + 领奖一次”）：
       * `Travel` 的 `Departed` 与 `AdoptSubmitted(+300c)`（手动与自动完全统一！）。
2. **去重键只在“真正拉取成功”后提交（根治根因 5）**：
   * 刷新票 `RefreshTicket` 携带 `pending_steps: SmallVec<[TaskKind; 4]>` 与 `attempt: u8`（最多 `3` 次尝试）。
   * 排票时仅查 `completed_refresh_day[(step, uid)] == today`（以及是否已在队列中合并）；**绝不在排票时提前写入 `completed_refresh_day`**！
   * 仅当 `refresh_account(uid)` **真正返回 `OK`（收到上游权威余额）**时，才把该票携带的所有 `pending_steps` 原子写入 `completed_refresh_day` 并记入 60s 成功窗口！
3. **瞬时失败有界退避重试（绝不死循环、不惊群）**：
   * 若 `refresh_account(uid)` 遭遇可恢复瞬时失败（网络超时/连接重置/5xx/429/出口门禁超时）且 `attempt < 3`：自动重新入队，延迟按 `attempt=1 → 45–90s`、`attempt=2 → 180–300s` 随机退避重试（遇永久隔离/封号/手动停用/未绑节点则立即放弃不重试）。
   * 同步保留“同 UID 多票合并取较早到期”、“60s 手动成功窗零发包”、“重启过期票重排 20–40s”和“浏览面板零上游请求”全部防风控红线。
