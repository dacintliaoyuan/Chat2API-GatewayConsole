# 本机 UM 流程图

从[本机网关运维](agents/local-gateway.md)进入。三张图按仓库里当前的本机 8000／8001 实现绘制。修改流程时同步更新对应的图和代码链接，相关规则以链接的 ADR 为准。

## 8000／8001 总览

```mermaid
flowchart TD
    Client[本机模型客户端] --> Ingress[8000 模型入口]
    Ingress --> Worker[模型处理进程]
    Worker --> UM[UM 上游]
    Watch[Windows 守护] -->|检查运行意图与进程身份| Ingress
    Watch --> Worker
    Shortcut[本地控制台快捷方式] -->|启动或复用| Console[8001 控制台]
    Console -->|状态、核验和维护| Ingress
    Console -->|读取用量与诊断| Records[本机记录]
    Worker -->|写入用量与诊断| Records
```

8000 的进程监督见 [ADR 0013](adr/0013-process-supervision-boundary.md)。入口等待模型处理进程恢复和等待 UM 上游恢复分别见 [ADR 0014](adr/0014-local-model-ingress-and-task-continuation.md)。入口、守护和快捷方式从[模型入口](../rust/crates/gateway/src/ingress.rs)、[守护脚本](../lib/watch-chat2api.ps1)和[打开控制台脚本](../scripts/Open-GatewayConsole.ps1)查起。

## 自动重登录与一次补试

```mermaid
flowchart TD
    Trigger[业务请求收到认证拒绝，或后台到了核验时间] --> Evidence{当前认证证据}
    Evidence -->|凭据有效| Valid[已登录]
    Evidence -->|断连、超时或 5xx| Backoff[后台退避复查]
    Backoff --> Evidence
    Evidence -->|明确被拒或缺少凭据| Gate{能否接入或启动轮次}
    Gate -->|已有轮次| Round[共享同一轮次]
    Gate -->|额度耗尽| Quota[到点后台复查]
    Quota --> Evidence
    Gate -->|允许启动| Round
    Gate -->|本次故障正在等本人| Continue
    Round --> Browser[复用 Edge 登录态，按页面进度继续]
    Browser -->|网关核验通过| Publish[发布已核验凭据]
    Publish --> Valid
    Browser -->|Duo 自行通过| Browser
    Browser -->|确认需要本人| Continue[显示原因，等待本人继续登录]
    Continue -->|本人点击继续，打开可见窗口| Browser
    Browser -->|入口未识别并空闲超时| Retry{本次故障是否已补试}
    Retry -->|未补试| Next[等下一次后台核验]
    Next -->|仍是 401，重新检查额度| Gate
    Next -->|暂时无法核验| Next
    Next -->|凭据有效| Valid
    Retry -->|已补试| Continue
```

限额、补试、Duo 和可见窗口的规则见 [ADR 0011](adr/0011-local-um-reauthentication-lifecycle.md)。排查从[后台巡检 `spawn_auth_watch`](../rust/crates/gateway/src/server.rs)和[登录轮次 `LoginService`](../rust/crates/gateway/src/login/mod.rs)查起。浏览器动作由[原生驱动](../rust/crates/gateway/src/login/browser.rs)或 [Playwright 驱动](../rust/crates/gateway/src/login/playwright.rs)执行。轮次记录在 8001 的「请求与诊断 → 运行日志」中查看。

## 「最近 UM 核验」从哪里取数

```mermaid
flowchart TD
    Auto[8000 后台巡检或登录后核验] --> Snapshot[网关记录最新核验及检查时间]
    Snapshot --> Read[8001 刷新提交 account.um_status]
    Read --> Normalized[控制台读取认证状态和核验证据]
    Read --> Operations[维护操作记录]
    Manual[本人点击重新核验] --> Probe[8000 向 UM 核验]
    Probe --> Verify[手动核验操作结果]
    Verify --> Operations
    Normalized --> Compare{总览比较时间}
    Verify -->|当前取操作结束或创建时间| Compare
    Compare --> Card[最近 UM 核验]
    Operations --> History[请求与诊断中的维护操作]
```

刷新和手动操作从[总览读取逻辑](../web/src/local/um-data/read.ts)和[控制台认证动作](../rust/crates/console/src/local_um_auth.rs)查起。时间映射在[视图模型](../web/src/local/um-data/view-model.ts)，选取显示结果在[总览卡片](../web/src/local/um-ui/overview.ts)。当前手动核验先完成、操作记录晚结束时，旧结果可能盖住较新的后台结果。应按真实核验时间选取证据，见 [ADR 0011 的总览核验要求](adr/0011-local-um-reauthentication-lifecycle.md#总览显示最新核验结果)。

已确认待实施的刷新规则与验收见 [ADR 0011 的只读刷新约定](adr/0011-local-um-reauthentication-lifecycle.md#总览显示最新核验结果)。
