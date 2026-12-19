// Revision 21 fixtures. Imported exclusively by the explicit demo provider.
  const INITIAL_ACCOUNTS = [
    ['青柠', '香港 03', 0, 8620, 45, 382, 2, '刚刚', 32, '已确认', [7420, 7690, 7950, 8110, 8290, 8480, 8620]],
    ['白露', '东京 01', 2, 6510, 0, 217, 6, '3 分钟前', null, '估算', [6980, 6890, 6760, 6710, 6620, 6540, 6510]],
    ['星野', '新加坡 02', 0, 3830, 30, 168, 0, '5 分钟前', 66, '已确认', [3210, 3380, 3490, 3520, 3660, 3750, 3830]],
    ['晴川', '香港 05', 1, null, 0, 81, 3, '18 分钟前', 44, '待校准', [4120, 4080, 3960, 3890, 3850, 3850, 3850]],
    ['南风', '首尔 02', 0, 7130, 25, 243, 0, '22 分钟前', 61, '已确认', [6410, 6580, 6720, 6810, 6940, 7050, 7130]],
    ['松间', '东京 04', 3, 1180, 0, 147, 2, '31 分钟前', 53, '估算', [1840, 1710, 1590, 1460, 1340, 1250, 1180]],
    ['山岚', '大阪 01', 0, 4880, 10, 206, 1, '38 分钟前', 59, '已确认', [4320, 4410, 4530, 4600, 4710, 4810, 4880]],
    ['北辰', '香港 02', 0, 9320, 50, 412, 1, '42 分钟前', 35, '已确认', [8150, 8390, 8610, 8820, 8990, 9180, 9320]],
    ['川流', '新加坡 04', 0, 5230, 15, 121, 0, '1 小时前', 73, '已确认', [4780, 4860, 4920, 5010, 5090, 5170, 5230]]
  ];
  const MAP_FAIL = [[5], [2, 16, 21, 23], [], [15, 16, 17], [], [20], [], [12], []];
  const MAP_MISS = [0, 3, 7, 8, 2, 9, 4, 0, 6];

  const seedAccounts = () => INITIAL_ACCOUNTS.map(([name, node, s, credit, bonus, ok, bad, time, ping, source, hist7], i) => ({
    i, name, node, s, credit, bonus, ok, bad, time, ping, source, hist7,
    code: 'WB-' + String(i + 1).padStart(3, '0'),
    history: ['最近一次模型请求成功', '上游返回令牌隔离，已暂停调度', '猫猫旅行机 · 节点请求超时', '触发上游限流，等待冷却恢复'][s]
  }));

  const ALL_NODES = [
    ...INITIAL_ACCOUNTS.map(r => [r[1], r[8]]),
    ['大阪 06', 58],
    ['香港 07', 36],
    ['东京 08', 49]
  ];

  const MODELS = [
    { id: 'claude-sonnet-4-5', name: 'Claude Sonnet 4.5', realm: 'GLOBAL', tier: 'High', ctx: '200K', out: '64K', ttft: 162, color: '#f59e0b', trend: [174, 168, 165, 170, 160, 164, 162], synced: '20:10' },
    { id: 'gpt-5-4', name: 'GPT-5.4', realm: 'GLOBAL', tier: 'Auto', ctx: '400K', out: '128K', ttft: 184, color: '#3fb97a', trend: [196, 190, 188, 192, 185, 187, 184], synced: '20:10' },
    { id: 'deepseek-v4-pro', name: 'DeepSeek V4 Pro', realm: 'CN', tier: 'High', ctx: '128K', out: '64K', ttft: 146, color: '#6b9bd2', trend: [158, 152, 149, 151, 147, 148, 146], synced: '20:10' },
    { id: 'gemini-3-pro', name: 'Gemini 3 Pro', realm: 'GLOBAL', tier: 'Med', ctx: '1M', out: '64K', ttft: 195, color: '#b4b4bc', trend: [210, 204, 198, 202, 196, 199, 195], synced: '20:10' },
    { id: 'claude-opus-4-6', name: 'Claude Opus 4.6', realm: 'GLOBAL', tier: 'Max', ctx: '200K', out: '32K', ttft: 238, color: '#fb923c', trend: [255, 248, 242, 250, 244, 240, 238], synced: '20:10' },
    { id: 'minimax-m3-1', name: 'MiniMax M3.1 Flash', realm: 'CN', tier: 'Low', ctx: '256K', out: '64K', ttft: 118, color: '#60a5fa', trend: [128, 122, 125, 120, 119, 121, 118], synced: '20:10' }
  ];

  const PACKAGES = [
    [{ name: '每日签到激励包', remain: 120, total: 200, days: 2 }, { name: '猫猫旅行探索包', remain: 650, total: 700, days: 6 }, { name: '月度优先体验包', remain: 1850, total: 2000, days: 12 }, { name: '标准配额包', remain: 2600, total: 3000, days: 21 }, { name: '季度长效储备包', remain: 3400, total: 4000, days: 48 }],
    [{ name: '每日签到激励包', remain: 90, total: 200, days: 1 }, { name: '活动补偿体验包', remain: 510, total: 800, days: 4 }, { name: '海外节点周度包', remain: 1410, total: 1500, days: 10 }, { name: '标准算力包', remain: 2000, total: 2500, days: 18 }, { name: '团队共享扩容包', remain: 2500, total: 3000, days: 35 }],
    [{ name: '每日签到激励包', remain: 130, total: 200, days: 3 }, { name: '猫猫旅行远征包', remain: 450, total: 700, days: 8 }, { name: '月度优先体验包', remain: 1250, total: 1500, days: 15 }, { name: '年度基础算力包', remain: 2000, total: 2500, days: 27 }],
    [],
    [{ name: '每日签到激励包', remain: 80, total: 200, days: 2 }, { name: '国际周度签到包', remain: 400, total: 500, days: 5 }, { name: '国际标准包', remain: 1300, total: 2000, days: 11 }, { name: '标准配额包', remain: 2100, total: 2500, days: 20 }, { name: '开发者扩容礼盒', remain: 2250, total: 2800, days: 33 }, { name: '季度稳定储备包', remain: 1000, total: 1500, days: 60 }],
    [{ name: '每日签到激励包', remain: 60, total: 200, days: 1 }, { name: '猫猫旅行奇遇包', remain: 520, total: 600, days: 7 }, { name: '高校认证专享包', remain: 600, total: 1000, days: 16 }],
    [{ name: '每日签到激励包', remain: 180, total: 200, days: 4 }, { name: '猫猫旅行探索包', remain: 500, total: 600, days: 9 }, { name: '标准配额包', remain: 1900, total: 2200, days: 20 }, { name: '季度长效储备包', remain: 2300, total: 3000, days: 34 }],
    [{ name: '每日签到激励包', remain: 220, total: 300, days: 2 }, { name: '活动补偿体验包', remain: 650, total: 800, days: 6 }, { name: '月度优先体验包', remain: 1950, total: 2200, days: 14 }, { name: '海外节点周度包', remain: 3000, total: 3500, days: 29 }, { name: '年度基础算力包', remain: 3500, total: 4000, days: 45 }],
    [{ name: '每日签到激励包', remain: 230, total: 300, days: 3 }, { name: '猫猫旅行探索包', remain: 1500, total: 1800, days: 10 }, { name: '季度长效储备包', remain: 3500, total: 4000, days: 23 }]
  ];

  const TASKS = [
    { key: 'token', name: '访问令牌续期', meaning: '提前刷新即将过期的上游访问令牌，保持账号长连接有效。', offWin: '08:00–24:00', owl: 33.3, oww: 66.7, sysWin: '09:00–23:00', wl: 37.5, ww: 58.3, processed: 6, total: 9, skip: 0, fail: 0, duration: '218 ms', state: '已执行', tone: 's0', done: [0, 2, 4, 6, 7, 8], skipped: [], failed: [], waiting: [], prev: '昨日 7/9' },
    { key: 'checkin', name: '每日签到', meaning: '按官方签到开放窗口批量完成账号签到与基础积分领取。', offWin: '00:00–24:00', owl: 0, oww: 100, sysWin: '07:30–22:30', wl: 31.25, ww: 62.5, processed: 9, total: 9, skip: 2, fail: 0, duration: '94 ms', state: '已完成', tone: 's0', done: [0, 2, 4, 5, 6, 7, 8], skipped: [1, 3], failed: [], waiting: [], prev: '昨日 8/9' },
    { key: 'activity', name: '每日活跃上报', meaning: '维持每日活跃心跳并同步领取上游活跃度奖励。', offWin: '06:00–23:30', owl: 25, oww: 72.9, sysWin: '07:30–22:30', wl: 31.25, ww: 62.5, processed: 8, total: 9, skip: 3, fail: 0, duration: '142 ms', state: '执行中', tone: 's2', done: [0, 2, 4, 6, 7], skipped: [1, 5, 8], failed: [], waiting: [], prev: '昨日 8/9' },
    { key: 'travel', name: '猫猫旅行机', meaning: '一段派出旅行，二段（虚线）在回收窗自动收取奖励积分。', offWin: '06:00–23:30', owl: 25, oww: 72.9, sysWin: '07:30–11:30', wl: 31.25, ww: 16.7, recWin: '15:30–22:30', recWl: 64.6, recWw: 29.2, processed: 4, total: 9, skip: 0, fail: 0, duration: '306 ms', state: '等待回收', tone: 's2', done: [0, 2, 4, 7], skipped: [], failed: [], waiting: [1, 3, 5, 6, 8], prev: '昨日 5/9' },
    { key: 'growth', name: '成长任务', meaning: '自动完成周期性成长里程碑并在失败时标记待重试。', offWin: '00:00–24:00', owl: 0, oww: 100, sysWin: '01:30–23:59', wl: 6.25, ww: 93.75, processed: 6, total: 9, skip: 1, fail: 1, duration: '128 ms', state: '执行中', tone: 's2', done: [0, 2, 4, 7], skipped: [1], failed: [5], waiting: [], prev: '昨日 5/9' },
    { key: 'night', name: '夜间对话', meaning: '在夜间低峰时段执行轻量对话保活，避开白昼高峰。', offWin: '22:00–次日 07:00', owl: 0, oww: 29.2, sysWin: '23:15–次日 06:30', wl: 0, ww: 27.1, processed: 0, total: 9, skip: 0, fail: 0, duration: '—', state: '休眠', tone: 's4', done: [], skipped: [], failed: [], waiting: [], prev: '上周期 7/9' }
  ];

  const USAGE_SETS = {
    '24H': {
      req: 1992, ok: 1977, fail: 15, bonus: 175,
      labels: ['00:00', '04:00', '08:00', '12:00', '16:00', '20:00', '24:00'],
      trend: [18, 12, 9, 14, 22, 34, 51, 63, 68, 54, 47, 61, 79, 92, 88, 76, 65, 72, 84, 97, 108, 116, 102, 64],
      buckets: [
        ['00:00 – 04:00', 53, 53, 0],
        ['04:00 – 08:00', 170, 169, 1],
        ['08:00 – 12:00', 230, 228, 2],
        ['12:00 – 16:00', 335, 332, 3],
        ['16:00 – 20:00', 318, 314, 4],
        ['20:00 – 24:00', 390, 385, 5]
      ],
      models: [
        { name: 'Claude Sonnet 4.5', id: 'claude-sonnet-4-5', req: 876, rate: 99.4, tokens: '3.82M', points: 3860, ttft: 158, color: '#f59e0b' },
        { name: 'GPT-5.4', id: 'gpt-5-4', req: 538, rate: 99.1, tokens: '2.36M', points: 2290, ttft: 181, color: '#3fb97a' },
        { name: 'DeepSeek V4 Pro', id: 'deepseek-v4-pro', req: 279, rate: 98.6, tokens: '1.12M', points: 1040, ttft: 144, color: '#6b9bd2' },
        { name: 'Gemini 3 Pro', id: 'gemini-3-pro', req: 179, rate: 99.4, tokens: '0.88M', points: 810, ttft: 192, color: '#b4b4bc' },
        { name: 'MiniMax M3.1 Flash', id: 'minimax-m3-1', req: 120, rate: 99.2, tokens: '0.42M', points: 432, ttft: 115, color: '#60a5fa' }
      ]
    },
    '6H': {
      req: 512, ok: 508, fail: 4, bonus: 42,
      labels: ['14:00', '15:00', '16:00', '17:00', '18:00', '19:00', '20:00'],
      trend: [42, 57, 64, 71, 86, 95, 88, 69, 54, 46, 61, 92],
      buckets: [
        ['14:00 – 15:00', 76, 76, 0],
        ['15:00 – 16:00', 89, 88, 1],
        ['16:00 – 17:00', 98, 97, 1],
        ['17:00 – 18:00', 84, 83, 1],
        ['18:00 – 19:00', 74, 74, 0],
        ['19:00 – 20:00', 91, 90, 1]
      ],
      models: [
        { name: 'Claude Sonnet 4.5', id: 'claude-sonnet-4-5', req: 228, rate: 99.1, tokens: '0.98M', points: 996, ttft: 155, color: '#f59e0b' },
        { name: 'GPT-5.4', id: 'gpt-5-4', req: 140, rate: 99.3, tokens: '0.61M', points: 590, ttft: 179, color: '#3fb97a' },
        { name: 'DeepSeek V4 Pro', id: 'deepseek-v4-pro', req: 72, rate: 98.6, tokens: '0.29M', points: 264, ttft: 141, color: '#6b9bd2' },
        { name: 'Gemini 3 Pro', id: 'gemini-3-pro', req: 45, rate: 100.0, tokens: '0.21M', points: 204, ttft: 194, color: '#b4b4bc' },
        { name: 'MiniMax M3.1 Flash', id: 'minimax-m3-1', req: 27, rate: 100.0, tokens: '0.09M', points: 96, ttft: 112, color: '#60a5fa' }
      ]
    }
  };

  const LOGS = [
    { id: 'LOG-2048', time: '20:14:08', type: '任务', msg: '青柠 · 猫猫旅行第二趟回收完成 (+12 积分)', status: '完成', tone: 's0', detail: '第二趟回收确认完成，已落盘并去重。', extra: [['账号', '青柠 (WB-001)'], ['节点', '香港 03'], ['奖励', '+12 积分']] },
    { id: 'LOG-2047', time: '20:12:37', type: '账号', msg: '白露 · 东京 01 超时，自动切换至青柠 (香港 03)', status: '节点超时', tone: 's1', detail: '上游握手超时 (3000ms)，路由层已自动故障转移至健康节点。', extra: [['账号', '白露 (WB-002)'], ['故障节点', '东京 01'], ['回退目标', '青柠 · 香港 03']] },
    { id: 'LOG-2046', time: '20:08:18', type: '积分', msg: '北辰 · 任务奖励确认 +12', status: '正常', tone: 's0', detail: '任务奖励已记入账号，校准不重复累加。', extra: [['账号', '北辰 (WB-008)'], ['来源', '任务奖励'], ['积分', '+12']] },
    { id: 'LOG-2045', time: '19:54:06', type: '账号', msg: '晴川 · 上游返回令牌隔离，已退出调度池', status: '令牌隔离', tone: 's1', detail: '确认的令牌隔离优先于节点超时，暂停参与路由。', extra: [['账号', '晴川 (WB-004)'], ['节点', '香港 05'], ['余额', '待校准']] },
    { id: 'LOG-2044', time: '19:32:40', type: '网关', msg: '当日计划已落盘并保留上一份副本', status: '正常', tone: 's0', detail: '原子写入完成，重启后已完成项不重做。', extra: [['文件', 'scheduler-daily-plan.json'], ['账号数', '9']] },
    { id: 'LOG-2043', time: '19:20:15', type: '网关', msg: '本地快照刷新完成 · 0 次上游请求', status: '完成', tone: 's0', detail: '面板刷新仅读取本地状态。', extra: [['耗时', '14 ms'], ['上游请求', '0']] }
  ];


export { seedAccounts, ALL_NODES, MODELS, PACKAGES, TASKS, USAGE_SETS, LOGS };
