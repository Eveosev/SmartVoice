# SmartVoice 前端改版方案（v1 草案）

> 范围：`apps/desktop/src`（React 18 + Vite，Tauri 2 多窗口：main / recording-overlay / ask-card）。基线：main@4612657（M2 v1）。PR #4 的实验开关并入「高级 / 实验」页。
> 参考：Voxt（上游 [hehehai/voxt](https://github.com/hehehai/voxt)，现位于 [sgl-project/sglang-omni/Voxt](https://github.com/sgl-project/sglang-omni/tree/main/Voxt)，SwiftUI，[Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0)）。只借鉴设计思路，没有复制它的图标或代码。参考截图在 [`ui/refs/`](ui/refs/)，出处见 §2。
> 产物：静态稿 [`ui/mockup/index.html`](ui/mockup/index.html)（查询参数 `?theme=light|dark&page=home|history|dict|model|adv|onboard|hud`），截图在 [`ui/shots/`](ui/shots/)，参考图在 [`ui/refs/`](ui/refs/)。

## 1. 现状审计

截图是用 Vite dev 加 Playwright 无头 Chromium 截的，Tauri 的 `invoke` 用假数据模拟：

| 听写页 + 设置 + 历史 | 词典页 | 录音浮窗 |
|---|---|---|
| ![现状：听写、设置和历史堆在同一页](ui/shots/before_dictation.png) | ![现状：词典页的词条列表和编辑表单](ui/shots/before_dictionary.png) | ![现状：录音浮窗只有一张录音中卡片](ui/shots/before_overlay.png) |
| [`ui/shots/before_dictation.png`](ui/shots/before_dictation.png) | [`ui/shots/before_dictionary.png`](ui/shots/before_dictionary.png) | [`ui/shots/before_overlay.png`](ui/shots/before_overlay.png) |

注：截图里的 `Invalid Date` 和 `undefined(别名)` 有一部分是假数据字段不全造成的。不过这也说明界面在字段缺失时没有兜底显示，这本身就是问题。

| # | 问题 | 位置 |
|---|---|---|
| A1 | **信息架构平铺**：听写、设置、历史三块堆在同一页，顶部只有两个 tab，设置项全部罗列，没有分组 | `Hub.tsx` |
| A2 | **没有导航壳**：没有侧边栏，窗口变宽后内容被 `max-width:960px` 挤在左侧 | `base.css .hub` |
| A3 | **只有深色**：`color-scheme: dark` 写死，不跟随系统，也没有浅色 | `base.css :root` |
| A4 | **颜色硬编码**：`#151a13`、`#2a3b1f`、`#3b1d1a`、`#e0b44e` 等散落在各处，只有 7 个变量 | `base.css` |
| A5 | **控件原生感强**：`file input` 的 "Choose File" 直接露出来；复选框没换成开关；没有 focus 样式 | Dictionary / Hub |
| A6 | **层级弱**：h1/h2 的字号、字重差别小；卡片里标签和输入框密度大；按钮没有主次之分（主按钮是暗绿色，对比度不够） | 全局 |
| A7 | **状态表达混乱**：右上角状态胶囊里混着 `undefined`、路径、来源，没有统一的后端状态 | Hub head |
| A8 | **历史是可编辑的 textarea 列表**：看不出替换了哪些词，操作按钮每条重复三个 | Hub 历史 |
| A9 | **录音浮窗**只是普通卡片：没有波形、没有计时、没有模型加载 / 降级等状态 | `Overlay.tsx` |
| A10 | **没有首次引导**：模型缺失时只有一个「下载 / 校验模型」按钮 | Hub |

现有深色色板（来自 `base.css`，保留为 dark 主题）：

| 变量 | 值 | | 硬编码 | 值 |
|---|---|---|---|---|
| --bg | #11140f | | 输入框背景 | #151a13 |
| --fg | #e8efe3 | | 主按钮背景 / 边框 / 文字 | #2a3b1f / #3d5a2a / #d6f0c2 |
| --muted | #9aa894 | | 危险按钮背景 / 边框 / 文字 | #3b1d1a / #6b2e28 / #ffcfc8 |
| --accent | #7cb342 | | 进行中黄 | #e0b44e |
| --card | #1b2118 | | 提示条背景 | #1a2216 |
| --border | #2c3528 | | 中置信度边框 | #8a6a20 |
| --danger | #e85d4c | | 空闲灰 | #6b7464 |

## 2. Voxt 界面分析

参考截图来自上游 [hehehai/voxt](https://github.com/hehehai/voxt)（现位于 [sgl-project/sglang-omni/Voxt](https://github.com/sgl-project/sglang-omni/tree/main/Voxt)），许可证为 [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0)。版权归原作者及贡献者所有。这三张图只作界面参考，没有复制其代码或图标。

| README 主窗口 + HUD | 小窗 HUD | 词典分类 |
|---|---|---|
| ![Voxt README：主窗口与底部录音 HUD](ui/refs/voxt_readme_shot.jpg) | ![Voxt 小窗：侧栏与底部 HUD](ui/refs/voxt_small.jpg) | ![Voxt 词典：类别与词条](ui/refs/dictionary-categories.png) |
| [`ui/refs/voxt_readme_shot.jpg`](ui/refs/voxt_readme_shot.jpg) | [`ui/refs/voxt_small.jpg`](ui/refs/voxt_small.jpg) | [`ui/refs/dictionary-categories.png`](ui/refs/dictionary-categories.png) |

- **信息架构**（`Settings/Shell/SettingsNavigationTypes.swift` 里的 `SettingsTab`）：Home（报表）/ General / Model / Feature / Dictionary / App Branch / History / Permissions / Hotkey / About。主侧栏只露出高频的几项（Home、Custom、Dictionary、History），其余放进 Custom 或底部图标区。
- **布局**：侧栏固定宽 172pt，每项高 36pt，图标占 18pt。内容区是一块圆角 16 的大面板（panel），浮在窗口背景上。窗口背景和面板之间有轻微的明度差（浅色 0.98 / 白；深色 0.09 / 0.125）。
- **首页**：一句话 slogan，加上「按 `FN` 开始 / 停止」的按键提示（kbd 样式）。下面是 2×2 统计卡（听写时长、字数、翻译字数、平均速度）、7 日折线图、按 App 分布的条形图和自动学习的词汇。**它用数据驱动首页，把价值直接摆给用户看**。
- **组件**：分组列表（modelGroupFill 加一层白色内表）、圆角 10 的控件、圆角 6 的对话框；选中态用 accent 12% 填充加 35% 描边；状态用小圆点表示。
- **录音 HUD**（`Windows/RecordingOverlay*`、`WaveformView.swift`）：屏幕底部居中的深色胶囊。左边是 16 根波形条加图标，下方显示实时转写文字，可以展开成回答卡片（WaveformAnswerCard）。
- **动效**：波形按音量做弹簧动画；HUD 渐显加位移；按钮状态切换用短过渡。
- **字体**：系统字体（SF）。标题 semibold，正文 13pt，次要信息 secondary 灰。数字比较大，突出统计值。
- **我们不跟的地方**：Voxt 的配色是中性灰加系统蓝，偏「工具感」。我们浅色改走暖纸色，以区别于它，也和 Typeless 拉开差距。Meeting / Note / App Branch 这类模块暂不做。

## 3. 新信息架构与线框

```mermaid
flowchart LR
  M[主窗口] --> S[侧边栏]
  S --> H[首页 统计+最近纠正]
  S --> Hi[历史]
  S --> D[词典]
  S --> G[设置分组]
  G --> G1[通用: 语言/麦克风/自动粘贴/主题]
  G --> G2[模型与后端: 状态卡/后端类型/模型列表/降级开关]
  G --> G3[热键]
  G --> G4[高级/实验: 加密/置信度加权/LLM润色 + 参数]
  S --> F[底部: 后端状态胶囊]
  O[首次引导窗口] -->|完成| M
  T[菜单栏图标+状态点] --> M
  R[录音 HUD 窗口] -.订阅.-> E((dictation-state / backend://status))
  F -.订阅.-> E
  T -.订阅.-> E
```

**页面线框**（浅色 / 深色对照见下方表格。静态稿是 [`ui/mockup/index.html`](ui/mockup/index.html)，用查询参数 `theme` 和 `page` 切换）：
- **首页** `home`：标题加热键 kbd；4 张统计卡（今日听写时长、字数、平均速度、词典命中）；近 7 天柱状图；「最近纠正」列表（原词删除线 → 规范词，旁边标「本地替换 / LLM」）。数据来自 history 聚合，前端算或者新增 `stats_summary` 命令。
- **历史** `history`：搜索框加分段筛选（全部 / 有替换 / 已编辑）。每行显示文本（替换过的词高亮）、时间、耗时、模型、徽标。点击行展开，就地编辑，并提供「加入词典 / 撤销替换 / 检索调试」，不再每行都铺三个按钮。
- **词典** `dict`：左边列表（名称、别名 chip、误识、类别、命中数），右边编辑面板（主从布局）。CSV 导入 / 导出改成按钮；重名提示 inline 显示在字段下方。
- **模型与后端** `model`：顶部状态卡（状态点、后端类型、模型、内存、预热耗时、`/health`），加上「测试一句 / 切换后端」；后端类型用分段控件（本机 / 局域网 / 云端）；降级开关；模型列表（已安装 / 下载进度）。
- **高级 / 实验** `adv`：三个实验开关，默认关，都带「实验」徽标和一句话说明；润色参数（地址、模型、超时、温度）只在润色开关打开后才可编辑。
- **首次引导** `onboard`，三步，顶部有进度条：
  1. 选后端（检测硬件后给推荐）。
  2. 选模型：卡片单选，可以导入已有目录；下载进度带 SHA256 校验。
  3. 试一句：按右 ⌥ 说话，显示识别结果和耗时，通过后才完成。

| 页面 | 浅色 | 深色 |
|---|---|---|
| 首页 | ![浅色首页：统计卡、近 7 天字数和最近纠正](ui/shots/after_light_home.png) [`ui/shots/after_light_home.png`](ui/shots/after_light_home.png) · [稿](ui/mockup/index.html?theme=light&page=home) | ![深色首页：统计卡、近 7 天字数和最近纠正](ui/shots/after_dark_home.png) [`ui/shots/after_dark_home.png`](ui/shots/after_dark_home.png) · [稿](ui/mockup/index.html?theme=dark&page=home) |
| 历史 | ![浅色历史：搜索、筛选和替换高亮](ui/shots/after_light_history.png) [`ui/shots/after_light_history.png`](ui/shots/after_light_history.png) · [稿](ui/mockup/index.html?theme=light&page=history) | ![深色历史：搜索、筛选和替换高亮](ui/shots/after_dark_history.png) [`ui/shots/after_dark_history.png`](ui/shots/after_dark_history.png) · [稿](ui/mockup/index.html?theme=dark&page=history) |
| 词典 | ![浅色词典：左侧列表和右侧编辑](ui/shots/after_light_dict.png) [`ui/shots/after_light_dict.png`](ui/shots/after_light_dict.png) · [稿](ui/mockup/index.html?theme=light&page=dict) | ![深色词典：左侧列表和右侧编辑](ui/shots/after_dark_dict.png) [`ui/shots/after_dark_dict.png`](ui/shots/after_dark_dict.png) · [稿](ui/mockup/index.html?theme=dark&page=dict) |
| 模型与后端 | ![浅色模型页：状态卡、后端分段和模型列表](ui/shots/after_light_model.png) [`ui/shots/after_light_model.png`](ui/shots/after_light_model.png) · [稿](ui/mockup/index.html?theme=light&page=model) | ![深色模型页：状态卡、后端分段和模型列表](ui/shots/after_dark_model.png) [`ui/shots/after_dark_model.png`](ui/shots/after_dark_model.png) · [稿](ui/mockup/index.html?theme=dark&page=model) |
| 高级 / 实验 | ![浅色高级页：实验开关和润色参数](ui/shots/after_light_adv.png) [`ui/shots/after_light_adv.png`](ui/shots/after_light_adv.png) · [稿](ui/mockup/index.html?theme=light&page=adv) | ![深色高级页：实验开关和润色参数](ui/shots/after_dark_adv.png) [`ui/shots/after_dark_adv.png`](ui/shots/after_dark_adv.png) · [稿](ui/mockup/index.html?theme=dark&page=adv) |
| 首次引导 | ![浅色引导：选择模型并显示下载进度](ui/shots/after_light_onboard.png) [`ui/shots/after_light_onboard.png`](ui/shots/after_light_onboard.png) · [稿](ui/mockup/index.html?theme=light&page=onboard) | ![深色引导：选择模型并显示下载进度](ui/shots/after_dark_onboard.png) [`ui/shots/after_dark_onboard.png`](ui/shots/after_dark_onboard.png) · [稿](ui/mockup/index.html?theme=dark&page=onboard) |
| 录音 HUD | ![浅色主题下的录音 HUD 各状态](ui/shots/after_light_hud.png) [`ui/shots/after_light_hud.png`](ui/shots/after_light_hud.png) · [稿](ui/mockup/index.html?theme=light&page=hud) | ![深色主题下的录音 HUD 各状态](ui/shots/after_dark_hud.png) [`ui/shots/after_dark_hud.png`](ui/shots/after_dark_hud.png) · [稿](ui/mockup/index.html?theme=dark&page=hud) |

```mermaid
stateDiagram-v2
  [*] --> 未配置
  未配置 --> 下载中: 引导选模型
  下载中 --> 加载中: 校验通过
  加载中 --> 就绪: 预热完成
  就绪 --> 不可用: 断线/崩溃
  不可用 --> 加载中: 自动重试
  不可用 --> 降级本地: 降级开关=开
  降级本地 --> 就绪: 主后端恢复
```

**状态点映射**（菜单栏、侧栏底部胶囊、HUD 共用一套）：

| 状态 | 颜色 token | 动效 | 侧栏文案 | 点击行为 |
|---|---|---|---|---|
| 未配置 | --muted | 无 | 未配置模型 | 打开引导 |
| 下载中 | --amber | 呼吸 | 下载中 62% | 跳到模型页 |
| 加载中 | --amber | 呼吸 | 加载中 ~3s | — |
| 就绪 | --success | 无 | Qwen3-ASR · 就绪 | 模型页 |
| 不可用 | --danger | 无 | 后端不可达 | 重试 / 切换后端 |
| 降级本地 | --info | 无 | 已降级 whisper | 模型页 |

## 4. 设计 Token

主题切换方式：`<html data-theme="light|dark">`，默认跟随系统（`prefers-color-scheme`），在「通用 → 外观」里可以手动选：跟随系统 / 浅色 / 深色。

### 4.1 颜色

| Token | Light（暖） | Dark（沿用现有） | 用途 |
|---|---|---|---|
| --bg | #FAF6EE | #11140F | 窗口背景（米纸色） |
| --bg-sidebar | #F3EDE2 | #0D100B | 侧栏 |
| --surface | #FFFDF8 | #1B2118 | 卡片 / 面板（原 --card） |
| --surface-2 | #F6F0E6 | #151A13 | 次级面板、胶囊 |
| --control | #EFE7DA | #151A13 | 输入框、分段控件底 |
| --border | #E6DCCB | #2C3528 | 分隔线、描边 |
| --border-strong | #D6C8B2 | #3D5A2A | 强调描边、开关关闭态 |
| --fg | #2B2520 | #E8EFE3 | 正文（暖黑） |
| --fg-2 | #5E544A | #C3CEBD | 次要正文 |
| --muted | #8C8173 | #9AA894 | 说明、占位 |
| --accent | #C2410C（赤陶） | #7CB342 | 主按钮、选中、高亮 |
| --accent-hover | #A8380A | #8BC34A | 悬停 |
| --accent-soft | #FBE7D6 | #2A3B1F | 选中底、徽标底 |
| --accent-fg | #FFFFFF | #0E130B | accent 上的文字 |
| --amber | #D97706（琥珀） | #E0B44E | 进行中、实验徽标 |
| --amber-soft | #FCEFD3 | #3A3018 | |
| --success | #4D7C0F | #7CB342 | 就绪 |
| --danger | #B91C1C | #E85D4C | 错误、删除 |
| --danger-soft | #FBE2DD | #3B1D1A | |
| --info | #2563EB | #6FA8DC | 降级本地 |
| --hud-bg | rgba(43,37,32,.92) | rgba(17,20,15,.94) | HUD 背景（浅色主题下 HUD 仍是深色，屏幕上更醒目） |
| --hud-fg | #FFF8EE | #E8EFE3 | |
| --focus | 0 0 0 3px rgba(194,65,12,.25) | 0 0 0 3px rgba(124,179,66,.3) | 焦点环 |

对比度：浅色下 #2B2520 / #FAF6EE ≈ 14:1；#FFFFFF / #C2410C ≈ 5.2:1（AA）；#8C8173 / #FAF6EE ≈ 3.6:1，只用于 12px 以上的辅助文字。

### 4.2 字体与字号
`--font-sans: "PingFang SC","Noto Sans CJK SC","Noto Sans SC",system-ui,sans-serif`；`--font-mono: ui-monospace,"SF Mono",Menlo,monospace`。数字用 `font-variant-numeric: tabular-nums`。

| Token | 字号 / 行高 | 字重 | 用途 |
|---|---|---|---|
| --text-display | 22/30 | 600 | 页面标题 |
| --text-stat | 22/28 | 600 | 统计数字 |
| --text-title | 15/22 | 600 | 卡片标题 |
| --text-body | 14/21 | 400 | 正文 |
| --text-sm | 13/19 | 400 | 控件、列表 |
| --text-xs | 12/17 | 400 | 说明、meta、chip |
| --text-overline | 11/16 | 500 + letter-spacing .04em | 分组标题 |

### 4.3 圆角、间距、阴影、动效
- 圆角：`--r-xs 5`（kbd）、`--r-sm 6`（分段内项）、`--r-md 8`（按钮、输入框）、`--r-lg 12`（卡片）、`--r-xl 14`（窗口 / 面板）、`--r-pill 999`。
- 间距（4 基）：`--s-1 4`、`--s-2 8`、`--s-3 12`、`--s-4 16`、`--s-5 20`、`--s-6 24`、`--s-8 32`。页面内边距 24/28，卡片 14/16，列表行 10。
- 阴影：`--shadow-1`（浅色 `0 1px 2px rgba(80,55,30,.06)`，暖棕色调；深色 `0 1px 2px rgba(0,0,0,.4)`）、`--shadow-2`（浮层 / HUD `0 8px 24px`）。
- 动效：`--ease: cubic-bezier(.2,.8,.2,1)`；`--dur-fast 120ms`（hover / 开关）、`--dur 200ms`（展开 / 页面切换）、`--dur-hud 180ms`（HUD 进入：opacity 0→1，translateY 8→0）。呼吸点 1.2s。用户开了 `prefers-reduced-motion` 时关闭波形弹簧和呼吸动画。

## 5. 组件规范

| 组件 | 规格 |
|---|---|
| Sidebar / NavItem | 宽 200；项高 34，r-md；选中态 = surface 底 + shadow-1 + 图标 accent 色；分组标题用 overline；底部放 BackendStatusPill |
| BackendStatusPill | surface-2 底，dot 8px + 「模型 · 状态」+ 右侧后端类型；点击行为见 §3 映射表 |
| Card | surface 底 + border + r-lg + shadow-1；标题行 `ct` 可以带右侧 chip / 操作 |
| StatCard | overline 标签 + stat 数字 + 单位（xs muted） |
| Button | 高 32，r-md；primary（accent / accent-fg）、secondary（surface + border）、ghost、danger-ghost；disabled 透明度 .5；focus 显示 --focus |
| Input / Select | 高 32，control 底，r-md；错误态 = danger 描边 + 下方 xs 错误文字（重名提示放这里） |
| FileButton | 隐藏原生 `input[type=file]`，用 Button 触发 |
| Switch | 34×20；开 = accent，关 = border-strong；用于全部布尔设置项 |
| SegmentedControl | control 底，r-md，内项 r-sm；选中项 surface + shadow-1 |
| SettingsGroup / Row | 分组标题（overline）+ 圆角列表；行内左侧「标题 + 说明」，右侧控件；行间 1px 分隔 |
| Chip / Badge | r-pill，xs；中性 / accent-soft（替换、命中）/ amber-soft（实验、降级）/ danger-soft |
| Kbd | mono 11 / 600，control 底，底边 2px |
| ListRow（历史） | 文本高亮替换词（mark = accent-soft）；meta 行；hover 时才显示操作按钮 |
| MasterDetail（词典） | 左列表 1.6fr / 右编辑 1fr；窗口宽度 <860 时右侧改为抽屉 |
| ProgressBar | 高 6，control 轨道 + accent 填充；旁边写「已下载 / 总量 · 预计时间 · 校验」 |
| OptionCard（引导） | radio + 标题 + 推荐 chip + 规格说明；选中 = accent 描边 + focus 环 |
| Toast | 右下角，surface + shadow-2，3s 后消失；替代现在的 `message` 横幅 |
| EmptyState | 图标 + 一句话 + 主操作（比如「去词典添加第一个词条」） |

## 6. 录音 HUD

窗口：`recording-overlay`，透明、无边框、置顶、不抢焦点，位于屏幕底部居中、距底 80px。实现时要注意 macOS 27 的 TSM 约束：HUD 只负责显示，不处理按键。

| 浅色主题 | 深色主题 |
|---|---|
| ![浅色主题下的录音 HUD：录音、识别、加载、降级和结果](ui/shots/after_light_hud.png) [`ui/shots/after_light_hud.png`](ui/shots/after_light_hud.png) · [稿](ui/mockup/index.html?theme=light&page=hud) | ![深色主题下的录音 HUD：录音、识别、加载、降级和结果](ui/shots/after_dark_hud.png) [`ui/shots/after_dark_hud.png`](ui/shots/after_dark_hud.png) · [稿](ui/mockup/index.html?theme=dark&page=hud) |

| 状态 | 内容 | 尺寸 |
|---|---|---|
| 录音中 | 红点 + 16 根波形条（accent 色，高度 = RMS，弹簧动画）+ 计时 + 「松开结束」 | 胶囊 300×48，r 24 |
| 识别中 | 呼吸琥珀点 + 「正在识别…」+ 已耗时 | 同上 |
| 模型加载中 | 「模型加载中，说完会自动识别」（录音照常进行，音频缓存） | 同上 |
| 降级本地 | info 点 + 「主后端不可达 · 已用本地 whisper」 | 同上 |
| 不可用 | danger 点 + 「识别失败，录音已保存」+ 重试 | 同上 |
| 完成 / 流式（P1） | 展开成卡片 420 宽：状态行 + 文本（替换词用 accent 色）+ 「撤销替换 ⌘Z」，1.5s 后淡出 | r 16 |

数据来源：`dictation-state`（phase、last_text、applied_cards），新增 `backend://status` 和音量事件 `audio://level`（约 30Hz，0–1）。浅色和深色主题下 HUD 背景都是深色，只换 accent 颜色。

## 7. 实现计划与迁移

**文件映射**（前端没有引入新框架，保持 React + CSS 变量，不加 Tailwind，依赖最少）：

| 文件 | 改动 |
|---|---|
| `src/styles/tokens.css`（新） | §4 全部变量，light / dark 两套 + `prefers-color-scheme` |
| `src/styles/base.css` | 改成只放 reset + 基础元素，引用 token；删除所有硬编码颜色 |
| `src/styles/components.css`（新） | §5 组件类 |
| `src/ui/*.tsx`（新） | Button、Switch、Segmented、Card、StatCard、SettingsGroup/Row、Chip、Kbd、ProgressBar、Toast、StatusDot |
| `src/theme.ts`（新） | 主题读写（settings.theme: system/light/dark）+ 写 `data-theme` |
| `src/windows/main/Shell.tsx`（新） | 侧栏 + 路由（简单的 state 路由，不引 router） |
| `src/windows/main/Hub.tsx` | 拆成 `pages/Home.tsx`、`pages/History.tsx`、`pages/settings/{General,ModelBackend,Hotkey,Advanced}.tsx` |
| `src/windows/main/Dictionary.tsx` | 改成主从布局，复用 ui 组件 |
| `src/windows/onboarding/*`（新窗口） | 三步引导；`vite.config.ts` 加入口，`tauri.conf.json` 加窗口 |
| `src/windows/recording-overlay/Overlay.tsx` | HUD 状态机 + 波形组件 |
| `src/api.ts` | 新增 `backendStatus()`、`listenBackend()`、`listenLevel()`、`statsSummary()`；Settings 加 `theme` |
| Rust `src-tauri` | `theme` 设置字段；`audio://level` 事件；`backend://status`（随 BackendManager 落地）；HUD 窗口透明配置 |

**迁移步骤**（每步一个 PR，都可以单独回滚）：
1. **PR-UI1 Token 与主题**：加 tokens.css 和 theme.ts，base.css 改用变量。dark 的观感保持不变（截图对比验证）；light 可以在设置里切换。
2. **PR-UI2 组件库加导航壳**：ui 组件 + Shell 侧栏，把 Hub 拆成多页；功能不变，设置分组进「通用 / 模型与后端 / 热键 / 高级·实验」（合入 PR #4 的三个开关）。
3. **PR-UI3 历史与词典改版**：高亮替换、展开编辑、主从词典、FileButton、inline 重名提示。
4. **PR-UI4 首页统计**：`stats_summary` 命令，加统计卡和 7 日图（用纯 SVG / CSS，不引图表库）。
5. **PR-UI5 HUD**：音量事件、波形、状态机。
6. **PR-UI6 引导与后端状态**：和 BackendManager 一起做；新增引导窗口、状态胶囊、菜单栏状态点（菜单栏图标用 Tauri tray 换模板图标，每种状态一张）。

**验证**：沿用这次的方式，Vite + Playwright 加模拟 invoke，每个 PR 自动截 light / dark 两套图，放进 PR 描述；最后在 Mac 上实测 HUD 透明窗口和 tray。

## 8. 已定决策（2026-10-16 用户确认）
| # | 决策 |
|---|---|
| D1 | 浅色主色 = **赤陶 #C2410C**（`--accent`）；琥珀 #D97706 为次色，只用于「进行中 / 实验 / 降级」 |
| D2 | 浅色主题下 **HUD 仍保持深色胶囊**（`--hud-bg` 深色），只换 accent |
| D3 | 首页 = **统计卡 + 7 日图 + 最近纠正**（见 §3 首页） |
| D4 | 默认主题 **跟随系统**（`settings.theme = system`），可手动切浅色 / 深色 |
| D5 | 首次引导是 **独立窗口**（`src/windows/onboarding`），不占用主窗口 |
| D6 | 侧栏 **暂不加入 M3 占位**（翻译 / Ask anything）；M3 落地时再加 |
