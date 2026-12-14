---
name: AI 网关控制台
description: 本机 UM 网关的 Argus 风格 Windows 11 原生监控台
colors:
  background: "#f3f5f8"
  background-dark: "#1c1d20"
  surface: "#fcfdfe"
  surface-dark: "#25262b"
  border: "rgba(15, 23, 42, 0.08)"
  border-dark: "rgba(255, 255, 255, 0.085)"
  foreground: "#181a1f"
  foreground-dark: "#f1f3f6"
  muted-foreground: "#5f6672"
  muted-foreground-dark: "#9aa1ad"
  primary: "#005fb8"
  primary-dark: "#2b84ea"
  primary-foreground: "#ffffff"
  primary-foreground-dark: "#ffffff"
  success: "#15803d"
  success-dark: "#34d399"
  warning: "#b45309"
  warning-dark: "#fbbf24"
  danger: "#c62828"
  danger-dark: "#f87171"
  accent-soft: "rgba(0, 95, 184, 0.09)"
  accent-soft-dark: "rgba(77, 163, 255, 0.14)"
  chart-1: "#0070d1"
  chart-1-dark: "#4da3ff"
  chart-2: "#7c5cff"
  chart-2-dark: "#9c7cff"
  chart-3: "#16a34a"
  chart-3-dark: "#34d399"
  chart-4: "#d97706"
  chart-4-dark: "#f59e0b"
  chart-5: "#dc2626"
  chart-5-dark: "#f87171"
  sidebar: "#f3f5f8"
  sidebar-dark: "#1c1d20"
  title-bar: "#f3f5f8"
  title-bar-dark: "#1c1d20"
  status-bar: "#edf0f5"
  status-bar-dark: "#18191c"
typography:
  display:
    fontFamily: ".SystemUIFont"
    fontSize: "1.25rem"
    fontWeight: 600
    lineHeight: "1.75rem"
  title:
    fontFamily: ".SystemUIFont"
    fontSize: "0.875rem"
    fontWeight: 600
    lineHeight: "1.25rem"
  body:
    fontFamily: ".SystemUIFont"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: "1.25rem"
  label:
    fontFamily: ".SystemUIFont"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: "1rem"
  mono:
    fontFamily: "Consolas"
    fontSize: "0.75rem"
    fontWeight: 400
    lineHeight: "1.125rem"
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
  xl: "20px"
components:
  card:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.lg}"
    padding: "16px"
  setting-row:
    backgroundColor: "{colors.surface}"
    rounded: "{rounded.lg}"
    padding: "12px 16px"
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.primary-foreground}"
    rounded: "{rounded.md}"
    padding: "4px 10px"
  button-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.foreground}"
    rounded: "{rounded.md}"
    padding: "4px 10px"
  address-chip:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.foreground}"
    rounded: "{rounded.md}"
    padding: "0px 3px 0px 10px"
  input:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.foreground}"
    rounded: "{rounded.md}"
    height: "28px"
---

# Design System: AI 网关控制台

## Overview

**Creative North Star: “Argus 式 Windows 11 原生监控台”**

界面沿用 Windows 11 Fluent 与 Argus 的浅深色风格。窗口画布、自定义标题栏与侧栏共用柔和的云母背景，内容卡片与设置行卡更亮一层。底部常驻 28px 状态栏，显示网关状态、端口、最近刷新时间与刷新间隔。

浅色模式用冷浅灰云母底（`#f3f5f8`）托起纯白轻盈卡片（`#fcfdfe`），深色模式用柔和深炭灰底（`#1c1d20`）托起微亮板岩灰卡片（`#25262b`），彻底告别浅色灰砖压白纸和深色刺眼纯黑/纯白块。

## Colors

### Surface Hierarchy
- **浅色层级**：画布/侧栏/顶栏 `#f3f5f8`（Mica 下 62% 透明） → 卡片与行卡 `#fcfdfe` → 1px 淡描边 `rgba(15, 23, 42, 0.08)` → 底栏 `#edf0f5`。
- **深色层级**：画布/侧栏/顶栏 `#1c1d20`（Mica 下 68% 透明） → 卡片与行卡 `#25262b` → 1px 淡亮描边 `rgba(255, 255, 255, 0.085)` → 底栏 `#18191c`。

### Primary Accent & Status Semantics
- **统一钴蓝强调色**（浅色 `#005fb8`，深色 `#2b84ea`，白字）：主按钮、侧栏选中态左侧 3px 竖条、Toggle 开关开启态与选中态高亮；设置支持切换为「跟随 Windows」系统强调色。
- **固定状态语义色**：健康翡翠绿（`#15803d` / `#34d399`）、警告琥珀（`#b45309` / `#fbbf24`）、故障绯红（`#c62828` / `#f87171`），永不随系统强调色偏移。
- **柔和热力底色**：表格结果徽章与慢耗时单元格采用 11%（浅色）/ 18%（深色）同色系半透明柔底，清晰区分状态而不刺眼。
- **多指标图表五色**：Token 钴蓝（`chart-1`）、请求紫罗兰（`chart-2`）、输出速率翡翠绿（`chart-3`）、首字耗时琥珀（`chart-4`）、失败绯红（`chart-5`）。

## Typography

- 正文与标题统一使用系统 UI 字体（`.SystemUIFont`）；数字、端口、地址、请求 ID 与日志统一使用等宽字体（`Consolas`）。
- 表格与速度表中的数值均右对齐；长请求 ID 自动省略号截断。

## 信息密度与缩放（2026-12-12 设计目标）

| 设置 | 卡片内边距 | 区块间距 | 核心数字字号 |
|---|---|---|---|
| 标准（默认） | 14–16px | 12–16px | 24px |
| 紧凑 | 10px | 8–10px | 21px |

上述尺寸为应用缩放 100% 时的逻辑尺寸。设置中的信息密度和界面缩放分别控制布局疏密与整体大小。以 Windows 系统 DPI 为基础，应用缩放提供 90%、100%（默认）、110%、125%、150%。支持 `Ctrl +` 放大、`Ctrl -` 缩小、`Ctrl 0` 恢复 100%，调整后自动保存。

## 桌面操作与说明文字（2026-12-15 设计目标）

- 各页现有的手动刷新按钮统一使用旋转箭头。悬停说明刷新对象，手动刷新期间箭头旋转，成功或失败后停止。开启「减少动画」时用静态状态提示进度。手动刷新沿用当前筛选和自动刷新间隔。
- 密码框右端内嵌眼睛按钮。默认遮住密码，点击显示，再点隐藏。提示和可访问名称随操作切换为「显示密码」或「隐藏密码」。保留「记住账号和密码」旁的本机明文保存提示。
- 复制、复制诊断、搜索、清空搜索、展开、收起、导出与筛选使用图标按钮。鼠标悬停或键盘聚焦时显示操作名称，每个图标按钮都有可访问名称。总览的两个地址入口仍展示可复制的地址和 `/v1`。
- 登录、测速、上下文探测、重启、停止和退出保留文字。正常状态只显示关键读数和状态。省去与标题重复的说明，较长的解释通过信息图标按需查看。异常原因、需要本人处理的操作及风险提示直接显示。

## Layout

- **壳层（设计目标）**：顶部一体化自定义标题栏，左侧双分组导航，内容区独立滚动。侧栏展开约 180px，收起约 56px，收起时保留图标与悬停提示。记住手动选择，窄窗自动收起不覆盖偏好。设置、帮助、账号依次固定在底部，已登录时展开态显示头像、账号名称和登录状态。
- **状态卡（设计目标）**：服务、UM 登录与上游状态各自独立。正常时单行显示标题、状态点和一份状态文字。异常或需要本人操作时仅对应卡片展开，显示原因及适用的操作，恢复后收回。Duo 等待期间提示在手机确认，不重复发起登录。
- **账号入口与登录弹窗（设计目标）**：账号入口位于侧栏底部。已登录时向上展开账号菜单。登录弹窗居中，背景略微变暗，右上角提供关闭按钮。依次排列 UM 账号、带眼睛按钮的密码框、默认勾选的「记住账号和密码」与本机明文存储说明、主按钮「登录」、分隔线和「使用浏览器登录」。首次登录另提供「暂时跳过」。Tab 切换输入框，Enter 提交，字段错误紧贴输入框下方。提交后在原位置展示进度和取消按钮。
- **全局异常提示条（设计目标）**：仅在需要展示异常或恢复进度时出现在当前页内容顶部，操作入口与提示同行。恢复时自动收起，不强制跳页。
- **总览（设计目标）**：紧凑顶栏保留两个地址复制入口与接入配置。下方依次为服务、UM 登录与上游三张状态卡，四项实时状态，四项用量概览，用量趋势与模型使用占比，近期问题及「查看全部」。趋势保留指标切换和柱状图、折线图切换。自动重登和上游故障详情按状态展开。统计范围与指标见 [产品约定](PRODUCT.md)。
- **用量分析（设计目标）**：宽窗左侧约 70% 为趋势图，默认平滑折线面积图，右侧约 30% 为模型使用占比环形图。窄窗上下排列，趋势在前。趋势图悬停显示精确值，点击固定数据点，点击图例显隐对应序列。两图共用用量区域的时间和来源筛选。
- **模型目录（设计目标）**：紧凑表格支持按列标题排序。每行展示复选框、模型名称与 ID 复制入口、上下文、首字耗时和输出速度。实测上下文用「≥ N Token」标示下界。表格上方显示已选数、测速模式、「测速」「上下文探测」与「历史」，刷新目录单独放在标题行。
- **请求诊断（设计目标）**：筛选和搜索下方展示请求总数、失败请求、平均耗时、首字耗时、输出速度。失败数大于零时高亮指标卡。分析区并排显示请求趋势与各模型性能对比，首次默认展开，记住折叠选择。请求表固定表头，可按列排序，优先保证列表可读。保留结果徽章、慢耗时高亮和「本页 N 条」。
- **请求详情（设计目标）**：右侧抽屉顶部显示结果与「复制诊断信息」，下方依次为请求信息、请求时间线、性能和 Token 用量。提供「查看关联日志」和「复制请求 ID」。
- **运行日志（设计目标）**：保留「实时日志」「历史检索」「UM 登录记录」三个标签。筛选和搜索位于列表上方，实时日志显示跟随状态并提供暂停或恢复跟随、清空显示与导出。上翻时暂停跟随，保留新日志提示。
- **设置（设计目标）**：宽窗左侧显示分类，右侧显示当前分类的设置项。窄窗先展示分类列表，点击后进入对应设置。沿用 Argus 风格独立行卡，左侧图标和标题，右侧控件，项间 6px。标题足以说明用途时省去副标题。
- **网关维护（设计目标）**：有在途请求时显示请求数和中断影响，默认选中「等待请求完成」，另提供「立即中断」。弹窗底部保留「取消」和本次动作的明确名称。

## Elevation & Depth

- 静止卡片与行卡依靠清晰表面反差与 1px 细腻描边建立层次，不堆砌装饰阴影；仅右侧请求详情抽屉使用柔和投影浮于内容之上。
- 「降低透明」关闭 Mica 并切为完全不透明纯色画布，不支持 Mica 的环境自动降级为纯色。

## Shapes

- 卡片与设置行卡 8px 圆角；按钮、地址微框、输入框、结果徽章与指标胶囊 6px 圆角；状态点、选中指示条与开关为全圆角。

## Components

- **Sidebar**：左对齐图标 + 文字；选中态为纯白（浅色）或微亮板岩（深色）浮卡配左侧 3px 强调竖条。
- **Status Bar**：28px 全局底栏，左侧显示网关状态与端口，点击状态查看详情。右侧显示最近刷新时间及可修改的刷新间隔。版本号移至「关于」，当前页由侧栏选中态标识，完整地址见总览。
- **Area / Bar Charts**：均带极淡水平参考网格与纵轴刻度；折线模式采用 `AreaChart` 平滑自然曲线配半透明同色面积渐变。
- **Setting Row Cards**：左侧用 18px Lucide 图标及中粗标题，右侧控件对齐。仅在有额外信息时显示次要说明。

## 动效（设计目标）

页面切换淡入 150ms，侧栏收展 180ms，详情抽屉滑入滑出 200ms，登录弹窗淡入并轻微缩放 160ms。按钮区分悬停、按下和加载状态。数值变化时短暂高亮，图表平滑更新，刷新时不重播整图动画。跟随 Windows 减少动画设置，关闭动效时保留文字与状态反馈。

## Do's and Don'ts

- **Do** 保持浅色「淡灰画布 + 亮白卡片」与深色「炭灰画布 + 微亮卡片」的表面层级，绝不让卡片比浅色背景更灰暗。
- **Do** 去掉区块内啰嗦的解释性副标题，用清晰标签、微状态点和工具提示承载信息。
- **Do** 保持全部数字、地址与请求 ID 使用等宽字体且长 ID 自动截断。
- **Don't** 使用纯黑/纯白高反差主按钮、居中对齐的侧栏导航、或无边界的大灰块。
