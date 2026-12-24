<p align="center">
  <a href="https://pinpaste.top/zh/"><img src="assets/icons/pinpaste.png" width="88" height="88" alt="PinPaste"></a>
</p>

<h1 align="center">PinPaste</h1>

<p align="center"><strong>截一块屏幕，标出重点，或把它贴在其他窗口上方。</strong></p>
<p align="center">
  <a href="https://pinpaste.top/zh/"><strong>官网下载 · pinpaste.top</strong></a>　·　
  <a href="https://github.com/leaker/pinpaste/releases/latest">全部安装包</a>　·　
  <a href="https://pinpaste.top/zh/support/">使用帮助</a>　·　
  <a href="README.md">English</a>
</p>

PinPaste 是用 Rust 编写的免费开源截图工具，支持 macOS、Windows 和 Linux。照着邮件填快递单时，按 **F1** 框选收件信息，再按 **Ctrl+T**（Mac 用 **⌘T**）贴在屏幕上。切到表单，姓名、电话和地址还留在眼前。

<p align="center">
  <img src="packaging/site/share/readme-zh.png" width="640" alt="收件信息贴在快递表单上方，照着填写姓名、电话和地址"><br>
  <sub>画面为示意图</sub>
</p>

| <kbd>F1</kbd> 截图并标注 | <kbd>F3</kbd> 把剪贴板内容贴到屏幕上 |
| :--- | :--- |
| ![框选图表，用红圈和箭头标出峰值](packaging/site/features/snip.svg) | ![参考图置顶在代码编辑器上方](packaging/site/features/pin.svg) |
| 点击窗口或拖出选区，按 `3` 画箭头，按 `Enter` 复制，再粘贴到聊天里。 | 复制图片、文字或色值后按 `F3`。拖动贴图调整位置，滚动滚轮以光标为中心缩放。 |

## 下载安装

[打开官网](https://pinpaste.top/zh/)即可下载推荐版本。要给另一台电脑安装，点[其他版本](https://pinpaste.top/zh/#downloads)选择系统和处理器。三个平台均提供 x64 和 ARM64 版本。

| 系统 | 安装方式 |
| :--- | :--- |
| macOS 13 及以上 | 打开已通过 Apple 公证的 DMG，将 PinPaste 拖到「应用程序」。首次截图时允许屏幕录制，然后退出并重新打开应用。 |
| Windows | 运行安装程序，或解压便携版 ZIP 后打开 `pinpaste.exe`。**当前两个版本均未签名**，系统可能提示发布者未知。 |
| Linux | 下载 AppImage，授予执行权限后运行。也可选择 DEB 或 tar.gz。Wayland 下的截图、全局快捷键和窗口置顶取决于桌面环境。 |

启动后，PinPaste 常驻菜单栏或系统托盘。点图标可截图、贴图或打开「偏好设置」。如果 F1、F3 被系统占用，试试搭配 `Fn`，或在「偏好设置 → 热键」里重新绑定。

## 在截图上标注

选好区域，工具栏就会出现在选区旁边。下面是选中箭头工具时的实际界面。

<p align="center">
  <img src="packaging/site/toolbar/primary.png" width="636" alt="截图工具栏，箭头工具已选中"><br>
  <img src="packaging/site/toolbar/zh-CN.png" width="544" alt="箭头样式、颜色、线宽和透明度设置">
</p>

- **讲清操作顺序**　按 `N`，依次点击要标记的位置，序号自动递增。按 `H` 可以突出显示一块区域。
- **调整标注**　按住 `Shift` 画正方形、圆或 45° 方向的箭头。滚动线宽数值或点击输入精确值，工具会记住各自的样式。
- **遮住隐私信息**　按 `7` 打马赛克，按 `9` 模糊。从 1.0.6 起，盖上去的颜色只取自周围露出来的部分，不取被盖住的内容，遮住的文字不会留在图里。分享前看一眼有没有盖全。更早的版本是把原内容取平均，有可能被还原，密码、账号请改用完全不透明的实心色块。只想装饰时，可以在「偏好设置 → 截图」里换回以前的效果。
- **复制图片里的文字**　仅限 macOS。在截图选区或贴图上按 `O`，Apple Vision 会在本机识别简繁中文、日文和英文，并把结果复制到剪贴板。

## 管理贴图

复制多张图片或图片文件路径，按 `F3` 就能并排对照。也可以贴上 HTML 文本或 `#007ACC` 这样的色值。右键打开贴图菜单，可开启鼠标穿透，继续操作下方的窗口。

| 操作 | 默认快捷键 |
| :--- | :--- |
| 在贴图上直接标注，或结束标注 | `Space` |
| 调整透明度 / 切换缩略图 | `-`、`=` / `T` |
| 隐藏当前贴图 / 关闭当前贴图 | `Esc` / `Delete` |
| 显示或隐藏当前分组的全部贴图 | `Shift+F3` |
| 解除所有贴图的鼠标穿透 | `Shift+F4` |

<details>
<summary><strong>更多快捷键</strong></summary>

下表中的 `Ctrl` 在 macOS 上换成 `⌘`。

| 场景 | 按键 | 操作 |
| :--- | :--- | :--- |
| 截图 | `Ctrl+A` / `Esc` | 选中当前显示器 / 取消截图 |
| 截图 | 方向键或 `WASD` | 微调 1 像素，按住 `Shift` 微调 10 像素 |
| 截图 | `,` / `.` | 回放上一条 / 下一条历史选区 |
| 截图 | `C` / `Shift` | 复制像素颜色 / 切换 HEX、RGB、HSL |
| 标注 | `1` `2` `3` `4` | 矩形、椭圆、箭头、折线 |
| 标注 | `5` `6` `7` `8` `9` | 画笔、记号笔、马赛克、文字、模糊 |
| 标注 | `V` / `0` / `Delete` | 选择、橡皮擦、删除选中标注 |
| 标注 | `Ctrl+Z` / `Ctrl+Shift+Z` | 撤销 / 重做 |
| 输出 | `Enter`、双击或 `Ctrl+C` | 复制截图 |
| 输出 | `Ctrl+S` / `Ctrl+Shift+S` | 快速保存 / 另存为 |
| 输出 | `Ctrl+T` 或鼠标中键 | 将选区直接贴到屏幕上 |
| 贴图 | 方向键 / `Shift` + 方向键 | 移动 1 / 10 像素 |
| 贴图 | `R` / `Shift+R` | 顺时针 / 逆时针旋转 90° |
| 贴图 | `1` / `2` / `0` | 水平翻转、垂直翻转、恢复 100% 缩放 |
| 贴图 | `Alt+C` / `C` | 开关取色器 / 复制颜色 |
| 贴图 | `Ctrl+C` / `Ctrl+S` | 复制 / 保存贴图 |

</details>

## 隐私与更新

截图、标注和贴图都在本机完成，无需账号，没有广告或遥测。快速保存默认写入图片目录下的 `PinPaste` 文件夹，可在「偏好设置 → 输出」里更改。

直装版和便携版默认在启动时及此后约每天检查一次 GitHub Releases。支持自动安装的版本会在空闲时更新，截图、标注或仍有贴图时会推迟重启。可在「偏好设置 → 常规」关闭自动检查或自动安装，也可从托盘菜单手动检查。

更新请求会向 GitHub 提供 IP 地址、通用 User-Agent 和请求路径，路径可能包含版本、平台及架构。PinPaste 不上传截图、剪贴板内容或设备 ID。商店构建由对应商店更新。安装更新前会验证更新清单签名及文件的 SHA-256 校验值。[隐私政策](https://pinpaste.top/zh/privacy/)

<details>
<summary><strong>配置、语言和权限</strong></summary>

- 在「偏好设置 → 常规 → 界面语言」中跟随系统或选择 11 种语言之一。
- macOS 直装版可在「系统设置 → 隐私与安全性 → 辅助功能」中授权识别窗口内部控件。商店版不请求此权限。
- 启用贴图备份后，备份信息保存在应用缓存目录的 `pins_backup.toml` 中。

| 系统 | 直装版默认配置文件 |
| :--- | :--- |
| macOS | `~/Library/Application Support/dev.pinpaste.PinPaste/config.toml` |
| Windows | `%APPDATA%\pinpaste\PinPaste\config\config.toml` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/pinpaste/config.toml` |

</details>

## 从源码构建

安装 [Rust](https://rustup.rs/) 和 [just](https://github.com/casey/just)。仓库通过 [rust-toolchain.toml](https://github.com/leaker/pinpaste/blob/main/rust-toolchain.toml) 指定工具链。macOS 需要 Xcode，Ubuntu 24.04 可先查看[原生依赖列表](https://github.com/leaker/pinpaste/blob/main/packaging/ci/install-linux-deps.sh)。

```sh
git clone https://github.com/leaker/pinpaste.git
cd pinpaste
just run-release
```

macOS 下该命令会打包并启动 `target/bundle.noindex/PinPaste.app`。Windows 和 Linux 也可以直接运行 `cargo run --locked --release -p pinpaste`。用 `just ci` 检查格式、Clippy 和测试。

[架构设计](https://github.com/leaker/pinpaste/blob/main/docs/DESIGN.md) · [翻译文件](https://github.com/leaker/pinpaste/tree/main/assets/locales) · [反馈问题](https://github.com/leaker/pinpaste/issues) · [Apache-2.0 许可证](LICENSE)
