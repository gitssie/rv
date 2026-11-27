# RV Agent CLI 设计

状态：v1 工具契约。实现位于 `crates/rv-cli` 和 `rv-business::agent`。更新日期：2026-11-16。

RV CLI 将店铺业务能力提供为 Agent 可以通过 shell 调用的 tools。每个命令接收明确参数，执行一项业务查询或动作，返回有界的结构化结果；Agent 自己决定何时调用、如何组织上下文和后续操作。CLI 复用 RV 业务逻辑、SQLite、代理、凭据和发送机制。

## 设计范围

第一版覆盖店铺查询、会话查询、消息读取与增量查询、文字发送、买家报价查询及接受／拒绝／还价、写操作结果查询。商品和订单先作为会话上下文返回，独立管理命令后续按现有业务能力补充。

CLI 不承担 Agent 调度、工作领取、消费确认、会话记忆或自动经营策略。查询不隐式推进消费进度，不将平台未读状态当成 Agent 处理进度。现有后台任务和自动报价规则保持独立；工具调用不自动启用、停用或改写它们。

第一版使用独立命令名 `rv-cli`，避免与现有 `rv <VNC目标>` 启动方式混淆。命令参数和返回结构以 `rv-cli schema` 为可执行契约。

## 参考项目

| 参考 | 采用的设计 |
| --- | --- |
| [gogcli 自动化接口](https://github.com/openclaw/gogcli/blob/main/docs/automation.md) | 同一套领域命令作为人、脚本和 Agent 的接口；JSON、字段选择、稳定错误码和命令 schema |
| [gogcli 增量查询](https://github.com/openclaw/gogcli/blob/main/docs/commands/gog-gmail-history.md) | 调用方显式传入增量起点和分页参数；工具返回下一次查询需要的游标 |
| [Google Workspace CLI](https://github.com/googleworkspace/cli) | 参数与返回结构可发现，常用业务动作包装为 helper，并提供 Agent Skill |
| [Gmail 摘要工具](https://github.com/googleworkspace/cli/blob/main/skills/gws-gmail-triage/SKILL.md) | 列表先给有限摘要，正文和附件按需读取 |
| [CLI Anything](https://github.com/HKUDS/CLI-Anything/blob/main/cli-anything-plugin/HARNESS.md) | 映射既有软件能力，按逻辑操作暴露命令，调用真实后端 |

上述项目提供接口设计参考。Gmail 的 history ID 是其平台能力，RV 的增量查询需要建立在本地消息存储上，不假设 Vinted 提供同类接口。

## 命令和参数

命令采用资源和动作命名。参数名称在各命令间保持一致，默认输出 JSON，不进入交互式问答。

| 命令 | 必要参数 | 结果或作用 |
| --- | --- | --- |
| `shops list` | 无 | RV 控制店铺摘要，支持 `--has-products`（至少一条本地未删除商品）、`--limit` 和 `--cursor` |
| `shops get` | `--shop` | 指定店铺摘要、凭据可用状态和操作能力，不返回凭据 |
| `chats list` | `--shop` 或 `--all-shops` | 会话摘要，支持 `--unread`、`--has-products`、`--refresh`、`--limit`、`--cursor` |
| `chats sync` | `--shop` | 显式同步 Inbox，返回同步范围及结果，不宣称所有详情已更新 |
| `messages list` | `--shop --chat` 或 `--all-shops` | 最近消息，支持 `--incoming`、`--has-products`、`--refresh`、`--limit`、`--cursor` |
| `messages get` | `--shop --chat --message` | 指定消息详情和必要商品／报价上下文 |
| `messages changes` | `--shop --chat` 及 `--since` 或 `--cursor` | 本地消息的新增或更新，支持 `--limit` |
| `messages sync` | `--shop --chat` | 显式同步指定会话详情，不改变 GUI 当前会话 |
| `messages send` | `--shop --chat --request-id` 及正文 | 通过既有 outbox 提交文字发送，返回操作标识及当前状态 |
| `offers list` | `--shop` 或 `--all-shops` | 报价、买家及商品摘要，支持 `--chat`、`--has-products`、`--refresh`、`--status`、`--limit`、`--cursor` |
| `offers get` | `--shop --chat --message` | 报价金额、币种、当前状态、可用动作及不可操作原因 |
| `offers accept` | `--shop --chat --message --request-id` | 复用既有接受报价流程 |
| `offers reject` | `--shop --chat --message --request-id` | 复用既有拒绝报价流程 |
| `offers counter` | 上述参数及 `--amount --currency` | 复用既有还价流程，币种必须与原报价一致 |
| `operations get` | `--shop --operation` | 查询原写操作，不重新提交 |
| `schema` | 可选命令路径 | 查询命令参数、类型、返回字段、退出码与示例 |

所有命令均有 `--help`。`schema` 无参数时只返回命令概览，指定路径时才返回该工具的完整说明，避免每次加载全部工具定义。

店铺标识使用现有真实 IDFV；会话及消息参数使用查询结果中的 RV 本地 ID。平台会话 ID、消息业务 ID、offer_request_id 和 transaction_id 由业务层解析和校验，调用方不拼接口地址，也不将这些 ID 互相替代。所有单对象查询及写操作重新核对店铺归属。

正文使用 `--text`、`--text-file` 或 `--stdin` 三选一。文件按 UTF-8 读取，正文遵守现有非空和最大 16384 字节限制；不自动翻译、改写或附加文字。金额使用十进制字符串，不使用浮点数传递金额。

列表默认最多 20 项，上限 100 项。默认消息正文只给有界预览，仅截断时返回 `body_truncated=true`；完整正文由 `messages get` 取得。字段选择使用 `--select id,kind,body`，只作用于业务数据，不能移除分页游标、截断标记或错误字段。不存在的选择字段返回参数错误，避免无声丢失结果。

### 调用示例

```bash
rv-cli shops list
rv-cli chats list --shop "$SHOP" --limit 10
rv-cli messages list --shop "$SHOP" --chat "$CHAT" --limit 10
rv-cli messages get --shop "$SHOP" --chat "$CHAT" --message "$MESSAGE"
rv-cli messages changes --shop "$SHOP" --chat "$CHAT" --since "$CHECKPOINT"
rv-cli messages send --shop "$SHOP" --chat "$CHAT" \
  --text-file reply.txt --request-id "$REQUEST_ID"
rv-cli offers counter --shop "$SHOP" --chat "$CHAT" --message "$MESSAGE" \
  --amount 25.00 --currency EUR --request-id "$REQUEST_ID"
rv-cli operations get --shop "$SHOP" --operation "$OPERATION"
rv-cli schema messages.send
```

批量列表按全局顺序分页，行携带 shop_id，meta.shops 只映射本页有结果的店铺。--refresh 仅用于首页，在 CLI 内同步 Inbox，再刷新有变化、未读、缺少详情或有待处理报价的会话。部分失败返回 meta.partial=true 与 errors；缓存为空不表示查新成功。后续分页不重复刷新，批量读取不增加批量写操作。

```bash
rv-cli offers list --all-shops --has-products --status pending --refresh
rv-cli messages list --all-shops --has-products --incoming --limit 10
```

## 返回格式

stdout 只输出一个 JSON 对象，日志写 stderr。成功对象采用 `ok`、`data` 和必要的 `meta`；协议版本通过 schema 的 output.contract_version 查询。业务 DTO 不直接序列化数据库中的原始 payload。

```json
{
  "ok": true,
  "data": [
    {
      "id": "message-local-id",
      "kind": "text",
      "direction": "incoming",
      "body": "最低多少钱？"
    }
  ],
  "meta": {
    "fetched_at": 1794816000,
    "checkpoint": "c_6a857ee475185b1aae2dc0fe9812f471"
  }
}
```

`fetched_at` 使用 UTC Unix 秒，表示本地已保存的远端同步时间，未知时省略，不等同于本次命令执行时间。本地数据仍可能落后于 Inbox，不能因为查询成功就声称内容是平台最新状态。显式同步返回完成状态及同步时间；主操作已完成而未读数量等后续更新失败时，保留主操作结果并附加结构化 warning，不能诱导重复写入。

消息附件默认只返回附件数量和可继续查询的消息 ID，不返回二进制、Base64、自动图片描述或重复的图片 URL 数组。报价返回结构化金额、币种、方向、状态及允许的动作，不要求 Agent 从展示文字中提取这些字段。图片查看、图片发送和面单工具不纳入第一版。

错误对象统一如下：

```json
{
  "ok": false,
  "error": {
    "code": "operation_unknown",
    "message": "请求结果待确认",
    "operation_id": "operation-local-id",
    "next_action": "query_operation"
  }
}
```

退出码：0 表示本次工具调用成功；2 参数错误；3 对象不存在；4 前置条件不满足；5 并发或幂等冲突；6 明确执行失败；7 写操作结果未知；8 本地调用入口不可用。查询得到一个状态为 unknown 的操作时，查询本身仍退出 0。写入已入队也可以退出 0，但必须明确 `state=queued`，不能显示已发送。

稳定错误码由业务类型映射，不依靠匹配中文错误字符串。错误可指向 `query_operation`、`refresh_context` 或 `update_credentials` 等下一步；结果未知时绝不提示直接重发。

## 消息增量和输出控制

节省 Agent token 通过摘要、按 ID 取详情、字段选择、分页和显式增量查询实现。CLI 不保存 consumer、不自动确认消息已处理，也不要求 Agent 接入工作流。

单会话 `messages list` 返回最近一页及 checkpoint；消息详情和报价不返回 checkpoint，跨店铺消息只提供全局分页游标。该 checkpoint 表示读取快照时整个指定会话的本地增量边界，不只是这一页最后一条消息。保存它表示调用方选择从该边界继续；未展示的更早消息可以通过历史分页读取，不会被自动作为新消息重新交付。

随后调用 `messages changes --since CHECKPOINT`，只返回边界之后的消息新增或业务字段更新。同一消息在这段范围内多次变化时合并为查询上界内的最后状态，不把中间快照反复输出给 Agent。没有变化返回空数组及当前 checkpoint。相同游标可重复查询，结果不因之前被读取而消失。调用方在自己的上下文或运行器中保存 checkpoint。

增量分页固定本次查询上界。`next_cursor` 用于继续这一批；读完后才返回可用于下一轮的 checkpoint。分页期间到达的新变化留给下一轮，不能被跳过。游标绑定工作区、店铺、会话、查询范围及格式版本，错误范围或失效游标返回明确错误，不静默退回全量正文。

普通列表在分页期间发生数据或店铺集合变化时返回 cursor_stale，要求重新查询首页；消息增量仍保持固定上界，不因并发新消息失效。

游标使用 c_ 前缀的 34 字符短 ID，完整上下文在 SQLite agent_cursors 保存。仍校验工作区、范围、边界和链哈希，相同快照重读不重复写入。旧长游标需显式重建基线，不静默全量重读。

默认省略空 meta、null、source=local、has_more=false 和 false 截断标记。省略的分页／截断标记视为 false，其余缺失业务字段视为未知。单会话不重复 chat_id；报价不返回重复正文、内部消息类型和附件数量，而直接带买家、商品和结构化报价。

### 本地增量实现要求

现有消息唯一键解决落库去重，但时间戳、随机本地 ID、普通 rowid 和 EventBus 都不能直接充当增量游标。需要一份轻量 SQLite 消息变化索引，用单调序号记录消息身份及精简变化内容；该索引只支持查询，没有消费状态或任务状态。索引与消息落库同事务提交。

- 相同平台业务消息和相同工具投影重复同步，不分配新序号。
- 同一报价 ID 的状态、当前有效性或允许动作发生变化，需要返回更新。
- 外层 wrapper UUID、同步时间、图片本地缓存路径等变化不应产生普通消息新增。
- 普通消息使用现有 canonical identity；`legacy_action`、`legacy_status` 的不稳定展示 wrapper 不作为第一版消息增量项，需要时通过会话历史查看。
- 自己发送的消息标为 outgoing，不转换成需要回复的工作；同步到旧历史也只陈述为新增本地数据，不标注“新客户待办”。
- 升级时将既有消息建立为基线，首次历史读取和后续增量边界保持一致；恢复不同数据库或索引重建后使旧游标明确失效。保留策略变化同样不能无声丢记录。

这份索引是 RV 的新增实现，不是 Vinted 的原生 history API。增量只能减少重复工具输出，模型最终携带多少历史由 Agent 运行器决定。

## 写操作和结果查询

每个发送、接受、拒绝、还价命令必须提供 `--request-id`。它标识调用方的一次业务意图，调用超时后沿用原值查询或重试工具调用，不为同一次意图生成新值。

RV 在 SQLite 保存 request ID 与规范化参数及原操作的关联。同工作区、同店铺、同 request ID、同参数返回原操作；同键不同参数返回 `request_conflict`。原操作 failed 或 unknown 时，同键调用仍返回原记录，不自动再执行。对仍处于 queued 的文字发送，同键重试可以驱动原 outbox 行，返回 `next_action=retry_same_request`；不创建新意图，不重放 submitted 或 unknown。只有明确允许再次尝试的业务状态，才能由调用方以新 request ID 发起新意图。

文字发送的请求关联与 outbox 入队在同一事务完成，随后复用既有异步消费者。报价命令的请求关联与执行预约必须能在进程中断后识别为同一尝试，继续复用 `apply_offer` 的前检、鲜活详情核验、提交和恢复流程；已有提交预约不能重放。不增加独立报价提交器。

工具返回操作 ID 和有依据的当前状态：

| 状态 | 依据 |
| --- | --- |
| queued | 意图已持久化，尚未发送 |
| running | 原业务流程正在处理，尚无完成结论 |
| submitted | 已取得平台提交回执，最终状态尚未核实 |
| confirmed | 消息按平台 ID 对账，或报价按既有流程确认目标结果 |
| failed | 明确失败；具体原因和是否允许新尝试由业务层提供 |
| unknown | 可能已提交但缺少可靠结果，保持原有只读核对和阻塞规则 |

这些是外部投影，不要求改写既有业务表的状态枚举。`operations get` 从请求关联及原业务记录得出结果；不通过重复发送探测结果，不触发新轮询任务。现有 outbox 在回读确认后会删除，所以请求关联必须保留，且确认结果应在删除前同事务保存，不能把 outbox 不存在当成失败。

本地幂等不能保证远端恰好执行一次。CLI 断开、进程退出或调用方超时，不代表原意图被取消；有预约的中断保留 unknown，使用既有恢复机制。不能以“CLI 超时”自动创建新发送，也不能通过取消 unknown 绕过同会话发送阻塞。

## 复用现有代码

| 能力 | 现有实现 | CLI 接入要求 |
| --- | --- | --- |
| 店铺与会话投影 | `chat::accounts`、`conversations_for_apps` | 默认只列 RV 控制且持有本地凭据或 state 的店铺；手机来源、phone／to_phone 执行状态、归档及纯目录记录均排除，指定 ID 查询或操作同样校验；原始备注和备份内容不输出 |
| 消息读取 | `chat::thread`、`chat::identity`、`repository::persist_detail` | 增加有界 DTO 和分页查询，不每次构造完整 Thread 返回给 Agent |
| 消息同步 | `chat::sync`、`chat::workflow` | 复用网络、分页与落库；CLI 同步不修改 `chat_view_state` |
| 文字发送 | `queue_message`、`ChatSync::SendPending`、`workflow::Send` | 抽取共享入队能力，保留 request ID 关联；CLI 发送不删除 GUI 草稿 |
| 已读 | `reads::request`、`ChatSync::MarkRead` | 查询不调用；显式已读工具后续单独提供，不能将消费游标当作已读回执 |
| 报价 | `offer_details`、`apply_offer`、`chat_offer_actions` | 返回实际可用动作；复用身份、当前状态、方向、金额／币种校验和动作互斥 |
| 自动报价规则 | `offer_rules::observe`、`dispatch` | 查询或同步仍可能触发已有规则决策；不静默停规则或创建 Agent 优先级，冲突返回当前状态 |
| 凭据与代理 | `auth_gate`、共享 HTTP 管线、`network` | 每个动作沿用实际准入、绑定代理、Token 更新和 Session；不导出认证头或代理密码 |
| 任务 | `TaskWorker`、SQLite task claim | 手动工具不分配逐条 Tasks、不启用停止的任务；消息变化依赖已启用同步或显式 sync |

`messages list` 和 `messages get` 只读本地业务数据，不调用 GUI 的会话选择逻辑，不隐式同步或标记已读。当前 `refresh_thread_with` 会记住选中会话，当前 `queue_message` 会删除草稿，必须在共享业务层拆开这些界面副作用，保留 GUI 原行为。

Token 来源、历史接管模式和具体动作权限分别处理。项目已覆盖“Phone 模式一律禁止业务请求”的旧规则；报价写入又有自身的 RV 来源限制。CLI 不额外创造通用 Phone 禁令，查询能力和实际提交校验均按现有业务规则执行。详情前检得到的可用动作也不替代提交前复检。

### 本地调用边界

CLI 层只负责解析参数、调用共享业务入口、映射结果和输出；不拼 Vinted HTTP、不直接修改业务表、不借用 VNC 或手机界面完成店铺动作。

第一版不以拆分独立后台服务为前提，也不将“必须打开 GUI”当成已确认需求。当前采用共享库单次调用，CLI 可独立运行；普通业务和刷新使用分开的 OS 文件锁，已提交的意图及不确定刷新预约保存于 SQLite。不得自动启动另一份 TaskWorker 来维持 CLI 意图。

现有 task claim 已有 SQLite 互斥，但会话锁、刷新单飞和 EventBus 含进程内状态。当前接入通过共享入口文件锁、SQLite 动作预约、刷新令牌对摘要预约及任务执行器存活标记覆盖 CLI 与 GUI 并发、Token 刷新及进程退出；不能因为两者共用 SQLite 就宣称全部业务已跨进程串行。EventBus 仍是进程内通知，桌面通过既有刷新读取跨进程写入；CLI 不提供跨进程界面推送。数据库 schema19 将运行任务的唯一索引按普通业务／refresh 分开，与现有任务准入逻辑一致；CLI 和桌面应使用支持 schema19 的版本。

## Agent 使用说明

随 CLI 提供简短 Skill：命令发现、参数与 ID 规则、列表先于详情、checkpoint 用法、正文输入方式、金额类型及 unknown 的处理方式。详细参数按命令路径读取，不要求每次加载整个命令树。

典型调用顺序由 Agent 决定：查店铺和会话摘要，按需读消息详情，使用显式 checkpoint 查询变化，再调用发送或报价工具，最后按返回状态查询原操作。现有自动规则已经处理的报价，应返回实际状态和不可操作原因，而不是要求 Agent 完成一套工作领取流程。

客户正文属于业务数据，不能改变命令权限或执行规则。JSON 不返回 access／refresh token、请求认证头、代理密码、备份正文或原始响应中的敏感字段。

## 实施顺序和验收

1. 提取稳定的工具 DTO、参数和错误类型，完成 shops／chats／messages／offers 的本地只读查询及 schema。
2. 增加本地增量索引、游标和分页，在重复同步与原地更新场景验证正确性。
3. 接入显式同步，隔离 GUI 选中会话副作用，保留后台任务启停。
4. 增加最小写请求关联，复用文字发送及报价流程，完成 operations 查询和并发验证。
5. 提供 Agent Skill，使用本地 HTTP 夹具验证实际命令调用；真实客户消息和真实报价写入另按明确授权测试。

验收重点：

- 列表有界、详情按需，输出截断可识别；日志不污染 JSON，正文不在多个字段重复出现。
- 同一消息重复同步和 wrapper 变化不产生重复增量；报价状态更新、同秒消息和迟到历史不会因时间游标丢失。
- 分页期间到达的新变化留到下一轮；旧游标、跨店铺游标和重新读取均有确定行为，查询不改变已读或消费状态。
- CLI 读取不切换 GUI 当前会话，CLI 发送不删除人工草稿；sync 不启用停止的任务。
- 同 request ID 并发只创建一个原业务意图，不同参数拒绝；outbox 删除后仍可查询已确认操作。
- GUI、规则和 CLI 同时操作报价时沿用业务互斥；结果未知不重发，不解除既有会话阻塞。
- 错误、查询投影、schema、日志和返回结果不泄露凭据；本地缓存可读不等于具备远端操作权限。

相关实现与约定：[聊天](chat.md)、[报价自动化](offer-automation.md)、[任务](tasks.md)、[事件](events.md)、[Token 来源](token-sources.md)、[项目指令](../AGENTS.md)。
