# Open Music — iOS 安装与 Google Drive 一键登录指南

本指南用最直接的步骤说明如何把 Open Music 装到 iPhone 上，并用“点一下登录”的方式直连你的 Google Drive 无损曲库。

---

## 第一步：获取 Google Drive 的 iOS Client ID（免费、不需密钥）

1. 打开 https://console.cloud.google.com/ ，新建一个免费项目（例如 `open-music`）。
2. 在左侧进入 **API 和服务 → 库**，搜索并启用 **Google Drive API**。
3. 进入 **Google Auth Platform（OAuth 同意屏幕）**：
   - 用户类型选 **外部（External）**，保持测试状态即可，无需提交审核。
   - 在 **测试用户（Test users）** 里加上你自己的 Gmail 账号。
4. 进入 **凭据 / 客户端 → 创建 OAuth 客户端 ID**：
   - 应用类型选 **iOS**（不要选桌面应用，iOS 类型只需要一串 ID，没有密钥）。
   - **套装 ID（Bundle ID）** 填 `dev.openmusic.openMusic`（如果你在下面自定义了包名，两端保持一致即可）。
   - 保存后复制生成的 **Client ID**（形如 `1234567890-xxxxxxxx.apps.googleusercontent.com`）。

---

## 第二步：打包并安装到 iPhone

### 方式 A：没有 Mac（推荐，用 GitHub 免费云端打包）
1. 将本仓库推送到你自己的 GitHub 仓库（公开或私有均可）。
2. 在 GitHub 页面进入 **Actions → Build iOS IPA → Run workflow**：
   - 如需自定义包名，可填入 `bundle_id`（默认 `dev.openmusic.openMusic`）；
   - 点击运行，等待约 5–10 分钟完成构建。
3. 在构建详情页下载产物 **`OpenMusic-iOS-unsigned-ipa`**，解压得到 `OpenMusic-iOS-unsigned.ipa`。
4. 在 Windows 电脑上用 **Sideloadly**（或 **AltStore / SideStore**）登录你的 Apple ID，把该 `.ipa` 安装到 iPhone 即可（首次打开需在 iPhone **设置 → 通用 → VPN 与设备管理** 中信任开发者证书）。

### 方式 B：有 Mac + Xcode
```bash
# 1. 编译 iOS 真机 Rust 音频核心库（加 --youtube 开启 YouTube 歌单插件）
bash scripts/build_ios_rust.sh --device-only --youtube

# 2. 拉取 Flutter 依赖并运行到已连接的 iPhone
cd app
flutter pub get
flutter run --release
```
也可以直接用 Xcode 打开 `app/ios/Runner.xcworkspace`，在 **Signing & Capabilities** 选择你的 Apple ID Team，然后点击运行安装到 iPhone。

---

## 第三步：在 iPhone 上一键连接 Google Drive

1. 打开 Open Music → 进入底部 **音源** 页 → 点击 **添加音源**。
2. 音源类型选择 **Google Drive**。
3. 粘贴你第一步拿到的 **iOS Client ID**（应用会自动为你生成对应的 Google 回调地址 `com.googleusercontent.apps.<你的ID>:/oauth2redirect`，不用手动改）。
4. 点击 **一键自动登录（推荐）** → 弹出苹果原生登录窗口 → 选择你的 Google 账号并点击 **允许** → 自动返回 Open Music 完成绑定。
5. 点击音源右侧的 **扫描** 按钮即可开始增量扫描（仅稀疏读取标签头，不会整首下载）并无损流式播放。

---

## 已内置的 iOS 体验能力
- **锁屏与后台持续播放**：已在 `Info.plist` 开启 `audio` 后台模式，并在 `AppDelegate.swift` 激活 `AVAudioSession (.playback)`；支持锁屏控制、控制中心切歌/拖拽、拔出耳机或来电时自动暂停。
- **苹果系统钥匙串保存登录态**：云盘 OAuth 令牌与 S3 密钥自动存入 iOS Keychain（`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`），后台续期不断线。
- **iOS「文件」App 直接导入本地无损**：已开启 `UIFileSharingEnabled`，你可以直接把 FLAC/ALAC/WAV 放进 iPhone「文件 → 我的 iPhone → Open Music」目录作为本地音源播放。
- **局域网 NAS / WebDAV**：已配置本地网络权限说明与局域网明文访问例外，支持直连家庭局域网 WebDAV。
- **YouTube Music（Premium）本机接力播放**：在 iPhone 上安装并登录官方 YouTube Music App 后，Open Music 默认在点击 YouTube 歌单/曲目时自动暂停本地音频并通过系统 Universal Link 交由本机 YouTube Music 播放（无广告、不报 HTTP 403；可在「音源管理」中随时切换播放方式）。
