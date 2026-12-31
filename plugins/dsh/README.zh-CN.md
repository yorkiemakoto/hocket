# 在 DeepSeek Harness 中使用 Hocket

[English](README.md) · [简体中文](README.zh-CN.md)

手头的代码改到一半，想试两种修法，又不想来回切分支？在本地 Git 仓库里，让
[DeepSeek Harness（DSH）](https://github.com/deepseek-ai/deepseek-harness)
从当前文件创建几个独立的试验工作区。每个方案都有名字，可以单独修改、测试和保存。
你可以在同一个 DSH 对话里比较差异，只把选中的补丁应用到原工作目录，保留已有的暂存内容。

> **仅限可信的本机环境。** 工作区隔开了各个方案的文件。命令以 `hocketd`
> 的运行用户身份在 **DSH 沙箱之外**执行。绝对路径、网络请求和后台进程都可能影响宿主机。
> 逐次检查待批准的命令和它调用的脚本。只允许守护进程监听本机回环地址，
> 也不要让互不信任的用户或项目共用同一个守护进程。

## 从源码安装

支持 Linux 和 macOS。准备好 Git、稳定版 Rust、C 编译器、Node.js 22 或更高版本、pnpm 和
[DSH CLI](https://github.com/deepseek-ai/deepseek-harness#readme)。
插件的安装测试使用 Node.js `26.13.1` 和 DSH `0.4.0-rc.2`。
DSH 和启用了工作区功能的 `hocketd` 需要在同一台机器上运行。

在 **Hocket 仓库根目录**运行以下命令。第一次执行 `dsh web --dump-config`
会按 Web 模板初始化配置。最后一条命令应能看到 `dsh-hocket`。

```sh
cargo build --locked -p hocketd
npm ci --ignore-scripts --prefix plugins/dsh
dsh web --dump-config > /dev/null
dsh plugin --profile web add ./plugins/dsh
dsh web --dump-config | grep dsh-hocket
```

在项目之外创建私有数据目录，再启动守护进程。重启后继续使用同一目录，才能读回已保存的工作区。

```sh
umask 077
data="$HOME/.local/share/hocket-dsh"
mkdir -p "$data"
./target/debug/hocketd --addr 127.0.0.1:8787 \
  --database "$data/tasks.db" --workspaces-root "$data/spaces" \
  --worktrees-root "$data/trees" --outputs-root "$data/outputs"
```

如果 8787 端口已被占用，改用其他端口，并在启动 DSH 时将 `HOCKET_DSH_PORT`
设为相同端口号。安装插件后重启 DSH。卸载时执行 `dsh plugin --profile web remove dsh-hocket`。

如需认证，启动 `hocketd` 时指定 `--token-file PATH`，并在启动 DSH 前把
`HOCKET_DSH_TOKEN_FILE` 设为该文件的绝对路径。更换令牌后重启两个进程。
插件会导入临时 Git 快照。若启用仓库目录限制，请把 DSH 的 `TMPDIR` 设为专用的
私有目录，并用 `--allow-repo-root` 允许守护进程读取该目录。将令牌文件放在目录外。

## 试两种修法

另开一个终端，在**准备修改的项目根目录**启动 `dsh web`。
创建允许写入工作区、开启审批提示的本地会话，输入斜杠命令。

```text
/hocket start minimal refactor
```

接下来照常给 Agent 发消息。假设你的 Python 项目有个队列容量的边界测试失败了，可以这样说。

> 先用 hocket_run 在 minimal 里读取 queue_limit.py 的相关代码。
> 调用一次 hocket_parallel 并行试两种修法。在 minimal 里用最小改动修复容量判断差一的问题，
> 在 refactor 里把容量判断提取为独立函数。两边都跑 python3 -m unittest。
> 给我看两个方案的测试结果和差异，保留原工作目录。

请先核对代码片段、两种思路和测试命令。批准后，插件会向 **DSH 当前选用的模型额外发送最多两次请求**，
可能产生费用。每个方案保存修改和运行测试时都要分别批准。请检查拟写入的代码，测试可能在
DSH 沙箱外执行它。两份测试应能在同一台机器上独立运行，避免争用固定端口或数据库。
DSH 自带的 Shell 和文件工具仍指向原工作目录。

测试失败时，已经保存的修改仍可供审阅。默认模式下，一侧的命令未获批准或模型输出格式有误，另一侧仍会继续。
等两份结果都返回后，分别查看差异。

```text
/hocket diff minimal
/hocket diff refactor
```

选好方案后，复制并执行对应差异末尾的 `/hocket apply` 命令。它包含你刚审阅过的完整版本 ID。
如果又保存了修改，需要重新查看差异。应用后用 `git diff` 和 `git status` 核对结果，
确定无需保留其他方案后清理这组工作区。

```text
/hocket drop all
```

## 把方案合入你最新的修改

假设 `minimal` 在改容量判断，你同时在本地补了回归测试。先保留这个方案。
如果测试写在新文件里，先将该文件加入 Git 暂存区，让快照能读到它。然后执行以下命令。

```text
/hocket merge minimal checked
/hocket diff checked
```

Hocket 以 `/hocket start` 时的快照为共同起点，将已保存的修复和本地最新的已跟踪文件
做三方合并，结果放在**新方案** `checked` 中。差异只显示应用后会改动哪些内容。
你刚写的测试已经在本地，因此不会被列为新增。当前分支、暂存区和工作目录都保持原样。

接着请 DSH 在合并版本上复验。

> 用 hocket_run 在 checked 上执行 `python3 -m unittest`，设置 verify=true。
> 丢弃测试产生的写入，告诉我结果。

检查并单次批准命令。请选能覆盖本次修改的测试，退出码为零只能说明该命令执行成功。
插件会记录通过的任务 ID。普通读取、合并前跑过的测试都不能替代这次复验。
通过后再执行 `/hocket diff checked`，审阅差异并复制末尾的 `/hocket apply checked REVISION`
确认应用。保存新版本、派生新方案或批准再次复验后，都要对相应版本重新检查和审阅。

如果两边改了同一行，Hocket 会列出冲突文件，保留原方案和本地内容。可以先派生一个方案，
调整修法后重试。合并后如果本地 HEAD 或已跟踪文件又发生变化，插件会停止应用。
请换个新名称再次合并。再次合并以该方案自己的起始快照为准。遇到同名未跟踪文件或不完整补丁也会停止。

守护进程所在机器需要 Git 2.38 或更高版本。准备时需预留两个工作区名额。
合并后插件会删除临时的本地快照，新方案计入每个会话最多八个方案的上限。

## 只需要一份通过测试的补丁

用 `strategy: "adaptive"` 开启自适应调度。按上面的方法创建两个工作区，然后告诉 DSH。

> 用 hocket_parallel，设置 strategy 为 "adaptive"，只提供 queue_limit.py。
> 在 minimal 里先修容量边界。如果失败，在 refactor 里从调用方追查队列大小是怎么算出来的。
> 用 python3 -m unittest 验证。给我看通过测试的版本，保留原工作目录。

| 输入 | 自适应调度方式 |
| --- | --- |
| 一个文件，或指定 `concurrency: 1` | 先试第一个方案。测试通过就停止，第二个工作区保持原样。 |
| 两个及以上文件，并发上限为 2 | 同时开始。一个方案聚焦最早出错的操作，另一个从调用路径和状态变化追查根因。 |

插件用传入的文件数粗略估计改动范围。希望所有题都先等第一份结果，就在自适应模式下设
`concurrency: 1`。希望每次都独立尝试两种修法，用默认的 `strategy: "both"`。

先试一个方案时，如果提案无效、没有改动、原文找不到、匹配不唯一、替换范围重叠或测试失败，
插件可以再请求一次。第二个方案从原始文件出发。模型会看到失败类别，如果有通过格式和片段校验的提案，
还会收到其前 1,536 个字符。这次请求不会带上命令输出。拒绝命令或模型服务出错时，插件会停止这条尝试路径。
每次工具调用最多请求两次模型。

自适应模式会先校验所有路径和原文片段，再去掉修改前后相同的替换。不同思路仍可能生成相同的文件。
如果两份保存结果的 Git 文件树相同，只有先进入测试环节的一方会请求测试审批，
另一方通过 `duplicateOf` 指向它。两份修改都能审阅。去重能省下一次测试，两次模型请求已经发出。
请使用结果可重复的测试。

### 用 20 个真实问题比较三种策略

在[这轮 DeepSeek Flash 对照实验](../../docs/dsh-comparison.md)中，
原生 DSH 单次修复通过 13 题，固定并行和自适应选出的补丁都在干净副本上通过了相同的 14 题。
自适应调用模型 28 次，固定并行 40 次，自适应少用 22% 的 Token。
两组总耗时接近，分别是 108.20 秒和 106.82 秒。原生 DSH 最快，共 69.63 秒。

想在首份方案通过后省去第二次请求，可以选自适应。想同时审阅两种修法，可以选固定并行。
两组比原生单次多通过的都是 [xarray #2097](https://github.com/pydata/xarray/issues/2097)。
每题每组只跑一次，事先给出了代码片段，审批由脚本完成，无法取得分组实扣费用。

测试通过后仍需审阅补丁。前一轮 [xarray #3676](https://github.com/pydata/xarray/issues/3676)
的自适应修复破坏了 `Dataset.merge({"right": 2})` 的兼容性。
这轮事先加入了这项检查，选定补丁后才执行。

## 用 Requests 的真实问题比较修法

[Requests #2316](https://github.com/psf/requests/issues/2316) 中，传入 `b'GET'` 后，
服务器收到的方法名变成了 `B'GET'`。我们在[修复前的版本](https://github.com/psf/requests/tree/091991be0da19de9108dbe5e3752917fea3d7fdc)
中暂存了[上游回归测试](https://github.com/psf/requests/pull/2317/files)，还保留了一处未暂存的 README 修改。
本机 HTTP 服务复现了错误。最初两种修法都通过了选定的 47 个上游用例。

再补 3 个测试，分别检查 `Session` 子类收到的方法名、直接调用 `Request.prepare()` 的结果，
以及未设置方法名的情况。此时两个方案的区别就显现出来了。

| 方案 | 在哪里把字节转成文本 | 加测后的结果 |
| --- | --- | --- |
| `boundary` | `Session.request` | 49/50，直接准备请求时仍返回字节 |
| `central` | `PreparedRequest.prepare_method` | 49/50，`Session` 子类仍收到字节 |
| `combined` | 两处都处理 | 50/50，应用到原目录后复测也全部通过 |

我们用 `/hocket fork boundary combined` 从第一份修法派生出第三个方案，保留原方案供对照。
在新工作区补上另一处转换，并用 `include_new` 保存新增测试文件。用 `/hocket diff combined`
审阅后，只把两个源文件的修改和一个新测试文件带回原目录。原有的暂存内容、README 修改、
未跟踪文件和 HEAD 都保持原样。

上述三个方案由脚本指定修改，在临时 DSH `0.2.2-rc.5` 配置和本机 `hocketd` 上运行。

### 用一次工具调用让 DeepSeek Flash 比较两种修法

我们又用 `hocket_parallel` 让模型分别生成只修入口和同时修两处的方案。8 轮中，
前者均通过 49/50，后者均通过 50/50。两种方案都解决了原始问题，直接准备请求的测试区分出了差异。

| 每种模式各 4 轮的中位数 | 串行（`concurrency: 1`） | 并行（默认） |
| --- | ---: | ---: |
| 从创建两个工作区到拿到两份结果 | 2.96 秒 | 1.83 秒 |
| 仅工具调用 | 2.58 秒 | 1.45 秒 |

每轮调用一次 DSH 工具，向 `deepseek-flash` 发出两次真实请求。实验预先提供代码片段，
限定两处可修改的赋值语句，交替安排顺序，由脚本逐项审批。4 轮并行中模型请求均有重叠，
短暂的 pytest 执行区间均未重叠。这里只测了一个本地任务，服务已启动，未计前置对话、人工审阅和清理。
两种模式每轮都用了 1,671 个 token，这次并行缩短了等待时间，token 用量保持相同。

## 命令速查

| 在 DSH 中输入 | 用途 |
| --- | --- |
| `/hocket start a b` | 将当前已跟踪的文件保存为一份快照，再从中派生独立工作区。每个会话可有 1 到 8 个方案，名称可用 `a`、`fix-2` 等。 |
| `/hocket list` | 查看当前会话的方案名称、版本 ID 和未保存的新文件数量。 |
| `/hocket fork a c` | 从 `a` 的已保存版本派生 `c`，之后两边的修改互不影响。 |
| `/hocket merge a checked` | 将 `a` 和本地最新的已跟踪文件合并到新方案 `checked`，应用前需复验。 |
| `/hocket diff a` | 查看 `a` 相对最初快照或合并时本地快照的累计 Git 差异。 |
| `/hocket apply a REVISION` | 校验并应用刚审阅的版本。Git 暂存区和当前分支保持原样。 |
| `/hocket drop a` 或 `/hocket drop all` | 删除指定工作区或整组工作区，解除会话绑定。守护进程仍保留任务记录和日志。 |

## Agent 可以调用哪些工具

- `hocket_list({})` 返回方案名称和版本 ID。
- `hocket_parallel({ task, files, trials, test })` 接受共同任务、1 到 8 项 `{ path, excerpt }`
  代码片段、两项 `{ trial, approach }` 方案和一条共用的前台测试命令。
  两个工作区须名称不同、起始文件相同。可选的 `strategy` 支持 `both` 和 `adaptive`。
  设置 `concurrency: 1` 可以改为串行。每次模型请求包含对应思路、共同任务和提供的片段，
  最多输出 2,048 个 token。
  输入中请勿包含密钥。插件只对已有 UTF-8 文件做原文唯一匹配、互不重叠的文本替换。
  每份修改保存成功后，从该版本运行测试并丢弃测试产生的修改。结果按输入顺序返回，
  请查看 `stage`（`generate`、`edit`、`test` 或 `passed`）、`error` 和 `edit`、`test`
  中的具体执行结果。自适应模式用 `schedule` 标明实际尝试的方式（`first`、`fallback` 或 `parallel`）。
  `skipped` 表示未发起请求，`skipReason` 标明首份已通过（`first-passed`）或中途停止（`first-stopped`）。
  `duplicate` 表示与另一份保存结果相同。跳过和重复都不算通过。工具不会自动将补丁应用到原目录。
- `hocket_run({ trial: "a", command: "python3 -m unittest" })` 从记录的版本检出一份干净副本，执行一条前台命令。
  先查看 `state`、`stdout`、`stderr` 和 `error`。结果还包含任务 ID、当前版本和未保存的新文件数量。
  每个输出流最多保留末尾 16,384 个字符，守护进程的输出上限也会生效。
- `hocket_run({ trial: "checked", command: "python3 -m unittest", verify: true })`
  在合并方案上复验，丢弃测试写入，不能同时设置 `save: true`。
- `hocket_run({ trial: "a", command: "echo ready > check.txt", save: true, include_new: ["check.txt"] })`
  在命令成功后保存修改。要保留的新文件需要逐一列入 `include_new`，其余新文件会计入 `omitted`。
  命令失败或使用默认的 `save: false` 时，已记录的版本保持原样。
- `hocket_diff({ trial: "a" })` 返回已保存的补丁。只有你在 DSH 中输入 `/hocket diff a`
  审阅后，才能执行对应的 `/hocket apply`。

每次执行命令都要在 DSH 中单独批准一次（`allowed-once`）。只读模式、没有审批界面或自动拒绝策略都会阻止执行。
命令使用独立的主目录和精简环境，`PATH=/usr/bin:/bin`。其他位置的工具请使用绝对路径。
命令和日志会保存在 Hocket 中，DSH 也可能把工具结果发给配置的模型。请勿在命令或输出里放入密钥。

## 快照与恢复限制

- 从至少有一次提交的 Git 仓库根目录开始。快照按暂存区中的路径读取**磁盘上的当前内容**，
  包含已暂存的新增文件和未暂存的修改。未跟踪文件、被忽略的构建产物和 Git 历史不会导入。
  导入时需要为临时 Git 数据库预留空间。创建快照和应用补丁时请暂停其他写入，先解决合并冲突。
  暂不支持稀疏检出条目或子模块。
- 已跟踪的符号链接必须与暂存区一致，用相对路径直接指向快照内的已跟踪文件或目录。
  命令可以通过链接修改 Makefile，审阅时请看差异中的目标文件。新增、删除链接或修改链接指向会导致保存失败。
  含符号链接的快照会跳过编译缓存复用。
- 应用前，插件检查原仓库的 HEAD 和已跟踪文件，在私有索引中重建候选文件树，并核对本地文件。
  与未跟踪文件冲突、二进制差异不完整等情况会阻止应用。守护进程的差异大小上限为 1 MiB。
  最后一步 Git 写入时若发生文件系统故障，可能需要手动恢复。
- DSH 按会话 ID 保存工作区绑定。请在同一项目里恢复原会话，并使用同一份守护进程数据。
  工作区默认从创建起保留 24 小时。可用 `/hocket drop all` 清除过期绑定。
  插件不会自动重试创建或执行命令。响应丢失时，工作区可能一直保留到过期。
  如果取消和保存同时发生，请先检查对应任务，也可以从最后记录的版本派生新方案继续。

另见[工作区存储与配额](https://github.com/yorkiemakoto/hocket/blob/main/docs/workspaces.md)
和[命令运行环境](https://github.com/yorkiemakoto/hocket/blob/main/docs/reference.md#command-environment)。

## 本地验证

在 Hocket 仓库根目录构建守护进程并安装插件依赖后，运行与插件工作流相同的检查。

```sh
cd plugins/dsh
npm test
npm run test:integration
npm run test:profile
npm pack --dry-run
```

`test:profile` 需要在 `PATH` 中找到 `dsh` 和 `pnpm`。它使用临时配置、真实的命令和工具注册表、
动态端口上的私有守护进程和脚本审批。两条模拟模型流都启动后才能返回。CI 不调用外部模型。
