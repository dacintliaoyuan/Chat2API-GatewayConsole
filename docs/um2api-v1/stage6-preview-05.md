# Windows 本地预览 05

2026-12-17，版本 1.0.0-preview.5。基于[预览 04](stage6-preview-04.md) 的 join79 快照组合 e0cf4fa8、87b99897、3c886300、3056d130，打包工具为 123ce513。本地集成至 1e806e65。组合包保留 04 的实例保护和组合适配，不能当成集成分支直接构建的正式版。

总览先显示用量分析。外观移除背景图片与单独色调，背景随强调色。浏览器登录由用户在 Edge 中填写。登录弹窗区分输入、多因素验证和 Duo 等待，两个入口共用尝试上限与重试时间。提交后只观察迟到的提示，不重复提交。

## 本地验证

证据根目录为主树 tmp/um2api-phase3。组合目录 ui35/mix05g83 的 evidence.json 覆盖 581 项，SHA256 为 0472b4f461d71a0c8e068a7841ebae6f1602083e0e97ed436ecbb568c6e0b5f8。命令与输出见 resume1214 下对应日志。

- 组合目录运行桌面剪贴板检查及 cargo test --manifest-path desktop/Cargo.toml --lib --tests，串行通过 904 项，忽略 4 项（deskg83）。
- 同目录运行 um-gateway 的库与八组登录、认证及桌面实例相关测试。gwg83 首次在 auth_watch 的 a_network_error_then_a_rejected_probe_starts_login 读到后台登录次数为零。原样复跑 gwg83b 通过 270 项，忽略 3 项。尚未排除异步计数时序问题。单跑 browser_persistence 的两个忽略项，真实 Edge 加本地夹具通过（edgeg83）。
- 票枝 lateRed84 复现提示迟到后超时，lateGreen84 两项通过。修复前一版组合的弹窗联测 probeGreen83 通过 16 项，均使用模拟认证。
- 组合目录 cargo build --release 分别构建桌面和网关（appg83、gateg83）。打包票树运行 packaging/windows/build_release.py 与 verify_release.py，主树 output/UM2API-Windows-preview-05 中的安装器、便携包与校验清单匹配。setupProbe82.py 隔离安装、升级、卸载均返回 0，额外文件保留。
- 集成树运行 quiet82.py，安装版和便携版隐藏窗口分别读回亚克力 3 与 Mica Alt 4。两次托盘退出后桌面和网关均返回 0，测试端口可独占重绑，计划任务和启动项快照未变。

下一步由用户试用真实 UM 登录与 Duo。未替换原安装，未签名或发布。应用内更新未完成。mac 0.1.1 和 seahash 4.1.0 仍缺独立许可文件。
