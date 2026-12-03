# 店铺会话与发送队列

消息使用独立原生 GPUI Window，布局参考 `designs/rv-chat-store-conversations-v3.png`。初始内容尺寸沿用原聊天弹层，三栏比例保持不变。左侧店铺，中间当前店铺的会话，右侧消息与单一输入框；店铺、会话不提供搜索。列表、头像、输入与消息气泡使用 GPUI Component，原文与已有译文在同一气泡内显示。未接入翻译服务时按原文发送，不生成模拟译文。

## 模块边界

- `rv-business::chat::repository`：SQLite 查询与业务结果落库，不进行 HTTP。
- `queue`：只保存发送／已读／会话选择意图，不创建或唤醒 Tasks。`sync`：立即异步刷新、发送和已读，复用共享执行器；周期任务作后台同步及消费兜底。
- `workflow`：发送、详情由定时任务或手动异步操作共用，已读消费者仅由会话阅读直接触发；代理等待完成后重新校验任务、接管模式、会话权限和发送正文，再领取队列。
- `vinted`：HTTP 协议、响应解析和客户字段提取；其他 Bundle 可注册独立策略。
- `translation`：预留异步 `TranslationProvider` 接口、输入与结果类型。暂未调用提供商；语言设置仅保存客户沟通语言。
- `rv-app::app::chat`：SQLite DTO 与本地图片展示、草稿、选择和用户意图；不发业务或图片 HTTP。

## 存储

| 表 | 用途 |
| --- | --- |
| chat_conversations | 店铺＋平台会话 ID 唯一，保存会话、未读和商品上下文 |
| chat_messages | 会话＋平台消息 ID 唯一，保存消息和可选原文／译文 |
| chat_customers | 店铺＋平台客户 ID 唯一，昵称、头像、国家、语言及来源、标签、备注 |
| chat_conversation_customers | 会话与客户关联 |
| chat_outbox | 动态发送队列：原文、可选待发译文／语言、可发送时间、当前结果、关联固定任务和平台回执 |
| chat_drafts | 每个会话一个本地草稿 |
| chat_view_state | 每个店铺当前关注会话，固定详情任务优先同步 |
| chat_read_requests | 按会话保存的已读待提交记录 |
| chat_read_targets、chat_read_receipts | 会话未提交／已确认的内容进度，仅用于本地去重，不逐条发 HTTP |
| chat_detail_sync | 已覆盖的会话更新时间及本地拉取时间，用于详情增量选择和公平轮询；不保存任务执行日志 |

客户语言优先采用显式设置，其次平台语言，再按国家提供默认值；手动设置不会被资料更新覆盖。未知国家不猜语言。消息的原文与已有译文会在后续远端同步中保留。

## 执行路径

导入凭据后创建固定店铺任务。收件箱默认每分钟，详情每 15 秒、发送每 2 秒；这些任务沿用店铺 cron 配置和启停。已读不建立定时任务：会话阅读生成待提交记录后立即异步消费，一次 POST 标记整个会话；同一已确认进度再次进入不重复提交，新增未读进度才再次提交。失败保留记录。无队列／无待读取会话时，消费者不占代理、不发 HTTP。会话保持只控制自动刷新 token，不阻止现有 token 的请求；手机接管和 401 拒绝状态由共享 HTTP 管线校验。

发送先在事务中保存 outbox 并删除草稿，再清空输入框。异步消费者按会话顺序消费，拿到有效平台消息 ID 才记为 submitted。会话详情按同一平台 ID 确认并合并；不靠文本相同猜测送达。网络中断、无回执或结果落库未确认标为 unknown，不自动重放。用户核对后可取消该记录；取消未知记录不停止整个店铺发送消费者。确定失败保留记录，不自动重新发送该消息。

图片统一复用 `business-images`，按完整 URL 哈希存储。头像、商品、订单、会话和消息共享缓存；命中不请求，未命中由所属任务通过其捕获的代理下载、验证并原子发布，完成后才提交业务数据。任务中途更换代理会拒绝继续，不能自动换出口。渲染只读本地路径。

本地与测试 HTTP 服务验证覆盖发送队列、任务复用、权限、未知结果、对账、客户隔离和组件布局；未向真实客户发送测试消息。原生组件来源见 `crates/rv-gpui-chat/SOURCE.md`。

实测新版接口的店主使用 `opposite_users.type=member`、`login_name`，商品上下文为 `data.items`／`inventory_item_id`。发送成功返回 201，消息对象位于响应根节点。`legacy_reply` 的正文读取 `data.entity.body`；其外层 UUID 每次读取可能变化，内部 entity ID 才是稳定的平台消息标识。发送的 `reply_plain.data.id` 与该 entity ID 对齐，RV 使用同一 `reply:<平台ID>` 保存与对账，避免重复拉取产生重复消息；不按相同正文猜测已送达。

## 只读通知

消息窗口沿用店铺／列表／详情三栏，中栏以「会话 / 通知」Tab 切换。
通知按店铺隔离，列表显示正文摘要、平台时间和平台未读标记；右栏显示完整正文、备注及接口提供的商品／订单标识、本地缓存图片。每家店铺分别记住选中的通知，会话和草稿继续保留。

通知由固定 `notification_list` 任务（kind=`notifications`，默认每五分钟）通过店铺绑定代理读取 `GET https://api.vinted.com/inbox-notifications/v1/notifications?page=N&per_page=20`，收齐分页、缓存图片后原子 upsert 到 SQLite `vinted_notifications`。既有 `notification_stats` 仍为聊天未读统计，不能当作通知列表或通知未读数。新任务沿用会话保持、基础资料前置和 RV／手机归属约束；打开页面、切换 Tab／店铺、选择通知只读本地，不提交拉取、已读回执或写操作。

通知标题缺失时用正文首行；HTML 转为惰性纯文本，未知类型保留原始字段并可读展示，不按类型过滤通知。平台未提供时间／已读状态时保留未知，不推算。通知与会话数字角标分别使用专用接口的未读数，不数本地记录；打开通知不修改平台或本地已读状态，不提供回复、订单操作或链接跳转。空列表沿用 Empty 图标；通知页提供显式刷新图标，调用共享异步执行器，不创建 Tasks；loading 与错误反馈沿用原生按钮和统一 Notify。打开/选择通知仍只读本地，不发送已读回执。

## 后台未读消息提示

店铺侧栏及会话页签的未读数字来自 `GET https://api.vinted.com/messaging/main/users/unread_count` 的 `unread_count`，以 `unread_count` 保存到店铺 metadata。通知数量读取 `GET https://api.vinted.com/inbox-notifications/v1/notifications/unread_count` 的 `count`，随原通知任务保存为 `notification_unread_count`。接口未提供数量时保留未知，不默认 0；不按本地会话／通知行数推算，也不根据已读操作在本地加减。

未读消息查询复用既有 `notification_stats` 后台任务（task_key=`notifications`）；新建任务默认每十分钟查询（`0 */10 * * * *`），已有店铺保留用户原 cron 和启停。定时收件箱同步不提前触发查询；用户手动刷新会话或显式标记已读后，直接异步查询该接口更新数量。调度和结果落库均不依赖聊天窗口打开，主窗口收到任务变更即读取最新店铺计数。

顶部消息入口仅在某店铺接口未读数大于 0 时显示红点，悬停分别显示店铺与接口数量，不合计多个店铺的数字。通知未读数不触发这个新消息红点。仍遵守 RV／手机接管和任务启停，未读查询不刷新令牌、不自行启用停止的任务。2026-10-28 两个计数接口均已只读实测 HTTP 200。

接口确认：2026-10-28 从当前手机 Vinted 二进制确认路径，复用账号与绑定代理只读实测返回 HTTP 200，`notifications=[]`，分页为 `current_page/per_page/total_entries/total_pages`。当前账号无通知；非空通知正文、跨店铺隔离和重复同步由离线样例验证，不声称已有真实非空通知的手机对照。

## 发送图片

会话输入区的「发送图片」按钮选择一个本地文件，预览完整图片并明确显示接收人，确认后才加入队列。图片单独发送，保留文字草稿，不附带文字；取消或切换店铺／会话／通知页不会误发到其它目标。手机接管、只读或不允许回复时禁用。

`chat::images::prepare` 处理 EXIF 方向，保留比例、不裁切、不放大小图，长边最多 1600 像素，编码为 JPEG。源文件最大 8 MB，透明区域转白。确认时将图片内容保存到 SQLite `chat_outbox_images`，与空正文的 `chat_outbox` 行在同一个事务入库，删除或移动原文件不影响发送。待发预览读取 SQLite 图片快照；已接收／确认的消息图片由任务下载到共用 `business-images`，以完整图片适配气泡显示。

图片与文字复用同一待发箱及队列顺序，确认入库后立即触发异步消费者，不等待固定 `chat_send` 任务；定时任务仅兜底。领取后通过同一店铺绑定代理与租约：

1. `POST https://www.vinted.com/api/v2/photos`，multipart `photo[type]=user_msg`，图片字段 `photo[file]`，取成功回执的 `temp_uuid`。
2. `POST https://api.vinted.com/messaging/main/conversations/{uuid}/replies`，JSON 为 `{"content":"","photo_temp_uuids":["上传引用"],"is_personal_data_sharing_check_skipped":false}`。
3. 成功根回执 `reply_plain.data.id` 与回读 `legacy_reply.data.entity.id` 使用相同 `reply:<id>` 对账。图片位于 `data.entity.photos`；会话摘要显示 `[图片]`，消息正文保持为空。确认对账后删除 outbox，图片快照随外键级联清理。

任一步网络中断、上传引用或发送回执不完整时，不自动重发；使用已有 unknown／取消核对流程。claim 同时核对图片快照，避免代理等待期间队列变化后发送旧内容。

2026-10-28 已获授权向既有测试店主发送一张 [雏菊图](assets/chat-daisy.png)：上传 HTTP 200、消息 HTTP 201，回读确认为同一消息 ID、空正文、一张照片。未回复店主提问，未重复发送。协议实际验证通过；新增 GPUI 入口仍按约定只做类型和样式检查，未构建或部署。


## 手动操作与 Session

会话列表和消息详情各有刷新按钮，选择会话也立即异步获取详情。文字/图片先进入持久化待发箱，再按会话串行消费；重复触发不重复领取，不自动重放 unknown/submitted。没有 task_id 的手动 sending 在 90 秒窗口内不会被恢复流程误判为中断。标记已读只处理选定会话，401 时保留待读意图。

手动刷新、发送和已读不创建或修改 Tasks，结果落库后通过 EventBus 刷新 UI，错误使用统一 Notify。Session ID 在明文 SQLite 表按店铺及 access token 摘要保存，同一 token 的所有操作和重启共用一个随机 UUID v4；凭据 token 仍保持加密。

## 独立消息窗口

入口复用单个原生窗口，已打开时激活并按需切换店铺，不改变主窗口当前弹层。标题栏、关闭及拖动使用 GPUI Component TitleBar，支持 Cmd+W。窗口自己的 Root 渲染图片确认弹窗和 Notify，主窗口不再绘制 Chat Modal。

聊天控制器与 EventBus 订阅继续共享，不新建任务调度器；输入框在聊天窗口中创建并只绑定一个输入订阅，关闭后清理句柄及图片选择忙状态，重开从持久草稿恢复。迟到的旧窗口回调按窗口标识隔离。已添加窗口复用、关闭重开、草稿恢复的 GPUI 回归用例；按项目约定仅执行类型和样式检查，不构建/运行 GUI 或部署。

聊天窗口三栏由 GPUI Component DockArea / DockLayout 原生管理，店铺、会话/通知、消息面板持有同窗口的 Dock 状态，分隔线可拖动调整宽度。关闭重开创建新 Dock 实体，复用已有聊天控制器与消息数据。

消息滚动使用官方 MessageScroller / MessageScrollerState 的兼容移植，与 Message / Bubble 同置 rv-gpui-chat，来源与兼容差异见 SOURCE.md。依赖锁定不变；支持虚拟列表、尾部跟随、滚动条与回到最新消息。同步按消息 ID 的共同前缀/后缀更新实际变更区间，内容变化重新测量，避免上翻后被同步拉回首条。

消息原文、译文、时间、名称、商品上下文及通知内容用原生 TextView 开启 selectable 和纯文本复制。字面标点转义，换行/空白以字符实体交给 Markdown 文本解析，不将客户输入作为 HTML；多行/连续空行/开头换行/实体字面值有原生选中复制回归。

列表与头部名称、预览、时间及商品摘要使用普通文字；仅消息正文使用可选择的 TextView。会话/通知 Tab 仅显示图标，不加 Tooltip，刷新与 Tab 同行并贴中栏顶边。

打开消息窗口、选择店铺/会话及切换 Tab 仅读取 SQLite，不触发 HTTP；会话刷新只同步 Inbox，消息刷新只同步当前 Thread。系统通知使用 portal entity ID，legacy_action 在完整分页详情成功后替换本次快照。chat_schema v3 按真实 portal entity ID 归并历史重复行；普通消息不按内容去重。待发消息使用本地 outbox ID，取得平台回执后按平台 ID 双顺序对账并保留本地 ID 与原文/译文。

会话可见且本地消息加载成功后，异步登记 chat_read_requests（同会话幂等），由既有 chat_read 周期任务提交；成功后唤醒服务端未读统计。无需手动标记已读菜单。凭据暂不可用仍可登记本地已读意图，不会启用用户停止的任务。系统事件使用 App 头像与真实 subtitle 正文，尺寸与其它消息一致。

会话阅读意图与本地 unread=false 在同一 SQLite 事务提交；界面立即去掉未读状态。待提交期间旧 Inbox 不覆盖本地已读状态，新消息仍可显示未读；店铺未读总数保持使用接口返回值。

## 聊天列表商品预览与排序

店铺列表优先显示最近拉取且未删除商品的本地缓存图片；没有缓存图片时使用既有店铺头像。商品图沿用原生 Avatar 默认尺寸和圆形裁剪，后台复用头像缓存生成正方形缩略图，避免长方形原图在 contain 模式下露出裁剪区域，原始商品图片不变。会话列表保留买家头像，第二行仅显示关联商品标题和价格，不显示消息摘要。未读数量使用原生 Badge，位于图片／头像左上方；平台只提供会话未读布尔值时显示圆点。

店铺排序：有会话的按最近会话时间倒序；没有会话但有未删除商品的按本地商品拉取时间倒序；其余放最后。同时间按店铺名称及 ID 稳定排序，未读数量不影响顺序。商品预览批量从本地读取，查询选取预览前剔除 `_rv_deleted` 商品，不在渲染中查询或发请求。


### 成交系统消息与面单

Vinted `legacy_action` 使用原生 GroupBox 显示服务器标题及纯文本正文，保留商品鉴定说明；`sale/success` 显示成交状态图标。只有服务器提供 `get_shipping_label` 或 `download_shipping_label` 时显示面单操作。隐藏消息不提供操作。

点击先在对应店铺代理下刷新会话并核对订单和消息，再以真实 `shipment_id` 调用 `GET /api/v2/shipments/{shipmentId}/label_url`（26.40 原客户端 builder 0x1898b8）。不能把 order_id / escrow_order_id 当作 shipment_id。下载全程持有同一代理租约，文档请求不携带账号 Bearer，复用有界重定向客户端，限制 20 MB 并校验 PDF 签名，成功后使用系统保存窗口。加载时禁止重复点击，取消保存不报成功。

聊天「获取面单」现在先刷新同一店铺的会话及 `GET /api/v2/transactions/{orderId}`，从真实 `transaction.shipment.id` 读取物流ID；订单身份必须与会话一致。已生成（220/230/250）直接下载 PDF；生成中（200）或本地结果未知只读核对，不重复申请。历史只读下载接口仍支持消息结构化 shipment_id 或已验证的 drop_off_point_map 链接，绝不用 order_id 代替 shipment_id。

未生成时读取 `GET /api/v2/shipments/{shipmentId}/label_options?drop_off_rewrite=true` 和 `GET https://api.vinted.com/shipping-estimation/external/shipping_orders/{shipping_order_id}/shipping_profile`。使用原生紧凑 Dialog：缺地址才显示法国地址表单及显式随机生成图标，缺必需电话才显示电话；字段可手动修改。本笔面单的 shipping_profile 已有完整地址时显示复用提示，确认按钮才进入写流程。只申请服务器明确提供、无需预约的 printable PDF，优先点寄；不代选预约日期或上门取件。

确认后按原App字段调用网关 `POST /shipping-estimation/external/shipping_address`（必需的 shipping_order_id、address_form）；必要时 `PUT /shipping-estimation/external/shipping_phone_number`（字符串 shipping_order_id、shipping_phone_number、save_for_later=false，仅用于本笔面单）。shipping_order_id 仅从当前 `label_options.shipping_order_id` 读取；电话接口要求字符串，不能把接口返回的数字直接作为JSON数字提交，也不能拿 escrow/order/shipment ID 顶替。缺少该ID时不读取或修改默认地址，也不提交地址或电话。不能用账户默认发货地址或账单地址的完整性代替本笔面单资料。回读地址及电话与确认内容一致、服务器确认资料完整后，`PUT /api/v2/transactions/{orderId}/shipment/order`，提交 seller_address_id、printable 和服务器支持的 drop_off_type。Vinted 网关及订单/PDF访问继续走该店铺同一代理租约和共享Token前检，地址生成服务独立直连。

同一店铺的地址准备/写入/面单请求按账号串行；chat_shipping_orders 以会话+订单持久化单次申请预约，不存地址或Token。明确未发送、4xx拒绝或平台210生成失败进入failed，允许再次明确获取；超时/5xx/断流保留unknown，后续只GET。申请后按1/2/4/8/15秒间隔只读核对，仍未完成显示待确认，下次获取续查。关闭聊天窗口也清理对应忙状态。新鲜会话快照绑定原SQLite会话主键，再持久化面单预约，不能用解析器临时生成的ID写外键。`shipping_instructions` 不是 PDF URL 接口。

`legacy_status` 为原客户端 StatusMessage（entity 仅含 title、subtitle、template），无业务实体 ID。使用会话快照中的平台 wrapper ID，完整分页成功后与 legacy_action 一起替换过期快照；正文保留纯文本标题和说明，不将状态显示项作为会话最新普通消息预览。普通回复和出价继续使用其业务实体 ID 对账。

面单下载前刷新会话时，系统显示项的 wrapper ID 可以变化；允许按相同订单、shipment_id 和事件类型核对同一面单，不再仅以 wrapper UUID 判断消息是否已变化。


### 法国地址生成服务接口

后台入口为 `rv_business::chat::shipping::address_generator::generate_france()`，复用业务异步执行器，直连 `POST https://www.meiguodizhi.com/api/v1/dz`，固定 JSON 正文为 `{"city":"","path":"/fr-address","method":"refresh"}`。请求按用户成功的 `curl -d` 使用 `application/x-www-form-urlencoded` Content-Type，正文仍是上述原始 JSON。不走店铺或环境代理（显式 `no_proxy`），不传店铺 Token、Cookie 或设备身份，不自动重试或跟随重定向。连接超时5秒，总请求预算20秒，响应上限256 KiB。

按已核实的 `status: ok` / `address` 返回结构解析为 `FranceAddress`：`Full_Name`→姓名、`Address`→第一行地址、`City`→城市、`Zip_Code`→邮编、`State`→地区、`Telephone`→电话，国家固定 `FR`。姓名、地址、城市必须非空，邮编须为5位ASCII数字；地区及电话空值归为空。不保留银行卡、密码等无关字段，不落库、不记录响应正文。格式检查不代表真实地址可投递。

超时、网络错误、HTTP拒绝、超限、无效JSON、非成功业务状态及地址缺失分别返回错误。2026-11-12 使用用户给出的 curl 请求加 `--noproxy '*'` 本机直连实测 HTTP 200、`status: ok`；此前403不代表当前直连仍不可用。本地测试覆盖固定请求、响应字段解析、失败状态、重定向及非法地址。生成服务已接入聊天面单地址表单的随机生成按钮；生成只填草稿，用户确认后才提交 Vinted。


## 出价网络失败与结果核对

出价写请求保留传输层分类：构建/本地凭据检查失败、连接未建立（含连接超时）归为未发送，记为 failed 后恢复操作按钮；请求发送后的超时、断流、无效回执仍归 unknown，不自动重发。HTTP 明确拒绝继续使用原失败规则。记录完成写入校验本次 running 状态、动作及开始时间，迟到回执不能覆盖后续操作。

出价结果不明时，在后台按同一数据库／店铺／会话／报价合并为一次自动核对，计划在0、2、10、95秒进行有界只读复查。打开旧会话也会续查，即使普通消息缓存仍在30分钟有效期内。处理中显示普通处理状态，不弹出核对通知、不提供用户核对按钮。

核对使用同店铺代理和最新Thread，按原消息业务ID、offer_request_id、transaction_id检查；平台已接受、拒绝或原报价明确非current时更新卡片。原接受/驳回超过90秒、平台仍同价币/current待处理并允许卖家操作时，CAS解除本地占用，恢复操作按钮；这不会自动重发接受/拒绝。读取失败、身份不符或时间未到不解除；有界核对仍失败时保留待确认，下一次进入/刷新会话可续查，120秒冷却避免反复触发。还价不能仅凭原请求待处理就判断未产生新报价。

## 发送前等待有效访问令牌

请求前检查已存expires_at，缺失时检查JWT exp；未知到期时间不猜测。RV来源已过期/失效的凭据按店铺合并异步更新：已启用的会话保持复用原队列，否则按需直接复用原刷新管线，不创建或启用Tasks。刷新操作独立单飞，普通业务继续串行，允许刷新解除运行中分页任务的凭据等待。更新后重建Authorization及Token绑定的X-Session-Id，再发送尚未提交的业务请求。

凭据更新通过WorkspaceChanged异步通知唤醒；跨进程SQLite更新有只读检查兜底。等待共用45秒预算，更新失败按当前Token对合并：明确连接未建立可短暂冷却后重试；按需刷新结果未知时，同一Token对不再自动重复刷新，须凭据变更后再继续。手动操作统一通过 `auth_gate::admit`：Phone 来源先由现有 HTTP/2 控制连接读取目标 active 环境的 access token，并等待身份校验及 SQLite 保存完成；即使旧缓存未到期也要读取。读取失败、来源变化或超时不回退旧缓存，成功后业务请求使用更新后的 Authorization 和 Token 绑定 Session。后台任务仍按原策略处理过期/失效凭据，不新增逐请求手机读取。无法从本地判断到期的Token仍保留真实401回执判定及共享拒绝状态。


上述 Vinted 地址提交和面单申请的写入链路以原App26.40.0静态分析及公开实现对照接入，使用本地规则/请求夹具测试；初始接入未对真实订单写入。后续用户要求直接接口测试，yhzdp 实测地址及电话提交成功，面单申请返回HTTP400：要求先激活Vinted钱包，尚未生成PDF；不能把这次接口拒绝记成下载成功。参考：[Velo shipping.ts](https://github.com/Aidan-Kay/Velo/blob/0d07628345b5d7b7975a576c0d7504932b8ddf14/src/main/vinted/shipping.ts)、[FillSell gateway/label flow](https://github.com/Nelsonchatnoir/fill-sell/blob/main/chrome-extension/messagerie.js)。


### 发货字段错误处理

地址、电话与面单接口保留 `errors[].field` 与 `errors[].value` 的服务器验证信息（有界、凭据脱敏），不再只显示通用 `99 · Sorry, there are some errors`。地址生成服务返回的5位数字不保证是有效法国邮编，Vinted仍可能拒绝邮编或姓名。提交失败时保持表单和输入，显示原生 Alert，解除忙状态，可直接修改再提交。平台钱包未激活等前置条件的拒绝也保留具体原因，不自动激活钱包或重发申请。


2026-11-12 用户更正：接入范围是订单面单填写，禁止走不带 shipping_order_id 的默认地址设置路径。资料从本单 shipping_profile 读取；该ID取自 label_options，所有地址/电话写请求都必须带上。测试订单已由用户完成提交，此后仅做接口对接及本地测试，不再对该订单重复提交或申请面单。
