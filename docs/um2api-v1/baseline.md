# 阶段 1 · 工程基线

2026-12-15，在仓库根 `main` 的 `e27e668cd5b1863a44606342c03768f22ca368e8` 采集。此前工作区仅有一份未提交的工具配置，未纳入源码统计或本次提交。本页不代表 Release 验收，也未测量真实上游性能。

## 首次测量

| 分组 | 归类文件数 | 有效行 |
|---|---:|---:|
| Rust 工作区生产路径（含其运行脚本） | 107 | 64,227 |
| GPUI 桌面源码 | 74 | 35,219 |
| Web 界面与公共入口 | 56 | 22,119 |
| 其余运行、构建与运维代码 | 83 | 26,762 |
| **生产与运维合计** | **320** | **148,327** |
| 测试、检查、夹具及预览辅助 | 316 | 109,025 |
| 上述生产文件内的独立 Rust 测试项 | 不重复计文件 | 1,928 |
| **测试与辅助合计** | **316** | **110,953** |

本机 Web 专属源码目录在生产分组有 16 个文件、8,057 行，约占 5.4%。这只是目录规模。共享依赖、功能对等和实际可删范围要由[调查票 #207](investigations.md)核对。既有代码行数不能证明复杂度或性能问题。

### 如何复测

本次使用 Python 3.14.10、Pygments 2.21.0。仅统计脚本需要 Pygments，不加入桌面运行依赖。从仓库根执行：

```powershell
python -X utf8 docs/um2api-v1/measure.py e27e668cd5b1863a44606342c03768f22ca368e8
```

[统计脚本](measure.py)读取指定提交的 Git 归档，不切换分支。逐文件清单写到已忽略的 `tmp/um2api-phase1/loc-<完整提交>.csv`。基线共 636 个文件，CSV 的 SHA256 为 `D2ADD2D596C8CC5CA77ECC4E4156A16C28B4E1595AD27288BBF5CB7222051C8F`。已与工作树同规则清单逐项对照，另用 Rust 内嵌测试、Python 注释、TypeScript 注释样例验证。

- 范围为 rs、py、ts、js、mjs、css、html、ps1、sh、bat、vbs。词法分析后按非空行计，代码后有注释仍算一行。保留预处理指令、解释器声明与字符串。独立的 Rust `#[cfg(test)]` 项移入测试统计。
- 排除隐藏工具目录、文档、历史原型、生成字体样式和生成的云端品牌文件。测试、检查、预览代码按路径单列。锁文件、清单、二进制资源和第三方包不计入。新扩展名、新生成物或混合条件编译需人工复核，口径调整时重测两端。
- 各自执行 `cargo metadata --locked --no-deps --format-version 1 --manifest-path <目录>/Cargo.toml`，按名称去重，含构建和条件依赖，排除 dev 与当前工作区成员。desktop 1 个包、13 个直接依赖名（含两个本地 Rust 包），rust 7 个包、12 个工作区外直接依赖名。两组不能相加当成发行包依赖数。
- `git rev-list --count HEAD` 返回 1,236。对非合并提交按标题或正文行首 fix 粗筛得到 319 条候选，不能用作缺陷数。完整调查还要交叉核对 Issue、PR 和验收记录。

## 构建与测试条件

Windows 11 x64，Git 2.55.0.windows.5，Cargo 与 rustc 1.100.0，Node.js 26.13.1，npm 12.2.2。使用 Git for Windows 的 Bash。初次 PowerShell 默认命中 WSL，因缺少 /bin/bash 没有执行测试，改用 Git Bash 后重跑。仅当前进程设置 `CARGO_INCREMENTAL=0`、`CARGO_BUILD_JOBS=2`、`PYTHONUTF8=1`。使用已有缓存，开发构建与测试有重叠，耗时不能当作冷构建基准。

| 操作 | 实测 |
|---|---|
| `cargo build --locked -j 2 --manifest-path desktop/Cargo.toml --target-dir desktop/target/test --bin um-desktop` | 开发构建通过，119 秒 |
| `cargo build --locked -j 2 --manifest-path rust/Cargo.toml --workspace` | 开发构建通过，20 秒 |
| `npm --prefix web run check:cloud-console` | 74 项通过 |
| Web 隔离构建与直达验证 | 本机、云端候选及本机生产暂存版构建通过，两项直达检查通过 |
| `bash scripts/check.sh --full` | 退出 0，617 秒。前端契约 80、日志 4、本机视图 29 项通过。Python 运行 376 项含 13 项跳过。桌面通过 566、忽略 4，矩阵缺项 0 |
| `bash scripts/check-rust.sh` | 退出 0，678 秒。通过 1,075、忽略 9 |
| `bash scripts/check-rust.sh --edge` | 退出 0，10 秒。隔离 Edge 补跑其中 2 项，均通过 |

常规检查没有失败。Python 输出一条 HTTPError 资源清理警告，桌面测试存在未使用函数和多余 mut，Rust 网关测试存在未使用导入和常量。保留原状。桌面 Full 摘要与测试日志见本地 tmp/desktop-178，其他阶段日志在 tmp/um2api-phase1。需要连接真实上游的 TLS 专项及三项已退役 Python 兼容测试保持忽略。

### 额外专项与未覆盖范围

- 对另三项隔离 Edge 用例执行 `cargo test --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --test visible_verification -- --ignored --test-threads=1`。首次 2 通过、1 失败。用例 `headless_edge_records_why_the_openwebui_control_was_not_unique` 期望 `idle_timeout`，实际为 `manual_takeover_required:unrecognized_page`。同一提交下单独复测通过，原命令整组复测 3 项通过。保留间歇失败记录，根因未定，不据此调整超时或断言。
- 桌面常规忽略的 4 项首次在 7999 独占绑定检查处停止。后续在 `4e3a35a` 加本轮验收脚本改动下，外部连接释放后补跑通过 4 项，失败、忽略、缺项均为 0。退出后 7997、7998、7999 均能独占重绑。下列命令在仓库根执行，使用开发构建与隔离回环夹具。

```powershell
$env:UM_DESKTOP_REAL_GATEWAY = (Resolve-Path rust/target/debug/um-gateway-candidate.exe).Path
python -X utf8 scripts/check_desktop_acceptance.py --mode gateway --target-dir desktop/target/test --evidence-root tmp/um2api-phase1/gateway-rebind
```

Web 使用 `git archive` 导出该提交的 web 到已忽略的独立目录，复用原有依赖。进入副本的 web，使用本仓库 Vite 7.3.6 执行 `vite build --mode candidate-local` 和 `vite build --mode candidate-cloud`。未覆盖生产静态目录。按 CI 设定 `CONSOLE_PRODUCTION_BUILD=1`、`CONSOLE_ROLE=local`、`CONSOLE_LOCAL_SHARE_RETIRED=1`，将原 web 的 node_modules/.bin 加入当前进程 PATH。PowerShell 首次未透传 --mode，改用 `npm.cmd run build '--' '--mode' production-local-stage` 成功。副本无独立依赖目录，指定 `PLAYWRIGHT_MODULE` 为原 web 的 node_modules/playwright/index.mjs 绝对路径后执行 `npm.cmd run check:local-release` 通过。

## 调度结论

在同一主分支起点以独立上下文分批运行只读探测和互不相同的 Git 文件计数。双路、四路、六路全部返回正确分支、提交和计数，已对照实际响应及本地结果。首次扩容时已完成任务占用槽位，该批仅启动三项，均返回；释放已完成槽位后重新验证完整四路。建议首批从四个轻量调查并行起步，再按反馈调整。六路仅证明短任务可同时执行，未验证重型任务或长期并发上限。

本次未建立票枝，不替代实际分票后的首票探测、路径核对和批次预检。原始日志留在本地。下一步见[调查票](investigations.md)。
