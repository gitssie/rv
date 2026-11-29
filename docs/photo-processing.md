# 照片信息更新

FileTransfer 工具栏的「更新照片信息」对本地选中的照片直接修改元数据。确认后不上传、不生成永久副本、不创建 photo-batches 成品目录，也不读取旧批量处理设置。普通上传、拖入和粘贴继续直接上传原文件。

入口只选择 JPEG/PNG，其他格式不计入确认数量。更新 EXIF GPS 经纬度及其方向、海拔及海平面上下标记、IFD0 Software 系统版本，以及内置规则调整的照片时间。Make/Model、曝光、镜头、方向、缩略图画面、MakerNote 和压缩画面保持原有值。已有 GPS 版本及其他 GPS 字段保留，仅缺少 GPS 版本时补充 2.3。

## 数据来源

- GPS：使用当前已认证 ZXTouch HTTP/2 的 `/api/device/ip-info`，读取手机出口 IP 的近似经纬度，不是手机传感器定位，不添加随机偏移。
- 海拔：按上述坐标查询 Open-Meteo elevation，使用地形估算值，不是拍摄时的传感器测量；不自动换服务回退。
- Software：通过 `/api/app-state/active-fingerprint` 查询当前 Vinted App 的存储指纹配置，从 System/profile 的 ProfileID 解析 iOS 版本。不能用物理设备系统版本替代，不下载备份，不要求当前环境已有备份。

每次明确提交重新读取，整批共用一次读取的结果；不持久化到可复用设置。任一信息读取失败不修改照片。

## 实现与边界

- `rv-session::photo_metadata` 负责手机读取和海拔查询，校验结果并限制等待时间及响应大小。
- `rv-photo::phone_metadata` 负责直接修改原文件。原 TIFF 数据保留在原偏移，仅追加新的 Software/GPS 值和目录，更新根目录指针，避免搬动 MakerNote 等内容。
- `rv-business::photo_processing::update_metadata_in_place` 负责逐文件执行和取消边界。
- `rv-app::file_transfer_window::photos` 提供确认、结果和错误提示。上传是独立动作。

每张先完整生成元数据结果，在同目录短暂暂存、刷盘并原子替换原路径；完成或失败后不留下额外图片。替换前检查原文件是否变化。拒绝符号链接；仅支持不超过 200 MB 的 JPEG/PNG。带 MPF 多图/HDR 附件的 JPEG 暂拒绝处理，防止破坏附件偏移。HEIC/HEIF 暂不支持本地信息修改，原文件保持不变。

按文件逐个提交；某张失败会停止后续处理并报告已完成数量，已经完成的修改不会撤销。取消只停止后续文件，不能撤销正在提交或已完成的修改。

旧 `rv-photo` 画面变换和批量成品实现仍保留为独立代码，不由此入口调用；不再提供旧批量参数表单。

## 内置时间规则与进度

照片信息入口使用现有标准编辑图标与 tooltip，不显示长按钮文字。弹窗只保留照片数量、更新／取消按钮、GPUI Component Progress 和完成结果或错误；不展示来源说明、时间参数、单选项或开关。

时间是内置业务规则：每个原时间先减一天，再加八小时。原有有效时间的分秒、小数秒和时区偏移保留，跨日／月／年正常进位。没有逐图参数选择。

拍摄、创建和修改时间按同一规则处理：EXIF IFD0 DateTime、ExifIFD DateTimeOriginal／DateTimeDigitized、已有缩略图 DateTime、GPSDateStamp／GPSTimeStamp，以及常见 XMP 创建／拍摄／修改时间、IPTC 创建／数字化时间和 PNG tIME。不存在的 XMP/IPTC 容器不新增。XMP 按命名空间识别字段，保留其他内容、注释和无关 CDATA；不改签名／来源记录中的审计时间。

缺失、不完整或无法解析的原时间使用提交时冻结的电脑时间。先转换为 UTC+0，再执行日期和小时规则。后续照片的回退时间按顺序累计随机增加 20–60 秒；同一张照片的所有回退字段共用同一个基准，不分别随机。有效原拍摄时间不添加随机秒数。

缺失的 EXIF 三类时间和 GPS 日期／时间自动补齐，不因缺失而中止。回退补写的 EXIF OffsetTime／OffsetTimeOriginal／OffsetTimeDigitized 为 `+00:00`，XMP 回退时间带 `Z`；GPS 本身为 UTC。

例如电脑为 `2026-01-01 02:13:14 +08:00`：先转为 `2025-12-31 18:13:14 UTC`，再减一天、加八小时，第一张回退结果为 `2025-12-31 02:13:14 UTC`；之后每张在前一张基础上增加 20–60 秒。

读取手机信息时 Progress 使用 loading；开始写入后显示实际已完成数量／总数和百分比。只有原文件替换成功才增加完成进度，失败不会被计作完成。
