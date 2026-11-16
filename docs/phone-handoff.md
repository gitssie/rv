# 手机备份接管

店铺顶部接管按钮按当前归属显示目标：RV 管理时显示 Smartphone 交给手机，手机管理时显示 Monitor 交给 RV；未完成的手机交接仍可重试。两向均复用关联备份与 AlertDialog 确认。交给手机执行：

1. SQLite `app_execution` 记录 `to_phone`、目标设备、操作 UUID；同事务禁用该 App 全部 tasks 并取消后续时间，保留任务记录和 cron。
2. 经已认证 ZXTouch HTTP/2 自动关闭手机 App，确认主进程及扩展进程均退出；仅 ACK 不算成功。关闭失败不读取或回写备份。随后等待已运行 RV 任务结束；不重放结果未知的令牌刷新。导出最终凭据对应 state，冻结 SHA。刷新返回的 `scope` 写入主 App 数据容器偏好的 `any`／`current` 两个作用域的 `token_scope`，到期时间同步更新；响应未提供 scope 时保留已有值。
3. 核对手机备份的 Bundle／IDFV。以手机当前 manifest 为底，仅替换 RV 新 state 的 stateArchiveInfo；保留手机的 archiveInfo、roots 等 data 信息，不要求与 RV 历史 data 一致。
4. 经已认证 HTTP/2 依次上传 state.tar.zst、manifest.plist；每块携带本次读取的手机当前 data SHA，手机在 Shadow 目录锁内核对。两个文件分别发布，保留 mobile 属主与0600。
5. 从手机读回清单（逐字一致）、state（SHA256／大小一致），再把模式改为 `phone`。此处清单逐字比较的目标是本次合并后的上传清单，不是 RV 历史原清单。

中断／失败保留 `to_phone` 和冻结版本，可在原手机显式重试。重启不会自动恢复 RV 调度。业务请求按当前凭据判断，刷新接口仅允许 RV Token 来源；接管模式不作为业务请求总闸。

交给手机确认框默认勾选「交接后恢复为当前环境」。取消勾选只执行上述备份回写／归还，保留原行为。勾选时，在回写前核对独立 current_idfv 与恢复状态；目标已是 active 或存在未完成恢复时中止，提示取消勾选仅交回备份，不通过保存旧 live 状态绕过保护。

回写校验并确认 owner=phone 后，经既有已认证 HTTP/2 调用 Shadow `restore(save_current=true)`：Shadow 在同一恢复操作内先备份另一个当前环境，再完整恢复目标 data／state。RV 不拆成独立 backup／reset，也不使用 backupAndReset 覆盖目标备份。只有原生恢复终态成功、Bundle／IDFV／restored 匹配，且目录当前 IDFV 与目标一致、根和条目均无 pending，才完成本地交接。不会自动启动 App。

schema18 的 app_handoff_activation 在发送恢复前持久化本次交接预约，收到响应后保存 native operation_id。断线重试只查询原恢复；预约存在但没有操作 ID 时报告结果未知，不能重新发送。已有预约的交接不再上传旧 state，也不重复 release。取消勾选可在确认手机归属仍为 phone 后仅完成备份交接，但不会取消或撤销之前提交的恢复，确认框会明确提示。失败／结果未知时保留 to_phone 及停止任务；不自动恢复 RV 调度。

## 交给 RV

店铺顶部 Monitor 与手机关联账号的备份行 Monitor 均执行交给 RV，复用同一确认组件及后端流程。确认框默认勾选「当前环境先备份并重置」。先通过目录独立 current_idfv 比对目标：目标不是 active 时沿用原交接，不备份重置其他环境；目标仍是 active 且保持勾选时，调用已认证 HTTP/2 backup_and_reset(bundle_id,idfv)，整体委托 Shadow backupAndReset，不拆成旧 save／独立清理。原生结果的 Bundle、previous_idfv、不同的新 current_idfv、对应 backup_id、reset 和 verified 全部确认后，再独立查询目标已非 active，之后才能 claim、读取这次最新 manifest/state 并原子采用凭据。下载后仍再次核对非 active。身份判断不读取或依赖 token。

取消勾选后保留原来的非 active 要求；目标仍 active 则中止，提示手动保存并切换。备份／重置失败、身份不符或结果未知均不 claim、不替换 RV 凭据。备份重置的 native operation_id 仅用于本次调用等待，不持久化或在下一次交接中续查。超时、断线或服务／手机重启后，用户显式重试沿用原目录 active／pending 检查：目标非 active 则继续接管；仍 active 且勾选备份重置才重新提交，pending 则停止。当前调用失败不自动重发，旧版本遗留的 takeover-reset 回执不再读取。

明确交接以手机此次交付的凭据为准：覆盖 RV 原有 access token、refresh token、scope、到期元数据和请求上下文。state、凭据、TokenSource::Rv 与旧接管归属在同一 SQLite 保存事务完成；失败保留原凭据与来源。成功后允许 RV 刷新，但不立即强制刷新。启用中的 Token 等待任务随新凭据唤醒，用户已停止的任务与 cron 保持原样。

打开已有备份列表使用本地目录缓存，不重新请求手机或下载 state；首次无缓存或用户点击刷新才读取手机目录。目录预检相同内容时零写入，不更新时间戳、不发变更事件；有差异只更新变化的目录关联，不全删重建。IDFV 使用批量查询查重，首次发现也只保存目录信息，不自动读取 state/凭据，不选择代理或创建任务。已有账号的 state、凭据、来源和任务不变。缺少 state 也不触发补齐；只有明确交给 RV 才从关联手机读取最新完整 state，保存成功后后台创建缺少的停止任务。

## 交接入口

商品面板仅保留双向交接，手机备份行菜单同步入口同样移除，不提供「从手机同步账号备份」或「修复状态」。RV 已持有刷新责任时，即使令牌过期或被拒绝，也不能通过接管接口直接采用手机历史备份。需通过明确的 RV→Phone→RV 交接更新完整状态与刷新归属；首次发现手机备份仅登记目录；尚无凭据/state 的目录记录可通过明确交给 RV 完成第一次账号导入。

验证：core 归属／停止／最终令牌导出／重启持久化测试，HTTP2 分块顺序和读回损坏／来源不符测试，原生分块／错误哈希／身份／权限／data 保留测试，GPUI 确认取消保留 RV 与店铺测试。手机4.0-12同内容回写全链路通过，手机接管标记验证使用隔离数据库，未切换真实 RV 账号模式。

## 2026-10-30 真机往返验证

本轮使用现有 RV 数据库（预先 SQLite backup，升级到 schema14），目标为已认证的 iPhone7Plus / iPhone9,2 / iOS15.8.8。手机安装正式4.0-15包并核对上传 SHA；未发布仓库、未构建或安装 RV GUI。

通过生产 SessionHandle / HTTP2 / WorkspaceStore 验证当前环境备份→RV采用完整 token 对→刷新 HTTP200→店铺资料 HTTP200→state/manifest交回手机并读回校验→Shadow UI 恢复→Vinted 登录资料仍为 michelley299→保存手机最新备份→交回 RV→再次刷新 HTTP200。两次成功刷新都返回不同 access/refresh 对并保存在现有 SQLite；最后新 access token 查询商品 HTTP200，商品结果落库且手动同步未修改 Tasks。未重放旧 refresh token 来试探失效，也不能据此声称 token 永久有效。

非 active 验证：Shadow 当前为另一 IDFV 时，读取目标 C148FA97…F420 自己的 state 并采用其 token 对，通过指纹比较确认没有使用 active 环境凭据。Shadow 不允许恢复当前 IDFV；切换环境时明确关闭先保存当前数据，避免 live 旧凭据覆盖刚由 RV 回写的备份。未修改 Shadow 代码。

本轮修复两个生产问题：交给手机成功后原子切换 TokenSource::Phone，避免仅改变旧 execution；RV采用手机备份最外层用 BEGIN IMMEDIATE，避免手机自动 token 写入与先读后写事务竞争产生 database is locked。回归246项、rv-app类型检查通过。最终目标来源与 execution 均为 RV，手机 Vinted 已停止，任务保持停止；最新轮换凭据只由 RV 使用。历史备份仍存在，不能宣称物理上没有旧 token 副本。

## 现行接口边界

2026-10-30 4.0-15 真机 `/api/app-state/list` 完成结果为 `bundle_id`、`format=ShadowAppState2`、`backups`，没有 `current_backup_id` 或 `restore_pending`。交给 RV 不应先要求这些字段。4.0-16 新增独立 `current_idfv`，直接读取 Shadow 当前配置，不依赖 token；明确没有身份时为 null，身份格式错误时报错。旧服务缺少此字段时提示更新，不再调用 token 接口。当前手机服务禁用了旧 save／switch 等操作，备份创建和恢复由 Shadow 执行；旧 TVASProtocol／PXAppStateSession 中仍存在的实现不代表当前 HTTP 服务开放了这些能力。

已移除错误的 active 判断、自动 save 调用及以假设响应编写的四项自动备份模拟测试。交给手机的自动关闭保留：只使用现存 stop/result 接口，关闭失败或进程未退出时不回写。保留的五项 HTTP2 测试覆盖关闭确认、失败、进程仍运行、回写顺序及读回校验；这些是模拟测试，不代表本轮真机交接成功。

## 4.0-16 独立身份查询修正

原先使用 `/api/apps/access-token` 判断 active 是错误耦合：手机切换到无 token 的环境后，非 active 目标也被阻止。现已完全移除该依赖，目录独立返回 `current_idfv`；不读取 Keychain。独立审查发现并修复了无效 UUID 被误当作 null 的问题。

已在7Plus安装4.0-16并只读核对：token 接口仍不可用时，目录仍返回与 Shadow 配置一致的当前 IDFV，且与 C65…AB53 不同。两份备份的六个文件哈希未变；本轮没有采用凭据或刷新 token。RV 需运行包含本次修改的新构建，不支持旧服务缺少独立身份字段时静默猜测。


## Shadow ownership

显式交给 RV：先核对非 active，再通过 `claim` 等待 Shadow 确认 owner=rv，随后以 requester=rv 下载最新 state。下载或本地提交失败不自动归还，避免交接结果未知时手机使用旧凭据。

交回手机：RV 现有任务冻结完成后，以 requester=rv 回写 state/manifest 并读回核对，再调用 `release` 等待 owner=phone，最后提交本地交接状态。上传、校验或归还失败不会自动重放。

如果远端归还成功但确认或本地提交丢失，用户显式重试时先查询 ownership；已经归手机则只用 requester=phone 读回并比对待交接 state，匹配后完成本地提交，不重新上传或申请归属。不匹配则保留本地待交接状态并报错。

普通资料同步先查询手机当前 ownership，等待结果后使用对应的 requester=phone|rv 下载 manifest 和 state，全程不申请或归还控制权。列表的旧备份缺少 owner 时显示手机图标；Shadow 会将旧 manifest 归属按 phone 返回。两部分使用同一 requester 和 manifest 的 state SHA，途中归属或备份内容改变则停止并提示重新同步，不切换 requester 重试。本地保存仍保护 RV 当前凭据，Token Source 则在同一事务中按该备份 ownership 更新：phone 对应所选来源手机，rv 对应 RV；旧 manifest 缺少 owner 按 phone。不额外启用已停止任务；RV 接管继续使用独立读取入口。公共 `write_shadow_backup` 是完整回写并归还操作，调用方须已经取得 RV 归属。


## 丢弃未备份的当前环境（2026-11-10）

恢复选项下新增「丢弃未备份的当前环境」，默认勾选。只有本次勾选恢复且明确勾选丢弃时，发送 `restore(save_current=false)`；否则仍为 `save_current=true`。丢弃前从独立 `current_idfv` 及目录核对当前身份没有对应快照；已有快照、目标相同、目录缺少身份查询字段或 pending 时拒绝，不自动降级。恢复前再次核对；最终是否允许由 Shadow 在目录锁内判定。此操作不删除保存的备份、不拆分为 reset／cleanup，不自动启动 App。

已提交的恢复沿用原 native operation_id 查询，不因改变复选框重发；确认框不再提供修改这次恢复的丢弃选项。取消恢复总选项时丢弃标志也为 false。新增路径不绕过恢复失败的 pending 保护，不把此前的元数据校验失败说成已解决。


## 交接后的统一状态复检（2026-11-10）

手机偏好写入与目录可见性可能存在延迟。两方向使用同一个 recheck_handoff_identity：原生操作成功且结果身份校验通过后，首次先等3秒，最多查询3次，每次间隔3秒（原生完成后约第3、6、9秒），状态符合即继续。交给RV要求目标已非active；交给手机要求当前IDFV等于目标；两边都要求根及条目没有pending/finalization。原生bool及0/1状态均按其实际语义识别，无效标记、身份、目录或读取错误不猜测通过。3次后仍不符报告具体IDFV差异或pending原因。

复检仅重复只读目录查询，不重新备份、重置、恢复、上传或申请归属。未通过不提交本地交接完成，保留原操作回执；重试查询原操作。交给RV在claim前及下载后的非active保护仍保留。HTTP2回归覆盖两方向前两次旧值／第三次收敛、持续不符、首次及后续检查至少相隔3秒、回执重试不重放。此条覆盖之前15秒／250ms／连续两次的等待策略。


## Native file transition timing

RV continues to invoke one Shadow restore operation; current backup, clear and extraction remain inside that operation. The shared Shadow core now adds a three-second stopped-target barrier before capture/non-saving restore, a one-second barrier after verified current backup, a synced clear plus one-second barrier and empty-container recheck before extraction, and a synchronized restore plus one-second barrier before full checksum verification. Process/container authority remains checked during waits; failures retain native pending recovery instead of replaying clear or restore. This change is in Shadow and its vendored source; updating RV alone does not install it on the phone. Host regressions validate ordering, interrupted/restarted waits, late files, unchanged checksums and durable pending recovery. No phone deployment or live restore was performed for this change.


## Pending restore continuation after lost/expired results

A new user-requested handoff retry first observes the saved native restore. A known failed terminal record or machine code operation_unavailable may enter reconciliation; expiry alone never permits replay. RV reads the current catalogue, rejects a pending target belonging to another IDFV, verifies phone ownership and manifest Bundle/IDFV/state SHA against the frozen local handoff version. Only the matching pending source may continue with restore(save_current=false), without uploading, backing up partial live data or changing ownership. A conditional local receipt update checks old native ID, operation, ToPhone mode and frozen SHA before reserving the continuation; its new native operation ID replaces the expired/failed one. A lost submission acknowledgement remains unknown and is not replayed.

If the target is already active with no pending state and the saved source version still matches, RV performs the shared state recheck and completes locally without restoring again. Missing/other pending targets, changed versions and unexpected errors stop safely. Existing current snapshots automatically select save_current=true on a fresh restore even when “discard unbacked current” remains checked; only an unbacked current environment may be discarded.

RV 读取 state 时仅校验整包 SHA256、大小、归档结构及 Bundle／IDFV，不再比较条目中的旧逐文件 SHA256。凭据变更后重新打包统一写入 `stateArchiveInfo.fileChecksums=none` 并移除条目摘要；未变更的归档与清单保持原样。导出时比较实际解包内容与本地凭据快照，避免用旧条目摘要判断是否需要重打包。
