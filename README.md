# SmartVoice

在 Mac 上用普通话或粤语写消息、记笔记、回邮件。把光标放在想写字的地方，**按住键盘右侧的 Option（⌥）说话，松开后，带标点的文字就会出现在光标处。**

**[下载 SmartVoice 0.1.0（macOS）](https://github.com/Eveosev/SmartVoice/releases/download/v0.1.0/SmartVoice-0.1.0-macOS-arm64.dmg)** · **[图文安装与使用指南](docs/USER_GUIDE.md)** · [最新版本与发布说明](https://github.com/Eveosev/SmartVoice/releases/latest)

适用于 Apple Silicon（M 系列芯片），需要 macOS 13.3 或更高版本。安装包约 78 MB，听写模型在应用内另行下载。

## 第一次听写

> 首次安装推荐配合 **[图文安装与使用指南](docs/USER_GUIDE.md)** 操作，内含下载 DMG、解除 macOS「隐私与安全 → 仍要打开」拦截、三项权限授权与听写演示完整截图。

1. **安装。** 打开下载的 DMG，把 SmartVoice 拖到「应用程序」，再从「应用程序」启动。升级时请先退出正在运行的旧版。
2. **选择模型。** 打开「模型选择」，下载 **SenseVoice-Small**，完成后点「使用」。说粤语时，在「通用 → 识别语言」选择「粤语（SenseVoice）」并保存。
3. **允许听写。** 根据提示在「系统设置 → 隐私与安全性」为 SmartVoice 开启麦克风、输入监控和辅助功能。它们分别用于录音、在其他应用中响应热键，以及将文字写到光标处。
4. **试说一句。** 打开「备忘录」，点一下正文。按住右侧 ⌥ 说「今日落雨，我哋改聽日出發好唔好」，看到浮窗出字后松手，看看备忘录里是否写入了「今日落雨，我哋改聽日出發好唔好？」。

## 听写时的自动标点

按住听写键时可以看实时草稿，松开后 SmartVoice 会根据整段话补上逗号、句号或问号。自动标点默认开启，随应用安装；关闭 AI 润色也能使用。想对比效果，可以在「通用 → 听写自动标点」切换并保存。

使用本地模型时，录音、识别和自动标点都在你的 Mac 上完成。首次下载听写模型后即可离线使用。普通话和粤语都可以从 SenseVoice-Small 开始；如果常用普通话，也可以在「模型选择」里试试 Nemotron 的流式听写。

## 常见问题

**首次打开时，macOS 提示无法验证开发者？** 此安装包尚未经过 Apple 公证。确认安装包来自本仓库后，先尝试打开一次，再前往「系统设置 → 隐私与安全性」，找到 SmartVoice 并点「仍要打开」。[Apple 操作说明](https://support.apple.com/zh-cn/102445)

**在 SmartVoice 里能听写，切到其他应用就没反应？** 在 SmartVoice 的「热键」页查看输入监控状态，确认系统已允许「应用程序」里的这份 SmartVoice，然后退出并重新打开。如果录音浮窗有文字、松手后却没有写入，请检查「辅助功能」权限，以及光标是否在可编辑的文本框里。

遇到识别或标点问题，欢迎附上使用的模型、识别语言，以及一组可以公开分享的「实际输出 / 期望输出」。[反馈问题](https://github.com/Eveosev/SmartVoice/issues)

[图文使用指南](docs/USER_GUIDE.md) · [功能现状与已知限制](docs/FEATURE_STATUS.md) · [所有模型](docs/MODEL_INDEX.md) · [开发与贡献](CONTRIBUTING.md) · [开源许可](LICENSE) · [第三方许可](THIRD_PARTY.md)
