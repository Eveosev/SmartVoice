# SmartVoice 0.1.0 功能现状

适用于 0.1.0 的 Apple Silicon 安装包。以下按用户在这个版本中能否实际完成操作整理，核对了桌面入口、Rust 调用路径和发布产物。

## 已经可用

- **跨应用听写。** 在普通文本框按住右侧 Option 说话，松手后写入。SenseVoice 支持普通话和粤语，Nemotron 支持普通话流式预览。本地模型在首次下载后可以离线听写。[模型索引](MODEL_INDEX.md)
- **自动标点与历史。** 录音中显示草稿，松手后在本机补标点；历史保留识别原文和最终文本。关闭 AI 润色也可以用标点。[标点方案与验证](plans/dictation-punctuation.md)
- **词典、迁移与文字助手。** 可以维护词条、导入导出 CSV、从历史修改中学习误识写法，以及用单文件备份迁移词典和可选历史。配置兼容语言模型后，可在助手卡片中改写、翻译和问答。[词典](../crates/kb/src/store.rs) · [备份](../crates/core/src/library.rs) · [文字助手](../crates/core/src/assist.rs)

## 尚未实现或只完成一部分

| 用户想做的事 | 0.1.0 的实际行为 | 实现依据 |
| --- | --- | --- |
| 在密码输入框自动停止写入 | 默认写入器使用剪贴板粘贴，焦点探测固定返回可编辑。内核有密码框分支，但默认写入器无法提供这个状态。听写前请将光标放在普通文本框。 | [写入器](../crates/inject/src/lib.rs) · [定稿流程](../crates/core/src/lib.rs) |
| 加密本地历史、控制保留期限 | 历史使用普通 SQLite；“本地数据加密”仅保存界面偏好。可手动备份和迁移；设置中没有按天自动清理历史或录音的策略。API 密钥另走系统钥匙串。 | [存储](../crates/storage/src/lib.rs) · [高级设置](../apps/desktop/src/windows/main/pages/settings/Advanced.tsx) · [密钥](../crates/backend/src/secrets.rs) |
| 在多台电脑自动同步词典和历史 | 当前可手动导出、导入。WebDAV、S3、Syncthing 只有配置定义，开启后上传和下载仍返回未实现。 | [同步客户端](../crates/sync/src/lib.rs) · [手动迁移](../crates/core/src/library.rs) |
| 直接用 Qwen3-ASR Q4 完成整次本地听写 | 0.6B 和 1.7B 支持导入及本地服务配置；发布分支的 MLX 批量定稿会走 Whisper 回退。仅把 Qwen 设为默认，不能保证最终文字来自 Qwen。 | [模型索引](MODEL_INDEX.md) · [后端路由与回归测试](../crates/backend/src/manager.rs) |
| 边说边按词典纠错、边说边润色 | 实时草稿、开始前的热词和松手后的词典修正已接通。录音过程中用稳定片段持续检索、把高置信专名更新到浮窗，以及按 ASR 置信度加权仍未贯通。分段润色偏好可保存，当前主要在松手后润色。 | [检索](../crates/kb/src/retrieval.rs) · [听写流程](../crates/core/src/lib.rs) · [设置](../crates/storage/src/lib.rs) |
| 按应用或屏幕内容调整措辞 | 文字助手可显式读取选区；自动上下文采集器开启后仍返回空快照。窗口标题、光标前后文、截图以及据此按应用调整语气均未接入听写。 | [上下文采集](../crates/context/src/lib.rs) · [助手入口](../apps/desktop/src-tauri/src/lib.rs) |
| 用独立热键翻译，或向自己的 PDF 提问 | 助手卡片内可翻译和问答；全局热键处理目前绑定听写。设计中的文档分块、向量索引和 PDF 检索没有对应的产品入口。 | [热键绑定](../crates/core/src/lib.rs) · [助手卡片](../apps/desktop/src/windows/ask-card/AskCard.tsx) · [知识库设计](design/KB_DESIGN.md) |
| 朗读听写结果或助手回答 | CosyVoice2 和 Kokoro 在模型页中列为规划项；下载、启动和设为默认被禁用，尚无朗读入口。 | [模型清单](../models/manifest.toml) · [模型操作](../crates/core/src/catalog.rs) |
| 下载中断后从已有字节继续 | 可暂停或重试；当前下载器下一次从头开始。大模型在不稳定网络下需要重新传输。 | [模型下载器](../crates/asr/src/download.rs) · [Sherpa 模型安装](../crates/asr/src/sherpa.rs) |
| 口述“逗号”“换一段”精确排版 | 本版根据语境自动断句，没有独立的口述排版指令模式。 | [标点实现](../crates/core/src/punctuation.rs) · [设计范围](plans/dictation-punctuation.md) |
| 在应用内升级，或在其他平台直接安装 | 当前从 GitHub 手动安装更新。本次只发布 Apple Silicon DMG；Intel Mac、Windows、Linux 没有本版安装包。Linux 的 IBus/Fcitx5 直接写入仍是占位实现。 | [打包入口](../scripts/package-macos-dmg.sh) · [桌面配置](../apps/desktop/src-tauri/tauri.conf.json) · [Linux 写入](../crates/inject/src/lib.rs) |

## 已有实现、仍待真机验收

发布时验证了安装包完整性、应用结构、架构、最低系统版本及内置标点权重；普通话和粤语真实音频覆盖了识别、流式预览、标点和最终文本。自动化写入测试使用内存接收器。以下场景仍需独立设备验收：

- 全新用户从 GitHub 下载，在 macOS 13.3 或较早 M 系列硬件上首次启动、授权，再在其他应用按右侧 Option 写入。
- 从旧版升级后，输入监控和辅助功能授权是否需要重新确认。本版使用临时签名，尚未使用 Developer ID 签名和 Apple 公证。
- 用多人长录音、自然停顿、中粤英混说测标点质量和长句延迟。当前真实音频样例覆盖不能代替独立粤语标点评测。
