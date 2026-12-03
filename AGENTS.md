# RV 开发约定

同时遵守父目录的 AGENTS.md。

## 新版数据存储

- 设备配置、业务对象和新增元数据使用本地 SQLite 表结构。
- 不读取、迁移或兼容旧版设备配置记录；不维护 JSON 与 SQLite 双存储。
- 设备使用本地 `id` 作主键。完整真实 GUID 是设备唯一识别字段，不在 UI 显示，不使用 IP 或生成的 UUID 冒充真实 GUID。
- ZXTouch 需要补充真实设备 GUID 的返回；接口补齐前留空，不用 `identifierForVendor` 替代。IDFV 属于虚拟 App 在设备上的身份，同设备同 Bundle 的不同虚拟 App 也可以不同。
- 虚拟 App 的主键直接使用真实 IDFV，以此去重，不生成替代主键。未获取 IDFV 的备份不自动建卡片。IDFV 是 App 环境、备份业务身份和 Vinted 店铺共同使用的唯一实体标识；同一 IDFV 的多个快照不产生多个店铺。
- 虚拟 App 只来源于真机 ZXTouch App 备份的业务化，不提供文件导入或手工创建功能。空白基线不作为店铺。
- 业务对象采用统一表结构，包含多标签和文本备注。业务特色信息保存为文本，并纳入全文检索。
- 用户已明确确认所有数据使用 SQLite，包括 VNC 密码和锁屏密码。此确认覆盖父目录的旧密码文件约定；密码继续本地加密，不使用系统钥匙串，不读取或迁移旧密码文件。

## VNC 与 ZXTouch 的协议边界

- 正常 VNC 的画面、鼠标、键盘远程控制继续保留，不因 ZXTouch 改造而移除或禁用。
- 所有属于 ZXTouch 模块的调用（含 OCR、触摸、Apple/App-state 及 Photos 弹窗自动确认）统一走已认证 HTTP/2。禁止借用 VNC 输入、VNC 扩展请求或旧 ZXTouch TCP 协议作为测试替代或失败回退。
- Photos 文件传输现有流程与新增 ZXTouch 弹窗识别/确认分别核查；确认弹窗只能为已有的显式删除服务，不另发删除请求。
- 可以共用手机原生 HID/截图实现；共用原生实现不等于共用 VNC 传输路径。HTTP/2 请求成功不等于触摸生效，应验证实际界面/原操作结果。

## 模块与策略

- 按模块和插件组织实现；存储、业务逻辑、通用 UI、个性化 UI 分离。
- 根据 App Bundle ID 注册和选择策略。通用卡片容器负责共有字段与操作；各 App 策略负责业务内容与动作。
- 不在通用 UI 中堆积按 Bundle ID 判断的业务分支。
- 普通 App 的环境/备份和 Vinted 的店铺采用各自策略；店铺身份不等同于某份备份，也不绑定死在某台手机上。
- 未接入的业务请求不得以模拟状态展示为实际结果。

## UI 图标约定

- 统一使用现有 GPUI Component 的 `Icon` / `IconName`（Lucide SVG 图标库）；通用操作和状态优先使用库内图标。
- 库内缺少所需图标时，复用项目 `FunctionIcon` 注册机制和 `assets/icons/` 中的 Lucide SVG，保留 `LUCIDE-LICENSE`。不新增另一套图标库。
- 不使用文字字符、emoji、手绘图形或 Imagegen 位图替代已有标准图标；图标颜色、大小遵循现有主题和组件规范。
- 店铺详情浮层不提供进入编辑的入口；名称、标签、备注从首页卡片更多菜单编辑。编辑表单不得混入商品/订单、骨架或业务操作。
- 整个 RV UI 优先且统一使用 GPUI Component 现成组件：确认使用 AlertDialog，模态表单使用 Dialog、页面表单使用 Form/Field，切换使用 TabBar/Tab，数量使用 Badge，标签使用 Tag。没有现成组件可满足的特殊业务区域才自行实现。
- 组件尺寸、内边距、字重、圆角、悬停/选中等效果遵循组件库默认值，不按设计图逐个覆盖，不手写像素高度模拟控件。设计图用于配色和布局，颜色集中到主题配置；VNC 画布、图片和业务容器的布局尺寸不属于控件尺寸。
- 手机在线必须以 ZXTouch 使用该设备 VNC 相同密码认证成功、控制连接有效为准。HTTP 可达、端口开放或返回 401 都不算在线。使用 badge 式状态圆点：在线绿色、离线灰色；不显示状态文字，不使用叉号或插头图标。ZXTouch 密码复用现有 VNC 密码，不引入独立密码，不以 VNC 窗口是否打开作为在线判据。

## 文字层级

- 字号与密度由 `theme::apply` 全局设置，正文约 13px、辅助文字约 11px；复用 GPUI Component 的相对字号与默认控件样式，不在各窗口单独缩放或各自设置 rem。用户要求整体缩小并统一。
- 自定义内容的 label、正文统一使用 `text_sm`；辅助说明、时间与技术元数据使用 `text_xs`。label 使用 `typography::label`，辅助说明使用 `typography::caption`。
- 页面/卡片小标题使用正文大小加 semibold；Dialog 标题使用组件默认效果。不得为同一类 label 分散设置 10/11/12/13px 等任意字号，也不通过父容器的微小字号缩小所有控件。
- 全部应用控件跟随同一 GPUI Component 深/浅主题；仅远程画布保留独立深色背景。页面不得保留自己的 BG/PANEL/TEXT 配色或固定深色 toolbar 色组。`theme::apply` 更新 colors/tokens 后必须同步 Base 主题；圆角、悬停、选中、禁用和焦点沿用组件主题。
- 公共组合位于 `ui.rs`：工具面板、图标按钮、独立 Field、加载/进度、紧凑任务 Dialog 和空状态。一级/二级工具页面共用 `tool_panel`；简单 Button 直接使用默认/primary/ghost/danger，不新增 primary_button 等转发封装。不以设置正常前景色覆盖控件禁用/选中态。
- `python3 scripts/check-ui-style.py` 是 CI 样式检查，禁止页面直接写颜色、字号/字体、固定圆角及控件像素高度/内边距。主题色只在 theme.rs 定义；品牌色经 theme::brand_color 映射。图片、画布和业务布局容器的几何尺寸继续允许。
- 通用 App 卡片图标来自 ZXTouch 的 Bundle ID 图标接口，按 Bundle ID 存入本地 `app-icons` 缓存；同 Bundle 的卡片和控制窗口共用，不能使用业务策略的字母假冒 App 图标。Vinted 以店铺作为最终 virtual App：卡片与详情共用店铺名称及缓存头像，没有头像时使用同一 Vinted App 图标，不再分开显示两套身份／头像。

## 文件传输

- FileTransfer 的 Files / Photos / Safari 使用同级 Tab。Safari 上方像 Photos 相册一样下拉选择实际文件目录，包含存在的 Downloads 和已确认保存 PDF 的 Safari `tmp/QuickLookContent-*` 目录；不显示路径输入、后退、上一级或新建文件夹导航。不能因标准 Downloads 不存在而遗漏用户确认的实际保存文件。
- 通过当前已认证 ZXTouch HTTP/2 只读查找 LocalStorage AppGroup 及 Safari App 容器元数据，由 RV 解析 plist 并校验身份；文件列表和传输继续复用原有 VNC 文件通道。不写死设备容器 UUID，不把 `/Media/Downloads` 的下载记录数据库当成下载文件夹。
- 下载目录未创建或列表为空时只显示 Empty 图标，不显示长提示或红色错误状态。切换目录时等待目标列表确认，期间禁止对旧目录上传或管理。

## 手机功能面板与自动化

- 手机工具面板的 Apple / App 环境 / 功能为同级 Tab；注册位于功能 Tab 内，沿用 360 宽的公共工具容器和四行 Textarea 统一粘贴资料，不拆成多个输入框。已确认设计为 `docs/designs/rv-function-registration-v2.png`。
- 注册策略位于 `rv-session::automation::vinted`，本机任务由 `functions::registration` 持有，使用当前已认证 HTTP/2 客户端，不每步登录。运行、取消、断线及结果待确认必须明确展示，不能从命令 ACK 宣称注册成功。
- 当前注册覆盖实测法语竖屏表单提交、邮箱取码与验证码提交，到添加手机号页面停止；不能宣称完整注册成功。不得在未验证页面上猜坐标或自动重试填写/提交。运行期间不要操作真机或其它外部控制客户端。

## 工作流程

- 脱机后台任务在 RV 本机业务策略模块执行，通过 access token 和业务 HTTP 接口完成；不发送到手机，不依赖真机连接、打开 App 或恢复备份。zxtouch 只负责备份、身份与账号资料读取及显式恢复。刷新后的凭据保存在 RV 加密 SQLite，不能改写原始备份。

- 以 `docs/designs/rv-home-v4.png` 和 `docs/designs/rv-home.md` 为已确认界面依据。
- 对影响数据模型、业务行为或范围的疑问及时询问用户。
- 编码阶段不构建 rv-app，也不打包应用；可做 Rust 类型检查和必要模块测试。
- 保留有意义的测试，不额外生成测试报告。

## 脱机凭据与代理

- 手机原始 plist/备份保留在手机；RV 从已认证、Bundle+IDFV 校验的 profile 通道读取业务凭据。access_token、refresh_token、expires_at 和 credentials 额外字段保存在加密 SQLite，不放入卡片元数据、全文索引、任务结果或日志。历史备份不能覆盖 RV 已刷新的凭据。
- SOCKS5 代理配置及 IDFV 绑定保存在 SQLite，用户名、密码和连接配置加密。每个 IDFV 固定选择一个代理，不因等待或故障改出口。所有 Vinted 查询、令牌刷新、聊天和图片网络请求必须使用该虚拟 App 绑定的代理；未绑定时返回错误，禁止直连或自动选取其它代理。图片缓存命中不触发网络请求。
- 请求期间占用代理：共享模式允许不同 IDFV 并发；排他模式下其他 IDFV 等待，同 IDFV 可重入；请求序列完成、失败或取消都释放占用，空闲不占用。HTTP 连接池存活不代表代理仍被占用。等待不计入业务请求超时，也不提前创建 running 任务。
- 需要稳定出口的任务使用 `rv-business::proxy::ProxyManager` 的托管租约，调用方传独立任务 owner；同任务重入共用准备结果，不用 IDFV 冒充任务 owner。托管租约与普通业务共用同一 Gate，换 IP 和整个任务期间排他占用；内层更严格但不满足的策略直接失败，不重换外层 IP。详见 `docs/proxy-exit-leases.md`。
- 换 IP URL/IP 查询 URL 只在代理设置中维护并加密保存；保存不请求。历史池是同一 SQLite 内全出口共享的 `proxy_ip_history`，IPv4 唯一约束原子去重，失败或释放租约不删除已见历史。注册页不承担 IP 管理。
- 商品、订单、聊天和首次图片下载按对应 IDFV 的同一代理执行；图片缓存命中不触发网络请求。代理管理使用 GPUI Component 默认表单/按钮，App 编辑选择绑定。

## 设置页面

- 已确认设置布局参照 `docs/designs/rv-settings-v1.png`：主窗口全页设置，左侧分类导航与返回主界面，右侧内容；不再用设置 Dialog 或顶栏 Tabs。
- 设置主布局使用 GPUI Component `setting::{Settings, SettingPage, SettingGroup, SettingItem}`；左侧保留通用、代理和 Apple ID 菜单，不显示搜索设置；内容页不重复显示通用/代理标题栏。返回主界面按钮放在窗口 TitleBar 中，不另占设置内容高度。表单控件继续使用库内 GroupBox、Form/Field、Select、Input、Switch、Button，保留默认控件尺寸和样式；设置页面的背景、边框和控件颜色遵循 RV 主题调色板。
- 切换设置分类后转移焦点，返回主界面保留设备选择、筛选与折叠状态；设置页的快捷键不能操作隐藏的手机列表或创建 VNC 连接。


## Apple ID 账户资料与改密（2026-10-27）

- 设置 Apple ID 分类使用 gpui_component 的 DataTable，读取 apple_accounts SQLite 表，支持元数据搜索、刷新和密码显隐；不把界面模拟数据作为实际账户。
- 当前密码、首次原密码与待用新密码分别保存；用户已明确要求 Apple ID 密码明文，VNC/锁屏密码仍按原有本地加密配置读取。
- 手动「修改密码」放在 Apple 工具面板，与首次登录自动改密共用候选先落盘和原生 changePassword 接口。手动操作不强制登录 App Store，不切换不同媒体账号；设备关联为可空非唯一弱关联。
- 隔离 HTTP2 真机改密及随后正式 Wi-Fi6000 退出/新密码登录已通过；不能将这些结果说成运行中的旧 RV GUI 已包含新界面或手机 daemon 已更新。详见 docs/apple-accounts.md。

## 任务与业务 UI 边界（2026-10-27）

- 所有 Vinted 接口拉取、落库与图片下载归业务 tasks 执行器；页面只提交任务指令、读取 SQLite 和本地图片缓存，不按打开页面触发拉取。
- state 导入时确认凭据；缺失则报告导入错误，不创建接口任务。凭据齐全后创建周期任务；基础资料仅由用户手动刷新，不创建 session/profile 任务，其他任务不依赖基础资料，并允许按店铺修改 cron／启动／停止；未关联代理时 tasks 等待，用户编辑虚拟 App 关联代理后继续。
- 店铺数据 UI 和业务表不承载任务执行状态、进度、上次同步信息；店铺独立「任务配置」Tab 仅配置 cron 与启停，执行日志仍在设置任务列表；空业务数据展示空状态。任务的时间、结果、错误只保存在 tasks，通过设置中的任务列表管理。
- 删除旧业务定时开关和独立内存调度，不做旧功能／旧数据迁移兼容。不增加执行明细表。详见 docs/tasks.md。

- 图片下载是对应拉取任务的必要步骤（基础资料头像、商品／订单／消息图片），磁盘已有就复用；不建立图片任务或图片 cron。成功提交业务数据前完成需要的缓存。
- 店铺任务配置采用 GPUI Component 默认横向 Form/Field、Input、Button、TabBar；只组合紧凑布局，不照设计图覆盖控件高度、圆角和内边距，不重复展示表头与说明段落。

- 店铺信息集中在同一紧凑 header，国家／评分／评价／商品数用图标加数值，说明放 tooltip。右侧以 Shield／Refresh 图标和本地日期展示 Access Token／Refresh Token 过期时间，完整说明放 tooltip；UI 只持有时间投影，不持有或显示 Token。过期时间来自服务器字段或 JWT exp（仅展示，不验证有效性），无依据显示未知，不给 opaque Token 推算默认期限。

- 商品／订单 Tab 使用库内 icon + label；任务名称与 cron 统一正文常规字重，编辑／启停等操作为带 tooltip 的图标按钮。执行列表入口放任务工具栏右上角，不在底部保留文字按钮。数据内容区填满剩余高度，Spinner、Empty 在该区域水平／垂直居中，Tab 固定在顶部，列表自身滚动。

- 空数据／空任务仅显示 `ui::empty_icon`（Inbox），在数据视口水平／垂直居中，不输出“暂无数据／暂无任务”文字。GPUI Component Tab 的 `icon()` 为纯图标模式；需要图标和文字时用 `prefix(Icon)` + `label`，商品／订单／任务配置三项保持一致，任务配置使用 Settings2。

- 已确认店铺布局参考 docs/designs/rv-shop-task-config-v3.png，沿用默认组件。Header 第一行昵称＋横排查询资料／消息／未读／刷新令牌／读取账号／关闭图标按钮；第二行左侧统计，右侧一个凭据图标＋caption字号的 `Access 时间 | Refresh 时间`。日期为被动文本，不使用 Button 的字号和内边距；完整类型／日期放 Tooltip。多备份时仅读取按钮使用来源选择菜单。

- 店铺操作使用「刷新资料」（通过 Vinted 更新店铺业务数据）与「同步账号备份」（通过手机读取 state／凭据／设备信息）区分来源；移除所有手动刷新令牌的 UI 操作入口，执行列表中的 refresh 记录仅供查看。凭据图标按 Access Token 期限使用现有 success／danger／muted 主题状态色，不把到期时间当作服务端接受认证的证明。

- 店铺手动「同步账号备份」（含多来源选择后）先弹出 GPUI Component AlertDialog，明确会更新本地 state／设备请求参数，令牌不同则保留 RV 当前凭据，且不会写回手机；只有确认后才读取，取消不触发同步。首次自动导入缺失 state 的流程维持原有行为。

- 虚拟卡片底部展示「手机名称 · 备份标题」，多来源悬停列出全部，右侧 Info 图标打开 GPUI Component 只读备份详情 Dialog；详情从 SQLite 读取来源手机、备份标题／时间、App 版本／构建、备注和备份标识，不触发手机请求。Vinted 无昵称时展示 Vinted，备份标题不作为店铺昵称；账号配置仅编辑标签、备注和关联代理，不编辑名称或改写 app.title。

- 卡片主体打开详情，收藏／更多操作独立响应；菜单按当前状态显示置顶／取消置顶、归档／取消归档。卡片没有商品时省略预览，不显示“暂无数据”。评分、数量、凭据等只读信息用图标＋文本＋Tooltip，不用无动作 Button。卡片与详情共用 Token 到期规则及主题色，卡片可见关联代理名称，配置仍在账号编辑。名称排序与任务列表显示店铺昵称，任务列表可按昵称查询。
- 手动从手机同步账号备份的店铺及备份列表入口共用 AlertDialog；只有确认后读取，状态保存后才提示完成。显式同步按钮 loading，失败／断线／窗口关闭清理对应读取窗口的忙状态，迟到回调不清其它窗口发起的读取。删除卡片确认框使用原生 Checkbox「同时删除手机备份」，默认勾选（用户于 2026-11-10 明确要求）；取消勾选才仅删除本地。说明与错误分别使用原生 Alert warning/error。勾选时先检查所有关联来源手机与备份 IDFV，再经已认证 HTTP/2 调用现有 Shadow 删除接口，手机全部成功后才删除本地。断线、未知或失败保留本地与剩余队列，解除忙状态，不自动重发删除。

- 店铺与账号编辑等受管模态关闭／切换时清理该窗口整个 Dialog 栈（含子确认／详情），不只 pop 最上一层，避免 Modal 已清空但旧 builder 留下空白小窗；保留正常子确认取消不关闭店铺的行为。
- 店铺「会话保持」（kind=refresh、task_key=keepalive）仅控制自动刷新 token，新建任务默认 cron `0 M * * * *`（M 为每个任务独立随机选择的 0–59 分钟，保存后固定；已有任务和自定义 cron 不变）；停止它不停止、不阻止其它任务，也不擅自刷新。所有任务统一读取 SQLite 当前凭据；任意受认证接口返回 401 即标记当前 access token 被拒绝，后续依赖该 token 的请求等待新凭据，保留各任务 enabled/cron，不继续用同一 token 请求。换入不同 access token 后清除拒绝标记，经 Credentials EventBus 唤醒等待任务；旧请求迟到的 401 不影响新 token，同 token 元数据保存不能清除拒绝状态。新 token 仅表示可尝试，不以 JWT 到期时间猜测服务端有效性。

- 「交给手机」仅回写所选手机相同 Bundle／IDFV 的备份 `state.tar.zst` 与匹配 manifest，用户明确不改 Shadow、不恢复 live Keychain／偏好、不启动 App、不触碰 data.tar.zst。先持久化 app_execution.mode=to_phone 并取消全部调度／禁用任务，等待已运行任务提交最终凭据后导出；顺序 state→manifest，再读回逐字／SHA／大小校验，通过才持久化 phone。失败或断线保持 to_phone，可显式重试同一冻结版本，不自动恢复 RV 任务。新任务／领取／立即执行／启用均校验执行归属，初始化不重开手机接管任务。
- 卡片与店铺共用 Monitor／Clock／Smartphone 接管图标，说明放 Tooltip；Phone 模式只表示备份已校验且 RV 停止，不声称手机 live 环境已使用新令牌。按钮使用默认 AlertDialog 确认和来源选择，取消不改变模式。
- 「交给 RV」要求用户先在 Shadow 保存所选环境最新备份并切换到其他环境；实际读取前后通过 TrollVNC4.0-16目录的 current_idfv 检查，目标仍 active 或无法确认时不交接。目录身份查询不得依赖 access token，不要求旧 current_backup_id；旧 save／switch 已移除，不得据历史协议或历史文档重新接入自动备份。完整 state 与令牌对、刷新归属原子采用，用户停止的任务不启用，普通同步继续保护 RV 凭据。旧手机服务缺少独立身份字段时明确要求更新，不使用 token 接口代替身份查询。详见 docs/phone-handoff.md。

- Dialog 归属同步必须在 `WindowRoot::render` 构建 `Root::render_dialog_layer` 之前完成，不放在其子 `AddressBookApp::render` 中。WindowRoot 观察 AddressBook 更新以刷新弹层，避免关闭后旧 builder 根据 Modal::None 生成默认空 Dialog 并缓存。回归要检查关闭首帧实际渲染层消失，不能只检查 has_active_dialog=false 或靠第二次 draw 掩盖。

- 手机备份详情使用 GPUI Component DescriptionList / DescriptionItem，只读展示 SQLite 中的来源手机、标题、时间、App 版本、构建、备注和标识，沿用默认控件效果。备份行移除恢复/切换箭头，在原位置显示 Monitor「交给 RV」；仅 Phone 模式且匹配当前接管设备时可执行，RV 模式表示已接管，ToPhone 表示交接未完成。更多菜单不重复放接管入口。app-switch 已注销，原生同名方法明确拒绝；恢复由 Shadow 完成。

- 手机备份面板的工具栏仅保留「刷新备份」，无启动、停止、运行状态、创建基线、环境详情或保存环境按钮。App 环境操作注册仅保留列表与元数据编辑；创建、保存、切换、删除、describe 及旧 profile/sessionSupplement 不再作为备份接口提供。首页删除卡片按确认框 Checkbox 决定是否连带删除手机备份，默认勾选；卡片内部 app-delete 描述符仅供确认流程使用，不重新放回功能菜单，通过现有 /api/app-state/delete 委托 Shadow（requester=rv）。手机备份创建和恢复继续由 Shadow 管理。


## 聊天模块（2026-10-27）

- 已确认设计 docs/designs/rv-chat-store-conversations-v3.png：店铺／会话／消息三栏，店铺与会话均无搜索；记住每家店铺当前会话。单一 Textarea 输入，图标按钮发送。原文与已有译文在同一个消息气泡展示，不增加翻译预览框。
- 优先官方 GPUI Component Message／Bubble／ListItem／Avatar；当前锁定 SDK 没有 Message／Bubble，rv-gpui-chat 隔离回移官方组件，来源及唯一半径兼容调整记录在 SOURCE.md，不升级整套 SDK、不手绘替代气泡。
- UI 只读 SQLite 和统一 business-images 缓存。用户发送先写 chat_outbox，再立即触发异步消费者；手动会话/消息刷新及已读走 chat::sync，不创建或改写 Tasks。固定店铺 tasks 仅负责周期后台同步和兜底消费。图片在业务任务内缓存后才提交消息，不创建图片任务或聊天独立图片缓存。
- chat_customers 按店铺＋平台客户标识隔离，国家与语言分开保存；默认可按国家推导语言，手动设置不被后续资料同步覆盖。翻译目前仅保留 TranslationProvider 接口、双语存储及渲染位置，没有实际翻译服务，当前按原文发送。
- HTTP 使用店铺绑定代理，图片沿用所属任务捕获的代理配置；代理变化则拒绝继续，不切换出口。发送缺少有效回执或网络结果不明时标记 unknown，禁止自动重发，用户可核对后取消待发记录。会话详情按平台消息 ID 对账，不按相同文本猜测送达。详见 docs/chat.md。


## 代理链与代理设置（2026-10-29）

- 代理设置采用已确认 `docs/designs/rv-proxy-list-detail-chain-v1.png` 的左右布局：左 ListItem，右单条 Form/Field；不自绘控件，不用顶部代理选择下拉替代列表。
- 每个代理配置一次，可选 front_proxy_id 引用已有单代理；最多一个前置，禁止自身、循环及二级前置，被引用记录删除需先解除引用。店铺绑定最终出口。
- 链式代理使用内置 rv-proxy/meow-rs，一个进程共用一个仅监听 loopback 的认证入口，不依赖外部 sing-box。meow 直接依赖 gitssie/meow-rs 固定 Git 提交，禁用代理 TLS/BoringSSL，保留 RV OpenSSL。单代理保持原网络方式。全部业务及 IP 探测使用完整链路，失败不直连。
- Shared 的 PasswordSession 代理按真实 IDFV 生成并复用内存 Session，业务与图片持有同一租约；不改 SQLite 密码模板。空闲且无租约的映射 120 秒后回收。Exclusive 和显式 managed 换 IP 保留原门锁、确认和历史规则。
- 排他开关针对当前记录作为最终出口的任务并发。细节与进程回收见 docs/proxy-chains.md。

- 代理详情「协议」用原生 Select 支持 HTTP / SOCKS5；前置与出口各自使用记录协议，无字段旧记录按 SOCKS5。HTTP 支持通过 CONNECT 访问 HTTPS 目标，不根据端口自动推断、不失败后自动切协议。密码按用户要求明文输入，加密保存。

- X-Session-Id 按 access token 绑定并明文保存在 SQLite app_request_sessions，主键为店铺和 token SHA-256；相同 token 跨任务、重启复用同一小写 UUID v4，token 变化时使用对应的新 Session，不把 Session 放入加密凭据 blob。业务、聊天、头像共用请求头入口。Locale 来自 ISOLocaleDefaultKey，Accept-Language 独立来自 CurrentLanguageCodeDefaultsKey，不从 Locale 推导。

- 店铺 UI 的刷新资料、商品、订单及店铺通知读取走 `shop_sync::synchronize` 共享 Tokio 异步执行器，不创建、认领、重启或修改 Tasks。Tasks 负责定时/延迟/周期调度；手动与定时共用业务及 HTTP 管线。商品/订单页使用原生刷新图标按钮、loading 和统一 Notify；结果提交后经 EventBus 刷新页面。每轮读取在后续 API/图片请求前核对手机交接归属，避免手动操作绕过 Phone 模式。

- 聊天手动操作复用共享异步执行器；文字/图片按会话串行、先保存待发箱、按平台消息 ID 对账，不重放 unknown/submitted。手动 sending 使用 started_at 的 90 秒恢复窗口，不以没有 task_id 判为中断；其 HTTP 执行预算 75 秒。会话与消息刷新按钮各自 loading，错误走统一 Notify；标记已读后查询服务端未读数，不按本地会话计数。

- 店铺头像确认后通过 `avatar::set` 立即异步上传/绑定/回读，不创建 Tasks；原生头像按钮 loading 持续到操作结束，错误统一 Notify。旧头像调度记录仍可执行，复用同一 HTTP 管线。通知页提供显式异步刷新按钮，仅拉取数据，不标记通知已读。

- 消息聊天使用单个独立原生窗口，保持原三栏布局与初始内容尺寸；重复入口激活已存在窗口，不切换主窗口 Modal。聊天窗口自己承载 Root 的 Dialog/Notify 层，输入框与输入订阅归属该窗口，关闭/重开清理按窗口 ID 隔离并恢复持久草稿。复用现有聊天控制器/EventBus，不另起 Tasks 调度器。

- 代理换 IP 统一走 ProxyManager 的 Rotate/NeverSeen 入口，内部按 ProxyRotation 分派 HTTP URL 或密码 Session。密码规则默认 `_session-`，仅替换紧随标记的字母数字串并保留长度，其它参数不变；原子保存后重建含前置的完整连接，再观察出口。旧记录默认 HTTP；与账号 X-Session-Id 无关。保存配置和普通检测不触发换 IP。

- 排他代理的普通业务入口按真实 virtual App IDFV 记住最后使用者（进程内、跨任务租约释放保留）：A→A 复用，A→B 换 IP 成功后才发送 B 请求；共享代理不自动换。店铺/聊天/头像/独立图片共用异步入口；任务内部图片复用已捕获链路。HTTP 换 IP 同样清理旧池连接，密码换 IP 沿用核验后的新密码完整链路；失败不发送下一 app 的业务请求、不改变任务开关。

- 会话工具栏 Copy 旁的「粘贴后触摸」为原生图标切换按钮，仅 SessionView 内存状态，默认关闭、不持久化、不放设置。关闭时 Command+V 正常粘贴但不安排后续触摸；开启才使用既有触摸计划。关闭按钮立即取消既有计划并释放已按下的指针。

- 主窗口设备列表在在线状态点旁复用 SessionView 的锁屏/解锁原生按钮，状态来自设备 HTTP 控制推送，不依赖打开 VNC 窗口。未知/离线禁用；密码设置弹窗在主窗口 Root Dialog 层生成前同步，沿用现有密码存储与锁屏流程。
- VNC 密码与锁屏密码统一在 credentials 表的同一设备 ID 记录加密保存；已保存设备的锁屏密码只按稳定 connection_id 获取，不再因 IP/端口编辑失效。无设备 ID 的临时连接仍按端点隔离；修改设备 IP 不清密码或其他设备设置。

## Token 来源（2026-10-29，覆盖早先按接管模式禁止业务请求的约定）

- 业务接口与任务能否请求只看当前凭据，不因 Phone/RV 接管模式限制。备份交接流程仍独立，显式停止的任务保持停止；不能把“获取新 Token”当成启用所有任务。
- app_token_sources 的缺省来源为 RV，存在记录则来源为指定设备（删除来源设备后保留手机来源且 device_id 为 NULL，不回退 RV）。来源为手机时 RV 不调用刷新接口、不消费其 refresh token；手机实时 access token 不改写本地/手机备份或 refresh token。
- 手机 token 通过现有已认证 HTTP/2 `/api/apps/access-token` 读取，返回 Bundle+Shadow 当前 IDFV+access token+过期元数据/必要请求头，不导出 refresh token。保存事务复核来源设备/Bundle/IDFV；同 token 已被401拒绝时不能用重新读取同值清除拒绝。
- 获取触发：指定店铺的手动操作、设置手机来源、401/依赖任务等待。仅按请求读取手机当前 active 环境的 Token，并核对 Bundle/IDFV；不在连接或定时循环中遍历手机关联备份取 Token。非 active 店铺明确失败且不写凭据；相同店铺的并发取令牌合并，自动请求至少间隔10秒；读取不会自动打开/刷新手机 App。
- token 失效后业务任务以 pending+error_code=access_token 等待，不改 enabled/cron；新凭据提交后清除等待标记并经 Credentials EventBus 唤醒。RV 在途刷新提交时必须在同一事务核对来源和预期 token 对，不能覆盖用户已切换/手机新提供的凭据。

- 首次从手机 state 导入凭据时，默认 Token 来源为对应手机，直接使用导入的 access token；已有凭据的重复导入不重置用户来源。有效缓存不会因来源通知/控制连接重连而被自动重新读取；手动获取仍可强制读取。会话保持初始化从正常 cron 下次时间开始，不再于初始化后一秒立即刷新。

- 刷新定时任务的“RV 接管”唯一判据为 TokenSource::Rv；调度、任务认领、HTTP 发送前及刷新结果事务提交均核对来源。HTTP 发送前同时核对当前存储的 access/refresh token 对，拒绝排队期间已被替换的旧 refresh token；手机来源只可执行业务请求。

- 明确手机→RV 交接（备份行 Monitor 与 Token 来源菜单 RV 共用）必须重新读取所选备份自己的最新完整 state，非 active 不取当前 live token、不恢复手机环境。此次交付的 access/refresh token、scope、到期及请求上下文覆盖 RV 旧凭据，与 TokenSource::Rv 同事务提交；失败保持原来源和凭据。刷新备份列表只更新目录关联，普通 state 同步继续保留 RV 当前凭据。交接不重启用户停止的任务，不强制立即刷新；启用中的 Token 等待任务按新凭据唤醒。此条覆盖上文旧交给 RV 仅按 Phone 模式开放及全部任务强制停止的规则。

- 手机交接成功时 app_execution.phone 与 TokenSource::Phone 同一事务提交，不能保留 RV 刷新责任；RV 采用手机备份最外层使用 BEGIN IMMEDIATE，嵌套事务使用 SAVEPOINT，避免自动读取手机 token 时先读后写升级失败。2026-10-30 已用现有 schema14 数据库和7Plus完成 token 轮换、双向交接、非 active 采用、Shadow恢复与手机登录、再交回RV刷新 HTTP200；桌面 GUI 未重构建。最终手机 Vinted 已停、目标 TokenSourceRv，历史备份不可当最新有效凭据重放。

- Token 来源为内部元数据，不在店铺展示来源标签或来源/设备选择菜单。沿用账号备份关联手机与现有双向交接入口决定刷新责任；手动获取凭据直接使用已关联手机，不重新选择设备。

- 聊天窗口分栏采用 GPUI Component DockArea / DockLayout，按窗口持有原生 Dock 实体，不再手写固定三栏。消息列表采用官方 MessageScroller/State 兼容移植，随实际消息 ID 区间 splice，不能每次全量替换导致上翻掉锚。仅消息正文使用 selectable TextView，店铺/会话标题、预览、时间和商品摘要使用普通文字与正常鼠标光标；正文，保留字面多行及标点，不能直接按 HTML/Markdown 解释客户消息。来源及兼容改动记录在 rv-gpui-chat/SOURCE.md。

- 店铺卡片主体详情使用原生 Dialog；信息(i)备份资料继续使用锚定该图标的原生 Popover/Popup，仅读取本地SQLite，不触发手机同步。

- 聊天 Dock 标题不显示说明性文字或图标，店铺和会话/通知列表统一保留内边距，TabBar 与刷新所在行贴中栏顶边、不加顶部留白；会话与通知只通过原生 TabBar 区分。DockArea 使用原生无装饰外观，不保留空标题栏；TabBar 只显示会话/通知图标、不加 Tooltip，列表只保留刷新按钮并与 TabBar 同行，不另占工具行；消息头的名称/国家与商品摘要压为紧凑两行，商品摘要使用图标+文字。

- 聊天店铺、会话和通知 ListItem 使用主题圆角；原生列表选中背景使用主题 accent，关闭蓝色 active_highlight 边框。消息窗口 TitleBar 显示聊天图标。

- 消息窗口不显示任何 Tooltip（含消息滚动器、刷新、语言、状态和附件按钮）。

- 聊天先显示 SQLite 缓存；进入会话距上次成功刷新未满 30 分钟只读缓存，满 30 分钟或无成功记录才自动刷新，手动刷新始终强制请求。通知导航只读 SQLite；会话已读按下条规则立即异步提交，中栏刷新仅 Inbox，右栏刷新仅 Thread。消息按平台实体 ID upsert，禁止按文本合并普通消息；发送回执与同步无论先后均按平台 ID 对账并沿用 outbox 本地 ID。

- 实际打开且显示的会话从 SQLite 加载成功后，有新的未读会话进度才登记 chat_read_requests 并立即异步提交；服务端按会话一次标记已读，不逐条发送消息回执。成功记录用于防止重复进入或旧 Inbox 反复触发；失败保留待提交记录，不自动循环重试。移除 chat_read 定时任务，未读总数仍从接口读取；移除消息头“标记已读”菜单。系统事件与通知均使用 App 头像并显示实际正文，不使用“系统事件”占位文案。

会话阅读意图与本地 unread=false 在同一 SQLite 事务提交；界面立即去掉未读状态。待提交期间旧 Inbox 不覆盖本地已读状态，新消息仍可显示未读；店铺未读总数保持使用接口返回值。

- 店铺基础资料无定时任务，沿用手动 shop_sync::Session 刷新；初始化原子移除历史 session/profile 任务及其依赖引用，不改变其它任务启停与 cron。

- 手机交接仅回写 state 与 manifest，不回写 data。以手机当前 manifest 为底更新 stateArchiveInfo，保留当前 archiveInfo/roots；不与 RV 历史 archiveInfo 比较。上传沿用手机当前 data SHA 检查传输期间的版本变化。

- 店铺详情接管按钮支持双向：RV 管理显示手机图标，Phone 来源/归属显示电脑图标；交回 RV 经原生确认框读取关联手机所选备份的最新完整 state，复用 TakeoverBackup，不直接切来源或消费旧本地 refresh token。

- RV 自有可聚焦容器在 track_focus 之外必须提供稳定 id、语义 role 和 aria_label；窗口/面板根容器使用 Group，不能只加 id 或通过屏蔽 a11y 日志掩盖缺失节点。原生 Dialog/Popover/Menu 继续使用组件自带角色。

## 备份 ownership 与 Token Source（2026-10-31）

- ownership 与 Token Source 表示同一刷新责任。纯目录首次导入在保存事务内从 manifest owner 初始化来源：phone（缺失同样处理）对应来源手机，rv 对应 RV；目录刷新不得覆盖既有来源。
- 普通同步仍保护 RV 当前凭据，不以历史备份覆盖已轮换令牌，不自动 claim/release、不启用停止任务；只有显式交给 RV 才采用所选备份完整最新令牌对。归属查询与读取走已认证 HTTP/2。

## 双向交接入口收敛（2026-11-02）

- 商品面板及手机备份行菜单移除「从手机同步账号备份」，移除「修复状态」入口，手机图标直接确认交给手机，不再显示「状态与交接」选择框。
- 移除 RV 已持有刷新责任时采用手机备份的修复特例；令牌缺失、过期或401均不能绕过双向交接覆盖 RV 凭据。纯目录首次同步允许按下述保护规则补齐 state；已有 RV 状态的完整凭据只通过明确交接读取或回写。

- 店铺面板 IP 图标通过店铺绑定完整代理线路及本店铺密码 Session 请求 ipwho.is，原生 Popover 展示 IP/Country/Region/City 原始值，不翻译。不换 IP、不更改上次业务店铺、不记录历史；检测占用独立排他租约，防止同店铺换 IP 期间读到旧线路。

## 备份同步

- 目录按真实 IDFV 去重，保存 Bundle、名称、时间、备注与手机关联；不自动选择代理或创建任务。显式同步通过 list 获取完整分页目录，再串行读取纯目录账号的 manifest 和匹配 SHA256 的 state.tar.zst，校验身份、大小、哈希和归档内容后原子加密保存。下载不传 requester。
- 自动补齐仅限无 auth、state、Token Source、execution 和任务的未归档账号；保存事务内再次检查条件与来源关联。已有 RV 凭据、state、归属或任务不得被备份刷新覆盖。失败保留目录供下次显式同步重试，不 claim/release；完整本地 state 不重复下载。
- 同步以 Alert + Progress 显示整批读取、处理、保存和失败进度；本地保存成功才计成功，不能把 app-list 完成当作完整同步完成。概览通过已认证 HTTP/2 的 POST /api/app-state/backup-overview 获取；刷新统计与显式同步独立，失败保留缓存，不回退拉目录。接口与界面要求见 docs/backup-overview-api.txt。
- 明确交接继续校验来源、active/pending 和原生结果；成功后只初始化缺少的任务且默认停止，保留既有任务启停与计划。交给 RV 自动备份并重置当前 active 目标；目标非 active 时使用既有备份，不操作其他当前环境，不提供取消自动备份的勾选项。

## Windows 数据目录（2026-11-02）

- Windows 默认使用实际 rv.exe 同目录下的 data/，如 D:\RV\data\rv.sqlite3，不依赖当前工作目录或快捷方式的「起始位置」。RV_DATA_DIR 非空时仍优先覆盖。
- macOS/Linux 保持原平台数据目录；不自动迁移旧 AppData 或 Mac 数据。后续 Windows 安装器须确保所选程序目录内 data 可由运行用户写入，升级/卸载不能默认删除用户 data。

## Windows 打包发布

- Windows 编译、打包和安装测试通过 GitHub Actions `.github/workflows/windows.yml` 运行，不在 Mac 安装或尝试本地 Windows 工具链；现有 Release 工作流复用该工作流。
- 安装器为当前用户安装并允许选目录，data 与实际 rv.exe 同目录；升级和卸载保留 data，不携带真实本地数据库。包内使用应用本地 MSVC CRT。运行包含自定义目录、重装、卸载数据保留的安装测试。详见 docs/windows-release.md。

## 首次同步任务默认停止（2026-11-03）

- 首次导入凭据只创建当前七类任务（已读回执不再作为 chat_read 定时任务），全部默认停止（enabled=0、无 next_run_at）；只有用户手动开启才执行。重复同步保留现有任务的启停和 cron。会话保持的随机分钟仍随任务保存。
- 调度循环只查询并执行已开启且到期的任务，不每秒枚举店铺或调用 initialize；任务初始化由导入流程负责。此条覆盖上文导入后自动执行的约定。

## 首页卡片滚动（2026-11-03）

- 首页账号卡片按行使用 GPUI ListState/list 虚拟化，保留网格与列表切换、自适应列数及可变行高。首次布局缓存完整行高以计算准确滚动范围，后续只渲染可见行和少量预加载行，禁止用 flex_wrap 全量挂载所有卡片。数据内容影响行高时只使对应行测量缓存失效。普通重绘不重置滚动位置；筛选结果顺序或列数变化时重新建立行布局。

- 首页卡片主体不显示 app.note（其中可能包含手机备份 content 的邮箱、用户名、密码等文本），这些备份内容通过 `(i)` 查看；保留卡片底部「手机名称 · 备份标题」及 `(i)` 备份详情入口。备注和原始备份数据不删除、不改写。

## SQLite 与 UI（2026-11-03）

- WorkspaceStore、设备与凭据仓库通过 StorePaths 共享工作区生命周期内的连接池（最多保留4条空闲连接）。连接独占借用，归还前移除事件钩子、回滚未完成事务并清理 TEMP 对象；不把单条连接同时交给多个线程。
- 渲染函数及列表行回调禁止打开数据库或逐行查询。账号接管、Token来源、备份详情均渲染后台加载的缓存，执行交接时重新验证数据库中的最新归属。
- 备份导入、任务配置及设置列表查询在后台执行，通过实体与请求序号校验回传；首页连续刷新合并为最多一个在途加载及一次待刷新。商品预览批量读取一个商品/店铺，不为每张卡片读取整页或申请写锁。
- 已知需要写入的外层事务使用 BEGIN IMMEDIATE，嵌套使用 SAVEPOINT。纯读取使用短读快照；不为 SELECT 开立即写事务，不在绘制中等待锁。手机备份列表采用可变高度虚拟列表并缓存完整滚动范围。



- GPUI 实体更新中不能通过子视图回调重新读取/更新同一个 AddressBookApp。账号导入完成时先复制进度快照，再通过 cx.defer 通知手机面板，覆盖成功及同步拒绝路径；手机面板不得为显示进度回读主窗口实体。

## 目录预检与既有账号保护（2026-11-03）

- 打开备份面板优先显示统计缓存，无缓存只读取概览；显式同步才读取目录和补齐纯目录账号。
- sync_backups 在申请写锁前比较已保存目录，忽略备份数组顺序变化；相同内容零写入、不更新时间戳、不发事件、不刷新首页。有差异时只增改删除实际变化的手机目录关联，不全删重建；未变化关联保留原行。
- 目录同步按 IDFV 批量查重；完整本地账号不重复导入。既有纯目录记录也遵循备份同步的补齐条件。
- 目录刷新不改既有账号的凭据、完整 state、Token Source、任务开关或 cron；归属切换和采用手机完整凭据只通过明确交接；RV 自有 Token 轮换仍遵循已启用的刷新任务。手机目录移除备份仅移除对应手机关联，不删除 RV 的账号、凭据或任务。本地明确删除的账号仍由 app_dismissed 防止刷新复活。

- 手机备份面板只显示紧凑概览和操作，不展示逐条列表或敏感备注。使用 GPUI 原生环形图，环心仅总数，手机中性灰、RV 主题蓝，图例用图标、数量和百分比；操作按钮保留短文字，不加 tooltip。

- 「交给 RV」确认框不再要求手动勾选已保存/已切换环境；确认按钮直接可点击，提示使用简短交接说明。手机端及交接管线的安全校验继续执行，不移除后端检查。交接入口使用同一确认组件。

- 消息窗口店铺列表仅展示 TokenSource::Rv 的本地店铺，排除手机来源和仅目录空记录；停止会话保持不隐藏店铺，凭据被拒绝仍保留缓存查看。归属切到手机后清理当前窗口的选择和旧消息视图，不删除聊天历史。
- 消息窗口店铺、会话列表使用 UniformListScrollHandle/uniform_list 按可见行渲染，按完整记录数计算滚动范围，配原生滚动条。UI 会话/通知加载按 RV 店铺集合查询，使用只读快照，不在普通 SELECT 路径执行建表或申请写锁；旧 schema 升级单独处理。

- 会话保持行提供 1h、1d、7d、14d、20d快捷计划，只修改当前店铺该任务并保留启停。使用 `@every Nh` / `@every Nd` 实际间隔，禁止用日字段 `*/7` / `*/14` 冒充跨月固定周期；正常完成后按完成时刻计算下一次。计划保存在现有 cron_expression，不另建调度器；保存后台执行。

- 首页列表采用 `docs/designs/rv-home-list-compact-v1.png` 的紧凑横排：店铺／手机备份身份在左，商品预览在中，右侧状态和操作紧凑两行，代理在下。商品刷新紧挨商品数据，不放到店铺操作区。保留现有 Avatar、Icon、Button 与商品图尺寸，只改布局；网格不变。列表不再单独显示底栏，保留手机名称、备份名称、标签和详情入口；模式切换必须使虚拟行高度缓存失效。

## 首页按店铺刷新（2026-11-03）

- 单店铺 Apps／Credentials／Execution／Products／Tasks 事件按 app_id（IDFV）合并，仅查询对应店铺及其备份、凭据状态、代理名称、会话保持开关、商品预览与接管候选；代理名称直接关联查询，不解密全部代理；开关用目标任务 EXISTS，不扫描全部任务。操作回调不得再重复 reload_home；以提交后的变更事件驱动。
- 局部数据合并现有缓存，其他店铺缓存不变。相同成员顺序只重测受影响虚拟行；筛选下移入／移出可以按目标 IDFV 使用相同 FTS／标签／收藏条件判断并局部合并。标签选项维护全局 app_id→tags 内存索引，单店更新也只查其标签；保留所有筛选下可用的标签选项。
- 局部与全量加载共用串行待刷新队列，重复 IDFV 合并。用户搜索／筛选等全量请求优先，旧局部结果不能覆盖新条件；全量读期间的店铺变更须随后局部补读。未带 app_id 的全局变更才退回全量。来源、代理绑定和备份关联删除前保留事件 IDFV，提示纳入事务 rollback／checkpoint，避免单店删除字段退化成全局事件。
- 消息窗口未打开时不跟随每次店铺变更重读其完整投影；仅按此次 IDFV 补读账号摘要并合并隐藏未读缓存。打开时重新读取，已有独立窗口更新保持原行为。

- 首页筛选栏增加电脑／手机两个纯图标筛选，tooltip及无障碍名称为「RV 控制」「手机控制」，与搜索／标签叠加；归属切换继续按 IDFV 局部更新筛选结果。RV 只含已持有凭据或 state 且 Token Source 为 RV 的记录；手机包含 Phone 来源和尚未交给 RV 的纯目录记录。卡片归属图标对应同一语义，交接中的 ToPhone 状态保留。右侧结果数量显示现有列表图标＋数字，加载用 Spinner，不再显示「项」后缀。

- 首页搜索同时匹配店铺自身字段与关联备份标题、内容／备注。备份目录使用独立 FTS5 trigram 索引（schema16），只索引 app_backups.title 与 metadata.note/content 文本，不索引完整 metadata 或 state/auth。旧目录升级时一次补索引，后续随备份增改删在同一事务更新；不读取手机、不重新下载 state。短中文及特殊字符沿用字面 LIKE 转义，长词沿用字面 FTS MATCH，多备份命中仍只返回一个 IDFV，保留全部筛选及局部刷新语义。搜索 placeholder 保持「搜索名称、标签、备注…」。

- 同步备份新建店铺时，`app_instances.created_at` 使用目录返回的 manifest `date`（RFC3339 转 UTC 秒）；同一 IDFV 在首次目录中有多个有效日期时取最早值，缺失／无效日期才回退同步时刻。`updated_at` 继续表示 RV 本地更新时间。后续同步不重置店铺创建时间；schema17 一次性从本地 `app_backups.metadata.date` 补正历史记录，取每个 IDFV 最早有效日期，不重新读取手机或改写凭据／任务。

- 首页「RV 控制」筛选按本地有效商品预览存在与否分组：有商品在前，两组内部仍按 created_at 升序及 IDFV 稳定排序。全量与单店铺局部刷新共用规则；商品新增／清空后重新定位并失效虚拟行布局。其它归属筛选沿用原排序，不按账号资料中可能过期的商品数量判断。

- 商品列表完整分页成功后，若返回少于 10 件，按同店铺本地未标记删除的商品 ID 比对缺失项，并调用现有单商品详情核实。0 件同样核查，10 件及以上不补查；不因列表缺失直接删除。详情、图片沿用本次代理与总超时，逐次核对归属／凭据；列表和补查结果同事务提交。仅沿用已确认 HTTP 404/code104 的不存在判断，其它错误不改删除状态。手动／定时共用该流程，不另建任务。

- 统一提示组件（2026-11-10 用户要求）：交给 RV／交给手机共用确认中的说明、删除确认中的范围说明与错误，以及连接、代理检测、业务读取、手机工具、文件传输的同类提示使用 GPUI Component Alert；info/warning/error/success 跟随组件主题默认样式，不再用手写着色 caption/div 模拟。字段标签、数量/时间、空状态及聊天消息内的状态保留各自语义。
- 卡片手机删除每次调用使用独立 card-delete-* scope；迟到回复不能完成下一次重试。断线/关闭控制清理 pending 并延迟通知首页，保留本地卡片；临时 actor 收到终态即回收，不累计后台等待任务。

- 交给手机确认默认勾选「交接后恢复为当前环境」（2026-11-10 用户要求）；取消勾选沿用仅回写／归还。勾选前核对 current_idfv 与 pending，拒绝 same-active，不用手机旧 live 状态覆盖 RV 最新备份。回写校验并 release 后调用 Shadow restore(save_current=true)，由 Shadow 备份另一个当前环境并完整恢复目标；不自动启动 App。原生终态、Bundle/IDFV/restored 和目录当前身份及根／条目 pending 全部校验后才报告 active。恢复发送前持久化预约及返回的 native ID，重试只查询原操作，不重复上传或恢复；无 ID 的提交按未知处理。已提交恢复后取消勾选仅跳过确认，不撤销手机操作，必须明确告知。schema18 保存该续接记录。

- 用户允许主动丢弃未备份的手机当前环境（2026-11-10）：交给手机的恢复选项下提供独立「丢弃未备份的当前环境」，默认勾选。仅明确勾选且独立当前IDFV在目录没有快照时用 restore(save_current=false)；已有当前快照必须拒绝，不能删除原备份绕过。未勾选仍save_current=true，取消恢复则不丢弃；仍校验same-active/pending，复用Shadow锁内保护。已经提交的恢复只查原native操作，不改变参数重发。本分支不修复／绕过现存pending恢复或元数据校验错误。

- 交给 RV 的店铺和手机备份入口统一增加默认勾选「当前环境先备份并重置」（2026-11-10 用户要求），覆盖历史禁止自动备份／重置的同方向约定。只在独立 current_idfv 等于目标时调用 HTTP/2 backup_and_reset，整体使用 Shadow backupAndReset；目标非 active 不执行该步骤。取消勾选保留原 active 拒绝流程。确认原生 Bundle/previousID/newID/backupID/reset/verified 并再次查询非 active 后才 claim、下载最新完整 state 及原子采用。失败／未知不 claim，不改 RV 凭据；先持久化回执，重试仅查原 native 操作，取消不能撤销已提交操作。回执复用 schema18 表，使用 takeover-reset:device:execution-op 独立 scope；不自动重放，不启动 App，不接回已由用户更新修复的旧 metadata/pending 排查。

- 两向交接统一复检（2026-11-12 用户明确更正）：backupAndReset／restore 原生终态成功且结果身份验证后，第一次先等3秒，最多3次、每次间隔3秒只读查询独立current_idfv及根／条目pending；状态符合即继续。交给RV要求目标非active，交给手机要求目标active，两者均无pending/finalization。bool或0/1标记正确识别，无效身份／目录／查询错误不得猜测通过，持续不符给出具体原因。复检及显式重试不重复任何原生写操作；原claim前及下载后保护保留。此条覆盖旧15秒/250ms/连续两次策略。不得把Shadow停进程的WebKit宽限3秒误说成固定停进程后sleep3秒。

- Pending续接（2026-11-10）：用户显式重试时，旧restore已知终态失败或机器码operation_unavailable不能只死查旧ID，也不能直接重放。须核对同一pending目标、无其他pending、owner=phone以及手机manifest的Bundle/IDFV/state SHA同本次冻结版本；通过后CAS校验旧native ID/op/ToPhone/SHA预约一次续接，restore(save_current=false)，保存新ID，不备份残缺现场、不重传、不claim。没有pending但已active同目标且版本相符时只复检并本地完成；无ACK仍未知不得重放。新恢复中当前IDFV已有备份时自动save_current=true，只有未备份环境且勾选丢弃才false。此条覆盖早先“已有回执一律只能查原操作”及“当前已有备份时要求手动取消勾选”的约定。

- 交给 RV 的备份重置回执（2026-11-10 用户更正）：移除持久化 native operation_id 和旧任务续查，不再依赖手机仅内存保留且完成十分钟后清理的任务结果。native ID 只跟踪本次执行；显式重试沿用已有 active／pending 检查，不新建 IDFV 恢复流程，不自动重发。旧 takeover-reset 记录忽略，手机恢复方向的回执不受此变更影响。本条覆盖此前交给 RV 的持久化回执要求。

- 店铺头像生成（2026-11-10 用户要求）：DiceBear 点击即随机生成，预览只提供换一张与设置头像，不增加风格/参数/种子选项。每次显式生成随机人物风格、UUID seed、背景、圆角；不因渲染重新随机，不发送 IDFV/账号资料。图片走已有店铺代理与缓存，确认后复用直接头像上传/绑定/回读，无 Tasks。详见 docs/dicebear-avatars.md。

- 头像弹窗设计确认（2026-11-10）：自动和上传两种方式均保留，使用GPUI默认underline TabBar、Select、Avatar、Button、AlertDialog；面板宽340、预览128，控件不自定义尺寸/颜色/圆角。自动模式只增加性别下拉（随机/女/男）和换一张，其他参数随机；上传支持选择或拖入。性别使用官方真实风格参数而非无效gender/tags；异步结果按代次和模式隔离，确认只上传当前预览。覆盖此前“不提供性别/上传入口”的同方向约定。

- 头像自动模式交互更正（2026-11-10）：打开弹窗、切回自动页及选择性别均不生成；只点换一张才请求。性别使用GPUI默认横排RadioGroup（随机/女/男），不用Select下拉。男女headVariant先本地随机选单值，避免公共HTTP接口对URL编码逗号列表返回400；保留其他随机参数。覆盖此前自动生成及性别下拉要求。

- 出价网络错误恢复（2026-11-11）：保留HTTP未发送/结果未知类型；构建、凭据前检和is_connect连接失败归failed可手动重试，不把未发送一律unknown。已发送超时/断流仍unknown，不自动重发。待确认卡提供核对结果，只GET鲜活Thread；平台明确已处理则更新，原接受/驳回超过90秒且同ID/同价币/current待处理并允许操作时CAS解除本地占用，用户手动重试。读失败/身份不符/时间未到不解除，不能把还价按原请求pending直接判未提交。旧晚到记录不能覆盖新尝试。详见docs/chat.md。

- 自动核对与Token前检（2026-11-11 用户更正）：出价结果不明自动在后台有界只读复查，不要求点击核对、不弹核对过程通知；会话打开时旧记录续查，不受普通30分钟缓存阻挡。同报价单飞/冷却，不能确认不自动重发写操作。发送前按expires_at/JWT exp检查已知过期；RV来源按店铺单飞异步更新，事件回调唤醒后用新Authorization和Session继续，定时会话保持停用时按需刷新也不创建/启用Tasks。刷新使用独立互斥通道，可解除普通业务等待；普通业务仍串行。非RV来源过期/失效直接错误，不刷新或请求手机Token。本条覆盖此前手动核对和仅唤醒已启用任务的过期处理约定。

- 报价自动化（2026-11-11）：复用现有消息落库触发与TaskWorker店铺通道，不新建消息轮询任务或独立提交器。同一IDFV+offer_request_id只一条自动决策；规则默认关，启用/恢复继承只处理其后新报价。固定报价无需价格变化流程；冻结收到时规则/原价/报价并按整数分、整数基点计算。商品覆盖优先，禁用覆盖不回落默认。自动与手动共用动作预约、代理/Token、提交和有界只读核对；凭据等待后真正发送前重验归属/规则/继承时间，不自动重发结果未知写操作。任务页提供自动决策记录及打开会话。详见docs/offer-automation.md。

- 报价规则层级更正（2026-11-11 用户确认）：只保留全局规则与商品规则，取消店铺规则层。全局入口在设置→报价规则，商品默认跟随全局，也可单独设置或停用。schema9保留商品覆盖/继承记录与历史决策，不将旧店铺默认规则升级为全局，取消其待执行决策。表单沿用GPUI默认控件，横向radio选择计算方式，两行按动作/条件/紧凑数字框对齐，单位用Input尾缀；百分比不显示币种，固定金额才显示。确认图docs/designs/rv-offer-rule-inputs-v2.png。此条覆盖先前店铺默认规则与入口约定。

- 报价规则自动保存（2026-11-11 用户要求）：输入停顿500ms自动保存，启用开关/单选立即保存；关闭弹窗flush，不再依赖保存按钮。配置指纹去重，非法草稿显示错误并保留最近有效值，关闭时即使草稿无效也能停用最近有效规则，不能把无效草稿标已保存。同意≥与拒绝<允许相同边界。

## 手机来源的手动业务操作

- 手动业务操作统一经过 `rv-business::auth_gate::admit`：Token 来源为手机时，通过现有已认证 HTTP/2 连接读取该店铺当前 active 环境的 access token，核对 Bundle/IDFV 和来源并提交 SQLite 后才构造业务凭据；已有缓存未到期不能跳过此步骤。
- 手机读取失败、身份不符、来源变化或超时统一中止本次操作，不能回退旧缓存，不由 RV 消费手机来源的 refresh token。相同在途读取可以合并；一次业务操作的分页和后续 HTTP 请求不重复读取手机。
- 页面按钮不各自实现取 Token。资料、商品、订单、聊天、出价、头像与面单在各自原有操作权限内，经业务执行入口调用同一前检；本规则不扩大既有写操作权限。后台定时任务保持原缓存/有效期策略，不因本约定新增逐请求手机读取或自动重发。
