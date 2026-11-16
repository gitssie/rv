# 店铺随机头像

已确认布局参考：[紧凑头像弹窗](designs/rv-avatar-dialog-compact-v1.png)。控件沿用GPUI默认样式，实际面板缩为340宽。

设置头像按钮打开宽 340 的紧凑 GPUI 弹窗：默认 underline TabBar 的「自动／上传」，圆形 Avatar 预览 128，底部默认 Button「取消／设置头像」。不覆盖控件尺寸、颜色、圆角。

自动页打开不生成，下面一行 RadioGroup「性别」（随机／女／男）与「换一张」。只有性别可选；风格、种子、背景和圆角随机，重绘不会重新生成。换一张沿用性别。DiceBear 没有通用 gender 参数，女／男预设使用官方 Open Peeps headVariant 与 facialHairProbability；随机模式仍随机选择四种风格。性别切换只修改选择并清空旧候选；只有点击「换一张」才发起生成，进入弹窗及切回自动页都不生成。男女预设先在本地随机选一个 headVariant，再进行 URL 编码；避免公共接口拒绝编码后的逗号列表。

上传页支持单张文件选择或拖入，使用已有方向校正、居中裁切、透明背景合成与 JPEG 准备。自动／上传各自保留预览，切换页签不互相覆盖。请求有代次标识，切换模式或性别后旧结果不会填入新预览；选择文件取消不覆盖已有上传图。

HTTP API 集中在 `rv-business/src/avatar/dicebear.rs`，版本固定为 `10.x`，使用 PNG 256×256 兼容现有图片解码与 JPEG 上传。候选图片走当前店铺绑定代理、缓存和有界后台下载，不附带平台 token、邮箱、IDFV 等账号资料。预览生成不会调用 Vinted；确认后才复用 `avatar::set` 上传、绑定并回读头像，不创建 Tasks。失败在预览中用 Alert 显示，可以再次换一张；加载期间不可确认旧图片。关闭预览不会上传图片。

默认组件及头像来源与授权：

- DiceBear HTTP API：https://www.dicebear.com/integrations/http-api/
- Avataaars / Pablo Stanley：https://www.dicebear.com/styles/avataaars/ ，原作 https://avataaars.com/ ，允许个人和商业使用。
- Lorelei / Lisa Wischofsky：https://www.dicebear.com/styles/lorelei/ ，CC0 1.0。
- Notionists / Zoish：https://www.dicebear.com/styles/notionists/ ，CC0 1.0。
- Open Peeps / Pablo Stanley：https://www.dicebear.com/styles/open-peeps/ ，CC0 1.0。

公共 HTTP 服务的可用性和使用限制见官方接口说明；若部署自托管接口，在同一业务模块更换来源，不在 UI 暴露实现参数。
