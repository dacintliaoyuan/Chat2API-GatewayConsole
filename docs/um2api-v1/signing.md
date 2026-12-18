# 更新清单签名与离线校验

`tools/sign_update.py` 是独立的离线发布清单工具。它只在维护者本机读取两个 Windows 产物、生成更新清单并做 Ed25519 签名，或者只使用公开材料重新校验。它不会上传、安装、发布，也不会修改 GitHub Release。

这份工具与现有打包脚本相互独立。它签的是 UM2API 自己的更新清单，不是 Windows 代码签名。安装包和便携包是否需要 Authenticode 签名由单独的发布流程评估，两者不能互相替代。

更新只认 `dacintliaoyuan/UM2API` 的 GitHub Releases。

## 两个附件

| 附件 | 要求 |
|---|---|
| `UM2API-update.json` | UTF-8 无 BOM 的 JSON 原始字节，总长度不超过 65536 字节 |
| `UM2API-update.json.sig` | 恰好 64 字节的原始 Ed25519 签名，不是十六进制文本或 PEM |

签名消息固定为 ASCII 字符串 `UM2API-UPDATE-V1`、一个字节 `0x00`，再拼接 `UM2API-update.json` 的原始字节。校验时必须直接使用文件里的原始字节，不能先解析 JSON 再重新序列化后验签。

## 固定字段

清单只接受下面这些字段。顶层对象缺字段、多字段或出现重复字段都会被拒绝。`installer` 和 `portable` 两个对象也只接受各自的 `name`、`size`、`sha256` 三个字段。

```json
{
  "schema": 1,
  "repository": "dacintliaoyuan/UM2API",
  "target": "windows-x86_64",
  "version": "1.0.0-rc.1",
  "notes": "本版本更新说明",
  "installer": {
    "name": "UM2API-Setup-x64.exe",
    "size": 123,
    "sha256": "<64位小写十六进制>"
  },
  "portable": {
    "name": "UM2API-Windows-x64.zip",
    "size": 456,
    "sha256": "<64位小写十六进制>"
  }
}
```

上面只是字段示意。`sha256` 必须是 64 位小写十六进制字符串。`size` 必须是 1 到 536870912 之间的整数。两个产物分别按自己的名字、长度和摘要校验，不能互换。

| 字段 | 规则 |
|---|---|
| `schema` | 必须是整数 `1`，布尔值不算整数 |
| `repository` | 固定为 `dacintliaoyuan/UM2API` |
| `target` | 固定为 `windows-x86_64` |
| `version` | 见下面的版本规则 |
| `notes` | 去除首尾空白后非空，原始 UTF-8 不超过 16384 字节 |
| `installer.name` | 固定为 `UM2API-Setup-x64.exe` |
| `installer.size` | 1 到 536870912 之间的整数 |
| `installer.sha256` | 64 位小写十六进制 SHA-256 |
| `portable.name` | 固定为 `UM2API-Windows-x64.zip` |
| `portable.size` | 1 到 536870912 之间的整数 |
| `portable.sha256` | 64 位小写十六进制 SHA-256 |

`notes` 允许 LF 和 TAB，禁止其他 ASCII 控制字符和 DEL。说明文件也要使用 UTF-8 无 BOM，因此说明文件应采用 LF 行尾，不能带 CRLF。工具保留说明原文，只检查去除首尾空白后是否为空。

## 版本、tag 与 prerelease

`version` 不带 `v` 前缀，也不带构建元数据。只接受 `MAJOR.MINOR.PATCH`，或者末尾追加 `-preview.N` 或 `-rc.N`。四段数字都在 `0` 到 `2147483647` 之间，十进制不能有多余的前导零。工具会在转换数字前先按位数检查上界，超长数字段按输入错误拒绝并返回退出码 `1`，不会泄漏 traceback。

GitHub Release 的 tag 必须恰好是 `v` 加 `version`。正式版对应 `prerelease=false`，`-preview.N` 或 `-rc.N` 对应 `prerelease=true`。`sign` 和 `verify` 成功时会打印 `version`、`tag` 和 `prerelease`，方便发布前核对。

例如，`1.0.0` 对应 tag `v1.0.0` 和 `prerelease=false`。`1.0.0-rc.1` 对应 tag `v1.0.0-rc.1` 和 `prerelease=true`。

## 密钥与密码

签名使用已安装 Python `cryptography` 提供的 Ed25519。私钥和签名材料分开存放。两种签名方式共用清单格式、校验步骤和独立公钥。

### Windows 当前用户

仅在首次建立更新信任时执行下面的命令。路径应位于本机的独立维护目录，远离代码仓库、应用数据、打包与发布目录。

```powershell
$keys = Join-Path $env:LOCALAPPDATA 'UM2API-Signing'
python tools/sign_update.py init-windows-key --key-dir $keys
```

工具拒绝覆盖已有目录。生成的 `update.dpapi` 由 [Windows DPAPI](https://learn.microsoft.com/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) 保护，密钥只在内存解密。仅 `update.pub` 可公开。首次发布前核对其 SHA-256 与客户端内置公钥指纹。禁止把私钥文件放进仓库、安装包、日志或 Release。

执行下方 `sign` 命令时加 `--windows-dpapi`，`--private-key` 传入 `$keys/update.dpapi`，`--public-key` 使用已固定的原始公钥。验签不依赖 Windows。任何能以当前用户身份运行的进程都可能使用该私钥，请保护维护账户。更换电脑、重装或丢失 Windows 配置前需规划密钥接续。仅复制 DPAPI 文件到其他电脑通常不能恢复签名能力。若旧密钥丢失，不能用一把新密钥让既有客户端自动接受更新。

### 交互式 PKCS#8

维护者需要自己准备两样东西。

1. 一把实际位置位于代码仓库、产物目录和输出目录之外的加密 PKCS#8 PEM 私钥，文件头为 `-----BEGIN ENCRYPTED PRIVATE KEY-----`。
2. 与私钥对应的 32 字节原始公钥文件，不能是 PEM 或十六进制文本。

私钥密码只能通过交互式 `getpass` 输入，输入时不回显。终端无法关闭回显时会在读取密码前取消。命令行和环境变量都不接受密码。工具不会打印或保存密码和私钥内容。

校验只使用公开材料、独立保存的公钥和期望版本。`verify` 不需要私钥，也不会提示输入密码。

## 生成清单与签名

在仓库根目录运行下面的命令。尖括号内是维护者自己提供的本地路径。

```powershell
python tools/sign_update.py sign `
  --version 1.0.0-rc.1 `
  --notes-file <说明文件> `
  --artifacts-dir <产物目录> `
  --output-dir <输出目录> `
  --private-key <外部加密PKCS8私钥路径> `
  --public-key <32字节原始公钥路径>
```

产物目录里必须正好有 `UM2API-Setup-x64.exe` 和 `UM2API-Windows-x64.zip` 两个普通文件。工具会流式计算两个文件的长度和 SHA-256。生成两个新文件前，工具会先在内存中重新校验签名、schema、版本、摘要和文件。

输出目录里已有 `UM2API-update.json` 或 `UM2API-update.json.sig` 时，工具会拒绝覆盖。任何一步出错都不会改动已有文件，也不会留下半份发布。

## 独立校验

发布前可以用另一份独立保存的公钥复核公开材料，不需要私钥。

```powershell
python tools/sign_update.py verify `
  --version 1.0.0-rc.1 `
  --manifest <UM2API-update.json路径> `
  --signature <UM2API-update.json.sig路径> `
  --artifacts-dir <产物目录> `
  --public-key <独立公钥路径>
```

清单和签名文件名必须分别是 `UM2API-update.json` 和 `UM2API-update.json.sig`。`verify` 会重新验证 Ed25519 签名、schema、版本、两个附件的大小和 SHA-256，以及所有文件输入是否合法。

## 安全边界与退出码

工具只处理本地普通文件，拒绝符号链接、重解析点、目录冒充文件、UNC 路径、设备路径、包含 `..` 的路径和路径逃逸。所有输入和输出路径在访问前都会从文件系统根目录到末级逐级检查已存在的组件；任一祖先或末级是符号链接、junction 或其他重解析点都会被拒绝。输出目录中的链接同样会被拒绝，不会跟随到目录外部。私钥的位置限制按解析后的实际位置核对。

两个附件分别流式计算长度和摘要，不会因为名字写错或对象互换而混用。输出写入失败时，只回滚本次创建的文件和目录，不会修改已有文件或链接目标。

工具不联网、不上传、不安装、不发布，只有显式调用 `init-windows-key` 才生成密钥。它不会自动创建 GitHub Release，也不会代替 Windows 代码签名。

退出码含义如下。

| 退出码 | 含义 |
|---|---|
| `0` | 成功 |
| `1` | 输入、清单、签名或文件校验失败 |
| `2` | 命令行用法错误 |
| `3` | 用户取消密码输入 |
| `4` | 文件读写失败 |

## 发布前核对

1. 确认版本、tag 和 `prerelease` 三者一致。
2. 用独立公钥运行 `verify`，确认两个附件与清单一致。
3. 只把 `UM2API-update.json` 和 `UM2API-update.json.sig` 作为更新清单附件上传到 `dacintliaoyuan/UM2API` 的 GitHub Releases。
4. 不要把私钥、密码、测试临时目录或本机绝对路径放进仓库、产物目录、输出目录或公开发布内容。

## 本地离线测试

测试只使用工作树 `tmp/` 下的合成临时目录、合成产物和临时生成的测试密钥，不触发真实密码输入，不访问真实配置、真实账号或网络。

```powershell
python -B -m unittest discover -s tools -p "test_sign_update.py" -v
```

测试覆盖正确签名与校验、错误公钥、错误版本、超长数字段、改字节、拒绝重序列化、未知字段、重复字段、说明文件控制字符、拒绝覆盖、写入失败清理、`..`、祖先链接/重解析点和输出目标越界检查。测试通过不代表真实发行包、真实私钥或真实 GitHub Release 已经验证。
