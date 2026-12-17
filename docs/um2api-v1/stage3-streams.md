# 静默上游、响应结束与资源回收

2026-12-16 · [上一批取消与计量](stage3.md) · [规则和假设](../invariants/stream-cancellation.md)

用户取消请求后，账本已经显示结束，后台仍可能有一个线程守着上游连接。另一类问题出现在正常短回答，客户端看到了 `[DONE]`，仍在等正文结束。这两类等待要分别测量。

## 取消时释放了什么

在 Windows 本机隔离实例中，模拟上游接到一个请求后暂停发送。分别在首段之前和之后断开客户端。另一路保持连接，等待 1,550 ms 后恢复发送。全部使用合成数据和回环连接。

| 网关版本与场景 | 取消到账本记录 | 取消到上游观察到关闭 | 还有多少请求停在模拟上游 |
|---|---:|---:|---:|
| `285dc3a` 对应网关，首段前 | 11.7 ms | 观察期内未关闭 | 1 |
| 同版，首段后 | 74.7 ms | 观察期内未关闭 | 1 |
| `130580e`，首段前 | 11.3 ms | 112.1 ms | 0 |
| 同版，首段后 | 64.1 ms | 101.4 ms | 0 |

表中是逐次观察，不能用来承诺固定时限。四次都只发出一个 POST，下一请求都成功。即使下个请求成功，旧连接仍可能没有回收。基线程序的 SHA256 前缀为 `3605de808b3e`，修复程序为 `19c74e1a1f4e`。

进一步把并发容量限制为 1。保持连接时第二个请求收到 503，取消后再发成功。首段前后分别在 102.2 和 112.4 ms 观察到上游关闭。保持连接的对照能继续收到完整正文和结束标记。另做 3 轮，每轮并发取消 12 条请求，36 个不同 ID 各有一次 POST 和一条断开记录，端口可重新绑定。

隔离源码副本还观察了实际读线程、正文释放和 TCP 对端。修复前 TCP、TLS 两组分别等到 504、501 ms，三者仍未完成。只尝试唤醒对端的实验能让对端看到关闭，但本地线程和正文仍未释放。改用有界等待读取和主动取消后，两组分别在 52、62 ms 内完成三个观察。保留连接、满队列取消对照也通过。该改动由 `46557b8` 合入。

## 结束状态不能抢在最后一条内容之前

在 `130580e` 的测试副本中，让上游恰好在接收者超时和检查状态之间送出最后一条内容并结束。旧行为丢掉了尾部内容。改用通道自身的接收结果后，正常结束和读取失败两种对照都先交付排队内容，再返回对应终态。`0bfc4cc` 验证通过，由 `65c39e1` 合入。

`queue_model.py` 对两种规则各检查 72 组参数、3,324 个可达状态。旧规则有 64 组出现反例，共 408 个出错状态。新规则在同一边界内没有反例。每组只包含一个发送者和一个接收者，条数 0–8，容量 1–8。

## 正常短流与错误帧

在每个版本用相同的回环模拟请求各采集 100 个网关样本，直接连接模拟上游另有 100 个对照样本。下表单位为毫秒，各列按 P50、P95、P99 顺序列出。`tail_ms` 从客户端读到结束标志计到正文结束。

| 测量对象 | 首段到达 | 正文尾部等待 |
|---|---|---|
| `285dc3a` 对应网关 | 18.968 / 29.729 / 31.062 | 87.037 / 93.989 / 97.267 |
| `130580e`，仅修复静默读取 | 20.924 / 30.455 / 32.086 | 89.674 / 96.805 / 99.484 |
| `6c4bf66`，Chat 结束候选 | 18.721 / 31.824 / 32.909 | 1.262 / 2.270 / 2.801 |
| `f519ee4`，收紧错误帧与服务器结算测试后 | 11.108 / 31.601 / 32.832 | 1.742 / 2.762 / 10.933 |
| `c6eb108`，补足结束前的断开检查 | 19.287 / 26.678 / 30.888 | 1.067 / 1.475 / 1.599 |

该候选在 Chat 已决定关闭的响应上，先完成抓取、容量与恢复许可结算，再结束写方向。首段到达时间没有一致的改善。这些局部数字不能代表真实 UM 推理速度。对比不同源码副本时需要独立构建目录或刷新副本源码时间戳，避免 Cargo 复用另一个版本的本地库。

在临时源码副本中，待上游错误已确定后，分别让客户端重置连接、注入写超时、保持正常接收。另有普通取消和恢复试用。旧版 `328f9e3` 的两个错误帧投递失败用例丢失原业务失败摘要。`6c4bf66` 的 Windows、Linux 各 7 项通过。投递失败保留原始用量 11 / 7 和一次业务失败，抓取为中断，失败的投递没有让恢复试用成功。

### 交付提交的独立复测

`f519ee4` 的原版 Windows 发行构建 SHA256 前缀为 `d75ae8293cd4`。下表将原版、插入同步观察点的源码副本和隔离证书副本分开记录。

| 观察方式 | 结果 |
|---|---|
| Windows 原版，`fin_matrix.py` 只选 Chat | 11 项全部通过。首段前后均有 FIN、重置和额外字节对照。客户端只多发字节并保持写方向时收到了完整结束标志 |
| Windows 原版，`stubborn.py`、`stubborn2.py`、`segmented.py`、`eof_long.py` | 两组各 36 次并发取消，账本和 POST 次数逐个核对通过。12 条分段静默后恢复正常。两轮长流共 24 条，正常快读、慢读和主动断开各 8 条 |
| Windows 隔离证书副本，`tls_cross.py`、`parallel_stubborn.py`、`segmented.py` | 三协议各覆盖两种断开时刻和保持连接。另有 24 次并发取消和 12 次静默恢复，全部通过 |
| Windows 与 Linux，错误帧写入前同步 | 各 7 项通过。重置和写超时各有一次失败摘要、一次结算、一次失败投递，试用成功数为 0。正常送达错误帧保留业务失败 |
| Linux 原版定向测试与单独的半关闭副本 | 原版 14 组共 78 项通过，1 项忽略。副本验证等待中的 12 组和最后一次检查后的 34 组，其中 8 组延迟发包，全部通过 |

复核日志在同一目录的 `f519smoke-*`、`tlsf519check-*`、`writetestf519`、`strictcheckf519` 与 `linux/linf519-run`、`linux/linlatef519-run`、`linux/linwritef519-run`。构建对应的票枝工作树为 `codex/um2api-s3-fin`。Linux 原版编译记录的首行版本字段未正确展开，已用编译前的同树构建版本、Git 引用变更时间和编译后干净工作树复核。

### 结束标志还差最后一个空行

让模拟上游依次送出正文、完成原因、用量以及只有一个换行的 `data: [DONE]`。客户端读到用量后决定是否关闭写方向，随后上游才补空行或结束 HTTP 正文。在同一套 Windows 回环夹具中，`f519ee4` 的 10 次半关闭都收到了结束标志，被误记为成功。保持连接的 10 次正确。

`c6eb108` 在正常终止前再次确认断开，Windows 发行构建 SHA256 前缀为 `beb0554bdb51`。20 次半关闭都没有发送结束标志，账本为 `client_disconnected`，抓取为 `interrupted`。保持连接的 20 次均正常完成。每次只发出一个 POST、结算一次，退出后端口可重绑。该版再次通过 11 项 Chat 对照、容量 1、三协议常规收发、36 次并发取消、12 条分段恢复和 2 轮长流。隔离 TLS 副本的三协议 9 项、24 次并发取消和 12 条分段恢复均通过。

Linux 原版定向测试 15 组共 93 项通过，1 项忽略。最初沿用旧的同步位置，17 组半关闭没收到预期的结束标志。复查发现原探针停在设置 `done_seen` 后，新版在该位置之后还会核对一次连接。于是保留原交付断言并把同步点移到最后检查之后，再单独测检查之前。

| Linux 隔离副本的同步点 | 验证内容 | 通过 |
|---|---|---:|
| 等待读取 | 分开判断额外字节、断开和重置 | 12 / 12 |
| 最后一次检查前 | 仅有额外字节时正常结束，另有半关闭时取消 | 34 / 34 |
| 最后一次检查后 | 已决定交付的结束标志恰好发出一次 | 34 / 34 |

前后两组各含 8 次延迟发包。另在 Windows 和 Linux 隔离副本各复跑 7 项错误帧、写超时、恢复试用和取消测试，Windows 额外 5 项资源回收检查通过。该证据限定在实际观察的检查点，不能保证判断两个主机上任意时刻的先后顺序。

对应日志为 `redDone43-done43`、`finprobe43-*`、`tlsc643check-*`、`winstrictc643`、`winwritec643` 和 `linux/` 下的 `linwritec643-run`、`linfin43-run`、`linlatec643-run`、`edgeprec643-run`、`edgeatc643-run`。隔离副本由 `edge43.py` 从指定提交生成，旧探针失败记录保留。

## 确认断开的边界

`6c4bf66` 下每种协议 11 项，共 33 项。Chat 全部通过。Messages 与 Responses 各有 4 项失败，均是客户端还有多余字节并关闭写方向。首段前有再次发送，首段后会把取消记成上游意外结束。仅多发字节却保持连接的对照仍可继续接收。

使用临时副本，让三个协议和聚合读循环直接检查连接的同一种就绪信号，同时覆盖恢复等待、退避和入口转发。33 项全部通过。另在转发、静默读取及重试矩阵中将普通断开换成发送额外字节后半关闭，原断言不变，Windows、Linux 各 15 项通过。该副本仅用于选择方案，正式提交另验。

## 如何复核

在对应 Windows 工作树根编译和复测。常规回归和外部观察分开执行。独立网关占用测试端口的项目串行运行，不重启日常服务。

```powershell
cargo build --offline --locked --release -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate
cargo test --offline --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --lib upstream::tests:: -- --test-threads=1
cargo test --offline --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --test stream_silent_disconnect --test chat_disconnect --test retry_cancel_matrix -- --test-threads=1
python -X utf8 scripts/measure_chat_stream.py --gateway rust/target/release/um-gateway-candidate.exe --rounds 50
```

外部观察在集成工作树根运行，`$s` 指主工作树 `tmp/um2api-phase3/silent3`。`$gateway` 指对应版本复制出的二进制。TLS 观察只在独立副本加入测试根，不修改系统证书。Linux 测试在 Windows 交叉编译 `x86_64-unknown-linux-musl` 后，在 WSL 临时目录用空白环境串行执行。

```powershell
python -B -X utf8 "$s/capacity.py" $gateway limited plain
python -B -X utf8 "$s/stubborn.py" $gateway 3
python -B -X utf8 "$s/stubborn2.py" $gateway 3 split cpu
python -B -X utf8 "$s/segmented.py" $gateway split
python -B -X utf8 "$s/eof_long.py" $gateway 2
python -B -X utf8 "$s/tls_cross.py" $tlsFixture limited
python -B -X utf8 "$s/parallel_stubborn.py" $tlsFixture 2 split tls cpu
python -B -X utf8 "$s/segmented.py" $tlsFixture split tls
python -B -X utf8 "$s/queue_model.py"
python -B -X utf8 "$s/fin_matrix.py" $gateway
python -B -X utf8 "$s/fin_matrix.py" $gateway all
python -B -X utf8 "$s/done43.py" $gateway 10
```

证据按本机文件前缀检索。容量和读取观察见 `capacity-base`、`sil1305-*`、`strict-baseline`、`strict1305`。队列见 `queuered1305`、`queue0bfc` 和 `queue_model`。短流见 `base285-1`、`measure1305`、`measuref6c4`。错误帧见 `writemore328`、`writemore6c4`、`linux/linwritemore6c4-run`。三协议对照见 `redfin42-fin_matrix`、`greenproto42-fin_matrix`、`winproto42` 和 `linux/linuxproto42-run`。未使用真实账号，也未验证外部服务的计费或终止推理行为。

## 三协议断连与缓存计量复核

2026-12-17，票枝 `s3-peer` 交付 `4473f99`，合入本地集成枝 `fd25f6f`。客户端还有未读字节时也检查半关闭。Messages 在取消、上游失败或失败帧未能交付时保留上游已经给出的缓存计量。测试样本为普通输入 7、缓存读取 1,000 和写入 20，合计 1,027。区分明确的零、部分字段和未报告。这里没有对真实上游发请求。

- Windows 在票枝根目录执行 `cargo test --locked --offline -j 2 --manifest-path rust/Cargo.toml -p um-gateway --lib --test chat_aliases --test chat_budgets --test chat_commit_gate --test chat_completion --test chat_disconnect --test chat_forwarding --test chat_ledger --test chat_reasoning_commit --test chat_retry --test chat_stream_errors --test client_errors --test retry_cancel_matrix --test stream_silent_disconnect --test upstream_recovery_wait --test messages_stream --test responses_stream --test ingress -- --test-threads=1`，18 组通过 290 项、忽略 1 项。运行时处于 `c7b29e9` 加两份待提交文件，逐份 SHA-256 与交付相同。记录在主工作树 `tmp/um2api-phase3/resume1214/peerWin63.log`。
- 在同目录用 `cargo test --locked --offline -j 2 --manifest-path rust/Cargo.toml --target x86_64-unknown-linux-musl -p um-gateway --no-run --lib` 另加下列六个 `--test` 目标交叉编译交付版，再用 `python -B -X utf8 "$logs/resume1214/linux42.py" peerlinux63 um_gateway chat_disconnect stream_silent_disconnect messages_stream responses_stream retry_cancel_matrix ingress` 在 WSL 串行执行。7 组通过 225 项、忽略 1 项。下文 `$logs` 表示主工作树 `tmp/um2api-phase3`，记录在 `silent3/linux/peerlinux63-run.log`。
- 在集成树根目录运行 `python -B -X utf8 "$logs/silent3/dynamic_peer57c.py" delivered57 postPeer63 5`，另两次参数为 `held57 postPeer63 5` 和 `fin_matrix postPeer63 all`。交付版候选程序 SHA-256 为 `864d9cc38cd6b8670d039bc27e990f68c3760ade3ca2b4130a4ce1edfd98dab8`。模拟上游与动态回环端口下，已交付、暂停发送和断连组合分别通过 20、60、33 个场景。退出后端口可独占重绑。记录在 `silent3/post63*.log`。

## 入口与工作进程之间的最后一次读取

2026-12-17，在本机测试中，工作进程读到数据和入口进程转交给客户端之间还存在一个时间窗口。客户端在轮询间隔内半关闭写端，且缓冲区内有未读字节时，立即到达的响应头或最后一帧仍可能被转发。票枝 `s3-relay` 的 `c1bc6ef` 在读后检查客户端，合入本地集成枝 `1680edd`。管理请求保留独立的转发规则。

- 在票枝根目录运行 `cargo test --locked --offline -j 2 --manifest-path rust/Cargo.toml -p um-gateway --test ingress disconnected_client_with_unread_bytes_does_not_receive_immediate -- --test-threads=1`，改生产代码前两个场景均失败。原有带 120 毫秒间隔的用例保留。运行上一节相同的 Windows 18 组检查后通过 297 项、忽略 1 项。日志 `resume1214/relayWin65.log` 的两份待提交源码摘要与交付提交一致。交付版按同一方法在 WSL 运行 7 组测试，运行标识为 `relaylinux65`，通过 232 项、忽略 1 项。
- 分别将 `fd25f6f` 与 `c1bc6ef` 的 Rust 目录导出到临时目录，执行 `cargo build --offline --locked -j 2 --manifest-path rust/Cargo.toml -p um-gateway --bin um-gateway-candidate`。对应调试程序的 SHA-256 分别为 `89fb2f39aa9e9b1710571dae39a5b0c8382a9b4f5c6dcc05a6f677d3eeb280e4` 和 `068716186dd378e81031e17e044224a71ef9837dcaffd4c6d97233e8aa623eba`。
- 初次以 Python 模拟工作进程时，程序身份检查拒绝该进程，两次等待超时，不纳入统计。随后改为各自启动真实的 `--mode ingress` 和 `--mode worker`，只在上游使用本机夹具。在票枝根目录执行 `python -B -X utf8 "$logs/resume1214/relay_pair65.py" relold65 relaybase65b 15`，新版末尾三个参数为 `relnew65 relaycheck65b 15`。收到首段后再写入额外字节，并分别保持连接或半关闭，随即让模拟上游发出尾段。Chat、Messages、Responses 各 15 对。旧版 45 次半关闭仍收到终止标记，新版为 0 次。两版保持连接的 45 次均正常收到终止标记。各次只访问模拟上游一次。两个进程均正常退出，三个动态端口可独占重绑。记录为同名 JSON。没有接触真实网关、账号或公网。
