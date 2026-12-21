# PinPaste

[English](README.md) | 简体中文

照着报错改代码，切回编辑器就看不到报错了？按 **F1** 截下那几行，再按 **⌘+T** 或 **Ctrl+T**，把它贴在代码旁边。已经复制了报错文字，直接按 **F3** 就行。

PinPaste 是一款免费开源的跨平台截图工具，用 Rust 和 GPUI 开发。截图、标注和贴图都在本机完成。

## 安装

### 环境要求

- [Rust](https://rustup.rs/)（工具链版本会自动读取 `rust-toolchain.toml`）
- 可选：[`just`](https://github.com/casey/just) 命令行工具

### 从源码构建与运行

```bash
git clone https://github.com/leaker/pinpaste.git
cd pinpaste
```

**使用 `just`（推荐，自动按 macOS / Windows / Linux 匹配启动方式）：**

```bash
just run-release          # 构建并前台启动
just run-bg release       # 后台常驻启动
just stop                 # 停止后台进程
```

**直接使用 `cargo`：**

- **macOS**（建议以 `.app` 方式运行，以稳定保留屏幕录制权限与菜单栏托盘行为）：
  ```bash
  just bundle release
  open target/bundle/PinPaste.app
  # 如需安装到应用程序目录：
  cp -R target/bundle/PinPaste.app /Applications/
  ```
- **Windows / Linux**：
  ```bash
  cargo build --release -p pinpaste
  ./target/release/pinpaste   # Windows: .\target\release\pinpaste.exe
  ```

启动后 PinPaste 常驻系统托盘 / 菜单栏，无 Dock 图标打扰。点击托盘图标 → **偏好设置...** 可配置界面语言、深浅主题、开机自启动、保存目录、全局热键以及可选更新检查（直装 / 便携版）。

## 使用方式

### 基本工作流

1. **截图（`F1`）**：冻结全部显示器画面，悬停自动吸附窗口与 UI 控件，或拖拽框选任意区域。
2. **标注**：在悬浮工具栏选择工具（`1`–`8`、`H`、`N`、`0`、`V`）。
   - 拖拽绘制时按住 `Shift` 可锁定正方形、正圆或 45° 直线/箭头。
   - 所有数值控件（线宽、字号、不透明度、圆角、马赛克/模糊强度、序号及偏好设置中的各项数值）均支持**常用预设快选**、**上下/左右拖拽连续滑动**、**鼠标滚轮调节**及**点击直接输入数字**。
   - 每个标注工具的样式独立记忆，重启后自动保留。
3. **输出**：`Enter` 或双击选区复制，`⌘/Ctrl+S` 快速保存，`⇧⌘/Ctrl+S` 另存为，`O` 离线 OCR 识字，`⌘/Ctrl+T` 或鼠标中键直接贴到屏幕。
4. **贴图（`F3`）**：将剪贴板中的图像、图片文件路径（支持单张或多张）、纯文本、HTML 或色值（`#RRGGBB` / `rgb(...)`）转为始终置顶的悬浮窗。

### 默认快捷键

| 场景 | 快捷键 | 功能 |
| :--- | :--- | :--- |
| 全局 | `F1` | 开始截图 |
| 全局 | `F3` | 将剪贴板内容贴到屏幕 |
| 全局 | `Shift+F3` | 显示 / 隐藏当前分组全部贴图 |
| 全局 | `Shift+F4` | 解除全部贴图鼠标穿透 |
| 截图中 | `Enter` / `⌘/Ctrl+C` / 双击选区 | 复制到剪贴板 |
| 截图中 | `⌘/Ctrl+S` / `⇧⌘/Ctrl+S` | 快速保存 / 另存为 |
| 截图中 | `⌘/Ctrl+T` / 鼠标中键 | 贴图到屏幕 |
| 截图中 | `O` | 离线 OCR 识别文字并复制 |
| 截图中 | `⌘/Ctrl+A` | 选中当前显示器全屏 |
| 截图中 | `C` / `Shift` | 复制光标处色值 / 切换 HEX·RGB·HSL |
| 截图中 | `WASD` 或方向键（+`Shift`） | 选区 1px 微调（加 `Shift` 为 10px） |
| 截图中 | `,` / `.` | 上一条 / 下一条截图历史 |
| 截图中 | `V` / `1`–`9` / `H` / `N` / `0` | 选择 / 矩形到模糊 / 聚光高亮（`H`）/ 序号（`N`）/ 橡皮 |
| 截图中 | `⌘/Ctrl+Z` / `⇧⌘/Ctrl+Z` / `Del` | 撤销 / 重做 / 删除选中标注 |
| 截图中 | `Esc` / 右键 | `Esc` 立即退出截图，右键重选区域或退出 |
| 贴图上 | 滚轮 / `⌘/Ctrl+滚轮` / `-` `=` | 以光标为中心缩放 / 调节透明度 |
| 贴图上 | 拖拽 / 方向键（+`Shift`） | 移动贴图（1px / 10px 精确定位） |
| 贴图上 | `Space` | 开关贴图二次标注模式 |
| 贴图上 | 右键 | 打开贴图菜单 |
| 贴图上 | `R` / `⇧R` / `1` / `2` / `0` | 顺/逆时针旋转 90° / 水平与垂直翻转 / 重置 100% |
| 贴图上 | `T` / `O` / `⌥/Alt+C` / `C` | 缩略图模式 / OCR 识字 / 取色器 / 复制色值 |
| 贴图上 | `⌘/Ctrl+C` / `⌘/Ctrl+S` / `Esc` / `Del` | 复制 / 保存 / 隐藏 / 销毁贴图 |

## 常见问题（FAQ）

**Q：macOS 截图时提示需要权限或画面为空白怎么办？**  
前往 **系统设置 → 隐私与安全性 → 屏幕录制** 勾选 **PinPaste** 后重启应用。如需悬停精准吸附窗口内 UI 控件，请同时在 **辅助功能** 中授权。请通过打包后的 `PinPaste.app` 启动（不要直接运行裸二进制），以确保系统稳定记住权限。

**Q：按下 `F1` 或 `F3` 没有反应？**  
可能是该全局快捷键已被系统或其他应用占用。点击托盘图标 → **偏好设置... → 热键**，选择预设或点击 **录制** 绑定自定义快捷键即可即时生效。

**Q：给贴图开启了「鼠标穿透」后，怎么恢复操作？**  
按全局快捷键 `Shift+F4`，或在系统托盘菜单中点击 **解除所有贴图鼠标穿透**。

**Q：配置文件、贴图备份和快速保存目录在哪里？**
- **配置文件（`config.toml`）**：
  - macOS：`~/Library/Application Support/dev.pinpaste.PinPaste/config.toml`
  - Windows：`%APPDATA%\pinpaste\PinPaste\config\config.toml`
  - Linux：`${XDG_CONFIG_HOME:-~/.config}/pinpaste/config.toml`
- **快速保存目录**：默认位于系统图片目录下的 `PinPaste` 文件夹，可在 **偏好设置 → 输出** 中自由修改。

**Q：如何切换语言或贡献新的语言翻译？**  
在 **偏好设置 → 常规 → 界面语言** 中可直接切换（支持跟随系统、简体中文、繁體中文、English、日本語、한국어、Deutsch、Español、Français、Italiano、Português (Brasil)、Русский）。如需新增语言，只需在 `assets/locales/` 下新增 `<bcp47>.toml`（缺漏词条会自动回退英文）并在 `crates/pinpaste-core/src/i18n.rs` 的 `AVAILABLE_LOCALES` 中注册即可。

**Q：PinPaste 会联网、自动更新或上传数据吗？**
PinPaste 继续保持免费，核心工作流（截图、标注、贴图与 macOS 本地 Apple Vision OCR 识字）完全离线运行，无遥测、无账号、无云端上传。

- 直装和便携版默认在启动后及约每 24 小时通过 HTTPS 检查 GitHub Releases。可安全替换的安装会自动下载并在空闲时重启，截图、标注或有贴图时暂缓。需要授权的安装只提醒。可在偏好设置的常规页关闭自动检查或自动安装，也可从托盘菜单检查并安装。应用验证 Ed25519 签名清单和 SHA-256，优先使用可用的差分包。请求会向 GitHub 透露 IP 地址、通用 User-Agent 和资源路径（可能包含版本、平台和架构），不会上传截图、剪贴板或设备 ID。
- **Mac App Store / Microsoft Store 构建**：更新交由对应应用商店处理，不会请求 GitHub。

## 许可证

Apache-2.0
