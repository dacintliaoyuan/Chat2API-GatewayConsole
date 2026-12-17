# 私有 `mac` 宏兼容包

本目录是 UM2API 桌面端私有的极小宏兼容包，仅用于替代 registry 的 `mac 0.1.1`，解决其缺少独立许可证原文导致严格许可校验无法通过的问题。

## 来源与边界

- 本包代码依据当前依赖闭包中直接调用方的实际用法独立编写，未读取、修改或复制上游 `mac` 源文件或其他开源实现。
- 调用方包括 `html5ever 0.27.0`、`xml5ever 0.18.1`、`tendril 0.4.3` 与 `futf 0.1.5`。
- 当前仅提供调用方实际需要的 `format_if!`、`unwrap_or_return!`、`_tt_as_expr_hack!` 与 `test_eq!`。
- `license = "MIT"` 与同目录 `LICENSE` 仅适用于本目录独立编写的兼容包，不是上游 `mac 0.1.1` 的许可证原文，也不代表对上游许可缺口的豁免。
- `publish = false`，且仅通过 `desktop/Cargo.toml` 的 `[patch.crates-io]` 在桌面端替换 `mac`。

## 行为约定

- `format_if!(cond, short, fmt, args...)`：返回 `Cow<'static, str>`；条件只求值一次，条件为真时返回 `Cow::Owned(format!(fmt, args...))` 且不求值 `short`，条件为假时返回 `Cow::Borrowed(short)` 且不求值格式化参数。
- `unwrap_or_return!(option, fallback)`：对 `Option` 只求值一次；`Some(value)` 返回内部值，`None` 时对 `fallback` 求值一次并提前返回。
- `_tt_as_expr_hack!(tokens...)`：原样展开 token 序列，满足 `use mac::_tt_as_expr_hack;` 的导入兼容。
- `test_eq!(name, left, right)`：生成一个调用 `assert_eq!` 的 `#[test]` 函数。
- 所有宏使用绝对路径，避免依赖调用方的 `Some`、`None`、`Cow`、`format` 等名称，避免宏卫生问题。

## 验证

- 本包单元测试：`cargo test --locked --offline -j 2 --manifest-path desktop/compat/mac/Cargo.toml`
- 桌面集成回归：`desktop/tests/macro_compat.rs`
- 依赖替换核对：`cargo tree -i mac --locked --offline --manifest-path desktop/Cargo.toml`

仓库通知文档（`THIRD_PARTY_NOTICES.md` 与 `docs/um2api-v1/rust-notices.md`）仍保留对 registry `mac 0.1.1` 缺口的历史记录，不在本票范围内修改。
