# 官方内置插件（Official Plugins）

本目录包含两款零外部依赖的官方轻量插件（发布包内已附带 Linux `amd64` 预编译二进制与源码）：

- **`dev-monitor`（开发者监控）**：按需限时采样内存、CPU、上下行速率与脱敏报错趋势，直接输出图表并严格限容防爆盘。仅申请 `diagnostics:read` 与 `logs:write`。
- **`gdrive-backup`（Google 云盘备份）**：纯 Rust 直连 Google OAuth2 / Drive API v3（最小权限 `drive.file`），支持首次原件 `01_initial.json` 永久锁定、更新 `latest.json` 与 `revisions/` 历史留痕（支持 `10/20/50` 份或无上限）。归属互斥组 `cloud-backup`，严禁与其他带云盘备份功能的插件同时启用。

## 安装方式

将对应插件目录（含 `plugin.json` 与可执行文件）复制到服务数据目录的 `data/plugins/` 下，例如：

```bash
cp -r plugins/dev-monitor /opt/workbuddy-v4/data/plugins/
cp -r plugins/gdrive-backup /opt/workbuddy-v4/data/plugins/
chmod +x /opt/workbuddy-v4/data/plugins/dev-monitor/dev-monitor /opt/workbuddy-v4/data/plugins/gdrive-backup/gdrive-backup
```

随后在控制台「插件」页点击「扫描」并点击「信任并启用」即可使用。

## 从源码自行编译

在对应插件目录下执行 `cargo build --release` 即可生成单二进制可执行文件。
