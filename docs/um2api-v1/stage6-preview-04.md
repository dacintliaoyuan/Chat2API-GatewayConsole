# 预览 04 的隔离验收

[进度](progress.md) · [总体规划](README.md) · [验收条件](acceptance.md)

## 第一轮试制（2026-12-17）

桌面基于本地集成的 `af2ba44`，叠加当时的外观、账号状态、路径选择、品牌、存储和实例校验等未合并改动。窗口程序 SHA-256 前缀为 `662716345af34108`，网关为 `c435c80e3f296804`。打包脚本为 `317f953` 的内容。以下结果仅适用于这组文件。完整哈希、源码快照清单、命令、输出与截图保存在本机忽略目录 `tmp/um2api-phase3/`，不随产品分发。

### 窗口和输入

在集成树根目录构建 Windows x64 release 临时副本。使用独立数据目录、合成账号和请求记录、动态回环端口。按本轮进程号和窗口句柄投递消息，交互前复核归属。每次完成后对照退出码、独占重绑、计划任务和启动项。

- 在 1120、900、800、1080 四种窗口宽度分别展开、收起和再次展开侧栏。窄窗主题选择、强调色和下方开关保持在同一高度。首次显示账号时核对总览与侧栏的状态，打开账号菜单后点击其他页面入口，第一次点击只关闭菜单。记录在 `build67/stableUi72b` 与 `build67/early73`。
- 在请求诊断导出筛选结果，读取实例目录下的 CSV，核对 534 条记录。拖选导出结果、设置里数据目录和配置路径的子串，收窄窗口后保留选区。记录在 `build67/csv73d` 与 `build67/drag73`。复制指令用框架测试剪贴板验证，未读写用户的系统剪贴板。
- 标准与窄窗口分别查看总览、请求诊断、运行日志、模型目录、设置和帮助。检查窄窗最后一行与横向滚动条的间距，以及应用放大至 150% 的趋势读数。记录在 `build67/six73`、`build67/more73`、`build67/zoom73`。

在临时合成源码根目录 `ui35/joined72c` 执行 `python scripts/check_desktop_ui.py`、`python scripts/check_desktop_clipboard.py` 和 `CARGO_INCREMENTAL=0 cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --test gpui_shell --test settings_page --test account --test models_page --test gateway --test logs_page --no-fail-fast -- --test-threads=1`。通过 258 项，按原规则忽略 4 项。证据为 `resume1214/joint72c.log`。单票旧基线的两处失败分别涉及实时日志时间夹具和设置导入端口。为后者单独在测试副本中把候选首项固定为保留端口，原逻辑复现缺少应用按钮，新选择器跳过保留端口后同一测试通过。证据为 `resume1214/portpair73.log`。首次失败未记录随机端口，无法断定它一定取到了这个端口。

### 安装、便携和退出

- 在打包票工作树用 `packaging/windows/build_release.py` 构建本地预览 4，核对两个产物及 SHA-256 清单。用同源的隔离验证安装器在临时中文目录执行安装、覆盖升级、卸载，三次返回 0，保留无关文件。目标是便携目录、其子目录、孙目录和被占用目录时均拒绝安装，返回 7。未注册真实安装或改变启动项。见 `build67/pack72` 和 `build67/setup72`。
- 分别以带和不带 `portable.flag` 的布局直接启动桌面程序，确认它拉起同目录下的网关子进程。退出后父子进程都返回 0，监听可独占重绑，任务和启动项没有新增。见 `build67/mp72`、`build67/mi72`。这两次检查验证数据布局与进程归属，没有在个人系统执行正式安装向导。
- 原托盘操作脚本有时在菜单出现后无法选中最后一项。保留 `build67/stableUi72.log`、`build67/csv73.log` 及改投 End 键也超时的 `build67/csv73c.log`。在临时脚本中只把方向键发给本轮托盘窗口，继续从当前菜单确认高亮和退出命令，再发回车。五轮页面检查和四轮独立退出均通过，包含两轮已选中其他菜单项的操作。记录在上述页面目录及 `build67/arrows73a`、`arrows73b`、`menu73a`、`menu73b`。

本次未覆盖正式更新签名、线上发布、干净机器安装、个人账号登录和真实模型调用。仍须对最终合并产物复测。

## 首启与账号提示复测（2026-12-17）

- 集成提交 `00cbb058` 和当时的候选改动一起构建了 `join75`。在 `tmp/um2api-phase3/ui35/join75` 执行 `python scripts/check_desktop_ui.py`、`python scripts/check_desktop_clipboard.py` 和 `CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --manifest-path desktop/Cargo.toml --bin um-desktop --offline --locked --release -j 2`。程序哈希前缀为 `6f82d9826c51def6`。启动同目录测试网关 `c435c80e3f296804`，用隔离目录模拟首次使用。跳过登录后，总览已经收到“需要登录”，侧栏仍在“确认中”。模拟损坏的本机登录记录时，原提示在卡片右端被截断。见 `build67/mskip75` 和 `build67/merr75`。
- 仅在首次登录框尚未执行登录时接收当前总览的认证结果。保留登录中、取消、认证失败、凭据不可用和未确认等不同结果。健康请求失败时，即使本地没有保存密码，也不能推断尚未登录。将之前把连接失败与未登录等同的界面断言改为“未知”，补充明确需要登录、明确缺失、无认证字段、陌生状态和有效会话与损坏文件同时出现的断言。
- 在 `s5-accountsync` 工作树，`b47477b` 加入跳过首启窗口的断言后失败，修复为 `feb2a001` 后通过。执行 `cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --test gpui_shell --test overview_page --no-fail-fast -- --test-threads=1` 通过 106 项。在 `s5-authlabel` 工作树，总览与登录弹窗的定向回归先失败，再以 `--test gpui_shell --test overview --test overview_page` 通过 131 项。随后缩短文案并复测，`5ebf35cb` 完整套件通过 807 项、忽略 4 项，单票原有实时日志时间夹具失败 1 项。记录在 `resume1214/skipRed75.log`、`skipGreen75.log`、`skipCases75.log`、`authFull75.log`、`authTextRed75.log` 和 `authAll75.log`。单票旧基线尚未包含日志修复 `1e5eaf3`。
- 集成提交 `2b2d526a` 叠加账号、打包布局等候选改动后，在 `ui35/join76` 重复上述 release 构建命令。程序哈希前缀为 `7c65d93b23907a90`，沿用同一网关。安装布局首启后点击“暂时跳过”，再次进入登录框，不保存密码。第一次检查时侧栏已显示“登录 UM 账号”。便携布局只写入单个无效字符模拟损坏文件，卡片显示“保存的登录信息不可用，请重新登录”，点击账号时输入框显示完整提示。两次均从本轮托盘菜单退出，主程序和子网关退出码均为 0，独占重绑成功，现有任务与启动项无新增。记录在 `build67/mskip76` 和 `build67/merr76`。

## 打包与托盘脚本复测

- 在 `s6-tray` 工作树执行 `pwsh -NoProfile -File tests/desktop-tray-menu.Tests.ps1` 和 `python -B -m unittest tests.test_desktop_native`，脚本返回成功，Python 10 项通过。用 `a59e8e12` 版本脚本核对本轮菜单、托盘、进程号与所有者窗口，保留原菜单高亮、回车前的精确项核对。动态端口、父进程关系和独立配置路径由隔离测试脚本传入。安装与便携布局分别通过，见 `build67/trinst75` 和 `build67/trtest75`。未改变产品托盘的退出行为。
- 在 `build67/srcpack75` 使用 `dc2a80f` 的打包脚本构建未签名预览，复跑临时目录安装、覆盖升级、卸载与拒绝便携目录、子目录、孙目录、占用目录用例，返回码分别为 0、0、0、7、7、7、7，无关文件保留。严格许可核验仍未通过。以上材料不代表最终安装包，也未对外发布。

## 本机体验交付（2026-12-17）

本次交付为 Windows x64 `1.0.0-preview.4`，未签名、未公开。只把下列两个产物与 `SHA256SUMS.txt` 放入本机 `output/UM2API-Windows-preview-04/`。使用前后分别计算 SHA-256，核对解压得到的两个程序与构建产物相同。

| 文件 | SHA-256 |
|---|---|
| `UM2API-Setup-x64.exe` | `534e5b9465dc63d6587118eb6ac02f5280b3b81436952a57bbca1d773c8505e2` |
| `UM2API-Windows-x64.zip` | `03608084513f73f6a3a1ea06dfeb0399fbc54c552c52991942dea897855f38fd` |
| 包内 `UM2API.exe` | `bf214e1866125660fd680b2cf84bbbbb644fef1eeecde9bb295fd58764a327dc` |
| 包内 `um-gateway.exe` | `5fcd45e5000d4afdf6ddde51c915ab5f78645f55be06cf78ee5b0021edc8cf79` |

交付使用单独的试用快照，不能用某一次 Git 提交代替。下文的相对证据路径从本机忽略目录 `tmp/um2api-phase3/` 起算。

### 源码与回归

- 在本地集成树 `2b2d526a` 根目录用 `cargo build --offline --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --release --bin um-gateway-candidate` 构建网关。记录在 `build67/gateway76.log`。
- 桌面从 `3977762b` 加上 11 组候选修改组成 `ui35/join79`，包括登录状态、原地恢复、品牌、路径、Windows 凭据保护、账本快照与本机网关归属。逐文件摘要和冲突处理保存在 `ui35/join79/evidence.json`，该文件的 SHA-256 为 `bfa65ee0de77469f05f9342501c4b78547ccb26b1ca712767e083769b5684adb`。在该目录运行 `python scripts/check_desktop_ui.py`、`python scripts/check_desktop_clipboard.py` 及 `cargo build --manifest-path desktop/Cargo.toml --bin um-desktop --offline --locked --release -j 2`。使用 rustc 1.100.0。构建记录在 `build67/blend79.log`。
- 上一组组合源码 `ui35/join78` 从该目录先运行剪贴板检查，再运行 `cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --tests --no-fail-fast -- --test-threads=1`，44 组共 916 项通过、4 项忽略。早期单票在实时日志夹具和详情退出动画时序上失败，组合中包含 `1e5eaf3` 和 `98e1a1b2`，三个失败用例均通过。见 `resume1214/joint78Full.log`。
- 上一版登录测试发现两处先后顺序错误。网关未确认时主动跳过首屏后账号入口失效，私有认证读取失败后公共健康读数覆盖了未知状态。用 `--test gpui_shell` 先复现，再核对 49 个窗口用例。两处保存时间与一次刷新统一用固定北京时间。见 `resume1214/authRaceRed77.log`、`authRaceGreen77.log`、`authDate78.log`。
- 后续另有两个反例，登录信息损坏但网关报告缺失时仍显示尚未登录，原地恢复登录时旧总览读数没有失效。用 `--test gpui_shell --test overview_page --test overview` 先复现，修正后 131 个用例通过。见 `resume1214/labelRed78.log` 与 `labelMain78.log`。最终快照中的五个 Rust 源码及测试文件与上一组不同。在 `ui35/join79` 运行剪贴板检查与 `cargo test --locked --offline -j 2 --manifest-path desktop/Cargo.toml --lib --test gpui_shell --test overview_page --test overview --test settings_page --no-fail-fast -- --test-threads=1`，330 项通过。见 `resume1214/joint79Login.log`。两组结果分别记录，不合并计数。

### 安装与实机

- 在 `build67/srcpack79` 使用 `dc2a80f7` 的 `packaging/windows/build_release.py` 与同目录 `verify_release.py`，构建号 4。安装脚本以相同载荷另编隔离验证版，跳过真实系统注册。临时目录安装、覆盖和卸载均返回 0。便携根目录、子目录、孙目录和冲突目录均返回 7，无关文件保留。见 `build67/pack79.log` 和 `build67/pack79setup/result.json`。验证版与正式注册安装有差异。
- 从两种布局启动同一份程序，便携布局保留标记，安装布局使用隔离的本机数据目录。前两轮由桌面直接管理同目录的真实网关子进程，验证首屏跳过、重新打开登录和本地文件损坏提示。另三轮使用合成数据和隔离网关，检查六页、常规和窄窗、帮助、设置、图表和路径拖选。五次均从托盘退出，程序和网关退出码均为 0，动态端口可独占重绑。核对到的 1 项既有计划任务和 0 个相关启动项未增加。共 45 张截图，证据见 `build67/` 下的 `skipPack79`、`errorPack79`、`tourPack79`、`pagesPack79` 和 `selectionPack79`。其中系统剪贴板未读写。
- 用 `a3236a5d` 的依赖材料和收集器对最终快照运行 `python -B tools/collect_rust_notices.py --inventory --output tmp/notices79` 对应的离线盘点，405 个第三方包中 403 个有原文，随包收集 747 份文件。仍缺 `mac 0.1.1` 与 `seahash 4.1.0` 的独立许可原文，严格核验未通过。见 `build67/notices79.log`。

本次没有使用个人凭据、测试付费调用、向系统注册安装、验证干净机器、签名或发布。应用内更新尚未连通。体验包保持不变，主线继续核对端口与通知回调、错误信息和后台更新流程。正式验收须从最终集成提交重建并重新验证。
