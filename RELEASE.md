# 发布流程（应用内更新）

APK 内置更新检查读取本仓库 GitHub Releases，版本以 **Release tag** 为准，并要求存在 `.apk` 资产。

## 当前版本：v3.2.1

- 目录：根目录为服务端源码，`android/` 为 Android 源码，`release/` 为发布产物。
- `release/checksums.txt`：三个发布文件的 SHA-256。

## 重要：v3.2.1 更换了 APK 签名密钥

v3.2.0 及更早版本的签名密钥已丢失且无法恢复。**v3.2.1 无法覆盖安装到旧版之上**，必须先卸载旧版 App，再安装 v3.2.1 并重新扫码配对。从 v3.2.1 起恢复正常的覆盖升级。

## 发布步骤

1. 服务端：在 `cmd/server` 下构建
   ```sh
   CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o ../release/wb2api-linux-amd64 ./cmd/server
   CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -o ../release/wb2api-linux-arm64 ./cmd/server
   ```
2. Android：在 `android/` 下执行 `gradle assembleProdRelease`，产物为 `app-prod-release.apk`；`versionName` 必须与 Release tag 一致。
3. 生成 `release/checksums.txt`。
4. 创建 GitHub Release：Tag 与标题为 `vX.Y.Z`，资产为 `release/` 下四个文件。
5. 验证：手机端「检查更新」应提示新版本，下载校验 SHA-256 后安装。

## 注意

- 同包名、同签名才能覆盖安装。
- 发布密钥不进仓库，另存于离线备份。
- 服务端运行需要 `third_party/meta/bin/linux-<arch>/mihomo`；缺失时执行 `sh scripts/meta-install-linux.sh`。