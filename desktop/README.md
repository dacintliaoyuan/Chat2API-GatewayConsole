# um-desktop

本机控制台的独立 GPUI Kit crate（二进制 `um-desktop`），不在 `rust/` workspace 内，也不由 8000/8001 启动器拉起。

## 构建与测试

```bash
cd desktop
CARGO_INCREMENTAL=0 cargo build --manifest-path Cargo.toml
CARGO_INCREMENTAL=0 cargo test -j 2 --manifest-path Cargo.toml --lib --tests
```

窗口级测试在 `desktop/tests/gpui_shell.rs`，用 `#[gpui_kit::test]` 的 headless 窗口检查六页导航、侧栏收起、540×420 + 150% 缩放、主题切换、关闭收起托盘与首启「尚未登录」。

## 外观

- 自定义标题栏由 `gpui_component::TitleBar` 提供，拖动、最小化、最大化、关闭走 Windows 原生窗口控制。
- 启动时请求 Mica（`WindowBackgroundAppearance::MicaBackdrop`）；Windows 11 旧版本或失败时由 GPUI 自动保持纯色。设置「降低透明」后切到 `Opaque`。
- 主题默认跟随系统浅/深色；`app/theme.rs` 的 `window_background(reduced)` 是纯函数，测试直接断言 Mica/Opaque。
- 侧栏展开 196px、仅图标 84px；窗口窄于 800px（含 540×420）自动收起，但用户偏好仍保留。
- 关闭主窗用 `cx.hide()` 收起到托盘；托盘「显示主窗口」恢复，托盘「退出并停止网关」先停本实例网关再 `cx.quit()`。

## 已知真机验证项

- 真实 Mica 视觉、Windows 150% DPI 下的文字与滚动、中文 IME 候选框位置需要在真实 Windows 桌面复核（#176）。
- 托盘图标外观、系统通知外观和冷启动/驻留内存基线同样需要真机记录。

## 图标

图标来自 GPUI Kit 内置的 Lucide 资产（ISC），许可证随 `gpui-kit-assets` crate 提供；本地不再保存 SVG 副本。
