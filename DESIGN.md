---
name: AI 网关控制台
description: 本机 UM 网关的 Windows 11 原生监控台
colors:
  background: "#ffffff"
  background-dark: "#0a0a0a"
  surface: "#e5e5e5"
  surface-dark: "#262626"
  border: "#e5e5e5"
  border-dark: "#262626"
  foreground: "#0a0a0a"
  foreground-dark: "#fafafa"
  muted-foreground: "#737373"
  muted-foreground-dark: "#a3a3a3"
  primary: "#171717"
  primary-dark: "#fafafa"
  primary-foreground: "#fafafa"
  primary-foreground-dark: "#0a0a0a"
  success: "#22c55e"
  success-dark: "#4ade80"
  warning: "#eab308"
  warning-dark: "#facc15"
  danger: "#ef4444"
  danger-dark: "#f87171"
  accent-soft: "#bfdbfe33"
  accent-soft-dark: "#1e40af33"
  chart-1: "#93c5fd"
  chart-2: "#3b82f6"
  chart-3: "#2563eb"
  chart-4: "#1d4ed8"
  chart-5: "#1e40af"
  sidebar: "#fafafa"
  sidebar-dark: "#0a0a0a"
  title-bar: "#f8f8f8"
  title-bar-dark: "#171717"
typography:
  display:
    fontFamily: ".SystemUIFont"
    fontSize: "1.5rem"
    fontWeight: 600
    lineHeight: 2rem
  title:
    fontFamily: ".SystemUIFont"
    fontSize: "1.25rem"
    fontWeight: 600
    lineHeight: 1.75rem
  body:
    fontFamily: ".SystemUIFont"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: 1.25rem
  label:
    fontFamily: ".SystemUIFont"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: 1rem
  mono:
    fontFamily: "Consolas"
    fontSize: "0.8125rem"
    fontWeight: 400
    lineHeight: 1.25rem
rounded:
  sm: "4px"
  md: "6px"
  lg: "8px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  card:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.lg}"
    padding: "16px"
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.primary-foreground}"
    rounded: "{rounded.md}"
    padding: "6px 12px"
  button-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.foreground}"
    rounded: "{rounded.md}"
    padding: "6px 12px"
  address-chip:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.foreground}"
    rounded: "{rounded.full}"
    padding: "4px 4px 4px 12px"
  input:
    backgroundColor: "{colors.background}"
    textColor: "{colors.foreground}"
    rounded: "{rounded.md}"
    height: "28px"
---

# Design System: AI 网关控制台

## Overview

**Creative North Star: “Argus 式 Windows 原生监控台”**

控制台把本机 UM 网关、上游认证、用量账本和请求诊断收进一个 GPUI 原生窗口。界面使用 Windows 11 的 Fluent 语言与 Mica 材质：自定义一体化标题栏、可收起的左侧导航、克制的状态色和密度较高的表格。视觉不追求品牌表达，而是让运维用户在几秒内看清“网关是否在跑、登录是否有效、上游是否可达”，再进入下一步动作。

浅色与深色都跟随系统；状态语义色固定，主交互强调色默认使用统一克制色，也可跟随 Windows 强调色。「降低透明」把 Mica 换成纯色窗口，保证不支持 Mica 的环境也不会出现半透明或黑底。界面为简体中文，不使用装饰性渐变、玻璃拟态或手绘图标。

**Key Characteristics:**
- Windows 11 原生标题栏、Mica 与系统托盘习惯
- 中性灰底 + 语义状态色；强调色只用于主操作与选中态
- 六页高密度监控台：总览、请求诊断、运行日志、模型目录、设置、帮助
- 数字、地址、请求 ID 使用等宽字体；正文使用系统 UI 字体
- 最小 540×420 可滚动；150% 缩放下状态卡、脉搏与用量图仍可见

## Colors

中性灰承担页面结构，绿色、黄色、红色只承担状态语义，蓝色只用于图表与选中态。

### Primary
- **墨黑 / 雪白反转**（浅色 #171717，深色 #fafafa）：主按钮、当前选中导航、需要强调的主操作。深色模式下反转为主按钮浅色、文字深色。

### Secondary
- **中性表面**（浅色 #e5e5e5，深色 #262626）：状态卡、区块卡、地址 chip、表头与分组背景。它与页面背景只差一层中性色，不靠阴影制造层次。

### Tertiary
- **图表蓝阶**（#93c5fd → #3b82f6 → #2563eb → #1d4ed8 → #1e40af）：用量趋势的柱/折线、模型输出速率与选中态。蓝色不用于普通正文或装饰。

### Neutral
- **页面背景**（#ffffff / #0a0a0a）：内容与窗口底色。
- **正文**（#0a0a0a / #fafafa）：标题、表格正文与主要读数。
- **次要文字**（#737373 / #a3a3a3）：说明、时间、口径与缺失原因。
- **边框**（#e5e5e5 / #262626）：卡片、输入框、表头分隔。
- **状态语义**：成功 #22c55e / #4ade80；警告 #eab308 / #facc15；危险 #ef4444 / #f87171。
- **选中底色**（#bfdbfe33 / #1e40af33）：请求表选中行与当前筛选；与图表蓝同源。

### Named Rules
**The One Accent Rule.** 主强调色只用于主按钮、当前导航与选中态；一屏内不出现第二种装饰性强调色。

**The Status-Only Color Rule.** 绿色、黄色、红色只表示状态，不用于装饰、标题或普通按钮。

## Typography

**Display Font:** `.SystemUIFont`（系统 UI 字体）
**Body Font:** `.SystemUIFont`
**Label/Mono Font:** Consolas（Windows 默认等宽）

**Character:** 系统 UI 字体承担标题、正文、按钮与标签；Consolas 只承担数字、地址、请求 ID、日志与表格读数。没有展示字体，也不混用第二种正文字体。

### Hierarchy
- **Display**（600，24px/32px）：总览与页面标题；每个页面只有一个。
- **Title**（600，20px/28px）：状态卡值、区块卡标题与关键读数。
- **Body**（400，14px/20px）：说明、表格正文与表单文字。
- **Label**（400，12px/16px）：字段名、口径、时间与缺失原因。
- **Mono**（400，13px/20px）：地址、端口、请求 ID、Token 数、速度与日志行。

### Named Rules
**The Mono-Data Rule.** 数字、地址、ID 与日志使用等宽字体；标题与说明不使用等宽字体。

## Layout

页面由固定宽度侧栏与可滚动内容区组成。侧栏展开 196px，仅图标 84px；窗口宽度低于 800px 时自动使用图标栏，但保存的偏好仍是展开。内容区使用 24px 外边距与 16px 区块间距；卡片默认 8px 圆角、1px 边框、16px 内边距。默认窗口 1060×720，最小 540×420；窄窗下状态卡纵向堆叠、脉搏与 KPI 换行，不横向截断。页面只纵向滚动，表格与日志在自身容器内滚动。

## Elevation & Depth

系统不使用装饰性阴影。深度由中性表面层级、1px 边框和 Mica 背景承担；「降低透明」把窗口与壳表面切到不透明纯色。唯一明显的阴影是右侧请求详情抽屉的 `shadow_xl`，用来把抽屉从内容上抬起；对话框与维护菜单使用主题的对话框/弹层，不额外加投影。

### Named Rules
**The Flat-By-Default Rule.** 静止表面是平的；阴影只出现在抽屉这种确实需要抬起的层。

## Shapes

卡片 8px 圆角，按钮、输入框与分段控件 6px，地址 chip 与状态点使用全圆角。边框统一 1px；不使用渐变、玻璃模糊、斜切或手绘边框。图标来自 Lucide 线性图标集，统一描边与尺寸；不使用 emoji 或手绘 SVG 替代图标。

## Components

### Buttons
- **Shape:** 6px 圆角，紧凑高度 28px。
- **Primary:** 墨黑/雪白反转底、反色文字；用于主操作与当前选中。
- **Hover / Focus:** 主题 hover 底；焦点环使用主题 ring，不使用蓝色描边。
- **Ghost / Secondary:** 透明或中性表面底、正文色；用于刷新、复制、关闭与次要动作。

### Status Cards
- **Shape:** 8px 圆角、1px 边框、16px 内边距，三卡等宽。
- **State:** 左上角 8px 状态点 + 状态词 + 卡片标题；值使用 20px 等宽粗体与语义色；详情使用 14px 次要文字。读取中显示骨架，不用整页 spinner。
- **Responsive:** 窄窗纵向堆叠；三卡始终等宽，详情换行。

### Live Pulse
- **Layout:** 三态卡下方一条紧凑状态带；在途并发、最近首字耗时、整次平均输出速率、自动重登/检查轮次与排队状态各一列。
- **State:** 缺失读数如实写「未知」「暂无」并说明来源，不编造 0。

### Chips
- **Style:** 全圆角、中性表面底、1px 边框、12px 等宽地址；复制按钮在同一 chip 内。
- **State:** 地址 chip 只出现在总览标题行；只读、可复制，不修改外部客户端配置。

### Tables
- **Style:** 表头使用中性表面与 12px 次要文字；行使用 14px 正文，请求 ID 与数字使用等宽。
- **State:** 选中行使用 `accent-soft`；请求行点击打开右侧抽屉；空态不渲染 footer 工具条，只保留扩大时间范围与刷新；KPI 值按亿/万缩写，详情保留精确总数；导出 CSV 覆盖当前筛选的全部结果。

### Fault List
- **Row:** 每条上游故障行显示故障分类、恢复证据与时间；行尾「查看诊断」跳转请求诊断页并应用 `Failed/Today` 预设。

### Inputs & Switches
- **Input:** 6px 圆角、1px 边框、28px 高；密码默认遮挡，可显示；导出目录可编辑，留空使用默认目录。
- **Switch:** 降低透明与开机自启使用主题开关；开关必须有可访问名称。

### Dialogs & Drawer
- **Dialog:** 主题对话框、标题 + 关闭；端口审计与维护菜单在窄窗内可滚动，不超出窗口。
- **Drawer:** 右侧 430px、最大 92% 宽、`shadow_xl`；请求详情与关联日志在抽屉内滚动。

## Do's and Don'ts

- **Do** 使用主题 token 与语义状态色；不要硬编码颜色。
- **Do** 数字、地址、请求 ID 与日志使用 Consolas；不要给标题或说明用等宽字体。
- **Do** 使用 Lucide `IconName`；不要手绘图标或使用 emoji 当图标。
- **Do** 让状态卡、脉搏与用量图在 150% 缩放与 540×420 下仍可滚动到达；不要横向截断或重叠。
- **Do** 把失败原因、缺失读数与空态如实显示；不要把失败折成 0、未知或成功。
- **Don't** 使用装饰性渐变、玻璃模糊、卡片套卡片或 hero-metric 模板。
- **Don't** 用蓝色描边表示键盘焦点；焦点环使用主题 ring。
- **Don't** 在深色模式使用与浅色不同语义的选中色；选中态统一 `accent-soft`。
